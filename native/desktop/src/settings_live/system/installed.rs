//! Marketplace controls backed by the local host. A disabled built-in skill
//! can only be enabled through its capability group while the group is off.
use crate::{
    Page, Workbench,
    catalog::{
        data::TileBrand,
        widgets::{
            BtnSize, BtnVariant, PillTone, button_base, item_tile, status_pill, toggle_switch,
        },
    },
    market_live::{
        LiveBuiltinMcpTool, LiveBuiltinSkill, LiveCommunityItem, LiveDetailTarget, MarketOverview,
        market_error_label,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    Context, Div, FontWeight, MouseButton, PromptButton, PromptLevel, SharedString, Window, div,
    prelude::*, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
struct Skill {
    id: String,
    key: String,
    title: String,
    source: String,
    on: bool,
    version: Option<String>,
    update: Option<String>,
    plugin: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Workflow {
    id: String,
    #[serde(rename = "listingKey")]
    listing_key: Option<String>,
    key: Option<String>,
    title: String,
    on: bool,
    #[serde(default)]
    github: bool,
    version: Option<String>,
    update: Option<String>,
    review: bool,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Inventory {
    skills: Vec<Skill>,
    workflows: Vec<Workflow>,
}

fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
}

impl Inventory {
    pub(super) fn valid(&self) -> bool {
        self.skills.len() <= 500
            && self.skills.iter().all(|s| {
                valid_skill_id(&s.id)
                    && s.key.strip_prefix("skill_").is_some_and(|key| {
                        key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit())
                    })
                    && !s.title.contains(char::is_control)
            })
            && self.workflows.iter().all(|w| {
                !w.id.is_empty()
                    && w.id.len() <= 64
                    && w.id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && !w.title.contains(char::is_control)
                    && w.listing_key.as_deref().is_none_or(|key| {
                        key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit())
                    })
                    && w.key.as_deref().is_none_or(|id| {
                        id.strip_prefix("workflow_").is_some_and(|key| {
                            key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit())
                        })
                    })
            })
    }
}

#[derive(Default)]
pub(crate) struct State {
    pending: Option<u32>,
    pub(crate) group: Option<String>,
}

fn label(t: Theme, title: &str) -> Div {
    div()
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .truncate()
        .child(title.to_owned())
}
fn item_row(t: Theme, index: usize) -> Div {
    row()
        .w_full()
        .px(px(14.))
        .py(px(10.))
        .gap(px(12.))
        .min_h(px(56.))
        .when(index > 0, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
}

impl Workbench {
    fn installed_inventory(&self) -> Option<&Inventory> {
        if self.is_remote_workspace() {
            None
        } else {
            self.live_settings.system.extensions.inventory()
        }
    }
    pub(crate) fn market_library_matches(&self, query: &str) -> (usize, usize) {
        self.installed_inventory().map_or((0, 0), |i| {
            (
                i.skills
                    .iter()
                    .filter(|s| {
                        s.title.to_lowercase().contains(query)
                            || s.id.to_lowercase().contains(query)
                    })
                    .count(),
                i.workflows
                    .iter()
                    .filter(|w| {
                        w.title.to_lowercase().contains(query)
                            || w.id.to_lowercase().contains(query)
                    })
                    .count(),
            )
        })
    }

    pub(crate) fn market_skill_ids(&self) -> std::collections::HashSet<&str> {
        self.installed_inventory()
            .into_iter()
            .flat_map(|i| i.skills.iter().map(|s| s.id.as_str()))
            .collect()
    }

    pub(crate) fn market_listing_installed_id<'a>(
        &'a self,
        item: &'a LiveCommunityItem,
        overview: &'a MarketOverview,
    ) -> Option<&'a str> {
        if let Some(id) = item.installed_id.as_deref().filter(|id| !id.is_empty()) {
            return Some(id);
        }
        let matches = |id: &str| id.strip_prefix("kettu:") == Some(item.id.as_str());
        match item.kind.as_str() {
            "mcp-server" => overview
                .mcp
                .servers
                .iter()
                .find(|s| matches(&s.server_id))
                .map(|s| s.server_id.as_str()),
            "skill" => self
                .installed_inventory()?
                .skills
                .iter()
                .find(|s| matches(&s.id))
                .map(|s| s.id.as_str()),
            "workflow" => {
                use sha2::{Digest, Sha256};
                let inventory = self.installed_inventory()?;
                let listing_key = format!("{:x}", Sha256::digest(item.id.as_bytes()));
                inventory
                    .workflows
                    .iter()
                    .find(|w| w.listing_key.as_ref() == Some(&listing_key))
                    .map(|w| w.id.as_str())
            }
            "plugin" | "agent-plugin" => {
                let origin = format!("@{}/{}", item.handle, item.slug);
                overview
                    .plugins
                    .installed
                    .iter()
                    .find(|p| p.origin.as_deref() == Some(&origin))
                    .map(|p| p.id.as_str())
            }
            _ => None,
        }
    }

    pub(crate) fn installed_skill_count(&self) -> usize {
        self.installed_inventory().map_or(0, |i| i.skills.len())
    }
    pub(crate) fn installed_workflow_count(&self) -> Option<usize> {
        self.installed_inventory().map(|i| i.workflows.len())
    }
    pub(crate) fn can_edit_installed(&self) -> bool {
        self.live.is_some()
            && self.services_ready()
            && self.page == Page::Marketplace
            && self.overlay.is_none()
            && self.live_settings.system.installed.pending.is_none()
            && !self.live_settings.system.extensions.checking()
    }
    fn send_installed_edit(&mut self, mut payload: Value, cx: &mut Context<Self>) {
        if !self.can_edit_installed() {
            return;
        }
        let builtin = matches!(
            payload["operation"].as_str(),
            Some("preset" | "builtin" | "group" | "tool" | "agent")
        );
        let service = if builtin {
            payload["action"] = json!("editBuiltin");
            "market"
        } else {
            payload["action"] = json!("installedItem");
            "settings"
        };
        let token = self.send_service(service, self.active, payload, cx);
        self.live_settings.system.installed.pending = token;
        if token.is_none() {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    pub(crate) fn set_builtin_mcp_preset(&mut self, preset: &'static str, cx: &mut Context<Self>) {
        self.send_installed_edit(json!({"operation":"preset","preset":preset}), cx);
    }

    pub(crate) fn toggle_builtin_mcp_group(
        &mut self,
        group: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_installed_edit(
            json!({"operation":"group","group":group,"enabled":enabled}),
            cx,
        );
    }

    pub(crate) fn toggle_builtin_mcp_tool(
        &mut self,
        group: String,
        name: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_installed_edit(
            json!({"operation":"tool","group":group,"name":name,"enabled":enabled}),
            cx,
        );
    }

    pub(crate) fn toggle_builtin_mcp_agent(
        &mut self,
        agent_id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_installed_edit(
            json!({"operation":"agent","agentId":agent_id,"enabled":enabled}),
            cx,
        );
    }

    fn confirm_installed_edit(
        &mut self,
        title: &str,
        detail: &str,
        mut payload: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_installed() {
            return;
        }
        let t = self.theme;
        let action = t.tr("Update", "更新");
        let prompt = window.prompt(
            PromptLevel::Info,
            title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(action),
            ],
            cx,
        );
        let active = self.active;
        let target = self.live_market.active_detail.clone();
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.active == active && this.live_market.active_detail == target {
                        payload["confirmed"] = json!(true);
                        this.send_installed_edit(payload, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn receive_installed_edit(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.system.installed;
        if state.pending != Some(token) {
            return false;
        }
        state.pending = None;
        self.refresh_installed_items(cx);
        if self.page != Page::Marketplace {
            return true;
        }
        let t = self.theme;
        let feedback = result.as_ref().ok().and_then(|v| {
            match (v["workflow"].as_str(), v["changed"].as_bool()) {
                (Some("current"), Some(false)) => {
                    Some(t.tr("This workflow is up to date.", "此工作流已是最新版本。"))
                }
                (Some("updated"), Some(true)) => Some(t.tr("Workflow updated.", "工作流已更新。")),
                (Some("review"), Some(true)) => Some(t.tr(
                    "Workflow updated. Review and approve the new version before running it.",
                    "工作流已更新，请在运行前审核并批准新版本。",
                )),
                _ => None,
            }
        });
        if let Some(message) = feedback {
            self.notice(message, cx);
        } else if !result.as_ref().is_ok_and(|v| v["changed"] == true) {
            self.notice(
                market_error_label(
                    result
                        .as_ref()
                        .err()
                        .map_or("request_failed", String::as_str),
                    self.theme,
                ),
                cx,
            );
        }
        true
    }

    pub(crate) fn refresh_installed_items(&mut self, cx: &mut Context<Self>) {
        self.live_settings.system.extensions.invalidate();
        self.live_settings.preferences.invalidate_permissions();
        self.live_market.invalidate_installed();
        if self.page == Page::Marketplace && self.overlay.is_none() {
            self.ensure_live_market_loaded(cx);
            if self.live_market.current_space() == crate::catalog::MarketSpace::Installed
                && self.live_market.current_installed_filter()
                    == crate::catalog::InstalledFilter::Builtin
            {
                self.refresh_live_builtin_agents(cx);
            }
            if let Some(
                target @ (LiveDetailTarget::BuiltinKettu | LiveDetailTarget::BuiltinSkill(_)),
            ) = self.live_market.active_detail.clone()
            {
                self.request_live_market_detail(target, cx);
            }
        }
        cx.notify();
    }

    fn installed_switch(
        &self,
        key: String,
        title: String,
        on: bool,
        enabled: bool,
        payload: Value,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let allowed = enabled && self.can_edit_installed();
        toggle_switch(SharedString::from(key), on, self.theme)
            .aria_label(title)
            .aria_toggled(on.into())
            .when(!allowed, |el| {
                el.opacity(0.5).cursor_default().tab_stop(false)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if allowed {
                    this.send_installed_edit(payload.clone(), cx);
                }
            }))
    }

    pub(crate) fn builtin_skill_switch(
        &self,
        skill: &LiveBuiltinSkill,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let mut controls = row().gap(px(8.)).flex_none();
        if skill.disabled_by_group
            && let Some(group) = skill.group.clone()
        {
            controls = controls.child(
                button_base(
                    SharedString::from(format!("open-builtin-group-{}", skill.name)),
                    t.tr("Enable in MCP", "前往 MCP 开启"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_builtin_group(&group, cx);
                })),
            );
        }
        Some(controls.child(self.installed_switch(
            format!("builtin-skill-switch-{}", skill.name),
            skill.title.clone(),
            skill.enabled,
            !skill.disabled_by_group,
            json!({"operation":"builtin","name":skill.name,"enabled":!skill.enabled}),
            cx,
        )))
    }

    pub(crate) fn open_builtin_group(&mut self, group: &str, cx: &mut Context<Self>) {
        self.live_market.active_detail = None;
        self.live_market.space = Some(crate::catalog::MarketSpace::Installed);
        self.live_market.installed_filter = Some(crate::catalog::InstalledFilter::Builtin);
        self.live_market
            .builtin_expanded_groups
            .insert(group.to_owned());
        self.live_settings.system.installed.group = Some(group.to_owned());
        self.ensure_live_builtin_agents_loaded(cx);
        cx.notify();
    }

    pub(crate) fn builtin_group_switch(
        &self,
        group: &str,
        tools: &[&LiveBuiltinMcpTool],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if group == "plugins" || tools.iter().all(|tool| tool.locked) {
            return None;
        }
        let on = tools.iter().any(|tool| !tool.locked && !tool.off);
        Some(row().ml_auto().child(self.installed_switch(
            format!("builtin-group-{group}"),
            group.to_owned(),
            on,
            true,
            json!({"operation":"group","group":group,"enabled":!on}),
            cx,
        )))
    }

    pub(crate) fn builtin_tool_switch(
        &self,
        tool: &LiveBuiltinMcpTool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if tool.locked || tool.group == "plugins" {
            return None;
        }
        Some(self.installed_switch(
            format!("builtin-tool-{}", tool.name),
            tool.name.clone(),
            !tool.off,
            true,
            json!({"operation":"tool","group":tool.group,"name":tool.name,"enabled":tool.off}),
            cx,
        ))
    }

    pub(crate) fn builtin_presets(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut controls = row()
            .flex_wrap()
            .gap(px(8.))
            .child(label(t, t.tr("Presets", "快捷预设")));
        for (id, name) in [
            ("full", t.tr("All on", "全部开启")),
            ("coding", t.tr("Lean coding", "精简编码")),
            ("minimal", t.tr("Minimal", "极简上下文")),
        ] {
            controls = controls.child(
                button_base(
                    SharedString::from(format!("builtin-preset-{id}")),
                    name,
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .when(!self.can_edit_installed(), |el| {
                    el.opacity(0.5).cursor_default()
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_installed_edit(json!({"operation":"preset","preset":id}), cx)
                })),
            );
        }
        controls
    }

    pub(crate) fn managed_skill_rows(&self, query: &str, cx: &mut Context<Self>) -> Option<Div> {
        let group = self.managed_skill_list(query, cx)?;
        let t = self.theme;
        Some(
            col()
                .gap(px(10.))
                .child(label(t, t.tr("Installed skills", "已安装技能")))
                .child(group),
        )
    }

    pub(crate) fn managed_skill_list(&self, query: &str, cx: &mut Context<Self>) -> Option<Div> {
        let rows = self
            .installed_inventory()?
            .skills
            .iter()
            .filter(|item| {
                item.title.to_lowercase().contains(query) || item.id.to_lowercase().contains(query)
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return None;
        }
        let t = self.theme;
        let mut group = col()
            .w_full()
            .p(px(5.))
            .rounded(px(14.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"));
        for (index, item) in rows.into_iter().enumerate() {
            let source = match item.source.as_str() {
                "github" => "GitHub",
                "kettu" => t.tr("Kettu Marketplace", "Kettu 市场"),
                "plugin" => t.tr("Plugin", "插件"),
                "catalog" => t.tr("Skill catalog", "技能目录"),
                _ => t.tr("Local", "本机"),
            };
            let skill_id_row = item.id.clone();
            let skill_id_btn = item.id.clone();
            let mut buttons = row()
                .gap(px(8.))
                .flex_wrap()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if let Some(update) = &item.update {
                let key = item.key.clone();
                let title = item.title.clone();
                let versions = format!("{} → {}", item.version.as_deref().unwrap_or("—"), update);
                buttons = buttons.child(
                    button_base(
                        ("installed-skill-update", index),
                        t.tr("Update", "更新"),
                        None,
                        BtnVariant::Primary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!self.can_edit_installed(), |el| {
                        el.opacity(0.5).cursor_default()
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.confirm_installed_edit(
                            &title,
                            &versions,
                            json!({"operation":"update","key":key}),
                            window,
                            cx,
                        );
                    })),
                );
            }
            if let Some(plugin) = item.plugin.clone() {
                buttons = buttons.child(
                    button_base(
                        ("skill-plugin", index),
                        t.tr("View plugin", "查看插件"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(plugin.clone()),
                            cx,
                        )
                    })),
                );
            }
            buttons = buttons.child(
                button_base(
                    ("installed-skill-manage", index),
                    t.tr("Manage", "管理"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.show_market_skills(window, cx);
                    this.open_market_skill_installed(skill_id_btn.clone(), window, cx);
                })),
            );
            let desc = item
                .version
                .as_ref()
                .map_or_else(|| source.to_owned(), |v| format!("{source} · {v}"));
            let toggle = self.installed_switch(
                format!("managed-skill-{}", item.key),
                item.title.clone(),
                item.on,
                true,
                json!({"operation":"enable","key":item.key,"enabled":!item.on}),
                cx,
            );
            group = group.child(
                item_row(t, index)
                    .id(("installed-skill", index))
                    .role(gpui::Role::Button)
                    .aria_label(item.title.clone())
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|style| style.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_market_skills(window, cx);
                        this.open_market_skill_installed(skill_id_row.clone(), window, cx);
                    }))
                    .child(item_tile(TileBrand::ReviewViolet, false, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(label(t, &item.title))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .truncate()
                                    .child(desc),
                            ),
                    )
                    .child(buttons)
                    .child(toggle)
                    .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
            );
        }
        Some(group)
    }
    fn workflow_update_control(
        &self,
        item: &Workflow,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let key = item.key.clone()?;
        let t = self.theme;
        let (label, detail, variant) = if item.github {
            (
                t.tr("Check for updates", "检查更新").to_owned(),
                t.tr(
                    "Check the saved GitHub source and replace this workflow if it changed? You must approve changed contents before running it.",
                    "检查保存的 GitHub 来源，有变更时替换此工作流？变更后的内容须重新批准才能运行。",
                ).to_owned(),
                BtnVariant::Secondary,
            )
        } else {
            let update = item.update.as_deref()?;
            let version = item.version.as_deref()?;
            if !self.settings.use_kettu_cloud {
                return None;
            }
            let detail = t.tr(
                "Replace the installed workflow? You must approve changed contents before running it.",
                "替换已安装的工作流？变更后的内容须重新批准才能运行。",
            );
            (
                format!("{} {update}", t.tr("Update", "更新")),
                format!("{version} → {update}\n\n{detail}"),
                BtnVariant::Primary,
            )
        };
        let title = item.title.clone();
        Some(
            button_base(
                ("installed-workflow-update", index),
                label,
                None,
                variant,
                BtnSize::Xs,
                t,
            )
            .when(!self.can_edit_installed(), |el| {
                el.opacity(0.5).cursor_default()
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.confirm_installed_edit(
                    &title,
                    &detail,
                    json!({"operation":"workflowUpdate","key":key}),
                    window,
                    cx,
                );
            })),
        )
    }

    pub(crate) fn managed_workflow_rows(&self, query: &str, cx: &mut Context<Self>) -> Option<Div> {
        let items = self
            .installed_inventory()?
            .workflows
            .iter()
            .filter(|w| {
                w.title.to_lowercase().contains(query) || w.id.to_lowercase().contains(query)
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            return None;
        }
        let t = self.theme;
        let mut list = col()
            .w_full()
            .p(px(5.))
            .rounded(px(14.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"));
        for (index, item) in items.into_iter().enumerate() {
            let id = item.id.clone();
            let mut line = item_row(t, index)
                .id(("installed-workflow", index))
                .role(gpui::Role::Button)
                .aria_label(item.title.clone())
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|style| style.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_workflows(window, cx);
                    this.select_live_workflow(id.clone(), cx);
                }))
                .child(item_tile(TileBrand::WorkflowTeal, false, t))
                .child(label(t, &item.title).flex_1().min_w_0());
            if item.review {
                line = line.child(status_pill(
                    t,
                    t.tr("Needs review", "需要审核"),
                    PillTone::Warn,
                ));
            }
            if let Some(key) = &item.key {
                if let Some(action) = self.workflow_update_control(item, index, cx) {
                    line = line.child(action);
                }
                line = line.child(self.installed_switch(
                    format!("managed-workflow-{}", item.id),
                    item.title.clone(),
                    item.on,
                    true,
                    json!({"operation":"workflowEnable","key":key,"enabled":!item.on}),
                    cx,
                ));
            } else if !item.on {
                line = line.child(status_pill(t, t.tr("Off", "已关闭"), PillTone::Neutral));
            }
            list = list.child(line.child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))));
        }
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_skill(id: &str, key: &str) -> Value {
        json!({
            "id": id,
            "key": key,
            "title": "Sample Skill",
            "source": "github",
            "on": true,
            "version": "12345678",
            "update": null,
            "plugin": null
        })
    }

    #[test]
    fn inventory_validates_installed_skill_ids_and_keys() {
        let valid_key = format!("skill_{}", "a".repeat(32));
        for id in [
            "anthropics/skills:pdf",
            "github:example/kit/tools/alpha",
            "kettu:abcdefgh23",
            "local:01234567-1234-1234-1234-123456789012",
            "plugin:p0123456789ab:plugin-skill",
        ] {
            let inv: Inventory = serde_json::from_value(json!({
                "skills": [sample_skill(id, &valid_key)],
                "workflows": [],
            }))
            .expect("valid inventory payload");
            assert!(inv.valid(), "expected skill id {id} to pass validation");
        }

        for bad_id in ["", "bad id", "bad\nid", &"x".repeat(201)] {
            let inv: Inventory = serde_json::from_value(json!({
                "skills": [sample_skill(bad_id, &valid_key)],
                "workflows": [],
            }))
            .expect("deserializable inventory payload");
            assert!(
                !inv.valid(),
                "expected invalid skill id {bad_id:?} to fail validation"
            );
        }
    }
}
