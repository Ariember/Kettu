//! Live Settings > Roles view backed by the real host `roles` service.
//! Never falls back to demo roles when loading, empty, or disconnected.
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, MouseButton, SharedString, Window,
    div, prelude::*, px,
};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
    page_header, primary_btn, secondary_btn, status_pill, subpage_header,
};
use crate::{
    Workbench,
    roles_live::{
        DraftValidationError, EFFORT_CHOICES, EditorContext, EditorKind, LiveRole, ROLE_FILE_BYTES,
        RolePicker, RolesViewMode, STARTER_TEMPLATES, build_preview_markdown, is_valid_role_slug,
        roles_error_label, validate_role_draft,
    },
    ui::{Theme, col, icon, row},
};

impl Workbench {
    pub(crate) fn render_live_roles_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_live_roles_loaded(cx);

        let t = self.theme;
        let narrow = self.settings.narrow_page;

        if self.live.is_none() || !self.services_ready() {
            return col()
                .child(page_header(
                    t,
                    t.tr("Roles", "角色"),
                    t.tr(
                        "Reusable role personas with custom instructions, suggested agent/model defaults, and optional Skills or MCP tools.",
                        "可复用的角色身份配置，包含专属指令、推荐智能体/模型以及可选依赖的 Skills 与 MCP。",
                    ),
                ))
                .child(empty_state_card(
                    t,
                    "UserStar01Icon",
                    t.tr("Local host unavailable", "本机服务未就绪"),
                    t.tr(
                        "Connect to the local host to manage custom roles.",
                        "请先连接本机服务以管理自定义角色。",
                    ),
                    Some(
                        secondary_btn(
                            t,
                            "btn-live-roles-reconnect",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |this, window, cx| {
                                if this.services_ready() {
                                    this.refresh_live_roles(cx);
                                } else {
                                    this.retry_live(this.active, window, cx);
                                }
                            },
                        )
                        .into_any_element(),
                    ),
                ));
        }

        if let RolesViewMode::Editor(editor) = self.live_roles.mode.clone() {
            return self.render_live_role_editor(editor, narrow, window, cx);
        }

        self.render_live_roles_list(narrow, cx)
    }

    fn render_live_roles_list(&mut self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let loaded = self.live_roles.is_loaded_for(self.active);
        let loading = self.live_roles.is_loading() || (!loaded && self.live_roles.error.is_none());
        let load_error = (!loaded).then(|| self.live_roles.error.clone()).flatten();
        let has_load_error = load_error.is_some();
        let action_error = self.live_roles.action_error.clone();
        let refresh_warning = self.live_roles.refresh_warning.clone();
        let confirm_delete = self.live_roles.confirm_delete.clone();
        let deleting = self.live_roles.is_deleting();
        let busy = self.live_roles.is_mutating();

        let header_actions = row()
            .gap(px(8.))
            .flex_wrap()
            .flex_shrink_0()
            .child(secondary_btn(
                t,
                "btn-live-roles-refresh",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_roles(cx),
            ))
            .child(primary_btn(
                t,
                "btn-live-roles-new",
                t.tr("New role", "新建角色"),
                Some("Add01Icon"),
                cx,
                move |this, window, cx| {
                    if !loading && !has_load_error && !busy {
                        this.open_live_role_create(window, cx);
                    }
                },
            ));

        let header = if narrow {
            col()
                .gap(px(12.))
                .child(page_header(
                    t,
                    t.tr("Roles", "角色"),
                    t.tr(
                        "Reusable role personas with custom instructions, suggested agent/model defaults, and optional Skills or MCP tools.",
                        "可复用的角色身份配置，包含专属指令、推荐智能体/模型以及可选依赖的 Skills 与 MCP。",
                    ),
                ))
                .child(header_actions)
        } else {
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(page_header(
                            t,
                            t.tr("Roles", "角色"),
                            t.tr(
                                "Reusable role personas with custom instructions, suggested agent/model defaults, and optional Skills or MCP tools.",
                                "可复用的角色身份配置，包含专属指令、推荐智能体/模型以及可选依赖的 Skills 与 MCP。",
                            ),
                        )),
                )
                .child(header_actions)
        };

        if loading && !loaded {
            return col().child(header).child(
                card(t, true).child(
                    row()
                        .px(px(16.))
                        .py(px(18.))
                        .gap(px(10.))
                        .child(icon("UserStar01Icon", 16., t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Loading roles…", "正在加载角色…")),
                        ),
                ),
            );
        }

        if let Some(err_code) = load_error {
            return col().child(header).child(empty_state_card(
                t,
                "AlertCircleIcon",
                t.tr("Could not load roles", "无法加载角色"),
                roles_error_label(&err_code, t),
                Some(
                    secondary_btn(
                        t,
                        "btn-live-roles-retry",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_live_roles(cx),
                    )
                    .into_any_element(),
                ),
            ));
        }

        let user_roles: Vec<LiveRole> = self.live_roles.user_roles().cloned().collect();
        let plugin_roles: Vec<LiveRole> = self.live_roles.plugin_roles().cloned().collect();
        let user_count = user_roles.len();
        let plugin_count = plugin_roles.len();

        let custom_section: AnyElement = if user_roles.is_empty() {
            let mut tpl_buttons = row().flex_wrap().justify_center().gap(px(8.));
            for (idx, tpl) in STARTER_TEMPLATES.iter().copied().enumerate() {
                tpl_buttons = tpl_buttons.child(secondary_btn(
                    t,
                    ("btn-live-role-empty-tpl", idx),
                    t.tr(tpl.title_en, tpl.title_zh),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| this.open_live_role_template(tpl, window, cx),
                ));
            }
            empty_state_card(
                t,
                "UserStar01Icon",
                t.tr("No custom roles yet", "还没有自定义角色"),
                t.tr(
                    "You haven’t created any custom roles yet. Create one from scratch or start from a template below.",
                    "还没有自定义角色。你可以点击右上角新建，或从下方常用模板快速开始。",
                ),
                Some(tpl_buttons.into_any_element()),
            )
            .into_any_element()
        } else {
            let mut list_card = card(t, false);
            for (idx, role) in user_roles.into_iter().enumerate() {
                let agent_label = self.resolve_role_agent_label(&role);
                list_card = list_card.child(render_user_role_row(
                    t,
                    idx,
                    role,
                    agent_label,
                    narrow,
                    busy,
                    cx,
                ));
            }
            list_card.into_any_element()
        };

        let mut tpl_card = card(t, false);
        for (idx, tpl) in STARTER_TEMPLATES.iter().copied().enumerate() {
            let desc = t.tr(tpl.desc_en, tpl.desc_zh);
            let title = t.tr(tpl.title_en, tpl.title_zh);
            let btn = secondary_btn(
                t,
                ("btn-live-role-tpl", idx),
                t.tr("Use template", "使用模板"),
                Some("Add01Icon"),
                cx,
                move |this, window, cx| {
                    if !busy {
                        this.open_live_role_template(tpl, window, cx);
                    }
                },
            );
            let row_content = if narrow {
                col()
                    .py(px(12.))
                    .px(px(14.))
                    .gap(px(10.))
                    .child(template_text(t, title, desc))
                    .child(row().child(btn))
            } else {
                row()
                    .min_h(px(56.))
                    .py(px(10.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.))
                    .justify_between()
                    .child(template_text(t, title, desc))
                    .child(div().flex_shrink_0().child(btn))
            };
            tpl_card = tpl_card.child(row_content.when(idx > 0, |el| {
                el.border_t(px(0.5)).border_color(t.c("border-subtle"))
            }));
        }

        let plugin_section: AnyElement = if plugin_roles.is_empty() {
            empty_state_card(
                t,
                "PackageIcon",
                t.tr("No plugin roles installed", "当前没有来自已安装插件的角色"),
                t.tr(
                    "Read-only roles bundled by installed Marketplace plugins appear here. Copy any role to customize it locally.",
                    "由已安装的市场插件提供的只读角色将显示在这里。点击「复制为自定义」即可基于它创建可编辑副本。",
                ),
                None,
            )
            .into_any_element()
        } else {
            let mut list_card = card(t, false);
            for (idx, role) in plugin_roles.into_iter().enumerate() {
                let agent_label = self.resolve_role_agent_label(&role);
                list_card = list_card.child(render_plugin_role_row(
                    t,
                    idx,
                    role,
                    agent_label,
                    narrow,
                    busy,
                    cx,
                ));
            }
            list_card.into_any_element()
        };

        col()
            .child(header)
            .when_some(action_error, |el, code| {
                el.child(notice_banner(
                    t,
                    true,
                    roles_error_label(&code, t),
                    None,
                ))
            })
            .when_some(refresh_warning, |el, code| {
                el.child(notice_banner(
                    t,
                    false,
                    roles_error_label(&code, t),
                    Some(
                        secondary_btn(
                            t,
                            "btn-live-roles-refresh-warn",
                            t.tr("Refresh", "刷新"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_roles(cx),
                        )
                        .into_any_element(),
                    ),
                ))
            })
            .when_some(confirm_delete, |el, target| {
                el.child(render_delete_confirm_card(t, &target.title, deleting, narrow, cx))
            })
            .child(first_group_head(
                t,
                t.tr("Custom roles", "自定义角色"),
                Some(user_count),
                None,
                Some(t.tr(
                    "Stored as Markdown files in marketplace/roles/*.md on this host and synced with Cloud Sync.",
                    "以 Markdown 文件保存在本机 marketplace/roles/*.md 中，支持通过云同步在多设备间同步。",
                )),
            ))
            .child(custom_section)
            .child(group_head(
                t,
                t.tr("Starter templates", "常用模板"),
                None,
                None,
                Some(t.tr(
                    "Prefill a new custom role from a ready-made template.",
                    "基于预设模板快速预填并创建新的自定义角色。",
                )),
            ))
            .child(tpl_card)
            .child(group_head(
                t,
                t.tr("Roles from plugins", "来自插件的角色"),
                Some(plugin_count),
                None,
                Some(t.tr(
                    "Read-only roles bundled by installed Marketplace plugins. Copy any role to customize it locally.",
                    "由已安装的市场插件提供的只读角色。点击「复制为自定义」即可基于它创建可编辑副本。",
                )),
            ))
            .child(plugin_section)
    }

    fn render_live_role_editor(
        &mut self,
        editor: EditorContext,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_live_roles_inputs(window, cx);

        let t = self.theme;
        let draft = self.read_live_role_draft(cx);
        let preview = build_preview_markdown(&draft);
        let preview_bytes = preview.len();
        let previous_slug = match &editor.kind {
            EditorKind::Edit { previous_slug } => Some(previous_slug.as_str()),
            EditorKind::Create | EditorKind::Copy { .. } => None,
        };
        let existing_slugs = self.live_roles.user_slugs();
        let validation = validate_role_draft(&draft, previous_slug, &existing_slugs, preview_bytes);
        let slug_trimmed = draft.slug.trim();
        let slug_error = if slug_trimmed.is_empty() {
            editor
                .show_validation
                .then_some(DraftValidationError::SlugRequired)
        } else if !is_valid_role_slug(slug_trimmed) {
            Some(DraftValidationError::SlugInvalid)
        } else if previous_slug != Some(slug_trimmed) && existing_slugs.contains(&slug_trimmed) {
            Some(DraftValidationError::SlugExists)
        } else {
            None
        };
        let too_large = preview_bytes > ROLE_FILE_BYTES;
        let saving = self.live_roles.is_saving();
        let deleting = self.live_roles.is_deleting();
        let busy = self.live_roles.is_mutating();
        let action_error = self.live_roles.action_error.clone();
        let confirm_delete = self.live_roles.confirm_delete.clone();

        let page_title = match &editor.kind {
            EditorKind::Edit { .. } => t.tr("Edit role", "编辑角色"),
            EditorKind::Copy { .. } => t.tr("Copy role as custom", "复制为自定义角色"),
            EditorKind::Create => t.tr("New role", "新建角色"),
        };
        let page_subtitle = match &editor.kind {
            EditorKind::Copy {
                source_plugin: Some(plugin),
            } => {
                if t.zh {
                    format!("已从插件「{plugin}」预填内容，保存后将创建独立的自定义角色。")
                } else {
                    format!(
                        "Prefilled from plugin “{plugin}”. Saving creates an editable custom copy."
                    )
                }
            }
            _ => t
                .tr(
                    "Saved as a Markdown file with YAML frontmatter in marketplace/roles/.",
                    "将以带 YAML frontmatter 的 Markdown 文件保存至 marketplace/roles/。",
                )
                .to_string(),
        };

        let mut agent_options: Vec<(String, String)> = vec![(
            String::new(),
            t.tr("Follow current session", "跟随当前会话").to_string(),
        )];
        if let Some(live) = self.live.as_ref() {
            for agent in live.agents() {
                if agent.id != "fake-agent" {
                    agent_options.push((agent.id.clone(), agent.name.clone()));
                }
            }
        }
        if !editor.agent.is_empty() && !agent_options.iter().any(|(id, _)| id == &editor.agent) {
            agent_options.push((editor.agent.clone(), editor.agent.clone()));
        }
        let current_agent_label = agent_options
            .iter()
            .find(|(id, _)| id == &editor.agent)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| editor.agent.clone());

        let mut effort_options: Vec<(String, String)> = EFFORT_CHOICES
            .iter()
            .map(|(val, en, zh)| ((*val).to_string(), t.tr(en, zh).to_string()))
            .collect();
        if !editor.effort.is_empty() && !effort_options.iter().any(|(v, _)| v == &editor.effort) {
            effort_options.push((editor.effort.clone(), editor.effort.clone()));
        }
        let current_effort_label = effort_options
            .iter()
            .find(|(val, _)| val == &editor.effort)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| editor.effort.clone());

        let title_input = self.live_roles.title_input.clone();
        let slug_input = self.live_roles.slug_input.clone();
        let description_input = self.live_roles.description_input.clone();
        let model_input = self.live_roles.model_input.clone();
        let skills_input = self.live_roles.skills_input.clone();
        let mcp_input = self.live_roles.mcp_input.clone();
        let instructions_input = self.live_roles.instructions_input.clone();

        let slug_file_name = if slug_trimmed.is_empty() {
            "my-role.md".to_string()
        } else {
            format!("{slug_trimmed}.md")
        };
        let slug_hint = if t.zh {
            format!("保存路径：marketplace/roles/{slug_file_name}")
        } else {
            format!("File: marketplace/roles/{slug_file_name}")
        };

        let title_field = field_block(
            t,
            t.tr("Name", "角色名称"),
            title_input
                .as_ref()
                .map(|inp| styled_input(t, inp, false, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            None,
            None,
        );
        let slug_field = field_block(
            t,
            t.tr("Slug", "标识（slug）"),
            slug_input
                .as_ref()
                .map(|inp| styled_input(t, inp, true, slug_error.is_some()).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            if slug_error.is_none() {
                Some(slug_hint)
            } else {
                None
            },
            slug_error.map(|e| e.label(t).to_string()),
        );
        let name_slug_pair = two_col_or_stack(narrow, title_field, slug_field);

        let desc_field = field_block(
            t,
            t.tr("Short description", "简介"),
            description_input
                .as_ref()
                .map(|inp| styled_input(t, inp, false, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            None,
            None,
        );

        let agent_picker_open = editor.open_picker == Some(RolePicker::Agent);
        let agent_field = field_block(
            t,
            t.tr("Suggested agent", "推荐智能体"),
            col()
                .gap(px(6.))
                .child(picker_trigger(
                    t,
                    "btn-live-role-agent-picker",
                    &current_agent_label,
                    agent_picker_open,
                    cx,
                    |this, _, cx| {
                        if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                            ed.open_picker = if ed.open_picker == Some(RolePicker::Agent) {
                                None
                            } else {
                                Some(RolePicker::Agent)
                            };
                            cx.notify();
                        }
                    },
                ))
                .when(agent_picker_open, |el| {
                    el.child(render_string_picker_menu(
                        t,
                        "live-role-agent-opt",
                        &editor.agent,
                        &agent_options,
                        cx,
                        |this, value, cx| {
                            if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                                ed.agent = value;
                                ed.open_picker = None;
                                this.live_roles.action_error = None;
                                cx.notify();
                            }
                        },
                    ))
                })
                .into_any_element(),
            None,
            None,
        );

        let model_field = field_block(
            t,
            t.tr("Suggested model", "推荐模型"),
            model_input
                .as_ref()
                .map(|inp| styled_input(t, inp, false, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            None,
            None,
        );

        let effort_picker_open = editor.open_picker == Some(RolePicker::Effort);
        let effort_field = field_block(
            t,
            t.tr("Reasoning effort", "推荐推理强度"),
            col()
                .gap(px(6.))
                .child(picker_trigger(
                    t,
                    "btn-live-role-effort-picker",
                    &current_effort_label,
                    effort_picker_open,
                    cx,
                    |this, _, cx| {
                        if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                            ed.open_picker = if ed.open_picker == Some(RolePicker::Effort) {
                                None
                            } else {
                                Some(RolePicker::Effort)
                            };
                            cx.notify();
                        }
                    },
                ))
                .when(effort_picker_open, |el| {
                    el.child(render_string_picker_menu(
                        t,
                        "live-role-effort-opt",
                        &editor.effort,
                        &effort_options,
                        cx,
                        |this, value, cx| {
                            if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                                ed.effort = value;
                                ed.open_picker = None;
                                this.live_roles.action_error = None;
                                cx.notify();
                            }
                        },
                    ))
                })
                .into_any_element(),
            None,
            None,
        );

        let suggests_group = if narrow {
            col()
                .gap(px(12.))
                .child(agent_field)
                .child(model_field)
                .child(effort_field)
        } else {
            row()
                .items_start()
                .gap(px(12.))
                .child(agent_field.flex_1().min_w_0())
                .child(model_field.flex_1().min_w_0())
                .child(effort_field.flex_1().min_w_0())
        };

        let needs_hint = t
            .tr(
                "Comma-separated identifiers; verified before starting or switching to this role.",
                "逗号分隔；启用或切换至该角色前会校验依赖是否已安装。",
            )
            .to_string();
        let skills_field = field_block(
            t,
            t.tr("Required skills (optional)", "依赖 Skills（可选）"),
            skills_input
                .as_ref()
                .map(|inp| styled_input(t, inp, true, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            Some(needs_hint.clone()),
            None,
        );
        let mcp_field = field_block(
            t,
            t.tr("Required MCP servers (optional)", "依赖 MCP（可选）"),
            mcp_input
                .as_ref()
                .map(|inp| styled_input(t, inp, true, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            Some(needs_hint),
            None,
        );
        let needs_pair = two_col_or_stack(narrow, skills_field, mcp_field);

        let used_kib = (preview_bytes as f64) / 1024.0;
        let limit_kib = ROLE_FILE_BYTES / 1024;
        let byte_label = format!("{used_kib:.1} / {limit_kib} KiB");
        let instructions_field = col()
            .gap(px(6.))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Role instructions", "角色说明（系统提示词）")),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui - 1.5))
                            .text_color(if too_large {
                                t.c("danger")
                            } else {
                                t.c("shell-muted")
                            })
                            .child(byte_label),
                    ),
            )
            .when_some(instructions_input.as_ref(), |el, area| {
                el.child(styled_textarea(t, area, too_large))
            })
            .when(too_large, |el| {
                el.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(DraftValidationError::TooLarge.label(t)),
                )
            });

        let form_card = card(t, true).child(
            col()
                .p(px(16.))
                .gap(px(14.))
                .child(name_slug_pair)
                .child(desc_field)
                .child(suggests_group)
                .child(needs_pair)
                .child(instructions_field),
        );

        let preview_card = card(t, false).child(
            div()
                .p(px(14.))
                .bg(t.c("bg-code-block"))
                .font_family("JetBrains Mono")
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(if preview.is_empty() {
                    "---".to_string()
                } else {
                    preview
                })),
        );

        let validation_banner = match validation {
            Err(err) if editor.show_validation || matches!(err, DraftValidationError::TooLarge) => {
                Some(notice_banner(t, true, err.label(t), None))
            }
            _ => None,
        };

        let delete_button = match &editor.kind {
            EditorKind::Edit { previous_slug } => {
                let del_slug = previous_slug.clone();
                let del_title = if draft.title.trim().is_empty() {
                    previous_slug.clone()
                } else {
                    draft.title.trim().to_string()
                };
                Some(danger_btn(
                    t,
                    "btn-live-role-editor-delete",
                    t.tr("Delete role", "删除角色"),
                    false,
                    cx,
                    move |this, _, cx| {
                        if !busy {
                            this.prompt_delete_live_role(del_slug.clone(), del_title.clone(), cx);
                        }
                    },
                ))
            }
            EditorKind::Create | EditorKind::Copy { .. } => None,
        };

        let save_label = if saving {
            t.tr("Saving…", "保存中…")
        } else {
            t.tr("Save role", "保存角色")
        };
        let footer_end = row()
            .gap(px(8.))
            .flex_wrap()
            .child(secondary_btn(
                t,
                "btn-live-role-editor-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                move |this, _, cx| {
                    if !busy {
                        this.close_live_role_editor(cx);
                    }
                },
            ))
            .child(primary_btn(
                t,
                "btn-live-role-editor-save",
                save_label,
                None,
                cx,
                move |this, _, cx| {
                    if !busy {
                        this.submit_live_role_editor(cx);
                    }
                },
            ));

        let footer = if narrow {
            col()
                .mt(px(16.))
                .gap(px(10.))
                .child(footer_end)
                .when_some(delete_button, |el, btn| el.child(row().child(btn)))
        } else {
            row()
                .mt(px(16.))
                .justify_between()
                .gap(px(12.))
                .child(div().when_some(delete_button, |el, btn| el.child(btn)))
                .child(footer_end)
        };

        col()
            .child(subpage_header(
                t,
                "btn-live-roles-back",
                t.tr("Roles", "角色"),
                page_title,
                &page_subtitle,
                cx,
                |this, _, cx| this.close_live_role_editor(cx),
            ))
            .when_some(confirm_delete, |el, target| {
                el.child(render_delete_confirm_card(
                    t,
                    &target.title,
                    deleting,
                    narrow,
                    cx,
                ))
            })
            .child(form_card)
            .child(group_head(
                t,
                t.tr(
                    "Markdown frontmatter preview",
                    "Markdown frontmatter 实时预览",
                ),
                None,
                Some(code_badge(t, &slug_file_name).into_any_element()),
                None,
            ))
            .child(preview_card)
            .when_some(validation_banner, |el, banner| el.child(banner))
            .when_some(action_error, |el, code| {
                el.child(notice_banner(t, true, roles_error_label(&code, t), None))
            })
            .child(footer)
    }

    fn resolve_role_agent_label(&self, role: &LiveRole) -> Option<String> {
        let agent_id = role.suggests.agent.as_deref()?;
        if let Some(live) = self.live.as_ref()
            && let Some(found) = live.agents().iter().find(|a| a.id == agent_id)
        {
            return Some(found.name.clone());
        }
        Some(agent_id.to_string())
    }
}

fn render_user_role_row(
    t: Theme,
    idx: usize,
    role: LiveRole,
    agent_label: Option<String>,
    narrow: bool,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let edit_slug = role.slug.clone();
    let del_slug = role.slug.clone();
    let del_title = role.title.clone();

    let info = render_role_info(t, &role, agent_label.as_deref(), None);
    let actions = row()
        .gap(px(6.))
        .flex_wrap()
        .flex_shrink_0()
        .child(secondary_btn(
            t,
            ("btn-live-role-edit", idx),
            t.tr("Edit", "编辑"),
            Some("PencilEdit02Icon"),
            cx,
            move |this, window, cx| {
                if !busy {
                    this.open_live_role_edit(&edit_slug, window, cx);
                }
            },
        ))
        .child(danger_btn(
            t,
            ("btn-live-role-delete", idx),
            t.tr("Delete", "删除"),
            false,
            cx,
            move |this, _, cx| {
                if !busy {
                    this.prompt_delete_live_role(del_slug.clone(), del_title.clone(), cx);
                }
            },
        ));

    let body = if narrow {
        col()
            .py(px(12.))
            .px(px(14.))
            .gap(px(10.))
            .child(info)
            .child(actions)
    } else {
        row()
            .min_h(px(64.))
            .py(px(12.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(12.))
            .justify_between()
            .items_start()
            .child(info)
            .child(actions)
    };

    body.when(idx > 0, |el| {
        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
    })
}

fn render_plugin_role_row(
    t: Theme,
    idx: usize,
    role: LiveRole,
    agent_label: Option<String>,
    narrow: bool,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let copy_ref = role.ref_name.clone();
    let plugin_label = role.origin.plugin_label().map(str::to_string);
    let info = render_role_info(t, &role, agent_label.as_deref(), plugin_label.as_deref());
    let action = secondary_btn(
        t,
        ("btn-live-role-copy", idx),
        t.tr("Copy as custom", "复制为自定义"),
        Some("Copy01Icon"),
        cx,
        move |this, window, cx| {
            if !busy {
                this.open_live_role_copy(&copy_ref, window, cx);
            }
        },
    );

    let body = if narrow {
        col()
            .py(px(12.))
            .px(px(14.))
            .gap(px(10.))
            .child(info)
            .child(row().child(action))
    } else {
        row()
            .min_h(px(64.))
            .py(px(12.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(12.))
            .justify_between()
            .items_start()
            .child(info)
            .child(div().flex_shrink_0().child(action))
    };

    body.when(idx > 0, |el| {
        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
    })
}

fn render_role_info(
    t: Theme,
    role: &LiveRole,
    agent_label: Option<&str>,
    plugin_label: Option<&str>,
) -> Div {
    let mut config_parts = Vec::new();
    if let Some(a) = agent_label.filter(|s| !s.is_empty()) {
        config_parts.push(a);
    }
    if let Some(m) = role.suggests.model.as_deref().filter(|s| !s.is_empty()) {
        config_parts.push(m);
    }
    if let Some(e) = role.suggests.effort.as_deref().filter(|s| !s.is_empty()) {
        config_parts.push(e);
    }
    let config_pill = if config_parts.is_empty() {
        t.tr("Follow current session model", "跟随当前会话模型")
            .to_string()
    } else {
        config_parts.join(" · ")
    };

    let code_label = if role.is_plugin() {
        role.ref_name.as_str()
    } else {
        role.slug.as_str()
    };

    let mut pills = row().flex_wrap().gap(px(6.)).mt(px(4.)).child(status_pill(
        t,
        PillTone::Neutral,
        &config_pill,
    ));

    if !role.needs.skills.is_empty() {
        let joined = role.needs.skills.join(", ");
        let label = if t.zh {
            format!("Skills：{joined}")
        } else {
            format!("Skills: {joined}")
        };
        pills = pills.child(status_pill(t, PillTone::Accent, &label));
    }
    if !role.needs.mcp.is_empty() {
        let joined = role.needs.mcp.join(", ");
        let label = if t.zh {
            format!("MCP：{joined}")
        } else {
            format!("MCP: {joined}")
        };
        pills = pills.child(status_pill(t, PillTone::Accent, &label));
    }

    row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(10.))
        .child(div().mt(px(2.)).flex_shrink_0().child(icon(
            "UserStar01Icon",
            16.,
            t.c("control-on"),
        )))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(role.title.clone())),
                        )
                        .when_some(plugin_label, |el, plugin| {
                            el.child(status_pill(t, PillTone::Neutral, plugin))
                        })
                        .child(code_badge(t, code_label)),
                )
                .when(!role.description.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(role.description.clone())),
                    )
                })
                .child(pills),
        )
}

fn render_delete_confirm_card(
    t: Theme,
    title: &str,
    deleting: bool,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let heading = if t.zh {
        format!("删除角色「{title}」？")
    } else {
        format!("Delete role “{title}”?")
    };
    let desc = t.tr(
        "This removes the Markdown file from this host. Existing sessions already using it keep their current title until switched.",
        "将从本机移除该角色的 Markdown 文件。正在使用此角色的已有会话仍保留当前角色名，直到你手动切换或退出。",
    );
    let actions = row()
        .gap(px(8.))
        .flex_wrap()
        .flex_shrink_0()
        .child(ghost_btn(
            t,
            "btn-live-role-del-cancel",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| this.cancel_delete_live_role(cx),
        ))
        .child(danger_btn(
            t,
            "btn-live-role-del-confirm",
            if deleting {
                t.tr("Deleting…", "删除中…")
            } else {
                t.tr("Delete", "删除")
            },
            true,
            cx,
            move |this, _, cx| {
                if !deleting {
                    this.confirm_delete_live_role(cx);
                }
            },
        ));

    let text = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("danger"))
                .child(SharedString::from(heading)),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(desc),
        );

    let inner = if narrow {
        col().gap(px(10.)).child(text).child(actions)
    } else {
        row()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(text)
            .child(actions)
    };

    div()
        .mt(px(12.))
        .p(px(14.))
        .rounded(px(12.))
        .bg(t.c("danger-tint"))
        .border_1()
        .border_color(t.c("danger-border"))
        .child(inner)
}

fn notice_banner(t: Theme, danger: bool, message: &str, action: Option<AnyElement>) -> Div {
    let (bg, border, fg, glyph) = if danger {
        (
            t.c("danger-tint"),
            t.c("danger-border"),
            t.c("danger"),
            "AlertCircleIcon",
        )
    } else {
        (
            t.c("settings-warn-bg"),
            t.c("border-subtle"),
            t.c("settings-warn-ink"),
            "Alert02Icon",
        )
    };
    row()
        .mt(px(12.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(10.))
        .justify_between()
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(icon(glyph, 15., fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .text_color(fg)
                        .child(SharedString::from(message.to_owned())),
                ),
        )
        .when_some(action, |el, act| el.child(div().flex_shrink_0().child(act)))
}

fn template_text(t: Theme, title: &str, desc: &str) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(desc.to_owned())),
        )
}

fn code_badge(t: Theme, text: &str) -> Div {
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(t.c("bg-subtle"))
        .font_family("JetBrains Mono")
        .text_size(px(t.ui - 1.5))
        .text_color(t.c("shell-muted"))
        .child(SharedString::from(text.to_owned()))
}

fn two_col_or_stack(narrow: bool, first: Div, second: Div) -> Div {
    if narrow {
        col().gap(px(12.)).child(first).child(second)
    } else {
        row()
            .items_start()
            .gap(px(12.))
            .child(first.flex_1().min_w_0())
            .child(second.flex_1().min_w_0())
    }
}

fn field_block(
    t: Theme,
    label: &str,
    control: AnyElement,
    hint: Option<String>,
    error: Option<String>,
) -> Div {
    col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(control)
        .when_some(error, |el, msg| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(msg)),
            )
        })
        .when_some(hint, |el, msg| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(msg)),
            )
        })
}

fn styled_input(t: Theme, state: &Entity<InputState>, mono: bool, invalid: bool) -> Div {
    row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .when(mono, |el| el.font_family("JetBrains Mono"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

fn styled_textarea(t: Theme, state: &Entity<TextareaState>, invalid: bool) -> Div {
    let area = Textarea::new(state)
        .appearance(false)
        .bordered(false)
        .h(px(156.))
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"));
    col()
        .w_full()
        .min_h(px(164.))
        .p(px(6.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(area)
}

fn picker_trigger(
    t: Theme,
    id: &'static str,
    label: &str,
    open: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
        .h(px(34.))
        .w_full()
        .px(px(10.))
        .gap(px(8.))
        .justify_between()
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if open {
            t.c("border-strong")
        } else {
            t.c("border-default")
        })
        .hover(|s| s.border_color(t.c("border-strong")).bg(t.c("shell-hover")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(icon("ArrowDown01Icon", 14., t.c("shell-faint")))
}

fn render_string_picker_menu(
    t: Theme,
    id_prefix: &'static str,
    current: &str,
    options: &[(String, String)],
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, String, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    let mut list = col()
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"));

    for (idx, (val, label)) in options.iter().enumerate() {
        let active = val == current;
        let pick_val = val.clone();
        let item = row()
            .id((id_prefix, idx))
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .aria_selected(active)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                        .spread_radius(px(1.5))
                        .inset(),
                ])
            })
            .cursor_pointer()
            .min_h(px(30.))
            .px(px(8.))
            .py(px(4.))
            .gap(px(8.))
            .rounded(px(6.))
            .justify_between()
            .when(active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| on_pick(this, pick_val.clone(), cx)))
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
                    .child(SharedString::from(label.clone())),
            )
            .child(if active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            });
        list = list.child(item);
    }

    list
}
