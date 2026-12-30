//! Publishing credentials never enter the settings snapshot or a reusable request history.
use crate::{Workbench, actions::Overlay, settings::SectionId};
use gpui::{AppContext as _, Context, Entity, PromptButton, PromptLevel, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) signed_in: bool,
    pub(crate) storage: Option<Storage>,
    pub(crate) enabled: bool,
    pub(crate) notice: bool,
    approval: Option<String>,
    pub(crate) blocked_full: usize,
    pub(crate) blocked_large: usize,
    pub(crate) cloudflare: Option<Cloudflare>,
    pub(crate) published: Vec<Published>,
}
#[derive(Deserialize)]
pub(crate) struct Storage {
    pub(crate) used: u64,
    pub(crate) limit: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cloudflare {
    pub(crate) subdomain: String,
    pub(crate) plain_text: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Published {
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) artifact_digest: String,
    pub(crate) url: String,
    pub(crate) target: String,
    pub(crate) version: u64,
    pub(crate) published_at: u64,
    pub(crate) other_account: bool,
}
#[derive(Deserialize)]
pub(crate) struct Choice {
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) subdomain: Option<String>,
}
#[derive(Default)]
pub(crate) struct State {
    pub(crate) status: Option<Status>,
    pub(crate) busy: Option<u32>,
    pub(crate) issue: Option<&'static str>,
    pub(crate) choices: Vec<Choice>,
    auto_dialog: bool,
    generation: u64,
    last_action: &'static str,
}

pub(crate) struct TokenField {
    pub(crate) input: Entity<InputState>,
    _events: Subscription,
}

fn valid_token(text: &str) -> bool {
    (1..=256).contains(&text.len()) && text.bytes().all(|c| c.is_ascii_graphic())
}

impl Workbench {
    pub(crate) fn ensure_artifact_sharing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        let state = &self.live_settings.publishing;
        if self.live.is_some()
            && self.services_ready()
            && state.status.is_none()
            && state.busy.is_none()
            && state.issue.is_none()
        {
            self.load_live_account(cx);
            self.send_publishing("artifactSharing", json!({}), cx);
        }
        if self.settings.publishing_token.is_none()
            && self
                .live_settings
                .publishing
                .status
                .as_ref()
                .is_none_or(|s| s.cloudflare.is_none())
        {
            let placeholder = self.theme.setting("sharing.account.tokenPlaceholder");
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(placeholder)
                    .validate(|value, _| value.len() <= 256 && !value.contains(['\n', '\r', '\0']))
            });
            self.live_settings.publishing.choices.clear();
            let events =
                cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                    if input.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            this.live_settings.publishing.choices.clear();
                            if this.live_settings.publishing.status.is_some() {
                                this.live_settings.publishing.issue = None;
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => this.connect_publishing(None, cx),
                        _ => {}
                    }
                });
            self.settings.publishing_token = Some(TokenField {
                input,
                _events: events,
            });
        }
    }

    pub(crate) fn connect_publishing(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self.live_settings.publishing.busy.is_some()
        {
            return;
        }
        let Some(field) = &self.settings.publishing_token else {
            return;
        };
        let input = field.input.read(cx);
        if input.is_composing() {
            return;
        }
        let text = input.value();
        let value = text.trim();
        if !valid_token(value) {
            self.live_settings.publishing.issue =
                Some(self.theme.setting("sharing.account.refused"));
            cx.notify();
            return;
        }
        let mut data = json!({"token":value});
        if let Some(index) = index {
            data["index"] = json!(index);
        }
        self.send_publishing("connectCloudflare", data, cx);
    }

    pub(crate) fn send_publishing(
        &mut self,
        action: &'static str,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.live.is_none()
            || self.live_settings.publishing.busy.is_some()
        {
            return;
        }
        payload["action"] = json!(action);
        let token = self.send_service("settings", self.active, payload, cx);
        let state = &mut self.live_settings.publishing;
        state.busy = token;
        state.last_action = action;
        state.issue = token.is_none().then_some(
            self.theme
                .tr("The sharing service is unavailable.", "无法连接分享服务。"),
        );
        cx.notify();
    }

    pub(crate) fn confirm_unpublish(
        &mut self,
        page: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.live.is_none()
            || self.live_settings.publishing.busy.is_some()
        {
            return;
        }
        let t = self.theme;
        let (title, body, button, action, payload) = if let Some((key, url)) = page {
            (
                t.setting("sharing.published.unpublishTitle")
                    .replace("{{title}}", &url),
                t.tr(
                    "Its link stops working for everyone who has it. The artifact stays here.",
                    "拿到链接的人将无法再打开它。这个产物仍会保留在这里。",
                ),
                t.setting("sharing.published.unpublish"),
                "unpublishArtifact",
                json!({"key":key,"confirmed":true}),
            )
        } else {
            let Some(account) = self
                .live_settings
                .publishing
                .status
                .as_ref()
                .and_then(|s| s.cloudflare.as_ref())
            else {
                return;
            };
            (
                t.setting("sharing.account.removeTitle").to_owned(),
                t.setting("sharing.account.removeBody"),
                t.setting("sharing.account.remove"),
                "removeCloudflare",
                json!({"subdomain":account.subdomain,"confirmed":true}),
            )
        };
        let dialog = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(body),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(button),
            ],
            cx,
        );
        let generation = self.live_settings.publishing.generation;
        cx.spawn(async move |this, cx| {
            if matches!(dialog.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.settings.section == SectionId::Artifacts
                        && this.overlay == Some(Overlay::Settings)
                        && this.live_settings.publishing.generation == generation
                    {
                        this.send_publishing(action, payload, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn confirm_auto_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_settings.publishing;
        if state.auto_dialog
            || state.busy.is_some()
            || state.issue.is_some()
            || state
                .status
                .as_ref()
                .is_none_or(|s| !s.notice || !s.enabled || !s.signed_in)
            || !self.settings.use_kettu_cloud
        {
            return;
        }
        let Some(approval) = state.status.as_ref().and_then(|s| s.approval.clone()) else {
            return;
        };
        let t = self.theme;
        let title = t.tr(
            "Publish new artifacts to your Kettu account?",
            "把新建的产物发布到你的 Kettu 账号？",
        );
        let body=t.tr("Oinas publishes each new artifact privately to your Kettu account, so only you can open it when signed in. It uses your cloud storage. Pages on Kettu follow their artifact’s latest version, including pages you open to an access code or to everyone. You can change this in Settings › Sharing.",
            "Oinas 会把每个新建的产物以私有方式发布到你的 Kettu 账号，只有你登录后能打开，并占用云端存储。发布到 Kettu 的页面会跟着产物的最新版本更新，包括你改成访问码或公开的页面。你可以随时在设置 › 分享里改。");
        let result = window.prompt(
            PromptLevel::Warning,
            title,
            Some(body),
            &[
                PromptButton::cancel(t.tr("Turn off", "关闭")),
                PromptButton::new(t.tr("Continue", "继续")),
            ],
            cx,
        );
        state.auto_dialog = true;
        cx.spawn(async move |this, cx| {
            let allow = matches!(result.await, Ok(1));
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.live_settings.publishing;
                state.auto_dialog = false;
                if !this.settings.use_kettu_cloud || state.busy.is_some() {
                    return;
                }
                let Some(current) = state
                    .status
                    .as_ref()
                    .filter(|s| s.notice && s.signed_in && s.enabled)
                else {
                    return;
                };
                if current.approval.as_deref() == Some(approval.as_str()) {
                    this.send_publishing(
                        "setArtifactAuto",
                        json!({"value":allow,"confirmed":allow,"approval":approval}),
                        cx,
                    );
                } else {
                    this.send_publishing("artifactSharing", json!({}), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn receive_publishing(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.publishing;
        let data = result.as_ref().ok();
        let t = self.theme;
        if token == 0 {
            if !matches!(
                data.and_then(|v| v["event"].as_str()),
                Some("artifactSharing" | "artifactSharingFailed")
            ) {
                return false;
            }
        } else if state.busy != Some(token) {
            return false;
        } else {
            state.busy = None;
        }
        let mut notice = None;
        let failed = t.tr(
            "Could not update sharing. Try again.",
            "无法更新分享设置，请重试。",
        );
        if let Some(status) =
            data.and_then(|v| serde_json::from_value::<Status>(v["status"].clone()).ok())
        {
            if status.cloudflare.is_some() {
                self.settings.publishing_token = None;
                state.choices.clear();
            }
            if token != 0 {
                notice = match state.last_action {
                    "removeCloudflare" => Some(t.setting("sharing.account.removed")),
                    "unpublishArtifact" => Some(t.setting("sharing.published.unpublished")),
                    _ => None,
                };
            }
            state.generation = state.generation.wrapping_add(1);
            state.status = Some(status);
            state.issue = None;
        } else if data.is_some_and(|v| v["copied"] == true) {
            notice = Some(t.setting("sharing.published.copied"));
        } else if let Some(choices) =
            data.and_then(|v| serde_json::from_value::<Vec<Choice>>(v["choices"].clone()).ok())
        {
            state.choices = choices;
        } else {
            state.issue=Some(match data.and_then(|v|v["failed"].as_str()){
                Some("invalid_token")=>t.setting("sharing.account.refused"),
                Some("no_subdomain")=>t.setting("sharing.account.noSubdomain"),
                Some("encryption")=>t.tr("System encryption is unavailable. The token was not stored.","系统加密不可用，未保存令牌。"),
                Some("network")=>t.tr("The sharing service could not be reached. Check your connection and try again.","无法连接分享服务，请检查网络后重试。"),
                Some("signed_out")=>t.setting("sharing.kettu.signedOut"),
                _=>failed,
            });
        }
        if let Some(message) = notice {
            self.notice(message, cx);
        }
        self.confirm_auto_upload(window, cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publishing_accepts_only_printable_header_bytes() {
        assert!(valid_token("cfut_token"));
        assert!(!valid_token("token value"));
        assert!(!valid_token("token\nHeader:value"));
        assert!(!valid_token(&"x".repeat(257)));
        assert!(!valid_token(""));
    }
}
