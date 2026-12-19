//! Bot connections are selected from the host's installed channel declarations.
//! Replacing credentials always requires a fresh local confirmation. The view
//! never receives an existing credential, a channel key or an owner pairing code.
mod view;
use super::{LiveBot, LiveBotMode, LiveDetailTab, channel_state_label};
use crate::{
    Page, Workbench,
    settings::controls::{secondary_btn, segmented, switch_btn},
    ui::{Theme, col, row},
};
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable, MouseButton, PromptButton, PromptLevel,
    Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    title: String,
    secret: bool,
    required: bool,
    kept: bool,
    options: Vec<String>,
    selected: i32,
}
#[derive(Deserialize)]
struct Owner {
    name: String,
}
#[derive(Deserialize)]
struct Group {
    name: String,
    status: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    title: String,
    personal: bool,
    enabled: bool,
    locked: bool,
    shared_enabled: bool,
    missing: bool,
    state: String,
    connected: bool,
    conflict: bool,
    group: bool,
    can_pair: bool,
    platform_pairing: bool,
    reply_mode: String,
    reply_length: String,
    fields: Vec<Field>,
    owners: Vec<Owner>,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    bot_id: String,
    revision: u64,
    protected_store: bool,
    channels: Vec<Channel>,
}

impl Snapshot {
    fn parse(value: &Value, bot: &str) -> Option<Self> {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|v| {
                v.bot_id == bot
                    && v.revision > 0
                    && v.channels.len() <= 128
                    && v.channels.iter().all(|c| c.fields.len() <= 8)
            })
    }
}

enum FieldInput {
    Text(Entity<InputState>),
    Choice(Option<usize>),
}
struct Editor {
    index: usize,
    fields: Vec<FieldInput>,
}
#[derive(Default)]
pub(super) struct State {
    bot: Option<String>,
    snapshot: Option<Snapshot>,
    editor: Option<Editor>,
    expanded: Option<usize>,
    pending: Option<(u32, &'static str)>,
    failed: bool,
    dirty: bool,
}

#[derive(Clone)]
struct Change {
    index: usize,
    operation: &'static str,
    label: &'static str,
    payload: Value,
}

impl Change {
    fn new(index: usize, operation: &'static str, label: &'static str) -> Self {
        Self {
            index,
            operation,
            label,
            payload: json!({}),
        }
    }
    fn item(mut self, item: usize) -> Self {
        self.payload["item"] = json!(item);
        self
    }
    fn value(mut self, value: impl Into<Value>) -> Self {
        self.payload["value"] = value.into();
        self
    }
}

fn note(t: Theme, text: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .line_height(px(18.))
        .child(text.to_owned())
}

fn action(t: Theme, change: Change, cx: &mut Context<Workbench>) -> gpui::Stateful<Div> {
    let item = change.payload["item"].as_u64().unwrap_or_default();
    let key = gpui::SharedString::from(format!(
        "bot-channel-{}-{}-{item}",
        change.index, change.operation
    ));
    secondary_btn(t, key, change.label, None, cx, move |this, window, cx| {
        this.confirm_channel_change(change.clone(), window, cx)
    })
}

impl Workbench {
    fn channel_target(&self) -> Option<&str> {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.page != Page::Bots
            || self.overlay.is_some()
            || self.live_bots.mode != LiveBotMode::Browse
            || self.live_bots.detail_tab != LiveDetailTab::Overview
        {
            return None;
        }
        self.live_bots.selected_bot().map(|bot| bot.id.as_str())
    }

    pub(crate) fn close_bot_channels(&mut self, cx: &mut Context<Self>) {
        let state = std::mem::take(&mut self.live_bots.channel_settings);
        if let Some((_, "pair")) = state.pending
            && let Some(view) = state.snapshot
        {
            self.send_service(
                "bots",
                self.active,
                json!({"action":"cancelBotPairing","botId":view.bot_id,"revision":view.revision}),
                cx,
            );
        }
    }

    pub(crate) fn close_channel_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let channels = &mut self.live_bots.channel_settings;
        if channels.editor.is_none() {
            return false;
        }
        if channels.editor.as_ref().is_some_and(|editor| {
            editor.fields.iter().any(
                |field| matches!(field,FieldInput::Text(input) if input.read(cx).is_composing()),
            )
        }) {
            return true;
        }
        channels.editor = None;
        cx.notify();
        true
    }

    pub(crate) fn ensure_bot_channels(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.channel_target().map(str::to_owned) else {
            self.close_bot_channels(cx);
            return;
        };
        if self.live_bots.channel_settings.bot.as_ref() != Some(&id) {
            self.close_bot_channels(cx);
            self.live_bots.channel_settings.bot = Some(id);
            self.send_channel_settings("list", json!({}), cx);
        } else {
            let state = &self.live_bots.channel_settings;
            if state.dirty && state.editor.is_none() && state.pending.is_none() && !state.failed {
                self.send_channel_settings("list", json!({}), cx);
            }
        }
    }

    fn send_channel_settings(
        &mut self,
        operation: &'static str,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.channel_target() else {
            return;
        };
        if self.live_bots.channel_settings.pending.is_some() {
            return;
        }
        payload["action"] = json!("channelSettings");
        payload["operation"] = json!(operation);
        payload["botId"] = json!(bot);
        let token = self.send_service("bots", self.active, payload, cx);
        let state = &mut self.live_bots.channel_settings;
        state.editor = None;
        state.dirty = false;
        state.pending = token.map(|tok| (tok, operation));
        state.failed = token.is_none();
        cx.notify();
    }

    pub(super) fn receive_bot_channels(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.channel_target().map(str::to_owned);
        let state = &mut self.live_bots.channel_settings;
        if token == 0 {
            if result
                .as_ref()
                .ok()
                .and_then(|v| v["event"].as_str())
                .is_some_and(|event| matches!(event, "channelStates" | "botChanged"))
            {
                state.dirty = true;
            }
            return false;
        }
        let Some((_, op)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        let Some(bot) = state
            .bot
            .as_deref()
            .filter(|id| Some(*id) == target.as_deref())
        else {
            self.close_bot_channels(cx);
            return true;
        };
        let response = result.as_ref().ok().and_then(|v| Snapshot::parse(v, bot));
        state.failed = response.is_none();
        if let Some(view) = response {
            state.snapshot = Some(view);
            state.dirty = false;
            let t = self.theme;
            match op {
                "pair" => self.notice(
                    t.tr(
                        "Pairing command copied. Send it in a private chat within five minutes.",
                        "已复制配对命令。请在 5 分钟内通过私聊发送。",
                    ),
                    cx,
                ),
                "test" => self.notice(t.tr("Connection test passed.", "连接测试通过。"), cx),
                _ => {}
            }
        } else {
            state.snapshot = None;
            state.expanded = None;
            self.notice(
                self.theme.tr(
                    "Could not read or save the channel settings. Refresh and try again.",
                    "无法读取或保存渠道配置，请刷新后重试。",
                ),
                cx,
            );
        }
        cx.notify();
        true
    }

    fn edit_channel(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(index) else {
            return;
        };
        if !view.protected_store || channel.locked || !channel.personal || state.pending.is_some() {
            return;
        }
        let mut fields = Vec::new();
        for field in &channel.fields {
            if field.options.is_empty() {
                let placeholder = if field.kept {
                    self.theme
                        .tr("Leave blank to keep the current value", "留空就用原来的。")
                } else {
                    ""
                };
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .masked(field.secret)
                        .validate(|v, _| v.len() <= 4096 && !v.contains(char::is_control))
                });
                if fields.is_empty() {
                    input.read(cx).focus_handle(cx).focus(window, cx);
                }
                fields.push(FieldInput::Text(input));
            } else {
                fields.push(FieldInput::Choice(
                    usize::try_from(field.selected)
                        .ok()
                        .filter(|n| *n < field.options.len()),
                ));
            }
        }
        state.editor = Some(Editor { index, fields });
        cx.notify();
    }

    fn confirm_channel_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.live_bots.selected_bot() else {
            return;
        };
        let state = &self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(change.index) else {
            return;
        };
        if state.pending.is_some() || self.overlay.is_some() {
            return;
        }
        let t = self.theme;
        let title = format!("{} · {} · {}", bot.name, channel.title, change.label);
        let detail=match change.operation{
            "connect"=>t.tr("The installed channel plugin will test these credentials. The home computer saves them in its key store.","已安装的渠道插件将使用凭据测试连接，凭据会保存在本机密钥库。"),
            "disconnect"=>t.tr("Disconnect this Bot and forget its credentials and paired owners.","断开此 Bot 的连接并删除凭据和已绑定账号。"),
            "pair"=>t.tr("Copy a one-time pairing command. Send it only in a private chat with this bot. The paired account can act as you.","复制一次性配对命令。请只在与此机器人的私聊中发送。已绑定账号可以你的身份发起请求。"),
            "shared"=>t.tr("This affects every Bot using this shared app on this computer.","这会影响本机所有使用该共享应用的 Bot。"),
            "acceptGroup"=>t.tr("Joining lets the Bot respond to mentions in this group.","加入后，Bot 可以回应这个群中的提及。"),
            "replyMode" if change.payload["value"]=="auto"=>t.tr("New group replies will be sent without your review.","新的群回复将直接发出，无需你先确认。"),
            "replyLength" if change.payload["value"]=="full"=>t.tr("The full reply will be shared with the group.","完整回复会发送到群里。"),
            _=>t.tr("Apply this change to the selected channel?","对当前渠道应用此操作？"),
        };
        let revision = view.revision;
        let bot_id = bot.id.clone();
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(change.label),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.channel_target() != Some(bot_id.as_str()) || this.overlay.is_some() {
                        return;
                    }
                    let state = &this.live_bots.channel_settings;
                    let Some(view) = state.snapshot.as_ref().filter(|s| s.revision == revision)
                    else {
                        return;
                    };
                    let mut payload = change.payload;
                    payload["confirmed"] = json!(true);
                    payload["revision"] = json!(revision);
                    payload["index"] = json!(change.index);
                    if change.operation == "connect" {
                        let Some(editor) =
                            state.editor.as_ref().filter(|e| e.index == change.index)
                        else {
                            return;
                        };
                        let mut values = vec![];
                        let mut valid = true;
                        for (input, field) in editor
                            .fields
                            .iter()
                            .zip(&view.channels[change.index].fields)
                        {
                            let value = match input {
                                FieldInput::Choice(n) => json!(n),
                                FieldInput::Text(input) => {
                                    let v = input.read(cx);
                                    if v.is_composing() {
                                        return;
                                    }
                                    json!(v.value().trim())
                                }
                            };
                            if field.required && !field.kept && (value.is_null() || value == "") {
                                valid = false;
                            }
                            values.push(value)
                        }
                        if !valid {
                            this.notice(
                                this.theme
                                    .tr("Fill out all required fields.", "请填写所有必填项。"),
                                cx,
                            );
                            return;
                        }
                        payload["fields"] = Value::Array(values);
                    }
                    this.send_channel_settings(change.operation, payload, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_channel_reply_may_only_bind_to_the_selected_bot() {
        let reply = json!({"botId":"one","revision":2,"protectedStore":true,"channels":[]});
        assert!(Snapshot::parse(&reply, "one").is_some());
        assert!(Snapshot::parse(&reply, "other").is_none());
        let malformed = json!({"botId":"one","revision":0,"protectedStore":true,"channels":[]});
        assert!(Snapshot::parse(&malformed, "one").is_none());
    }
}
