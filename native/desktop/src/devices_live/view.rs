//! GPUI views for the local live Mobile Devices pane.
//! Mirrors upstream `devices-pane.tsx`: auto-discovery list, one-click connect/move/disconnect/
//! shutdown/take-over/hand-back, live frame streaming with Reconnect fallback, Screenshot &
//! MP4 recording tools with elapsed timer, More menu with Light/Dark appearance toggle,
//! SDK/device setup guides, hardware buttons (including Lock), scroll & tap input, and
//! IME-safe text input.
use gpui::{
    AnyElement, CursorStyle, Div, ElementId, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollEvent, SharedString, Stateful, canvas, div,
    prelude::*, px,
};
use gpui_component::{input::Input, scroll::ScrollableElement as _};

use super::{
    Snapshot,
    frame::{DecodedDeviceFrame, fit_device_viewport},
    protocol::{
        DeviceAction, DeviceAppearance, DeviceButton, DeviceControl, DeviceEntry,
        DeviceEnvironment, DeviceHolder, DeviceState, DeviceStreamState, SavedCapture,
        holder_status_label, problem_detail, problem_label, problem_link, safe_error_message,
    },
};
use crate::{
    Workbench,
    pages::kit::{action_btn, card_shadow, pill_badge, status_dot},
    ui::{Theme, col, icon, row},
};

struct StageRenderCtx {
    width: f32,
    height: f32,
    narrow: bool,
    busy: bool,
    t: Theme,
}

fn compact_btn(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
    primary: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if primary {
        t.c("primary-foreground")
    } else {
        t.c("text-primary")
    };
    let text: SharedString = label.into();
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(text.clone())
        .flex_none()
        .h(px(26.0))
        .px(px(8.0))
        .gap(px(4.5))
        .rounded(px(6.0))
        .text_size(px(12.0))
        .line_height(px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .cursor_pointer()
        })
        .when(disabled, |el| el.opacity(0.45))
        .when(primary, |el| {
            el.bg(t.c("primary-from"))
                .when(!disabled, |d| d.hover(|s| s.bg(t.c("primary-hover-from"))))
        })
        .when(!primary, |el| {
            el.border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .when(!disabled, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
        })
        .when_some(glyph, |el, ic| el.child(icon(ic, 13.5, fg)))
        .child(text)
}

fn icon_only_btn(
    id: impl Into<ElementId>,
    glyph: &'static str,
    aria: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if active {
        t.c("primary-foreground")
    } else {
        t.c("text-primary")
    };
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(aria.into())
        .flex_none()
        .justify_center()
        .w(px(26.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .cursor_pointer()
        })
        .when(disabled, |el| el.opacity(0.45))
        .when(active, |el| {
            el.bg(t.c("primary-from"))
                .when(!disabled, |d| d.hover(|s| s.bg(t.c("primary-hover-from"))))
        })
        .when(!active, |el| {
            el.border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .when(!disabled, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
        })
        .child(icon(glyph, 14.0, fg))
}

fn danger_btn(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = t.c("danger");
    let text: SharedString = label.into();
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(text.clone())
        .flex_none()
        .h(px(26.0))
        .px(px(8.0))
        .gap(px(4.5))
        .rounded(px(6.0))
        .border_1()
        .border_color(t.c("danger-border"))
        .bg(t.c("danger-tint"))
        .text_size(px(12.0))
        .line_height(px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .cursor_pointer()
                .hover(|s| s.border_color(t.c("danger")))
        })
        .when(disabled, |el| el.opacity(0.45))
        .when_some(glyph, |el, ic| el.child(icon(ic, 13.5, fg)))
        .child(text)
}

fn centered_notice(
    glyph: &'static str,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    action: Option<AnyElement>,
    t: Theme,
) -> Div {
    let mut box_el = col()
        .flex_1()
        .w_full()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(8.0))
        .px(px(20.0))
        .py(px(28.0))
        .child(
            row()
                .justify_center()
                .w(px(36.0))
                .h(px(36.0))
                .rounded(px(10.0))
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 18.0, t.c("text-secondary"))),
        )
        .child(
            div()
                .max_w(px(300.0))
                .whitespace_normal()
                .text_size(px(t.ui))
                .line_height(px(20.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title.into()),
        );
    if let Some(copy) = detail {
        box_el = box_el.child(
            div()
                .max_w(px(320.0))
                .whitespace_normal()
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(t.c("text-secondary"))
                .child(copy),
        );
    }
    if let Some(btn) = action {
        box_el = box_el.child(div().pt(px(4.0)).child(btn));
    }
    box_el
}

fn holder_status_badge(status: &str, t: Theme) -> Div {
    let label = holder_status_label(status, t);
    let (bg, fg, live_dot) = match status {
        "failed" => (t.c("danger-tint"), t.c("danger"), false),
        "auth_required" | "awaiting_permission" => (t.c("warning-tint"), t.c("warning"), false),
        "running" | "starting" => (t.c("info-tint"), t.c("info"), true),
        "external" => (t.c("info-tint"), t.c("info"), false),
        _ => (t.c("bg-subtle"), t.c("text-secondary"), false),
    };
    if live_dot {
        row()
            .flex_none()
            .gap(px(5.0))
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(999.0))
            .bg(bg)
            .child(status_dot(fg, 5.5))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(label),
            )
    } else {
        pill_badge(label, bg, fg)
    }
}

fn device_state_badge(device: &DeviceEntry, t: Theme) -> Option<Div> {
    if !device.problems.is_empty() {
        return Some(pill_badge(
            t.tr("Not ready", "未就绪"),
            t.c("warning-tint"),
            t.c("warning"),
        ));
    }
    match device.state {
        DeviceState::Booted | DeviceState::Connected => {
            if device.holder == DeviceHolder::Here {
                Some(pill_badge(
                    t.tr("Ready", "就绪"),
                    t.c("success-tint"),
                    t.c("success"),
                ))
            } else {
                None
            }
        }
        DeviceState::Booting => Some(pill_badge(
            t.tr("Starting", "启动中"),
            t.c("info-tint"),
            t.c("info"),
        )),
        DeviceState::Shutdown => Some(pill_badge(
            t.tr("Shut down", "已关机"),
            t.c("bg-subtle"),
            t.c("text-secondary"),
        )),
        DeviceState::Unavailable => Some(pill_badge(
            t.tr("Not connected", "未连接"),
            t.c("bg-subtle"),
            t.c("text-secondary"),
        )),
    }
}

fn render_host_setup_card(env: &DeviceEnvironment, t: Theme) -> Div {
    let mut problems: Vec<String> = env.problems.clone();
    if !env.android && !problems.iter().any(|p| p == "android-sdk-missing") {
        problems.push("android-sdk-missing".into());
    }
    if cfg!(target_os = "macos") && !env.ios && !problems.iter().any(|p| p == "xcode-missing") {
        problems.push("xcode-missing".into());
    }

    let mut card = col()
        .w_full()
        .rounded(px(10.0))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .p(px(12.0))
        .gap(px(8.0))
        .child(
            row()
                .gap(px(7.0))
                .child(icon("Shield01Icon", 15.0, t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Local SDK setup", "本机 SDK 环境")),
                ),
        )
        .child(
            div()
                .whitespace_normal()
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "Kettu does not install these itself; install missing tools locally and Kettu will detect them automatically.",
                    "Kettu 不替你安装这些工具；在本机安装后会自动检测。",
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(6.0))
                .child(pill_badge(
                    if env.android {
                        t.tr("Android SDK ready", "Android SDK 已就绪")
                    } else {
                        t.tr("Android SDK missing", "缺少 Android SDK")
                    },
                    if env.android {
                        t.c("success-tint")
                    } else {
                        t.c("warning-tint")
                    },
                    if env.android {
                        t.c("success")
                    } else {
                        t.c("warning")
                    },
                ))
                .child(pill_badge(
                    if env.ios {
                        if env.ios_stream {
                            t.tr("iOS tools ready", "iOS 工具已就绪")
                        } else {
                            t.tr("iOS tools (limited)", "iOS 工具（受限）")
                        }
                    } else {
                        t.tr("iOS tools unavailable", "iOS 工具不可用")
                    },
                    if env.ios {
                        t.c("success-tint")
                    } else {
                        t.c("bg-subtle")
                    },
                    if env.ios {
                        t.c("success")
                    } else {
                        t.c("text-secondary")
                    },
                )),
        );

    for (idx, problem) in problems.iter().enumerate() {
        let mut item = col()
            .w_full()
            .rounded(px(8.0))
            .bg(t.c("bg-subtle"))
            .px(px(10.0))
            .py(px(7.0))
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(problem_label(problem, t)),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.c("text-secondary"))
                    .child(problem_detail(problem, t)),
            );
        if let Some((link_label, url)) = problem_link(problem, t) {
            item = item.child(
                div()
                    .id(("dev-host-setup-link", idx))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("control-on"))
                    .hover(|s| s.underline())
                    .on_click(move |_, _, cx| cx.open_url(url))
                    .child(link_label),
            );
        }
        card = card.child(item);
    }

    card
}

fn render_device_problems_card(device: &DeviceEntry, t: Theme) -> Div {
    let mut card = col()
        .w_full()
        .rounded(px(10.0))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .p(px(12.0))
        .gap(px(8.0))
        .child(
            row()
                .gap(px(7.0))
                .child(icon("Alert02Icon", 15.0, t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(if t.zh {
                            format!("准备 {}", device.name)
                        } else {
                            format!("Get {} ready", device.name)
                        }),
                ),
        )
        .child(
            div()
                .whitespace_normal()
                .text_size(px(11.5))
                .line_height(px(17.0))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "Kettu checks again as you go.",
                    "你做完一步，Kettu 会自动重新检查。",
                )),
        );

    for (idx, problem) in device.problems.iter().enumerate() {
        let mut item = col()
            .w_full()
            .rounded(px(8.0))
            .bg(t.c("bg-subtle"))
            .px(px(10.0))
            .py(px(7.0))
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(problem_label(problem, t)),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.c("text-secondary"))
                    .child(problem_detail(problem, t)),
            );
        if let Some((link_label, url)) = problem_link(problem, t) {
            item = item.child(
                div()
                    .id(("dev-device-setup-link", idx))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("control-on"))
                    .hover(|s| s.underline())
                    .on_click(move |_, _, cx| cx.open_url(url))
                    .child(link_label),
            );
        }
        card = card.child(item);
    }

    card
}

impl Workbench {
    pub(super) fn render_live_devices_view(
        &self,
        width: f32,
        height: f32,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 360.0;
        let root = col()
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(t.c("bg-app"))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .overflow_hidden();

        if self.is_remote_workspace() {
            return root
                .child(centered_notice(
                    "SmartPhone01Icon",
                    t.tr("Unavailable in remote window", "远端主机窗口不可用"),
                    Some(
                        t.tr(
                            "Local mobile devices stay strictly on this computer and are never shared to remote host windows.",
                            "本机移动设备仅限本机主窗口使用，不会向远端主机窗口开放。",
                        )
                        .into(),
                    ),
                    None,
                    t,
                ))
                .into_any_element();
        }

        if self.live.is_none() {
            return root
                .child(centered_notice(
                    "SmartPhone01Icon",
                    t.tr("Local live session required", "需要本机实时会话"),
                    Some(
                        t.tr(
                            "Connect to local services to inspect and interact with local mobile devices.",
                            "连接本机服务后即可查看并操作本机移动设备。",
                        )
                        .into(),
                    ),
                    None,
                    t,
                ))
                .into_any_element();
        }

        if !self.services_ready() {
            let reason = self
                .live
                .as_ref()
                .and_then(|l| l.error.as_deref())
                .unwrap_or("connecting");
            return root
                .child(centered_notice(
                    "SmartPhone01Icon",
                    crate::host::live::label(reason, t),
                    None,
                    None,
                    t,
                ))
                .into_any_element();
        }

        if self.current_local_live_session_key().is_none() {
            return root
                .child(centered_notice(
                    "SmartPhone01Icon",
                    t.tr(
                        "Devices belong to a session. Send a message first.",
                        "设备属于会话，先发一条消息。",
                    ),
                    Some(
                        t.tr(
                            "Start a local session before connecting a simulator or USB device.",
                            "请先开始一个本机会话，再连接模拟器或真机。",
                        )
                        .into(),
                    ),
                    None,
                    t,
                ))
                .into_any_element();
        }

        let state = &self.live_devices;
        let busy = state.is_mutating();
        let has_snapshot = state.snapshot.is_some();
        let scanning =
            state.has_pending(DeviceAction::List) || state.has_pending(DeviceAction::WatchList);

        let header = row()
            .flex_none()
            .w_full()
            .min_h(px(40.0))
            .px(px(12.0))
            .py(px(6.0))
            .gap(px(8.0))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(icon("SmartPhone01Icon", 15.0, t.c("text-secondary")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Mobile devices", "移动设备")),
                    ),
            )
            .child(
                compact_btn(
                    "devices-header-refresh",
                    Some("RefreshIcon"),
                    if scanning {
                        t.tr("Scanning…", "扫描中…")
                    } else {
                        t.tr("Refresh", "刷新")
                    },
                    false,
                    busy || scanning,
                    t,
                )
                .when(!busy && !scanning, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.request_devices_list(cx);
                    }))
                }),
            );

        let mut root = root.child(header);

        if let Some(cap) = state.saved_capture.as_ref() {
            root = root.child(self.render_saved_capture_banner(cap, t, cx));
        }

        if let Some(err_code) = state.error.as_deref()
            && has_snapshot
        {
            root = root.child(self.render_inline_error(err_code, busy, t, cx));
        }

        let body = match state.snapshot.as_ref() {
            None => self.render_loading_or_error(scanning || busy, state.error.as_deref(), t, cx),
            Some(snapshot) => {
                let selected_here = state
                    .selected_device()
                    .filter(|d| d.holder == DeviceHolder::Here);
                if let Some(opening_name) = state.opening_device_name.as_deref()
                    && (selected_here.is_none() || state.show_list)
                {
                    centered_notice(
                        "RefreshIcon",
                        if t.zh {
                            format!("正在启动 {opening_name}…")
                        } else {
                            format!("Starting {opening_name}…")
                        },
                        Some(
                            t.tr(
                                "A simulator or emulator can take a minute to boot.",
                                "模拟器启动可能要一分钟。",
                            )
                            .into(),
                        ),
                        None,
                        t,
                    )
                    .into_any_element()
                } else if let Some(device) = selected_here
                    && !state.show_list
                {
                    let stage_ctx = StageRenderCtx {
                        width,
                        height,
                        narrow,
                        busy,
                        t,
                    };
                    self.render_device_stage(device, snapshot, &stage_ctx, cx)
                } else {
                    self.render_device_list(snapshot, narrow, busy, t, cx)
                }
            }
        };

        root.child(body).into_any_element()
    }

    fn render_saved_capture_banner(
        &self,
        cap: &SavedCapture,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let title = if cap.kind == "mp4" {
            t.tr("Recording saved to Downloads", "录屏已存到下载文件夹")
        } else {
            t.tr("Screenshot saved to Downloads", "截图已存到下载文件夹")
        };
        row()
            .flex_none()
            .w_full()
            .px(px(12.0))
            .py(px(7.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("success-tint"))
            .child(icon("CheckmarkCircle02Icon", 14.0, t.c("success")))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(cap.file_name.clone()),
                    ),
            )
            .child(
                compact_btn(
                    "devices-capture-show",
                    Some("FolderOpenIcon"),
                    t.tr("Show", "显示"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.reveal_saved_capture(cx);
                })),
            )
            .child(
                icon_only_btn(
                    "devices-capture-dismiss",
                    "Cancel01Icon",
                    t.tr("Dismiss", "关闭"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dismiss_saved_capture(cx);
                })),
            )
    }

    fn render_inline_error(
        &self,
        code: &str,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        row()
            .flex_none()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(icon("Alert02Icon", 14.0, t.c("danger")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.c("danger"))
                    .child(safe_error_message(code, t)),
            )
            .child(
                compact_btn(
                    "devices-error-retry",
                    Some("RefreshIcon"),
                    t.tr("Try again", "重试"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.request_devices_list(cx);
                    }))
                }),
            )
    }

    fn render_loading_or_error(
        &self,
        busy: bool,
        error: Option<&str>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if let Some(code) = error
            && !busy
        {
            let retry = action_btn(
                "devices-initial-retry",
                Some("RefreshIcon"),
                t.tr("Try again", "重试"),
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.request_devices_list(cx);
            }))
            .into_any_element();
            return centered_notice(
                "Alert02Icon",
                t.tr("Couldn’t list the devices", "列不出设备"),
                Some(safe_error_message(code, t).into()),
                Some(retry),
                t,
            )
            .into_any_element();
        }
        centered_notice(
            "RefreshIcon",
            t.tr("Scanning local devices…", "正在扫描本机设备…"),
            Some(
                t.tr(
                    "Simulators that are shut down start automatically when you choose them.",
                    "已关机的模拟器选中后会自动启动。",
                )
                .into(),
            ),
            None,
            t,
        )
        .into_any_element()
    }

    fn render_device_list(
        &self,
        snapshot: &Snapshot,
        narrow: bool,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let mut content = col().w_full().p(px(12.0)).gap(px(12.0));

        if snapshot.environment.needs_host_setup() {
            content = content.child(render_host_setup_card(&snapshot.environment, t));
        }

        let held: Vec<(usize, &DeviceEntry)> = snapshot
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.holder == DeviceHolder::Here)
            .collect();
        let free: Vec<(usize, &DeviceEntry)> = snapshot
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.holder == DeviceHolder::Free)
            .collect();
        let other: Vec<(usize, &DeviceEntry)> = snapshot
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.holder == DeviceHolder::Other)
            .collect();

        if snapshot.devices.is_empty() {
            let retry = action_btn(
                "devices-empty-refresh",
                Some("RefreshIcon"),
                t.tr("Refresh", "刷新"),
                false,
                t,
            )
            .when(!busy, |el| {
                el.on_click(cx.listener(|this, _, _, cx| {
                    this.request_devices_list(cx);
                }))
            })
            .into_any_element();
            content = content.child(centered_notice(
                "SmartPhone01Icon",
                t.tr("No devices found", "没有找到设备"),
                Some(
                    t.tr(
                        "Install Xcode for iOS simulators, or the Android SDK for emulators, and connect a phone with a cable.",
                        "装上 Xcode 才有 iOS 模拟器，装上 Android SDK 才有 Android 模拟器；真机用数据线连到这台电脑。",
                    )
                    .into(),
                ),
                Some(retry),
                t,
            ));
        } else {
            if !held.is_empty() {
                content = content.child(self.render_device_group(
                    t.tr("Connected to this session", "当前会话已连接"),
                    &held,
                    narrow,
                    busy,
                    t,
                    cx,
                ));
            }
            if !free.is_empty() {
                content = content.child(self.render_device_group(
                    t.tr("Open a device", "打开一台设备"),
                    &free,
                    narrow,
                    busy,
                    t,
                    cx,
                ));
            }
            if !other.is_empty() {
                content = content.child(self.render_device_group(
                    t.tr("In another session", "在另一个会话"),
                    &other,
                    narrow,
                    busy,
                    t,
                    cx,
                ));
            }
        }

        div()
            .id("devices-list-scroll")
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(content)
            .into_any_element()
    }

    fn render_device_group(
        &self,
        title: &'static str,
        items: &[(usize, &DeviceEntry)],
        narrow: bool,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let mut list = col()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        for (pos, &(idx, device)) in items.iter().enumerate() {
            let meta = if device.holder == DeviceHolder::Other {
                let holder = device
                    .holder_title
                    .as_deref()
                    .unwrap_or_else(|| t.tr("Another session", "其他会话"));
                format!(
                    "{} · {} · {holder}",
                    device.os_summary(),
                    device.kind.label(t)
                )
            } else {
                format!("{} · {}", device.os_summary(), device.kind.label(t))
            };
            let dev_id = device.id.clone();

            let mut badges = row().flex_wrap().gap(px(5.0));
            if let Some(state_pill) = device_state_badge(device, t) {
                badges = badges.child(state_pill);
            }
            if device.holder == DeviceHolder::Other {
                badges = badges.child(holder_status_badge(
                    device.holder_status.as_deref().unwrap_or("unknown"),
                    t,
                ));
            } else if device.holder == DeviceHolder::Here {
                match device.control {
                    DeviceControl::Agent => {
                        badges = badges.child(pill_badge(
                            t.tr("Agent driving", "智能体控制中"),
                            t.c("warning-tint"),
                            t.c("warning"),
                        ));
                    }
                    DeviceControl::You => {
                        badges = badges.child(pill_badge(
                            t.tr("You took over", "你已接管"),
                            t.c("primary-from"),
                            t.c("primary-foreground"),
                        ));
                    }
                    DeviceControl::Asks => {
                        badges = badges.child(pill_badge(
                            t.tr("Waiting for you", "等待你操作"),
                            t.c("warning-tint"),
                            t.c("warning"),
                        ));
                    }
                    DeviceControl::Idle => {}
                }
            }

            let mut actions = row().flex_none().gap(px(6.0));
            match device.holder {
                DeviceHolder::Here => {
                    let view_id = dev_id.clone();
                    let disc_id = dev_id.clone();
                    actions = actions
                        .child(
                            compact_btn(
                                ("dev-view", idx),
                                Some("SmartPhone01Icon"),
                                t.tr("Open", "查看"),
                                true,
                                busy,
                                t,
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_held_device(view_id.clone(), cx);
                                }))
                            }),
                        )
                        .child(
                            compact_btn(
                                ("dev-disconnect-row", idx),
                                Some("Unlink01Icon"),
                                t.tr("Disconnect", "断开"),
                                false,
                                busy,
                                t,
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_device(disc_id.clone(), cx);
                                }))
                            }),
                        );
                }
                DeviceHolder::Free => {
                    let open_id = dev_id.clone();
                    actions = actions.child(
                        compact_btn(
                            ("dev-connect-row", idx),
                            Some("PlayIcon"),
                            if device.state == DeviceState::Shutdown && device.kind.is_virtual() {
                                t.tr("Start", "启动")
                            } else {
                                t.tr("Connect", "连接")
                            },
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.open_device(open_id.clone(), cx);
                            }))
                        }),
                    );
                }
                DeviceHolder::Other => {
                    let move_id = dev_id.clone();
                    actions = actions.child(
                        compact_btn(
                            ("dev-move-row", idx),
                            Some("PlayIcon"),
                            t.tr("Move here", "移到这里"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.move_device(move_id.clone(), cx);
                            }))
                        }),
                    );
                }
            }

            let info_block = row()
                .flex_1()
                .min_w_0()
                .gap(px(9.0))
                .child(
                    row()
                        .flex_none()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(7.0))
                        .bg(t.c("bg-subtle"))
                        .child(icon("SmartPhone01Icon", 15.0, t.c("text-secondary"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(device.name.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(meta),
                        )
                        .child(badges),
                );

            let row_item = if narrow {
                col()
                    .w_full()
                    .px(px(11.0))
                    .py(px(9.0))
                    .gap(px(8.0))
                    .when(pos > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(info_block)
                    .child(actions)
            } else {
                row()
                    .w_full()
                    .px(px(11.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .when(pos > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(info_block)
                    .child(actions)
            };

            list = list.child(row_item);
        }

        col()
            .w_full()
            .gap(px(6.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(items.len().to_string()),
                    ),
            )
            .child(list)
    }

    fn render_device_stage(
        &self,
        device: &DeviceEntry,
        snapshot: &Snapshot,
        ctx: &StageRenderCtx,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = ctx.t;
        let state = &self.live_devices;
        let can_capture = device.can_capture();
        let can_interact = device.can_interact() && !ctx.busy;
        let is_recording = state
            .recording
            .as_ref()
            .is_some_and(|r| r.device_id == device.id);
        let can_record = can_capture && state.stream_can_record;

        let context_left = row()
            .flex_1()
            .min_w_0()
            .gap(px(6.0))
            .child(
                compact_btn(
                    "devices-back-list",
                    Some("ArrowLeft01Icon"),
                    if ctx.narrow {
                        t.tr("List", "列表")
                    } else {
                        t.tr("Devices", "设备列表")
                    },
                    false,
                    ctx.busy,
                    t,
                )
                .when(!ctx.busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.show_device_list(cx);
                    }))
                }),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(device.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child({
                                let landscape = state
                                    .screen_info
                                    .as_ref()
                                    .and_then(|s| s.orientation.as_deref())
                                    == Some("landscape");
                                if landscape {
                                    format!(
                                        "{} · {} · {}",
                                        device.os_summary(),
                                        device.kind.label(t),
                                        t.tr("Landscape", "横屏"),
                                    )
                                } else {
                                    format!("{} · {}", device.os_summary(), device.kind.label(t))
                                }
                            }),
                    ),
            );

        let mut context_actions = row().flex_none().flex_wrap().gap(px(5.0));
        context_actions = context_actions.child(
            icon_only_btn(
                "devices-save-screenshot",
                "Camera01Icon",
                t.tr("Screenshot", "截图"),
                false,
                ctx.busy || !can_capture,
                t,
            )
            .when(!ctx.busy && can_capture, |el| {
                el.on_click(cx.listener(|this, _, _, cx| {
                    this.save_device_screenshot(cx);
                }))
            }),
        );

        if is_recording {
            if let Some(elapsed) = state.recording_elapsed_label() {
                context_actions = context_actions.child(
                    row()
                        .flex_none()
                        .h(px(26.0))
                        .px(px(7.0))
                        .gap(px(5.0))
                        .rounded(px(6.0))
                        .bg(t.c("danger-tint"))
                        .border_1()
                        .border_color(t.c("danger-border"))
                        .child(status_dot(t.c("danger"), 6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("danger"))
                                .child(elapsed),
                        ),
                );
            }
            context_actions = context_actions.child(
                danger_btn(
                    "devices-stop-recording",
                    Some("StopIcon"),
                    if ctx.narrow {
                        t.tr("Stop", "停止")
                    } else {
                        t.tr("Stop recording", "停止录屏")
                    },
                    ctx.busy,
                    t,
                )
                .when(!ctx.busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.stop_device_recording(cx);
                    }))
                }),
            );
        } else {
            context_actions = context_actions.child(
                icon_only_btn(
                    "devices-start-recording",
                    "RecordIcon",
                    t.tr("Record", "录屏"),
                    false,
                    ctx.busy || !can_record,
                    t,
                )
                .when(!ctx.busy && can_record, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.start_device_recording(cx);
                    }))
                }),
            );
        }

        context_actions = context_actions.child(
            icon_only_btn(
                "devices-more-menu-btn",
                "MoreHorizontalIcon",
                t.tr("More", "更多"),
                state.more_open,
                ctx.busy,
                t,
            )
            .when(!ctx.busy, |el| {
                el.on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_device_more_menu(cx);
                }))
            }),
        );

        let context_bar = if ctx.narrow {
            col()
                .flex_none()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(6.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .child(context_left)
                .child(context_actions)
        } else {
            row()
                .flex_none()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(8.0))
                .justify_between()
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .child(context_left)
                .child(context_actions)
        };

        let mut content = col().w_full().p(px(12.0)).gap(px(10.0));

        if let Some(action) = state.active_mutation() {
            let label = match action {
                DeviceAction::Open => t.tr("Starting device…", "正在启动设备…"),
                DeviceAction::Move => t.tr("Moving device here…", "正在将设备移到这里…"),
                DeviceAction::Close => t.tr("Disconnecting…", "正在断开连接…"),
                DeviceAction::Shutdown => t.tr("Shutting down…", "正在关机…"),
                DeviceAction::TakeOver => t.tr("Taking over…", "正在接管控制…"),
                DeviceAction::HandBack => t.tr("Handing back…", "正在交还控制…"),
                DeviceAction::SaveScreenshot => t.tr("Saving screenshot…", "正在保存截图…"),
                DeviceAction::StartRecording => t.tr("Starting recording…", "正在开始录屏…"),
                DeviceAction::StopRecording => t.tr("Saving recording…", "正在保存录屏…"),
                DeviceAction::Capture => t.tr("Capturing screen…", "正在获取画面…"),
                DeviceAction::Input => t.tr("Sending input…", "正在发送输入…"),
                _ => t.tr("Working…", "正在处理…"),
            };
            content = content.child(
                row()
                    .w_full()
                    .px(px(9.0))
                    .py(px(6.0))
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .child(icon("RefreshIcon", 13.0, t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.0))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    ),
            );
        }

        if let Some(control_bar) = self.render_control_banner(device, ctx.busy, t, cx) {
            content = content.child(control_bar);
        }

        let matching_frame = state
            .frame
            .as_ref()
            .filter(|f| f.device_id == device.id && can_capture);

        if !device.problems.is_empty() {
            if snapshot.environment.needs_host_setup() {
                content = content.child(render_host_setup_card(&snapshot.environment, t));
            }
            content = content.child(render_device_problems_card(device, t));
        } else if device.state == DeviceState::Booting {
            content = content.child(centered_notice(
                "RefreshIcon",
                if t.zh {
                    format!("正在启动 {}…", device.name)
                } else {
                    format!("Starting {}…", device.name)
                },
                Some(
                    t.tr(
                        "A simulator or emulator can take a minute to boot.",
                        "模拟器启动可能要一分钟。",
                    )
                    .into(),
                ),
                None,
                t,
            ));
        } else if device.state == DeviceState::Shutdown {
            let boot_id = device.id.clone();
            let boot_btn = action_btn(
                "devices-boot-btn",
                Some("PlayIcon"),
                t.tr("Start", "启动"),
                true,
                t,
            )
            .when(!ctx.busy, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.open_device(boot_id.clone(), cx);
                }))
            })
            .into_any_element();
            content = content.child(centered_notice(
                "ShutDownIcon",
                if t.zh {
                    format!("{} 已关机", device.name)
                } else {
                    format!("{} is shut down", device.name)
                },
                Some(
                    t.tr(
                        "Start it to see and use its screen.",
                        "启动后才能看到和操作它的屏幕。",
                    )
                    .into(),
                ),
                Some(boot_btn),
                t,
            ));
        } else if device.state == DeviceState::Unavailable {
            content = content.child(centered_notice(
                "Unlink01Icon",
                if t.zh {
                    format!("{} 没有连接", device.name)
                } else {
                    format!("{} is not connected", device.name)
                },
                Some(
                    t.tr(
                        "Connect it to this computer again.",
                        "把它重新连到这台电脑。",
                    )
                    .into(),
                ),
                None,
                t,
            ));
        } else {
            content = content.child(self.render_stream_stage(
                device,
                matching_frame,
                ctx,
                can_interact,
                cx,
            ));

            if !device.input {
                content = content.child(
                    row()
                        .w_full()
                        .px(px(9.0))
                        .py(px(6.0))
                        .gap(px(6.0))
                        .rounded(px(7.0))
                        .bg(t.c("warning-tint"))
                        .child(icon("Alert02Icon", 13.5, t.c("warning")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(11.0))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Touch and text input are not supported on this device; preview only.",
                                    "此设备不支持触控和文字输入，仅支持画面查看。",
                                )),
                        ),
                );
            }

            content = content.child(self.render_hardware_buttons(device, can_interact, t, cx));
            content = content.child(self.render_text_input_bar(can_interact, t, cx));
        }

        let held_devices: Vec<&DeviceEntry> = snapshot
            .devices
            .iter()
            .filter(|d| d.holder == DeviceHolder::Here)
            .collect();
        let mut wrapper = col().flex_1().w_full().min_h_0();
        if held_devices.len() > 1 {
            let mut tab_bar = row()
                .flex_none()
                .w_full()
                .flex_wrap()
                .px(px(10.0))
                .py(px(6.0))
                .gap(px(5.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"));
            for (idx, item) in held_devices.iter().enumerate() {
                let is_active = item.id == device.id;
                let switch_id = item.id.clone();
                tab_bar = tab_bar.child(
                    compact_btn(
                        ("devices-held-tab", idx),
                        None,
                        item.name.clone(),
                        is_active,
                        ctx.busy && !is_active,
                        t,
                    )
                    .when(!is_active && !ctx.busy, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.select_held_device(switch_id.clone(), cx);
                        }))
                    }),
                );
            }
            tab_bar = tab_bar.child(
                icon_only_btn(
                    "devices-held-tab-add",
                    "Add01Icon",
                    t.tr("Add device", "添加设备"),
                    false,
                    ctx.busy,
                    t,
                )
                .when(!ctx.busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.show_device_list(cx);
                    }))
                }),
            );
            wrapper = wrapper.child(tab_bar);
        }
        wrapper = wrapper.child(context_bar);
        if state.more_open {
            wrapper = wrapper.child(self.render_device_more_menu(device, ctx.busy, t, cx));
        }
        wrapper
            .child(
                div()
                    .id("devices-stage-scroll")
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(content),
            )
            .into_any_element()
    }

    fn render_device_more_menu(
        &self,
        device: &DeviceEntry,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let state = &self.live_devices;
        let virtual_dev = device.kind.is_virtual();
        let current_app = if state.appearance_device_id.as_deref() == Some(device.id.as_str()) {
            state.appearance
        } else {
            None
        };
        let app_disabled = busy || state.appearance_loading || current_app.is_none();
        let disconnect_sub = if device.booted_by_host {
            t.tr(
                "Kettu started it, so it shuts down",
                "它是 Kettu 启动的，会一起关机",
            )
        } else if virtual_dev {
            t.tr("It stays on", "它会继续开着")
        } else {
            t.tr("It stays connected", "它会继续连着")
        };

        let dev_id_close = device.id.clone();
        let dev_id_shut = device.id.clone();
        let can_shutdown = virtual_dev && device.state != DeviceState::Shutdown && !busy;

        let mut menu = col()
            .flex_none()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(if state.appearance_loading {
                                t.tr("Appearance · Checking…", "外观 · 检测中…")
                            } else if current_app.is_none() {
                                t.tr("Appearance · Unavailable", "外观 · 不可用")
                            } else {
                                t.tr("Appearance", "外观")
                            }),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                compact_btn(
                                    "devices-more-light",
                                    Some("Sun03Icon"),
                                    t.tr("Light", "浅色"),
                                    current_app == Some(DeviceAppearance::Light),
                                    app_disabled,
                                    t,
                                )
                                .when(!app_disabled, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.set_device_appearance(DeviceAppearance::Light, cx);
                                    }))
                                }),
                            )
                            .child(
                                compact_btn(
                                    "devices-more-dark",
                                    Some("Moon02Icon"),
                                    t.tr("Dark", "深色"),
                                    current_app == Some(DeviceAppearance::Dark),
                                    app_disabled,
                                    t,
                                )
                                .when(!app_disabled, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.set_device_appearance(DeviceAppearance::Dark, cx);
                                    }))
                                }),
                            ),
                    ),
            )
            .child(div().w_full().h(px(1.0)).bg(t.c("border-subtle")))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Disconnect", "断开")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(disconnect_sub),
                            ),
                    )
                    .child(
                        compact_btn(
                            "devices-more-disconnect",
                            Some("Unlink01Icon"),
                            t.tr("Disconnect", "断开"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.close_device(dev_id_close.clone(), cx);
                            }))
                        }),
                    ),
            );

        if virtual_dev {
            menu = menu.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Shut down simulator", "关闭模拟器")),
                    )
                    .child(
                        danger_btn(
                            "devices-more-shutdown",
                            Some("ShutDownIcon"),
                            t.tr("Shut down", "关机"),
                            !can_shutdown,
                            t,
                        )
                        .when(can_shutdown, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.shutdown_device(dev_id_shut.clone(), cx);
                            }))
                        }),
                    ),
            );
        }

        menu
    }

    fn render_control_banner(
        &self,
        device: &DeviceEntry,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let dev_id = device.id.clone();
        let agent_label = device
            .agent_name
            .as_deref()
            .unwrap_or_else(|| t.tr("Agent", "智能体"));
        match device.control {
            DeviceControl::Idle => None,
            DeviceControl::Agent => Some(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("warning-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(140.0))
                            .gap(px(6.0))
                            .child(status_dot(t.c("warning"), 7.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-primary"))
                                    .child(if t.zh {
                                        format!("{agent_label} 正在操作此设备，接管后可点按或输入。")
                                    } else {
                                        format!(
                                            "{agent_label} is using this device. Take over to tap or type."
                                        )
                                    }),
                            ),
                    )
                    .child(
                        compact_btn(
                            "devices-take-over",
                            None,
                            t.tr("Take over", "接管控制"),
                            true,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.take_over_device(dev_id.clone(), cx);
                            }))
                        }),
                    ),
            ),
            DeviceControl::You => Some(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("control-on"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(140.0))
                            .gap(px(6.0))
                            .child(status_dot(t.c("control-on"), 7.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "You have control. Agent calls wait until you hand it back.",
                                        "当前由你控制，交还控制权前智能体将保持等待。",
                                    )),
                            ),
                    )
                    .child(
                        compact_btn(
                            "devices-hand-back",
                            None,
                            t.tr("Hand back", "交还智能体"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.hand_back_device(dev_id.clone(), cx);
                            }))
                        }),
                    ),
            ),
            DeviceControl::Asks => Some(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("warning-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(140.0))
                            .gap(px(6.0))
                            .child(status_dot(t.c("warning"), 7.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Agent asked you to complete a step on this device.",
                                        "智能体请求你在此设备上完成一步操作。",
                                    )),
                            ),
                    )
                    .child(
                        compact_btn(
                            "devices-asks-done",
                            Some("Tick02Icon"),
                            t.tr("Done", "完成"),
                            true,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.hand_back_device(dev_id.clone(), cx);
                            }))
                        }),
                    ),
            ),
        }
    }

    fn render_stream_stage(
        &self,
        device: &DeviceEntry,
        frame: Option<&DecodedDeviceFrame>,
        ctx: &StageRenderCtx,
        can_interact: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = ctx.t;
        let state = &self.live_devices;
        let stage_w = (ctx.width - 36.0).max(140.0);
        let stage_h = (ctx.height - 270.0).clamp(210.0, 760.0);
        let stream_ended = matches!(
            state.stream_state,
            Some(DeviceStreamState::Stopped | DeviceStreamState::Error)
        );

        let Some(decoded) = frame else {
            if stream_ended {
                let reason = state
                    .stream_error
                    .as_deref()
                    .map(|e| safe_error_message(e, t))
                    .unwrap_or_else(|| t.tr("The screen could not be shown.", "画面显示不了。"));
                let retry_btn = action_btn(
                    "devices-stream-retry",
                    Some("RefreshIcon"),
                    t.tr("Reconnect", "重新连接"),
                    false,
                    t,
                )
                .when(!ctx.busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.reconnect_device_stream(cx);
                    }))
                })
                .into_any_element();
                return col()
                    .w_full()
                    .min_h(px(210.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(centered_notice(
                        "Alert02Icon",
                        if t.zh {
                            format!("显示不了 {}", device.name)
                        } else {
                            format!("Couldn’t show {}", device.name)
                        },
                        Some(reason.into()),
                        Some(retry_btn),
                        t,
                    ));
            }
            return col()
                .w_full()
                .min_h(px(210.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(centered_notice(
                    "RefreshIcon",
                    t.tr("Waiting for the screen…", "正在等画面…"),
                    None,
                    None,
                    t,
                ));
        };

        let (frame_w, frame_h) = state
            .screen_info
            .as_ref()
            .filter(|s| s.width > 0 && s.height > 0 && decoded.width == 0)
            .map_or((decoded.width, decoded.height), |s| (s.width, s.height));
        let (vp_w, vp_h) = fit_device_viewport(stage_w, stage_h, frame_w, frame_h)
            .unwrap_or((stage_w.min(260.0), stage_h.min(420.0)));
        let bounds_tracker = state.viewport_bounds.clone();

        let mut viewport = div()
            .id("devices-stream-viewport")
            .relative()
            .flex_none()
            .w(px(vp_w))
            .h(px(vp_h))
            .rounded(px(12.0))
            .overflow_hidden()
            .border_1()
            .border_color(if device.control == DeviceControl::Agent {
                t.c("warning")
            } else {
                t.c("border-strong")
            })
            .bg(t.c("bg-surface"))
            .shadow(card_shadow(t))
            .when(can_interact, |el| el.cursor(CursorStyle::PointingHand))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.handle_device_pointer_down(event.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.handle_device_pointer_move(event.position, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.handle_device_pointer_up(event.position, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.handle_device_pointer_up(event.position, cx);
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(24.0));
                if delta.x.as_f32() != 0.0 || delta.y.as_f32() != 0.0 {
                    this.handle_device_viewport_scroll(
                        event.position,
                        delta.x.as_f32(),
                        delta.y.as_f32(),
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .child(
                gpui::img(decoded.preview.image())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, _, _| {
                        bounds_tracker.set(Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );

        if let Some((tx, ty)) = state.last_tap {
            let dot_x = (tx as f32 * vp_w - 7.0).clamp(0.0, (vp_w - 14.0).max(0.0));
            let dot_y = (ty as f32 * vp_h - 7.0).clamp(0.0, (vp_h - 14.0).max(0.0));
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(dot_x))
                    .top(px(dot_y))
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded(px(999.0))
                    .border_2()
                    .border_color(t.c("on-fill"))
                    .bg(t.c("control-on")),
            );
        }

        if let Some((Some((ax, ay)), at_time)) = state.last_agent_act
            && at_time.elapsed().as_secs() < 3
        {
            let dot_x = (ax as f32 * vp_w - 8.0).clamp(0.0, (vp_w - 16.0).max(0.0));
            let dot_y = (ay as f32 * vp_h - 8.0).clamp(0.0, (vp_h - 16.0).max(0.0));
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(dot_x))
                    .top(px(dot_y))
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(999.0))
                    .border_2()
                    .border_color(t.c("warning"))
                    .bg(t.c("warning-tint")),
            );
        }

        if stream_ended {
            viewport = viewport.child(
                col()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .bg(t.c("bg-app"))
                    .opacity(0.88)
                    .child(
                        compact_btn(
                            "devices-stream-reconnect-overlay",
                            Some("RefreshIcon"),
                            t.tr("Reconnect", "重新连接"),
                            false,
                            ctx.busy,
                            t,
                        )
                        .when(!ctx.busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.reconnect_device_stream(cx);
                            }))
                        }),
                    ),
            );
        }

        let mut wrapper = col()
            .w_full()
            .items_center()
            .gap(px(6.0))
            .py(px(4.0))
            .child(viewport);

        if let Some(err) = state.frame_error.as_deref() {
            wrapper = wrapper.child(
                div()
                    .w_full()
                    .text_center()
                    .whitespace_normal()
                    .text_size(px(11.0))
                    .text_color(t.c("danger"))
                    .child(safe_error_message(err, t)),
            );
        }

        wrapper
    }

    fn render_hardware_buttons(
        &self,
        device: &DeviceEntry,
        can_interact: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let mut bar = row().w_full().flex_wrap().justify_center().gap(px(6.0));
        for &button in DeviceButton::for_platform(device.platform) {
            bar = bar.child(
                compact_btn(
                    ("dev-hw-btn", button as usize),
                    Some(button.icon_name()),
                    button.label(t),
                    false,
                    !can_interact,
                    t,
                )
                .when(can_interact, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        this.send_device_button(button, cx);
                    }))
                }),
            );
        }
        col()
            .w_full()
            .gap(px(5.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Hardware buttons", "硬件键")),
            )
            .child(bar)
    }

    fn render_text_input_bar(
        &self,
        can_interact: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let input_error = self.live_devices.input_error;
        let mut container = col().w_full().gap(px(4.0)).child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Send text", "发送文字")),
        );

        let mut field_row = row().w_full().gap(px(6.0));
        if let Some(input_state) = self.live_devices.text_input.as_ref() {
            field_row = field_row.child(
                row()
                    .flex_1()
                    .min_w_0()
                    .h(px(30.0))
                    .px(px(9.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(if input_error.is_some() {
                        t.c("danger")
                    } else {
                        t.c("border-default")
                    })
                    .when(!can_interact, |el| el.opacity(0.55))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Input::new(input_state)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .w_full()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary")),
                    ),
            );
        }

        field_row = field_row
            .child(
                compact_btn(
                    "devices-send-text",
                    Some("ArrowUp02Icon"),
                    t.tr("Send", "发送"),
                    true,
                    !can_interact,
                    t,
                )
                .when(can_interact, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.submit_device_text_input(window, cx);
                    }))
                }),
            )
            .child(
                compact_btn(
                    "devices-key-backspace",
                    None,
                    t.tr("Bksp", "退格"),
                    false,
                    !can_interact,
                    t,
                )
                .when(can_interact, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.send_device_key("Backspace", cx);
                    }))
                }),
            )
            .child(
                compact_btn(
                    "devices-key-enter",
                    None,
                    t.tr("Enter", "回车"),
                    false,
                    !can_interact,
                    t,
                )
                .when(can_interact, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.send_device_key("Enter", cx);
                    }))
                }),
            );

        container = container.child(field_row);

        if let Some(err) = input_error {
            container = container.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.0))
                    .text_color(t.c("danger"))
                    .child(err.message(t)),
            );
        }

        container
    }
}
