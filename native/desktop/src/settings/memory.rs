//! Settings > Memory (live mode): connects to local host `memory.*` service
//! with Global/Project switching, authorized project filtering, search & pagination,
//! detail view, create/edit editor, and explicit confirmations for delete, enable/disable,
//! and move-to-global actions.
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, Textarea};

use crate::{
    Workbench,
    memory_live::{
        MEMORY_BODY_CHARS, MEMORY_DESCRIPTION_CHARS, MEMORY_TITLE_CHARS, MemoryEntry,
        MemoryLayerState, MemoryLayerStatus, MemoryLayerTab, MemoryOverview, MemoryScope,
        MemoryView, SearchMode, error_label, format_memory_timestamp,
    },
    ui::{Theme, col, icon, row},
};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
    inline_select_menu, nav_row, page_header, primary_btn, secondary_btn, segmented,
    select_trigger, setting_row, status_pill, subpage_header, switch_btn,
};

const PROJECT_MENU_ID: &str = "menu-live-memory-project";

fn layer_state_label(state: MemoryLayerState, t: Theme) -> &'static str {
    match state {
        MemoryLayerState::Ready => t.tr("Ready", "就绪"),
        MemoryLayerState::NeedsSetup => t.tr("Needs setup", "待配置"),
        MemoryLayerState::Disabled => t.tr("Disabled", "已停用"),
        MemoryLayerState::Missing => t.tr("Missing plugin", "插件缺失"),
        MemoryLayerState::Error => t.tr("Unavailable", "不可用"),
    }
}

struct DetailViewArgs {
    scope: MemoryScope,
    entry_id: String,
    entry: Option<MemoryEntry>,
    loading: bool,
    error: Option<String>,
}

fn layer_state_tone(state: MemoryLayerState) -> PillTone {
    match state {
        MemoryLayerState::Ready => PillTone::Success,
        MemoryLayerState::NeedsSetup
        | MemoryLayerState::Disabled
        | MemoryLayerState::Missing
        | MemoryLayerState::Error => PillTone::Warning,
    }
}

fn layer_provider_label(status: &MemoryLayerStatus, t: Theme) -> String {
    if !status.external {
        return t.tr("Built-in Markdown", "内置 Markdown").to_owned();
    }
    if status.overridden {
        if t.zh {
            format!("{}（分层覆盖）", status.backend_name)
        } else {
            format!("{} (override)", status.backend_name)
        }
    } else {
        status.backend_name.clone()
    }
}

fn writer_label(this: &Workbench, entry: &MemoryEntry, t: Theme) -> String {
    let Some(agent_id) = entry.source_agent_id.as_deref() else {
        return t.tr("You", "你").to_owned();
    };
    this.live
        .as_ref()
        .and_then(|live| live.agents().iter().find(|a| a.id == agent_id))
        .map_or_else(|| agent_id.to_owned(), |a| a.name.clone())
}

fn error_banner(t: Theme, message: &str, retry: Option<AnyElement>) -> Div {
    row()
        .mt(px(10.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(10.))
        .rounded(px(9.))
        .bg(t.c("danger-tint"))
        .border_1()
        .border_color(t.c("danger-border"))
        .justify_between()
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(icon("Alert02Icon", 15., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(message.to_owned())),
                ),
        )
        .when_some(retry, |el, btn| el.child(div().flex_shrink_0().child(btn)))
}

fn confirm_banner(
    t: Theme,
    narrow: bool,
    danger: bool,
    title: &str,
    detail: &str,
    actions: Div,
) -> Div {
    let (bg, border, fg) = if danger {
        (t.c("danger-tint"), t.c("danger-border"), t.c("danger"))
    } else {
        (
            t.c("settings-warn-bg"),
            t.c("border-default"),
            t.c("settings-warn-ink"),
        )
    };
    let text = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-text"))
                .child(SharedString::from(detail.to_owned())),
        );

    let container = div()
        .mt(px(10.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border);

    if narrow {
        container.child(col().gap(px(10.)).child(text).child(actions.flex_wrap()))
    } else {
        container.child(
            row()
                .gap(px(14.))
                .justify_between()
                .child(text)
                .child(div().flex_shrink_0().child(actions)),
        )
    }
}

fn degraded_layer_card(t: Theme, status: &MemoryLayerStatus) -> Div {
    let name = &status.backend_name;
    let (title, detail) = match status.state {
        MemoryLayerState::NeedsSetup => (
            if t.zh {
                format!("{name} 尚未完成配置")
            } else {
                format!("{name} needs setup")
            },
            t.tr(
                "Finish configuring this memory provider plugin before reading or writing entries in this layer.",
                "请先完成该记忆提供方插件的配置，再读写此分层的记忆条目。",
            ),
        ),
        MemoryLayerState::Disabled => (
            if t.zh {
                format!("{name} 已停用")
            } else {
                format!("{name} is disabled")
            },
            t.tr(
                "This memory provider plugin is disabled on the local host.",
                "该记忆提供方插件已在本机主机上停用。",
            ),
        ),
        MemoryLayerState::Missing => (
            if t.zh {
                format!("找不到记忆插件 {name}")
            } else {
                format!("Memory plugin {name} is missing")
            },
            t.tr(
                "The configured memory provider plugin is no longer installed on this computer.",
                "已配置的记忆提供方插件未安装在这台电脑上。",
            ),
        ),
        MemoryLayerState::Error | MemoryLayerState::Ready => (
            if t.zh {
                format!("{name} 当前不可用")
            } else {
                format!("{name} is unavailable")
            },
            t.tr(
                "The configured memory provider returned an error and did not fall back silently.",
                "已配置的记忆提供方不可用，系统不会静默回退到本地存储。",
            ),
        ),
    };
    let glyph = if status.state == MemoryLayerState::Missing {
        "PlugSocketIcon"
    } else {
        "Alert02Icon"
    };
    empty_state_card(t, glyph, &title, detail, None)
}

impl Workbench {
    pub(crate) fn render_live_memory_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_live_memory_inputs(window, cx);
        self.ensure_live_memory_loaded(cx);

        let t = self.theme;
        if !self.services_ready() {
            let retry = secondary_btn(
                t,
                "live-memory-reconnect",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, window, cx| {
                    if this.services_ready() {
                        this.refresh_live_memory(cx);
                    } else {
                        this.retry_live(this.active, window, cx);
                    }
                },
            )
            .into_any_element();
            return col()
                .child(page_header(
                    t,
                    t.tr("Memory", "记忆"),
                    t.tr(
                        "What agents remember about you and each project, kept on this computer and shared across agents.",
                        "智能体记下的关于你和各个项目的事，存在这台电脑上，交给每个智能体。",
                    ),
                ))
                .child(empty_state_card(
                    t,
                    "Notebook01Icon",
                    t.tr("Connecting to local host", "正在连接本机主机"),
                    t.tr(
                        "Memory requires a live connection to the local host.",
                        "记忆管理需要连接到本机主机后才能读取真实数据。",
                    ),
                    Some(retry),
                ));
        }

        let Some(overview) = self.live_memory.overview.clone() else {
            return self.render_live_memory_bootstrap(cx);
        };

        match self.live_memory.view.clone() {
            MemoryView::List => self.render_live_memory_list(&overview, cx),
            MemoryView::Detail {
                scope,
                entry_id,
                entry,
                loading,
                error,
            } => self.render_live_memory_detail(
                &overview,
                DetailViewArgs {
                    scope,
                    entry_id,
                    entry,
                    loading,
                    error,
                },
                cx,
            ),
            MemoryView::Editor {
                scope, entry_id, ..
            } => self.render_live_memory_editor(scope, entry_id, cx),
        }
    }

    fn render_live_memory_bootstrap(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let header = page_header(
            t,
            t.tr("Memory", "记忆"),
            t.tr(
                "What agents remember about you and each project, kept on this computer and shared across agents.",
                "智能体记下的关于你和各个项目的事，存在这台电脑上，交给每个智能体。",
            ),
        );
        if let Some(code) = self.live_memory.overview_error.clone() {
            let retry = secondary_btn(
                t,
                "live-memory-overview-retry",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_memory(cx),
            )
            .into_any_element();
            return col().child(header).child(empty_state_card(
                t,
                "Alert02Icon",
                t.tr("Couldn’t load memory", "无法载入记忆"),
                error_label(&code, t),
                Some(retry),
            ));
        }
        col().child(header).child(empty_state_card(
            t,
            "Notebook01Icon",
            t.tr("Loading memory…", "正在载入记忆…"),
            t.tr(
                "Reading global and authorized project memory from this computer.",
                "正在从本机读取全局与已授权项目的记忆概览。",
            ),
            None,
        ))
    }

    fn render_live_memory_list(
        &mut self,
        overview: &MemoryOverview,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let row_state = self.settings.row_state();
        let busy = self.live_memory.mutation_busy();
        let enabled = overview.enabled;
        let active_layer = self.live_memory.active_layer;

        let refresh_btn = secondary_btn(
            t,
            "live-memory-refresh",
            if self.live_memory.overview_loading() {
                t.tr("Refreshing…", "刷新中…")
            } else {
                t.tr("Refresh", "刷新")
            },
            Some("RefreshIcon"),
            cx,
            |this, _, cx| this.refresh_live_memory(cx),
        );

        let mut switch_card = card(t, false).child(setting_row(
            t,
            "memory-live-enabled",
            row_state,
            true,
            t.tr("Use memory", "使用记忆"),
            Some(if enabled {
                t.tr(
                    "Agents receive memory at session start and can propose or write updates.",
                    "开启时，智能体在会话开始时获取记忆，并可写入或提议更新。",
                )
            } else {
                t.tr(
                    "Off: Kettu does not inject memory or expose memory tools to agents.",
                    "已关闭：Kettu 不会向智能体注入记忆或暴露记忆工具。",
                )
            }),
            switch_btn(
                t,
                "sw-live-memory-enabled",
                enabled,
                busy,
                cx,
                move |this, _, cx| {
                    this.live_memory.mutation_error = None;
                    this.live_memory.confirm_toggle_enabled = Some(!enabled);
                    cx.notify();
                },
            ),
        ));

        let global_provider = layer_provider_label(&overview.layers.global, t);
        let project_provider = layer_provider_label(&overview.layers.project, t);
        let provider_desc = if overview.importable > 0 {
            if t.zh {
                format!(
                    "全局：{global_provider} · 项目：{project_provider} · 发现 {} 条可导入条目",
                    overview.importable
                )
            } else {
                format!(
                    "Global: {global_provider} · Project: {project_provider} · {} importable",
                    overview.importable
                )
            }
        } else if t.zh {
            format!("全局：{global_provider} · 项目：{project_provider}")
        } else {
            format!("Global: {global_provider} · Project: {project_provider}")
        };
        let overall_status = match active_layer {
            MemoryLayerTab::Global => &overview.layers.global,
            MemoryLayerTab::Project => &overview.layers.project,
        };
        switch_card = switch_card.child(setting_row(
            t,
            "memory-live-provider",
            row_state,
            false,
            t.tr("Storage backend", "存储后端"),
            Some(&provider_desc),
            status_pill(
                t,
                layer_state_tone(overall_status.state),
                layer_state_label(overall_status.state, t),
            ),
        ));

        let toggle_confirm = self.live_memory.confirm_toggle_enabled.map(|next| {
            let title = if next {
                t.tr("Turn on memory?", "确认开启记忆？")
            } else {
                t.tr("Turn off memory?", "确认关闭记忆？")
            };
            let detail = if next {
                t.tr(
                    "Kettu will share stored global and project memories with agents in new sessions.",
                    "开启后，新会话中的智能体将读取并可更新全局与项目记忆。",
                )
            } else {
                t.tr(
                    "Existing entries stay saved on disk, but agents will stop receiving Kettu memory.",
                    "关闭后已有条目仍保留在本地，但智能体将不再接收 Kettu 记忆。",
                )
            };
            let actions = row()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "cancel-toggle-memory",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.live_memory.confirm_toggle_enabled = None;
                        this.live_memory.mutation_error = None;
                        cx.notify();
                    },
                ))
                .child(if next {
                    primary_btn(
                        t,
                        "confirm-toggle-memory",
                        if busy {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Confirm turn on", "确认开启")
                        },
                        None,
                        cx,
                        move |this, _, cx| this.confirm_set_live_memory_enabled(true, cx),
                    )
                } else {
                    danger_btn(
                        t,
                        "confirm-toggle-memory",
                        if busy {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Confirm turn off", "确认关闭")
                        },
                        true,
                        cx,
                        move |this, _, cx| this.confirm_set_live_memory_enabled(false, cx),
                    )
                });
            confirm_banner(t, narrow, !next, title, detail, actions)
        });

        let overview_err = self.live_memory.overview_error.as_deref().map(|code| {
            error_banner(
                t,
                error_label(code, t),
                Some(
                    secondary_btn(
                        t,
                        "retry-memory-overview-inline",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_live_memory(cx),
                    )
                    .into_any_element(),
                ),
            )
        });

        let mutation_err = self
            .live_memory
            .mutation_error
            .as_deref()
            .map(|code| error_banner(t, error_label(code, t), None));

        // Layer switcher + project picker + add button
        let layer_status = match active_layer {
            MemoryLayerTab::Global => &overview.layers.global,
            MemoryLayerTab::Project => &overview.layers.project,
        };
        let current_scope = self.live_memory.current_scope();

        let layer_switcher = segmented(
            t,
            "live-memory-layer",
            active_layer,
            &[
                (MemoryLayerTab::Global, t.tr("Global", "全局")),
                (MemoryLayerTab::Project, t.tr("Project", "项目")),
            ],
            cx,
            |this, tab, _, cx| this.switch_live_memory_layer(tab, cx),
        );

        let add_btn = (layer_status.is_ready() && layer_status.capabilities.write)
            .then(|| current_scope.clone())
            .flatten()
            .map(|scope_for_add| {
                primary_btn(
                    t,
                    "live-memory-add",
                    t.tr("Add", "新建"),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| {
                        this.open_live_memory_create(scope_for_add.clone(), window, cx);
                    },
                )
                .into_any_element()
            });

        let layer_count = match active_layer {
            MemoryLayerTab::Global => self.live_memory.query_total.or(Some(overview.global_count)),
            MemoryLayerTab::Project => self.live_memory.query_total.or_else(|| {
                self.live_memory
                    .selected_project_info()
                    .and_then(|p| (!p.count_unknown).then_some(p.count))
            }),
        };

        let entries_head_title = match active_layer {
            MemoryLayerTab::Global => t.tr("Global memory", "全局记忆"),
            MemoryLayerTab::Project => t.tr("Project memory", "项目记忆"),
        };

        let mut toolbar = row().flex_wrap().gap(px(8.)).child(layer_switcher);
        if let Some(add) = add_btn {
            toolbar = toolbar.child(add);
        }

        let project_picker_block =
            (active_layer == MemoryLayerTab::Project && !overview.projects.is_empty()).then(|| {
                let selected_idx = self
                    .live_memory
                    .selected_project
                    .as_deref()
                    .and_then(|path| overview.projects.iter().position(|p| p.path == path))
                    .unwrap_or(0);
                let selected_label = overview
                    .projects
                    .get(selected_idx)
                    .map(|p| {
                        if p.count_unknown {
                            p.name.clone()
                        } else if t.zh {
                            format!("{}（{}）", p.name, p.count)
                        } else {
                            format!("{} ({})", p.name, p.count)
                        }
                    })
                    .unwrap_or_default();
                let open_menu = self.settings.open_menu;
                let menu_labels: Vec<(usize, String, Option<String>)> = overview
                    .projects
                    .iter()
                    .enumerate()
                    .map(|(idx, p)| {
                        let hint = if p.count_unknown {
                            None
                        } else if t.zh {
                            Some(format!("{} 条记忆", p.count))
                        } else {
                            Some(format!("{} entries", p.count))
                        };
                        (idx, p.name.clone(), hint)
                    })
                    .collect();
                let menu_refs: Vec<(usize, &str, Option<&str>)> = menu_labels
                    .iter()
                    .map(|(idx, label, hint)| (*idx, label.as_str(), hint.as_deref()))
                    .collect();
                let trigger = select_trigger(
                    t,
                    PROJECT_MENU_ID,
                    open_menu,
                    Some("Folder01Icon"),
                    &selected_label,
                    cx,
                );
                let mut picker_card = card(t, false).child(setting_row(
                    t,
                    "memory-live-project-picker",
                    row_state,
                    true,
                    t.tr("Authorized project", "已授权项目"),
                    Some(t.tr(
                        "Only projects registered in your current workspace can be accessed.",
                        "仅可切换当前工作区已授权的项目。",
                    )),
                    trigger,
                ));
                if open_menu == Some(PROJECT_MENU_ID) {
                    picker_card = picker_card.child(inline_select_menu(
                        t,
                        "menu-live-memory-project-opt",
                        selected_idx,
                        &menu_refs,
                        cx,
                        |this, idx, _, cx| {
                            if let Some(path) = this
                                .live_memory
                                .overview
                                .as_ref()
                                .and_then(|ov| ov.projects.get(idx))
                                .map(|p| p.path.clone())
                            {
                                this.select_live_memory_project(path, cx);
                            }
                        },
                    ));
                }
                picker_card
            });

        let search_bar = (layer_status.is_ready() && current_scope.is_some())
            .then(|| self.render_live_memory_search_bar(layer_status, narrow, cx));

        let list_body = self.render_live_memory_entries_body(overview, layer_status, cx);

        col()
            .child(page_header(
                t,
                t.tr("Memory", "记忆"),
                t.tr(
                    "What agents remember about you and each project, kept on this computer and shared across agents.",
                    "智能体记下的关于你和各个项目的事，存在这台电脑上，交给每个智能体。",
                ),
            ))
            .child(first_group_head(
                t,
                t.tr("Status", "状态"),
                None,
                Some(refresh_btn.into_any_element()),
                None,
            ))
            .child(switch_card)
            .when_some(toggle_confirm, |el, banner| el.child(banner))
            .when_some(overview_err, |el, banner| el.child(banner))
            .when_some(mutation_err, |el, banner| el.child(banner))
            .child(group_head(
                t,
                entries_head_title,
                layer_count,
                Some(toolbar.into_any_element()),
                None,
            ))
            .when_some(project_picker_block, |el, block| el.child(block))
            .when_some(search_bar, |el, bar| el.child(bar))
            .child(list_body)
    }

    fn render_live_memory_search_bar(
        &mut self,
        layer_status: &MemoryLayerStatus,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(search_state) = self
            .live_memory
            .inputs
            .as_ref()
            .map(|inputs| inputs.search.clone())
        else {
            return div();
        };
        let draft_text = search_state.read(cx).value().to_string();
        let has_query = !draft_text.trim().is_empty() || !self.live_memory.search_query.is_empty();
        let semantic = layer_status.capabilities.semantic_search
            || self.live_memory.query_mode == Some(SearchMode::Semantic);

        let input = Input::new(&search_state)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .cleanable(false)
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .prefix(icon("Search01Icon", 14., t.c("shell-faint")));

        let field = row()
            .flex_1()
            .min_w_0()
            .h(px(34.))
            .px(px(6.))
            .gap(px(6.))
            .rounded(px(8.))
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex_1().min_w_0().child(input))
            .when(semantic, |el| {
                el.child(
                    row()
                        .flex_shrink_0()
                        .gap(px(4.))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(999.))
                        .bg(t.c("info-tint"))
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("shell-muted"))
                        .child(icon("SparklesIcon", 11., t.c("control-on")))
                        .child(t.tr("Semantic", "语义")),
                )
            });

        let actions = row()
            .gap(px(6.))
            .flex_shrink_0()
            .child(secondary_btn(
                t,
                "live-memory-search-submit",
                t.tr("Search", "搜索"),
                None,
                cx,
                |this, _, cx| {
                    let query = this
                        .live_memory
                        .inputs
                        .as_ref()
                        .map(|inputs| inputs.search.read(cx).value().to_string())
                        .unwrap_or_default();
                    this.submit_live_memory_search(query, cx);
                },
            ))
            .when(has_query, |el| {
                el.child(ghost_btn(
                    t,
                    "live-memory-search-clear",
                    t.tr("Clear", "清空"),
                    cx,
                    |this, window, cx| this.clear_live_memory_search(window, cx),
                ))
            });

        if narrow {
            col().mt(px(10.)).gap(px(8.)).child(field).child(actions)
        } else {
            row().mt(px(10.)).gap(px(8.)).child(field).child(actions)
        }
    }

    fn render_live_memory_entries_body(
        &mut self,
        overview: &MemoryOverview,
        layer_status: &MemoryLayerStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if layer_status.is_degraded() {
            return degraded_layer_card(t, layer_status);
        }

        if self.live_memory.active_layer == MemoryLayerTab::Project && overview.projects.is_empty()
        {
            return empty_state_card(
                t,
                "Folder01Icon",
                t.tr("No authorized projects yet", "暂无已授权项目"),
                t.tr(
                    "Add a project in the sidebar first to view or store project-scoped memories.",
                    "请先在侧边栏添加项目，再查看或保存项目级记忆。",
                ),
                None,
            );
        }

        let Some(scope) = self.live_memory.current_scope() else {
            return empty_state_card(
                t,
                "Folder01Icon",
                t.tr("Select a project", "请选择项目"),
                t.tr(
                    "Choose an authorized project above to inspect its memory entries.",
                    "请在上方选择一个已授权项目以查看其记忆条目。",
                ),
                None,
            );
        };

        if self.live_memory.query_loading() && !self.live_memory.query_loaded() {
            return empty_state_card(
                t,
                "Notebook01Icon",
                t.tr("Loading entries…", "正在载入记忆条目…"),
                t.tr(
                    "Fetching entries from the local host.",
                    "正在从本机主机读取记忆列表。",
                ),
                None,
            );
        }

        if let Some(code) = self.live_memory.query_error.clone()
            && self.live_memory.query_items.is_empty()
        {
            let retry = secondary_btn(
                t,
                "live-memory-query-retry",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.request_live_memory_query(false, cx),
            )
            .into_any_element();
            return empty_state_card(
                t,
                "Alert02Icon",
                t.tr("Couldn’t load entries", "读取记忆列表失败"),
                error_label(&code, t),
                Some(retry),
            );
        }

        if self.live_memory.query_items.is_empty() {
            let query = self.live_memory.search_query.clone();
            if !query.is_empty() {
                let clear = secondary_btn(
                    t,
                    "live-memory-empty-clear",
                    t.tr("Clear search", "清空搜索"),
                    Some("Cancel01Icon"),
                    cx,
                    |this, window, cx| this.clear_live_memory_search(window, cx),
                )
                .into_any_element();
                let title = if t.zh {
                    format!("没有找到与“{query}”匹配的记忆")
                } else {
                    format!("No memories matching “{query}”")
                };
                return empty_state_card(
                    t,
                    "Search01Icon",
                    &title,
                    t.tr(
                        "Try another keyword or clear the search filter.",
                        "请尝试其他关键词或清空搜索条件。",
                    ),
                    Some(clear),
                );
            }

            let add_action = layer_status.capabilities.write.then(|| {
                let scope_for_add = scope.clone();
                primary_btn(
                    t,
                    "live-memory-empty-add",
                    t.tr("Add memory", "新建记忆"),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| {
                        this.open_live_memory_create(scope_for_add.clone(), window, cx);
                    },
                )
                .into_any_element()
            });
            let (title, detail) = match self.live_memory.active_layer {
                MemoryLayerTab::Global => (
                    t.tr("Nothing in global memory yet", "全局记忆里还没有内容"),
                    t.tr(
                        "Preferences and facts about you apply across projects. Add one manually or let agents propose updates.",
                        "关于你的偏好与事实会跨项目生效。你可以手动新建，或由智能体提议保存。",
                    ),
                ),
                MemoryLayerTab::Project => (
                    t.tr("Nothing in this project’s memory yet", "该项目记忆里还没有内容"),
                    t.tr(
                        "Notes on build commands, architecture, and pitfalls stay scoped to this project.",
                        "关于构建命令、架构和踩坑经验的笔记仅作用于该项目。",
                    ),
                ),
            };
            return empty_state_card(t, "Notebook01Icon", title, detail, add_action);
        }

        let entries = self.live_memory.query_items.clone();
        let mut list_card = card(t, false);
        for (idx, entry) in entries.into_iter().enumerate() {
            let lead_icon = if entry.source_agent_id.is_some() {
                "SparklesIcon"
            } else {
                "UserIcon"
            };
            let lead = icon(lead_icon, 15., t.c("shell-muted")).into_any_element();
            let who = writer_label(self, &entry, t);
            let when = format_memory_timestamp(entry.updated_at, t.zh);
            let meta = if entry.read_only {
                let ro = t.tr("Read-only", "只读");
                if when.is_empty() {
                    format!("{ro} · {who}")
                } else {
                    format!("{ro} · {who} · {when}")
                }
            } else if when.is_empty() {
                who
            } else {
                format!("{who} · {when}")
            };
            let desc = (!entry.description.is_empty()).then_some(entry.description.as_str());
            let title_text = entry.title.clone();
            let scope_for_open = scope.clone();
            let entry_for_open = entry.clone();
            list_card = list_card.child(nav_row(
                t,
                (("live-memory-entry", idx), idx == 0),
                Some(lead),
                (&title_text, desc),
                Some(&meta),
                cx,
                move |this, _, cx| {
                    this.open_live_memory_detail(
                        scope_for_open.clone(),
                        entry_for_open.clone(),
                        cx,
                    );
                },
            ));
        }

        let mut footer = col().child(list_card);
        if let Some(code) = self.live_memory.query_error.clone() {
            let retry = secondary_btn(
                t,
                "live-memory-more-retry",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.request_live_memory_query(true, cx),
            )
            .into_any_element();
            footer = footer.child(error_banner(t, error_label(&code, t), Some(retry)));
        } else if self.live_memory.query_has_more {
            let loading_more = self.live_memory.query_loading_more();
            let loaded = self.live_memory.query_items.len();
            let status_text = match self.live_memory.query_total {
                Some(total) if t.zh => format!("已加载 {loaded} / {total} 条"),
                Some(total) => format!("Showing {loaded} of {total}"),
                None if t.zh => format!("已加载 {loaded} 条"),
                None => format!("Showing {loaded}"),
            };
            footer = footer.child(
                row()
                    .mt(px(10.))
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(status_text)),
                    )
                    .child(secondary_btn(
                        t,
                        "live-memory-load-more",
                        if loading_more {
                            t.tr("Loading more…", "正在加载…")
                        } else {
                            t.tr("Load more", "加载更多")
                        },
                        None,
                        cx,
                        move |this, _, cx| {
                            if !loading_more {
                                this.request_live_memory_query(true, cx);
                            }
                        },
                    )),
            );
        }
        footer
    }

    fn render_live_memory_detail(
        &mut self,
        overview: &MemoryOverview,
        args: DetailViewArgs,
        cx: &mut Context<Self>,
    ) -> Div {
        let DetailViewArgs {
            scope,
            entry_id,
            entry,
            loading,
            error,
        } = args;
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_memory.mutation_busy();

        let scope_label = match &scope {
            MemoryScope::Global => t.tr("Global memory", "全局记忆").to_owned(),
            MemoryScope::Project { project } => {
                self.live_memory.project_name_for(project).to_owned()
            }
        };
        let layer_status = match &scope {
            MemoryScope::Global => &overview.layers.global,
            MemoryScope::Project { .. } => &overview.layers.project,
        };
        let header = subpage_header(
            t,
            "live-memory-detail-back",
            t.tr("Memory", "记忆"),
            entry
                .as_ref()
                .map_or(t.tr("Memory entry", "记忆条目"), |e| e.title.as_str()),
            &scope_label,
            cx,
            |this, _, cx| this.back_to_live_memory_list(cx),
        );

        let Some(entry) = entry else {
            if loading {
                return col().child(header).child(empty_state_card(
                    t,
                    "Notebook01Icon",
                    t.tr("Loading entry…", "正在载入条目…"),
                    t.tr(
                        "Reading memory entry from the local host.",
                        "正在从本机读取记忆详情。",
                    ),
                    None,
                ));
            }
            if let Some(code) = error {
                let scope_retry = scope.clone();
                let id_retry = entry_id.clone();
                let retry = secondary_btn(
                    t,
                    "live-memory-detail-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        this.request_live_memory_get(scope_retry.clone(), id_retry.clone(), cx);
                    },
                )
                .into_any_element();
                return col().child(header).child(empty_state_card(
                    t,
                    "Alert02Icon",
                    t.tr("Couldn’t load entry", "无法读取该记忆条目"),
                    error_label(&code, t),
                    Some(retry),
                ));
            }
            return col().child(header).child(empty_state_card(
                t,
                "Notebook01Icon",
                t.tr("Entry not found", "该记忆条目已不存在"),
                t.tr(
                    "This entry may have been removed or moved on the host.",
                    "该条目可能已在主机端被删除或移动。",
                ),
                None,
            ));
        };

        let can_edit =
            layer_status.is_ready() && layer_status.capabilities.update && !entry.read_only;
        let can_delete =
            layer_status.is_ready() && layer_status.capabilities.delete && !entry.read_only;
        let can_move_to_global = matches!(&scope, MemoryScope::Project { .. })
            && can_delete
            && overview.layers.global.is_ready()
            && overview.layers.global.capabilities.write;

        let mut action_bar = row().flex_wrap().gap(px(8.));
        if let Some(url) = entry.external_url.clone() {
            action_bar = action_bar.child(secondary_btn(
                t,
                "live-memory-open-ext",
                t.tr("Open external", "打开外部链接"),
                Some("ArrowUpRight01Icon"),
                cx,
                move |this, window, cx| this.request_link(&url, window, cx),
            ));
        }
        if can_edit {
            let scope_edit = scope.clone();
            let entry_edit = entry.clone();
            action_bar = action_bar.child(secondary_btn(
                t,
                "live-memory-edit",
                t.tr("Edit", "编辑"),
                Some("Edit02Icon"),
                cx,
                move |this, window, cx| {
                    this.open_live_memory_edit(scope_edit.clone(), entry_edit.clone(), window, cx);
                },
            ));
        }
        if can_move_to_global && let MemoryScope::Project { project } = &scope {
            let project_move = project.clone();
            let id_move = entry.id.clone();
            let title_move = entry.title.clone();
            action_bar = action_bar.child(secondary_btn(
                t,
                "live-memory-move-global",
                t.tr("Move to global", "移至全局"),
                Some("Globe02Icon"),
                cx,
                move |this, _, cx| {
                    this.live_memory.confirm_remove = None;
                    this.live_memory.mutation_error = None;
                    this.live_memory.confirm_move_to_global =
                        Some((project_move.clone(), id_move.clone(), title_move.clone()));
                    cx.notify();
                },
            ));
        }
        if can_delete {
            let scope_del = scope.clone();
            let id_del = entry.id.clone();
            let title_del = entry.title.clone();
            action_bar = action_bar.child(danger_btn(
                t,
                "live-memory-delete",
                t.tr("Delete", "删除"),
                false,
                cx,
                move |this, _, cx| {
                    this.live_memory.confirm_move_to_global = None;
                    this.live_memory.mutation_error = None;
                    this.live_memory.confirm_remove =
                        Some((scope_del.clone(), id_del.clone(), title_del.clone()));
                    cx.notify();
                },
            ));
        }

        let move_confirm = self
            .live_memory
            .confirm_move_to_global
            .as_ref()
            .filter(|(_, cid, _)| cid == &entry.id)
            .map(|(proj, cid, title)| {
                let proj_for_call = proj.clone();
                let id_for_call = cid.clone();
                let ts = entry.updated_at;
                let heading = if t.zh {
                    format!("确认将“{title}”移至全局记忆？")
                } else {
                    format!("Move “{title}” to global memory?")
                };
                let detail = t.tr(
                    "Once moved, this entry will be shared with agents across all projects and removed from this project’s memory.",
                    "移动后，该条目将对所有项目的智能体共享，并从当前项目记忆中移除。",
                );
                let actions = row()
                    .gap(px(8.))
                    .child(ghost_btn(
                        t,
                        "cancel-move-global",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| {
                            this.live_memory.confirm_move_to_global = None;
                            this.live_memory.mutation_error = None;
                            cx.notify();
                        },
                    ))
                    .child(primary_btn(
                        t,
                        "confirm-move-global",
                        if busy {
                            t.tr("Moving…", "移动中…")
                        } else {
                            t.tr("Confirm move", "确认移至全局")
                        },
                        Some("Globe02Icon"),
                        cx,
                        move |this, _, cx| {
                            this.confirm_move_live_memory_to_global(
                                proj_for_call.clone(),
                                id_for_call.clone(),
                                ts,
                                cx,
                            );
                        },
                    ));
                confirm_banner(t, narrow, false, &heading, detail, actions)
            });

        let remove_confirm = self
            .live_memory
            .confirm_remove
            .as_ref()
            .filter(|(cscope, cid, _)| cscope == &scope && cid == &entry.id)
            .map(|(cscope, cid, title)| {
                let scope_for_call = cscope.clone();
                let id_for_call = cid.clone();
                let ts = entry.updated_at;
                let heading = if t.zh {
                    format!("确认删除“{title}”？")
                } else {
                    format!("Delete “{title}”?")
                };
                let detail = t.tr(
                    "This permanently removes the entry from this memory layer.",
                    "删除后该条目将从此记忆层移除，无法直接撤回。",
                );
                let actions = row()
                    .gap(px(8.))
                    .child(ghost_btn(
                        t,
                        "cancel-remove-memory",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| {
                            this.live_memory.confirm_remove = None;
                            this.live_memory.mutation_error = None;
                            cx.notify();
                        },
                    ))
                    .child(danger_btn(
                        t,
                        "confirm-remove-memory",
                        if busy {
                            t.tr("Deleting…", "删除中…")
                        } else {
                            t.tr("Confirm delete", "确认删除")
                        },
                        true,
                        cx,
                        move |this, _, cx| {
                            this.confirm_remove_live_memory(
                                scope_for_call.clone(),
                                id_for_call.clone(),
                                ts,
                                cx,
                            );
                        },
                    ));
                confirm_banner(t, narrow, true, &heading, detail, actions)
            });

        let who = writer_label(self, &entry, t);
        let when = format_memory_timestamp(entry.updated_at, t.zh);
        let updated = entry.updated_at - entry.created_at > 60_000;
        let time_desc = if when.is_empty() {
            who
        } else if updated {
            if t.zh {
                format!("{who} · 更新于 {when}")
            } else {
                format!("{who} · Updated {when}")
            }
        } else if t.zh {
            format!("{who} · 写于 {when}")
        } else {
            format!("{who} · Written {when}")
        };

        let mut tags = row().flex_wrap().gap(px(6.)).child(status_pill(
            t,
            PillTone::Accent,
            &layer_provider_label(layer_status, t),
        ));
        if entry.read_only {
            tags = tags.child(status_pill(t, PillTone::Neutral, t.tr("Read-only", "只读")));
        }
        if loading {
            tags = tags.child(status_pill(
                t,
                PillTone::Neutral,
                t.tr("Syncing…", "同步中…"),
            ));
        }

        let body_block = if entry.body.trim().is_empty() {
            div()
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-faint"))
                .child(t.tr("No details recorded.", "暂无详细正文。"))
        } else {
            div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui))
                .line_height(px(21.))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(entry.body.clone()))
        };

        let detail_card = card(t, true).child(
            col()
                .p(px(16.))
                .gap(px(12.))
                .child(if narrow {
                    col().gap(px(10.)).child(tags).child(action_bar)
                } else {
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .child(tags)
                        .child(action_bar)
                })
                .when(!entry.description.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(20.))
                            .text_color(t.c("shell-text"))
                            .child(SharedString::from(entry.description.clone())),
                    )
                })
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(time_desc)),
                )
                .child(body_block),
        );

        let mutation_err = self
            .live_memory
            .mutation_error
            .as_deref()
            .map(|code| error_banner(t, error_label(code, t), None));
        let detail_err = error
            .as_deref()
            .map(|code| error_banner(t, error_label(code, t), None));

        col()
            .child(header)
            .when_some(move_confirm, |el, banner| el.child(banner))
            .when_some(remove_confirm, |el, banner| el.child(banner))
            .when_some(mutation_err, |el, banner| el.child(banner))
            .when_some(detail_err, |el, banner| el.child(banner))
            .child(detail_card)
    }

    fn render_live_memory_editor(
        &mut self,
        scope: MemoryScope,
        entry_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_memory.mutation_busy();
        let editing = entry_id.is_some();

        let scope_label = match &scope {
            MemoryScope::Global => t.tr("Global memory", "全局记忆").to_owned(),
            MemoryScope::Project { project } => {
                self.live_memory.project_name_for(project).to_owned()
            }
        };
        let header = subpage_header(
            t,
            "live-memory-editor-back",
            t.tr("Memory", "记忆"),
            if editing {
                t.tr("Edit memory", "编辑记忆")
            } else {
                t.tr("New memory", "新建记忆")
            },
            &scope_label,
            cx,
            |this, _, cx| this.back_to_live_memory_list(cx),
        );

        let Some(inputs) = self.live_memory.inputs.as_ref() else {
            return col().child(header);
        };
        let title_state = inputs.title.clone();
        let desc_state = inputs.description.clone();
        let body_state = inputs.body.clone();

        let title_len = self.live_memory.editor_draft.title.chars().count();
        let desc_len = self.live_memory.editor_draft.description.chars().count();
        let body_len = self.live_memory.editor_draft.body.chars().count();

        let title_input = row()
            .h(px(36.))
            .px(px(6.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(&title_state)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .cleanable(false)
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink")),
            );

        let desc_input = row()
            .h(px(36.))
            .px(px(6.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(&desc_state)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .cleanable(false)
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink")),
            );

        let body_input = col()
            .w_full()
            .min_h(px(188.))
            .p(px(4.))
            .rounded(px(9.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Textarea::new(&body_state)
                    .appearance(false)
                    .bordered(false)
                    .h(px(180.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink")),
            );

        let validation_err = self
            .live_memory
            .editor_validation
            .map(|err| error_banner(t, err.label(t), None));
        let mutation_err = self
            .live_memory
            .mutation_error
            .as_deref()
            .map(|code| error_banner(t, error_label(code, t), None));

        let field_head = |label: &str, count: usize, max: usize| {
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(label.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(if count > max {
                            t.c("danger")
                        } else {
                            t.c("shell-faint")
                        })
                        .child(format!("{count} / {max}")),
                )
        };

        let save_label = if busy {
            t.tr("Saving…", "保存中…")
        } else if editing {
            t.tr("Save changes", "保存更改")
        } else {
            t.tr("Add memory", "添加记忆")
        };

        let form_card = card(t, true).child(
            col()
                .p(px(16.))
                .gap(px(14.))
                .child(
                    col()
                        .gap(px(6.))
                        .child(field_head(
                            t.tr("Title", "标题"),
                            title_len,
                            MEMORY_TITLE_CHARS,
                        ))
                        .child(title_input),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(field_head(
                            t.tr("Summary", "摘要"),
                            desc_len,
                            MEMORY_DESCRIPTION_CHARS,
                        ))
                        .child(desc_input),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(field_head(
                            t.tr("Details", "正文"),
                            body_len,
                            MEMORY_BODY_CHARS,
                        ))
                        .child(body_input),
                )
                .child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .child(ghost_btn(
                            t,
                            "live-memory-editor-cancel",
                            t.tr("Cancel", "取消"),
                            cx,
                            |this, _, cx| this.back_to_live_memory_list(cx),
                        ))
                        .child(primary_btn(
                            t,
                            "live-memory-editor-save",
                            save_label,
                            Some("Tick02Icon"),
                            cx,
                            move |this, _, cx| {
                                if !busy {
                                    this.save_live_memory_editor(cx);
                                }
                            },
                        )),
                ),
        );

        col()
            .child(header)
            .when_some(validation_err, |el, banner| el.child(banner))
            .when_some(mutation_err, |el, banner| el.child(banner))
            .child(form_card)
    }
}
