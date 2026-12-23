//! GPUI rendering for the session header external browser button and anchored Share Tab /
//! control panel. Mirrors upstream `ExternalBrowserPanel` and `BrowserEngineSwitcher` without
//! implementing an embedded side browser.

use super::{
    Action, AskOutcome, ControlKind, Engine, ExtensionProfile, SessionSnapshot, SessionTab,
    TabChoice, TabOwner, short_browser_name,
};
use crate::{
    Page, Workbench,
    layout::HEADER,
    settings::{
        SectionId,
        controls::{ghost_btn_small, primary_btn_small, secondary_btn_small},
    },
    ui::{self, Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, MouseButton, SharedString, Window, div, prelude::*,
    px,
};
use gpui_component::tooltip::Tooltip;

fn status_dot(color: Hsla) -> Div {
    div()
        .size(px(7.))
        .rounded(px(999.))
        .flex_shrink_0()
        .bg(color)
}

fn header_status_color(
    t: Theme,
    snap: Option<&SessionSnapshot>,
    any_connected: bool,
    pending_shared: bool,
) -> Hsla {
    if let Some(s) = snap {
        match s.control.kind {
            ControlKind::Agent => return t.c("primary-from"),
            ControlKind::You => return t.c("control-on"),
            ControlKind::Asks => return t.c("warning"),
            ControlKind::Idle => {}
        }
        if s.engine != Engine::Builtin {
            return if s.connected {
                t.c("success")
            } else {
                t.c("shell-faint")
            };
        }
    }
    if pending_shared {
        t.c("primary-from")
    } else if any_connected {
        t.c("success")
    } else {
        t.c("shell-faint")
    }
}

fn header_label(
    t: Theme,
    snap: Option<&SessionSnapshot>,
    profiles: &[ExtensionProfile],
    direct_connected: bool,
) -> String {
    if let Some(s) = snap {
        match s.engine {
            Engine::Extension => {
                let short = s
                    .browser_name
                    .as_deref()
                    .map(short_browser_name)
                    .filter(|n| !n.is_empty());
                return match (short, s.profile_name.as_deref().filter(|p| !p.is_empty())) {
                    (Some(b), Some(p)) => format!("{b} · {p}"),
                    (Some(b), None) => b,
                    _ => t.tr("Browser", "浏览器").to_string(),
                };
            }
            Engine::Autoconnect => {
                return s
                    .browser_name
                    .as_deref()
                    .map(short_browser_name)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "Chrome".to_string());
            }
            Engine::Builtin => {}
        }
    }
    if let Some(pref) = profiles
        .iter()
        .find(|p| p.preferred)
        .or_else(|| profiles.first())
    {
        let short = short_browser_name(&pref.browser);
        if !pref.name.is_empty() {
            return format!("{short} · {}", pref.name);
        }
        return short;
    }
    if direct_connected {
        return "Chrome".to_string();
    }
    t.tr("Browser", "浏览器").to_string()
}

fn header_tooltip(
    t: Theme,
    snap: Option<&SessionSnapshot>,
    profiles: &[ExtensionProfile],
    direct_connected: bool,
    pending_shared: bool,
) -> String {
    if let Some(s) = snap {
        match s.control.kind {
            ControlKind::Agent => {
                return t
                    .tr(
                        "Agent is operating an external browser tab — click to inspect or take over",
                        "智能体正在操作外部浏览器标签 — 点击查看或接管",
                    )
                    .to_string();
            }
            ControlKind::You => {
                return t
                    .tr(
                        "You took over the browser tab — click to hand back",
                        "你已接管浏览器标签 — 点击交还给智能体",
                    )
                    .to_string();
            }
            ControlKind::Asks => {
                return t
                    .tr(
                        "Browser step waiting for you — click to respond",
                        "浏览器步骤正在等待你完成 — 点击处理",
                    )
                    .to_string();
            }
            ControlKind::Idle => {}
        }
        if s.engine != Engine::Builtin && s.connected {
            let count = s.tabs.len();
            return if t.zh {
                format!("外部浏览器已连接 · {count} 个会话标签（点击管理与共享标签）")
            } else {
                format!(
                    "External browser connected · {count} session {} (click to share or manage tabs)",
                    if count == 1 { "tab" } else { "tabs" }
                )
            };
        }
    }
    if pending_shared {
        return t
            .tr(
                "A browser tab is staged from the extension and will bind on the next turn",
                "浏览器扩展已暂存共享标签，将在下一次对话自动绑定",
            )
            .to_string();
    }
    if !profiles.is_empty() || direct_connected {
        return t
            .tr(
                "External browser ready — click to connect or share a tab",
                "外部浏览器已就绪 — 点击连接或共享标签页",
            )
            .to_string();
    }
    t.tr(
        "External browser — connect Chrome/Edge extension or Chrome remote debugging",
        "外部浏览器 — 连接 Chrome/Edge 扩展或 Chrome 远程调试",
    )
    .to_string()
}

impl Workbench {
    pub(crate) fn render_session_browser_header_button(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.local_external_browser_available() {
            return None;
        }
        let session = self.sessions.get(index)?;
        let read_only = session.live.source.origin.as_deref() == Some("bot_work");
        if read_only {
            return None;
        }

        let t = self.theme;
        let snap = self.session_browser.session(index);
        let overview = &self.session_browser.overview;
        let profiles = snap
            .filter(|s| !s.profiles.is_empty())
            .map(|s| s.profiles.as_slice())
            .unwrap_or(overview.profiles.as_slice());
        let any_connected = !profiles.is_empty() || overview.direct_connected;
        let open = self.session_browser.open_row == Some(index);
        let dot_color = header_status_color(t, snap, any_connected, overview.pending_shared);
        let tab_count = snap.map_or(0, |s| s.tabs.len());
        let show_label = width >= 540.;
        let label = header_label(t, snap, profiles, overview.direct_connected);
        let tip = header_tooltip(
            t,
            snap,
            profiles,
            overview.direct_connected,
            overview.pending_shared,
        );
        let glyph = if any_connected || snap.is_some_and(|s| s.engine != Engine::Builtin) {
            "BrowserIcon"
        } else {
            "Globe02Icon"
        };

        let mut btn = row()
            .id(("session-browser-trigger", index))
            .role(gpui::Role::Button)
            .aria_label(SharedString::new(label.clone()))
            .h(px(28.))
            .px(px(if show_label { 8. } else { 6. }))
            .gap(px(6.))
            .flex_shrink_0()
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .when(open, |el| el.bg(t.c("shell-select")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .hover(|s| s.bg(t.c("shell-hover")))
            .active(|s| s.bg(t.c("shell-select")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_session_browser_panel(index, window, cx);
            }))
            .child(icon(glyph, 15., t.c("shell-muted")))
            .child(status_dot(dot_color));

        if show_label {
            btn = btn.child(
                div()
                    .max_w(px(136.))
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(label),
            );
        }

        if tab_count > 0 {
            btn = btn.child(
                div()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(999.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(tab_count.to_string()),
            );
        }

        if show_label {
            btn = btn.child(icon("ArrowDown01Icon", 12., t.c("shell-faint")));
        }

        Some(btn.into_any_element())
    }

    pub(crate) fn render_session_browser_panel(
        &mut self,
        w: f32,
        h: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row_id = self.session_browser.open_row?;
        if !self.local_external_browser_available() || row_id >= self.sessions.len() {
            self.session_browser.close_panel();
            return None;
        }
        let t = self.theme;
        let session = &self.sessions[row_id];
        let read_only = session.live.source.origin.as_deref() == Some("bot_work");
        let agent_name = if !session.live.agent_id.is_empty() {
            session.live.agent_id.clone()
        } else {
            session.agent.to_string()
        };
        let snap = self.session_browser.session(row_id).cloned();
        let overview = self.session_browser.overview.clone();
        let profiles = snap
            .as_ref()
            .filter(|s| !s.profiles.is_empty())
            .map(|s| s.profiles.clone())
            .unwrap_or_else(|| overview.profiles.clone());
        let picker_tabs = self.session_browser.picker_tabs.clone();
        let loading_tabs = self.session_browser.loading_tabs;
        let panel_error = self.session_browser.error.clone();

        let panel_w = (w - 24.).clamp(280., 380.);
        let max_body_h = (h - HEADER - 88.).max(200.);

        let header = row()
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.))
            .border_b(px(1.))
            .border_color(t.c("border-subtle"))
            .child(icon("BrowserIcon", 16., t.c("shell-ink")))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .truncate()
                            .child(t.tr("External Browser", "外部浏览器")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .truncate()
                            .child(header_label(
                                t,
                                snap.as_ref(),
                                &profiles,
                                overview.direct_connected,
                            )),
                    ),
            )
            .child(
                row()
                    .id("session-browser-refresh")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Refresh", "刷新"))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_session_browser(row_id, Action::Overview, cx);
                        this.request_session_browser(row_id, Action::State { row_id }, cx);
                        this.request_session_browser(row_id, Action::ListTabs { row_id }, cx);
                    }))
                    .child(icon("RefreshIcon", 14., t.c("shell-muted"))),
            )
            .child(
                row()
                    .id("session-browser-settings")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Browser settings", "浏览器设置"))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.session_browser.close_panel();
                        this.settings.open_section(SectionId::Browser);
                        this.navigate(Page::Settings, window, cx);
                    }))
                    .child(icon("Settings02Icon", 14., t.c("shell-muted"))),
            )
            .child(
                row()
                    .id("session-browser-close")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Close", "关闭"))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_session_browser_panel(cx);
                    }))
                    .child(icon("Cancel01Icon", 14., t.c("shell-muted"))),
            );

        let mut body = col().p(px(10.)).gap(px(10.)).min_w_0();

        if read_only {
            body = body.child(
                row()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Alert02Icon", 15., t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Isolated Bot work sessions cannot access your external desktop browser.",
                                "隔离 Bot 工作会话无法访问你的外部桌面浏览器。",
                            )),
                    ),
            );
        } else {
            // 1. Live control card (Agent / You / Asks)
            if let Some(ref s) = snap
                && s.connected
                && s.control.kind != ControlKind::Idle
            {
                body = body.child(self.render_control_card(row_id, &agent_name, s, cx));
            }

            // 2. Engine / Profile Switcher (Extension profiles + Chrome AutoConnect)
            body = body.child(self.render_target_switcher(
                row_id,
                snap.as_ref(),
                &profiles,
                &overview,
                cx,
            ));

            // 3. Offline guidance card if no active target connected
            let current_offline = snap.as_ref().is_some_and(|s| !s.connected)
                || (snap.is_none() && !overview.any_connected());
            if current_offline && !overview.any_connected() {
                body = body.child(
                    col()
                        .p(px(10.))
                        .gap(px(8.))
                        .rounded(px(10.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(8.))
                                .items_start()
                                .child(icon("Alert02Icon", 15., t.c("warning")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 0.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(t.tr(
                                                    "No external browser connected",
                                                    "尚未连接外部浏览器",
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 1.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(
                                                    snap.as_ref()
                                                        .and_then(|s| s.error.clone())
                                                        .filter(|e| !e.trim().is_empty())
                                                        .unwrap_or_else(|| {
                                                            t.tr(
                                                                "Connect the Kettu Chrome/Edge extension or enable Chrome remote debugging in Browser Settings.",
                                                                "请在「浏览器设置」中连接 Kettu Chrome/Edge 扩展，或开启 Chrome 远程调试。",
                                                            )
                                                            .to_string()
                                                        }),
                                                ),
                                        ),
                                ),
                        )
                        .child(row().gap(px(6.)).child(primary_btn_small(
                            t,
                            "session-browser-open-settings",
                            t.tr("Open Browser Settings", "打开浏览器设置"),
                            true,
                            cx,
                            |this, window, cx| {
                                this.session_browser.close_panel();
                                this.settings.open_section(SectionId::Browser);
                                this.navigate(Page::Settings, window, cx);
                            },
                        ))),
                );
            }

            // 4. Active Session Tabs (Kettu-owned & User-shared)
            if let Some(ref s) = snap {
                let owned: Vec<&SessionTab> = s
                    .tabs
                    .iter()
                    .filter(|tab| tab.owner == TabOwner::Agent)
                    .collect();
                let shared: Vec<&SessionTab> = s
                    .tabs
                    .iter()
                    .filter(|tab| tab.owner == TabOwner::User)
                    .collect();

                if !owned.is_empty() {
                    body = body.child(self.render_session_tabs_section(
                        row_id,
                        t.tr("Kettu tabs", "Kettu 标签页"),
                        &owned,
                        s.agent_tab.as_deref(),
                        s.control.kind == ControlKind::Agent,
                        true,
                        cx,
                    ));
                }
                if !shared.is_empty() {
                    body = body.child(self.render_session_tabs_section(
                        row_id,
                        t.tr("Shared tabs", "已共享标签页"),
                        &shared,
                        s.agent_tab.as_deref(),
                        s.control.kind == ControlKind::Agent,
                        false,
                        cx,
                    ));
                }
            }

            // 5. Share Tab Picker (Open desktop browser tabs)
            if overview.any_connected() || snap.as_ref().is_some_and(|s| s.connected) {
                body = body.child(self.render_share_tab_picker(
                    row_id,
                    &picker_tabs,
                    loading_tabs,
                    panel_error.as_deref(),
                    cx,
                ));
            }

            // 6. Privacy footer (Tab isolation count)
            if let Some(ref s) = snap
                && s.connected
            {
                let count = s.private_tab_count;
                let msg = if t.zh {
                    format!("另有 {count} 个浏览器标签页对智能体不可见")
                } else {
                    format!(
                        "{count} other browser {} hidden from agents",
                        if count == 1 { "tab stays" } else { "tabs stay" }
                    )
                };
                body = body.child(
                    row()
                        .px(px(6.))
                        .pt(px(6.))
                        .gap(px(6.))
                        .border_t(px(1.))
                        .border_color(t.c("border-subtle"))
                        .child(icon("ViewOffIcon", 14., t.c("shell-faint")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-faint"))
                                .child(msg),
                        ),
                );
            }
        }

        let scroll_view = div()
            .relative()
            .min_w_0()
            .max_h(px(max_body_h))
            .child(
                div()
                    .id("session-browser-scroll")
                    .max_h(px(max_body_h))
                    .overflow_y_scroll()
                    .track_scroll(&self.session_browser.scroll)
                    .child(body),
            )
            .child(ui::scrollbar(
                "session-browser-scrollbar",
                &self.session_browser.scroll,
                t,
            ));

        let card = col()
            .id("session-browser-panel")
            .occlude()
            .w(px(panel_w))
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("popover"))
            .shadow(ui::dialog_shadow(t))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(scroll_view);

        let backdrop = div()
            .id("session-browser-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_session_browser_panel(cx);
                }),
            );

        Some(
            div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(
                    div()
                        .absolute()
                        .top(px(HEADER + 6.))
                        .right(px(12.))
                        .child(card),
                )
                .into_any_element(),
        )
    }

    fn render_target_switcher(
        &self,
        row_id: usize,
        snap: Option<&SessionSnapshot>,
        profiles: &[ExtensionProfile],
        overview: &super::Overview,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let current_engine = snap.map_or(Engine::Builtin, |s| s.engine);
        let current_instance = snap.and_then(|s| s.instance_id.as_deref());

        let mut box_el = col().gap(px(4.)).min_w_0().child(
            div()
                .px(px(4.))
                .text_size(px(t.ui - 2.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-faint"))
                .child(t.tr("BROWSER TARGET", "浏览器目标")),
        );

        for (idx, profile) in profiles.iter().enumerate() {
            let short = short_browser_name(&profile.browser);
            let label = format!("{short} · {}", profile.name);
            let active = current_engine == Engine::Extension
                && current_instance
                    .map(|id| id == profile.instance_id)
                    .unwrap_or(profile.preferred);
            let instance_id = profile.instance_id.clone();
            box_el = box_el.child(
                row()
                    .id(("session-browser-profile", idx))
                    .role(gpui::Role::Button)
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(active, |el| el.bg(t.c("shell-select")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_session_browser(
                            row_id,
                            Action::SetEngine {
                                row_id,
                                engine: Engine::Extension,
                                instance_id: Some(instance_id.clone()),
                            },
                            cx,
                        );
                    }))
                    .child(icon("BrowserIcon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("shell-ink"))
                            .child(label),
                    )
                    .when(profiles.len() > 1 && profile.preferred, |el| {
                        el.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(t.ui - 2.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Default", "默认")),
                        )
                    })
                    .when(!profile.extension.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(t.ui - 2.5))
                                .text_color(t.c("shell-faint"))
                                .child(format!("v{}", profile.extension)),
                        )
                    })
                    .child(status_dot(t.c("success")))
                    .when(active, |el| {
                        el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
                    }),
            );
        }

        // Chrome 144+ Direct (AutoConnect) row
        let auto_active = current_engine == Engine::Autoconnect;
        let auto_ready = overview.direct_connected || overview.direct_port.is_some();
        let auto_title = overview
            .direct_browser
            .as_deref()
            .map(short_browser_name)
            .filter(|s| !s.is_empty())
            .map(|b| {
                if t.zh {
                    format!("{b} 直连 (CDP)")
                } else {
                    format!("{b} direct (CDP)")
                }
            })
            .unwrap_or_else(|| t.tr("Chrome direct (CDP)", "Chrome 直连 (CDP)").to_string());

        box_el = box_el.child(
            row()
                .id("session-browser-autoconnect")
                .role(gpui::Role::Button)
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .when(auto_active, |el| el.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_session_browser(
                        row_id,
                        Action::SetEngine {
                            row_id,
                            engine: Engine::Autoconnect,
                            instance_id: None,
                        },
                        cx,
                    );
                }))
                .child(icon("Globe02Icon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(if auto_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.c("shell-ink"))
                        .child(auto_title),
                )
                .child(status_dot(if overview.direct_connected {
                    t.c("success")
                } else if auto_ready {
                    t.c("warning")
                } else {
                    t.c("shell-faint")
                }))
                .when(auto_active, |el| {
                    el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
                }),
        );

        box_el
    }

    fn render_control_card(
        &self,
        row_id: usize,
        agent_name: &str,
        snap: &SessionSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active_tab = snap
            .agent_tab
            .as_deref()
            .and_then(|id| snap.tabs.iter().find(|tab| tab.id == id))
            .or_else(|| snap.tabs.first());
        let tab_title = active_tab
            .map(|tab| tab.title.as_str())
            .or(snap.browser_name.as_deref())
            .unwrap_or("Browser");
        let active_tab_id = active_tab.map(|tab| tab.id.clone());

        let (glyph, accent, title, sub) = match snap.control.kind {
            ControlKind::Agent => (
                "Cursor02Icon",
                t.c("primary-from"),
                if t.zh {
                    format!("{agent_name} 正在操作「{tab_title}」")
                } else {
                    format!("{agent_name} is operating \"{tab_title}\"")
                },
                t.tr(
                    "Input is locked while the agent runs. Take over to interact.",
                    "智能体执行期间页面输入已锁定，点击「接管」即可操作。",
                )
                .to_string(),
            ),
            ControlKind::You => (
                "Cursor02Icon",
                t.c("control-on"),
                if t.zh {
                    format!("你已接管「{tab_title}」")
                } else {
                    format!("You took over \"{tab_title}\"")
                },
                if t.zh {
                    format!("{agent_name} 正在等待你交还控制权。")
                } else {
                    format!("{agent_name} is waiting for you to hand back control.")
                },
            ),
            ControlKind::Asks => (
                "Key01Icon",
                t.c("warning"),
                if t.zh {
                    format!("{agent_name} 需要你完成此步骤")
                } else {
                    format!("{agent_name} asked you to finish this step")
                },
                snap.control
                    .ask
                    .as_ref()
                    .map(|a| a.reason.clone())
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| {
                        t.tr(
                            "Complete the action in the browser, then click Done.",
                            "请在浏览器中完成操作后点击「完成」。",
                        )
                        .to_string()
                    }),
            ),
            ControlKind::Idle => unreachable!(),
        };

        let mut actions = row().gap(px(6.)).flex_wrap();
        match snap.control.kind {
            ControlKind::Agent => {
                if let Some(tab_id) = active_tab_id {
                    actions = actions.child(primary_btn_small(
                        t,
                        "session-browser-focus-active",
                        t.tr("Focus tab", "定位标签"),
                        true,
                        cx,
                        move |this, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::FocusTab {
                                    row_id,
                                    target_id: tab_id.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
                actions = actions.child(secondary_btn_small(
                    t,
                    "session-browser-take-over",
                    t.tr("Take over", "接管"),
                    Some("Cursor02Icon"),
                    cx,
                    move |this, _, cx| {
                        this.request_session_browser(row_id, Action::TakeOver { row_id }, cx);
                    },
                ));
            }
            ControlKind::You => {
                actions = actions.child(primary_btn_small(
                    t,
                    "session-browser-hand-back",
                    t.tr("Hand back", "交还"),
                    true,
                    cx,
                    move |this, _, cx| {
                        this.request_session_browser(row_id, Action::HandBack { row_id }, cx);
                    },
                ));
                if let Some(tab_id) = active_tab_id {
                    actions = actions.child(secondary_btn_small(
                        t,
                        "session-browser-focus-you",
                        t.tr("Focus tab", "定位标签"),
                        Some("LinkSquare02Icon"),
                        cx,
                        move |this, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::FocusTab {
                                    row_id,
                                    target_id: tab_id.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
            }
            ControlKind::Asks => {
                if let Some(tab_id) = active_tab_id {
                    actions = actions.child(secondary_btn_small(
                        t,
                        "session-browser-focus-ask",
                        t.tr("Focus tab", "定位标签"),
                        Some("LinkSquare02Icon"),
                        cx,
                        move |this, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::FocusTab {
                                    row_id,
                                    target_id: tab_id.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
                actions = actions
                    .child(primary_btn_small(
                        t,
                        "session-browser-ask-done",
                        t.tr("Done", "完成"),
                        true,
                        cx,
                        move |this, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::AnswerAsk {
                                    row_id,
                                    outcome: AskOutcome::Done,
                                },
                                cx,
                            );
                        },
                    ))
                    .child(ghost_btn_small(
                        t,
                        "session-browser-ask-skip",
                        t.tr("Skip", "跳过"),
                        cx,
                        move |this, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::AnswerAsk {
                                    row_id,
                                    outcome: AskOutcome::Skipped,
                                },
                                cx,
                            );
                        },
                    ));
            }
            ControlKind::Idle => {}
        }

        col()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(accent.opacity(0.45))
            .child(
                row()
                    .gap(px(8.))
                    .items_start()
                    .child(icon(glyph, 15., accent))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(sub),
                            ),
                    ),
            )
            .child(actions)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_session_tabs_section(
        &self,
        row_id: usize,
        title: &'static str,
        tabs: &[&SessionTab],
        agent_tab: Option<&str>,
        agent_active: bool,
        owned: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut section = col().gap(px(4.)).min_w_0().child(
            row()
                .px(px(4.))
                .gap(px(6.))
                .when(owned, |el| el.child(status_dot(t.c("primary-from"))))
                .child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-faint"))
                        .child(format!("{title} · {}", tabs.len())),
                ),
        );

        for (idx, tab) in tabs.iter().enumerate() {
            let is_active = agent_tab == Some(tab.id.as_str());
            let focus_id = tab.id.clone();
            let remove_id = tab.id.clone();
            let focus_el_id: (&'static str, usize) = if owned {
                ("session-browser-focus-owned", idx)
            } else {
                ("session-browser-focus-shared", idx)
            };
            let remove_el_id: (&'static str, usize) = if owned {
                ("session-browser-close-owned", idx)
            } else {
                ("session-browser-revoke-shared", idx)
            };
            let mut item = row()
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon(
                    "Globe02Icon",
                    14.,
                    if is_active && agent_active {
                        t.c("primary-from")
                    } else {
                        t.c("shell-muted")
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
                                .text_color(t.c("shell-ink"))
                                .child(tab.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-faint"))
                                .child(tab.url.clone()),
                        ),
                )
                .child(
                    row()
                        .id(focus_el_id)
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Focus tab", "定位标签"))
                        .size(px(24.))
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::FocusTab {
                                    row_id,
                                    target_id: focus_id.clone(),
                                },
                                cx,
                            );
                        }))
                        .child(icon("LinkSquare02Icon", 13., t.c("shell-muted"))),
                );

            if owned {
                item = item.child(
                    row()
                        .id(remove_el_id)
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Close tab", "关闭标签"))
                        .size(px(24.))
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_session_browser(
                                row_id,
                                Action::CloseTab {
                                    row_id,
                                    target_id: remove_id.clone(),
                                },
                                cx,
                            );
                        }))
                        .child(icon("Cancel01Icon", 13., t.c("shell-muted"))),
                );
            } else {
                item = item.child(secondary_btn_small(
                    t,
                    remove_el_id,
                    t.tr("Revoke", "收回"),
                    None,
                    cx,
                    move |this, _, cx| {
                        this.request_session_browser(
                            row_id,
                            Action::RevokeTab {
                                row_id,
                                target_id: remove_id.clone(),
                            },
                            cx,
                        );
                    },
                ));
            }

            section = section.child(item);
        }

        section
    }

    fn render_share_tab_picker(
        &self,
        row_id: usize,
        tabs: &[TabChoice],
        loading: bool,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut section = col().gap(px(4.)).min_w_0().child(
            row()
                .px(px(4.))
                .gap(px(6.))
                .child(icon("PlusSignIcon", 12., t.c("shell-faint")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(t.ui - 2.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("SHARE A BROWSER TAB", "共享浏览器标签页")),
                ),
        );

        if loading {
            return section.child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading open browser tabs…", "正在读取已打开的浏览器标签…")),
            );
        }

        if let Some(err) = error
            && tabs.is_empty()
        {
            return section.child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(if t.zh {
                        format!("无法读取浏览器标签（{err}）")
                    } else {
                        format!("Could not list browser tabs ({err})")
                    }),
            );
        }

        if tabs.is_empty() {
            return section.child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No shareable web tabs found in the connected browser.",
                        "已连接的浏览器中暂无可共享的网页标签。",
                    )),
            );
        }

        for (idx, tab) in tabs.iter().enumerate() {
            let target_id = tab.target_id.clone();
            let already_shared = tab.already_shared;
            let owned = tab.owned_by_kettu;
            section = section.child(
                row()
                    .id(("session-browser-pick-tab", idx))
                    .role(gpui::Role::Button)
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .when(!owned, |el| {
                        el.cursor_pointer().hover(|s| s.bg(t.c("shell-hover")))
                    })
                    .when(owned, |el| el.opacity(0.6))
                    .when(!owned, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            let action = if already_shared {
                                Action::RevokeTab {
                                    row_id,
                                    target_id: target_id.clone(),
                                }
                            } else {
                                Action::ShareTab {
                                    row_id,
                                    target_id: target_id.clone(),
                                    make_active: true,
                                }
                            };
                            this.request_session_browser(row_id, action, cx);
                        }))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(tab.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-faint"))
                                    .child(tab.url.clone()),
                            ),
                    )
                    .when(already_shared || owned, |el| {
                        el.child(icon("Tick02Icon", 14., t.c("success")))
                    }),
            );
        }

        section
    }
}
