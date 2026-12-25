//! GPUI Computer Use control bar and inline session status strip.
//! Mirrors upstream `features/computer-overlay/floating-label.tsx` and
//! `features/computer/computer-pane.tsx` using existing theme tokens.

use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Stateful, div, prelude::*, px,
};

use super::{ComputerBarPlacement, ComputerHoldState, format_stop_shortcut_label};
use crate::{
    Workbench,
    layout::{BAND, HEADER},
    ui::{Theme, col, icon, row},
};

fn status_headline(hold: &ComputerHoldState, zh: bool) -> String {
    let agent = hold
        .agent_name
        .as_deref()
        .unwrap_or(if zh { "智能体" } else { "The agent" });
    let target = hold
        .app
        .as_deref()
        .unwrap_or(if zh { "你的电脑" } else { "your computer" });
    let held = hold
        .app
        .as_deref()
        .unwrap_or(if zh { "电脑" } else { "the computer" });

    if let Some(source_host) = hold.source_host_name.as_deref() {
        return if hold.paused {
            if zh {
                format!("你接管了 {held} · 来自 {source_host} 的 {agent} 在等")
            } else {
                format!("You took over {held} · {agent} from {source_host} is waiting")
            }
        } else if zh {
            format!("来自 {source_host} 的 {agent} 正在使用 {target}")
        } else {
            format!("{agent} from {source_host} is using {target}")
        };
    }

    if let Some(target_host) = hold.target_host_name.as_deref() {
        return if hold.paused {
            if zh {
                format!("你接管了 {target_host} 上的 {held} · {agent} 在等")
            } else {
                format!("You took over {held} on {target_host} · {agent} is waiting")
            }
        } else if zh {
            format!("{agent} 正在远端 {target_host} 上使用 {target}")
        } else {
            format!("{agent} is using {target} on {target_host}")
        };
    }

    if hold.paused {
        if zh {
            format!("你接管了 {held} · {agent} 在等")
        } else {
            format!("You took over {held} · {agent} is waiting")
        }
    } else if zh {
        format!("{agent} 正在使用 {target}")
    } else {
        format!("{agent} is using {target}")
    }
}

#[derive(Clone, Copy)]
#[allow(clippy::enum_variant_names)]
enum PillBtnStyle {
    OnAccent,
    OnAccentQuiet,
    OnSurfaceSolid,
    OnSurfaceGhost,
    OnSurfaceDanger,
}

struct BarBtnSpec {
    id: &'static str,
    label: String,
    glyph: Option<&'static str>,
    shortcut: Option<String>,
    style: PillBtnStyle,
    disabled: bool,
}

fn bar_button(
    t: Theme,
    spec: BarBtnSpec,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut gpui::Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let BarBtnSpec {
        id,
        label,
        glyph,
        shortcut,
        style,
        disabled,
    } = spec;
    let (bg, hover_bg, fg) = match style {
        PillBtnStyle::OnAccent => (
            t.c("on-fill").opacity(0.20),
            t.c("on-fill").opacity(0.30),
            t.c("on-fill"),
        ),
        PillBtnStyle::OnAccentQuiet => (
            gpui::transparent_black(),
            t.c("on-fill").opacity(0.14),
            t.c("on-fill"),
        ),
        PillBtnStyle::OnSurfaceSolid => (
            t.c("fill-ink"),
            t.c("fill-ink").opacity(0.86),
            t.c("bg-surface"),
        ),
        PillBtnStyle::OnSurfaceGhost => (
            gpui::transparent_black(),
            t.c("shell-hover"),
            t.c("text-primary"),
        ),
        PillBtnStyle::OnSurfaceDanger => (
            t.c("danger-tint"),
            t.c("danger").opacity(0.18),
            t.c("danger"),
        ),
    };

    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.clone()))
        .h(px(26.))
        .px(px(9.))
        .gap(px(5.))
        .flex_none()
        .rounded(px(8.))
        .bg(bg)
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |el| el.opacity(0.55).cursor_default())
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
        .when_some(glyph, |el, name| el.child(icon(name, 13., fg)))
        .child(SharedString::from(label))
        .when_some(shortcut, |el, keys| {
            el.child(
                div()
                    .ml(px(2.))
                    .text_size(px(t.ui - 2.))
                    .text_color(fg.opacity(0.75))
                    .child(SharedString::from(keys)),
            )
        })
}

impl Workbench {
    /// Root-level global Computer Use control bar shown whenever a background local session,
    /// an incoming remote-host agent, or a session while on another page/overlay holds the
    /// computer. Suppressed when the active chat session already shows the inline session banner
    /// above its composer so the control bar is never duplicated.
    pub(crate) fn render_computer_control_bar(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let ComputerBarPlacement::Global { jump_row } = self.computer_bar_placement() else {
            return None;
        };
        let t = self.theme;
        let hold = self.computer_hold_state();
        let paused = self.computer_hold_paused();
        let busy = self.computer_control_busy();
        let narrow = width < 720.;
        let can_show = self.can_show_computer_app();
        let shortcut = format_stop_shortcut_label(self.configured_stop_shortcut());
        let headline = status_headline(hold, t.zh);

        let pill_bg = if paused {
            t.c("bg-surface")
        } else {
            t.c("control-on")
        };
        let pill_fg = if paused {
            t.c("text-primary")
        } else {
            t.c("on-fill")
        };
        let muted_fg = if paused {
            t.c("text-secondary")
        } else {
            t.c("on-fill").opacity(0.84)
        };

        let mut actions = row().flex_wrap().items_center().gap(px(4.));
        if let Some(bg_row) = jump_row {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-bar-jump-session",
                    label: t.tr("View session", "查看会话").to_owned(),
                    glyph: Some("ArrowRight01Icon"),
                    shortcut: None,
                    style: if paused {
                        PillBtnStyle::OnSurfaceGhost
                    } else {
                        PillBtnStyle::OnAccentQuiet
                    },
                    disabled: false,
                },
                cx,
                move |this, window, cx| this.open_session(bg_row, window, cx),
            ));
        }
        if can_show {
            let show_label = match self.computer_hold_app() {
                Some(app) if !narrow => {
                    if t.zh {
                        format!("定位 {app}")
                    } else {
                        format!("Show {app}")
                    }
                }
                _ => t.tr("Show app", "定位窗口").to_owned(),
            };
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-bar-show",
                    label: show_label,
                    glyph: Some("ArrowUpRight01Icon"),
                    shortcut: None,
                    style: if paused {
                        PillBtnStyle::OnSurfaceGhost
                    } else {
                        PillBtnStyle::OnAccentQuiet
                    },
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.show_computer_app(cx),
            ));
        }
        if paused {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-bar-hand-back",
                    label: t.tr("Hand back", "交还").to_owned(),
                    glyph: None,
                    shortcut: None,
                    style: PillBtnStyle::OnSurfaceSolid,
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.hand_back_computer_use(cx),
            ));
        } else {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-bar-take-over",
                    label: t.tr("Take over", "接管").to_owned(),
                    glyph: None,
                    shortcut: None,
                    style: PillBtnStyle::OnAccent,
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.take_over_computer_use(cx),
            ));
        }
        actions = actions.child(bar_button(
            t,
            BarBtnSpec {
                id: "computer-bar-stop",
                label: if busy {
                    t.tr("Working…", "处理中…").to_owned()
                } else {
                    t.tr("Stop", "停止").to_owned()
                },
                glyph: None,
                shortcut: (!narrow).then_some(shortcut),
                style: if paused {
                    PillBtnStyle::OnSurfaceDanger
                } else {
                    PillBtnStyle::OnAccentQuiet
                },
                disabled: busy,
            },
            cx,
            |this, _, cx| this.stop_session_computer_use(cx),
        ));

        let label_row = row()
            .min_w_0()
            .when(!narrow, |el| el.flex_1())
            .items_center()
            .gap(px(8.))
            .child(icon("ComputerIcon", 15., pill_fg))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pill_fg)
                            .child(SharedString::from(headline)),
                    )
                    .when_some(hold.window_title.as_deref(), |el, title| {
                        if hold.app.as_deref() == Some(title) {
                            el
                        } else {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(muted_fg)
                                    .child(SharedString::from(title.to_owned())),
                            )
                        }
                    }),
            );

        let pill = if narrow {
            col()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .gap(px(8.))
                .child(label_row)
                .child(actions)
        } else {
            row()
                .min_h(px(38.))
                .pl(px(12.))
                .pr(px(6.))
                .py(px(5.))
                .gap(px(10.))
                .items_center()
                .justify_between()
                .child(label_row)
                .child(actions.flex_none())
        }
        .rounded(px(12.))
        .bg(pill_bg)
        .when(paused, |el| {
            el.border_1().border_color(t.c("border-default"))
        })
        .shadow_md();

        let top = BAND.max(HEADER) + if self.has_desktop_viewers() { 50. } else { 8. };
        let max_w = (width - 32.).clamp(240., 680.);
        let mut container = col()
            .id("computer-control-global-bar")
            .absolute()
            .top(px(top))
            .right(px(16.))
            .max_w(px(max_w))
            .gap(px(6.))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(pill);

        if let Some(err) = self.computer_control_error() {
            let err_text = err.to_owned();
            container = container.child(
                row()
                    .id("computer-control-error-banner")
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .shadow_md()
                    .child(icon("AlertCircleIcon", 14., t.c("danger")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(err_text)),
                    )
                    .child(
                        row()
                            .id("computer-control-error-dismiss")
                            .role(Role::Button)
                            .aria_label(t.tr("Dismiss", "关闭"))
                            .cursor_pointer()
                            .size(px(22.))
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(t.c("danger").opacity(0.14)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_computer_control_error(cx);
                            }))
                            .child(icon("Cancel01Icon", 12., t.c("danger"))),
                    ),
            );
        } else if let Some(receipt) = self.computer_control_receipt() {
            container = container.child(
                row()
                    .id("computer-control-receipt-banner")
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(6.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .shadow_sm()
                    .child(icon("CheckmarkCircle02Icon", 13., t.c("success")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-secondary"))
                            .child(SharedString::from(receipt.to_owned())),
                    ),
            );
        }

        Some(container)
    }

    /// Compact inline Computer Use banner rendered above the focused chat session's composer
    /// when the active session itself holds the computer (mutually exclusive with the global
    /// floating control bar).
    pub(crate) fn render_computer_session_banner(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.computer_hold_shown_inline() {
            return None;
        }
        let t = self.theme;
        let hold = self.computer_hold_state();
        let paused = self.computer_hold_paused();
        let busy = self.computer_control_busy();
        let narrow = width < 520.;
        let shortcut = format_stop_shortcut_label(self.configured_stop_shortcut());
        let headline = status_headline(hold, t.zh);

        let mut actions = row().flex_wrap().flex_shrink_0().items_center().gap(px(4.));
        if self.can_show_computer_app() {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-inline-show",
                    label: t.tr("Show app", "定位窗口").to_owned(),
                    glyph: Some("ArrowUpRight01Icon"),
                    shortcut: None,
                    style: PillBtnStyle::OnSurfaceGhost,
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.show_computer_app(cx),
            ));
        }
        if paused {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-inline-hand-back",
                    label: t.tr("Hand back", "交还").to_owned(),
                    glyph: None,
                    shortcut: None,
                    style: PillBtnStyle::OnSurfaceSolid,
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.hand_back_computer_use(cx),
            ));
        } else {
            actions = actions.child(bar_button(
                t,
                BarBtnSpec {
                    id: "computer-inline-take-over",
                    label: t.tr("Take over", "接管").to_owned(),
                    glyph: None,
                    shortcut: None,
                    style: PillBtnStyle::OnSurfaceGhost,
                    disabled: busy,
                },
                cx,
                |this, _, cx| this.take_over_computer_use(cx),
            ));
        }
        actions = actions.child(bar_button(
            t,
            BarBtnSpec {
                id: "computer-inline-stop",
                label: if busy {
                    t.tr("Working…", "处理中…").to_owned()
                } else {
                    t.tr("Stop", "停止").to_owned()
                },
                glyph: None,
                shortcut: (!narrow).then_some(shortcut),
                style: PillBtnStyle::OnSurfaceDanger,
                disabled: busy,
            },
            cx,
            |this, _, cx| this.stop_session_computer_use(cx),
        ));

        let title_block = row()
            .min_w_0()
            .when(!narrow, |el| el.flex_1())
            .items_center()
            .gap(px(8.))
            .child(icon(
                "ComputerIcon",
                14.,
                if paused {
                    t.c("text-secondary")
                } else {
                    t.c("control-on")
                },
            ))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(SharedString::from(headline)),
                    )
                    .when_some(hold.window_title.as_deref(), |el, title| {
                        if hold.app.as_deref() == Some(title) {
                            el
                        } else {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("text-secondary"))
                                    .child(SharedString::from(title.to_owned())),
                            )
                        }
                    }),
            );

        let main_strip = if narrow {
            col()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .gap(px(6.))
                .child(title_block)
                .child(actions)
        } else {
            row()
                .w_full()
                .min_h(px(36.))
                .px(px(12.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .justify_between()
                .child(title_block)
                .child(actions)
        }
        .rounded(px(10.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(if paused {
            t.c("border-default")
        } else {
            t.c("control-on").opacity(0.45)
        });

        let mut container = col().w_full().gap(px(6.)).child(main_strip);
        if let Some(err) = self.computer_control_error() {
            let err_text = err.to_owned();
            container = container.child(
                row()
                    .id("computer-inline-error-banner")
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .child(icon("AlertCircleIcon", 14., t.c("danger")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(err_text)),
                    )
                    .child(
                        row()
                            .id("computer-inline-error-dismiss")
                            .role(Role::Button)
                            .aria_label(t.tr("Dismiss", "关闭"))
                            .cursor_pointer()
                            .size(px(22.))
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(t.c("danger").opacity(0.14)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_computer_control_error(cx);
                            }))
                            .child(icon("Cancel01Icon", 12., t.c("danger"))),
                    ),
            );
        } else if let Some(receipt) = self.computer_control_receipt() {
            container = container.child(
                row()
                    .id("computer-inline-receipt-banner")
                    .w_full()
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("CheckmarkCircle02Icon", 13., t.c("success")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-secondary"))
                            .child(SharedString::from(receipt.to_owned())),
                    ),
            );
        }
        Some(container)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_headline_covers_local_incoming_remote_and_target_host_holds() {
        let local = ComputerHoldState {
            agent_name: Some("Claude Code".into()),
            app: Some("Safari".into()),
            paused: false,
            ..Default::default()
        };
        assert_eq!(
            status_headline(&local, false),
            "Claude Code is using Safari"
        );
        assert_eq!(status_headline(&local, true), "Claude Code 正在使用 Safari");

        let local_paused = ComputerHoldState {
            paused: true,
            ..local.clone()
        };
        assert_eq!(
            status_headline(&local_paused, false),
            "You took over Safari · Claude Code is waiting"
        );
        assert_eq!(
            status_headline(&local_paused, true),
            "你接管了 Safari · Claude Code 在等"
        );

        let incoming = ComputerHoldState {
            source_host_name: Some("Studio Mac".into()),
            ..local.clone()
        };
        assert_eq!(
            status_headline(&incoming, false),
            "Claude Code from Studio Mac is using Safari"
        );
        assert_eq!(
            status_headline(&incoming, true),
            "来自 Studio Mac 的 Claude Code 正在使用 Safari"
        );

        let target_remote = ComputerHoldState {
            target_host_name: Some("Lab Linux".into()),
            paused: true,
            ..local
        };
        assert_eq!(
            status_headline(&target_remote, false),
            "You took over Safari on Lab Linux · Claude Code is waiting"
        );
        assert_eq!(
            status_headline(&target_remote, true),
            "你接管了 Lab Linux 上的 Safari · Claude Code 在等"
        );
    }
}
