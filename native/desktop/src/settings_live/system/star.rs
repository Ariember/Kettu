//! GitHub star actions and prompt surfaces (`star.state`, `star.add`, `star.opened`,
//! `star.dismiss`) delegated to the local agent host. A browser hand-off never marks the
//! repository as Starred, and dismissing a prompt immediately persists `star.dismiss`.

use std::cell::Cell;

use crate::{
    Workbench,
    actions::Overlay,
    catalog::widgets::{BtnSize, BtnVariant, button_base, card_surface, text_medium},
    settings::{SectionId, controls::secondary_btn},
    ui::{icon, row},
};
use gpui::{
    Context, Div, FontWeight, MouseButton, PromptButton, PromptLevel, Stateful, Window, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize)]
struct Snapshot {
    gh: Option<bool>,
    starred: bool,
    revision: u64,
}

#[derive(Clone, Copy, Deserialize)]
struct PromptSnapshot {
    gh: Option<bool>,
    starred: bool,
    card: bool,
    line: bool,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Status,
    Prompt,
    Add,
    Opened,
    Dismiss,
}

#[derive(Default)]
pub(crate) struct State {
    snapshot: Option<Snapshot>,
    pending: Option<(u32, Action)>,
    failed: bool,
    prompt_loaded: bool,
    card: bool,
    line: bool,
    thanking_card: bool,
    thanking_line: bool,
    dismiss_pending: Option<u32>,
    prompt_queued: Cell<bool>,
    palette_waiter: Option<async_channel::Sender<()>>,
    palette_toast: bool,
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
            if next.starred {
                self.card = false;
                self.line = false;
            }
        }
        true
    }

    fn accept_prompt(&mut self, value: &Value) -> bool {
        let Ok(next) = serde_json::from_value::<PromptSnapshot>(value.clone()) else {
            return false;
        };
        if next.revision == 0 {
            return false;
        }
        if self.snapshot.is_none_or(|s| next.revision >= s.revision) {
            self.snapshot = Some(Snapshot {
                gh: next.gh,
                starred: next.starred,
                revision: next.revision,
            });
            self.failed = false;
        }
        self.prompt_loaded = true;
        self.card = next.card && !next.starred;
        self.line = next.line && !next.starred;
        if !next.starred && !self.card && !self.line {
            self.thanking_card = false;
            self.thanking_line = false;
        }
        true
    }

    fn apply_local_dismiss(&mut self) {
        self.card = false;
        self.line = false;
        self.thanking_card = false;
        self.thanking_line = false;
    }

    fn can_add(&self, revision: u64) -> bool {
        self.pending.is_none()
            && !self.failed
            && self
                .snapshot
                .is_some_and(|v| v.gh == Some(true) && !v.starred && v.revision == revision)
    }

    fn is_starred(&self) -> bool {
        self.snapshot.is_some_and(|s| s.starred)
    }

    fn notify_palette_waiter(&mut self) {
        if let Some(tx) = self.palette_waiter.take() {
            let _ = tx.try_send(());
        }
    }

    fn show_card(&self) -> bool {
        self.card || self.thanking_card
    }

    fn show_line(&self) -> bool {
        self.line || self.thanking_line
    }
}

impl Workbench {
    pub(crate) fn is_repository_starred(&self) -> bool {
        self.live_settings.system.star.is_starred()
    }

    /// Upstream `starFromPalette`: checks host `gh` CLI star state when needed,
    /// confirms and stars via `gh` when available, or falls back to opening GitHub
    /// in the browser.
    pub(crate) fn star_from_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.star_service_ready() {
            return;
        }
        let state = &self.live_settings.system.star;
        if state.is_starred() {
            self.notice(
                self.theme
                    .tr("Already starred on GitHub.", "已在 GitHub 上点过 Star。"),
                cx,
            );
            return;
        }
        if state.snapshot.is_some() || state.failed {
            self.live_settings.system.star.palette_toast = true;
            self.request_star(window, cx);
            return;
        }
        if state.palette_waiter.is_some() {
            return;
        }
        let (tx, rx) = async_channel::bounded::<()>(1);
        self.live_settings.system.star.palette_waiter = Some(tx);
        if self.live_settings.system.star.pending.is_none() {
            self.send_star(Action::Status, cx);
            if self.live_settings.system.star.failed {
                self.live_settings.system.star.palette_waiter = None;
                self.live_settings.system.star.palette_toast = true;
                self.request_star(window, cx);
                return;
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            if rx.recv().await.is_ok() {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.finish_palette_star(window, cx);
                });
            }
        })
        .detach();
    }

    fn finish_palette_star(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.live_settings.system.star.palette_waiter = None;
        if !self.star_service_ready() {
            return;
        }
        if self.live_settings.system.star.is_starred() {
            self.notice(
                self.theme
                    .tr("Already starred on GitHub.", "已在 GitHub 上点过 Star。"),
                cx,
            );
            return;
        }
        self.live_settings.system.star.palette_toast = true;
        self.request_star(window, cx);
    }

    fn star_service_ready(&self) -> bool {
        self.live.is_some() && self.services_ready() && !self.is_remote_workspace()
    }

    fn star_active(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::About
            && self.star_service_ready()
    }

    fn send_star(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.star_service_ready() {
            return;
        }
        if action == Action::Status
            && !self.star_active()
            && self.live_settings.system.star.palette_waiter.is_none()
        {
            return;
        }
        if action == Action::Dismiss {
            if self.live_settings.system.star.dismiss_pending.is_some() {
                return;
            }
            self.live_settings.system.star.apply_local_dismiss();
            let payload = json!({"action": "repositoryStar", "operation": "dismiss"});
            if let Some(token) = self.send_service("settings", self.active, payload, cx) {
                self.live_settings.system.star.dismiss_pending = Some(token);
            }
            cx.notify();
            return;
        }
        if self.live_settings.system.star.pending.is_some() {
            return;
        }
        let payload = match action {
            Action::Status => json!({"action":"repositoryStar","operation":"status"}),
            Action::Prompt => json!({"action":"repositoryStar","operation":"prompt"}),
            Action::Add | Action::Opened => {
                let Some(current) = self.live_settings.system.star.snapshot else {
                    return;
                };
                if action == Action::Add {
                    let s = &mut self.live_settings.system.star;
                    s.thanking_card = s.card;
                    s.thanking_line = s.line;
                }
                json!({
                    "action": "repositoryStar",
                    "operation": if action == Action::Add { "add" } else { "opened" },
                    "revision": current.revision,
                    "confirmed": true
                })
            }
            Action::Dismiss => unreachable!(),
        };
        let request = self.send_service("settings", self.active, payload, cx);
        let state = &mut self.live_settings.system.star;
        state.pending = request.map(|token| (token, action));
        if action != Action::Prompt {
            state.failed = request.is_none();
        }
        cx.notify();
    }

    /// Loads the host's GitHub star prompt flags (`card` and `line`) once per session.
    #[allow(dead_code)]
    pub(crate) fn ensure_star_prompt(&mut self, cx: &mut Context<Self>) {
        self.live_settings.system.star.prompt_queued.set(false);
        let state = &self.live_settings.system.star;
        if !self.native_host()
            && !state.prompt_loaded
            && state.pending.is_none()
            && self.star_service_ready()
        {
            self.send_star(Action::Prompt, cx);
        }
    }

    fn queue_star_prompt_load(&self, cx: &mut Context<Self>) {
        let state = &self.live_settings.system.star;
        if !self.native_host()
            && !state.prompt_loaded
            && state.pending.is_none()
            && self.star_service_ready()
            && !state.prompt_queued.replace(true)
        {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| this.ensure_star_prompt(cx));
            });
        }
    }

    /// Dismisses both the sidebar card and New session footer line via `star.dismiss`.
    #[allow(dead_code)]
    pub(crate) fn dismiss_star_prompt(&mut self, cx: &mut Context<Self>) {
        self.send_star(Action::Dismiss, cx);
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
            if let Some(event) = data.filter(|v| v["event"] == "repositoryStarPrompt") {
                if state.accept_prompt(event) {
                    cx.notify();
                }
                return true;
            }
            return false;
        }
        if state.dismiss_pending.take_if(|id| *id == token).is_some() {
            if let Some(val) = data {
                let _ = state.accept_prompt(val);
            } else {
                state.prompt_loaded = false;
                self.notice(
                    self.theme.tr(
                        "Could not save the dismissed GitHub star prompt.",
                        "无法保存关闭 GitHub Star 提示的状态。",
                    ),
                    cx,
                );
            }
            cx.notify();
            return true;
        }
        let Some((_, action)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        if action == Action::Prompt {
            if let Some(val) = data {
                let _ = state.accept_prompt(val);
            }
            state.notify_palette_waiter();
        } else if action == Action::Opened {
            state.palette_toast = false;
            if !data.is_some_and(|v| v["recorded"] == true) {
                self.notice(
                    self.theme.tr(
                        "Could not save the GitHub prompt preference.",
                        "无法保存 GitHub 提示偏好。",
                    ),
                    cx,
                );
            } else {
                state.apply_local_dismiss();
            }
        } else if !data.is_some_and(|v| state.accept(v)) {
            state.failed = true;
            state.thanking_card = false;
            state.thanking_line = false;
            state.palette_toast = false;
            if action == Action::Status {
                state.notify_palette_waiter();
            } else if action == Action::Add {
                self.notice(
                    self.theme.tr(
                        "Could not verify the star. Open GitHub to check.",
                        "无法确认 Star 结果，请打开 GitHub 查看。",
                    ),
                    cx,
                );
            }
        } else if action == Action::Status {
            state.notify_palette_waiter();
        } else if action == Action::Add {
            let show_palette_toast = std::mem::take(&mut state.palette_toast);
            if data.is_some_and(|v| v["browser"] == true) {
                state.thanking_card = false;
                state.thanking_line = false;
                if self.star_service_ready() {
                    self.open_star_repository(cx);
                    self.send_star(Action::Opened, cx);
                }
            } else {
                let thanking = state.thanking_card || state.thanking_line;
                if show_palette_toast && state.is_starred() {
                    self.notice(
                        self.theme.tr(
                            "Starred Ariember/Oinas on GitHub.",
                            "已在 GitHub 上为 Ariember/Oinas 点 Star。",
                        ),
                        cx,
                    );
                }
                if thanking {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(2600))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.live_settings.system.star.thanking_card = false;
                            this.live_settings.system.star.thanking_line = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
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
            .filter(|s| self.star_service_ready() && state.can_add(s.revision))
        else {
            let record = !state.failed && state.snapshot.is_some();
            self.live_settings.system.star.palette_toast = false;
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
                "Star Ariember/Oinas on GitHub?",
                "在 GitHub 上给 Ariember/Oinas 点 Star？",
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
                    } else {
                        this.live_settings.system.star.palette_toast = false;
                    }
                });
            } else {
                let _ = this.update(cx, |this, _| {
                    this.live_settings.system.star.palette_toast = false;
                });
            }
        })
        .detach();
    }

    pub(crate) fn star_button(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = &self.live_settings.system.star;
        if !self.native_host()
            && state.snapshot.is_none()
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
                "Opens Ariember/Oinas on GitHub in your browser",
                "在浏览器里打开 GitHub 上的 Ariember/Oinas",
            )
        } else {
            t.tr(
                "Stars Ariember/Oinas with your GitHub CLI, without opening the browser",
                "用这台电脑上的 GitHub CLI 给 Ariember/Oinas 点 Star，不会打开浏览器",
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

    /// Upstream-aligned one-time sidebar card above the account row with Star & Dismiss (`star.dismiss`).
    #[allow(dead_code)]
    pub(crate) fn star_card(&self, blocked: bool, cx: &mut Context<Self>) -> Option<Div> {
        if blocked || !self.star_service_ready() {
            return None;
        }
        self.queue_star_prompt_load(cx);
        let state = &self.live_settings.system.star;
        if !state.show_card() {
            return None;
        }
        let t = self.theme;
        let busy = state.pending.is_some_and(|(_, op)| op == Action::Add);
        let done = state.snapshot.is_some_and(|s| s.starred);
        let browser = state.failed || state.snapshot.is_some_and(|s| s.gh == Some(false));
        let disabled = done || state.pending.is_some();
        let label = if busy {
            t.tr("Starring…", "正在 Star…")
        } else if done {
            t.tr("Starred", "已 Star")
        } else {
            "Star"
        };

        let mut action_btn = button_base(
            "btn-star-card-action",
            label,
            Some(if busy { "RefreshIcon" } else { "StarIcon" }),
            BtnVariant::Secondary,
            BtnSize::Sm,
            t,
        )
        .w_full()
        .when(disabled, |el| el.opacity(0.65).cursor_default());
        if browser && !disabled {
            action_btn = action_btn.child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")));
        }
        if !disabled {
            action_btn = action_btn.on_click(cx.listener(|this, _, window, cx| {
                this.request_star(window, cx);
            }));
        }

        Some(
            card_surface(t)
                .relative()
                .w_full()
                .p(px(11.))
                .gap(px(8.))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            row()
                                .gap(px(5.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-muted"))
                                .child(icon("GithubIcon", 13., t.c("shell-muted")))
                                .child("Ariember/Oinas"),
                        )
                        .when(!done, |el| {
                            el.child(
                                div()
                                    .id("btn-star-card-dismiss")
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Close", "关闭"))
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(999.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(t.c("bg-hover")))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_star_prompt(cx);
                                    }))
                                    .child(icon("Cancel01Icon", 12., t.c("shell-faint"))),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(t.tr(
                            "If you like Oinas, give it a star.",
                            "喜欢 Oinas 的话，给它点一颗 Star 吧。",
                        )))
                        .text_color(if done {
                            t.c("success")
                        } else {
                            t.c("text-primary")
                        })
                        .child(if done {
                            t.tr("Thanks for the star!", "谢谢你的 Star！")
                        } else {
                            t.tr(
                                "If you like Oinas, give it a star.",
                                "喜欢 Oinas 的话，给它点一颗 Star 吧。",
                            )
                        }),
                )
                .child(action_btn),
        )
    }

    /// Upstream-aligned quiet footer line on New session with Star & Dismiss (`star.dismiss`).
    #[allow(dead_code)]
    pub(crate) fn star_line(&self, hidden: bool, cx: &mut Context<Self>) -> Option<Div> {
        if hidden || !self.star_service_ready() {
            return None;
        }
        self.queue_star_prompt_load(cx);
        let state = &self.live_settings.system.star;
        if !state.show_line() {
            return None;
        }
        let t = self.theme;
        let busy = state.pending.is_some_and(|(_, op)| op == Action::Add);
        let done = state.snapshot.is_some_and(|s| s.starred);
        let disabled = done || state.pending.is_some();
        let label = if busy {
            t.tr("Starring…", "正在 Star…")
        } else if done {
            t.tr("Starred", "已 Star")
        } else {
            "Star"
        };

        let mut btn = button_base(
            "btn-star-line-action",
            label,
            Some(if busy { "RefreshIcon" } else { "StarIcon" }),
            BtnVariant::Ghost,
            BtnSize::Xs,
            t,
        )
        .when(disabled, |el| el.opacity(0.65).cursor_default());
        if !disabled {
            btn = btn.on_click(cx.listener(|this, _, window, cx| {
                this.request_star(window, cx);
            }));
        }

        Some(
            row()
                .flex_wrap()
                .justify_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(icon("GithubIcon", 13., t.c("text-tertiary")))
                .child(if done {
                    t.tr("Thank you for the star!", "谢谢你的 Star！")
                } else {
                    t.tr("Oinas is free and open source.", "Oinas 免费开源。")
                })
                .child(btn)
                .when(!done, |el| {
                    el.child(
                        div()
                            .id("btn-star-line-dismiss")
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Close", "关闭"))
                            .w(px(20.))
                            .h(px(20.))
                            .rounded(px(999.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.c("bg-hover")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_star_prompt(cx);
                            }))
                            .child(icon("Cancel01Icon", 11., t.c("shell-faint"))),
                    )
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

    #[test]
    fn star_prompt_and_dismiss_clear_card_line_and_thanking() {
        let mut state = State::default();
        assert!(!state.show_card());
        assert!(!state.show_line());
        assert!(state.accept_prompt(&json!({
            "gh": true,
            "starred": false,
            "card": true,
            "line": true,
            "revision": 1
        })));
        assert!(state.show_card());
        assert!(state.show_line());
        state.thanking_card = true;
        state.apply_local_dismiss();
        assert!(!state.show_card());
        assert!(!state.show_line());
        assert!(!state.thanking_card);
        assert!(state.accept_prompt(&json!({
            "gh": true,
            "starred": true,
            "card": true,
            "line": true,
            "revision": 2
        })));
        assert!(!state.show_card());
        assert!(!state.show_line());
        assert!(!state.prompt_queued.replace(true));
        assert!(state.prompt_queued.replace(true));
        state.prompt_queued.set(false);
        assert!(!state.prompt_queued.get());
    }

    #[test]
    fn palette_waiter_wakes_once_and_tracks_starred_flag_without_network() {
        let mut state = State::default();
        assert!(!state.is_starred());
        let (tx, rx) = async_channel::bounded::<()>(1);
        state.palette_waiter = Some(tx);
        assert!(state.accept(&json!({"gh": true, "starred": false, "revision": 1})));
        assert!(!state.is_starred());
        assert!(state.can_add(1));
        state.notify_palette_waiter();
        assert!(state.palette_waiter.is_none());
        assert_eq!(rx.try_recv(), Ok(()));
        // Second notify is a safe no-op.
        state.notify_palette_waiter();
        assert!(rx.try_recv().is_err());

        assert!(state.accept(&json!({"gh": true, "starred": true, "revision": 2})));
        assert!(state.is_starred());
        assert!(!state.can_add(2));
    }
}
