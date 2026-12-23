//! Unified Smart "+ Add" modal wizard (`GitHub / Link`, `Local / .zip`, `MCP Server`).
//! Mirrors upstream `SmartAddDialog` (`add-dialogs.tsx`) & `useMarketAddController`
//! (`market-add-host.tsx`): inspects any GitHub repo/URL or local folder/file/`.zip` across
//! plugins, skills, MCP bundles (`.mcpb`), MCP servers, themes, workflows, and avatar packs,
//! refuses invalid manifests, and routes each chosen item directly to its native GPUI workflow
//! without adding duplicate confirmations.

use std::collections::{BTreeSet, VecDeque};

use gpui::prelude::*;
use gpui::{
    Context, Div, Entity, FontWeight, MouseButton, PathPromptOptions, ScrollHandle, SharedString,
    Stateful, Subscription, Window, div, px, rgb,
};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    catalog::{
        InstalledFilter, MarketSpace,
        widgets::{
            BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, kettu_input,
            status_pill, text_medium,
        },
    },
    market_live::{ExtensionPanel, LiveDetailTarget, market_error_label},
    ui::{Theme, col, icon, row, scrollbar},
};

use super::{
    PastedPluginLink, PendingToken, PluginInstallModalMode, format_bytes_compact,
    normalize_pasted_local_path, parse_pasted_plugin_link,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SmartAddTab {
    Github,
    Local,
    Mcp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAddInspectSummary {
    #[serde(default)]
    pub(crate) script: bool,
    #[serde(default)]
    pub(crate) tools: usize,
    #[serde(default)]
    pub(crate) views: usize,
    #[serde(default)]
    pub(crate) permissions_count: usize,
    #[serde(default)]
    pub(crate) format: Option<u8>,
    #[serde(default)]
    pub(crate) modes: Vec<String>,
    #[serde(default)]
    pub(crate) options: usize,
    #[serde(default)]
    pub(crate) has_fonts: bool,
    #[serde(default)]
    pub(crate) has_css: bool,
    #[serde(default)]
    pub(crate) swatch_bg: Option<String>,
    #[serde(default)]
    pub(crate) swatch_fg: Option<String>,
    #[serde(default)]
    pub(crate) steps: usize,
    #[serde(default)]
    pub(crate) waits: usize,
    #[serde(default)]
    pub(crate) file_count: Option<usize>,
    #[serde(default)]
    pub(crate) bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAddInspectItem {
    #[serde(default)]
    pub(crate) handle: Option<String>,
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) subpath: String,
    #[serde(default)]
    pub(crate) github_url: Option<String>,
    #[serde(default)]
    pub(crate) local_path: Option<String>,
    #[serde(default)]
    pub(crate) local_path_short: Option<String>,
    #[serde(default)]
    pub(crate) unpacked_from_short: Option<String>,
    #[serde(default)]
    pub(crate) is_file: bool,
    #[serde(default)]
    pub(crate) is_mcpb: bool,
    #[serde(default)]
    pub(crate) install_name: Option<String>,
    #[serde(default)]
    pub(crate) valid: bool,
    #[serde(default)]
    pub(crate) problem: Option<String>,
    #[serde(default)]
    pub(crate) summary: WireAddInspectSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAddInspectResponse {
    pub(crate) action: String,
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) source_label: String,
    #[serde(default)]
    pub(crate) canonical_url: Option<String>,
    #[serde(default, rename = "ref")]
    pub(crate) ref_name: Option<String>,
    #[serde(default)]
    pub(crate) commit: Option<String>,
    #[serde(default)]
    pub(crate) items: Vec<WireAddInspectItem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireWorkflowAddedResponse {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAvatarPackInstallResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    problem: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireThemeInstallResponse {
    #[serde(default)]
    status: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    installed_name: Option<String>,
    #[serde(default)]
    can_replace: bool,
    #[serde(default)]
    issue: Option<String>,
    #[serde(default)]
    required_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLocalMcpPrepareResponse {
    #[serde(default)]
    name: String,
    #[serde(default)]
    paste_text: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct ThemeReplaceConflict {
    pub(super) token: String,
    pub(super) name: String,
    pub(super) installed_name: String,
    pub(super) can_replace: bool,
    pub(super) open_after: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PendingPluginStep {
    pub(super) mode: PluginInstallModalMode,
    pub(super) source: Value,
    pub(super) open_after: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingInstallAction {
    token: PendingToken,
    open_after: bool,
}

#[derive(Default)]
pub(crate) struct WizardState {
    pub(crate) tab: Option<SmartAddTab>,
    github_input: Option<Entity<InputState>>,
    _github_sub: Option<Subscription>,
    local_input: Option<Entity<InputState>>,
    _local_sub: Option<Subscription>,
    mcp_input: Option<Entity<InputState>>,
    _mcp_sub: Option<Subscription>,
    picking_path: bool,
    inspect_pending: Option<PendingToken>,
    pub(crate) result: Option<WireAddInspectResponse>,
    pub(crate) selected_keys: BTreeSet<String>,
    pub(crate) error: Option<String>,
    has_unpacked_local: bool,
    theme_pending: Vec<PendingInstallAction>,
    theme_replace_pending: Option<PendingInstallAction>,
    pub(super) theme_conflicts: VecDeque<ThemeReplaceConflict>,
    local_mcp_pending: Vec<PendingToken>,
    workflow_pending: Vec<PendingInstallAction>,
    avatar_pending: Vec<PendingInstallAction>,
    pub(super) pending_plugins: VecDeque<PendingPluginStep>,
    pub(super) plugin_batch_total: usize,
    pub(super) plugin_batch_index: usize,
    scroll: ScrollHandle,
}

impl WizardState {
    pub(crate) fn is_open(&self) -> bool {
        self.tab.is_some() || !self.theme_conflicts.is_empty()
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.inspect_pending.is_some()
            || !self.theme_pending.is_empty()
            || self.theme_replace_pending.is_some()
            || !self.local_mcp_pending.is_empty()
            || !self.workflow_pending.is_empty()
            || !self.avatar_pending.is_empty()
    }

    pub(crate) fn clear_results(&mut self) {
        self.inspect_pending = None;
        self.result = None;
        self.selected_keys.clear();
        self.error = None;
    }
}

fn theme_issue_message(
    issue: &str,
    required_version: Option<&str>,
    name: &str,
    t: Theme,
) -> String {
    match issue {
        "newer-kettu" => {
            if let Some(ver) = required_version {
                if t.zh {
                    format!("主题「{name}」需要 Kettu {ver} 或更高版本。")
                } else {
                    format!("Theme \"{name}\" requires Kettu {ver} or newer.")
                }
            } else if t.zh {
                format!("主题「{name}」需要更新版本的 Kettu。")
            } else {
                format!("Theme \"{name}\" requires a newer version of Kettu.")
            }
        }
        "unsafe-path" | "symlink" => {
            if t.zh {
                format!("主题「{name}」包含不安全路径或符号链接，已拒绝安装。")
            } else {
                format!("Theme \"{name}\" contains unsafe paths or symlinks and was refused.")
            }
        }
        _ => {
            if t.zh {
                format!("未能安装主题「{name}」（{issue}）。")
            } else {
                format!("Could not install theme \"{name}\" ({issue}).")
            }
        }
    }
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "agent-plugin" => "PuzzleIcon",
        "skill" => "SparklesIcon",
        "theme" | "avatar-pack" => "PaintBoardIcon",
        "workflow" => "WorkflowSquare03Icon",
        _ => "PlugSocketIcon",
    }
}

fn kind_badge(item: &WireAddInspectItem, is_local: bool, t: Theme) -> &'static str {
    match item.kind.as_str() {
        "agent-plugin" => {
            if is_local && !item.is_file {
                t.tr("Plugin (folder)", "插件（目录）")
            } else if item.summary.script {
                t.tr("Plugin + script", "插件（含脚本）")
            } else {
                t.tr("Plugin", "插件")
            }
        }
        "skill" => t.tr("Skill", "技能"),
        "theme" => {
            if item.summary.format == Some(2) {
                t.tr("Theme v2", "主题 v2")
            } else {
                t.tr("Theme", "主题")
            }
        }
        "workflow" => t.tr("Workflow", "工作流"),
        "avatar-pack" => t.tr("Avatar pack", "头像包"),
        "mcp-server" => {
            if item.is_mcpb {
                t.tr("MCP Bundle (.mcpb)", "MCP 工具包 (.mcpb)")
            } else {
                t.tr("MCP Server", "MCP 服务器")
            }
        }
        _ => t.tr("Extension", "扩展"),
    }
}

fn parse_swatch_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#')?;
    match hex.len() {
        3 => {
            let mut value = 0u32;
            for b in hex.bytes() {
                let d = (b as char).to_digit(16)?;
                value = (value << 8) | (d * 17);
            }
            Some(value)
        }
        6 => u32::from_str_radix(hex, 16).ok(),
        _ => None,
    }
}

fn selection_kind_summary(
    items: &[WireAddInspectItem],
    selected: &BTreeSet<String>,
    t: Theme,
) -> String {
    let mut plugins = 0usize;
    let mut skills = 0usize;
    let mut themes = 0usize;
    let mut workflows = 0usize;
    let mut mcps = 0usize;
    let mut avatars = 0usize;
    for item in items {
        if !item.valid || !selected.contains(&item.key) {
            continue;
        }
        match item.kind.as_str() {
            "agent-plugin" => plugins += 1,
            "skill" => skills += 1,
            "theme" => themes += 1,
            "workflow" => workflows += 1,
            "mcp-server" => mcps += 1,
            "avatar-pack" => avatars += 1,
            _ => {}
        }
    }
    let mut parts: Vec<String> = Vec::new();
    let mut push = |count: usize, en_one: &str, en_many: &str, zh: &str| {
        if count > 0 {
            parts.push(if t.zh {
                format!("{count} 个{zh}")
            } else if count == 1 {
                format!("1 {en_one}")
            } else {
                format!("{count} {en_many}")
            });
        }
    };
    push(plugins, "plugin", "plugins", "插件");
    push(skills, "skill", "skills", "技能");
    push(mcps, "MCP", "MCPs", "MCP");
    push(themes, "theme", "themes", "主题");
    push(workflows, "workflow", "workflows", "工作流");
    push(avatars, "avatar pack", "avatar packs", "头像包");
    parts.join(" · ")
}

fn item_summary_line(item: &WireAddInspectItem, is_local: bool, t: Theme) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !item.subpath.is_empty() {
        parts.push(item.subpath.clone());
    } else if let Some(ref src) = item.unpacked_from_short {
        parts.push(src.clone());
    } else if let Some(ref path) = item.local_path_short {
        parts.push(path.clone());
    }

    if item.valid
        && let Some(ref install_name) = item.install_name
        && install_name != &item.name
    {
        parts.push(if t.zh {
            format!("安装为 {install_name}")
        } else {
            format!("Installs as {install_name}")
        });
    }

    if item.valid {
        match item.kind.as_str() {
            "agent-plugin" => {
                if item.summary.tools > 0 {
                    parts.push(if t.zh {
                        format!("{} 个工具", item.summary.tools)
                    } else {
                        format!("{} tools", item.summary.tools)
                    });
                }
                if item.summary.views > 0 {
                    parts.push(if t.zh {
                        format!("{} 个视图", item.summary.views)
                    } else {
                        format!("{} views", item.summary.views)
                    });
                }
                if item.summary.permissions_count > 0 {
                    parts.push(if t.zh {
                        format!("{} 项权限", item.summary.permissions_count)
                    } else {
                        format!("{} permissions", item.summary.permissions_count)
                    });
                }
                if is_local && !item.is_file {
                    parts.push(
                        t.tr("Edits apply on reload", "修改目录内容后重载即可生效")
                            .to_owned(),
                    );
                }
            }
            "theme" => {
                if item.summary.modes.len() == 2 {
                    parts.push(t.tr("Light & dark", "明暗双模式").to_owned());
                } else if let Some(mode) = item.summary.modes.first() {
                    parts.push(if mode == "dark" {
                        t.tr("Dark only", "仅深色").to_owned()
                    } else {
                        t.tr("Light only", "仅浅色").to_owned()
                    });
                }
                if item.summary.options > 0 {
                    parts.push(if t.zh {
                        format!("{} 个可调项", item.summary.options)
                    } else {
                        format!("{} options", item.summary.options)
                    });
                }
                if item.summary.has_fonts {
                    parts.push(t.tr("Includes fonts", "含字体").to_owned());
                }
                if item.summary.has_css {
                    parts.push(t.tr("Custom CSS", "含自定义样式").to_owned());
                }
            }
            "workflow" => {
                if item.summary.steps > 0 {
                    parts.push(if t.zh {
                        format!("{} 步", item.summary.steps)
                    } else {
                        format!("{} steps", item.summary.steps)
                    });
                }
                if item.summary.waits > 0 {
                    parts.push(if t.zh {
                        format!("{} 处确认点", item.summary.waits)
                    } else {
                        format!("{} waits", item.summary.waits)
                    });
                }
            }
            _ => {
                if let Some(files) = item.summary.file_count
                    && files > 0
                {
                    parts.push(if t.zh {
                        format!("{files} 个文件")
                    } else if files == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{files} files")
                    });
                }
                if let Some(bytes) = item.summary.bytes
                    && bytes > 0
                {
                    parts.push(format_bytes_compact(bytes));
                }
                if !item.description.is_empty() {
                    parts.push(item.description.clone());
                }
            }
        }
    }

    if parts.is_empty() && !item.description.is_empty() {
        parts.push(item.description.clone());
    }
    parts.join(" · ")
}

impl Workbench {
    fn ensure_wizard_github_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.install.wizard.github_input.clone() {
            return existing;
        }
        let placeholder = self
            .theme
            .tr(
                "https://github.com/owner/repo, owner/repo, or Kettu link",
                "粘贴 GitHub 仓库/文件链接、owner/repo 或 Kettu 市场链接",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, entity, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !entity.read(cx).is_composing()
                {
                    let raw = entity.read(cx).value().trim().to_owned();
                    if !raw.is_empty() {
                        this.submit_market_add_github_input(raw, window, cx);
                    }
                } else if matches!(event, InputEvent::Change) {
                    this.live_market.install.wizard.error = None;
                    cx.notify();
                }
            },
        );
        self.live_market.install.wizard.github_input = Some(input.clone());
        self.live_market.install.wizard._github_sub = Some(sub);
        input
    }

    fn ensure_wizard_local_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.install.wizard.local_input.clone() {
            return existing;
        }
        let placeholder = self
            .theme
            .tr(
                "Folder, .zip, .mcpb, theme .json, or workflow .yaml path",
                "文件夹、.zip、.mcpb、主题 .json 或工作流 .yaml 绝对路径",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, entity, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !entity.read(cx).is_composing() {
                let raw = entity.read(cx).value().trim().to_owned();
                if !raw.is_empty() {
                    this.request_market_add_inspect_local(raw, cx);
                }
            } else if matches!(event, InputEvent::Change) {
                this.live_market.install.wizard.error = None;
                cx.notify();
            }
        });
        self.live_market.install.wizard.local_input = Some(input.clone());
        self.live_market.install.wizard._local_sub = Some(sub);
        input
    }

    fn ensure_wizard_mcp_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.install.wizard.mcp_input.clone() {
            return existing;
        }
        let placeholder = self
            .theme
            .tr(
                "Paste MCP URL, npx/uvx command, or mcpServers JSON",
                "粘贴 MCP 服务地址、npx/uvx 启动命令或 mcpServers JSON",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, entity, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !entity.read(cx).is_composing()
                {
                    let raw = entity.read(cx).value().trim().to_owned();
                    if !raw.is_empty() {
                        this.handoff_wizard_mcp_paste(raw, window, cx);
                    }
                } else if matches!(event, InputEvent::Change) {
                    this.live_market.install.wizard.error = None;
                    cx.notify();
                }
            },
        );
        self.live_market.install.wizard.mcp_input = Some(input.clone());
        self.live_market.install.wizard._mcp_sub = Some(sub);
        input
    }

    pub(super) fn release_wizard_unpacked_local_quiet(&mut self, cx: &mut Context<Self>) {
        if !self.live_market.install.wizard.has_unpacked_local {
            return;
        }
        self.live_market.install.wizard.has_unpacked_local = false;
        if let Some(row) = self.live_market.bound_row {
            let _ = self.send_service("market", row, json!({ "action": "add.releaseLocal" }), cx);
        }
    }

    /// Public entry: opens the unified "+ Add" wizard on the GitHub / Link tab.
    pub(crate) fn open_market_add_github(
        &mut self,
        initial_url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.modal_mode = None;
        self.live_market.install.agent_import.close();
        self.release_wizard_unpacked_local_quiet(cx);
        self.live_market.install.wizard.clear_results();
        self.live_market.install.wizard.theme_conflicts.clear();
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.wizard.tab = Some(SmartAddTab::Github);
        let input = self.ensure_wizard_github_input(window, cx);
        if let Some(url) = initial_url {
            let trimmed = url.trim().to_owned();
            input.update(cx, |st, cx| st.set_value(trimmed.clone(), window, cx));
            if !trimmed.is_empty() {
                self.submit_market_add_github_input(trimmed, window, cx);
            }
        }
        cx.notify();
    }

    /// Public entry: opens the unified "+ Add" wizard on the Local folder / file / `.zip` tab.
    pub(crate) fn open_market_add_local(
        &mut self,
        initial_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.modal_mode = None;
        self.live_market.install.agent_import.close();
        self.release_wizard_unpacked_local_quiet(cx);
        self.live_market.install.wizard.clear_results();
        self.live_market.install.wizard.theme_conflicts.clear();
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.wizard.tab = Some(SmartAddTab::Local);
        let input = self.ensure_wizard_local_input(window, cx);
        if let Some(path) = initial_path {
            let clean = normalize_pasted_local_path(&path);
            input.update(cx, |st, cx| st.set_value(clean.clone(), window, cx));
            if !clean.is_empty() {
                self.request_market_add_inspect_local(clean, cx);
            }
        }
        cx.notify();
    }

    /// Public entry: opens the unified "+ Add" wizard on the MCP Server paste tab.
    pub(crate) fn open_market_add_mcp(
        &mut self,
        initial_text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.modal_mode = None;
        self.live_market.install.agent_import.close();
        self.release_wizard_unpacked_local_quiet(cx);
        self.live_market.install.wizard.clear_results();
        self.live_market.install.wizard.theme_conflicts.clear();
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.wizard.tab = Some(SmartAddTab::Mcp);
        let input = self.ensure_wizard_mcp_input(window, cx);
        if let Some(text) = initial_text {
            input.update(cx, |st, cx| st.set_value(text, window, cx));
        }
        cx.notify();
    }

    /// Closes whichever unified Add / Agent Import / Plugin Install modal is active.
    pub(crate) fn close_market_add_wizard(&mut self, cx: &mut Context<Self>) {
        if self.live_market.install.is_busy() {
            return;
        }
        self.release_wizard_unpacked_local_quiet(cx);
        self.live_market.install.wizard.clear_results();
        self.live_market.install.wizard.tab = None;
        self.live_market.install.wizard.theme_conflicts.clear();
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.agent_import.close();
        if self.live_market.install.modal_mode.is_some() {
            self.close_live_plugin_install_modal(cx);
        }
        cx.notify();
    }

    /// Launches the next queued plugin install preview when a multi-package wizard batch
    /// selected multiple plugins. Returns `true` if a queued plugin was started.
    pub(super) fn advance_wizard_plugin_queue(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(step) = self.live_market.install.wizard.pending_plugins.pop_front() else {
            self.live_market.install.wizard.plugin_batch_total = 0;
            self.live_market.install.wizard.plugin_batch_index = 0;
            return false;
        };
        self.live_market.install.wizard.plugin_batch_index = self
            .live_market
            .install
            .wizard
            .plugin_batch_index
            .saturating_add(1);
        self.live_market.install.plugin_suppress_nav = !step.open_after;
        self.live_market.install.modal_mode = Some(step.mode);
        self.request_live_plugin_modal_inspect(step.source, cx);
        true
    }

    fn route_kettu_listing_by_kind(
        &mut self,
        id: String,
        kind: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_market.install.wizard.tab = None;
        self.live_market.install.wizard.clear_results();
        match kind {
            Some("skill") => {
                self.show_market_skills(window, cx);
                self.open_market_skill_community(id, window, cx);
            }
            Some("mcp-server") => {
                self.open_market_servers_community(id, window, cx);
            }
            Some("workflow") => {
                self.open_live_community_workflow(id, window, cx);
            }
            Some("avatar-pack") => {
                self.live_market.extension_panel = Some(ExtensionPanel::Avatars);
                self.open_market_avatars_page(window, cx);
                self.request_avatars_community_detail(id, cx);
            }
            Some("theme") => {
                self.open_live_market_detail(LiveDetailTarget::Community(id), cx);
            }
            _ => {
                self.live_market.install.plugin_suppress_nav = false;
                self.live_market.install.modal_mode = Some(PluginInstallModalMode::Github);
                self.request_live_plugin_modal_inspect(json!({ "kind": "kettu", "id": id }), cx);
            }
        }
    }

    /// Returns true when the unified Add wizard or Import from agents modal is open.
    pub(crate) fn market_add_wizard_open(&self) -> bool {
        self.live_market.install.wizard.is_open() || self.live_market.install.agent_import.is_open()
    }

    fn resolve_kettu_listing_by_id_or_slug(
        &self,
        id: Option<&str>,
        handle_slug: Option<(&str, &str)>,
    ) -> Option<(String, String)> {
        let ov = self.live_market.overview.as_ref()?;
        ov.community
            .items
            .iter()
            .chain(ov.community.yours.iter())
            .find(|item| {
                if let Some(target_id) = id {
                    return item.id == target_id;
                }
                if let Some((handle, slug)) = handle_slug {
                    return item.handle.eq_ignore_ascii_case(handle)
                        && item.slug.eq_ignore_ascii_case(slug);
                }
                false
            })
            .map(|item| (item.id.clone(), item.kind.clone()))
    }

    fn submit_market_add_github_input(
        &mut self,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match parse_pasted_plugin_link(&raw) {
            PastedPluginLink::KettuListingId(id) => {
                let kind = self
                    .resolve_kettu_listing_by_id_or_slug(Some(&id), None)
                    .map(|(_, kind)| kind);
                self.route_kettu_listing_by_kind(id, kind.as_deref(), window, cx);
            }
            PastedPluginLink::KettuHandleSlug { handle, slug } => {
                if let Some((id, kind)) =
                    self.resolve_kettu_listing_by_id_or_slug(None, Some((&handle, &slug)))
                {
                    self.route_kettu_listing_by_kind(id, Some(kind.as_str()), window, cx);
                } else {
                    self.live_market.install.wizard.error = Some("not_found".to_owned());
                    cx.notify();
                }
            }
            PastedPluginLink::LocalPath(clean_path) => {
                self.open_market_add_local(Some(clean_path), window, cx);
            }
            PastedPluginLink::Github(url) => {
                self.request_market_add_inspect_github(url, cx);
            }
        }
    }

    fn request_market_add_inspect_github(&mut self, url: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_market.install.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.live_market.install.wizard.clear_results();
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "add.inspectGithub", "url": url }),
            cx,
        ) {
            self.live_market.install.wizard.inspect_pending = Some(PendingToken { id, token });
        } else {
            self.live_market.install.wizard.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn request_market_add_inspect_local(&mut self, path: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_market.install.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let clean = normalize_pasted_local_path(&path);
        if clean.is_empty() {
            return;
        }
        self.live_market.install.wizard.clear_results();
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "add.inspectLocal", "path": clean }),
            cx,
        ) {
            self.live_market.install.wizard.inspect_pending = Some(PendingToken { id, token });
        } else {
            self.live_market.install.wizard.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn pick_market_add_local_target(
        &mut self,
        pick_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live_market.install.wizard.picking_path {
            return;
        }
        self.live_market.install.wizard.picking_path = true;
        self.live_market.install.wizard.error = None;
        let input = self.ensure_wizard_local_input(window, cx);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: pick_file,
            directories: !pick_file,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let selected = picker.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.live_market.install.wizard.picking_path = false;
                    let picked = match selected {
                        Ok(Ok(Some(paths))) if !paths.is_empty() => {
                            paths[0].to_str().map(str::to_owned)
                        }
                        _ => None,
                    };
                    if let Some(raw_path) = picked {
                        #[cfg(windows)]
                        let clean = raw_path
                            .strip_prefix(r"\\?\")
                            .unwrap_or(&raw_path)
                            .to_owned();
                        #[cfg(not(windows))]
                        let clean = raw_path;
                        input.update(cx, |st, cx| st.set_value(clean.clone(), window, cx));
                        this.request_market_add_inspect_local(clean, cx);
                    } else {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn handoff_wizard_mcp_paste(
        &mut self,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.live_market.install.wizard.tab = None;
        self.live_market.install.wizard.clear_results();
        if !self.can_use_live_manual_mcp() {
            self.notice(
                self.theme.tr(
                    "Manual MCP servers can only be added on the local host.",
                    "仅本机工作区支持手动添加 MCP 服务器。",
                ),
                cx,
            );
            return;
        }
        self.live_market.space = Some(MarketSpace::Installed);
        self.live_market.installed_filter = Some(InstalledFilter::Mcp);
        self.live_market.manual_mcp.open = true;
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        let inp = self.ensure_live_manual_mcp_paste_input(window, cx);
        inp.update(cx, |st, cx| st.set_value(trimmed.clone(), window, cx));
        self.submit_live_manual_mcp_text(trimmed, cx);
        cx.notify();
    }

    fn route_wizard_selected_items(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(resp) = self.live_market.install.wizard.result.clone() else {
            return;
        };
        let chosen: Vec<WireAddInspectItem> = resp
            .items
            .into_iter()
            .filter(|item| {
                item.valid
                    && self
                        .live_market
                        .install
                        .wizard
                        .selected_keys
                        .contains(&item.key)
            })
            .collect();
        if chosen.is_empty() {
            return;
        }

        let single = chosen.len() == 1;
        let is_local = resp.source_kind == "local";
        let canonical_url = resp.canonical_url.unwrap_or_default();
        let has_selected_local_skill = is_local
            && chosen
                .iter()
                .any(|item| item.kind == "skill" && item.local_path.is_some());

        // Transfer ownership of unpacked .zip copies only when local skills are handed off;
        // release otherwise so unselected archive skills do not leak temp directories.
        if is_local {
            if has_selected_local_skill {
                self.live_market.install.wizard.has_unpacked_local = false;
            } else {
                self.release_wizard_unpacked_local_quiet(cx);
            }
        }
        self.live_market.install.wizard.tab = None;
        self.live_market.install.wizard.clear_results();

        let mut local_skill_folders: Vec<String> = Vec::new();
        let mut github_skill_count = 0usize;
        let mut routed_plugins: Vec<PendingPluginStep> = Vec::new();
        let mut routed_mcpb_path: Option<String> = None;
        let mut routed_mcp_url: Option<String> = None;

        for item in &chosen {
            match item.kind.as_str() {
                "agent-plugin" => {
                    if is_local {
                        if let Some(ref p) = item.local_path {
                            routed_plugins.push(PendingPluginStep {
                                mode: PluginInstallModalMode::Local,
                                source: json!({ "kind": "local", "path": p }),
                                open_after: single,
                            });
                        }
                    } else {
                        let url = item
                            .github_url
                            .clone()
                            .filter(|u| !u.is_empty())
                            .unwrap_or_else(|| canonical_url.clone());
                        if !url.is_empty() {
                            routed_plugins.push(PendingPluginStep {
                                mode: PluginInstallModalMode::Github,
                                source: json!({ "kind": "github", "url": url }),
                                open_after: single,
                            });
                        }
                    }
                }
                "skill" => {
                    if is_local {
                        if let Some(ref p) = item.local_path {
                            local_skill_folders.push(p.clone());
                        }
                    } else {
                        let url = item
                            .github_url
                            .clone()
                            .filter(|u| !u.is_empty())
                            .unwrap_or_else(|| canonical_url.clone());
                        if !url.is_empty() {
                            github_skill_count += 1;
                            self.start_market_skill_github_direct(url, cx);
                        }
                    }
                }
                "mcp-server" => {
                    if is_local && item.is_mcpb {
                        if routed_mcpb_path.is_none() {
                            routed_mcpb_path = item.local_path.clone();
                        }
                    } else if is_local {
                        if let Some(ref handle) = item.handle {
                            let id = self.active;
                            if let Some(token) = self.send_service(
                                "market",
                                id,
                                json!({ "action": "add.prepareLocalMcp", "handle": handle }),
                                cx,
                            ) {
                                self.live_market
                                    .install
                                    .wizard
                                    .local_mcp_pending
                                    .push(PendingToken { id, token });
                            }
                        }
                    } else if routed_mcp_url.is_none() {
                        routed_mcp_url = item
                            .github_url
                            .clone()
                            .filter(|u| !u.is_empty())
                            .or_else(|| (!canonical_url.is_empty()).then(|| canonical_url.clone()));
                    }
                }
                "theme" => {
                    if let Some(ref handle) = item.handle {
                        let id = self.active;
                        if let Some(token) = self.send_service(
                            "market",
                            id,
                            json!({
                                "action": "add.installTheme",
                                "handle": handle,
                                "use": true
                            }),
                            cx,
                        ) {
                            self.live_market.install.wizard.theme_pending.push(
                                PendingInstallAction {
                                    token: PendingToken { id, token },
                                    open_after: single,
                                },
                            );
                        }
                    }
                }
                "workflow" => {
                    if let Some(ref handle) = item.handle {
                        let id = self.active;
                        if let Some(token) = self.send_service(
                            "market",
                            id,
                            json!({ "action": "add.installWorkflow", "handle": handle }),
                            cx,
                        ) {
                            self.live_market.install.wizard.workflow_pending.push(
                                PendingInstallAction {
                                    token: PendingToken { id, token },
                                    open_after: single,
                                },
                            );
                        }
                    }
                }
                "avatar-pack" => {
                    if let Some(ref handle) = item.handle {
                        let id = self.active;
                        if let Some(token) = self.send_service(
                            "market",
                            id,
                            json!({ "action": "add.installAvatarPack", "handle": handle }),
                            cx,
                        ) {
                            self.live_market.install.wizard.avatar_pending.push(
                                PendingInstallAction {
                                    token: PendingToken { id, token },
                                    open_after: single,
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        if !local_skill_folders.is_empty() {
            self.show_market_skills(window, cx);
            self.start_market_skill_local_folders(local_skill_folders, window, cx);
        } else if github_skill_count > 0 && single {
            self.show_market_skills(window, cx);
        }
        if let Some(mcpb_path) = routed_mcpb_path {
            self.open_market_servers_local_bundle(mcpb_path, window, cx);
        } else if let Some(mcp_url) = routed_mcp_url {
            self.handoff_wizard_mcp_paste(mcp_url, window, cx);
        }
        if !routed_plugins.is_empty() {
            self.live_market.install.wizard.pending_plugins.clear();
            self.live_market.install.wizard.plugin_batch_total = routed_plugins.len();
            self.live_market.install.wizard.plugin_batch_index = 0;
            for step in routed_plugins {
                self.live_market
                    .install
                    .wizard
                    .pending_plugins
                    .push_back(step);
            }
            let _ = self.advance_wizard_plugin_queue(cx);
        }
        cx.notify();
    }

    fn confirm_wizard_theme_replace(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self
                .live_market
                .install
                .wizard
                .theme_replace_pending
                .is_some()
        {
            return;
        }
        let Some(conflict) = self
            .live_market
            .install
            .wizard
            .theme_conflicts
            .front()
            .cloned()
        else {
            return;
        };
        if !conflict.can_replace {
            self.live_market.install.wizard.theme_conflicts.pop_front();
            cx.notify();
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "add.replaceTheme", "token": conflict.token }),
            cx,
        ) {
            self.live_market.install.wizard.theme_replace_pending = Some(PendingInstallAction {
                token: PendingToken { id, token },
                open_after: conflict.open_after,
            });
        } else {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    pub(super) fn receive_market_wizard_response(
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
            .wizard
            .inspect_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches || !self.live_market.install.wizard.is_open() {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<WireAddInspectResponse>(val.clone()) {
                    Ok(resp)
                        if resp.action == "add.inspectGithub"
                            || resp.action == "add.inspectLocal" =>
                    {
                        let has_unpacked = resp.source_kind == "local"
                            && resp
                                .items
                                .iter()
                                .any(|item| item.unpacked_from_short.is_some());
                        self.live_market.install.wizard.has_unpacked_local = has_unpacked;

                        let valid_keys: Vec<String> = resp
                            .items
                            .iter()
                            .filter(|item| item.valid)
                            .map(|item| item.key.clone())
                            .collect();
                        let mut selected = BTreeSet::new();
                        if resp.source_kind == "local" || valid_keys.len() == 1 {
                            for k in valid_keys {
                                selected.insert(k);
                            }
                        } else if let Some(first) = valid_keys.first() {
                            selected.insert(first.clone());
                        }
                        self.live_market.install.wizard.selected_keys = selected;
                        let empty_err = if resp.items.is_empty() {
                            Some(
                                if resp.source_kind == "local" {
                                    "local_empty"
                                } else {
                                    "github_empty"
                                }
                                .to_owned(),
                            )
                        } else {
                            None
                        };
                        self.live_market.install.wizard.result = Some(resp);
                        self.live_market.install.wizard.error = empty_err;
                    }
                    _ => {
                        self.live_market.install.wizard.error = Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.install.wizard.error = Some(code.clone());
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pos) = self
            .live_market
            .install
            .wizard
            .theme_pending
            .iter()
            .position(|p| p.token.id == id && p.token.token == token)
        {
            let pending = self.live_market.install.wizard.theme_pending.remove(pos);
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<WireThemeInstallResponse>(val.clone()) {
                    Ok(resp) if resp.status == "installed" => {
                        if !self.is_remote_workspace() {
                            self.refresh_native_themes(cx);
                            self.live_settings.system.extensions.invalidate();
                        }
                        self.request_live_market_overview(cx);
                        let msg = if self.theme.zh {
                            format!("已安装主题：{}", resp.name)
                        } else {
                            format!("Installed theme: {}", resp.name)
                        };
                        self.notice(msg, cx);
                        if pending.open_after && !self.is_remote_workspace() {
                            self.live_market.space = Some(MarketSpace::Installed);
                            self.live_market.installed_filter = Some(InstalledFilter::Themes);
                        }
                    }
                    Ok(resp) if resp.status == "cancelled" => {}
                    Ok(resp) if resp.status == "conflict" => {
                        if let Some(replace_token) = resp.token {
                            self.live_market.install.wizard.theme_conflicts.push_back(
                                ThemeReplaceConflict {
                                    token: replace_token,
                                    name: resp.name.clone(),
                                    installed_name: resp
                                        .installed_name
                                        .unwrap_or_else(|| resp.name.clone()),
                                    can_replace: resp.can_replace,
                                    open_after: pending.open_after,
                                },
                            );
                        } else {
                            self.notice(
                                self.theme.tr(
                                    "A theme with the same name is already installed.",
                                    "已存在同名主题。",
                                ),
                                cx,
                            );
                        }
                    }
                    Ok(resp) => {
                        let issue = resp.issue.as_deref().unwrap_or("request_failed");
                        let msg = theme_issue_message(
                            issue,
                            resp.required_version.as_deref(),
                            &resp.name,
                            self.theme,
                        );
                        self.notice(msg, cx);
                    }
                    Err(_) => self.notice(market_error_label("request_failed", self.theme), cx),
                },
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .install
            .wizard
            .theme_replace_pending
            .take_if(|p| p.token.id == id && p.token.token == token)
        {
            if !row_matches {
                return true;
            }
            self.live_market.install.wizard.theme_conflicts.pop_front();
            match result {
                Ok(val) => match serde_json::from_value::<WireThemeInstallResponse>(val.clone()) {
                    Ok(resp) if resp.status == "installed" => {
                        if !self.is_remote_workspace() {
                            self.refresh_native_themes(cx);
                            self.live_settings.system.extensions.invalidate();
                        }
                        self.request_live_market_overview(cx);
                        let msg = if self.theme.zh {
                            format!("已替换主题：{}", resp.name)
                        } else {
                            format!("Replaced theme: {}", resp.name)
                        };
                        self.notice(msg, cx);
                        if pending.open_after && !self.is_remote_workspace() {
                            self.live_market.space = Some(MarketSpace::Installed);
                            self.live_market.installed_filter = Some(InstalledFilter::Themes);
                        }
                    }
                    Ok(resp) => {
                        let issue = resp.issue.as_deref().unwrap_or("request_failed");
                        let msg = theme_issue_message(
                            issue,
                            resp.required_version.as_deref(),
                            &resp.name,
                            self.theme,
                        );
                        self.notice(msg, cx);
                    }
                    Err(_) => self.notice(market_error_label("request_failed", self.theme), cx),
                },
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        if let Some(pos) = self
            .live_market
            .install
            .wizard
            .local_mcp_pending
            .iter()
            .position(|p| p.id == id && p.token == token)
        {
            self.live_market
                .install
                .wizard
                .local_mcp_pending
                .remove(pos);
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<WireLocalMcpPrepareResponse>(val.clone())
                {
                    Ok(resp) => {
                        if let Some(text) = resp.paste_text.filter(|s| !s.trim().is_empty()) {
                            self.handoff_wizard_mcp_paste(text, window, cx);
                        } else {
                            let msg = if self.theme.zh {
                                format!(
                                    "「{}」的 server.json 未包含可直接运行的地址或包信息，请在 MCP 服务器标签粘贴配置。",
                                    resp.name
                                )
                            } else {
                                format!(
                                    "\"{}\" server.json has no direct endpoint or package; paste its config in the MCP Server tab.",
                                    resp.name
                                )
                            };
                            self.notice(msg, cx);
                        }
                    }
                    Err(_) => self.notice(market_error_label("request_failed", self.theme), cx),
                },
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        if let Some(pos) = self
            .live_market
            .install
            .wizard
            .workflow_pending
            .iter()
            .position(|p| p.token.id == id && p.token.token == token)
        {
            let pending = self.live_market.install.wizard.workflow_pending.remove(pos);
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<WireWorkflowAddedResponse>(val.clone()) {
                    Ok(resp) => {
                        self.refresh_live_workflows_after_install(resp.id.clone(), cx);
                        if !self.is_remote_workspace() {
                            self.live_settings.system.extensions.invalidate();
                        }
                        self.request_live_market_overview(cx);
                        let msg = if self.theme.zh {
                            format!("已添加工作流：{}", resp.name)
                        } else {
                            format!("Added workflow: {}", resp.name)
                        };
                        self.notice(msg, cx);
                        if pending.open_after {
                            self.open_live_workflows(window, cx);
                        }
                    }
                    Err(_) => self.notice(market_error_label("request_failed", self.theme), cx),
                },
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        if let Some(pos) = self
            .live_market
            .install
            .wizard
            .avatar_pending
            .iter()
            .position(|p| p.token.id == id && p.token.token == token)
        {
            let pending = self.live_market.install.wizard.avatar_pending.remove(pos);
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => {
                    match serde_json::from_value::<WireAvatarPackInstallResponse>(val.clone()) {
                        Ok(resp) if resp.ok => {
                            self.refresh_market_avatars(false, cx);
                            if !self.is_remote_workspace() {
                                self.live_settings.system.extensions.invalidate();
                            }
                            self.request_live_market_overview(cx);
                            let msg = if self.theme.zh {
                                format!("已安装头像包：{}", resp.name)
                            } else {
                                format!("Installed avatar pack: {}", resp.name)
                            };
                            self.notice(msg, cx);
                            if pending.open_after {
                                self.live_market.extension_panel = Some(ExtensionPanel::Avatars);
                                self.open_market_avatars_page(window, cx);
                            }
                        }
                        Ok(resp) => {
                            let msg = resp.problem.unwrap_or_else(|| {
                                market_error_label("request_failed", self.theme).to_owned()
                            });
                            self.notice(msg, cx);
                        }
                        Err(_) => self.notice(market_error_label("request_failed", self.theme), cx),
                    }
                }
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        false
    }

    fn render_theme_replace_conflict_modal(
        &mut self,
        conflict: ThemeReplaceConflict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let narrow = window.viewport_size().width <= px(760.);
        let replacing = self
            .live_market
            .install
            .wizard
            .theme_replace_pending
            .is_some();

        let title = if t.zh {
            format!("替换已有主题「{}」？", conflict.installed_name)
        } else {
            format!("Replace \"{}\"?", conflict.installed_name)
        };
        let detail = if conflict.can_replace {
            if t.zh {
                format!(
                    "已安装同名主题「{}」。确认后将用新主题「{}」覆盖并立即启用。",
                    conflict.installed_name, conflict.name
                )
            } else {
                format!(
                    "An installed theme named \"{}\" already exists. Replace it with \"{}\" and switch to it now?",
                    conflict.installed_name, conflict.name
                )
            }
        } else if t.zh {
            format!(
                "远端主机已存在同名主题「{}」，请在该主机本机界面替换。",
                conflict.installed_name
            )
        } else {
            format!(
                "A theme named \"{}\" already exists on the remote host. Replace it on that host directly.",
                conflict.installed_name
            )
        };

        let card = card_surface(t)
            .w(px(if narrow { 400. } else { 460. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .flex()
            .flex_col()
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(icon("PaintBoardIcon", 16., t.c("tone-amber")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(15.))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            ),
                    )
                    .child(
                        button_base(
                            "market-add-theme-replace-x",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .when(replacing, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this
                                .live_market
                                .install
                                .wizard
                                .theme_replace_pending
                                .is_none()
                            {
                                this.live_market.install.wizard.theme_conflicts.pop_front();
                                cx.notify();
                            }
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .whitespace_normal()
                    .text_color(t.c("shell-muted"))
                    .child(detail),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "market-add-theme-replace-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(replacing, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this
                                .live_market
                                .install
                                .wizard
                                .theme_replace_pending
                                .is_none()
                            {
                                this.live_market.install.wizard.theme_conflicts.pop_front();
                                cx.notify();
                            }
                        })),
                    )
                    .when(conflict.can_replace, |r| {
                        r.child(
                            button_base(
                                "market-add-theme-replace-confirm",
                                if replacing {
                                    t.tr("Replacing…", "替换中…")
                                } else {
                                    t.tr("Replace theme", "替换主题")
                                },
                                Some("RefreshIcon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(replacing, |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_wizard_theme_replace(cx);
                            })),
                        )
                    }),
            );

        div()
            .id("market-add-theme-replace-backdrop")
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
                if this
                    .live_market
                    .install
                    .wizard
                    .theme_replace_pending
                    .is_none()
                {
                    this.live_market.install.wizard.theme_conflicts.pop_front();
                    cx.notify();
                }
            }))
            .child(
                card.id("market-add-theme-replace-card")
                    .shadow(float_shadow(t))
                    .border_color(t.c("border-default"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation()),
            )
    }

    pub(super) fn render_smart_add_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let Some(tab) = self.live_market.install.wizard.tab else {
            let conflict = self
                .live_market
                .install
                .wizard
                .theme_conflicts
                .front()
                .cloned()?;
            return Some(self.render_theme_replace_conflict_modal(conflict, window, cx));
        };
        let t = self.theme;
        let narrow = window.viewport_size().width <= px(760.);
        let busy = self.live_market.install.wizard.is_busy();
        let scanning = self.live_market.install.wizard.inspect_pending.is_some();
        let picking = self.live_market.install.wizard.picking_path;
        let scroll = self.live_market.install.wizard.scroll.clone();

        let github_input =
            (tab == SmartAddTab::Github).then(|| self.ensure_wizard_github_input(window, cx));
        let local_input =
            (tab == SmartAddTab::Local).then(|| self.ensure_wizard_local_input(window, cx));
        let mcp_input = (tab == SmartAddTab::Mcp).then(|| self.ensure_wizard_mcp_input(window, cx));

        let header = col()
            .w_full()
            .gap(px(10.))
            .pb(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(text_medium(t.tr("Add extension", "添加扩展")))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Add extension", "添加扩展")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Auto-detects plugins, skills, MCP bundles (.mcpb), themes, workflows, and avatar packs.",
                                        "自动识别插件、技能、MCP 工具包 (.mcpb)、主题、工作流与头像包，并路由到对应安装流程。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            "market-add-close-x",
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
                    ),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button_base(
                            "market-add-tab-github",
                            t.tr("GitHub / Link", "GitHub / 链接"),
                            Some("Link01Icon"),
                            if tab == SmartAddTab::Github {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Ghost
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.live_market.install.is_busy() {
                                this.open_market_add_github(None, window, cx);
                            }
                        })),
                    )
                    .child(
                        button_base(
                            "market-add-tab-local",
                            t.tr("Local folder / .zip", "本地目录 / 文件"),
                            Some("Folder01Icon"),
                            if tab == SmartAddTab::Local {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Ghost
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.live_market.install.is_busy() {
                                this.open_market_add_local(None, window, cx);
                            }
                        })),
                    )
                    .child(
                        button_base(
                            "market-add-tab-mcp",
                            t.tr("MCP Server", "MCP 服务器"),
                            Some("PlugSocketIcon"),
                            if tab == SmartAddTab::Mcp {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Ghost
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.live_market.install.is_busy() {
                                this.open_market_add_mcp(None, window, cx);
                            }
                        })),
                    )
                    .child(
                        button_base(
                            "market-add-tab-agents",
                            t.tr("Import from agents", "从智能体导入"),
                            Some("UserMultiple02Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.live_market.install.is_busy() {
                                this.open_market_import_agents(cx);
                            }
                        })),
                    ),
            );

        let mut body = col().w_full().gap(px(12.));

        let mcp_text_val = mcp_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();

        if let Some(inp) = github_input {
            let val = inp.read(cx).value().trim().to_owned();
            let can_scan = !val.is_empty() && !busy;
            body = body.child(
                col()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(220.)).child(kettu_input(
                                &inp,
                                Some("Link01Icon"),
                                true,
                                34.,
                                t,
                            )))
                            .child(
                                button_base(
                                    "market-add-gh-scan",
                                    if scanning {
                                        t.tr("Scanning…", "扫描中…")
                                    } else {
                                        t.tr("Scan", "扫描")
                                    },
                                    Some("Search01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!can_scan, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if !val.is_empty() {
                                            this.submit_market_add_github_input(
                                                val.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Supports GitHub repos/subfolders, workflow YAML URLs, Kettu links, or local paths.",
                                "支持 GitHub 仓库/子目录、工作流 YAML 链接、Kettu 市场链接或直接粘贴本地路径。",
                            )),
                    ),
            );
        } else if let Some(inp) = local_input {
            let val = inp.read(cx).value().trim().to_owned();
            let can_scan = !val.is_empty() && !busy && !picking;
            let is_remote = self.is_remote_workspace();
            body = body.child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(220.)).child(kettu_input(
                                &inp,
                                Some("Folder01Icon"),
                                true,
                                34.,
                                t,
                            )))
                            .child(
                                button_base(
                                    "market-add-local-scan",
                                    if scanning {
                                        t.tr("Checking…", "检查中…")
                                    } else {
                                        t.tr("Inspect", "检查")
                                    },
                                    Some("Search01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!can_scan, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !val.is_empty() {
                                            this.request_market_add_inspect_local(val.clone(), cx);
                                        }
                                    },
                                )),
                            ),
                    )
                    .when(!is_remote, |c| {
                        c.child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    button_base(
                                        "market-add-pick-folder",
                                        t.tr("Choose folder…", "选择文件夹…"),
                                        Some("Folder01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy || picking, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.pick_market_add_local_target(false, window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "market-add-pick-file",
                                        t.tr(
                                            "Choose file (.zip / .mcpb / .yaml / .json)…",
                                            "选择文件（.zip / .mcpb / .yaml / .json）…",
                                        ),
                                        Some("File01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy || picking, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.pick_market_add_local_target(true, window, cx);
                                        },
                                    )),
                                ),
                        )
                    }),
            );
        } else if let Some(inp) = mcp_input {
            body = body.child(
                col()
                    .w_full()
                    .gap(px(6.))
                    .child(kettu_input(&inp, Some("PlugSocketIcon"), true, 36., t))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Paste a streamable HTTP/SSE URL, npx/uvx command, or mcpServers JSON snippet to preview and add.",
                                "粘贴 HTTP/SSE 地址、npx/uvx 命令或 mcpServers JSON 片段，解析后可直接预检添加。",
                            )),
                    ),
            );
        }

        if let Some(ref err) = self.live_market.install.wizard.error {
            let msg = match err.as_str() {
                "github_empty" => t.tr(
                    "No installable plugins, skills, themes, workflows, or MCP configs were found in this repository.",
                    "该仓库中未检测到可安装的插件、技能、主题、工作流或 MCP 配置。",
                ),
                "local_empty" => t.tr(
                    "No installable plugin, skill, .mcpb bundle, theme, workflow, or avatar pack found at this path.",
                    "该路径下未检测到可安装的插件、技能、.mcpb 工具包、主题、工作流或头像包。",
                ),
                other => market_error_label(other, t),
            };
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
                            .child(msg),
                    ),
            );
        }

        let mut chosen_count = 0usize;
        if let Some(resp) = self.live_market.install.wizard.result.clone()
            && !resp.items.is_empty()
        {
            let is_local = resp.source_kind == "local";
            let valid_keys: Vec<String> = resp
                .items
                .iter()
                .filter(|item| item.valid)
                .map(|item| item.key.clone())
                .collect();
            chosen_count = valid_keys
                .iter()
                .filter(|k| self.live_market.install.wizard.selected_keys.contains(*k))
                .count();
            let all_selected = !valid_keys.is_empty() && chosen_count == valid_keys.len();
            let selectable = resp.items.len() > 1;

            let short_commit = resp
                .commit
                .as_deref()
                .map(|c| c.chars().take(7).collect::<String>());
            let ref_meta = [resp.ref_name.as_deref(), short_commit.as_deref()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");

            let mut head = row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(if t.zh {
                                    format!("检测到 {} 项内容", resp.items.len())
                                } else {
                                    format!("Found {} item(s)", resp.items.len())
                                }),
                        )
                        .when(!resp.source_label.is_empty(), |r| {
                            r.child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(resp.source_label.clone()),
                            )
                        })
                        .when(!ref_meta.is_empty(), |r| {
                            r.child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(ref_meta),
                            )
                        }),
                );

            if valid_keys.len() > 1 {
                let all_keys = valid_keys.clone();
                head = head.child(
                    button_base(
                        "market-add-toggle-all",
                        if all_selected {
                            t.tr("Deselect all", "取消全选")
                        } else {
                            t.tr("Select all", "全选有效项")
                        },
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let sel = &mut this.live_market.install.wizard.selected_keys;
                        if all_selected {
                            sel.clear();
                        } else {
                            *sel = all_keys.iter().cloned().collect();
                        }
                        cx.notify();
                    })),
                );
            }

            let selected_breakdown = if resp.items.len() > 1 {
                selection_kind_summary(
                    &resp.items,
                    &self.live_market.install.wizard.selected_keys,
                    t,
                )
            } else {
                String::new()
            };

            let mut list = col().w_full().gap(px(6.));
            for (idx, item) in resp.items.iter().enumerate() {
                let checked = item.valid
                    && self
                        .live_market
                        .install
                        .wizard
                        .selected_keys
                        .contains(&item.key);
                let key_clone = item.key.clone();
                let can_toggle = selectable && item.valid;
                let summary_line = item_summary_line(item, is_local, t);
                let leading_visual = if item.kind == "theme"
                    && (item.summary.swatch_bg.is_some() || item.summary.swatch_fg.is_some())
                {
                    let bg_col = item
                        .summary
                        .swatch_bg
                        .as_deref()
                        .and_then(parse_swatch_rgb)
                        .map(rgb)
                        .map(Into::into)
                        .unwrap_or_else(|| t.c("shell-card"));
                    let fg_col = item
                        .summary
                        .swatch_fg
                        .as_deref()
                        .and_then(parse_swatch_rgb)
                        .map(rgb)
                        .map(Into::into)
                        .unwrap_or_else(|| t.c("shell-ink"));
                    div()
                        .size(px(22.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(bg_col)
                        .text_color(fg_col)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("Aa")
                        .into_any_element()
                } else {
                    icon(kind_icon(&item.kind), 15., t.c("shell-ink")).into_any_element()
                };

                let mut row_card = col()
                    .id(SharedString::from(format!("market-add-item-{idx}")))
                    .w_full()
                    .p(px(10.))
                    .gap(px(4.))
                    .rounded(px(9.))
                    .bg(if checked {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if !item.valid {
                        t.c("tone-amber-edge")
                    } else if checked {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .when(can_toggle, |c| {
                        c.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let sel = &mut this.live_market.install.wizard.selected_keys;
                                if !sel.remove(&key_clone) {
                                    sel.insert(key_clone.clone());
                                }
                                cx.notify();
                            }))
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .when(selectable, |r| {
                                        r.child(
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
                                                    b.child(icon(
                                                        "Tick02Icon",
                                                        11.,
                                                        t.c("shell-card"),
                                                    ))
                                                }),
                                        )
                                    })
                                    .child(leading_visual)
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
                                                        kind_badge(item, is_local, t),
                                                        if item.kind == "agent-plugin" {
                                                            PillTone::Info
                                                        } else {
                                                            PillTone::Neutral
                                                        },
                                                    ))
                                                    .when_some(item.version.clone(), |r, ver| {
                                                        r.child(status_pill(
                                                            t,
                                                            format!("v{ver}"),
                                                            PillTone::Neutral,
                                                        ))
                                                    }),
                                            )
                                            .when(!summary_line.is_empty(), |c| {
                                                c.child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .whitespace_normal()
                                                        .text_color(t.c("shell-muted"))
                                                        .child(summary_line),
                                                )
                                            }),
                                    ),
                            )
                            .child(if item.valid {
                                status_pill(t, t.tr("Ready", "可安装"), PillTone::Ok)
                            } else {
                                status_pill(t, t.tr("Invalid", "无效"), PillTone::Warn)
                            }),
                    );

                if !item.valid
                    && let Some(ref prob) = item.problem
                {
                    row_card = row_card.child(
                        row()
                            .gap(px(6.))
                            .pt(px(2.))
                            .child(icon("Alert02Icon", 13., t.c("tone-amber")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(11.5))
                                    .whitespace_normal()
                                    .text_color(t.c("tone-amber"))
                                    .child(prob.clone()),
                            ),
                    );
                }

                list = list.child(row_card);
            }

            body = body
                .child(head)
                .when(!selected_breakdown.is_empty(), |c| {
                    c.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(if t.zh {
                                format!("将安装：{selected_breakdown}")
                            } else {
                                format!("Selected: {selected_breakdown}")
                            }),
                    )
                })
                .child(list);
        }

        let can_submit = match tab {
            SmartAddTab::Mcp => !mcp_text_val.is_empty() && !busy,
            SmartAddTab::Github | SmartAddTab::Local => chosen_count > 0 && !busy,
        };
        let submit_label = match tab {
            SmartAddTab::Mcp => t.tr("Parse & preview", "解析并预检").to_owned(),
            SmartAddTab::Github | SmartAddTab::Local => {
                if chosen_count > 0 {
                    if t.zh {
                        format!("继续（{chosen_count} 项）")
                    } else {
                        format!("Continue ({chosen_count})")
                    }
                } else {
                    t.tr("Select at least one", "请选择至少一项").to_owned()
                }
            }
        };

        let mcp_submit_text = mcp_text_val;
        let footer = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .flex_1()
                    .min_w(px(160.))
                    .gap(px(6.))
                    .child(icon("InformationCircleIcon", 13., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr(
                                "Nothing is written or run until reviewed.",
                                "扫描与预检不会写入磁盘或执行代码。",
                            )),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "market-add-cancel",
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
                            "market-add-continue",
                            submit_label,
                            Some("Download01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!can_submit, |b| b.opacity(0.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if !can_submit {
                                    return;
                                }
                                if tab == SmartAddTab::Mcp {
                                    this.handoff_wizard_mcp_paste(
                                        mcp_submit_text.clone(),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.route_wizard_selected_items(window, cx);
                                }
                            },
                        )),
                    ),
            );

        let card = card_surface(t)
            .w(px(if narrow { 460. } else { 620. }))
            .max_w_full()
            .max_h(px(680.))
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
                            .id("market-add-wizard-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .pr(px(6.))
                            .child(body),
                    )
                    .child(scrollbar("market-add-wizard-scrollbar", &scroll, t)),
            )
            .child(footer);

        Some(
            div()
                .id("market-add-wizard-backdrop")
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
                    card.id("market-add-wizard-card")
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
    fn deserializes_multi_kind_inspect_response_and_disables_invalid() {
        let resp: WireAddInspectResponse = serde_json::from_str(
            r##"{
                "action": "add.inspectLocal",
                "sourceKind": "local",
                "sourceLabel": "~/Downloads/pack.zip",
                "canonicalUrl": null,
                "ref": null,
                "commit": null,
                "items": [
                    {
                        "handle": "additem_0123456789abcdef0123456789abcdef",
                        "key": "skill:my-skill",
                        "kind": "skill",
                        "name": "My Skill",
                        "version": null,
                        "description": "Skill description",
                        "subpath": "my-skill",
                        "localPath": "/tmp/my-skill",
                        "localPathShort": "/tmp/my-skill",
                        "unpackedFromShort": "~/Downloads/pack.zip",
                        "isFile": false,
                        "isMcpb": false,
                        "installName": "my-skill",
                        "valid": true,
                        "problem": null,
                        "summary": {}
                    },
                    {
                        "handle": null,
                        "key": "agent-plugin:broken",
                        "kind": "agent-plugin",
                        "name": "Broken",
                        "version": null,
                        "description": "",
                        "subpath": "broken",
                        "localPath": "/tmp/broken",
                        "isFile": false,
                        "isMcpb": false,
                        "valid": false,
                        "problem": "Missing manifest.json",
                        "summary": {}
                    }
                ]
            }"##,
        )
        .expect("valid add.inspectLocal payload");
        assert_eq!(resp.items.len(), 2);
        assert!(resp.items[0].valid);
        assert!(!resp.items[1].valid);
        assert_eq!(
            resp.items[1].problem.as_deref(),
            Some("Missing manifest.json")
        );
    }

    #[test]
    fn deserializes_theme_install_and_local_mcp_prepare_responses() {
        let installed: WireThemeInstallResponse = serde_json::from_str(
            r##"{"action":"add.installTheme","status":"installed","id":"theme-sunset","name":"Sunset"}"##,
        )
        .expect("valid installed theme");
        assert_eq!(installed.status, "installed");
        assert_eq!(installed.name, "Sunset");

        let conflict: WireThemeInstallResponse = serde_json::from_str(
            r##"{"action":"add.installTheme","status":"conflict","token":"11111111-1111-4111-8111-111111111111","name":"Sunset","installedName":"Sunset","canReplace":true}"##,
        )
        .expect("valid conflict theme");
        assert_eq!(conflict.status, "conflict");
        assert!(conflict.can_replace);
        assert_eq!(
            conflict.token.as_deref(),
            Some("11111111-1111-4111-8111-111111111111")
        );

        let failed: WireThemeInstallResponse = serde_json::from_str(
            r##"{"action":"add.installTheme","status":"failed","name":"Future","issue":"newer-kettu","requiredVersion":"9.0.0"}"##,
        )
        .expect("valid failed theme");
        assert_eq!(failed.issue.as_deref(), Some("newer-kettu"));
        assert_eq!(failed.required_version.as_deref(), Some("9.0.0"));

        let cancelled: WireThemeInstallResponse = serde_json::from_str(
            r##"{"action":"add.installTheme","status":"cancelled","name":"Sunset"}"##,
        )
        .expect("valid cancelled theme");
        assert_eq!(cancelled.status, "cancelled");
        assert_eq!(cancelled.name, "Sunset");

        let mcp: WireLocalMcpPrepareResponse = serde_json::from_str(
            r##"{"action":"add.prepareLocalMcp","name":"Demo Server","pasteText":"https://mcp.demo.test"}"##,
        )
        .expect("valid local mcp prepare");
        assert_eq!(mcp.name, "Demo Server");
        assert_eq!(mcp.paste_text.as_deref(), Some("https://mcp.demo.test"));

        assert_eq!(parse_swatch_rgb("#1e222a"), Some(0x1e222a));
        assert_eq!(parse_swatch_rgb("#abc"), Some(0xaabbcc));
        assert_eq!(parse_swatch_rgb("invalid"), None);
    }
}
