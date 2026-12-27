//! Custom reminder modal (date/time + optional note + conflict resolution)
//! and floating undo toast for GPUI `--live` mode.

use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Role, Window, anchored, deferred, div, point,
    prelude::*, px,
};
use gpui_component::input::InputState;
use serde_json::{Value, json};

use super::{
    ActionOp, ConflictState, ExpectedReminder, MAX_AHEAD_MS, PendingAction, ReminderModalState,
    ReminderStatus, SessionReminder, available_presets, format_reminder_time, format_short_clock,
    local_offset_at, now_millis, parse_wall_time, split_wall, wall_of,
};
use crate::{
    Workbench,
    catalog::widgets::kettu_input,
    pages::kit::action_btn,
    ui::{col, dialog_shadow, icon, row},
};

impl Workbench {
    pub(crate) fn open_reminder_modal(
        &mut self,
        session_id: String,
        from_due_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || !self.live_reminders.supported() {
            return;
        }
        let t = self.theme;
        let now_ms = now_millis();
        let offset = local_offset_at;
        let existing = self.live_reminders.open_for_session(&session_id).cloned();
        let default_at = existing
            .as_ref()
            .filter(|r| r.status == ReminderStatus::Pending && r.at > now_ms)
            .map(|r| r.at)
            .unwrap_or_else(|| {
                // Default to 1 hour ahead, rounded up to the next 5-minute mark.
                let ahead = now_ms.saturating_add(60 * 60 * 1_000);
                let step = 5 * 60 * 1_000;
                ((ahead + step - 1) / step) * step
            });
        let initial_wall = existing
            .as_ref()
            .filter(|r| r.status == ReminderStatus::Pending && r.at > now_ms)
            .and_then(|r| r.wall.clone())
            .unwrap_or_else(|| wall_of(default_at, offset));
        let (date_val, time_val) = split_wall(&initial_wall).unwrap_or_else(|| {
            let fallback = wall_of(now_ms + 60 * 60 * 1_000, offset);
            split_wall(&fallback).unwrap_or_else(|| ("2026-01-01".into(), "09:00".into()))
        });
        let note_val = existing
            .as_ref()
            .and_then(|r| r.note.clone())
            .unwrap_or_default();
        let session_title = self
            .sessions
            .iter()
            .find(|s| s.live.session_key() == Some(session_id.as_str()))
            .map(|s| s.title.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned());

        let date_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("YYYY-MM-DD");
            input.set_value(date_val, window, cx);
            input
        });
        let time_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("HH:mm");
            input.set_value(time_val, window, cx);
            input
        });
        let note_placeholder = t.tr("What to look at then", "到时候想看什么");
        let note_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(note_placeholder);
            input.set_value(note_val, window, cx);
            input
        });

        let expected = existing.as_ref().map(ExpectedReminder::from_reminder);
        let editing = existing
            .as_ref()
            .filter(|r| r.status == ReminderStatus::Pending)
            .map(SessionReminder::revision);
        let kept_at = existing
            .as_ref()
            .filter(|r| r.status == ReminderStatus::Pending)
            .map(|r| r.at);
        let kept_wall = existing
            .as_ref()
            .filter(|r| r.status == ReminderStatus::Pending)
            .and_then(|r| r.wall.clone());

        self.live_reminders.modal = Some(ReminderModalState {
            session_id,
            session_title,
            editing,
            from_due_id,
            expected,
            kept_at,
            kept_wall,
            date_input,
            time_input,
            note_input,
            validation_error: None,
            conflict: None,
            handled_notice: false,
        });
        cx.notify();
    }

    pub(crate) fn close_reminder_modal(&mut self, cx: &mut Context<Self>) {
        self.live_reminders.modal = None;
        cx.notify();
    }

    pub(super) fn apply_modal_conflict(
        &mut self,
        remote: SessionReminder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.live_reminders.modal.as_mut() else {
            return;
        };
        let offset = local_offset_at;
        let user_date = modal.date_input.read(cx).value().to_string();
        let user_time = modal.time_input.read(cx).value().to_string();
        let user_note = modal.note_input.read(cx).value().to_string();
        let remote_wall = remote
            .wall
            .clone()
            .unwrap_or_else(|| wall_of(remote.at, offset));
        if let Some((d, tm)) = split_wall(&remote_wall) {
            modal.date_input.update(cx, |inp, cx| {
                inp.set_value(d, window, cx);
            });
            modal.time_input.update(cx, |inp, cx| {
                inp.set_value(tm, window, cx);
            });
        }
        modal.note_input.update(cx, |inp, cx| {
            inp.set_value(remote.note.clone().unwrap_or_default(), window, cx);
        });
        modal.expected = Some(ExpectedReminder::from_reminder(&remote));
        modal.editing = (remote.status == ReminderStatus::Pending).then(|| remote.revision());
        modal.kept_at = Some(remote.at);
        modal.kept_wall = remote.wall.clone();
        modal.validation_error = None;
        modal.handled_notice = false;
        modal.conflict = Some(ConflictState {
            remote,
            user_date,
            user_time,
            user_note,
            adopted_remote: true,
        });
    }

    fn apply_modal_preset(&mut self, at: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.live_reminders.modal.as_mut() else {
            return;
        };
        let wall = wall_of(at, local_offset_at);
        if let Some((d, tm)) = split_wall(&wall) {
            modal.date_input.update(cx, |inp, cx| {
                inp.set_value(d, window, cx);
            });
            modal.time_input.update(cx, |inp, cx| {
                inp.set_value(tm, window, cx);
            });
        }
        modal.validation_error = None;
        if let Some(conflict) = modal.conflict.as_mut() {
            conflict.adopted_remote = false;
        }
        cx.notify();
    }

    fn restore_modal_user_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.live_reminders.modal.as_mut() else {
            return;
        };
        let Some(conflict) = modal.conflict.as_mut() else {
            return;
        };
        let d = conflict.user_date.clone();
        let tm = conflict.user_time.clone();
        let note = conflict.user_note.clone();
        conflict.adopted_remote = false;
        modal.date_input.update(cx, |inp, cx| {
            inp.set_value(d, window, cx);
        });
        modal.time_input.update(cx, |inp, cx| {
            inp.set_value(tm, window, cx);
        });
        modal.note_input.update(cx, |inp, cx| {
            inp.set_value(note, window, cx);
        });
        modal.validation_error = None;
        cx.notify();
    }

    pub(crate) fn submit_reminder_modal(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_reminders.busy() {
            return;
        }
        let t = self.theme;
        let now_ms = now_millis();
        let offset = local_offset_at;
        let Some(modal) = self.live_reminders.modal.as_mut() else {
            return;
        };
        let date_str = modal.date_input.read(cx).value().trim().to_owned();
        let time_str = modal.time_input.read(cx).value().trim().to_owned();
        let note_str = modal.note_input.read(cx).value().trim().to_owned();
        let wall = format!("{date_str}T{time_str}");

        // Implement `pickedMoment` semantics: preserve kept timestamp when wall clock is unchanged.
        let (at, send_wall) = if let Some(kept_at) = modal.kept_at
            && wall_of(kept_at, offset) == wall
        {
            (kept_at, modal.kept_wall.clone())
        } else {
            let Some(parsed_at) = parse_wall_time(&wall, offset) else {
                modal.validation_error = Some(
                    t.tr(
                        "Enter date as YYYY-MM-DD and time as HH:mm.",
                        "请按 YYYY-MM-DD 输入日期、按 HH:mm 输入时间。",
                    )
                    .to_owned(),
                );
                cx.notify();
                return;
            };
            (parsed_at, Some(wall))
        };

        if at <= now_ms {
            modal.validation_error =
                Some(t.tr("That time has passed", "这个时间已经过了").to_owned());
            cx.notify();
            return;
        }
        if at > now_ms.saturating_add(MAX_AHEAD_MS) {
            modal.validation_error = Some(
                t.tr("That time is too far away", "这个时间太远了")
                    .to_owned(),
            );
            cx.notify();
            return;
        }

        modal.validation_error = None;
        let session_id = modal.session_id.clone();
        let from_due_id = modal.from_due_id.clone();
        let expected = modal.expected.clone();

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("set"));
        payload.insert("sessionId".into(), json!(session_id));
        payload.insert("at".into(), json!(at));
        if let Some(w) = send_wall {
            payload.insert("wall".into(), json!(w));
        }
        // Always send `note` from modal so clearing the field clears the note on the host.
        payload.insert("note".into(), json!(note_str));
        if let Some(due_id) = from_due_id {
            payload.insert("id".into(), json!(due_id));
        }
        if let Some(exp) = expected {
            if let Ok(v) = serde_json::to_value(exp) {
                payload.insert("expected".into(), v);
            }
        } else {
            payload.insert("expected".into(), Value::Null);
        }

        let id = self.active;
        if let Some(token) = self.send_service("reminders", id, Value::Object(payload), cx) {
            self.live_reminders.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Set {
                    session_id,
                    from_modal: true,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn render_reminder_modal(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.live_reminders.modal.as_ref()?;
        let t = self.theme;
        let now_ms = now_millis();
        let offset = local_offset_at;
        let presets = available_presets(now_ms, offset);
        let busy = self.live_reminders.busy();
        let cancel = modal.editing.clone();
        let vp = window.viewport_size();

        let conflict_banner = modal.conflict.as_ref().map(|c| {
            let remote_when = format_reminder_time(c.remote.at, now_ms, offset, t.zh);
            let detail = if c.adopted_remote {
                t.tr(
                    "The new time and note are below. Set the reminder again to save.",
                    "下面是新的时间和备注，再点一次「设置提醒」才会保存。",
                )
                .to_owned()
            } else if t.zh {
                format!("现在定在{remote_when}，点「设置提醒」会换成下面填的。")
            } else {
                format!("It is now set for {remote_when}. Setting the reminder replaces that.")
            };
            let mine_text = format!("{} {}", c.user_date, c.user_time);
            col()
                .p(px(10.))
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("warning"))
                .bg(t.c("warning-tint"))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("AlertCircleIcon", 14., t.c("warning")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Changed on another device", "在别的设备上改过")),
                        ),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.c("text-secondary"))
                        .child(detail),
                )
                .when(c.adopted_remote, |el| {
                    let mine_lbl = if t.zh {
                        format!("你刚才填的：{mine_text}")
                    } else {
                        format!("You entered: {mine_text}")
                    };
                    el.child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(mine_lbl),
                            )
                            .child(
                                action_btn(
                                    "rem-modal-use-mine",
                                    None,
                                    t.tr("Use mine", "用我填的"),
                                    false,
                                    t,
                                )
                                .h(px(24.))
                                .text_size(px(11.5))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.restore_modal_user_entry(window, cx);
                                    },
                                )),
                            ),
                    )
                })
        });

        let handled_banner = modal.handled_notice.then(|| {
            row()
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-subtle"))
                .child(icon("InformationCircleIcon", 14., t.c("text-secondary")))
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .child(t.tr("This reminder was already handled", "这条提醒已经处理过了")),
                )
        });

        let preset_chips =
            row()
                .flex_wrap()
                .gap(px(6.))
                .children(presets.into_iter().enumerate().map(|(idx, target)| {
                    let clock = format_short_clock(target.at, offset);
                    let label = format!("{} · {clock}", target.preset.label(t));
                    let at = target.at;
                    row()
                        .id(("rem-modal-preset", idx))
                        .role(Role::Button)
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-subtle"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_modal_preset(at, window, cx);
                        }))
                        .child(label)
                }));

        let dialog = col()
            .id("reminder-modal")
            .role(Role::Dialog)
            .aria_label(t.tr("Remind me later", "稍后提醒"))
            .w(px((vp.width.as_f32() - 32.).clamp(300., 430.)))
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("shell-card"))
            .shadow(dialog_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .justify_between()
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("Clock01Icon", 15., t.c("text-primary")))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr("Remind me later", "稍后提醒")),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(modal.session_title.clone()),
                            ),
                    )
                    .child(
                        row()
                            .id("rem-modal-close")
                            .role(Role::Button)
                            .aria_label(t.tr("Close", "关闭"))
                            .size(px(26.))
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_reminder_modal(cx);
                            }))
                            .child(icon("Cancel01Icon", 14., t.c("text-secondary"))),
                    ),
            )
            .child(
                col()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(12.))
                    .when_some(conflict_banner, |el, b| el.child(b))
                    .when_some(handled_banner, |el, b| el.child(b))
                    .child(preset_chips)
                    .child(
                        row()
                            .gap(px(10.))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr("Date", "日期")),
                                    )
                                    .child(kettu_input(
                                        &modal.date_input,
                                        Some("Calendar03Icon"),
                                        false,
                                        32.,
                                        t,
                                    )),
                            )
                            .child(
                                col()
                                    .w(px(130.))
                                    .flex_shrink_0()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr("Time", "时间")),
                                    )
                                    .child(kettu_input(
                                        &modal.time_input,
                                        Some("Clock01Icon"),
                                        false,
                                        32.,
                                        t,
                                    )),
                            ),
                    )
                    .child(
                        col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Note (optional)", "备注（可选）")),
                            )
                            .child(kettu_input(&modal.note_input, None, true, 32., t)),
                    )
                    .when_some(modal.validation_error.as_ref(), |el, err| {
                        el.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.))
                                .text_color(t.c("danger"))
                                .child(err.clone()),
                        )
                    })
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "It only reminds you. It wakes no agent and uses no tokens.",
                                "到点只提醒你，不唤醒智能体，也不用 Token。",
                            )),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        crate::ui::test_target(row(), "rem-modal-cancel-existing").when_some(
                            cancel,
                            |r, revision| {
                                r.child(
                                    action_btn(
                                        "rem-modal-cancel-existing",
                                        None,
                                        t.tr("Cancel reminder", "取消提醒"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.cancel_session_reminder(revision.clone(), cx);
                                        },
                                    )),
                                )
                            },
                        ),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                action_btn(
                                    "rem-modal-dismiss",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.close_reminder_modal(cx);
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "rem-modal-submit",
                                    Some("Clock01Icon"),
                                    t.tr("Set reminder", "设置提醒"),
                                    true,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.submit_reminder_modal(window, cx);
                                    },
                                )),
                            ),
                    ),
            );

        let backdrop = row()
            .id("reminder-modal-backdrop")
            .w(vp.width)
            .h(vp.height)
            .justify_center()
            .items_center()
            .p(px(16.))
            .occlude()
            .bg(t.c("shell-scrim"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_reminder_modal(cx);
                }),
            )
            .child(dialog);

        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(backdrop))
                .with_priority(180)
                .into_any_element(),
        )
    }

    pub(crate) fn render_reminder_undo_toast(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let toast = self.live_reminders.undo_toast.as_ref()?;
        let t = self.theme;
        let vp = window.viewport_size();
        let has_undo = toast.undo.is_some();
        let busy = self.live_reminders.busy();

        let pill = row()
            .id("reminder-undo-toast")
            .role(Role::Status)
            .max_w(px((vp.width.as_f32() - 32.).clamp(220., 440.)))
            .px(px(12.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .shadow(dialog_shadow(t))
            .occlude()
            .child(icon("Clock01Icon", 14., t.c("text-secondary")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(t.c("text-primary"))
                    .child(toast.message.clone()),
            )
            .when(has_undo, |el| {
                el.child(
                    action_btn(
                        "rem-toast-undo",
                        Some("ArrowTurnBackwardIcon"),
                        t.tr("Undo", "撤销"),
                        false,
                        t,
                    )
                    .h(px(24.))
                    .text_size(px(11.5))
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.undo_session_reminder(cx);
                    })),
                )
            })
            .child(
                row()
                    .id("rem-toast-close")
                    .role(Role::Button)
                    .aria_label(t.tr("Close", "关闭"))
                    .size(px(20.))
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_reminder_toast(cx);
                    }))
                    .child(icon("Cancel01Icon", 12., t.c("text-tertiary"))),
            );

        let container = row().w(vp.width).justify_center().child(pill);

        Some(
            deferred(
                anchored()
                    .position(point(px(0.), px((vp.height.as_f32() - 64.).max(16.))))
                    .child(container),
            )
            .with_priority(170)
            .into_any_element(),
        )
    }
}
