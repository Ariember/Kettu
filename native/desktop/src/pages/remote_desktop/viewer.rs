//! Live Remote Desktop viewer aligned with upstream `remote-desktop-viewer.tsx`.
//! Displays real JPEG frames via native `gpui::img`, enforces default read-only mode until the
//! user explicitly switches to control, provides display/quality/HUD/disconnect/retry controls,
//! and safely releases remote inputs on blur, window deactivation, or page leave.
use gpui::{
    AnyElement, CursorStyle, ElementInputHandler, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollEvent, SharedString, canvas,
    div, prelude::*, px,
};

use super::live::{
    RdMode, RdPhase, RdQuality, RdViewerState, closed_reason_label, fit_viewport, route_label,
    viewer_error_label,
};
use crate::{
    Workbench,
    pages::kit::{action_btn, card_shadow, seg_btn, seg_track, status_dot},
    ui::{Theme, col, icon, row},
};

const HEADER_HEIGHT: f32 = 40.0;
const STAGE_PAD: f32 = 12.0;

fn format_bitrate(kbps: u32, t: Theme) -> String {
    if kbps >= 1_000 {
        format!("{:.1} Mbps", f64::from(kbps) / 1_000.0)
    } else if kbps > 0 {
        format!("{kbps} Kbps")
    } else {
        t.tr("—", "—").to_owned()
    }
}

fn hud_row(label: &'static str, value: impl Into<SharedString>, t: Theme) -> AnyElement {
    row()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(value.into()),
        )
        .into_any_element()
}

impl Workbench {
    pub(super) fn render_live_rd_viewer(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.rd_sync_window_active(window, cx);
        let (stage_focus, ime_input) = self.rd_ensure_stage_focus(window, cx);

        let t = self.theme;
        let narrow = width < 820.0;

        let Some(viewer) = self.pages.remote_desktop.live.viewer.as_ref() else {
            return self.render_live_rd_hub(width, height, window, cx);
        };

        let phase = viewer.phase;
        let mode = viewer.mode;
        let is_live = phase == RdPhase::Live;
        let is_controlling = viewer.is_controlling();
        let mode_switching = viewer.mode_switching;
        let quality = viewer.quality;
        let displays = viewer.displays.clone();
        let active_display_index = viewer.active_display_index;
        let host_id = viewer.host_id.clone();
        let host_name = viewer.host_name.clone();
        let route_text = route_label(viewer.route_kind.as_deref().unwrap_or("direct"), t);
        let stats = viewer.stats.clone();
        let hud_open = viewer.hud_open;
        let capture_shortcuts = viewer.capture_shortcuts;
        let frame = viewer.frame.clone();
        let resolution = viewer.resolution();
        let cursor = viewer.cursor.clone();
        let viewport_bounds = viewer.viewport_bounds.clone();
        let notice_code = viewer.notice_code.clone();
        let closed_reason = viewer.closed_reason.clone();
        let viewer_error = viewer.viewer_error.clone();
        let agent_operator = viewer.agent_operator.clone();
        let other_controller = if is_live && mode == RdMode::View {
            viewer
                .active_controller
                .as_ref()
                .filter(|c| viewer.viewer_id.as_deref() != Some(c.viewer_id.as_str()))
                .cloned()
        } else {
            None
        };

        let headline_latency = stats.rtt_ms.or(stats.decode_ms);
        let stats_label: SharedString = match headline_latency {
            Some(ms) => format!("{route_text} · {ms} ms · {} fps", stats.fps).into(),
            None => format!("{route_text} · {} fps", stats.fps).into(),
        };

        let dot_color = match phase {
            RdPhase::Live => t.c("success"),
            RdPhase::P2p => t.c("warning"),
            _ => t.c("text-tertiary"),
        };

        // 40px minimalist header bar matching remote-desktop-viewer.css
        let header_left = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.0))
            .child(
                row()
                    .id("rd-viewer-back")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr(
                        "Return to Remote Desktop hub (keeps connection paused for 5 min)",
                        "返回远程桌面管理页（后台挂起保活 5 分钟，不断开）",
                    ))
                    .flex_none()
                    .h(px(28.0))
                    .pl(px(5.0))
                    .pr(px(8.0))
                    .gap(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rd_detach_viewer(cx);
                    }))
                    .child(icon("ArrowLeft01Icon", 14.0, t.c("text-secondary")))
                    .child(t.tr("Remote Desktop", "远程桌面")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child("/"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(host_name.clone()),
            )
            .child(
                row()
                    .id("rd-viewer-stats-pill")
                    .flex_none()
                    .h(px(24.0))
                    .px(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(if hud_open {
                        t.c("bg-hover")
                    } else {
                        t.c("bg-subtle")
                    })
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(if hud_open {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(v) = this.pages.remote_desktop.live.viewer.as_mut() {
                            v.hud_open = !v.hud_open;
                            cx.notify();
                        }
                    }))
                    .child(status_dot(dot_color, 6.0))
                    .child(stats_label),
            );

        let mut header_right = row().flex_none().gap(px(6.0));

        // Display selector when remote computer exposes >1 display.
        if displays.len() > 1 {
            let mut track = seg_track(t);
            for disp in &displays {
                let disp_idx = disp.index;
                let active = disp_idx == active_display_index;
                let label: SharedString = if narrow {
                    format!("{}", disp_idx + 1)
                } else {
                    format!("{} {}", t.tr("Display", "显示器"), disp_idx + 1)
                }
                .into();
                track = track.child(
                    seg_btn(("rd-disp", disp_idx), label, None, active, t)
                        .when(!is_live, |b| b.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.rd_select_display(disp_idx, cx);
                        })),
                );
            }
            header_right = header_right.child(track);
        }

        // Quality selector (Smooth / Auto / Crisp / Native)
        let mut quality_track = seg_track(t);
        for q in RdQuality::ALL {
            let active = q == quality;
            quality_track = quality_track.child(
                seg_btn(("rd-qual", q as usize), q.label(t), None, active, t)
                    .when(!is_live, |b| b.opacity(0.45))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.rd_set_quality(q, cx);
                    })),
            );
        }
        header_right = header_right.child(quality_track);

        // Capture shortcuts toggle (only active while controlling)
        if !narrow {
            header_right = header_right.child(
                row()
                    .id("rd-capture-shortcuts")
                    .flex_none()
                    .h(px(28.0))
                    .px(px(9.0))
                    .gap(px(5.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(if capture_shortcuts && is_controlling {
                        t.c("primary-from")
                    } else {
                        t.c("bg-subtle")
                    })
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if capture_shortcuts && is_controlling {
                        t.c("primary-foreground")
                    } else {
                        t.c("text-secondary")
                    })
                    .when(!is_controlling, |b| b.opacity(0.45))
                    .when(is_controlling, |b| {
                        b.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            this.rd_release_all(cx);
                            if let Some(v) = this.pages.remote_desktop.live.viewer.as_mut() {
                                v.capture_shortcuts = !v.capture_shortcuts;
                                cx.notify();
                            }
                        }))
                    })
                    .child(icon(
                        "KeyboardIcon",
                        13.0,
                        if capture_shortcuts && is_controlling {
                            t.c("primary-foreground")
                        } else {
                            t.c("text-secondary")
                        },
                    ))
                    .child(t.tr("Shortcuts", "快捷键")),
            );
        }

        // Explicit Read-only <-> Control toggle (defaults to Read-only).
        let mode_btn_fg = if is_controlling {
            t.c("primary-foreground")
        } else {
            t.c("text-primary")
        };
        header_right = header_right.child(
            row()
                .id("rd-toggle-mode")
                .flex_none()
                .h(px(28.0))
                .px(px(10.0))
                .gap(px(5.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(if is_controlling {
                    t.c("primary-from")
                } else {
                    t.c("bg-subtle")
                })
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(mode_btn_fg)
                .when(!is_live || mode_switching, |b| b.opacity(0.5))
                .when(is_live && !mode_switching, |b| {
                    b.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        this.rd_toggle_mode(cx);
                    }))
                })
                .child(icon(
                    if is_controlling {
                        "Cursor02Icon"
                    } else {
                        "ViewIcon"
                    },
                    13.0,
                    mode_btn_fg,
                ))
                .child(if is_controlling {
                    t.tr("Controlling", "控制中")
                } else {
                    t.tr("Read-only", "只读")
                }),
        );

        // Explicit Disconnect button
        header_right = header_right.child(
            row()
                .id("rd-viewer-disconnect")
                .flex_none()
                .h(px(28.0))
                .px(px(10.0))
                .gap(px(5.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(t.c("danger-border"))
                .bg(t.c("danger-tint"))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("danger"))
                .when(phase == RdPhase::Closed, |b| b.opacity(0.45))
                .when(phase != RdPhase::Closed, |b| {
                    b.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        this.rd_close_viewer(false, cx);
                    }))
                })
                .child(icon("StopCircleIcon", 13.0, t.c("danger")))
                .child(t.tr("Disconnect", "断开")),
        );

        let header = row()
            .flex_none()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .px(px(12.0))
            .gap(px(10.0))
            .justify_between()
            .bg(t.c("bg-surface"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(header_left)
            .child(header_right);

        // Contextual banners (no left colored bars)
        let mut banners = col().flex_none().w_full();
        let mut banner_height = 0.0_f32;

        if let Some(ctrl) = other_controller {
            banner_height += 36.0;
            let text: SharedString = if t.zh {
                format!(
                    "{} 正在控制此电脑，你当前处于只读查看模式。",
                    ctrl.device_name
                )
            } else {
                format!(
                    "{} is currently controlling this computer. You are in read-only view.",
                    ctrl.device_name
                )
            }
            .into();
            banners = banners.child(
                row()
                    .w_full()
                    .min_h(px(36.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .justify_between()
                    .gap(px(12.0))
                    .bg(t.c("bg-surface"))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("InformationCircleIcon", 15.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .child(text),
                            ),
                    )
                    .child(
                        action_btn("rd-take-over", None, t.tr("Take over", "接管"), true, t)
                            .when(mode_switching, |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rd_take_over(cx);
                            })),
                    ),
            );
        }

        if is_live && let Some(agent) = agent_operator {
            banner_height += 36.0;
            let text: SharedString = if t.zh {
                match agent.source_host_name {
                    Some(src) => format!(
                        "来自 {src} 的 {} 正在此电脑上执行桌面操控，切换控制后将暂停智能体。",
                        agent.agent_name
                    ),
                    None => format!(
                        "{} 正在此电脑上执行桌面操控，切换控制后将暂停智能体。",
                        agent.agent_name
                    ),
                }
            } else {
                match agent.source_host_name {
                    Some(src) => format!(
                        "{} from {src} is using Computer Use on this computer. Taking control will pause the agent.",
                        agent.agent_name
                    ),
                    None => format!(
                        "{} is using Computer Use on this computer. Taking control will pause the agent.",
                        agent.agent_name
                    ),
                }
            }
            .into();
            banners = banners.child(
                row()
                    .w_full()
                    .min_h(px(36.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .gap(px(8.0))
                    .bg(t.c("warning-tint"))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Alert02Icon", 15.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .text_color(t.c("warning"))
                            .child(text),
                    ),
            );
        }

        if is_live && let Some(code) = notice_code.as_deref() {
            let (tone_bg, tone_fg, msg) = match code {
                "clipboard_long" => (
                    t.c("warning-tint"),
                    t.c("warning"),
                    Some(t.tr("This text is too long to share.", "文本过长，无法共享。")),
                ),
                "clipboard_blocked" => (
                    t.c("warning-tint"),
                    t.c("warning"),
                    Some(t.tr("Could not share clipboard text.", "无法共享剪贴板文本。")),
                ),
                "clipboard_private" => (
                    t.c("warning-tint"),
                    t.c("warning"),
                    Some(t.tr(
                        "The clipboard is private or unavailable.",
                        "剪贴板内容已标记为私密，或暂时无法读取。",
                    )),
                ),
                "uipi_blocked" => (
                    t.c("warning-tint"),
                    t.c("warning"),
                    Some(t.tr(
                        "An elevated administrator window is in focus on Windows; remote input is temporarily blocked by UIPI.",
                        "Windows 远端当前聚焦于管理员权限窗口，受系统 UIPI 保护限制，键鼠输入暂时无法注入。",
                    )),
                ),
                "permission_lost" => (
                    t.c("danger-tint"),
                    t.c("danger"),
                    Some(t.tr(
                        "Screen Recording or Accessibility permission was revoked on the host computer.",
                        "宿主机上的屏幕录制或辅助功能权限已被撤销。",
                    )),
                ),
                "display_asleep" | "no_active_display" => (
                    t.c("warning-tint"),
                    t.c("warning"),
                    Some(t.tr(
                        "The remote display is currently asleep or unavailable.",
                        "远端显示器当前处于休眠或不可用状态。",
                    )),
                ),
                _ => (t.c("bg-surface"), t.c("text-secondary"), None),
            };
            if let Some(copy) = msg {
                banner_height += 36.0;
                banners = banners.child(
                    row()
                        .w_full()
                        .min_h(px(36.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .gap(px(8.0))
                        .bg(tone_bg)
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("Alert02Icon", 15.0, tone_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(tone_fg)
                                .child(copy),
                        ),
                );
            }
        }

        // Compute aspect-ratio-preserving viewport inside the stage.
        let avail_w = (width - STAGE_PAD * 2.0).max(64.0);
        let avail_h = (height - HEADER_HEIGHT - banner_height - STAGE_PAD * 2.0).max(64.0);
        let (vp_w, vp_h) = resolution
            .and_then(|(fw, fh)| fit_viewport(avail_w, avail_h, fw, fh))
            .unwrap_or((avail_w.min(960.0), avail_h.min(540.0)));

        let focus_on_down = stage_focus.clone();
        let focus_right_down = stage_focus.clone();
        let focus_middle_down = stage_focus.clone();
        let bounds_tracker = viewport_bounds.clone();
        let show_local_cursor =
            is_live && frame.as_ref().is_some_and(|f| !f.cursor_included) && cursor.visible;

        let mut viewport = div()
            .id("rd-viewer-viewport")
            .relative()
            .flex_none()
            .w(px(vp_w))
            .h(px(vp_h))
            .rounded(px(10.0))
            .overflow_hidden()
            .bg(t.c("bg-surface"))
            .shadow(card_shadow(t))
            .cursor(CursorStyle::Arrow)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    focus_on_down.focus(window, cx);
                    if this
                        .pages
                        .remote_desktop
                        .live
                        .viewer
                        .as_ref()
                        .is_some_and(RdViewerState::is_controlling)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        let action = if event.click_count == 2 {
                            "doubleClick"
                        } else {
                            "down"
                        };
                        this.rd_handle_mouse_button(
                            MouseButton::Left,
                            action,
                            event.position,
                            event.modifiers,
                            window,
                            cx,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    focus_right_down.focus(window, cx);
                    if this
                        .pages
                        .remote_desktop
                        .live
                        .viewer
                        .as_ref()
                        .is_some_and(RdViewerState::is_controlling)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.rd_handle_mouse_button(
                            MouseButton::Right,
                            "down",
                            event.position,
                            event.modifiers,
                            window,
                            cx,
                        );
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    focus_middle_down.focus(window, cx);
                    if this
                        .pages
                        .remote_desktop
                        .live
                        .viewer
                        .as_ref()
                        .is_some_and(RdViewerState::is_controlling)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.rd_handle_mouse_button(
                            MouseButton::Middle,
                            "down",
                            event.position,
                            event.modifiers,
                            window,
                            cx,
                        );
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.rd_handle_mouse_button(
                        MouseButton::Left,
                        "up",
                        event.position,
                        event.modifiers,
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.rd_handle_mouse_button(
                        MouseButton::Right,
                        "up",
                        event.position,
                        event.modifiers,
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.rd_handle_mouse_button(
                        MouseButton::Middle,
                        "up",
                        event.position,
                        event.modifiers,
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.rd_handle_mouse_move(event.position, window, cx);
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if this
                    .pages
                    .remote_desktop
                    .live
                    .viewer
                    .as_ref()
                    .is_some_and(RdViewerState::is_controlling)
                {
                    let delta = event.delta.pixel_delta(px(24.0));
                    this.rd_handle_wheel(delta.x.as_f32(), delta.y.as_f32(), window, cx);
                    cx.stop_propagation();
                }
            }));

        if let Some(decoded) = frame.as_ref() {
            viewport = viewport.child(
                gpui::img(decoded.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }

        // Track exact painted bounds of the viewport for accurate normalized pointer mapping.
        viewport = viewport.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, _, _| {
                    bounds_tracker.set(Some(bounds));
                },
            )
            .absolute()
            .inset_0(),
        );

        if show_local_cursor {
            let cx_px = (cursor.x * vp_w).clamp(0.0, vp_w);
            let cy_px = (cursor.y * vp_h).clamp(0.0, vp_h);
            let cursor_el = match cursor.shape.as_str() {
                "ibeam" => div()
                    .absolute()
                    .left(px(cx_px))
                    .top(px((cy_px - 7.0).max(0.0)))
                    .w(px(2.0))
                    .h(px(14.0))
                    .rounded(px(1.0))
                    .bg(t.c("text-primary")),
                "crosshair" => div()
                    .absolute()
                    .left(px((cx_px - 6.0).max(0.0)))
                    .top(px((cy_px - 6.0).max(0.0)))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded(px(999.0))
                    .border_2()
                    .border_color(t.c("text-primary")),
                _ => div()
                    .absolute()
                    .left(px(cx_px))
                    .top(px(cy_px))
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(999.0))
                    .border_2()
                    .border_color(t.c("bg-surface"))
                    .bg(t.c("text-primary")),
            };
            viewport = viewport.child(cursor_el);
        }

        let input_focus = stage_focus.clone();
        let ime_for_canvas = ime_input.clone();

        let mut stage = div()
            .id("rd-viewer-stage")
            .relative()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .p(px(STAGE_PAD))
            .bg(t.c("bg-app"))
            .track_focus(&stage_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.rd_handle_key_down(event, window, cx);
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        if is_controlling {
                            window.handle_input(
                                &input_focus,
                                ElementInputHandler::new(bounds, ime_for_canvas.clone()),
                                cx,
                            );
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(1.0))
                .h(px(1.0)),
            )
            .child(viewport);

        // Connecting / P2P / waiting-for-first-frame overlay
        if matches!(phase, RdPhase::Connecting | RdPhase::P2p) || (is_live && frame.is_none()) {
            let msg: SharedString = match phase {
                RdPhase::P2p => {
                    if t.zh {
                        format!("正在与 {host_name} 建立 P2P 直连…").into()
                    } else {
                        format!("Establishing direct P2P connection to {host_name}…").into()
                    }
                }
                RdPhase::Connecting => {
                    if t.zh {
                        format!("正在连接 {host_name}…").into()
                    } else {
                        format!("Connecting to {host_name}…").into()
                    }
                }
                _ => t
                    .tr("Waiting for first video frame…", "正在等待首帧画面…")
                    .into(),
            };
            stage = stage.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .bg(t.c("bg-app").opacity(0.88))
                    .child(
                        col()
                            .items_center()
                            .gap(px(12.0))
                            .max_w(px(380.0))
                            .px(px(24.0))
                            .py(px(22.0))
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-surface"))
                            .shadow(card_shadow(t))
                            .child(
                                row()
                                    .justify_center()
                                    .w(px(36.0))
                                    .h(px(36.0))
                                    .rounded(px(10.0))
                                    .bg(t.c("bg-subtle"))
                                    .child(icon("ComputerIcon", 18.0, t.c("text-secondary"))),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(t.c("text-secondary"))
                                    .text_center()
                                    .child(msg),
                            )
                            .child(
                                action_btn(
                                    "rd-cancel-connect",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.rd_close_viewer(true, cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        // Closed / Error / Relay-Restricted overlay with retry & guidance
        if matches!(phase, RdPhase::Closed | RdPhase::Error) {
            let is_error = phase == RdPhase::Error;
            let is_restricted = viewer_error
                .as_ref()
                .is_some_and(|e| e.official_relay_restricted || e.code == "restricted");
            let heading = if is_error {
                if is_restricted {
                    t.tr(
                        "Direct, P2P, or Supported Relay Path Required",
                        "需要直连、P2P 或支持视频的中继路径",
                    )
                } else {
                    t.tr("Couldn't start Remote Desktop", "无法打开远程桌面")
                }
            } else {
                t.tr("Disconnected", "已断开连接")
            };
            let body = if is_error {
                viewer_error
                    .as_ref()
                    .map(|e| viewer_error_label(e, t))
                    .unwrap_or_else(|| {
                        t.tr(
                            "Could not establish a Remote Desktop connection.",
                            "无法建立远程桌面连接。",
                        )
                    })
            } else {
                closed_reason_label(closed_reason.as_deref(), t)
            };

            let retry_hint: Option<SharedString> = viewer_error
                .as_ref()
                .and_then(|e| e.retry_after_ms)
                .filter(|&ms| ms > 0)
                .map(|ms| {
                    let secs = ms.div_ceil(1_000);
                    if t.zh {
                        format!("建议等待约 {secs} 秒后重试。").into()
                    } else {
                        format!("Try again in about {secs}s.").into()
                    }
                });

            let retry_host_id = host_id.clone();
            let retry_host_name = host_name.clone();
            let retry_quality = quality;

            let mut card = col()
                .items_center()
                .gap(px(10.0))
                .max_w(px(420.0))
                .px(px(24.0))
                .py(px(22.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .shadow(card_shadow(t))
                .child(
                    row()
                        .justify_center()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded(px(10.0))
                        .bg(if is_error {
                            t.c("warning-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .child(icon(
                            if is_error {
                                "Alert02Icon"
                            } else {
                                "ComputerIcon"
                            },
                            18.0,
                            if is_error {
                                t.c("warning")
                            } else {
                                t.c("text-secondary")
                            },
                        )),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .text_center()
                        .child(heading),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .text_center()
                        .child(body),
                );

            if let Some(hint) = retry_hint {
                card = card.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .text_center()
                        .child(hint),
                );
            }

            if is_error && is_restricted {
                card = card.child(
                    col()
                        .w_full()
                        .mt(px(2.0))
                        .p(px(10.0))
                        .gap(px(4.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("How to connect:", "可用连接方式：")),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "• Connect on the same LAN, over a VPN, or via SSH for direct access.",
                                    "• 连接至同一局域网、通过 VPN 或使用 SSH 建立直连。",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                "• Enable IPv6 direct connectivity if supported by your networks.",
                                "• 若双方网络支持，可启用 IPv6 直连。",
                            )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "• Enable the Quality Relay Pool or a self-hosted kettu-relay.",
                                    "• 启用优质中继池或自建 kettu-relay 承载视频流。",
                                )),
                        ),
                );
            }

            card = card.child(
                row()
                    .mt(px(4.0))
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "rd-overlay-reconnect",
                            Some("ArrowReloadHorizontalIcon"),
                            t.tr("Reconnect", "重新连接"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.rd_open_host(
                                retry_host_id.clone(),
                                retry_host_name.clone(),
                                retry_quality,
                                true,
                                cx,
                            );
                        })),
                    )
                    .child(
                        action_btn(
                            "rd-overlay-back",
                            None,
                            t.tr("Back to list", "返回列表"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.rd_close_viewer(true, cx);
                        })),
                    ),
            );

            stage = stage.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .bg(t.c("bg-app").opacity(0.88))
                    .child(card),
            );
        }

        // Diagnostics HUD popover anchored at top-left of stage
        if hud_open {
            let rtt_str = stats
                .rtt_ms
                .map(|v| format!("{v} ms"))
                .unwrap_or_else(|| "—".to_owned());
            let dec_str = stats
                .decode_ms
                .map(|v| format!("{v} ms"))
                .unwrap_or_else(|| "—".to_owned());
            let res_str = resolution
                .map(|(w, h)| format!("{w} × {h}"))
                .unwrap_or_else(|| "—".to_owned());
            let mut hud = col()
                .id("rd-hud-popover")
                .absolute()
                .top(px(8.0))
                .left(px(12.0))
                .min_w(px(232.0))
                .p(px(12.0))
                .gap(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .shadow(card_shadow(t))
                .child(
                    div()
                        .mb(px(2.0))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Stream diagnostics", "画面与传输诊断")),
                )
                .child(hud_row(t.tr("Transport", "传输路径"), route_text, t))
                .child(hud_row(t.tr("E2E RTT", "端到端延迟"), rtt_str, t))
                .child(hud_row(t.tr("Decode", "解码耗时"), dec_str, t));

            if let Some(enc_ms) = stats.encode_ms {
                let hw_label = if stats.hardware {
                    t.tr("HW", "硬编")
                } else {
                    t.tr("SW", "软编")
                };
                hud = hud.child(hud_row(
                    t.tr("Encode", "编码耗时"),
                    format!("{enc_ms:.1} ms · {hw_label}"),
                    t,
                ));
            }
            hud = hud
                .child(hud_row(
                    t.tr("Frame rate", "实时帧率"),
                    format!("{} fps", stats.fps),
                    t,
                ))
                .child(hud_row(
                    t.tr("Bitrate", "码率估算"),
                    format_bitrate(stats.bitrate_kbps, t),
                    t,
                ));
            if let Some(bwe) = stats.estimated_bandwidth_kbps {
                hud = hud.child(hud_row(
                    t.tr("Est. bandwidth", "可用带宽"),
                    format_bitrate(bwe, t),
                    t,
                ));
            }
            hud = hud.child(hud_row(t.tr("Resolution", "分辨率"), res_str, t));
            if let Some(idr) = stats.keyframes_last_minute {
                hud = hud.child(hud_row(
                    t.tr("IDR / min", "关键帧 / 分"),
                    idr.to_string(),
                    t,
                ));
            }
            hud = hud.child(hud_row(
                t.tr("Dropped frames", "丢帧数"),
                stats.dropped_frames.to_string(),
                t,
            ));
            stage = stage.child(hud);
        }

        col()
            .id("rd-live-viewer")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .child(header)
            .child(banners)
            .child(stage)
            .into_any_element()
    }
}
