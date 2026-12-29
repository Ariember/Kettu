//! Live Settings > Roles view backed by the real host `roles` service.
//! Never falls back to demo roles when loading, empty, or disconnected.
use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, MouseButton, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, first_group_head, group_head, page_header,
    primary_btn, secondary_btn, select_trigger, status_pill, subpage_header,
};
use crate::{
    Workbench,
    roles_live::{
        DraftValidationError, EFFORT_CHOICES, EditorContext, EditorKind, LiveRole, ROLE_FILE_BYTES,
        RolesViewMode, STARTER_TEMPLATES, build_preview_markdown, is_valid_role_slug,
        roles_error_label, validate_role_draft,
    },
    ui::{Theme, col, icon, row},
};

impl Workbench {
    pub(crate) fn close_catalog_editors(
        &mut self,
        current: Option<super::SectionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.agent_dialog.is_some()
            && (current != Some(super::SectionId::Agents)
                || !self.settings.add_agent_open
                || self.settings.host_scope.is_some()
                || !self.settings.search_text.is_empty()
                || self.settings.subpage.is_some())
        {
            self.close_add_agent(window, cx);
        }
        if self.settings.agent_key.as_ref().is_some_and(|state| {
            current != Some(super::SectionId::Agents) || self.settings.host_scope.is_some()
                || !self.settings.search_text.is_empty()
                || !matches!(&self.settings.subpage, Some(super::SubPage::AgentDetail(agent)) if agent == &state.agent_id)
                || !self.live_settings.agents_overview.as_ref().is_some_and(|overview|
                    overview.agents.iter().any(|agent| agent.id==state.agent_id && agent.api_key_set.is_some()))
        }) {
            self.close_agent_key(window,cx);
        }
        if self.settings.agent_proxy.as_ref().is_some_and(|editor| {
            current != Some(super::SectionId::Agents) || self.settings.host_scope.is_some()
                || !self.settings.search_text.is_empty()
                || match &editor.agent_id {
                    Some(id) => !matches!(&self.settings.subpage, Some(super::SubPage::AgentDetail(agent)) if agent == id),
                    None => self.settings.agent_dialog.is_none(),
                }
        }) {
            self.settings.agent_proxy = None;
        }
        if self.live_settings.agents_extra.google.as_ref().is_some_and(|state| {
            current != Some(super::SectionId::Agents)
                || self.settings.host_scope.is_some()
                || !self.settings.search_text.is_empty()
                || !matches!(&self.settings.subpage, Some(super::SubPage::AgentDetail(agent)) if agent == &state.agent_id)
        }) {
            self.close_google_login(true, window, cx);
        }
        if current != Some(super::SectionId::Memory) {
            self.live_memory.leave_page();
        }
        let page = &mut self.live_settings.agents_extra.controls.page;
        let choosing_models = current == Some(super::SectionId::Providers)
            && self.settings.host_scope.is_none()
            && page.role_provider.is_some();
        if !choosing_models {
            page.role_provider = None;
        }
        if current != Some(super::SectionId::Roles)
            && !choosing_models
            && self.live_roles.title_input.is_some()
        {
            self.live_roles.leave_editor();
        }
        if current != Some(super::SectionId::Agents) {
            let extra = &mut self.live_settings.agents_extra;
            // Conversation shares this picker for thought translation.
            if current != Some(super::SectionId::Conversation) {
                extra.light = Default::default();
            }
            extra.commands = None;
            extra.commands_error = None;
            extra.commands_expanded = false;
        }
        let agent_confirmation = current == Some(super::SectionId::Agents)
            && self.live_providers.confirm.as_ref().and_then(crate::providers_live::Mutation::agent_id)
                .is_some_and(|id| matches!(&self.settings.subpage, Some(super::SubPage::AgentDetail(agent)) if agent==id));
        if current != Some(super::SectionId::Providers)
            && (self.live_providers.editor.is_some()
                || self.live_providers.browsing
                || self.live_providers.selected_provider_id.is_some()
                || self.live_providers.inputs.name.is_some()
                || self.live_providers.inputs.search.is_some()
                || (self.live_providers.confirm.is_some() && !agent_confirmation))
        {
            self.clear_provider_secret_input(window, cx);
            if !agent_confirmation {
                self.live_providers.confirm = None;
            }
            self.live_providers.editor = None;
            self.live_providers.browsing = false;
            self.live_providers.preset = None;
            self.live_providers.selected_provider_id = None;
            self.live_providers.inputs = Default::default();
        }
        if current == Some(super::SectionId::Providers)
            && self
                .live_providers
                .confirm
                .as_ref()
                .is_some_and(|m| m.agent_id().is_some())
        {
            self.live_providers.confirm = None;
        }
    }

    pub(crate) fn handle_catalog_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(dialog) = &self.settings.agent_key {
            if !dialog.field.input.read(cx).is_composing() {
                self.close_agent_key(window, cx);
            }
            return true;
        }
        if self.settings.agent_dialog.is_some() && self.settings.open_menu.is_none() {
            if !self.settings.is_composing(window, cx) {
                self.close_add_agent(window, cx);
            }
            return true;
        }
        if matches!(
            self.settings.open_menu,
            Some("menu-light-model" | "menu-thinking-model")
        ) && self.dismiss_model_panel(window, cx)
        {
            return true;
        }
        if let Some(dialog) = &self.live_settings.agents_extra.google {
            if !dialog.input.read(cx).is_composing() {
                self.close_google_login(true, window, cx);
            }
            return true;
        }
        if self.settings.has_settings_overlay_focus(window, cx) {
            return false;
        }
        match self.settings.section {
            super::SectionId::Memory => return self.escape_memory_page(window, cx),
            super::SectionId::Roles if matches!(self.live_roles.mode, RolesViewMode::Editor(_)) => {
                let roles = &self.live_roles;
                if !roles.is_mutating()
                    && ![
                        &roles.title_input,
                        &roles.slug_input,
                        &roles.description_input,
                        &roles.model_input,
                        &roles.skills_input,
                        &roles.mcp_input,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|input| input.read(cx).is_composing())
                    && !roles
                        .instructions_input
                        .as_ref()
                        .is_some_and(|input| input.read(cx).is_composing())
                {
                    self.close_live_role_editor(cx);
                }
            }
            super::SectionId::Agents if self.live_providers.confirm.is_some() => {
                self.cancel_provider_mutation(window, cx);
            }
            super::SectionId::Providers => {
                let inputs = &self.live_providers.inputs;
                if [
                    &inputs.name,
                    &inputs.search,
                    &inputs.secret_key,
                    &inputs.url_anthropic,
                    &inputs.url_chat,
                    &inputs.url_gemini,
                    &inputs.url_responses,
                    &inputs.initial_models,
                    &inputs.model_id,
                    &inputs.model_name,
                    &inputs.model_context,
                ]
                .into_iter()
                .flatten()
                .any(|input| input.read(cx).is_composing())
                {
                    return true;
                }
                if self.live_providers.confirm.is_some() {
                    self.cancel_provider_mutation(window, cx);
                } else if self.live_providers.editor.is_some() || self.live_providers.browsing {
                    self.close_provider_editor(window, cx);
                } else if let Some(selected) = self.live_providers.selected_provider_id.clone() {
                    self.select_live_provider(selected, cx);
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn render_live_roles_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_live_roles_loaded(cx);

        let t = self.theme;
        let narrow = self.settings.narrow_page;

        if self.live.is_some() && !self.services_ready() {
            return col()
                .child(page_header(
                    t,
                    t.setting("sections.roles"),
                    t.setting("pages.roles"),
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
        let loaded = self.live.is_none() || self.live_roles.is_loaded_for(self.active);
        let loading = self.live_roles.is_loading() || (!loaded && self.live_roles.error.is_none());
        let load_error = (!loaded).then(|| self.live_roles.error.clone()).flatten();
        let has_load_error = load_error.is_some();
        let action_error = self.live_roles.action_error.clone();
        let refresh_warning = self.live_roles.refresh_warning.clone();

        let busy = self.live_roles.is_mutating();

        let header_actions = row()
            .gap(px(8.))
            .flex_wrap()
            .flex_shrink_0()
            .when(self.live.is_some() && loaded, |d| {
                d.child(secondary_btn(
                    t,
                    "btn-live-roles-folder",
                    t.setting("roles.actions.openFolder"),
                    Some("Folder01Icon"),
                    cx,
                    |this, _, cx| this.show_role_path(None, cx),
                ))
            })
            .child(
                primary_btn(
                    t,
                    "btn-live-roles-new",
                    t.setting("roles.actions.new"),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| {
                        if !loading && !has_load_error && !busy {
                            this.open_live_role_create(window, cx);
                        }
                    },
                )
                .when(loading || has_load_error || busy, |d| {
                    d.opacity(0.5).cursor_default()
                }),
            );
        let heading = page_header(t, t.setting("sections.roles"), t.setting("pages.roles"))
            .when(narrow, |el| el.pr(px(24.)));
        let header = if narrow {
            col().gap(px(12.)).child(heading).child(header_actions)
        } else {
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().child(heading))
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

        self.read_role_models(false, cx);
        let page = &self.live_settings.agents_extra.controls.page;
        let mut labels = page.role_lines.iter();
        let mut display = |role: &LiveRole| {
            let mut item = role.clone();
            if let Some(Some(line)) = labels.next() {
                item.suggests.model = Some(line.clone());
                item.suggests.effort = None;
            }
            item
        };
        let user_roles: Vec<LiveRole> = self.live_roles.user_roles().map(&mut display).collect();
        let plugin_roles: Vec<LiveRole> = self.live_roles.plugin_roles().map(display).collect();
        let user_count = user_roles.len();
        let plugin_count = plugin_roles.len();

        let state = self.settings.row_state();
        let mut custom_section = state.apply(
            card(t, false).id("roles-custom"),
            "roles-custom",
            t,
            true,
            t.setting("roles.groups.custom"),
        );
        if user_roles.is_empty() {
            let mut buttons = row().flex_wrap().gap(px(8.)).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("roles.custom.templates")),
            );
            for (idx, tpl) in STARTER_TEMPLATES.iter().copied().enumerate() {
                buttons = buttons.child(secondary_btn(
                    t,
                    ("btn-live-role-empty-tpl", idx),
                    t.setting(tpl.title),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| this.open_live_role_template(tpl, window, cx),
                ));
            }
            custom_section = custom_section.child(
                col()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(10.))
                    .child(empty_role_text(t, "roles.custom.empty"))
                    .child(buttons),
            );
        } else {
            for (idx, role) in user_roles.into_iter().enumerate() {
                let agent_label = self.resolve_role_agent_label(&role);
                custom_section = custom_section.child(render_user_role_row(
                    t,
                    idx,
                    role,
                    agent_label,
                    narrow,
                    busy,
                    self.live.is_some(),
                    cx,
                ));
            }
        }
        let mut plugin_section = state.apply(
            card(t, false).id("roles-plugins"),
            "roles-plugins",
            t,
            true,
            t.setting("roles.groups.plugins"),
        );
        if plugin_roles.is_empty() {
            plugin_section = plugin_section.child(
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .child(empty_role_text(t, "roles.plugins.empty")),
            );
        } else {
            for (idx, role) in plugin_roles.into_iter().enumerate() {
                let agent_label = self.resolve_role_agent_label(&role);
                plugin_section = plugin_section.child(render_plugin_role_row(
                    t,
                    idx,
                    role,
                    agent_label,
                    narrow,
                    busy,
                    cx,
                ));
            }
        }
        col()
            .child(header)
            .when(page.role_failed, |el| {
                el.child(notice_banner(
                    t,
                    false,
                    t.setting("agents.models.readFailed"),
                    Some(
                        secondary_btn(
                            t,
                            "retry-role-lines",
                            t.tr("Retry", "重试"),
                            None,
                            cx,
                            |this, _, cx| {
                                this.read_role_models(true, cx);
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                    ),
                ))
            })
            .when_some(action_error, |el, code| {
                el.child(notice_banner(t, true, roles_error_label(&code, t), None))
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
            .child(first_group_head(
                t,
                t.setting("roles.groups.custom"),
                Some(user_count),
                None,
                Some(t.setting("roles.custom.description")),
            ))
            .child(custom_section)
            .child(group_head(
                t,
                t.setting("roles.groups.plugins"),
                Some(plugin_count),
                None,
                Some(t.setting("roles.plugins.description")),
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
        if self.live.is_some() {
            let page = &mut self.live_settings.agents_extra.controls.page;
            let menu_open = self.settings.open_menu == Some("role-model");
            let read_first = menu_open && !page.role_menu_open;
            page.role_menu_open = menu_open;
            if !editor.agent.is_empty() {
                self.read_agent_models(
                    &editor.agent,
                    if read_first { "firstModels" } else { "models" },
                    cx,
                );
            }
        }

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
            (editor.show_validation || editor.slug_touched)
                .then(|| t.setting("roles.editor.slugRequired"))
        } else if !slug_trimmed.as_bytes()[0].is_ascii_alphanumeric() {
            Some(t.setting("roles.editor.slugInvalidStart"))
        } else if !is_valid_role_slug(slug_trimmed) {
            Some(t.setting("roles.editor.slugInvalid"))
        } else if !previous_slug.is_some_and(|s| s.eq_ignore_ascii_case(slug_trimmed))
            && existing_slugs
                .iter()
                .any(|s| s.eq_ignore_ascii_case(slug_trimmed))
        {
            Some(t.setting("roles.editor.slugExists"))
        } else {
            None
        };
        let too_large = preview_bytes > ROLE_FILE_BYTES;
        let saving = self.live_roles.is_saving();

        let busy = self.live_roles.is_mutating();
        let action_error = self.live_roles.action_error.clone();

        let page_title = t.setting(match &editor.kind {
            EditorKind::Edit { .. } => "roles.editor.editTitle",
            EditorKind::Copy { .. } => "roles.editor.copyTitle",
            EditorKind::Create => "roles.editor.newTitle",
        });
        let page_subtitle = match &editor.kind {
            EditorKind::Copy {
                source_plugin: Some(plugin),
            } => t
                .setting("roles.editor.copySubtitle")
                .replace("{{plugin}}", plugin),
            _ => t.setting("roles.editor.subtitle").to_owned(),
        };

        let mut agent_options = vec![(
            String::new(),
            t.setting("roles.editor.followSession").to_owned(),
        )];
        let mut model_options = Vec::new();
        let mut efforts = Vec::new();
        let page = &self.live_settings.agents_extra.controls.page;
        let table = page.models_for(&editor.agent);
        let canonical = table.map_or(draft.model.as_str(), |rows| rows.shown(&draft.model));
        let mut selected = draft.model.as_str();
        let mut use_fallback = true;
        if let Some(live) = self.live.as_ref() {
            let overview = self.live_settings.agents_overview.as_ref();
            if let Some(all) = overview {
                agent_options.extend(
                    all.agents
                        .iter()
                        .filter(|a| !a.disabled && a.harness_id != "fake-agent")
                        .map(|a| (a.id.clone(), a.name.clone())),
                );
            } else {
                agent_options.extend(
                    live.agents()
                        .iter()
                        .filter(|a| a.id != "fake-agent")
                        .map(|a| (a.id.clone(), a.name.clone())),
                );
            }
            let source = overview.and_then(|all| all.agents.iter().find(|a| a.id == editor.agent));
            if let Some(rows) = table {
                model_options.extend(rows.rows.iter().map(|m| (m.id.clone(), m.name.clone())));
                if let Some(row) = rows.rows.iter().find(|row| row.id == canonical) {
                    selected = canonical;
                    use_fallback = !row.no_levels && !row.id.starts_with("kettu-provider:");
                    efforts.extend(row.efforts.iter().map(|m| (m.id.clone(), m.name.clone())));
                } else if draft.model.starts_with("kettu-provider:") {
                    use_fallback = false;
                }
            }
            if use_fallback
                && efforts.is_empty()
                && let Some(agent) = source
            {
                let levels = agent
                    .role_efforts
                    .get(&draft.model)
                    .filter(|_| !draft.model.is_empty())
                    .or_else(|| {
                        agent
                            .role_efforts
                            .get(canonical)
                            .filter(|_| !canonical.is_empty())
                    })
                    .or_else(|| {
                        agent
                            .role_efforts
                            .get("")
                            .filter(|_| !table.is_some_and(|rows| rows.official_disabled))
                    });
                if let Some(levels) = levels {
                    efforts.extend(levels.iter().map(|m| (m.id.clone(), m.name.clone())));
                }
            }
        } else {
            for agent in self.settings.preview_agents.iter().filter(|a| !a.disabled) {
                agent_options.push((agent.id.clone(), agent.name.clone()));
                if agent.id == editor.agent {
                    model_options.extend(
                        super::agents_page::preview_models_for(agent.harness_id)
                            .into_iter()
                            .map(|m| (m.id, m.name)),
                    );
                }
            }
        }
        if use_fallback && efforts.is_empty() {
            efforts.extend(
                EFFORT_CHOICES
                    .iter()
                    .skip(1)
                    .map(|(v, en, zh)| ((*v).to_string(), t.tr(en, zh).to_string())),
            );
        }
        efforts.insert(
            0,
            (
                String::new(),
                t.setting("roles.editor.followModelDefault").to_owned(),
            ),
        );

        let title_input = self.live_roles.title_input.clone();
        let slug_input = self.live_roles.slug_input.clone();
        let description_input = self.live_roles.description_input.clone();
        let model_input = self.live_roles.model_input.clone();
        let skills_input = self.live_roles.skills_input.clone();
        let mcp_input = self.live_roles.mcp_input.clone();
        let instructions_input = self.live_roles.instructions_input.clone();

        let slug_file_name = (!slug_trimmed.is_empty()).then(|| format!("{slug_trimmed}.md"));
        let slug_hint = slug_file_name
            .as_ref()
            .filter(|_| slug_error.is_none())
            .map(|file| {
                t.setting("roles.editor.slugHint")
                    .replace("{{path}}", &format!("marketplace/roles/{file}"))
            });

        let title_field = field_block(
            t,
            t.setting("roles.editor.titleLabel"),
            title_input
                .as_ref()
                .map(|inp| styled_input(t, inp, None, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            None,
            None,
        );
        let slug_field = field_block(
            t,
            t.setting("roles.editor.slugLabel"),
            slug_input
                .as_ref()
                .map(|inp| {
                    styled_input(
                        t,
                        inp,
                        Some(self.settings.code_font()),
                        slug_error.is_some(),
                    )
                    .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element()),
            slug_hint,
            slug_error.map(str::to_owned),
        );
        let name_slug_pair = two_col_or_stack(narrow, title_field, slug_field);

        let desc_field = field_block(
            t,
            t.setting("roles.editor.descriptionLabel"),
            description_input
                .as_ref()
                .map(|inp| styled_input(t, inp, None, false).into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            None,
            None,
        );

        let agent_field = self.role_select(
            "role-agent",
            "roles.editor.agentLabel",
            &editor.agent,
            agent_options,
            cx,
            |this, value, window, cx| {
                if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                    ed.agent = value;
                    ed.effort.clear();
                    if let Some(input) = &this.live_roles.model_input {
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
            },
        );
        let model_field =
            if model_options.is_empty() && table.is_none_or(|data| data.cleared.is_empty()) {
                field_block(
                    t,
                    t.setting("roles.editor.modelLabel"),
                    model_input
                        .as_ref()
                        .map(|inp| styled_input(t, inp, None, false).into_any_element())
                        .unwrap_or_else(|| div().into_any_element()),
                    None,
                    None,
                )
            } else {
                model_options.insert(
                    0,
                    (
                        String::new(),
                        t.setting("roles.editor.followAgentDefault").to_string(),
                    ),
                );
                self.role_select(
                    "role-model",
                    "roles.editor.modelLabel",
                    selected,
                    model_options,
                    cx,
                    |this, value, window, cx| {
                        if let Some(input) = &this.live_roles.model_input {
                            input.update(cx, |s, cx| s.set_value(value, window, cx));
                        }
                    },
                )
            };
        let effort_field = self.role_select(
            "role-effort",
            "roles.editor.effortLabel",
            &editor.effort,
            efforts,
            cx,
            |this, value, _, _| {
                if let RolesViewMode::Editor(ref mut ed) = this.live_roles.mode {
                    ed.effort = value;
                }
            },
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

        let suggests_group =
            if self.live.is_some() && !editor.agent.is_empty() && page.model_error.is_some() {
                let id = editor.agent.clone();
                col().gap(px(6.)).child(suggests_group).child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_color(t.c("danger"))
                                .text_size(px(t.ui - 1.))
                                .child(t.setting("agents.models.readFailed")),
                        )
                        .child(secondary_btn(
                            t,
                            "role-retry-models",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            move |this, _, cx| this.read_agent_models(&id, "firstModels", cx),
                        )),
                )
            } else {
                suggests_group
            };

        let needs_hint = t.setting("roles.editor.needsHint").to_owned();
        let skills_field = field_block(
            t,
            t.setting("roles.editor.skillsLabel"),
            skills_input
                .as_ref()
                .map(|inp| {
                    styled_input(t, inp, Some(self.settings.code_font()), false).into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element()),
            Some(needs_hint.clone()),
            None,
        );
        let mcp_field = field_block(
            t,
            t.setting("roles.editor.mcpLabel"),
            mcp_input
                .as_ref()
                .map(|inp| {
                    styled_input(t, inp, Some(self.settings.code_font()), false).into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element()),
            Some(needs_hint),
            None,
        );
        let needs_pair = two_col_or_stack(narrow, skills_field, mcp_field);

        let used_kib = (preview_bytes as f64) / 1024.0;
        let limit_kib = ROLE_FILE_BYTES / 1024;
        let byte_label = t
            .setting("roles.editor.byteCount")
            .replace("{{used}}", &format!("{used_kib:.1}"))
            .replace("{{limit}}", &limit_kib.to_string());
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
                            .child(t.setting("roles.editor.instructionsLabel")),
                    )
                    .child(
                        div()
                            .font(self.settings.code_font())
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
                .font(self.settings.code_font())
                .text_size(px(self.settings.code_px()))
                .line_height(px(self.settings.code_px() * 1.5))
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
                    t.setting("roles.editor.delete"),
                    false,
                    cx,
                    move |this, window, cx| {
                        if !busy {
                            this.prompt_delete_live_role(
                                del_slug.clone(),
                                del_title.clone(),
                                window,
                                cx,
                            );
                        }
                    },
                ))
            }
            EditorKind::Create | EditorKind::Copy { .. } => None,
        };

        let save_label = if saving {
            t.setting("roles.editor.saving")
        } else {
            t.setting("roles.editor.save")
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
                t.setting("sections.roles"),
                page_title,
                &page_subtitle,
                cx,
                |this, _, cx| this.close_live_role_editor(cx),
            ))
            .child(form_card)
            .child(group_head(
                t,
                t.setting("roles.editor.previewTitle"),
                None,
                slug_file_name
                    .as_deref()
                    .map(|name| code_badge(t, name).into_any_element()),
                None,
            ))
            .child(preview_card)
            .when_some(validation_banner, |el, banner| el.child(banner))
            .when_some(action_error, |el, code| {
                el.child(notice_banner(t, true, roles_error_label(&code, t), None))
            })
            .child(footer)
    }

    fn role_select(
        &self,
        menu: &'static str,
        title: &'static str,
        current: &str,
        mut options: Vec<(String, String)>,
        cx: &mut Context<Self>,
        on_pick: fn(&mut Workbench, String, &mut Window, &mut Context<Workbench>),
    ) -> Div {
        let t = self.theme;
        let index = options
            .iter()
            .position(|(value, _)| value == current)
            .unwrap_or_else(|| {
                options.push((current.to_owned(), current.to_owned()));
                options.len() - 1
            });
        let table = match &self.live_roles.mode {
            RolesViewMode::Editor(ed) if menu == "role-model" => self
                .live_settings
                .agents_extra
                .controls
                .page
                .models_for(&ed.agent),
            _ => None,
        };
        let origin = |row: &crate::settings_live::AgentModelRow| {
            let source = if row.source.is_empty() {
                t.setting("agents.modelProviders.officialDefault")
            } else {
                &row.source
            };
            [source, row.upstream.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let face = table
            .and_then(|rows| rows.rows.iter().find(|row| row.id == current))
            .map_or_else(
                || options[index].1.clone(),
                |row| format!("{} · {}", row.name, origin(row)),
            );
        let body = col()
            .child(select_trigger(t, menu, self.settings.open_menu, None, &face, cx).w_full())
            .when(self.settings.open_menu == Some(menu), |el| {
                let values: Vec<_> = options.iter().map(|(id, _)| id.clone()).collect();
                let mut items = vec![];
                let hints: std::collections::HashMap<_, _> = table
                    .into_iter()
                    .flat_map(|r| r.rows.iter())
                    .map(|row| (row.id.as_str(), origin(row)))
                    .collect();
                for (idx, (id, name)) in options.iter().enumerate() {
                    items.push((
                        idx,
                        name.as_str(),
                        hints.get(id.as_str()).map(String::as_str),
                    ));
                }
                let mut providers = Vec::new();
                if let Some(rows) = table {
                    for provider in &rows.cleared {
                        providers.push(provider.id.clone());
                        items.push((
                            items.len(),
                            &provider.name,
                            Some(t.tr("Choose models", "选择模型")),
                        ));
                    }
                }
                let selectable = values.len();
                el.child(super::controls::inline_select_menu(
                    t,
                    menu,
                    index,
                    &items,
                    cx,
                    move |this, i, window, cx| {
                        if i >= selectable {
                            let id = providers[i - selectable].clone();
                            let page = &mut this.live_settings.agents_extra.controls.page;
                            page.role_provider = Some(id.clone());
                            page.role_menu_open = false;
                            this.live_providers.selected_provider_id = Some(id);
                            this.live_providers.browsing = false;
                            this.settings.open_section(super::SectionId::Providers);
                            this.load_live_providers(cx);
                            cx.notify();
                            return;
                        }
                        on_pick(this, values[i].clone(), window, cx);
                        this.live_roles.action_error = None;
                        cx.notify();
                    },
                ))
            });
        field_block(t, t.setting(title), body.into_any_element(), None, None)
    }

    fn resolve_role_agent_label(&self, role: &LiveRole) -> Option<String> {
        let agent_id = role.suggests.agent.as_deref()?;
        if let Some(agent) = self
            .live_settings
            .agents_overview
            .as_ref()
            .and_then(|all| all.agents.iter().find(|a| a.id == agent_id))
        {
            return Some(agent.name.clone());
        }
        if let Some(live) = self.live.as_ref()
            && let Some(found) = live.agents().iter().find(|a| a.id == agent_id)
        {
            return Some(found.name.clone());
        }
        if self.live.is_none()
            && let Some(agent) = self
                .settings
                .preview_agents
                .iter()
                .find(|a| a.id == agent_id)
        {
            return Some(agent.name.clone());
        }
        Some(agent_id.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn render_user_role_row(
    t: Theme,
    idx: usize,
    role: LiveRole,
    agent_label: Option<String>,
    narrow: bool,
    busy: bool,
    local: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let edit_slug = role.slug.clone();
    let del_slug = role.slug.clone();
    let del_title = role.title.clone();

    let info = render_role_info(t, &role, agent_label.as_deref(), None);
    let show_slug = role.slug.clone();
    let delete_name = t
        .setting("roles.deleteConfirm.title")
        .replace("{{title}}", &role.title);
    let actions =
        row()
            .gap(px(6.))
            .flex_wrap()
            .flex_shrink_0()
            .child(secondary_btn(
                t,
                ("btn-live-role-edit", idx),
                t.setting("roles.actions.edit"),
                Some("PencilEdit02Icon"),
                cx,
                move |this, window, cx| {
                    if !busy {
                        this.open_live_role_edit(&edit_slug, window, cx);
                    }
                },
            ))
            .when(local, |d| {
                d.child(
                    row()
                        .id(("role-reveal", idx))
                        .role(gpui::Role::Button)
                        .aria_label(t.setting("roles.actions.openFolder"))
                        .size(px(28.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .justify_center()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .child(icon("Folder01Icon", 15., t.c("shell-muted")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_role_path(Some(&show_slug), cx)
                        })),
                )
            })
            .child(
                row()
                    .id(("btn-live-role-delete", idx))
                    .role(gpui::Role::Button)
                    .aria_label(delete_name)
                    .size(px(28.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .justify_center()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .child(icon("Delete02Icon", 15., t.c("danger")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !busy {
                            this.prompt_delete_live_role(
                                del_slug.clone(),
                                del_title.clone(),
                                window,
                                cx,
                            );
                        }
                    })),
            );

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
        t.setting("roles.actions.copyAsCustom"),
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
        t.setting("roles.followCurrent").to_string()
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
        let label = t.setting("roles.needsSkills").replace("{{items}}", &joined);
        pills = pills.child(status_pill(t, PillTone::Accent, &label));
    }
    if !role.needs.mcp.is_empty() {
        let joined = role.needs.mcp.join(", ");
        let label = t.setting("roles.needsMcp").replace("{{items}}", &joined);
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

fn empty_role_text(t: Theme, key: &str) -> Div {
    div()
        .text_size(px(t.ui))
        .line_height(px(20.))
        .text_color(t.c("shell-muted"))
        .child(t.setting(key))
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

fn styled_input(
    t: Theme,
    state: &Entity<InputState>,
    mono: Option<gpui::Font>,
    invalid: bool,
) -> Div {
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
        .when_some(mono, |el, font| el.font(font))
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
