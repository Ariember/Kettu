//! Ownership, exclusive agent control, password prompt, and access-revocation
//! UI overlays for local live terminals.

use gpui::{
    AnyElement, Context, Div, FontWeight, Keystroke, MouseButton, Role, div, prelude::*, px,
};

use crate::{
    Workbench,
    keys::matches_binding,
    terminal_live::{Action, Control, Info, Opener, SignInAccountState, SignInBanner, SignInPhase},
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

/// Whether a keystroke is a Ctrl+C foreground interrupt (permitted even while the agent holds
/// exclusive control, matching upstream `holdsTerminalInput` + OwnerBar Stop).
pub(super) fn is_ctrl_c_interrupt(key: &Keystroke, ctrl_c_copy: bool, has_selection: bool) -> bool {
    if !matches_binding(key, "Ctrl+C") {
        return false;
    }
    !(!cfg!(target_os = "macos") && ctrl_c_copy && has_selection)
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn format_terminal_elapsed(created_at_ms: u64, now_ms: u64) -> Option<String> {
    if created_at_ms == 0 || now_ms < created_at_ms {
        return None;
    }
    let secs = (now_ms - created_at_ms) / 1000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            Some(format!("{mins}m"))
        } else {
            Some(format!("{mins}m {rem}s"))
        }
    } else {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            Some(format!("{hours}h"))
        } else {
            Some(format!("{hours}h {mins}m"))
        }
    }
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

/// Ownership, detected local URL, elapsed duration, interrupt, and shared-access strip above a
/// local live terminal viewport.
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
    let has_local_url = info.local_url.is_some();
    if info.opener == Opener::User && !shared_user && !info.agent_asks && !has_local_url {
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
        Opener::User if info.agent_asks => (
            "Key01Icon",
            t.c("attention"),
            if t.zh {
                format!("{agent} 正在请求访问此终端")
            } else {
                format!("{agent} is requesting access")
            },
        ),
        Opener::User => (
            "LinkSquare02Icon",
            t.c("control-on"),
            t.tr("Local server detected", "检测到本地服务").to_owned(),
        ),
    };

    let elapsed = (info.busy && info.exit_code.is_none())
        .then(|| format_terminal_elapsed(info.created_at, now_unix_ms()))
        .flatten();
    let title_note = (!narrow && !info.title.trim().is_empty() && info.title != info.name)
        .then(|| info.title.clone());
    let local_url = info.local_url.clone();
    let can_stop = info.busy
        && info.exit_code.is_none()
        && (info.opener != Opener::User || info.control == Control::Agent || shared_user);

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
            .when_some(title_note, |d, note| {
                d.child(
                    div()
                        .max_w(px(140.0))
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(note),
                )
            })
            .when_some(elapsed, |d, dur| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(dur),
                )
            })
            .when_some(local_url, |d, url| {
                let open_url = url.clone();
                let short = url
                    .strip_prefix("http://")
                    .or_else(|| url.strip_prefix("https://"))
                    .unwrap_or(&url)
                    .to_owned();
                d.child(
                    pane_btn(
                        ("term-live-local-url", tab_id),
                        Some("LinkSquare02Icon"),
                        if narrow {
                            t.tr("Open", "打开").to_owned()
                        } else {
                            short
                        },
                        false,
                        false,
                        t,
                    )
                    .h(px(22.0))
                    .px(px(6.0))
                    .text_size(px(11.0))
                    .role(Role::Button)
                    .aria_label(url)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.request_link(&open_url, window, cx);
                    })),
                )
            })
            .when(can_stop, |d| {
                let stop_label = t.tr("Stop", "停止");
                d.child(
                    pane_btn(
                        ("term-live-owner-stop", tab_id),
                        Some("StopCircleIcon"),
                        stop_label,
                        false,
                        false,
                        t,
                    )
                    .h(px(22.0))
                    .px(px(7.0))
                    .text_size(px(11.0))
                    .bg(t.c("danger-tint"))
                    .border_color(t.c("danger-border"))
                    .text_color(t.c("danger"))
                    .role(Role::Button)
                    .aria_label(stop_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.interrupt_live_terminal(tab_id, cx);
                    })),
                )
            })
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

/// Bottom status strip for an agent sign-in terminal (both project-scoped and home `terminals.signIn`),
/// matching upstream `SignInTerminalDialog` status feedback.
pub(super) fn sign_in_strip(
    tab_id: usize,
    banner: &SignInBanner,
    agent_name: &str,
    home_sign_in: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let (bg, fg, glyph, status_text, is_done) = match banner.phase {
        SignInPhase::Running => (
            t.c("bg-subtle"),
            t.c("text-secondary"),
            "Key01Icon",
            if home_sign_in {
                if t.zh {
                    format!("正在本机主目录运行 {agent_name} 登录命令…")
                } else {
                    format!("Running {agent_name} sign-in in your home folder…")
                }
            } else if t.zh {
                format!("正在运行 {agent_name} 登录命令…")
            } else {
                format!("Running {agent_name} sign-in…")
            },
            false,
        ),
        SignInPhase::Checking => (
            t.c("bg-subtle"),
            t.c("text-secondary"),
            "RefreshIcon",
            if t.zh {
                format!("正在检查 {agent_name} 登录状态…")
            } else {
                format!("Checking {agent_name} account status…")
            },
            false,
        ),
        SignInPhase::Checked => match banner.state {
            SignInAccountState::SignedIn => (
                t.c("success-tint"),
                t.c("success"),
                "CheckmarkCircle02Icon",
                if t.zh {
                    format!("{agent_name} 已登录")
                } else {
                    format!("Signed in to {agent_name}")
                },
                true,
            ),
            SignInAccountState::Required => (
                t.c("warning-tint"),
                t.c("warning"),
                "Alert02Icon",
                if t.zh {
                    format!("{agent_name} 尚未完成登录，可继续操作或关闭重试。")
                } else {
                    format!("{agent_name} is not signed in yet.")
                },
                true,
            ),
            SignInAccountState::Unknown => (
                t.c("bg-subtle"),
                t.c("text-secondary"),
                "ComputerTerminal01Icon",
                if t.zh {
                    format!("{agent_name} 登录命令已结束。")
                } else {
                    format!("{agent_name} sign-in finished.")
                },
                true,
            ),
        },
    };
    let close_label = if is_done {
        t.tr("Close", "关闭")
    } else {
        t.tr("Cancel", "取消")
    };
    row()
        .flex_none()
        .w_full()
        .min_h(px(30.0))
        .px(px(10.0))
        .py(px(5.0))
        .gap(px(8.0))
        .bg(bg)
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(11.5))
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(glyph, 13.0, fg))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(if is_done && banner.state == SignInAccountState::SignedIn {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .child(status_text),
        )
        .child(
            pane_btn(
                ("term-live-signin-close", tab_id),
                None,
                close_label,
                is_done && banner.state == SignInAccountState::SignedIn,
                false,
                t,
            )
            .h(px(22.0))
            .px(px(8.0))
            .text_size(px(11.0))
            .role(Role::Button)
            .aria_label(close_label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.close_live_terminal(Some(tab_id), home_sign_in, cx);
            })),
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
        // Ctrl+C interrupts foreground process even under exclusive lock unless acting as selection copy.
        assert!(is_ctrl_c_interrupt(&key("ctrl-c"), false, false));
        assert!(is_ctrl_c_interrupt(&key("ctrl-c"), true, false));
        if cfg!(not(target_os = "macos")) {
            assert!(!is_ctrl_c_interrupt(&key("ctrl-c"), true, true));
        }
        assert_eq!(format_terminal_elapsed(1_000, 13_000), Some("12s".into()));
        assert_eq!(
            format_terminal_elapsed(1_000, 126_000),
            Some("2m 5s".into())
        );
        assert_eq!(format_terminal_elapsed(0, 10_000), None);
    }
}
