//! Upstream-aligned overview and Tier 3 Plugin Home views for `market_live::nativeext`.
//! Responsive across narrow and wide windows, light and dark themes, and EN / zh-CN copy.

use gpui::prelude::*;
use gpui::{AnyElement, Div, SharedString, Window, div, px};

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, item_tile_sized,
    kettu_input, status_pill, text_medium, toggle_switch, verified_badge,
};
use crate::host::live as host_live;
use crate::market_live::ExtensionPanel;
use crate::ui::{Theme, col, icon, row, scrollbar, test_target};

use super::{
    BusyAction, NativeExtOverview, OwnHarnessFilter, WireAgentOwnPluginDetail,
    WireNativeExtSettings, WireNativePlugin, nativeext_error_label,
};

fn tile_for_native_plugin(plugin: &WireNativePlugin) -> TileBrand {
    if plugin.shares_screen {
        TileBrand::RemoteDesktop
    } else if plugin.on_demand {
        TileBrand::DesignTeal
    } else {
        TileBrand::Kettu
    }
}

fn run_status_copy(
    plugin: &WireNativePlugin,
    local_available: bool,
    t: Theme,
) -> (&'static str, PillTone) {
    if !local_available {
        return (
            t.tr("Manage on this computer", "仅限本机管理"),
            PillTone::Neutral,
        );
    }
    match plugin.install_state.as_str() {
        "installed" => {}
        "downloading" => return (t.tr("Downloading…", "下载中…"), PillTone::Info),
        "verifying" => return (t.tr("Verifying…", "校验中…"), PillTone::Info),
        "error" => return (t.tr("Installation failed", "安装失败"), PillTone::Bad),
        _ => return (t.tr("Not installed", "未安装"), PillTone::Neutral),
    }
    if plugin.recall.as_ref().is_some_and(|r| r.stopped) {
        return (t.tr("Recalled", "已召回"), PillTone::Bad);
    }
    if plugin.on_demand {
        return (
            t.tr("Starts when a session needs it", "按会话需要自动启动"),
            PillTone::Info,
        );
    }
    match plugin.run_state.as_str() {
        "running" => (
            if plugin.is_dynamic_island {
                t.tr("Running on Built-in Display", "正在内建显示屏上运行")
            } else {
                t.tr("Running on This computer", "正在本机运行")
            },
            PillTone::Ok,
        ),
        "starting" => (t.tr("Starting…", "启动中…"), PillTone::Info),
        "failed" => (t.tr("Stopped", "已停止"), PillTone::Bad),
        _ => (t.tr("Off", "已关闭"), PillTone::Neutral),
    }
}

fn run_dot_color(plugin: &WireNativePlugin, local_available: bool, t: Theme) -> gpui::Hsla {
    if !local_available || plugin.install_state != "installed" {
        return t.c("shell-faint");
    }
    if plugin.recall.as_ref().is_some_and(|r| r.stopped) {
        return t.c("danger");
    }
    if plugin.on_demand {
        return t.c("info");
    }
    match plugin.run_state.as_str() {
        "running" => t.c("success"),
        "starting" => t.c("tone-amber"),
        "failed" => t.c("danger"),
        _ => t.c("shell-faint"),
    }
}

pub(super) fn permission_label(perm: &str, t: Theme) -> (&str, &'static str) {
    match perm {
        "remote.hosts" => (
            t.tr("Remote hosts", "远端主机列表"),
            t.tr(
                "Reads your paired hosts so Remote Desktop can advertise this computer.",
                "读取已配对主机信息，以便在设备间展示远程桌面入口。",
            ),
        ),
        "remote.stream" => (
            t.tr("Screen streaming", "屏幕画面传输"),
            t.tr(
                "Captures displays and streams video over an end-to-end encrypted data lane.",
                "采集显示器画面并通过端到端加密数据通道传输。",
            ),
        ),
        "desktop.control" => (
            t.tr("Mouse & keyboard control", "键鼠控制"),
            t.tr(
                "Injects pointer and keyboard input while an authorized owner session is active.",
                "在已授权的所有者连接期间注入鼠标与键盘输入。",
            ),
        ),
        _ => (
            perm,
            t.tr(
                "Declared capability verified in the signed plugin manifest.",
                "已在签名清单中声明并校验的扩展权限。",
            ),
        ),
    }
}

fn where_icon_name(icon_kind: &str) -> &'static str {
    match icon_kind {
        "shield" => "Shield01Icon",
        "bell" => "InformationCircleIcon",
        _ => "Store01Icon",
    }
}

fn where_badge_copy(badge: &str, t: Theme) -> (&'static str, PillTone) {
    match badge {
        "active" => (t.tr("Active", "已启用"), PillTone::Ok),
        "automatic" => (t.tr("Automatic", "自动"), PillTone::Info),
        _ => (t.tr("Off", "关闭"), PillTone::Neutral),
    }
}

fn failure_banner_copy(
    plugin: &WireNativePlugin,
    t: Theme,
) -> Option<(&'static str, String, &'static str, bool)> {
    if plugin.install_state == "error"
        && let Some(err) = plugin.install_error.as_deref()
    {
        return Some((
            t.tr("Installation failed", "安装失败"),
            err.to_owned(),
            t.tr("Try again", "重试"),
            false,
        ));
    }
    if plugin.install_state == "installed" && plugin.run_state == "failed" {
        let (title, body, action, is_restart) = match plugin.failure_reason.as_deref() {
            Some("crashed") => (
                t.tr("Stopped after repeated crashes", "多次崩溃后已自动停止"),
                t.tr(
                    "This plugin exited repeatedly and was paused. Restart it to try again.",
                    "该插件短时间内多次异常退出并已暂停，点击重试以重新启动。",
                ),
                t.tr("Try again", "重试"),
                true,
            ),
            Some("protocol") => (
                t.tr("Incompatible plugin version", "插件版本不兼容"),
                t.tr(
                    "The installed binary is not compatible with this Oinas build. Reinstall to fetch a matching signed release.",
                    "已安装的二进制与当前 Oinas 版本不兼容，请重新安装匹配的签名版本。",
                ),
                t.tr("Reinstall", "重新安装"),
                false,
            ),
            Some("missing") => (
                t.tr("Plugin files missing", "插件文件缺失"),
                t.tr(
                    "The managed plugin binary could not be found on disk. Reinstall to restore it.",
                    "受管目录中找不到该插件的二进制文件，请重新安装以恢复。",
                ),
                t.tr("Reinstall", "重新安装"),
                false,
            ),
            _ => (
                t.tr("Signature verification failed", "签名校验失败"),
                t.tr(
                    "Oinas refused to run this plugin because its signature or integrity check could not be verified.",
                    "因签名或完整性校验未通过，Oinas 已拒绝启动该插件。",
                ),
                t.tr("Reinstall", "重新安装"),
                false,
            ),
        };
        return Some((title, body.to_owned(), action, is_restart));
    }
    if plugin.install_state == "installed"
        && let Some(err) = plugin.update_error.as_deref()
    {
        return Some((
            t.tr("Update failed", "更新失败"),
            err.to_owned(),
            t.tr("Try again", "重试"),
            false,
        ));
    }
    None
}

fn section_heading(label: &'static str, count: Option<usize>, t: Theme) -> Div {
    row()
        .gap(px(8.))
        .items_center()
        .child(
            div()
                .text_size(px(14.5))
                .font_weight(text_medium(label))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .when_some(count, |el, n| {
            el.child(status_pill(t, n.to_string(), PillTone::Neutral))
        })
}

fn side_fact_row(label: &'static str, value: Div, has_top_border: bool, t: Theme) -> Div {
    row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(px(12.))
        .py(px(9.))
        .px(px(14.))
        .when(has_top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            div()
                .flex_none()
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(label),
        )
        .child(value)
}

fn matches_query(haystack: &str, needle: &str) -> bool {
    needle.is_empty() || haystack.to_lowercase().contains(needle)
}

fn native_matches_query(plugin: &WireNativePlugin, needle: &str) -> bool {
    [
        &plugin.title,
        &plugin.summary,
        &plugin.id,
        &plugin.publisher,
        &plugin.platform_label,
    ]
    .iter()
    .any(|text| matches_query(text, needle))
}

impl Workbench {
    pub(super) fn render_nativeext_root(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let width = self.market_sheet_width(window);
        let narrow = width <= 820.;
        let detail = self.live_market.nativeext.selected_plugin_id.clone();
        let scroll_handle = if detail.is_some() {
            self.live_market.nativeext.detail_scroll.clone()
        } else {
            self.live_market.nativeext.scroll.clone()
        };

        let body = if let Some(selected_id) = detail {
            self.render_nativeext_plugin_home(&selected_id, narrow, cx)
        } else {
            self.render_nativeext_overview(narrow, window, cx)
        };

        let modal = self.render_nativeext_modal(cx);

        div()
            .id("market-nativeext-root")
            .relative()
            .size_full()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("market-nativeext-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .child(self.market_sheet_column(width).child(body)),
            )
            .child(scrollbar("market-nativeext-scrollbar", &scroll_handle, t))
            .when_some(modal, |el, dialog| el.child(dialog))
            .into_any_element()
    }

    fn render_nativeext_overview(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filter_input = self.ensure_nativeext_filter_input(window, cx);
        let query = filter_input.read(cx).value().trim().to_lowercase();
        let harness_filter = self.live_market.nativeext.harness_filter;
        let overview = self.live_market.nativeext.overview.clone();
        let overview_loading = self.live_market.nativeext.overview_loading;
        let overview_error = self.live_market.nativeext.overview_error.clone();
        let action_error = self.live_market.nativeext.action_error.clone();
        let checking_all = self.live_market.nativeext.checking_all_updates;
        let own_refreshing = self.live_market.nativeext.own_refreshing;
        let local_available = overview.as_ref().is_some_and(|o| o.local_available);

        let header = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .items_start()
            .gap(px(12.))
            .child(
                col()
                    .flex_1()
                    .min_w(px(220.))
                    .max_w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(text_medium(t.tr(
                                "Native & agent plugins",
                                "原生扩展与智能体插件",
                            )))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Native & agent plugins", "原生扩展与智能体插件")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Signed Tier 3 native helpers on this computer, plus plugins already configured in Claude Code and Codex.",
                                "管理本机已签名的 Tier 3 原生扩展，并查看 Claude Code 与 Codex 已有插件。",
                            )),
                    ),
            )
            .child(
                row()
                    .max_w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(local_available, |el| {
                        el.child(
                            button_base(
                                "nativeext-check-all-updates",
                                if checking_all {
                                    t.tr("Checking…", "检查中…")
                                } else {
                                    t.tr("Check for updates", "检查更新")
                                },
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(checking_all, |b| b.opacity(0.55).cursor_default().tab_stop(false))
                            .when(!checking_all, |btn| {
                                btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.request_nativeext_check_updates(None, cx);
                                    cx.notify();
                                }))
                            }),
                        )
                    })
                    .child(
                        button_base(
                            "nativeext-refresh-overview",
                            t.tr("Refresh", "刷新"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(overview_loading, |b| b.opacity(0.55).cursor_default().tab_stop(false))
                        .when(!overview_loading, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_market_nativeext(true, cx);
                            }))
                        }),
                    ),
            );

        let filter_bar = row()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(if narrow { 180. } else { 260. }))
                    .child(kettu_input(
                        &filter_input,
                        Some("Search01Icon"),
                        true,
                        32.,
                        t,
                    )),
            )
            .child(crate::settings::controls::segmented_small(
                t,
                "nativeext-harness",
                harness_filter,
                &[
                    (OwnHarnessFilter::All, t.tr("All", "全部")),
                    (OwnHarnessFilter::ClaudeCode, "Claude Code"),
                    (OwnHarnessFilter::Codex, "Codex"),
                ],
                cx,
                |this, value, _, cx| {
                    this.live_market.nativeext.harness_filter = value;
                    cx.notify();
                },
            ));

        let mut content = col().w_full().gap(px(18.)).child(header).child(filter_bar);

        if let Some(err_code) = action_error {
            content = content.child(
                row()
                    .w_full()
                    .p(px(12.))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(nativeext_error_label(&err_code, t)),
                    ),
            );
        }

        if let Some(err_code) = overview_error {
            return content.child(
                card_surface(t).p(px(16.)).gap(px(10.)).child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(icon("AlertCircleIcon", 16., t.c("tone-red")))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(t.c("shell-ink"))
                                        .child(nativeext_error_label(&err_code, t)),
                                ),
                        )
                        .child(
                            button_base(
                                "nativeext-retry-overview",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_nativeext_overview(false, cx);
                                cx.notify();
                            })),
                        ),
                ),
            );
        }

        let Some(ov) = overview else {
            return content.child(
                card_surface(t).p(px(18.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(if overview_loading {
                            t.tr(
                                "Loading native extensions and agent plugins…",
                                "正在加载原生扩展与智能体插件…",
                            )
                        } else {
                            t.tr(
                                "Connect to the local host to view native extensions.",
                                "请先连接本机宿主以查看原生扩展。",
                            )
                        }),
                ),
            );
        };

        content = content
            .child(self.render_tier3_section(&ov, &query, narrow, cx))
            .child(self.render_own_plugins_section(
                &ov,
                &query,
                harness_filter,
                own_refreshing,
                cx,
            ));

        content
    }

    pub(crate) fn native_market_matches(
        &self,
        query: &str,
        installed: bool,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<(usize, Div)> {
        if self.is_remote_workspace() {
            return None;
        }
        let overview = self.live_market.nativeext.overview.as_ref()?;
        if !overview.local_available {
            return None;
        }
        let plugins = overview
            .native_plugins
            .iter()
            .filter(|p| {
                (if installed {
                    p.install_state == "installed"
                } else {
                    !p.on_demand && (query.is_empty() || p.install_state != "installed")
                }) && native_matches_query(p, query)
            })
            .collect::<Vec<_>>();
        if plugins.is_empty() {
            return None;
        }
        Some((
            plugins.len(),
            card_surface(self.theme).overflow_hidden().children(
                plugins
                    .into_iter()
                    .enumerate()
                    .map(|(idx, p)| self.render_tier3_row(p, idx > 0, narrow, cx)),
            ),
        ))
    }

    fn render_tier3_section(
        &self,
        ov: &NativeExtOverview,
        query: &str,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filtered: Vec<&WireNativePlugin> = ov
            .native_plugins
            .iter()
            .filter(|p| native_matches_query(p, query))
            .collect();

        let installed_count = self.market_nativeext_installed_count();
        let pending_updates = self.market_nativeext_pending_update_count();
        let mut heading = section_heading(
            t.tr("Native desktop plugins", "客户端原生插件"),
            Some(filtered.len()),
            t,
        )
        .flex_wrap();
        if ov.local_available && installed_count > 0 {
            let installed_lbl = if t.zh {
                format!("已安装 {installed_count}")
            } else {
                format!("{installed_count} installed")
            };
            heading = heading.child(status_pill(t, installed_lbl, PillTone::Ok));
        }
        if ov.local_available && pending_updates > 0 {
            let updates_lbl = if t.zh {
                format!("{pending_updates} 个可更新")
            } else if pending_updates == 1 {
                "1 update".to_owned()
            } else {
                format!("{pending_updates} updates")
            };
            heading = heading.child(status_pill(t, updates_lbl, PillTone::Accent));
        }

        let mut sec = col().w_full().gap(px(10.)).child(heading);

        if !ov.local_available {
            return sec.child(
                card_surface(t).p(px(14.)).child(
                    row()
                        .gap(px(10.))
                        .items_start()
                        .child(icon("Shield01Icon", 15., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Native desktop plugins can only be installed and managed directly on this computer.",
                                    "客户端原生插件仅支持在本机直接安装与管理，远端工作区无法操作。",
                                )),
                        ),
                ),
            );
        }

        if let Some(err) = ov.native_plugins_error.as_deref() {
            sec = sec.child(
                card_surface(t).p(px(14.)).child(
                    row()
                        .gap(px(8.))
                        .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("tone-red"))
                                .child(nativeext_error_label(err, t)),
                        ),
                ),
            );
        }

        if filtered.is_empty() {
            return sec.child(
                card_surface(t).p(px(16.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(if query.is_empty() {
                            t.tr(
                                "No compatible native plugins are available for this system.",
                                "当前系统暂无兼容的客户端原生插件。",
                            )
                        } else {
                            t.tr(
                                "No native plugins match your filter.",
                                "没有匹配的原生插件。",
                            )
                        }),
                ),
            );
        }

        let card = card_surface(t).overflow_hidden().children(
            filtered
                .into_iter()
                .enumerate()
                .map(|(idx, plugin)| self.render_tier3_row(plugin, idx > 0, narrow, cx)),
        );
        sec.child(card)
    }

    fn render_tier3_row(
        &self,
        plugin: &WireNativePlugin,
        has_top_border: bool,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let plugin_id = plugin.id.clone();
        let open_id = plugin.id.clone();
        let installed = plugin.install_state == "installed";
        let installing = matches!(plugin.install_state.as_str(), "downloading" | "verifying")
            || self.live_market.nativeext.busy_action_for(&plugin.id) == Some(BusyAction::Install);
        let busy = self.live_market.nativeext.is_plugin_busy(&plugin.id);
        let (status_text, status_tone) = run_status_copy(plugin, true, t);
        let ver_str = plugin
            .installed_version
            .as_deref()
            .unwrap_or(plugin.version.as_str());

        let action_end = if installed {
            let toggle_id = plugin.id.clone();
            let next_enabled = !plugin.enabled;
            row()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .when(plugin.update_available && !narrow, |el| {
                    el.child(status_pill(t, t.tr("Update", "可更新"), PillTone::Accent))
                })
                .when(!plugin.on_demand, |el| {
                    el.child(
                        toggle_switch(
                            SharedString::from(format!("nativeext-row-switch-{}", plugin.id)),
                            plugin.enabled,
                            t,
                        )
                        .when(!busy, |sw| {
                            sw.on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if next_enabled
                                    && this.live_market.extension_panel.is_none()
                                    && this
                                        .live_market
                                        .nativeext
                                        .find_plugin(&toggle_id)
                                        .and_then(|p| p.recall.as_ref())
                                        .is_some_and(|r| r.stopped)
                                {
                                    this.open_market_nativeext_plugin(
                                        toggle_id.clone(),
                                        window,
                                        cx,
                                    );
                                }
                                this.request_nativeext_set_enabled(
                                    toggle_id.clone(),
                                    next_enabled,
                                    None,
                                    cx,
                                );
                                cx.notify();
                            }))
                        }),
                    )
                })
                .when(plugin.on_demand, |el| {
                    el.child(status_pill(
                        t,
                        t.tr("On demand", "按需启动"),
                        PillTone::Info,
                    ))
                })
                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
        } else if !plugin.compatible {
            row().child(status_pill(
                t,
                t.tr("Unavailable", "不可用"),
                PillTone::Neutral,
            ))
        } else {
            let install_id = plugin.id.clone();
            let install_lbl = if installing {
                if plugin
                    .install_progress
                    .as_ref()
                    .is_some_and(|p| p.stage == "verifying")
                {
                    t.tr("Verifying…", "校验中…").to_owned()
                } else if let Some(progress) = &plugin.install_progress {
                    let pct = progress.percent;
                    if t.zh {
                        format!("下载中… {pct}%")
                    } else {
                        format!("Downloading… {pct}%")
                    }
                } else {
                    t.tr("Installing…", "安装中…").to_owned()
                }
            } else {
                t.tr("Install", "安装").to_owned()
            };
            test_target(row(), &format!("market-native-install-{plugin_id}"))
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(
                    button_base(
                        SharedString::from(format!("nativeext-row-install-{}", plugin.id)),
                        install_lbl,
                        None,
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy || installing, |btn| {
                        btn.opacity(0.55).cursor_default().tab_stop(false)
                    })
                    .when(!busy && !installing, |btn| {
                        btn.on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if this.live_market.extension_panel != Some(ExtensionPanel::Native) {
                                this.open_market_nativeext_plugin(install_id.clone(), window, cx);
                            }
                            this.live_market.nativeext.install_dialog_plugin_id =
                                Some(install_id.clone());
                            cx.notify();
                        }))
                    }),
                )
                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
        };

        test_target(row(), &format!("market-native-row-{plugin_id}"))
            .id(SharedString::from(format!("nativeext-row-{plugin_id}")))
            .role(gpui::Role::Button)
            .aria_label(plugin.title.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-selected")))
            .w_full()
            .min_h(px(64.))
            .px(px(14.))
            .py(px(11.))
            .gap(px(12.))
            .items_center()
            .cursor_pointer()
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_market_nativeext_plugin(open_id.clone(), window, cx);
            }))
            .child(item_tile_sized(tile_for_native_plugin(plugin), 38., t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&plugin.title))
                                    .text_color(t.c("shell-ink"))
                                    .child(plugin.title.clone()),
                            )
                            .when(plugin.official, |el| el.child(verified_badge(t)))
                            .child(status_pill(
                                t,
                                if plugin.platform_label.is_empty() {
                                    t.tr("Native", "原生").to_owned()
                                } else {
                                    format!(
                                        "{} · {}",
                                        t.tr("Native", "原生"),
                                        plugin.platform_label
                                    )
                                },
                                PillTone::Neutral,
                            ))
                            .when(!ver_str.is_empty(), |el| {
                                el.child(status_pill(t, format!("v{ver_str}"), PillTone::Neutral))
                            })
                            .when(!narrow, |el| {
                                el.child(status_pill(t, status_text, status_tone))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(plugin.summary.clone()),
                    ),
            )
            .child(action_end)
    }

    fn render_own_plugins_section(
        &self,
        ov: &NativeExtOverview,
        query: &str,
        harness_filter: OwnHarnessFilter,
        refreshing: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filtered: Vec<&WireAgentOwnPluginDetail> = ov
            .own_plugins
            .iter()
            .filter(|p| match harness_filter {
                OwnHarnessFilter::All => true,
                OwnHarnessFilter::ClaudeCode => p.harness == "claude-code",
                OwnHarnessFilter::Codex => p.harness == "codex",
            })
            .filter(|p| {
                matches_query(&p.id, query)
                    || matches_query(&p.name, query)
                    || p.marketplace
                        .as_deref()
                        .is_some_and(|m| matches_query(m, query))
                    || matches_query(&p.agent_name, query)
                    || p.project_label
                        .as_deref()
                        .is_some_and(|l| matches_query(l, query))
            })
            .collect();

        let header = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap(px(8.))
            .child(section_heading(
                t.tr("Agent plugins (read-only)", "智能体已有插件（只读）"),
                Some(filtered.len()),
                t,
            ))
            .child(
                button_base(
                    "nativeext-refresh-own",
                    if refreshing {
                        t.tr("Refreshing…", "刷新中…")
                    } else {
                        t.tr("Refresh list", "刷新列表")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(!refreshing, |btn| {
                    btn.on_click(cx.listener(|this, _, _, cx| {
                        this.request_nativeext_refresh_own(cx);
                        cx.notify();
                    }))
                }),
            );

        let mut sec = col().w_full().gap(px(10.)).child(header).child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Listed directly from Claude Code and Codex. Oinas no longer modifies harness-owned plugins; manage them in Claude Code or Codex.",
                    "直接读取自 Claude Code 与 Codex 的已有插件。Oinas 仅列出而不修改智能体自带插件，请在对应智能体中管理。",
                )),
        );

        if let Some(err) = ov.own_plugins_error.as_deref() {
            sec = sec.child(
                card_surface(t).p(px(12.)).child(
                    row()
                        .gap(px(8.))
                        .child(icon("AlertCircleIcon", 14., t.c("tone-red")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("tone-red"))
                                .child(nativeext_error_label(err, t)),
                        ),
                ),
            );
        }

        for err in &ov.own_plugin_errors {
            let msg = if t.zh {
                format!("无法读取 {} 的插件：{}", err.agent_name, err.message)
            } else {
                format!(
                    "Couldn't read {}'s plugins: {}",
                    err.agent_name, err.message
                )
            };
            sec = sec.child(
                row()
                    .w_full()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("tone-amber"))
                            .child(msg),
                    ),
            );
        }

        if filtered.is_empty() {
            return sec.child(
                card_surface(t).p(px(16.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(
                            if query.is_empty() && harness_filter == OwnHarnessFilter::All {
                                t.tr(
                                    "No Claude Code or Codex plugins were detected on this host.",
                                    "当前宿主机未检测到 Claude Code 或 Codex 已安装的自带插件。",
                                )
                            } else {
                                t.tr(
                                    "No agent plugins match the current filter.",
                                    "当前筛选条件下没有匹配的智能体插件。",
                                )
                            },
                        ),
                ),
            );
        }

        let list = card_surface(t).overflow_hidden().children(
            filtered
                .into_iter()
                .enumerate()
                .map(|(idx, p)| render_own_plugin_detail_row(p, idx > 0, t)),
        );
        sec.child(list)
    }

    fn render_nativeext_plugin_home(
        &self,
        plugin_id: &str,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let back_bar = row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                row()
                    .id("nativeext-home-back")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Native & agent plugins", "原生扩展与智能体插件"))
                    .h(px(28.))
                    .px(px(8.))
                    .ml(px(-6.))
                    .gap(px(5.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.open_market_nativeext(window, cx);
                    }))
                    .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.bg(t.c("bg-selected")))
                    .child(t.tr("Native & agent plugins", "原生扩展与智能体插件")),
            );

        let back_bar = self.live_market.nativeext.from_overview.then_some(back_bar);
        let Some(plugin) = self.live_market.nativeext.find_plugin(plugin_id).cloned() else {
            let loading = self.live_market.nativeext.detail_loading
                || self.live_market.nativeext.overview_loading;
            let detail_err = self.live_market.nativeext.detail_error.clone();
            let missing = self.live_market.nativeext.detail_missing;
            return col().w_full().gap(px(16.)).children(back_bar).child(
                card_surface(t).p(px(20.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(if detail_err.is_some() {
                            t.c("tone-red")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(if let Some(code) = detail_err.as_deref() {
                            nativeext_error_label(code, t)
                        } else if loading && !missing {
                            t.tr("Loading native plugin…", "正在加载原生插件…")
                        } else {
                            t.tr(
                                "This native plugin is not available on this computer.",
                                "该原生插件在当前电脑上不可用。",
                            )
                        }),
                ),
            );
        };

        let local_available = self.live_market.nativeext.local_available();
        let installed = local_available && plugin.install_state == "installed";
        let installing = local_available
            && (plugin.install_state == "downloading" || plugin.install_state == "verifying");
        let busy = self.live_market.nativeext.is_plugin_busy(&plugin.id);
        let (run_text, _tone) = run_status_copy(&plugin, local_available, t);
        let dot_color = run_dot_color(&plugin, local_available, t);
        let ver_str = plugin
            .installed_version
            .as_deref()
            .unwrap_or(plugin.version.as_str());

        let header_actions = self.render_home_header_actions(
            &plugin,
            local_available,
            installed,
            installing,
            busy,
            cx,
        );

        let hero = row()
            .w_full()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(14.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(240.))
                    .max_w_full()
                    .items_start()
                    .gap(px(14.))
                    .child(item_tile(tile_for_native_plugin(&plugin), true, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(7.))
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(text_medium(&plugin.title))
                                            .text_color(t.c("shell-ink"))
                                            .child(plugin.title.clone()),
                                    )
                                    .child(status_pill(
                                        t,
                                        t.tr("Plugin", "插件"),
                                        PillTone::Neutral,
                                    ))
                                    .child(status_pill(
                                        t,
                                        format!(
                                            "{} · {}",
                                            t.tr("Native", "原生"),
                                            plugin.platform_label
                                        ),
                                        PillTone::Info,
                                    )),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(plugin.publisher.clone())
                                    .when(plugin.official, |el| el.child(verified_badge(t)))
                                    .child("·")
                                    .child(format!("v{ver_str}"))
                                    .when(plugin.rolled_back, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Rolled back", "已回滚"),
                                            PillTone::Warn,
                                        ))
                                    })
                                    .child("·")
                                    .child(
                                        row()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .w(px(7.))
                                                    .h(px(7.))
                                                    .rounded(px(999.))
                                                    .bg(dot_color),
                                            )
                                            .child(run_text),
                                    ),
                            )
                            .when(!plugin.summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(13.))
                                        .line_height(px(19.))
                                        .text_color(t.c("shell-muted"))
                                        .child(plugin.summary.clone()),
                                )
                            }),
                    ),
            )
            .child(header_actions.max_w_full());

        let mut page = col().w_full().gap(px(16.)).children(back_bar).child(hero);

        let state = &self.live_market.nativeext;
        if let Some(err_code) = state
            .action_error
            .as_deref()
            .or(state.detail_error.as_deref())
        {
            page = page.child(
                row()
                    .w_full()
                    .p(px(12.))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(nativeext_error_label(err_code, t)),
                    ),
            );
        }

        // Recall notice panel (aligned with upstream `NativeRecallPanel`).
        if installed && let Some(recall) = plugin.recall.as_ref() {
            let pid_uninstall = plugin.id.clone();
            let pid_turn_on = plugin.id.clone();
            let heading = if recall.stopped {
                t.tr("Security recall — plugin stopped", "安全召回 · 插件已停用")
            } else {
                t.tr(
                    "Security recall — running at your request",
                    "安全召回 · 已按你的确认继续运行",
                )
            };
            let advice_text = recall.advice.clone().unwrap_or_else(|| {
                t.tr(
                    "Uninstall this plugin unless you have verified the advisory does not affect you.",
                    "建议立即卸载此插件，除非你已确认该通告不影响当前使用。",
                )
                .to_owned()
            });
            page = page.child(
                col()
                    .w_full()
                    .p(px(14.))
                    .gap(px(10.))
                    .rounded(px(11.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(8.))
                            .items_center()
                            .child(icon("Alert02Icon", 16., t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(heading))
                                    .text_color(t.c("tone-red"))
                                    .child(heading),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-ink"))
                            .child(recall.reason.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(advice_text),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "nativeext-recall-uninstall",
                                    t.tr("Uninstall", "卸载"),
                                    Some("Delete02Icon"),
                                    BtnVariant::Danger,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!busy, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_market.nativeext.uninstall_dialog_plugin_id =
                                            Some(pid_uninstall.clone());
                                        cx.notify();
                                    }))
                                }),
                            )
                            .when(recall.stopped, |el| {
                                el.child(
                                    button_base(
                                        "nativeext-recall-turn-on",
                                        t.tr("Turn on anyway", "仍然开启"),
                                        None,
                                        BtnVariant::Ghost,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(!busy, |btn| {
                                        btn.on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_market.nativeext.turn_on_recalled_plugin_id =
                                                Some(pid_turn_on.clone());
                                            cx.notify();
                                        }))
                                    }),
                                )
                            }),
                    ),
            );
        }

        // Update banner (aligned with upstream `native-plugin-home.tsx`).
        if installed
            && !installing
            && plugin.update_available
            && let Some(latest) = plugin.latest_version.as_deref()
        {
            let pid_update = plugin.id.clone();
            let pid_defer = plugin.id.clone();
            let title = if plugin.update_deferred {
                if t.zh {
                    format!("断开连接后将自动更新至 v{latest}")
                } else {
                    format!("Update v{latest} queued after disconnect")
                }
            } else if t.zh {
                format!("插件有可用更新 v{latest}")
            } else {
                format!("Plugin update v{latest} available")
            };
            let body = if plugin.update_deferred {
                t.tr(
                    "The update will install automatically once active sessions end.",
                    "当前活跃会话结束后会自动完成更新。",
                )
                .to_owned()
            } else {
                plugin.update_notes.clone().unwrap_or_else(|| {
                    t.tr(
                        "Update this plugin in place without upgrading Oinas.",
                        "无需升级 Oinas 主程序即可原地更新该插件。",
                    )
                    .to_owned()
                })
            };
            page = page.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .p(px(14.))
                    .rounded(px(11.))
                    .bg(t.c("control-on-tint"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(body),
                            ),
                    )
                    .child(if plugin.update_deferred {
                        button_base(
                            "nativeext-cancel-defer",
                            t.tr("Cancel deferred update", "取消排队更新"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_defer_update(pid_defer.clone(), false, cx);
                                cx.notify();
                            }))
                        })
                    } else {
                        button_base(
                            "nativeext-apply-update",
                            if plugin.active_session_count > 0 {
                                t.tr("Update…", "更新…")
                            } else {
                                t.tr("Update", "立即更新")
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_update(pid_update.clone(), false, cx);
                                cx.notify();
                            }))
                        })
                    }),
            );
        }

        // Download / verify progress banner.
        if installing && let Some(progress) = plugin.install_progress.as_ref() {
            let pct = progress.percent.min(100);
            let label = if progress.stage == "verifying" {
                t.tr("Verifying SHA-256 & signature…", "正在校验 SHA-256 与签名…")
                    .to_owned()
            } else if t.zh {
                format!("正在下载… {pct}%")
            } else {
                format!("Downloading… {pct}%")
            };
            page = page.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&label))
                                    .text_color(t.c("shell-ink"))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(format!("{pct}%")),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded(px(999.))
                            .bg(t.c("bg-subtle"))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative((pct as f32) / 100.0))
                                    .bg(t.c("control-on")),
                            ),
                    ),
            );
        }

        // Failure banner.
        if let Some((f_title, f_body, f_action, is_restart)) = failure_banner_copy(&plugin, t) {
            let pid_fail = plugin.id.clone();
            page = page.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .p(px(14.))
                    .rounded(px(11.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(200.))
                            .items_start()
                            .gap(px(10.))
                            .child(icon("Alert02Icon", 16., t.c("tone-red")))
                            .child(
                                col()
                                    .flex_1()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(text_medium(f_title))
                                            .text_color(t.c("tone-red"))
                                            .child(f_title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-ink"))
                                            .child(f_body),
                                    ),
                            ),
                    )
                    .child(
                        button_base(
                            "nativeext-failure-action",
                            f_action,
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                if is_restart {
                                    this.request_nativeext_restart(pid_fail.clone(), cx);
                                } else {
                                    this.live_market.nativeext.install_dialog_plugin_id =
                                        Some(pid_fail.clone());
                                }
                                cx.notify();
                            }))
                        }),
                    ),
            );
        }

        let main_col = self.render_home_main_column(&plugin, installed, busy, cx);
        let side_col = self.render_home_side_column(&plugin);

        let columns = if narrow {
            col().w_full().gap(px(18.)).child(main_col).child(side_col)
        } else {
            row()
                .w_full()
                .items_start()
                .gap(px(24.))
                .child(main_col.flex_1().min_w_0())
                .child(side_col.w(px(276.)).flex_none())
        };

        page.child(columns)
    }

    fn render_home_header_actions(
        &self,
        plugin: &WireNativePlugin,
        local_available: bool,
        installed: bool,
        installing: bool,
        busy: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        if !local_available {
            return row().child(status_pill(
                t,
                t.tr("Manage on this computer", "仅限本机管理"),
                PillTone::Neutral,
            ));
        }
        let busy_action = self.live_market.nativeext.busy_action_for(&plugin.id);
        let install_busy = installing || busy_action == Some(BusyAction::Install);
        if !installed && !plugin.compatible {
            return row().child(status_pill(
                t,
                t.tr("Unavailable", "不可用"),
                PillTone::Neutral,
            ));
        }
        if !installed {
            let pid = plugin.id.clone();
            return test_target(row(), "market-native-home-install").child(
                button_base(
                    "nativeext-home-install",
                    if install_busy {
                        t.tr("Installing…", "安装中…")
                    } else {
                        t.tr("Install", "安装")
                    },
                    None,
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .when(busy || installing, |btn| {
                    btn.opacity(0.55).cursor_default().tab_stop(false)
                })
                .when(!busy && !installing, |btn| {
                    btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.nativeext.install_dialog_plugin_id = Some(pid.clone());
                        cx.notify();
                    }))
                }),
            );
        }

        let pid_toggle = plugin.id.clone();
        let next_on = !plugin.enabled;
        let pid_check = plugin.id.clone();
        let pid_restart = plugin.id.clone();
        let pid_rollback = plugin.id.clone();
        let checking = plugin.checking_update || busy_action == Some(BusyAction::CheckUpdates);
        let restarting = busy_action == Some(BusyAction::Restart);
        let rolling_back = busy_action == Some(BusyAction::Rollback);

        row()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .when(!plugin.on_demand, |el| {
                el.child(
                    toggle_switch("nativeext-home-switch", plugin.enabled, t).when(!busy, |sw| {
                        sw.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_nativeext_set_enabled(
                                pid_toggle.clone(),
                                next_on,
                                None,
                                cx,
                            );
                            cx.notify();
                        }))
                    }),
                )
            })
            .child(
                button_base(
                    "nativeext-home-check-updates",
                    if checking {
                        t.tr("Checking…", "检查中…")
                    } else {
                        t.tr("Check for updates", "检查更新")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(!busy && !plugin.checking_update, |btn| {
                    btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.request_nativeext_check_updates(Some(pid_check.clone()), cx);
                        cx.notify();
                    }))
                }),
            )
            .when(!plugin.on_demand, |el| {
                el.child(
                    button_base(
                        "nativeext-home-restart",
                        if restarting {
                            t.tr("Restarting…", "重启中…")
                        } else {
                            t.tr("Restart", "重启")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!busy, |btn| {
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_nativeext_restart(pid_restart.clone(), cx);
                            cx.notify();
                        }))
                    }),
                )
            })
            .when_some(plugin.previous_version.as_ref(), |el, prev_ver| {
                let lbl = if rolling_back {
                    t.tr("Rolling back…", "回滚中…").to_owned()
                } else if t.zh {
                    format!("回滚至 v{prev_ver}")
                } else {
                    format!("Roll back to v{prev_ver}")
                };
                el.child(
                    button_base(
                        "nativeext-home-rollback",
                        lbl,
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!busy, |btn| {
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_nativeext_rollback(pid_rollback.clone(), cx);
                            cx.notify();
                        }))
                    }),
                )
            })
    }

    fn render_home_main_column(
        &self,
        plugin: &WireNativePlugin,
        installed: bool,
        busy: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let settings = self
            .live_market
            .nativeext
            .overview
            .as_ref()
            .and_then(|ov| ov.settings.as_ref());

        let mut main = col().gap(px(18.));

        if plugin.is_dynamic_island
            && let Some(s) = settings
        {
            main = main.child(
                self.render_dynamic_island_settings_card(&plugin.id, installed, busy, s, cx),
            );
        }
        if plugin.shares_screen {
            if let Some(s) = settings {
                main = main.child(self.render_remote_desktop_settings_card(s));
            }
            if installed && self.live_market.nativeext.platform() == "darwin" {
                main = main
                    .child(self.render_remote_desktop_macos_permissions_card(&plugin.id, busy, cx));
            }
        }

        // Where it shows up.
        if !plugin.where_items.is_empty() {
            let where_card = card_surface(t).overflow_hidden().children(
                plugin.where_items.iter().enumerate().map(|(idx, item)| {
                    let (badge_lbl, badge_tone) = where_badge_copy(&item.badge, t);
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .px(px(14.))
                        .py(px(11.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .items_start()
                                .gap(px(10.))
                                .child(icon(where_icon_name(&item.icon), 15., t.c("shell-muted")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(&item.title))
                                                .text_color(t.c("shell-ink"))
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-muted"))
                                                .child(item.description.clone()),
                                        ),
                                ),
                        )
                        .child(status_pill(t, badge_lbl, badge_tone))
                }),
            );
            main = main.child(
                col()
                    .gap(px(8.))
                    .child(section_heading(
                        t.tr("Where it shows up", "出现位置"),
                        None,
                        t,
                    ))
                    .child(where_card),
            );
        }

        // Permissions & security.
        let perm_title = if plugin.permissions.title.is_empty() {
            t.tr("Runs with restricted access", "以受限权限运行")
                .to_owned()
        } else {
            plugin.permissions.title.clone()
        };
        let mut perm_card = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .items_center()
                .gap(px(10.))
                .px(px(14.))
                .py(px(12.))
                .child(
                    row()
                        .flex_1()
                        .min_w(px(200.))
                        .items_start()
                        .gap(px(10.))
                        .child(icon("Shield01Icon", 15., t.c("shell-strong")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(&perm_title))
                                        .text_color(t.c("shell-ink"))
                                        .child(perm_title),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(plugin.permissions.description.clone()),
                                ),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .when(plugin.permissions.notarized, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Apple Notarized", "Apple 公证"),
                                PillTone::Neutral,
                            ))
                        })
                        .when(plugin.permissions.sha256_verified, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("SHA-256 Verified", "SHA-256 已校验"),
                                PillTone::Ok,
                            ))
                        }),
                ),
        );

        for item in &plugin.permissions.declared {
            let (name, desc) = permission_label(&item.permission, t);
            perm_card = perm_card.child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(name))
                                    .text_color(t.c("shell-ink"))
                                    .child(name.to_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(desc),
                            ),
                    )
                    .when(item.risk == "high", |el| {
                        el.child(status_pill(t, t.tr("High risk", "高风险"), PillTone::Bad))
                    }),
            );
        }

        main = main.child(
            col()
                .gap(px(8.))
                .child(section_heading(
                    t.tr("Permissions & security", "权限与安全"),
                    None,
                    t,
                ))
                .child(perm_card),
        );

        // Uninstall danger footer (only when installed).
        if installed {
            let pid_uninstall = plugin.id.clone();
            let hint = if plugin.is_dynamic_island {
                if t.zh {
                    format!(
                        "卸载将删除 {} 的插件文件，并自动恢复系统通知。",
                        plugin.size_label
                    )
                } else {
                    format!(
                        "Uninstalling removes {} of plugin files and automatically re-enables system notifications.",
                        plugin.size_label
                    )
                }
            } else if plugin.shares_screen {
                if t.zh {
                    format!(
                        "卸载将停止活跃会话、删除 {} 的辅助程序文件，并关闭远程桌面访问。",
                        plugin.size_label
                    )
                } else {
                    format!(
                        "Uninstalling stops active sessions, removes {} of helper files, and turns off remote desktop access.",
                        plugin.size_label
                    )
                }
            } else if t.zh {
                format!("卸载将停止插件并删除 {} 的插件文件。", plugin.size_label)
            } else {
                format!(
                    "Uninstalling stops the plugin and removes {} of plugin files.",
                    plugin.size_label
                )
            };

            main = main.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .p(px(14.))
                    .rounded(px(12.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.))
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(hint),
                    )
                    .child(
                        button_base(
                            "nativeext-home-uninstall",
                            if self.live_market.nativeext.busy_action_for(&plugin.id)
                                == Some(BusyAction::Uninstall)
                            {
                                t.tr("Uninstalling…", "卸载中…")
                            } else {
                                t.tr("Uninstall…", "卸载…")
                            },
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.live_market.nativeext.uninstall_dialog_plugin_id =
                                    Some(pid_uninstall.clone());
                                cx.notify();
                            }))
                        }),
                    ),
            );
        }

        main
    }

    fn render_dynamic_island_settings_card(
        &self,
        plugin_id: &str,
        installed: bool,
        busy: bool,
        s: &WireNativeExtSettings,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let pid_updates = plugin_id.to_owned();
        let next_updates = !s.updates_alerts;
        let pid_limits = plugin_id.to_owned();
        let next_limits = !s.plan_limits_alerts;

        let style_label = match s.island_style.as_str() {
            "notch" => t.tr("Notch", "刘海"),
            "pill" => t.tr("Pill", "药丸"),
            _ => t.tr("Auto", "自动"),
        };

        let style_control: Div = if installed && s.writable.island_style {
            let mut choices = row().flex_wrap().gap(px(4.));
            for (value, label) in [
                ("auto", t.tr("Auto", "自动")),
                ("notch", t.tr("Notch", "刘海")),
                ("pill", t.tr("Pill", "药丸")),
            ] {
                let active = s.island_style == value
                    || (value == "auto" && s.island_style != "notch" && s.island_style != "pill");
                let pid_style = plugin_id.to_owned();
                choices = choices.child(
                    button_base(
                        SharedString::from(format!("nativeext-island-style-{value}")),
                        label,
                        None,
                        if active {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.6))
                    .when(!busy && !active, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_nativeext_update_settings(
                                pid_style.clone(),
                                None,
                                None,
                                Some(value),
                                cx,
                            );
                            cx.notify();
                        }))
                    }),
                );
            }
            choices
        } else {
            status_pill(t, style_label, PillTone::Neutral)
        };

        let card = card_surface(t)
            .overflow_hidden()
            .child(settings_row(
                t.tr("Display cutout style", "屏幕挖孔形态"),
                t.tr(
                    "Choose how Dynamic Island fits the top of your Mac display.",
                    "选择灵动岛在 Mac 屏幕顶部的刘海或药丸呈现形态。",
                ),
                style_control,
                false,
                t,
            ))
            .child(settings_row(
                t.tr("Replace system notifications", "接管系统通知"),
                t.tr(
                    "Routes session alerts to the island while active.",
                    "启用期间自动在灵动岛展示会话提醒。",
                ),
                status_pill(
                    t,
                    t.tr("Automatic", "自动"),
                    if installed {
                        PillTone::Ok
                    } else {
                        PillTone::Neutral
                    },
                ),
                true,
                t,
            ))
            .child(settings_row(
                t.tr("Update alerts", "更新提醒"),
                t.tr(
                    "Show Oinas update alerts in the island.",
                    "在灵动岛中显示更新通知。",
                ),
                div().child(
                    toggle_switch("nativeext-island-updates", s.updates_alerts, t).when(
                        installed && !busy && s.writable.updates_alerts,
                        |sw| {
                            sw.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_update_settings(
                                    pid_updates.clone(),
                                    Some(next_updates),
                                    None,
                                    None,
                                    cx,
                                );
                                cx.notify();
                            }))
                        },
                    ),
                ),
                true,
                t,
            ))
            .child(settings_row(
                t.tr("Quota alerts", "额度提醒"),
                t.tr(
                    "Show plan limit warnings in the island.",
                    "在灵动岛中显示套餐额度预警。",
                ),
                div().child(
                    toggle_switch("nativeext-island-limits", s.plan_limits_alerts, t).when(
                        installed && !busy && s.writable.plan_limits_alerts,
                        |sw| {
                            sw.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_update_settings(
                                    pid_limits.clone(),
                                    None,
                                    Some(next_limits),
                                    None,
                                    cx,
                                );
                                cx.notify();
                            }))
                        },
                    ),
                ),
                true,
                t,
            ))
            .child(settings_row(
                t.tr("Stuck threshold", "卡住提醒阈值"),
                t.tr(
                    "Highlights turns waiting without progress.",
                    "会话长时间无进展时高亮提醒。",
                ),
                status_pill(t, t.tr("5 min", "5 分钟"), PillTone::Neutral),
                true,
                t,
            ));

        col()
            .gap(px(8.))
            .child(section_heading(t.tr("Settings", "设置"), None, t))
            .child(card)
    }

    fn render_remote_desktop_settings_card(&self, s: &WireNativeExtSettings) -> Div {
        let t = self.theme;
        let quality_label = match s.remote_desktop_quality.as_str() {
            "smooth" => t.tr("Smooth", "流畅"),
            "crisp" => t.tr("Crisp", "清晰"),
            "native" => t.tr("Native", "原生"),
            _ => t.tr("Auto", "自动"),
        };

        let card = card_surface(t)
            .overflow_hidden()
            .child(settings_row(
                t.tr("Default encoding quality", "默认编码画质"),
                t.tr(
                    "Balance smoothness and sharpness for new viewer sessions.",
                    "平衡新连接会话的流畅度与清晰度。",
                ),
                status_pill(t, quality_label, PillTone::Neutral),
                false,
                t,
            ))
            .child(settings_row(
                t.tr("Emergency disconnect shortcut", "紧急断开快捷键"),
                t.tr(
                    "Immediately disconnects every active viewer from anywhere on this computer.",
                    "随时通过全局快捷键立即断开所有远程控制连接。",
                ),
                status_pill(t, s.remote_desktop_stop_shortcut.clone(), PillTone::Neutral),
                true,
                t,
            ))
            .child(settings_row(
                t.tr(
                    "Lock screen automatically on disconnect",
                    "断开连接后自动锁屏",
                ),
                t.tr(
                    "Locks this computer as soon as an active remote control session ends.",
                    "远程控制会话结束时自动锁定本机屏幕。",
                ),
                status_pill(
                    t,
                    if s.remote_desktop_auto_lock {
                        t.tr("On", "开启")
                    } else {
                        t.tr("Off", "关闭")
                    },
                    if s.remote_desktop_auto_lock {
                        PillTone::Ok
                    } else {
                        PillTone::Neutral
                    },
                ),
                true,
                t,
            ))
            .child(settings_row(
                t.tr("Smart modifier mapping", "智能修饰键映射"),
                t.tr(
                    "Automatically maps primary shortcut keys across macOS and Windows/Linux.",
                    "在 macOS 与 Windows/Linux 之间自动映射主修饰键。",
                ),
                status_pill(
                    t,
                    if s.remote_desktop_smart_modifiers {
                        t.tr("On", "开启")
                    } else {
                        t.tr("Off", "关闭")
                    },
                    if s.remote_desktop_smart_modifiers {
                        PillTone::Ok
                    } else {
                        PillTone::Neutral
                    },
                ),
                true,
                t,
            ));

        col()
            .gap(px(8.))
            .child(section_heading(t.tr("Settings", "设置"), None, t))
            .child(card)
    }

    fn render_remote_desktop_macos_permissions_card(
        &self,
        plugin_id: &str,
        busy: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let perms = self
            .live_market
            .nativeext
            .remote_desktop_permissions
            .as_ref();
        let screen_ok = perms.is_some_and(|p| p.screen_recording);
        let access_ok = perms.is_some_and(|p| p.accessibility);
        let probing = self.live_market.nativeext.perm_probing;
        let pid_probe = plugin_id.to_owned();
        let pid_screen = plugin_id.to_owned();
        let pid_access = plugin_id.to_owned();

        let header = row()
            .w_full()
            .justify_between()
            .items_center()
            .child(section_heading(
                t.tr("macOS system permissions", "macOS 系统权限"),
                None,
                t,
            ))
            .child(
                button_base(
                    "nativeext-probe-perms",
                    if probing {
                        t.tr("Checking…", "检查中…")
                    } else {
                        t.tr("Re-check", "重新检查")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(!probing, |btn| {
                    btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.request_nativeext_probe_permissions(pid_probe.clone(), cx);
                        cx.notify();
                    }))
                }),
            );

        let card = card_surface(t)
            .overflow_hidden()
            .child(settings_row(
                t.tr("1. Screen Recording", "1. 屏幕录制"),
                t.tr(
                    "Required to capture and hardware-encode your displays.",
                    "用于采集与硬件编码显示器画面。",
                ),
                row()
                    .gap(px(8.))
                    .items_center()
                    .child(status_pill(
                        t,
                        if screen_ok {
                            t.tr("Granted", "已授权")
                        } else {
                            t.tr("Not granted", "未授权")
                        },
                        if screen_ok {
                            PillTone::Ok
                        } else {
                            PillTone::Warn
                        },
                    ))
                    .when(!screen_ok, |el| {
                        el.child(
                            button_base(
                                "nativeext-perm-screen",
                                t.tr("Open System Settings", "打开系统设置"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!busy, |btn| {
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_nativeext_request_permission(
                                        pid_screen.clone(),
                                        "screenRecording",
                                        cx,
                                    );
                                    cx.notify();
                                }))
                            }),
                        )
                    }),
                false,
                t,
            ))
            .child(settings_row(
                t.tr("2. Accessibility", "2. 辅助功能"),
                t.tr(
                    "Required to inject remote mouse clicks, scrolling, and keyboard input.",
                    "用于注入远程鼠标点击、滚动与键盘输入。",
                ),
                row()
                    .gap(px(8.))
                    .items_center()
                    .child(status_pill(
                        t,
                        if access_ok {
                            t.tr("Granted", "已授权")
                        } else {
                            t.tr("Not granted", "未授权")
                        },
                        if access_ok {
                            PillTone::Ok
                        } else {
                            PillTone::Warn
                        },
                    ))
                    .when(!access_ok, |el| {
                        el.child(
                            button_base(
                                "nativeext-perm-access",
                                t.tr("Open System Settings", "打开系统设置"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!busy, |btn| {
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_nativeext_request_permission(
                                        pid_access.clone(),
                                        "accessibility",
                                        cx,
                                    );
                                    cx.notify();
                                }))
                            }),
                        )
                    }),
                true,
                t,
            ));

        col().gap(px(8.)).child(header).child(card)
    }

    fn render_home_side_column(&self, plugin: &WireNativePlugin) -> Div {
        let t = self.theme;
        let ver_str = plugin
            .installed_version
            .as_deref()
            .unwrap_or(plugin.version.as_str());
        let scope_val = if t.zh {
            format!("本机（{}）", plugin.platform_label)
        } else {
            format!("This computer ({})", plugin.platform_label)
        };

        let mut card = card_surface(t)
            .overflow_hidden()
            .child(side_fact_row(
                t.tr("Scope", "作用域"),
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .child(scope_val),
                false,
                t,
            ))
            .child(side_fact_row(
                t.tr("Publisher", "发布者"),
                row()
                    .gap(px(5.))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(plugin.publisher.clone()),
                    )
                    .when(plugin.official, |el| el.child(verified_badge(t))),
                true,
                t,
            ))
            .child(side_fact_row(
                t.tr("Version", "版本"),
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .child(format!("v{ver_str}")),
                true,
                t,
            ))
            .child(side_fact_row(
                t.tr("Disk size", "磁盘占用"),
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .child(plugin.size_label.clone()),
                true,
                t,
            ));

        if let Some(signing) = plugin.permissions.signing_identity.as_ref() {
            card = card.child(side_fact_row(
                t.tr("Signing", "代码签名"),
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("shell-ink"))
                    .child(signing.clone()),
                true,
                t,
            ));
        }

        if plugin.permissions.sha256_verified {
            card = card.child(side_fact_row(
                t.tr("Verification", "完整性校验"),
                status_pill(t, t.tr("Verified", "已校验"), PillTone::Ok),
                true,
                t,
            ));
        }

        if let Some(license) = plugin.license.as_ref() {
            card = card.child(side_fact_row(
                t.tr("License", "开源协议"),
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .child(license.clone()),
                true,
                t,
            ));
        }

        col().gap(px(10.)).child(card)
    }
}

fn settings_row(
    title: &'static str,
    desc: &'static str,
    control: Div,
    has_top_border: bool,
    t: Theme,
) -> Div {
    row()
        .w_full()
        .flex_wrap()
        .justify_between()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(11.))
        .when(has_top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            col()
                .flex_1()
                .min_w(px(180.))
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(text_medium(title))
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(desc),
                ),
        )
        .child(control)
}

fn render_own_plugin_detail_row(
    plugin: &WireAgentOwnPluginDetail,
    has_top_border: bool,
    t: Theme,
) -> Div {
    let mark = host_live::mark(&plugin.agent_id);
    let harness_label = if plugin.harness == "codex" {
        "Codex"
    } else {
        "Claude Code"
    };
    let scope_label = match plugin.scope.as_str() {
        "project" => t.tr("Project", "项目级"),
        "local" => t.tr("Local", "本地级"),
        _ => t.tr("User", "用户级"),
    };
    let mut meta_parts = vec![
        if plugin.agent_name.is_empty() {
            harness_label.to_owned()
        } else {
            plugin.agent_name.clone()
        },
        scope_label.to_owned(),
    ];
    if let Some(proj) = plugin.project_label.as_deref() {
        meta_parts.push(proj.to_owned());
    }

    row()
        .w_full()
        .min_h(px(54.))
        .px(px(14.))
        .py(px(10.))
        .gap(px(12.))
        .items_center()
        .when(has_top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(icon(mark, 16., t.c("shell-ink")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(text_medium(&plugin.name))
                                .text_color(t.c("shell-ink"))
                                .child(plugin.name.clone()),
                        )
                        .when_some(plugin.marketplace.as_ref(), |el, market| {
                            el.child(status_pill(t, format!("@{market}"), PillTone::Neutral))
                        })
                        .child(status_pill(
                            t,
                            if plugin.enabled {
                                t.tr("On", "开启")
                            } else {
                                t.tr("Off", "关闭")
                            },
                            if plugin.enabled {
                                PillTone::Ok
                            } else {
                                PillTone::Neutral
                            },
                        ))
                        .when_some(plugin.version.as_ref(), |el, v| {
                            el.child(status_pill(t, format!("v{v}"), PillTone::Neutral))
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(meta_parts.join(" · ")),
                ),
        )
}
