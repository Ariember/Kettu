//! Ownership, exclusive agent control, password prompt, and access-revocation
//! UI overlays for local live terminals.

use gpui::{
    AnyElement, Context, Div, FontWeight, Keystroke, MouseButton, Role, div, prelude::*, px,
};

use crate::{
    Workbench,
    keys::matches_binding,
    terminal_live::{Action, Control, Info, Opener},
    ui::{Theme, col, icon, row},
};

use super::pane_btn;

const NARROW_VIEWPORT: f32 = 340.0;

/// Whether a keystroke is a bare modifier press that should not trigger a held-input warning.
pub(super) fn is_modifier_only_key(stroke: &Keystroke) -> bool {
    matches!(
        stroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "meta" | "super" | "capslock"
    )
}

/// Whether a keystroke is a read-only terminal action permitted while the agent holds exclusive
/// control (find, copy, select all, scrollback navigation, or Escape).
pub(super) fn is_readonly_terminal_shortcut(
    key: &Keystroke,
    ctrl_c_copy: bool,
    has_selection: bool,
) -> bool {
    if matches_binding(key, "Mod+F")
        || (!cfg!(target_os = "macos") && matches_binding(key, "Ctrl+Shift+F"))
        || matches_binding(key, "Esc")
        || matches_binding(key, "Shift+PageUp")
        || matches_binding(key, "Shift+PageDown")
        || matches_binding(key, "Shift+Home")
        || matches_binding(key, "Shift+End")
    {
        return true;
    }
    let is_copy = (!cfg!(target_os = "macos")
        && (matches_binding(key, "Ctrl+Shift+C") || matches_binding(key, "Ctrl+Insert")))
        || (cfg!(target_os = "macos") && matches_binding(key, "Mod+C"))
        || (!cfg!(target_os = "macos")
            && ctrl_c_copy
            && matches_binding(key, "Ctrl+C")
            && has_selection);
    if is_copy {
        return true;
    }
    cfg!(target_os = "macos") && matches_binding(key, "Mod+A")
}

/// Compact status badge drawn inside each live terminal tab.
pub(super) fn tab_badge(info: &Info, remote: bool, t: Theme) -> Option<AnyElement> {
    if !remote {
        if info.waiting_password {
            return Some(icon("LockPasswordIcon", 11.5, t.c("warning")).into_any_element());
        }
        if info.agent_asks || info.control == Control::Asks {
            return Some(
                div()
                    .flex_none()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(t.c("attention-dot"))
                    .into_any_element(),
            );
        }
        if info.control == Control::Agent {
            return Some(
                div()
                    .flex_none()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(t.c("control-light-1"))
                    .into_any_element(),
            );
        }
        if info.control == Control::You {
            return Some(
                div()
                    .flex_none()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(t.c("control-on"))
                    .into_any_element(),
            );
        }
        if info.is_shared_user_terminal() {
            return Some(icon("Shield01Icon", 11.0, t.c("control-on")).into_any_element());
        }
    }
    info.busy.then(|| {
        div()
            .flex_none()
            .size(px(5.0))
            .rounded_full()
            .bg(t.c("control-on"))
            .into_any_element()
    })
}

/// Ownership and shared-access strip above a local live terminal viewport.
#[allow(clippy::too_many_arguments)]
pub(super) fn owner_strip(
    tab_id: usize,
    info: &Info,
    agent: &str,
    pending_control: Option<Action>,
    pane_width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let shared_user = info.is_shared_user_terminal();
    if info.opener == Opener::User && !shared_user && !info.agent_asks {
        return None;
    }

    let narrow = pane_width < NARROW_VIEWPORT;
    let (glyph, glyph_color, summary) = match info.opener {
        Opener::Agent => (
            "ComputerTerminal01Icon",
            t.c("control-light-1"),
            if t.zh {
                format!("由 {agent} 启动")
            } else {
                format!("Started by {agent}")
            },
        ),
        Opener::Reply => (
            "PlayIcon",
            t.c("success"),
            if t.zh {
                format!("从 {agent} 的回复运行")
            } else {
                format!("Run from {agent}’s reply")
            },
        ),
        Opener::User if shared_user => (
            "Shield01Icon",
            t.c("control-on"),
            if t.zh {
                format!("已共享给 {agent}")
            } else {
                format!("Shared with {agent}")
            },
        ),
        Opener::User => (
            "Key01Icon",
            t.c("attention"),
            if t.zh {
                format!("{agent} 正在请求访问此终端")
            } else {
                format!("{agent} is requesting access")
            },
        ),
    };

    let revoking = pending_control == Some(Action::RevokeAccess);
    let control_busy = pending_control.is_some();
    let revoke_label = if revoking {
        t.tr("Revoking…", "撤销中…")
    } else if narrow {
        t.tr("Revoke", "撤权")
    } else {
        t.tr("Revoke access", "撤销访问")
    };

    Some(
        row()
            .flex_none()
            .w_full()
            .min_h(px(30.0))
            .px(px(8.0))
            .py(px(4.0))
            .gap(px(6.0))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(11.5))
            .text_color(t.c("text-secondary"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon(glyph, 12.5, glyph_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(summary),
            )
            .when(
                info.agent_asks && (info.opener != Opener::User || shared_user),
                |d| {
                    d.child(
                        row()
                            .flex_none()
                            .h(px(20.0))
                            .px(px(6.0))
                            .gap(px(4.0))
                            .rounded(px(999.0))
                            .bg(t.c("warning-tint"))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("attention"))
                            .child(icon("Key01Icon", 11.0, t.c("attention")))
                            .child(t.tr("Requesting access", "请求访问中")),
                    )
                },
            )
            .when(shared_user, |d| {
                d.child(
                    pane_btn(
                        ("term-live-revoke", tab_id),
                        Some("Shield01Icon"),
                        revoke_label,
                        false,
                        control_busy,
                        t,
                    )
                    .h(px(22.0))
                    .px(px(7.0))
                    .text_size(px(11.0))
                    .role(Role::Button)
                    .aria_label(t.tr("Revoke access", "撤销访问"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !control_busy {
                            this.revoke_live_terminal_access(tab_id, cx);
                        }
                    })),
                )
            }),
    )
}

/// Bottom strip shown while a terminal program waits for a password.
pub(super) fn password_strip(info: &Info, agent: &str, pane_width: f32, t: Theme) -> Option<Div> {
    if !info.waiting_password || info.exit_code.is_some() {
        return None;
    }
    let text = if pane_width < NARROW_VIEWPORT {
        t.tr("Type password and press Enter", "在此输入密码并按回车")
            .to_owned()
    } else if t.zh {
        format!("在这里输入密码，按回车 · 输入时不显示，{agent} 也看不到")
    } else {
        format!("Type the password here and press Enter · Hidden from {agent}")
    };
    Some(
        row()
            .flex_none()
            .w_full()
            .min_h(px(28.0))
            .px(px(10.0))
            .py(px(5.0))
            .gap(px(6.0))
            .bg(t.c("warning-tint"))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(11.5))
            .text_color(t.c("warning"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon("LockPasswordIcon", 13.0, t.c("warning")))
            .child(div().flex_1().min_w_0().child(text)),
    )
}

/// Floating control pill (Take over / Hand back / Done) and held-input prompt over a local live
/// terminal viewport.
#[allow(clippy::too_many_arguments)]
pub(super) fn control_overlay(
    tab_id: usize,
    info: &Info,
    agent: &str,
    pending_control: Option<Action>,
    held_notice: bool,
    bottom_offset: f32,
    pane_width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if info.exit_code.is_some() || info.control == Control::Idle {
        return None;
    }
    let narrow = pane_width < NARROW_VIEWPORT;
    let busy = pending_control.is_some();

    let held_bubble = (held_notice && info.control == Control::Agent).then(|| {
        let title = if t.zh {
            format!("{agent} 正在使用这个终端。")
        } else {
            format!("{agent} is using this terminal.")
        };
        let hint = t.tr("Take over to type here.", "接管后才能在这里输入。");
        row()
            .id(("term-live-held-bubble", tab_id))
            .max_w(px((pane_width - 20.0).max(200.0)))
            .px(px(10.0))
            .py(px(7.0))
            .gap(px(8.0))
            .rounded(px(10.0))
            .occlude()
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-strong"))
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-secondary"))
                            .child(hint),
                    ),
            )
            .child(
                row()
                    .id(("term-live-held-dismiss", tab_id))
                    .role(Role::Button)
                    .aria_label(t.tr("Dismiss", "关闭"))
                    .flex_none()
                    .size(px(20.0))
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active)
                            && panel.held_input_notice == Some(tab_id)
                        {
                            panel.held_input_notice = None;
                            cx.notify();
                        }
                    }))
                    .child(icon("Cancel01Icon", 11.0, t.c("text-tertiary"))),
            )
    });

    let pill = match info.control {
        Control::Idle => return None,
        Control::Agent => {
            let label = if narrow {
                if t.zh {
                    format!("{agent} 使用中")
                } else {
                    format!("{agent} in control")
                }
            } else if t.zh {
                format!("{agent} 正在使用这个终端")
            } else {
                format!("{agent} is using this terminal")
            };
            let btn_label = if pending_control == Some(Action::TakeOver) {
                t.tr("Taking over…", "接管中…")
            } else {
                t.tr("Take over", "接管")
            };
            row()
                .id(("term-live-control-pill", tab_id))
                .max_w(px((pane_width - 20.0).max(180.0)))
                .min_h(px(32.0))
                .pl(px(10.0))
                .pr(px(5.0))
                .py(px(4.0))
                .gap(px(8.0))
                .rounded(px(12.0))
                .occlude()
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("control-light-1"))
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .size(px(7.0))
                        .rounded_full()
                        .bg(t.c("control-light-1")),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(label),
                )
                .child(
                    pane_btn(
                        ("term-live-take-over", tab_id),
                        Some("Cursor02Icon"),
                        btn_label,
                        true,
                        busy,
                        t,
                    )
                    .h(px(24.0))
                    .px(px(8.0))
                    .role(Role::Button)
                    .aria_label(btn_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !busy {
                            this.take_over_live_terminal(tab_id, cx);
                        }
                    })),
                )
        }
        Control::You => {
            let label = if narrow {
                t.tr("You took over", "你已接管").to_owned()
            } else if t.zh {
                format!("你在用这个终端 · {agent} 在等")
            } else {
                format!("You have this terminal · {agent} is waiting")
            };
            let btn_label = if pending_control == Some(Action::HandBack) {
                t.tr("Handing back…", "交还中…")
            } else {
                t.tr("Hand back", "交还")
            };
            row()
                .id(("term-live-control-pill", tab_id))
                .max_w(px((pane_width - 20.0).max(180.0)))
                .min_h(px(32.0))
                .pl(px(10.0))
                .pr(px(5.0))
                .py(px(4.0))
                .gap(px(8.0))
                .rounded(px(12.0))
                .occlude()
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("control-on"))
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon("Cursor02Icon", 13.0, t.c("control-on")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(label),
                )
                .child(
                    pane_btn(
                        ("term-live-hand-back", tab_id),
                        Some("ArrowTurnBackwardIcon"),
                        btn_label,
                        false,
                        busy,
                        t,
                    )
                    .h(px(24.0))
                    .px(px(8.0))
                    .role(Role::Button)
                    .aria_label(btn_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !busy {
                            this.hand_back_live_terminal(tab_id, cx);
                        }
                    })),
                )
        }
        Control::Asks => {
            let label = if narrow {
                t.tr("Your turn here", "请你操作").to_owned()
            } else if t.zh {
                format!("{agent} 需要你在这里操作")
            } else {
                format!("{agent} needs you here")
            };
            let btn_label = if pending_control == Some(Action::HandBack) {
                t.tr("Handing back…", "交还中…")
            } else {
                t.tr("Done", "完成")
            };
            row()
                .id(("term-live-control-pill", tab_id))
                .max_w(px((pane_width - 20.0).max(180.0)))
                .min_h(px(32.0))
                .pl(px(10.0))
                .pr(px(5.0))
                .py(px(4.0))
                .gap(px(8.0))
                .rounded(px(12.0))
                .occlude()
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("attention"))
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon("Key01Icon", 13.0, t.c("attention")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(label),
                )
                .child(
                    pane_btn(
                        ("term-live-done", tab_id),
                        Some("Tick02Icon"),
                        btn_label,
                        true,
                        busy,
                        t,
                    )
                    .h(px(24.0))
                    .px(px(8.0))
                    .role(Role::Button)
                    .aria_label(btn_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !busy {
                            this.hand_back_live_terminal(tab_id, cx);
                        }
                    })),
                )
        }
    };

    Some(
        col()
            .absolute()
            .left(px(10.0))
            .right(px(10.0))
            .bottom(px(bottom_offset))
            .items_center()
            .gap(px(6.0))
            .when_some(held_bubble, |d, bubble| d.child(bubble))
            .child(pill),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(spec: &'static str) -> Keystroke {
        Keystroke::parse(spec).unwrap()
    }

    #[test]
    fn exclusive_agent_lock_permits_readonly_navigation_and_blocks_writes() {
        assert!(is_readonly_terminal_shortcut(&key("escape"), false, false));
        assert!(is_readonly_terminal_shortcut(
            &key("shift-pageup"),
            false,
            false
        ));
        assert!(is_readonly_terminal_shortcut(
            &key("shift-end"),
            false,
            false
        ));
        assert!(!is_readonly_terminal_shortcut(&key("a"), false, false));
        assert!(!is_readonly_terminal_shortcut(&key("enter"), false, false));
        assert!(!is_readonly_terminal_shortcut(&key("ctrl-c"), false, false));
        assert!(!is_readonly_terminal_shortcut(
            &key("ctrl-shift-v"),
            false,
            false
        ));
    }
}
