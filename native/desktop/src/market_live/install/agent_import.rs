//! Unified "Import from your agents" modal wizard (`add.importAgentsScan` / `add.importAgentsApply`).
//! Mirrors upstream `ImportFromAgentsDialog` (`import-dialog.tsx`): combines external MCP servers
//! and external agent skills in one selectable checklist, keeps `needsReview` MCP conflicts
//! routable into the existing manual MCP review panel, and automatically hands off unnamed or
//! colliding skills to `start_market_skill_local_folders`.

use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::{
    Context, Div, FontWeight, MouseButton, ScrollHandle, SharedString, Stateful, Window, div, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    catalog::{
        InstalledFilter, MarketSpace,
        widgets::{
            BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, status_pill,
            text_medium,
        },
    },
    market_live::market_error_label,
    ui::{agents::agent_mark, col, icon, row, scrollbar},
};

use super::PendingToken;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentImportMcpItem {
    #[serde(default)]
    pub(crate) handle: Option<String>,
    pub(crate) key: String,
    #[allow(dead_code)]
    pub(crate) row_id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) sources_label: String,
    #[serde(default)]
    pub(crate) needs_review: bool,
    #[serde(default)]
    pub(crate) transport: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentImportSkillItem {
    pub(crate) handle: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) install_name: Option<String>,
    #[serde(default)]
    pub(crate) needs_name: bool,
    #[serde(default)]
    pub(crate) folder_short: String,
    #[serde(default)]
    pub(crate) agents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentImportFileError {
    #[serde(default)]
    pub(crate) path_short: String,
    #[serde(default)]
    pub(crate) message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentImportScanResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) can_edit: bool,
    #[serde(default)]
    pub(crate) mcp: Vec<WireAgentImportMcpItem>,
    #[serde(default)]
    pub(crate) skills: Vec<WireAgentImportSkillItem>,
    #[serde(default)]
    pub(crate) file_errors: Vec<WireAgentImportFileError>,
    #[serde(default)]
    pub(crate) total: usize,
    #[serde(default)]
    pub(crate) selectable_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentImportApplyResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) imported_mcp_count: usize,
    #[serde(default)]
    pub(crate) imported_skill_count: usize,
    #[serde(default)]
    pub(crate) failed_count: usize,
    #[serde(default)]
    pub(crate) ask_folders: Vec<String>,
}

#[derive(Default)]
pub(crate) struct AgentImportState {
    pub(crate) open: bool,
    scan_pending: Option<PendingToken>,
    apply_pending: Option<PendingToken>,
    pub(crate) scan: Option<WireAgentImportScanResponse>,
    pub(crate) selected_keys: BTreeSet<String>,
    pub(crate) error: Option<String>,
    scroll: ScrollHandle,
}

impl AgentImportState {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.scan_pending.is_some() || self.apply_pending.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.scan_pending = None;
        self.apply_pending = None;
        self.scan = None;
        self.selected_keys.clear();
        self.error = None;
    }
}

impl Workbench {
    /// Public entry: opens the unified "Import from your agents" checklist combining
    /// external MCP servers and external agent Skills.
    pub(crate) fn open_market_import_agents(&mut self, cx: &mut Context<Self>) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.modal_mode = None;
        self.release_wizard_unpacked_local_quiet(cx);
        self.live_market.install.wizard.clear_results();
        self.live_market.install.wizard.theme_conflicts.clear();
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.wizard.tab = None;

        self.live_market.install.agent_import.close();
        self.live_market.install.agent_import.open = true;
        self.request_market_import_agents_scan(cx);
        cx.notify();
    }

    fn request_market_import_agents_scan(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.live_market.install.agent_import.error = None;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "add.importAgentsScan" }),
            cx,
        ) {
            self.live_market.install.agent_import.scan_pending = Some(PendingToken { id, token });
        } else {
            self.live_market.install.agent_import.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn submit_market_import_agents(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.install.agent_import.is_busy()
        {
            return;
        }
        let Some(scan) = self.live_market.install.agent_import.scan.as_ref() else {
            return;
        };
        let selected = &self.live_market.install.agent_import.selected_keys;
        let mcp_handles: Vec<String> = scan
            .mcp
            .iter()
            .filter(|m| !m.needs_review && selected.contains(&m.key))
            .filter_map(|m| m.handle.clone())
            .collect();
        let skill_handles: Vec<String> = scan
            .skills
            .iter()
            .filter(|s| selected.contains(&s.key))
            .map(|s| s.handle.clone())
            .collect();
        if mcp_handles.is_empty() && skill_handles.is_empty() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "add.importAgentsApply",
            "mcpHandles": mcp_handles,
            "skillHandles": skill_handles,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install.agent_import.apply_pending = Some(PendingToken { id, token });
            self.live_market.install.agent_import.error = None;
        } else {
            self.live_market.install.agent_import.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn open_advanced_mcp_review_from_agent_import(&mut self, cx: &mut Context<Self>) {
        self.live_market.install.agent_import.close();
        self.live_market.space = Some(MarketSpace::Installed);
        self.live_market.installed_filter = Some(InstalledFilter::Mcp);
        if self.can_use_live_manual_mcp() {
            self.live_market.manual_mcp.open = true;
            self.live_market.manual_mcp.error = None;
            self.live_market.manual_mcp.draft_problem = None;
            self.discover_live_manual_mcp(cx);
        } else {
            self.notice(
                self.theme.tr(
                    "MCP conflict review is only available on the local host.",
                    "仅本机工作区支持 MCP 冲突详细审核。",
                ),
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn receive_market_agent_import_response(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let row_matches = self.active == id && self.live_market.bound_row == Some(id);

        if self
            .live_market
            .install
            .agent_import
            .scan_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches || !self.live_market.install.agent_import.is_open() {
                return true;
            }
            match result {
                Ok(val) => {
                    match serde_json::from_value::<WireAgentImportScanResponse>(val.clone()) {
                        Ok(scan) if scan.action == "add.importAgentsScan" => {
                            let mut default_sel = BTreeSet::new();
                            for m in &scan.mcp {
                                if !m.needs_review {
                                    default_sel.insert(m.key.clone());
                                }
                            }
                            for s in &scan.skills {
                                default_sel.insert(s.key.clone());
                            }
                            self.live_market.install.agent_import.selected_keys = default_sel;
                            self.live_market.install.agent_import.scan = Some(scan);
                            self.live_market.install.agent_import.error = None;
                        }
                        _ => {
                            self.live_market.install.agent_import.error =
                                Some("request_failed".to_owned());
                        }
                    }
                }
                Err(code) => {
                    self.live_market.install.agent_import.error = Some(code.clone());
                }
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .install
            .agent_import
            .apply_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => {
                    match serde_json::from_value::<WireAgentImportApplyResponse>(val.clone()) {
                        Ok(resp) if resp.action == "add.importAgentsApply" => {
                            let total_imported =
                                resp.imported_mcp_count + resp.imported_skill_count;
                            if total_imported > 0 {
                                let msg = if self.theme.zh {
                                    format!(
                                        "已从智能体导入 {total_imported} 项（MCP {}，技能 {}）。",
                                        resp.imported_mcp_count, resp.imported_skill_count
                                    )
                                } else {
                                    format!(
                                        "Imported {total_imported} item(s) from agents ({} MCP, {} skills).",
                                        resp.imported_mcp_count, resp.imported_skill_count
                                    )
                                };
                                self.notice(msg, cx);
                                if !self.is_remote_workspace() {
                                    self.live_settings.system.extensions.invalidate();
                                }
                                self.refresh_market_skills_if_loaded(cx);
                                self.request_live_market_overview(cx);
                            } else if resp.failed_count > 0 {
                                self.notice(
                                    self.theme.tr(
                                        "Some selected items could not be imported.",
                                        "部分已选项未能导入，请检查配置后重试。",
                                    ),
                                    cx,
                                );
                            }

                            if !resp.ask_folders.is_empty() {
                                self.live_market.install.agent_import.close();
                                self.show_market_skills(window, cx);
                                self.start_market_skill_local_folders(resp.ask_folders, window, cx);
                            } else if resp.failed_count == 0 {
                                self.live_market.install.agent_import.close();
                            } else {
                                self.request_market_import_agents_scan(cx);
                            }
                        }
                        _ => {
                            self.live_market.install.agent_import.error =
                                Some("request_failed".to_owned());
                        }
                    }
                }
                Err(code) => {
                    self.live_market.install.agent_import.error = Some(code.clone());
                }
            }
            cx.notify();
            return true;
        }

        false
    }

    pub(super) fn render_agent_import_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.live_market.install.agent_import.is_open() {
            return None;
        }
        let t = self.theme;
        let narrow = window.viewport_size().width <= px(760.);
        let scanning = self.live_market.install.agent_import.scan_pending.is_some();
        let applying = self
            .live_market
            .install
            .agent_import
            .apply_pending
            .is_some();
        let busy = scanning || applying;
        let scroll = self.live_market.install.agent_import.scroll.clone();
        let scan = self.live_market.install.agent_import.scan.clone();
        let error = self.live_market.install.agent_import.error.clone();

        let header = row()
            .w_full()
            .justify_between()
            .items_start()
            .gap(px(10.))
            .pb(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(t.tr("Import from your agents", "从你的智能体导入")))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Import from your agents", "从你的智能体导入")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Bring MCP servers and skills already configured in Claude Code, Codex, Cursor, and other agents into Kettu.",
                                "将 Claude Code、Codex、Cursor 等智能体里已有的 MCP 服务器与技能一次性导入 Kettu 统一管理。",
                            )),
                    ),
            )
            .child(
                button_base(
                    "market-agent-import-close-x",
                    "",
                    Some("Cancel01Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_market_add_wizard(cx);
                })),
            );

        let mut body = col().w_full().gap(px(10.));
        let mut selected_count = 0usize;
        let mut has_review_mcp = false;
        let mut has_any_mcp = false;
        let mut can_edit = false;

        if scanning && scan.is_none() {
            body = body.child(
                div()
                    .py(px(24.))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Scanning agent configs and skill folders…",
                        "正在扫描智能体配置与技能目录…",
                    )),
            );
        }

        if let Some(code) = error {
            body = body.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(&code, t)),
                    ),
            );
        }

        if let Some(ref data) = scan {
            can_edit = data.can_edit;
            has_review_mcp = data.mcp.iter().any(|m| m.needs_review);
            has_any_mcp = !data.mcp.is_empty();
            let selectable_keys: Vec<String> = data
                .mcp
                .iter()
                .filter(|m| !m.needs_review)
                .map(|m| m.key.clone())
                .chain(data.skills.iter().map(|s| s.key.clone()))
                .collect();
            selected_count = selectable_keys
                .iter()
                .filter(|k| {
                    self.live_market
                        .install
                        .agent_import
                        .selected_keys
                        .contains(*k)
                })
                .count();
            let all_selected =
                !selectable_keys.is_empty() && selected_count == selectable_keys.len();

            if data.total == 0 {
                body = body.child(
                    div()
                        .py(px(20.))
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No unimported MCP servers or skills were found in your local agents.",
                            "未在本地智能体配置中发现待导入的 MCP 服务器或技能。",
                        )),
                );
            } else {
                if data.selectable_count > 1 {
                    let all_keys = selectable_keys.clone();
                    let inv_keys = selectable_keys.clone();
                    body = body.child(
                        row()
                            .w_full()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-muted"))
                                    .child(if t.zh {
                                        format!(
                                            "已选 {selected_count} / {} 项",
                                            data.selectable_count
                                        )
                                    } else {
                                        format!(
                                            "{selected_count} of {} selected",
                                            data.selectable_count
                                        )
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(
                                        button_base(
                                            "agent-import-toggle-all",
                                            if all_selected {
                                                t.tr("Deselect all", "取消全选")
                                            } else {
                                                t.tr("Select all", "全选")
                                            },
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .when(busy, |b| b.opacity(0.5))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let sel = &mut this
                                                    .live_market
                                                    .install
                                                    .agent_import
                                                    .selected_keys;
                                                if all_selected {
                                                    sel.clear();
                                                } else {
                                                    *sel = all_keys.iter().cloned().collect();
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        button_base(
                                            "agent-import-invert",
                                            t.tr("Invert", "反选"),
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .when(busy, |b| b.opacity(0.5))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let sel = &mut this
                                                    .live_market
                                                    .install
                                                    .agent_import
                                                    .selected_keys;
                                                let mut next = BTreeSet::new();
                                                for k in &inv_keys {
                                                    if !sel.contains(k) {
                                                        next.insert(k.clone());
                                                    }
                                                }
                                                *sel = next;
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    );
                }

                // MCP Server candidates
                for (idx, item) in data.mcp.iter().enumerate() {
                    let checked = !item.needs_review
                        && self
                            .live_market
                            .install
                            .agent_import
                            .selected_keys
                            .contains(&item.key);
                    let key_clone = item.key.clone();
                    let can_toggle = !item.needs_review && !busy && can_edit;

                    let mut row_el = row()
                        .id(SharedString::from(format!("agent-import-mcp-{idx}")))
                        .w_full()
                        .justify_between()
                        .gap(px(10.))
                        .p(px(10.))
                        .rounded(px(9.))
                        .bg(if checked {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if item.needs_review {
                            t.c("tone-amber-edge")
                        } else if checked {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .when(can_toggle, |r| {
                            r.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let sel =
                                        &mut this.live_market.install.agent_import.selected_keys;
                                    if !sel.remove(&key_clone) {
                                        sel.insert(key_clone.clone());
                                    }
                                    cx.notify();
                                }))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .size(px(16.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(if checked {
                                            t.c("control-on")
                                        } else {
                                            t.c("border-default")
                                        })
                                        .bg(if checked {
                                            t.c("control-on")
                                        } else {
                                            t.c("shell-card")
                                        })
                                        .when(item.needs_review, |d| d.opacity(0.4))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(checked, |b| {
                                            b.child(icon("Tick02Icon", 11., t.c("shell-card")))
                                        }),
                                )
                                .child(icon("PlugSocketIcon", 15., t.c("shell-ink")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .flex_wrap()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(text_medium(&item.name))
                                                        .text_color(t.c("shell-ink"))
                                                        .child(item.name.clone()),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    t.tr("MCP", "MCP"),
                                                    PillTone::Info,
                                                ))
                                                .child(status_pill(
                                                    t,
                                                    item.transport.clone(),
                                                    PillTone::Neutral,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(item.sources_label.clone()),
                                        ),
                                ),
                        );

                    if item.needs_review {
                        row_el = row_el.child(
                            button_base(
                                SharedString::from(format!("agent-import-mcp-review-{idx}")),
                                t.tr("Review", "审核"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_advanced_mcp_review_from_agent_import(cx);
                            })),
                        );
                    }
                    body = body.child(row_el);
                }

                // External Agent Skill candidates
                for (idx, skill) in data.skills.iter().enumerate() {
                    let checked = self
                        .live_market
                        .install
                        .agent_import
                        .selected_keys
                        .contains(&skill.key);
                    let key_clone = skill.key.clone();
                    let can_toggle = !busy && can_edit;

                    let mut agent_marks = row().gap(px(4.));
                    for aid in skill.agents.iter().take(4) {
                        agent_marks = agent_marks.child(agent_mark(aid, 13., t));
                    }

                    let mut meta = skill.folder_short.clone();
                    if let Some(ref install_name) = skill.install_name
                        && install_name != &skill.name
                    {
                        meta.push_str(&if t.zh {
                            format!(" · 将安装为 {install_name}")
                        } else {
                            format!(" · installs as {install_name}")
                        });
                    } else if skill.needs_name {
                        meta.push_str(t.tr(" · needs skill name", " · 需指定技能标识名"));
                    }

                    body = body.child(
                        row()
                            .id(SharedString::from(format!("agent-import-skill-{idx}")))
                            .w_full()
                            .justify_between()
                            .gap(px(10.))
                            .p(px(10.))
                            .rounded(px(9.))
                            .bg(if checked {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-subtle")
                            })
                            .border_1()
                            .border_color(if checked {
                                t.c("control-on")
                            } else {
                                t.c("border-subtle")
                            })
                            .when(can_toggle, |r| {
                                r.cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let sel = &mut this
                                            .live_market
                                            .install
                                            .agent_import
                                            .selected_keys;
                                        if !sel.remove(&key_clone) {
                                            sel.insert(key_clone.clone());
                                        }
                                        cx.notify();
                                    }))
                            })
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(if checked {
                                                t.c("control-on")
                                            } else {
                                                t.c("border-default")
                                            })
                                            .bg(if checked {
                                                t.c("control-on")
                                            } else {
                                                t.c("shell-card")
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(checked, |b| {
                                                b.child(icon("Tick02Icon", 11., t.c("shell-card")))
                                            }),
                                    )
                                    .child(icon("SparklesIcon", 15., t.c("shell-ink")))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                row()
                                                    .flex_wrap()
                                                    .gap(px(6.))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(text_medium(&skill.title))
                                                            .text_color(t.c("shell-ink"))
                                                            .child(skill.title.clone()),
                                                    )
                                                    .child(status_pill(
                                                        t,
                                                        t.tr("Skill", "技能"),
                                                        PillTone::Neutral,
                                                    ))
                                                    .child(agent_marks),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .whitespace_normal()
                                                    .text_color(t.c("shell-muted"))
                                                    .child(meta),
                                            ),
                                    ),
                            ),
                    );
                }
            }

            if !data.file_errors.is_empty() {
                let mut err_box = col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Alert02Icon", 13., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-amber"))
                                    .child(t.tr(
                                        "Some agent config files could not be parsed:",
                                        "以下智能体配置文件未能解析：",
                                    )),
                            ),
                    );
                for err in &data.file_errors {
                    err_box = err_box.child(
                        div()
                            .text_size(px(11.))
                            .whitespace_normal()
                            .text_color(t.c("tone-amber"))
                            .child(format!("{} — {}", err.path_short, err.message)),
                    );
                }
                body = body.child(err_box);
            }
        }

        let can_import = can_edit && selected_count > 0 && !busy;
        let import_label = if applying {
            t.tr("Importing…", "导入中…").to_owned()
        } else if selected_count > 0 {
            if t.zh {
                format!("导入（{selected_count} 项）")
            } else {
                format!("Import ({selected_count})")
            }
        } else {
            t.tr("Import", "导入").to_owned()
        };

        let footer = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(if has_review_mcp || has_any_mcp {
                button_base(
                    "agent-import-open-mcp-review",
                    if has_review_mcp {
                        t.tr("Review MCP conflicts…", "审核 MCP 冲突…")
                    } else {
                        t.tr("Advanced MCP import…", "高级 MCP 导入…")
                    },
                    Some("PlugSocketIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_advanced_mcp_review_from_agent_import(cx);
                }))
                .into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "agent-import-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_market_add_wizard(cx);
                        })),
                    )
                    .child(
                        button_base(
                            "agent-import-submit",
                            import_label,
                            Some("Download01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!can_import, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if can_import {
                                this.submit_market_import_agents(cx);
                            }
                        })),
                    ),
            );

        let card = card_surface(t)
            .w(px(if narrow { 460. } else { 600. }))
            .max_w_full()
            .max_h(px(660.))
            .p(px(18.))
            .gap(px(12.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(140.))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("market-agent-import-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .pr(px(6.))
                            .child(body),
                    )
                    .child(scrollbar("market-agent-import-scrollbar", &scroll, t)),
            )
            .child(footer);

        Some(
            div()
                .id("market-agent-import-backdrop")
                .absolute()
                .inset_0()
                .bg(t
                    .c("shell-strong")
                    .opacity(if t.dark { 0.56 } else { 0.34 }))
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_market_add_wizard(cx);
                }))
                .child(
                    card.id("market-agent-import-card")
                        .shadow(float_shadow(t))
                        .border_color(t.c("border-default"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation()),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_agent_import_scan_and_apply_responses() {
        let scan: WireAgentImportScanResponse = serde_json::from_str(
            r##"{
                "action": "add.importAgentsScan",
                "canEdit": true,
                "mcp": [
                    {
                        "handle": "agtmcp_0123456789abcdef0123456789abcdef",
                        "key": "mcp:disc-1",
                        "rowId": "disc-1",
                        "name": "linear",
                        "sourcesLabel": "Claude Code",
                        "needsReview": false,
                        "transport": "http"
                    },
                    {
                        "handle": null,
                        "key": "mcp:disc-2",
                        "rowId": "disc-2",
                        "name": "github",
                        "sourcesLabel": "Codex",
                        "needsReview": true,
                        "transport": "stdio"
                    }
                ],
                "skills": [
                    {
                        "handle": "agtskill_0123456789abcdef0123456789abcdef",
                        "key": "skill:/tmp/helper",
                        "name": "helper",
                        "title": "Helper",
                        "installName": "helper",
                        "needsName": false,
                        "folderShort": "~/.claude/skills",
                        "agents": ["claude-code"]
                    }
                ],
                "fileErrors": [
                    { "pathShort": "~/.claude/broken.json", "message": "Invalid JSON" }
                ],
                "total": 3,
                "selectableCount": 2
            }"##,
        )
        .expect("valid add.importAgentsScan");
        assert_eq!(scan.mcp.len(), 2);
        assert!(scan.mcp[1].needs_review);
        assert_eq!(scan.skills.len(), 1);
        assert_eq!(scan.file_errors.len(), 1);

        let applied: WireAgentImportApplyResponse = serde_json::from_str(
            r##"{
                "action": "add.importAgentsApply",
                "importedMcpCount": 1,
                "importedSkillCount": 1,
                "failedCount": 0,
                "askFolders": ["/tmp/unnamed"]
            }"##,
        )
        .expect("valid add.importAgentsApply");
        assert_eq!(applied.imported_mcp_count, 1);
        assert_eq!(applied.imported_skill_count, 1);
        assert_eq!(applied.ask_folders, vec!["/tmp/unnamed"]);
    }
}
