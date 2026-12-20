//! The About page delegates GitHub stars to the local Git service. A browser
//! hand-off never changes the button to Starred.
use crate::{
    Workbench,
    actions::Overlay,
    settings::{SectionId, controls::secondary_btn},
    ui::{icon, row},
};
use gpui::{Context, Div, PromptButton, PromptLevel, Stateful, Window, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize)]
struct Snapshot {
    gh: Option<bool>,
    starred: bool,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Status,
    Add,
    Opened,
}

#[derive(Default)]
pub(crate) struct State {
    snapshot: Option<Snapshot>,
    pending: Option<(u32, Action)>,
    failed: bool,
}

impl State {
    fn accept(&mut self, value: &Value) -> bool {
        let Ok(next) = serde_json::from_value::<Snapshot>(value.clone()) else {
            return false;
        };
        if next.revision == 0 {
            return false;
        }
        if self.snapshot.is_none_or(|s| next.revision >= s.revision) {
            self.snapshot = Some(next);
            self.failed = false;
        }
        true
    }

    fn can_add(&self, revision: u64) -> bool {
        self.pending.is_none()
            && !self.failed
            && self
                .snapshot
                .is_some_and(|v| v.gh == Some(true) && !v.starred && v.revision == revision)
    }
}

impl Workbench {
    fn star_active(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::About
            && self.live.is_some()
            && self.services_ready()
            && !self.is_remote_workspace()
    }

    fn send_star(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.star_active() || self.live_settings.system.star.pending.is_some() {
            return;
        }
        let payload = match action {
            Action::Status => json!({"action":"repositoryStar","operation":"status"}),
            Action::Add | Action::Opened => {
                let Some(current) = self.live_settings.system.star.snapshot else {
                    return;
                };
                json!({"action":"repositoryStar","operation":if action == Action::Add {"add"} else {"opened"},
                    "revision":current.revision,"confirmed":true})
            }
        };
        let request = self.send_service("settings", self.active, payload, cx);
        let state = &mut self.live_settings.system.star;
        state.pending = request.map(|token| (token, action));
        state.failed = request.is_none();
        cx.notify();
    }

    pub(crate) fn receive_star(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.system.star;
        let data = result.as_ref().ok();
        if token == 0 {
            if let Some(event) = data.filter(|v| v["event"] == "repositoryStar") {
                if state.accept(event) {
                    cx.notify();
                }
                return true;
            }
            return false;
        }
        let Some((_, action)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        if action == Action::Opened {
            if !data.is_some_and(|v| v["recorded"] == true) {
                self.notice(
                    self.theme.tr(
                        "Could not save the GitHub prompt preference.",
                        "无法保存 GitHub 提示偏好。",
                    ),
                    cx,
                );
            }
        } else if !data.is_some_and(|v| state.accept(v)) {
            state.failed = true;
            if action == Action::Add {
                self.notice(
                    self.theme.tr(
                        "Could not verify the star. Open GitHub to check.",
                        "无法确认 Star 结果，请打开 GitHub 查看。",
                    ),
                    cx,
                );
            }
        } else if action == Action::Add
            && data.is_some_and(|v| v["browser"] == true)
            && self.star_active()
        {
            self.open_star_repository(cx);
            self.send_star(Action::Opened, cx);
        }
        cx.notify();
        true
    }

    fn request_star(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.live_settings.system.star;
        if state.pending.is_some() || state.snapshot.is_some_and(|s| s.starred) {
            return;
        }
        let Some(snapshot) = state
            .snapshot
            .filter(|s| self.star_active() && state.can_add(s.revision))
        else {
            let record = !state.failed && state.snapshot.is_some();
            self.open_star_repository(cx);
            if record {
                self.send_star(Action::Opened, cx);
            }
            return;
        };
        let t = self.theme;
        let prompt = window.prompt(
            PromptLevel::Info,
            t.tr(
                "Star Ariember/Kettu on GitHub?",
                "在 GitHub 上给 Ariember/Kettu 点 Star？",
            ),
            Some(t.tr(
                "Use the signed-in GitHub CLI account on this computer.",
                "将使用这台电脑上 GitHub CLI 已登录的账号。",
            )),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new("Star"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.live_settings.system.star.can_add(snapshot.revision) {
                        this.send_star(Action::Add, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn star_button(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = &self.live_settings.system.star;
        if state.snapshot.is_none()
            && state.pending.is_none()
            && !state.failed
            && self.star_active()
        {
            self.send_star(Action::Status, cx);
        }
        let state = &self.live_settings.system.star;
        let t = self.theme;
        let busy = state.pending.is_some_and(|(_, op)| op == Action::Add);
        let done = state.snapshot.is_some_and(|s| s.starred);
        let browser = state.failed || state.snapshot.is_some_and(|s| s.gh == Some(false));
        let disabled = done || state.pending.is_some();
        let hint = if browser || state.snapshot.is_none_or(|s| s.gh != Some(true)) {
            t.tr(
                "Opens Ariember/Kettu on GitHub in your browser",
                "在浏览器里打开 GitHub 上的 Ariember/Kettu",
            )
        } else {
            t.tr(
                "Stars Ariember/Kettu with your GitHub CLI, without opening the browser",
                "用这台电脑上的 GitHub CLI 给 Ariember/Kettu 点 Star，不会打开浏览器",
            )
        };
        let label = if busy {
            t.tr("Starring…", "正在 Star…")
        } else if done {
            t.tr("Starred", "已 Star")
        } else {
            "Star"
        };
        secondary_btn(t, "btn-about-star", "", None, cx, |this, window, cx| {
            this.request_star(window, cx)
        })
        .gap(px(0.))
        .px(px(10.))
        .aria_label(if disabled { label } else { hint })
        .when(disabled, |el| el.tab_stop(false).cursor_default())
        .when(done, |el| el.text_color(t.c("shell-muted")))
        .when(!disabled, |el| {
            el.tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        })
        .child(
            row()
                .gap(px(6.))
                .child(icon(
                    if busy { "RefreshIcon" } else { "StarIcon" },
                    14.,
                    t.c("send"),
                ))
                .child(label)
                .when(browser && !disabled, |el| {
                    el.child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn star_confirmation_is_bound_to_current_cli_state() {
        let mut state = State::default();
        assert!(!state.accept(&json!({"gh":true,"starred":false,"revision":0})));
        assert!(state.accept(&json!({"gh":null,"starred":false,"revision":1})));
        assert!(!state.can_add(1));
        assert!(state.accept(&json!({"gh":true,"starred":false,"revision":2})));
        assert!(state.can_add(2));
        assert!(state.accept(&json!({"gh":false,"starred":false,"revision":3})));
        assert!(state.accept(&json!({"gh":true,"starred":false,"revision":2})));
        assert!(!state.can_add(2));
        assert!(!state.can_add(3));
        assert!(state.accept(&json!({"gh":true,"starred":true,"revision":4})));
        assert!(!state.can_add(4));
    }
}
