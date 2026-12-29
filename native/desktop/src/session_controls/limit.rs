//! Quota notices use the same session binding as restart and the other live controls.
use super::{PendingOp, view::ghost_button};
use crate::{
    Page, Workbench,
    routines_live::format_timestamp_short,
    ui::{Theme, agents::agent_mark, col, icon, row},
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Stopped,
    OtherModels,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Backup {
    id: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Notice {
    kind: Kind,
    window: String,
    account: String,
    agent: String,
    agent_id: String,
    at: i64,
    resets_at: Option<i64>,
    continues_at: Option<i64>,
    next: Option<String>,
    next_id: Option<String>,
    #[serde(default)]
    cold_cache: bool,
    #[serde(default)]
    reset_passed: bool,
    #[serde(default)]
    held_outside: bool,
    can_switch: bool,
    backup: Option<Backup>,
}

impl Notice {
    fn primary(&self) -> Option<(&'static str, &'static str)> {
        if self.kind == Kind::OtherModels {
            None
        } else if self.continues_at.is_some() {
            Some(("cancel", "session:limitReached.hold.dontContinue"))
        } else if self.reset_passed {
            Some(("retry", "session:limitReached.hold.continueNow"))
        } else {
            Some(("plan", "session:limitReached.hold.continueAtReset"))
        }
    }

    fn period(&self) -> (String, String) {
        (self.agent_id.clone(), self.window.clone())
    }

    fn copy(&self, t: Theme) -> (String, String) {
        let reset = self.resets_at.map(|at| format_timestamp_short(at, t));
        if self.kind == Kind::OtherModels {
            let mut detail = self.account.clone();
            if let Some(time) = reset {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(
                    &t.setting("session:limitReached.resets")
                        .replace("{{time}}", &time),
                );
            }
            return (
                t.setting("session:limitReached.otherModels").to_owned(),
                detail,
            );
        }
        let (title, body) = if let Some(at) = self.continues_at {
            let title = t
                .setting("session:limitReached.hold.waitingTitle")
                .replace("{{time}}", &format_timestamp_short(at, t));
            let key = if self.next.is_some() {
                "session:limitReached.hold.waitingAllExhausted"
            } else if reset.is_some() {
                "session:limitReached.hold.waitingOwn"
            } else {
                "session:limitReached.hold.waitingRetry"
            };
            (title, t.setting(key))
        } else {
            let key = if self.reset_passed {
                "session:limitReached.hold.stoppedAfterReset"
            } else if reset.is_some() {
                "session:limitReached.hold.stoppedWithReset"
            } else {
                "session:limitReached.hold.stoppedUnknown"
            };
            (
                t.setting("session:limitReached.hold.stoppedTitle")
                    .to_owned(),
                t.setting(key),
            )
        };
        let mut name = self.next.as_ref().unwrap_or(&self.agent).clone();
        if t.zh && name.ends_with(|c: char| c.is_ascii_alphanumeric()) {
            name.push(' ');
        }
        let mut body = body
            .replace("{{time}}", reset.as_deref().unwrap_or(""))
            .replace("{{agent}}", &name);
        if self.cold_cache {
            body.push_str(t.tr(
                " Automatic continuation paused because the prompt cache will expire before the reset.",
                "提示缓存会在额度刷新前过期，已暂停自动继续。",
            ));
        }
        (title, body)
    }
}

impl Workbench {
    fn apply_limit_action(
        &mut self,
        id: usize,
        expected: &Notice,
        choice: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.session_controls.is_busy(id)
            || self
                .session_controls
                .row(id)
                .and_then(|row| row.limit_notice.as_ref())
                != Some(expected)
        {
            return;
        }
        let Some(handle) = self.active_session_handle(id) else {
            return;
        };
        let mut request = json!({
            "action":"limitAction", "handle":handle, "choice":choice,
            "at":expected.at, "agent":expected.agent_id,
        });
        if choice == "backup" {
            let Some(backup) = &expected.backup else {
                return;
            };
            request["backup"] = json!(backup.id);
        }
        self.send_control(
            id,
            request,
            PendingOp::LimitAction { id, handle, choice },
            cx,
        );
    }

    pub(super) fn render_limit_notice(
        &self,
        id: usize,
        notice: &Notice,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let session = self.sessions.get(id)?;
        if session.archived
            || session.live.agent_id != notice.agent_id
            || session.live.preview.is_some()
        {
            return None;
        }
        let informational = notice.kind == Kind::OtherModels;
        if informational
            && self.session_controls.muted_limits.get(&notice.period()) == Some(&notice.resets_at)
        {
            return None;
        }
        let t = self.theme;
        let (title, detail) = notice.copy(t);
        let enabled = interactive && !notice.held_outside;
        let mut buttons = row().w_full().min_w_0().gap(px(6.)).flex_wrap();
        if let Some((choice, key)) = notice.primary() {
            let active = enabled || (interactive && choice == "cancel");
            let expected = notice.clone();
            buttons = buttons.child(
                ghost_button(("limit-primary", id), t.setting(key), active, t).when(
                    active,
                    |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.apply_limit_action(id, &expected, choice, cx);
                        }))
                    },
                ),
            );
            if let Some(backup) = &notice.backup {
                let expected = notice.clone();
                let label = t
                    .setting("session:limitReached.retryWithBackup")
                    .replace("{{agent}}", &backup.name);
                buttons = buttons.child(
                    ghost_button(("limit-backup", id), label, enabled, t)
                        .max_w_full()
                        .truncate()
                        .when(enabled, |button| {
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_limit_action(id, &expected, "backup", cx);
                            }))
                        }),
                );
            }
            let switch = enabled && notice.can_switch;
            buttons = buttons.child(
                ghost_button(
                    ("limit-switch", id),
                    t.setting("session:limitReached.hold.switchAgent"),
                    switch,
                    t,
                )
                .when(switch, |button| {
                    button.on_click(cx.listener(move |this, _, window, cx| {
                        this.open_agent_handoff(id, window, cx);
                    }))
                }),
            );
        }
        buttons = buttons.child(
            ghost_button(
                ("limit-usage", id),
                t.setting("session:limitReached.viewUsage"),
                true,
                t,
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.navigate(Page::Usage, window, cx)),
            ),
        );
        if informational {
            let period = notice.period();
            let until = notice.resets_at;
            buttons = buttons.child(
                ghost_button(
                    ("limit-mute", id),
                    t.setting("session:limitReached.mute"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.session_controls
                        .muted_limits
                        .insert(period.clone(), until);
                    cx.notify();
                })),
            );
        }
        let waiting = notice.continues_at.is_some();
        let mark = if informational {
            div()
                .size(px(18.))
                .rounded_full()
                .border_2()
                .border_color(t.c("shell-muted"))
        } else {
            div()
                .relative()
                .size(px(26.))
                .child(agent_mark(
                    notice.next_id.as_deref().unwrap_or(&notice.agent_id),
                    24.,
                    t,
                ))
                .child(
                    row()
                        .absolute()
                        .right(px(-2.))
                        .bottom(px(-1.))
                        .rounded_full()
                        .size(px(14.))
                        .justify_center()
                        .bg(t.c("bg-surface"))
                        .child(icon(
                            if waiting { "Clock01Icon" } else { "PauseIcon" },
                            12.,
                            t.c("tone-amber"),
                        )),
                )
        };
        let body = col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-strong"))
                    .child(title),
            )
            .when(!detail.is_empty(), |b| {
                b.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(detail),
                )
            })
            .when(!informational && !notice.can_switch, |b| {
                b.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting(if notice.held_outside {
                            "session:limitReached.heldOutside"
                        } else {
                            "session:limitReached.noOtherAgent"
                        })),
                )
            })
            .child(buttons.mt(px(4.)));
        Some(
            row()
                .items_start()
                .min_w_0()
                .w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .p(px(if narrow { 10. } else { 14. }))
                .gap(px(10.))
                .child(mark)
                .child(body),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quota_actions_follow_the_schedule_and_clear_when_recovered() {
        let mut row = super::super::SessionRowControls::default();
        let mut payload = json!({"limitNotice":{
            "kind":"stopped", "window":"five_hour", "account":"Account A", "agent":"Codex",
            "agentId":"codex","at":1000, "resetsAt":2000, "continuesAt":2100,
            "next":"Backup", "canSwitch":true, "backup":{"id":"claude-code","name":"Backup"}
        }});
        let current = |r: &super::super::SessionRowControls| {
            r.limit_notice
                .as_ref()
                .and_then(Notice::primary)
                .map(|a| a.0)
        };
        super::super::apply_control_patch(&mut row, &payload);
        assert_eq!(current(&row), Some("cancel"));
        payload["limitNotice"]["continuesAt"] = json!(null);
        super::super::apply_control_patch(&mut row, &payload);
        assert_eq!(current(&row), Some("plan"));
        payload["limitNotice"]["resetPassed"] = json!(true);
        super::super::apply_control_patch(&mut row, &payload);
        assert_eq!(current(&row), Some("retry"));
        super::super::apply_control_patch(&mut row, &json!({"limitNotice":null}));
        assert!(row.limit_notice.is_none());
    }
}
