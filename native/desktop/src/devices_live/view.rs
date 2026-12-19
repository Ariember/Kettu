//! GPUI views for the local live Mobile Devices pane.
//! Supports light/dark themes, EN/ZH localization, narrow/wide widths,
//! explicit scanning, confirmation banners, SDK/device setup guides,
//! bounded PNG screenshot interaction, hardware buttons, and IME-safe text input.
use gpui::{
    AnyElement, CursorStyle, Div, ElementId, FontWeight, MouseButton, MouseDownEvent, ObjectFit,
    SharedString, Stateful, canvas, div, prelude::*, px,
};
use gpui_component::{input::Input, scroll::ScrollableElement as _};

use super::{
    ConfirmAction, Snapshot,
    frame::fit_device_viewport,
    protocol::{
        DeviceAction, DeviceButton, DeviceControl, DeviceEntry, DeviceEnvironment, DeviceHolder,
        DeviceState, problem_detail, problem_label, safe_error_message,
    },
};
use crate::{
    Workbench,
    pages::kit::{action_btn, card_shadow, pill_badge, status_dot},
    ui::{Theme, col, icon, row},
};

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
                    "Kettu does not download or install SDKs automatically. Install missing tools locally, then click Refresh.",
                    "Kettu 不会自动下载或安装 SDK。请在本机安装所需工具后点击刷新。",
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

    for problem in &problems {
        card = card.child(
            col()
                .w_full()
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .px(px(10.0))
                .py(px(7.0))
                .gap(px(2.0))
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
                ),
        );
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
                    "Finish these steps on the device or this computer, then click Refresh.",
                    "在设备或本机完成以下步骤后，点击刷新重新检查。",
                )),
        );

    for problem in &device.problems {
        card = card.child(
            col()
                .w_full()
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .px(px(10.0))
                .py(px(7.0))
                .gap(px(2.0))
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
                ),
        );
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
                    t.tr(
                        "Unavailable in remote window",
                        "远端主机窗口不可用",
                    ),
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
                            "Connect to local services to scan and interact with local mobile devices.",
                            "连接本机服务后即可主动扫描并操作本机移动设备。",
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
                            "Start a local session before scanning or connecting a simulator or USB device.",
                            "请先开始一个本机会话，再扫描或连接模拟器与真机。",
                        )
                        .into(),
                    ),
                    None,
                    t,
                ))
                .into_any_element();
        }

        let state = &self.live_devices;
        let busy = state.is_busy();
        let has_snapshot = state.snapshot.is_some();
        let refresh_label = if has_snapshot {
            if busy
                && state
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.action == DeviceAction::List)
            {
                t.tr("Scanning…", "扫描中…")
            } else {
                t.tr("Refresh", "刷新")
            }
        } else if busy {
            t.tr("Scanning…", "扫描中…")
        } else {
            t.tr("Scan", "扫描")
        };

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
                    refresh_label,
                    !has_snapshot,
                    busy,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.request_devices_list(cx);
                    }))
                }),
            );

        let mut root = root.child(header);

        if let Some(confirm) = state.confirm.as_ref() {
            root = root.child(self.render_confirmation_banner(confirm, busy, t, cx));
        }

        if let Some(err_code) = state.error.as_deref()
            && has_snapshot
        {
            root = root.child(self.render_inline_error(err_code, busy, t, cx));
        }

        let body = match state.snapshot.as_ref() {
            None => self.render_unscanned_or_error(busy, state.error.as_deref(), t, cx),
            Some(snapshot) => {
                let selected_here = state
                    .selected_device()
                    .filter(|d| d.holder == DeviceHolder::Here);
                if let Some(device) = selected_here
                    && !state.show_list
                {
                    self.render_device_stage(device, snapshot, width, height, narrow, busy, t, cx)
                } else {
                    self.render_device_list(snapshot, narrow, busy, t, cx)
                }
            }
        };

        root.child(body).into_any_element()
    }

    fn render_confirmation_banner(
        &self,
        confirm: &ConfirmAction,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let (title, detail, confirm_label, is_danger) = match confirm.action {
            DeviceAction::Open => (
                if t.zh {
                    format!("连接 {}？", confirm.device_name)
                } else {
                    format!("Connect {}?", confirm.device_name)
                },
                if confirm.is_virtual_shutdown {
                    t.tr(
                        "This simulator or emulator is shut down and may boot when attached to this session.",
                        "此模拟器当前已关机，连接到当前会话时可能会启动它。",
                    )
                } else {
                    t.tr(
                        "Attach this local device to the current session and capture an on-demand PNG screenshot.",
                        "将此本机设备绑定到当前会话，并请求一张按需 PNG 截图。",
                    )
                },
                t.tr("Confirm connect", "确认连接"),
                false,
            ),
            DeviceAction::Close => (
                if t.zh {
                    format!("断开 {}？", confirm.device_name)
                } else {
                    format!("Disconnect {}?", confirm.device_name)
                },
                t.tr(
                    "Release this device from the current session and stop showing its screen immediately.",
                    "将此设备从当前会话释放，并立即停止显示其画面。",
                ),
                t.tr("Confirm disconnect", "确认断开"),
                true,
            ),
            DeviceAction::TakeOver => (
                if t.zh {
                    format!("接管 {} 控制权？", confirm.device_name)
                } else {
                    format!("Take over {}?", confirm.device_name)
                },
                t.tr(
                    "Agent device calls will wait until you hand control back.",
                    "接管后智能体对设备的调用将暂停等待，直到你交还控制权。",
                ),
                t.tr("Confirm take over", "确认接管"),
                false,
            ),
            DeviceAction::HandBack => (
                if t.zh {
                    format!("将 {} 交还智能体？", confirm.device_name)
                } else {
                    format!("Hand {} back to agent?", confirm.device_name)
                },
                t.tr(
                    "Allow the active agent turn to resume driving this device.",
                    "允许当前智能体会合继续操作此设备。",
                ),
                t.tr("Confirm hand back", "确认交还"),
                false,
            ),
            _ => (
                confirm.device_name.clone(),
                t.tr("Confirm this device action.", "确认执行此设备操作。"),
                t.tr("Confirm", "确认"),
                false,
            ),
        };

        let confirm_btn = if is_danger {
            danger_btn(
                "devices-confirm-accept",
                Some("Unlink01Icon"),
                confirm_label,
                busy,
                t,
            )
        } else {
            compact_btn(
                "devices-confirm-accept",
                Some("CheckmarkCircle02Icon"),
                confirm_label,
                true,
                busy,
                t,
            )
        }
        .when(!busy, |el| {
            el.on_click(cx.listener(|this, _, _, cx| {
                this.execute_device_confirmation(cx);
            }))
        });

        col()
            .flex_none()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .gap(px(6.0))
            .border_b_1()
            .border_color(t.c("border-default"))
            .bg(if is_danger {
                t.c("danger-tint")
            } else {
                t.c("warning-tint")
            })
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(title),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.c("text-secondary"))
                    .child(detail),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .pt(px(2.0))
                    .child(confirm_btn)
                    .child(
                        compact_btn(
                            "devices-confirm-cancel",
                            Some("Cancel01Icon"),
                            t.tr("Cancel", "取消"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_device_confirmation(cx);
                            }))
                        }),
                    ),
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
                    t.tr("Retry", "重试"),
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

    fn render_unscanned_or_error(
        &self,
        busy: bool,
        error: Option<&str>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if busy {
            return centered_notice(
                "RefreshIcon",
                t.tr("Scanning local devices…", "正在扫描本机设备…"),
                Some(
                    t.tr(
                        "Checking local Android and iOS tooling and available simulators or USB devices.",
                        "正在检查本机 Android / iOS 工具链及可用的模拟器或 USB 设备。",
                    )
                    .into(),
                ),
                None,
                t,
            )
            .into_any_element();
        }
        if let Some(code) = error {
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
        let scan_btn = action_btn(
            "devices-initial-scan",
            Some("RefreshIcon"),
            t.tr("Scan devices", "扫描设备"),
            true,
            t,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.request_devices_list(cx);
        }))
        .into_any_element();
        centered_notice(
            "SmartPhone01Icon",
            t.tr("Scan local mobile devices", "扫描本机移动设备"),
            Some(
                t.tr(
                    "Kettu scans only when you ask. Previews use on-demand PNG screenshots (not live video) and never share local devices remotely.",
                    "Kettu 仅在你主动点击时扫描本机设备。画面采用按需 PNG 截图（非实时视频），且绝不向远端开放。",
                )
                .into(),
            ),
            Some(scan_btn),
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
                        "Install Xcode for iOS simulators or the Android SDK for emulators, or connect a phone with a USB cable, then refresh.",
                        "安装 Xcode 可使用 iOS 模拟器，安装 Android SDK 可使用 Android 模拟器；真机请用数据线连接到本机后刷新。",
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
                    t.tr("Available on this computer", "本机可用设备"),
                    &free,
                    narrow,
                    busy,
                    t,
                    cx,
                ));
            }
            if !other.is_empty() {
                content = content.child(self.render_device_group(
                    t.tr("In another session", "被其他会话占用"),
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
            let meta = format!("{} · {}", device.os_summary(), device.kind.label(t));
            let dev_id = device.id.clone();

            let mut badges = row().flex_wrap().gap(px(5.0));
            if let Some(state_pill) = device_state_badge(device, t) {
                badges = badges.child(state_pill);
            }
            if device.holder == DeviceHolder::Other {
                badges = badges.child(pill_badge(
                    t.tr("In another session", "在另一个会话"),
                    t.c("info-tint"),
                    t.c("info"),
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
                                Some("Camera01Icon"),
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
                                    this.stage_device_confirmation(
                                        DeviceAction::Close,
                                        disc_id.clone(),
                                        cx,
                                    );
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
                                t.tr("Start & connect", "启动并连接")
                            } else {
                                t.tr("Connect", "连接")
                            },
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.stage_device_confirmation(
                                    DeviceAction::Open,
                                    open_id.clone(),
                                    cx,
                                );
                            }))
                        }),
                    );
                }
                DeviceHolder::Other => {}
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

    #[allow(clippy::too_many_arguments)]
    fn render_device_stage(
        &self,
        device: &DeviceEntry,
        snapshot: &Snapshot,
        width: f32,
        height: f32,
        narrow: bool,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let state = &self.live_devices;
        let can_capture = device.can_capture();
        let can_interact = device.can_interact() && !busy;
        let dev_id_close = device.id.clone();

        // Device context bar: back to list, name/os, manual capture, disconnect.
        let context_left = row()
            .flex_1()
            .min_w_0()
            .gap(px(6.0))
            .child(
                compact_btn(
                    "devices-back-list",
                    Some("ArrowLeft01Icon"),
                    if narrow {
                        t.tr("List", "列表")
                    } else {
                        t.tr("Devices", "设备列表")
                    },
                    false,
                    busy,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.live_devices.show_list = true;
                        this.live_devices.confirm = None;
                        cx.notify();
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
                            .child(format!(
                                "{} · {}",
                                device.os_summary(),
                                device.kind.label(t)
                            )),
                    ),
            );

        let context_actions = row()
            .flex_none()
            .flex_wrap()
            .gap(px(6.0))
            .child(
                compact_btn(
                    "devices-capture-btn",
                    Some("Camera01Icon"),
                    if narrow {
                        t.tr("Shot", "截屏")
                    } else {
                        t.tr("Refresh shot", "刷新截图")
                    },
                    false,
                    busy || !can_capture,
                    t,
                )
                .when(!busy && can_capture, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.request_selected_capture(cx);
                    }))
                }),
            )
            .child(
                compact_btn(
                    "devices-disconnect-btn",
                    Some("Unlink01Icon"),
                    t.tr("Disconnect", "断开"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_device_confirmation(
                            DeviceAction::Close,
                            dev_id_close.clone(),
                            cx,
                        );
                    }))
                }),
            );

        let context_bar = if narrow {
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

        // Explicit disclosure: bounded on-demand PNG snapshot, not continuous live video.
        let matching_frame = state
            .frame
            .as_ref()
            .filter(|f| f.device_id == device.id && can_capture);
        let status_label: SharedString = if state.decoding {
            t.tr("Decoding PNG screenshot…", "正在解码 PNG 截图…")
                .into()
        } else if let Some(pending) = state.pending.as_ref() {
            match pending.action {
                DeviceAction::Capture => t.tr("Capturing screenshot…", "正在获取截图…").into(),
                DeviceAction::Input => t.tr("Sending input…", "正在发送输入…").into(),
                DeviceAction::Open => t.tr("Starting device…", "正在连接设备…").into(),
                DeviceAction::Close => t.tr("Disconnecting…", "正在断开连接…").into(),
                DeviceAction::TakeOver => t.tr("Taking over…", "正在接管控制…").into(),
                DeviceAction::HandBack => t.tr("Handing back…", "正在交还控制…").into(),
                DeviceAction::List => t.tr("Refreshing…", "正在刷新…").into(),
            }
        } else if let Some(frame) = matching_frame {
            if t.zh {
                format!(
                    "按需 PNG 截图（非实时视频）· {}×{}",
                    frame.width, frame.height
                )
            } else {
                format!(
                    "On-demand PNG snapshot (not live video) · {}×{}",
                    frame.width, frame.height
                )
            }
            .into()
        } else {
            t.tr(
                "On-demand PNG snapshot mode (not live video)",
                "按需 PNG 截图模式（非实时视频）",
            )
            .into()
        };

        content = content.child(
            row()
                .w_full()
                .px(px(9.0))
                .py(px(6.0))
                .gap(px(6.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .child(icon("InformationCircleIcon", 13.5, t.c("text-tertiary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(t.c("text-secondary"))
                        .child(status_label),
                ),
        );

        // Agent/user control handover bar.
        if let Some(control_bar) = self.render_control_banner(device, busy, t, cx) {
            content = content.child(control_bar);
        }

        // Device readiness branches aligned with upstream devices-pane.tsx.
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
                        "A simulator or emulator can take a minute to boot. Click Refresh to check again.",
                        "模拟器启动可能需要一分钟，请稍后点击刷新查看状态。",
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
            .when(!busy, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.stage_device_confirmation(DeviceAction::Open, boot_id.clone(), cx);
                }))
            })
            .into_any_element();
            content = content.child(centered_notice(
                "SmartPhone01Icon",
                if t.zh {
                    format!("{} 已关机", device.name)
                } else {
                    format!("{} is shut down", device.name)
                },
                Some(
                    t.tr(
                        "Start it to capture screenshots and interact with its screen.",
                        "启动后才能获取截图并操作屏幕。",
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
                        "Reconnect the device to this computer, then click Refresh.",
                        "将其重新连接到这台电脑后点击刷新。",
                    )
                    .into(),
                ),
                None,
                t,
            ));
        } else {
            // Ready device: screenshot stage + hardware buttons + explicit text input.
            content = content.child(self.render_screenshot_box(
                device,
                matching_frame,
                width,
                height,
                busy,
                can_interact,
                t,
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
                                    "Touch and text input are not supported on this device; screenshot preview only.",
                                    "此设备不支持触控和文字输入，仅支持截图查看。",
                                )),
                        ),
                );
            }

            content = content.child(self.render_hardware_buttons(device, can_interact, t, cx));
            content = content.child(self.render_text_input_bar(can_interact, t, cx));
        }

        col()
            .flex_1()
            .w_full()
            .min_h_0()
            .child(context_bar)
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

    fn render_control_banner(
        &self,
        device: &DeviceEntry,
        busy: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let dev_id = device.id.clone();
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
                                    .child(t.tr(
                                        "Agent is using this device. Take over to tap or type.",
                                        "智能体正在操作设备，接管控制后可点按或输入。",
                                    )),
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
                                this.stage_device_confirmation(
                                    DeviceAction::TakeOver,
                                    dev_id.clone(),
                                    cx,
                                );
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
                    .bg(t.c("primary-from"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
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
                                this.stage_device_confirmation(
                                    DeviceAction::HandBack,
                                    dev_id.clone(),
                                    cx,
                                );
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
                                        "Agent asked you to complete a step on this device. Tap or type below, then refresh.",
                                        "智能体请求你在此设备上完成一步操作。可在下方点按或输入，完成后点击刷新。",
                                    )),
                            ),
                    )
                    .child(
                        compact_btn(
                            "devices-asks-refresh",
                            Some("RefreshIcon"),
                            t.tr("Refresh", "刷新"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.request_devices_list(cx);
                            }))
                        }),
                    ),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_screenshot_box(
        &self,
        device: &DeviceEntry,
        frame: Option<&super::frame::DecodedDeviceFrame>,
        width: f32,
        height: f32,
        busy: bool,
        can_interact: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let state = &self.live_devices;
        let stage_w = (width - 36.0).max(140.0);
        let stage_h = (height - 320.0).clamp(200.0, 460.0);

        let Some(decoded) = frame else {
            let (glyph, title, detail, btn_label) = if let Some(err) = state.frame_error.as_deref()
            {
                (
                    "Alert02Icon",
                    t.tr("Screenshot failed", "获取截图失败"),
                    safe_error_message(err, t),
                    t.tr("Retry capture", "重试截屏"),
                )
            } else {
                (
                    "Camera01Icon",
                    t.tr("No screenshot loaded", "尚未加载截图"),
                    t.tr(
                        "Request a PNG snapshot to inspect the screen and tap directly on it.",
                        "点击请求一张 PNG 截图即可查看画面并在屏幕上直接点按。",
                    ),
                    t.tr("Capture screenshot", "获取截图"),
                )
            };

            let capture_btn = action_btn(
                "devices-placeholder-capture",
                Some("Camera01Icon"),
                btn_label,
                true,
                t,
            )
            .when(busy, |el| el.opacity(0.45))
            .when(!busy, |el| {
                el.on_click(cx.listener(|this, _, _, cx| {
                    this.request_selected_capture(cx);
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
                    glyph,
                    title,
                    Some(detail.into()),
                    Some(capture_btn),
                    t,
                ));
        };

        let (vp_w, vp_h) = fit_device_viewport(stage_w, stage_h, decoded.width, decoded.height)
            .unwrap_or((stage_w.min(260.0), stage_h.min(420.0)));
        let bounds_tracker = state.viewport_bounds.clone();

        let mut viewport = div()
            .id("devices-screenshot-viewport")
            .relative()
            .flex_none()
            .w(px(vp_w))
            .h(px(vp_h))
            .rounded(px(12.0))
            .overflow_hidden()
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-surface"))
            .shadow(card_shadow(t))
            .when(can_interact, |el| el.cursor(CursorStyle::PointingHand))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.handle_device_viewport_tap(event.position, cx);
                }),
            )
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

        let mut wrapper = col()
            .w_full()
            .items_center()
            .gap(px(6.0))
            .py(px(6.0))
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
        } else if device.input && device.control != DeviceControl::Agent {
            wrapper = wrapper.child(
                div()
                    .text_center()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Click anywhere on the screenshot to tap; refreshes automatically after input.",
                        "点击截图任意位置即可点按；每次输入后会自动刷新一次截图。",
                    )),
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
                    .child(t.tr("Hardware buttons", "硬件按键")),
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

        field_row = field_row.child(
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
