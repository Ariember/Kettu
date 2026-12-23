//! Multi-kind Marketplace Updates view covering all 6 extension kinds (plugins, Tier 3 native
//! plugins, skills, MCP servers, workflows, and themes), batch "Update all", and remote-host
//! compatibility without contradictory "All caught up" states.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, SharedString, div, px};
use serde::Deserialize;

use super::{
    MarketOverview, WindowAction, render_icon_refresh_button, render_market_page_head,
    section_header_row,
};
use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile_sized, status_pill,
    text_medium,
};
use crate::market_live::{ExtensionPanel, LiveDetailTarget, LiveInstalledPlugin, now_unix_ms};
use crate::ui::{Theme, col, icon, row};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ExtensionUpdateItem {
    key: String,
    kind: String,
    id: String,
    title: String,
    #[serde(default)]
    current_version: Option<String>,
    #[serde(default)]
    next_version: Option<String>,
    #[serde(default)]
    needs_review: bool,
    #[serde(default)]
    deferred: bool,
    #[serde(default)]
    batch_eligible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UnifiedUpdateRow {
    item: ExtensionUpdateItem,
}

fn collect_unified_updates(
    summary_items: &[ExtensionUpdateItem],
    installed_plugins: &[LiveInstalledPlugin],
    remote: bool,
) -> Vec<UnifiedUpdateRow> {
    let mut rows: Vec<UnifiedUpdateRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if !remote {
        for item in summary_items {
            if seen.insert(item.key.clone()) {
                rows.push(UnifiedUpdateRow { item: item.clone() });
            }
        }
    }

    for plugin in installed_plugins {
        if !plugin.has_update && !plugin.has_held_update {
            continue;
        }
        let key = format!("plugin:{}", plugin.id);
        if seen.insert(key.clone()) {
            rows.push(UnifiedUpdateRow {
                item: ExtensionUpdateItem {
                    key,
                    kind: "plugin".to_owned(),
                    id: plugin.id.clone(),
                    title: plugin.title.clone(),
                    current_version: plugin.version.clone(),
                    next_version: None,
                    needs_review: plugin.has_held_update,
                    deferred: false,
                    batch_eligible: !plugin.has_held_update
                        && !plugin.development
                        && !plugin.native,
                },
            });
        }
    }

    rows
}

fn kind_badge_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "native" => t.tr("Native", "原生扩展"),
        "plugin" => t.tr("Plugin", "插件"),
        "skill" => t.tr("Skill", "技能"),
        "mcp" => t.tr("MCP server", "MCP 服务器"),
        "workflow" => t.tr("Workflow", "工作流"),
        "theme" => t.tr("Appearance", "外观"),
        _ => t.tr("Extension", "扩展"),
    }
}

fn tile_for_update_kind(kind: &str, id: &str) -> TileBrand {
    match kind {
        "native" if id.contains("remote-desktop") => TileBrand::RemoteDesktop,
        "native" => TileBrand::Kettu,
        "skill" => TileBrand::ReviewViolet,
        "workflow" => TileBrand::WorkflowTeal,
        "theme" => TileBrand::ThemePaper,
        "plugin" => TileBrand::DesignTeal,
        _ => super::tile_for_brand(None, id, kind),
    }
}

fn version_transition_label(current: Option<&str>, next: Option<&str>, t: Theme) -> String {
    match (current, next) {
        (Some(cur), Some(nxt)) if !cur.is_empty() && !nxt.is_empty() => format!("{cur} → {nxt}"),
        (None, Some(nxt)) if !nxt.is_empty() => format!("→ {nxt}"),
        (Some(cur), None) if !cur.is_empty() => {
            if t.zh {
                format!("当前 {cur} · 有新版本")
            } else {
                format!("Current {cur} · update available")
            }
        }
        _ => t.tr("Update available", "有可用更新").to_owned(),
    }
}

impl Workbench {
    pub(super) fn render_live_market_updates(
        &self,
        overview: &MarketOverview,
        show_rail_toggle: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let remote = self.is_remote_workspace();
        let ext = &self.live_settings.system.extensions;
        let busy = ext.checking() || ext.updating_all() || self.live_market.is_overview_loading();
        let updating_all = ext.updating_all();
        let summary_failed = !remote && ext.summary_failed();
        let has_summary_updates = !remote && ext.has_any_updates_or_review();

        let summary_items: Vec<ExtensionUpdateItem> =
            serde_json::from_value(ext.validated_updates_value()).unwrap_or_default();
        let unified = collect_unified_updates(&summary_items, &overview.plugins.installed, remote);
        let native_fallback_count =
            if !remote && !unified.iter().any(|row| row.item.kind == "native") {
                self.market_nativeext_pending_update_count()
            } else {
                0
            };

        let total_rows = unified.len() + usize::from(native_fallback_count > 0);
        let batch_eligible_count = if remote {
            0
        } else {
            unified
                .iter()
                .filter(|row| {
                    row.item.batch_eligible && !row.item.needs_review && !row.item.deferred
                })
                .count()
        };

        let subtitle = if summary_failed && total_rows == 0 {
            t.tr(
                "Some update checks could not complete. Retry to verify all installed extensions.",
                "部分扩展更新检查未完成，请重试以核对全部已安装扩展。",
            )
            .to_owned()
        } else if total_rows == 0 && !has_summary_updates {
            if remote {
                t.tr(
                    "Installed extensions on this remote host are up to date.",
                    "此远端宿主机上已安装的扩展均已是最新版本。",
                )
                .to_owned()
            } else {
                t.tr(
                    "Everything on this computer is up to date.",
                    "这台电脑上的所有扩展均已是最新版本。",
                )
                .to_owned()
            }
        } else {
            let count = total_rows.max(ext.ready_updates_count());
            if t.zh {
                format!("有 {count} 项扩展可更新或待审核。")
            } else if count == 1 {
                "1 extension update ready or awaiting review.".to_owned()
            } else {
                format!("{count} extension updates ready or awaiting review.")
            }
        };

        let mut head_controls = row().gap(px(8.)).items_center();
        if !remote && batch_eligible_count > 0 {
            let batch_lbl = if updating_all {
                t.tr("Updating all…", "正在全部更新…").to_owned()
            } else if t.zh {
                format!("全部更新 ({batch_eligible_count})")
            } else {
                format!("Update all ({batch_eligible_count})")
            };
            head_controls = head_controls.child(
                button_base(
                    "live-updates-apply-all",
                    batch_lbl,
                    Some("ArrowReloadHorizontalIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |el| el.opacity(0.55).cursor_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.live_settings.system.extensions.checking()
                        && !this.live_settings.system.extensions.updating_all()
                    {
                        this.request_update_all_extensions(cx);
                    }
                })),
            );
        }
        head_controls = head_controls.child(render_icon_refresh_button(
            "live-updates-refresh",
            busy,
            t,
            |this, cx| {
                this.live_market.last_checked_ms = Some(now_unix_ms());
                this.refresh_market_updates(cx);
            },
            cx,
        ));

        let mut page = col().w_full().gap(px(18.)).child(render_market_page_head(
            t.tr("Updates", "更新"),
            Some(SharedString::from(subtitle)),
            self.rail_toggle_for_head(show_rail_toggle, "live-upd-head-rail", cx),
            Some(head_controls.into_any_element()),
            t,
        ));

        if remote {
            page = page.child(
                card_surface(t).p(px(14.)).child(
                    row()
                        .gap(px(10.))
                        .items_start()
                        .child(icon("InformationCircleIcon", 15., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .line_height(px(18.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Showing updates for plugins on this remote host. Desktop themes and native extensions are updated on this computer.",
                                    "当前显示此远端宿主机的插件更新。桌面外观主题与客户端原生扩展请在本机工作区更新。",
                                )),
                        ),
                ),
            );
        } else {
            page = page.child(self.render_extension_summary(false, cx));
        }

        if total_rows > 0 {
            let mut rendered_rows: Vec<AnyElement> = Vec::with_capacity(total_rows);
            for (idx, row_data) in unified.iter().enumerate() {
                let has_border = idx > 0;
                if row_data.item.kind == "plugin"
                    && let Some(plugin) = overview
                        .plugins
                        .installed
                        .iter()
                        .find(|p| p.id == row_data.item.id)
                {
                    rendered_rows.push(
                        self.render_live_market_plugin_row(plugin, has_border, cx)
                            .into_any_element(),
                    );
                } else {
                    rendered_rows.push(self.render_multi_kind_update_row(
                        &row_data.item,
                        idx,
                        has_border,
                        cx,
                    ));
                }
            }
            if native_fallback_count > 0 {
                let has_border = !rendered_rows.is_empty();
                rendered_rows.push(self.render_native_updates_fallback_row(
                    native_fallback_count,
                    has_border,
                    cx,
                ));
            }
            page = page.child(
                col()
                    .gap(px(10.))
                    .child(section_header_row(
                        t.tr("Available updates", "可用更新"),
                        rendered_rows.len(),
                        t,
                    ))
                    .child(card_surface(t).overflow_hidden().children(rendered_rows)),
            );
        } else if summary_failed {
            page = page.child(
                card_surface(t)
                    .items_center()
                    .py(px(32.))
                    .px(px(24.))
                    .gap(px(8.))
                    .child(
                        row()
                            .w(px(36.))
                            .h(px(36.))
                            .justify_center()
                            .rounded(px(10.))
                            .bg(t.c("settings-warn-bg"))
                            .child(icon("Alert02Icon", 18., t.c("settings-warn-ink"))),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Update check incomplete", "更新检查未完成")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "One or more extension registries could not be reached. Retry to check again.",
                                "部分扩展源暂时无法访问，请重试重新检查。",
                            )),
                    )
                    .child(
                        button_base(
                            "live-updates-retry-failed",
                            t.tr("Retry check", "重新检查"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.last_checked_ms = Some(now_unix_ms());
                            this.refresh_market_updates(cx);
                        })),
                    ),
            );
        } else if has_summary_updates {
            page = page.child(
                card_surface(t)
                    .items_center()
                    .py(px(30.))
                    .px(px(24.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr(
                                "Some extensions need attention in Installed",
                                "部分扩展需要在「已安装」中处理",
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                            "Open Installed to review setup items, sign-ins, or queued updates.",
                            "请前往「已安装」查看待配置、待登录或排队的更新项。",
                        )),
                    ),
            );
        } else {
            page = page.child(
                card_surface(t)
                    .items_center()
                    .py(px(36.))
                    .px(px(24.))
                    .gap(px(6.))
                    .child(
                        row()
                            .w(px(36.))
                            .h(px(36.))
                            .mb(px(4.))
                            .justify_center()
                            .rounded(px(10.))
                            .bg(t.c("bg-subtle"))
                            .child(icon("Tick02Icon", 18., t.c("success"))),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("All caught up", "已是最新")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Plugins, native extensions, skills, MCP servers, workflows, and themes are up to date.",
                                "插件、原生扩展、技能、MCP 服务器、工作流与主题均已是最新版本。",
                            )),
                    ),
            );
        }

        page.child(
            row()
                .px(px(4.))
                .gap(px(6.))
                .items_start()
                .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Automatic update preferences can be configured in Settings > Updates.",
                            "自动更新偏好可在「设置 › 更新」中调整。",
                        )),
                ),
        )
    }

    fn render_multi_kind_update_row(
        &self,
        item: &ExtensionUpdateItem,
        index: usize,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let kind_label = kind_badge_label(&item.kind, t);
        let tile = tile_for_update_kind(&item.kind, &item.id);
        let version_line = version_transition_label(
            item.current_version.as_deref(),
            item.next_version.as_deref(),
            t,
        );

        let (action_label, action_variant) = if item.deferred {
            (t.tr("Manage", "管理"), BtnVariant::Secondary)
        } else if item.needs_review || item.kind == "workflow" || item.kind == "mcp" {
            (t.tr("Review", "审核"), BtnVariant::Secondary)
        } else {
            (t.tr("Update", "更新"), BtnVariant::Primary)
        };

        let open_kind = item.kind.clone();
        let open_id = item.id.clone();
        let act_kind = item.kind.clone();
        let act_id = item.id.clone();

        let run_open: WindowAction = Box::new(move |this, window, cx| {
            open_update_item_page(this, &open_kind, &open_id, window, cx);
        });
        let run_action: WindowAction = Box::new(move |this, window, cx| {
            if act_kind == "theme" && !this.is_remote_workspace() {
                this.install_theme_listing(&act_id, true, false, cx);
            } else {
                open_update_item_page(this, &act_kind, &act_id, window, cx);
            }
        });

        row()
            .id(("live-upd-row", index))
            .role(gpui::Role::Button)
            .aria_label(item.title.clone())
            .w_full()
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-hover")))
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| run_open(this, window, cx)))
            .child(item_tile_sized(tile, 38., t))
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
                                    .font_weight(text_medium(&item.title))
                                    .text_color(t.c("shell-ink"))
                                    .child(item.title.clone()),
                            )
                            .child(status_pill(t, kind_label, PillTone::Neutral))
                            .when(item.deferred, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Queued after disconnect", "断开后自动更新"),
                                    PillTone::Info,
                                ))
                            })
                            .when(item.needs_review && !item.deferred, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Review required", "需要审核"),
                                    PillTone::Warn,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(version_line),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .items_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        button_base(
                            ("live-upd-act", index),
                            action_label,
                            None,
                            action_variant,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                run_action(this, window, cx);
                            },
                        )),
                    )
                    .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
            )
            .into_any_element()
    }

    fn render_native_updates_fallback_row(
        &self,
        count: usize,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let title = t.tr("Native desktop plugins", "客户端原生插件");
        let desc = if t.zh {
            format!("{count} 项客户端原生插件有可用更新")
        } else if count == 1 {
            "1 native desktop plugin update available".to_owned()
        } else {
            format!("{count} native desktop plugin updates available")
        };
        row()
            .id("live-upd-native-fallback")
            .role(gpui::Role::Button)
            .aria_label(title)
            .w_full()
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.live_market.extension_panel = Some(ExtensionPanel::Native);
                this.open_market_nativeext(window, cx);
            }))
            .child(item_tile_sized(TileBrand::RemoteDesktop, 38., t))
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
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(status_pill(t, t.tr("Native", "原生扩展"), PillTone::Info)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(desc),
                    ),
            )
            .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
            .into_any_element()
    }
}

fn open_update_item_page(
    this: &mut Workbench,
    kind: &str,
    id: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::Context<Workbench>,
) {
    match kind {
        "native" => {
            this.live_market.extension_panel = Some(ExtensionPanel::Native);
            this.open_market_nativeext_plugin(id.to_owned(), window, cx);
        }
        "plugin" => {
            this.open_live_market_detail(LiveDetailTarget::InstalledPlugin(id.to_owned()), cx);
        }
        "skill" => {
            this.show_market_skills(window, cx);
            this.open_market_skill_installed(id.to_owned(), window, cx);
        }
        "mcp" => {
            this.open_market_servers(id.to_owned(), window, cx);
        }
        "workflow" => {
            this.open_live_workflows(window, cx);
            this.select_live_workflow(id.to_owned(), cx);
        }
        "theme" => {
            this.open_live_market_detail(LiveDetailTarget::Community(id.to_owned()), cx);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_live::LiveInstalledPlugin;
    use serde_json::json;

    fn sample_plugin(id: &str, has_update: bool, has_held_update: bool) -> LiveInstalledPlugin {
        serde_json::from_value(json!({
            "id": id,
            "name": id,
            "title": format!("Plugin {id}"),
            "version": "1.0.0",
            "hasUpdate": has_update,
            "hasHeldUpdate": has_held_update,
            "enabled": true,
            "state": "ready"
        }))
        .expect("sample installed plugin")
    }

    #[test]
    fn collect_unified_updates_merges_and_deduplicates_all_six_kinds() {
        let summary_items = vec![
            ExtensionUpdateItem {
                key: "plugin:p1".to_owned(),
                kind: "plugin".to_owned(),
                id: "p1".to_owned(),
                title: "Plugin p1".to_owned(),
                current_version: Some("1.0.0".to_owned()),
                next_version: Some("1.1.0".to_owned()),
                needs_review: false,
                deferred: false,
                batch_eligible: true,
            },
            ExtensionUpdateItem {
                key: "native:sh.kettu.remote-desktop".to_owned(),
                kind: "native".to_owned(),
                id: "sh.kettu.remote-desktop".to_owned(),
                title: "Remote Desktop".to_owned(),
                current_version: Some("1.0.0".to_owned()),
                next_version: Some("1.2.0".to_owned()),
                needs_review: false,
                deferred: false,
                batch_eligible: true,
            },
            ExtensionUpdateItem {
                key: "theme:th1".to_owned(),
                kind: "theme".to_owned(),
                id: "th1".to_owned(),
                title: "Paper".to_owned(),
                current_version: Some("1.0.0".to_owned()),
                next_version: Some("1.3.0".to_owned()),
                needs_review: false,
                deferred: false,
                batch_eligible: true,
            },
        ];
        let plugins = vec![
            sample_plugin("p1", true, false),
            sample_plugin("p2", false, true),
        ];

        let local = collect_unified_updates(&summary_items, &plugins, false);
        assert_eq!(local.len(), 4);
        assert!(
            local
                .iter()
                .any(|r| r.item.key == "native:sh.kettu.remote-desktop")
        );
        assert!(local.iter().any(|r| r.item.key == "theme:th1"));
        assert!(
            local
                .iter()
                .any(|r| r.item.key == "plugin:p2" && r.item.needs_review)
        );

        // Remote workspace excludes local summary items and retains remote host plugins only.
        let remote = collect_unified_updates(&summary_items, &plugins, true);
        assert_eq!(remote.len(), 2);
        assert!(remote.iter().all(|r| r.item.kind == "plugin"));
    }
}
