use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    App, Bounds, Context, Div, FocusHandle, Focusable, HighlightStyle, Pixels, ScrollHandle,
    StyledText, Window, div, prelude::*, px,
};

use super::{
    ALL_SECTIONS, SearchResults, SectionId,
    catalog::{Candidate, SearchHit, excerpt, highlights},
    controls::{card, first_group_head, group_head, page_header, reveal_control},
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

struct AgentRow<'a> {
    id: &'a str,
    name: &'a str,
    harness: &'a str,
    label: Option<&'a str>,
    email: Option<&'a str>,
    disabled: bool,
    compact: Option<&'static str>,
}

#[derive(Default)]
struct ResultHover {
    active: Cell<Option<usize>>,
    fill: crate::ui::motion::GlideFill,
}

struct ResultRow {
    focus: FocusHandle,
    bounds: Cell<Bounds<Pixels>>,
}

pub(super) struct Navigation {
    rows: Vec<ResultRow>,
    scroll: ScrollHandle,
}

impl Navigation {
    pub(super) fn new(
        epoch: usize,
        count: usize,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<Self> {
        let page = gpui::ElementId::from(("settings-search-focus", epoch));
        let state = window.use_keyed_state((page, count.to_string()), cx, |_, cx| {
            Rc::new(Self {
                scroll: scroll.clone(),
                rows: (0..count)
                    .map(|_| ResultRow {
                        focus: cx.focus_handle().tab_stop(true),
                        bounds: Cell::default(),
                    })
                    .collect(),
            })
        });
        state.read(cx).clone()
    }

    // The text editor dispatches bound actions before raw key events reach the dialog.
    pub(super) fn navigate_from_search(
        &self,
        key: &str,
        this: &Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let Some(field) = &this.settings.search_input else {
            return;
        };
        let input = field.read(cx);
        let focus = input.focus_handle(cx);
        if focus.is_focused(window)
            && !input.is_composing()
            && !this.settings.recording_shortcut()
            && !this.settings.host_picker_open
            && this.settings.open_menu.is_none()
            && self.navigate(key, &focus, window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn navigate(
        &self,
        key: &str,
        input: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let from_input = input.is_focused(window);
        let next = if from_input {
            match key {
                "down" => self.rows.first(),
                "up" => self.rows.last(),
                _ => return false,
            }
        } else {
            let Some(index) = self
                .rows
                .iter()
                .position(|row| row.focus.is_focused(window))
            else {
                return false;
            };
            match key {
                "down" => self.rows.get(index + 1),
                "up" => index.checked_sub(1).and_then(|i| self.rows.get(i)),
                "home" => self.rows.first(),
                "end" => self.rows.last(),
                _ => return false,
            }
        };
        let Some(row) = next else {
            if !from_input {
                input.focus(window, cx);
            }
            return !from_input;
        };
        row.focus.focus(window, cx);
        reveal_control(&self.scroll, row.bounds.get());
        true
    }

    pub(super) fn reveal_focused(&self, window: &Window) {
        if let Some(row) = self.rows.iter().find(|row| row.focus.is_focused(window)) {
            reveal_control(&self.scroll, row.bounds.get());
        }
    }
}

fn highlighted(t: Theme, label: &str, words: &[&str]) -> StyledText {
    let style = HighlightStyle {
        background_color: Some(t.c("mark")),
        ..Default::default()
    };
    StyledText::new(label.to_owned()).with_highlights(
        highlights(label, words)
            .into_iter()
            .map(|range| (range, style)),
    )
}

impl Workbench {
    pub(super) fn search_installed_settings(
        &mut self,
        query: &str,
        results: &mut SearchResults,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || query.trim().is_empty() {
            return;
        }
        self.filter_client_settings(results, cx);
        let lower = query.to_lowercase();
        let terms: Vec<_> = lower.split_whitespace().collect();
        if let Some(scope) = &self.settings.host_scope {
            scope.search(&terms, results, self.theme);
            return;
        }
        self.search_computers(&terms, results, cx);
        self.search_permission_items(&terms, results, cx);
        for (project, entry) in self
            .live_memory
            .search_entries(self.active, self.live.is_some())
        {
            let mut item = Candidate::new(&entry.id, &entry.title, &entry.description);
            item.project = project;
            results.add_item(&terms, "memory.entries", item);
        }
        if self.live.is_some() && self.services_ready() {
            if self.live_settings.agents_overview.is_none()
                && self.live_settings.agents_overview_token.is_none()
                && !self.live_settings.agents_overview_failed
            {
                self.refresh_live_agents_overview(cx);
            }
            // Dynamic results can use a cached snapshot while the sidecar
            // sleeps. Opening the corresponding section requests fresh data.
            if !self.native_host() {
                self.load_live_providers(cx);
                self.ensure_live_roles_loaded(cx);
            }
        }
        if let Some(snapshot) = &self.live_providers.snapshot {
            for item in &snapshot.providers {
                results.add_item(
                    &terms,
                    "providers.list",
                    Candidate::new(
                        &item.id,
                        &item.name,
                        item.host_label.as_deref().unwrap_or_default(),
                    ),
                );
            }
        }
        if self.live_roles.is_loaded_for(self.active) {
            for role in self.live_roles.user_roles() {
                results.add_item(
                    &terms,
                    "agents.user-roles",
                    Candidate::new(&role.slug, &role.title, &role.description),
                );
            }
        }
        let preview;
        let harnesses = if self.live.is_none() {
            self.search_agent_rows(
                &terms,
                results,
                self.settings.preview_agents.iter().map(|a| AgentRow {
                    id: &a.id,
                    name: &a.name,
                    harness: a.harness_name,
                    label: a.account_label,
                    email: a.account_email.filter(|_| a.account_kind != "none"),
                    disabled: a.disabled,
                    compact: Some(if a.harness_id == "antigravity" {
                        "agents.antigravity-auto-compact"
                    } else {
                        "agents.auto-compact"
                    }),
                }),
            );
            preview = super::harnesses::previews(self);
            preview.as_slice()
        } else if let Some(overview) = &self.live_settings.agents_overview {
            self.search_agent_rows(
                &terms,
                results,
                overview.agents.iter().map(|a| AgentRow {
                    id: &a.id,
                    name: &a.name,
                    harness: &a.harness_name,
                    label: a.account_label.as_deref(),
                    email: a
                        .account_email
                        .as_deref()
                        .filter(|_| a.account_kind != "none"),
                    disabled: a.disabled,
                    compact: if a.harness_id == "antigravity" {
                        Some("agents.antigravity-auto-compact")
                    } else {
                        a.takes_auto_compact.then_some("agents.auto-compact")
                    },
                }),
            );
            overview.harnesses.as_slice()
        } else {
            &[]
        };
        if !harnesses.is_empty() {
            results.retain(|hit| hit.key != "harnesses.installed");
        }
        for item in harnesses {
            results.add_item(
                &terms,
                "harnesses.installed",
                Candidate::new(
                    &item.id,
                    &item.name,
                    item.version.as_deref().unwrap_or_default(),
                ),
            );
        }
    }

    fn search_agent_rows<'a>(
        &self,
        terms: &[&str],
        results: &mut SearchResults,
        agents: impl ExactSizeIterator<Item = AgentRow<'a>>,
    ) {
        let empty = agents.len() == 0;
        results.retain(|hit| {
            if empty {
                !matches!(hit.key, "agents.add-agent" | "agents.order")
            } else {
                hit.key != "agents.agents"
            }
        });
        for AgentRow {
            id,
            name,
            harness,
            label,
            email,
            disabled,
            compact,
        } in agents
        {
            let words = format!("{harness} {}", email.unwrap_or_default());
            let agent = Candidate::new(id, name, label.unwrap_or_default()).keywords(&words);
            results.add_item(terms, "agents.agents", agent);
            results.add_agent_details(
                terms,
                &agent,
                !disabled && self.settings.at_limit.is_some(),
                compact,
                self.live.is_some(),
                self.theme.zh,
            );
        }
    }

    fn search_permission_items(
        &mut self,
        terms: &[&str],
        results: &mut SearchResults,
        cx: &mut Context<Self>,
    ) {
        if !self.native_host() {
            self.ensure_permission_search_items(cx);
        }
        for (key, rows) in [
            ("computer-use.allowed-apps", self.allowed_app_search()),
            (
                "computer-use.blocked-apps",
                self.permission_app_search(true),
            ),
            ("project-config.permissions", self.project_consent_search()),
        ] {
            if !rows.is_empty() {
                results.retain(|hit| hit.key != key);
            }
            for (id, name, detail, words) in &rows {
                results.add_item(terms, key, Candidate::new(id, name, detail).keywords(words));
            }
        }
    }

    fn search_computers(
        &mut self,
        terms: &[&str],
        results: &mut SearchResults,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.prepare_hosting_preview();
        } else if !self.native_host()
            && (results.per_section[SectionId::Remote.index()] > 0
                || results.per_section[SectionId::Hosts.index()] > 0)
        {
            self.load_live_hosting(cx);
            if results.per_section[SectionId::Remote.index()] > 0 {
                self.load_live_sharing(cx);
            }
        }
        let t = self.theme;
        let status = self.live_hosts.incoming.snapshot.as_ref();
        let hosts = self.live_hosts.snapshot.as_ref();
        results.retain(|hit| {
            !matches!(hit.section, SectionId::Remote | SectionId::Hosts)
                || match hit.key {
                    "hosts.this-computer" => status.is_none(),
                    "remote.devices" => false,
                    _ => match hit.row_id {
                        "remote-access"
                        | "remote-desktop-row"
                        | "remote-this-computer"
                        | "remote-workspaces"
                        | "remote-self-naming"
                        | "relay-push" => true,
                        "remote-desktop-quality"
                        | "remote-desktop-lock"
                        | "remote-desktop-clipboard"
                        | "remote-desktop-modifiers" => self.remote_desktop_preferences_available(),
                        "remote-account-hosts" => self.account_hosts_visible(),
                        "remote-auto-update-ssh" => {
                            hosts.is_some_and(|s| s.auto_update_ssh_daemons.is_some())
                        }
                        "remote-relay-nodes" => hosts.is_some_and(|s| !s.relay_nodes.is_empty()),
                        id => status.is_some_and(|s| s.has_setting_row(id)),
                    },
                }
        });
        if let Some(status) = status {
            let mut meta = vec![t.setting("hosts.self.label")];
            if status.named
                && !self.sidebar.host_name.is_empty()
                && self.sidebar.host_name != status.name
            {
                meta.push(&self.sidebar.host_name);
            }
            let version = t
                .setting("hosts.version")
                .replace("{{version}}", env!("KETTU_APP_VERSION"));
            meta.push(&version);
            results.add_item(
                terms,
                "hosts.this-computer",
                Candidate::new("self", &status.name, &meta.join(" · ")),
            );
            for device in &status.devices {
                results.add_item(
                    terms,
                    "remote.devices",
                    Candidate::new(&device.id, &device.name, &device.search_label(t)),
                );
            }
        }
        if let Some(hosts) = hosts {
            for host in &hosts.hosts {
                if host.stop_reason != Some(crate::hosts_live::StopReason::OtherAccount) {
                    results.add_item(
                        terms,
                        "hosts.hosts",
                        Candidate::new(&host.id, &host.name, &host.search_label(t)),
                    );
                }
            }
        }
    }

    fn jump_to_setting(&mut self, hit: &SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        self.live_ssh.close_page();
        self.leave_settings_archives(cx);
        self.settings.open_section(hit.section);
        if self.settings.host_scope.is_some() && super::HOST_SECTIONS.contains(&hit.section) {
            if hit.key == "computer-use.blocked-apps" {
                self.settings.subpage = hit.subpage();
            }
            self.flash_setting(hit.row_id, cx);
            self.settings.flashed_item = hit
                .item
                .as_ref()
                .filter(|item| !item.id.is_empty())
                .map(|item| item.id.clone());
            return;
        }
        self.settings.subpage = hit.subpage();
        if hit.section == SectionId::Storage {
            self.open_migration(window, cx);
        }
        if let Some(item) = &hit.item {
            let id = &item.id;
            match hit.section {
                SectionId::Providers => {
                    if self.live_providers.selected_provider_id.as_ref() != Some(id) {
                        self.select_live_provider(id.clone(), cx);
                    }
                }
                SectionId::Roles => self.open_live_role_edit(id, window, cx),
                SectionId::Agents => {
                    let compact = self
                        .live_settings
                        .agents_overview
                        .as_ref()
                        .is_some_and(|o| {
                            o.agents.iter().any(|a| a.id == *id && a.takes_auto_compact)
                        });
                    self.open_settings_agent(id, self.live.is_some(), compact, cx);
                    if hit.key != "agents.agents" {
                        self.flash_setting(hit.row_id, cx);
                    }
                }
                SectionId::Memory => {
                    let entry = self
                        .live_memory
                        .search_entries(self.active, self.live.is_some())
                        .find(|(project, entry)| {
                            *project == item.project.as_deref() && entry.id == *id
                        })
                        .map(|(_, entry)| entry.clone());
                    if let Some(entry) = entry {
                        use crate::memory_live::MemoryScope;
                        let scope = match &item.project {
                            Some(project) => MemoryScope::Project {
                                project: project.clone(),
                            },
                            None => MemoryScope::Global,
                        };
                        self.open_live_memory_detail(scope, entry, cx);
                    }
                }
                SectionId::Hosts | SectionId::Remote if hit.key == "hosts.this-computer" => {
                    self.flash_setting(hit.row_id, cx)
                }
                SectionId::Permissions => {
                    self.flash_setting(hit.row_id, cx);
                    self.settings.flashed_item = Some(id.clone());
                }
                _ => {}
            }
            cx.notify();
        } else {
            if hit.row_id == "remote-relay-regions" {
                self.live_hosts.incoming.expanded_pool = Some("official".into());
            }
            self.flash_setting(hit.row_id, cx);
        }
    }

    pub(crate) fn flash_setting(&mut self, row_id: &'static str, cx: &mut Context<Self>) {
        self.settings.flashed_row = Some(row_id);
        self.settings.flashed_item = None;
        self.settings.flash_timer = None;
        cx.notify();
    }

    pub(super) fn time_setting_flash(&mut self, cx: &mut Context<Self>) {
        let duration = if self.theme.reduce_motion { 1200 } else { 1800 };
        self.settings.flash_timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(duration))
                .await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    this.settings.flashed_row = None;
                    this.settings.flashed_item = None;
                    cx.notify();
                });
            }
        }));
    }

    pub(super) fn render_search_results_page(
        &self,
        query_str: &str,
        results: &SearchResults,
        navigation: &Rc<Navigation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let query = query_str.trim();
        let count = results.hits.len();
        let title = t.setting("page.results");
        if count == 0 {
            let narrow = self.settings.narrow_page;
            return col().child(page_header(t, title, "")).child(
                col()
                    .mt(px(16.))
                    .items_center()
                    .text_center()
                    .px(px(if narrow { 18. } else { 24. }))
                    .pt(px(if narrow { 36. } else { 48. }))
                    .pb(px(if narrow { 40. } else { 52. }))
                    .rounded(px(12.))
                    .bg(t.c("shell-frame"))
                    .border(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .size(px(42.))
                            .justify_center()
                            .rounded(px(11.))
                            .bg(t.c("shell-chip"))
                            .child(icon("Search01Icon", 18., t.c("shell-muted"))),
                    )
                    .child(
                        div()
                            .mt(px(16.))
                            .text_size(px(t.ui))
                            .line_height(px(20. * t.ui_scale()))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.setting("page.noMatch").replace("{{query}}", query)),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .max_w(px(430. * t.ui_scale()))
                            .text_size(px(t.ui))
                            .line_height(px(20. * t.ui_scale()))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("page.noMatchHint")),
                    ),
            );
        }
        let summary = if count == 1 {
            t.setting("page.resultsLine_one")
        } else {
            t.setting("page.resultsLine_other")
        }
        .replace("{{count}}", &count.to_string())
        .replace("{{query}}", query);
        let mut root = col().child(page_header(t, title, &summary));
        let lower = query.to_lowercase();
        let words: Vec<_> = lower.split_whitespace().collect();
        let mut first = true;
        let mut ordinal = 0;
        for &section in ALL_SECTIONS {
            let size = results.per_section[section.index()];
            if size == 0 {
                continue;
            }
            let heading = if first { first_group_head } else { group_head };
            first = false;
            let id = gpui::ElementId::from(("settings-results", self.settings.scroll_epoch));
            let hover = window.use_keyed_state((id, section.index().to_string()), cx, |_, _| {
                Rc::new(ResultHover::default())
            });
            let hover = hover.read(cx).clone();
            let mut group = card(t, false)
                .id(("settings-result-group", section.index()))
                .relative()
                .child(hover.fill.layer(crate::ui::motion::Fill::Sidebar, t));
            for (position, (idx, hit)) in results
                .hits
                .iter()
                .enumerate()
                .filter(|(_, hit)| hit.section == section)
                .enumerate()
            {
                let hit = hit.clone();
                let (title, detail) = if let Some(item) = &hit.item {
                    (item.name.as_str(), item.detail.as_str())
                } else {
                    (
                        hit.title[usize::from(t.zh)],
                        hit.description[usize::from(t.zh)],
                    )
                };
                let desc = excerpt(detail, &words);
                let label = col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(20. * t.ui_scale()))
                            .font_weight(crate::ui::text_medium(title))
                            .text_color(t.c("shell-strong"))
                            .child(highlighted(t, title, &words)),
                    )
                    .when(!desc.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12. * t.ui_scale()))
                                .line_height(px(16. * t.ui_scale()))
                                .line_clamp(2)
                                .text_color(t.c("shell-muted"))
                                .child(highlighted(t, &desc, &words)),
                        )
                    });
                let hover = hover.clone();
                let over = hover.active.get() == Some(idx);
                let index = ordinal;
                ordinal += 1;
                let nav = navigation.clone();
                #[cfg(feature = "visual-tests")]
                let target = format!("setting-result-{}", hit.row_id);
                let result = row().on_children_prepainted(move |children, _window, _| {
                    if let Some(&rect) = children.first() {
                        nav.rows[index].bounds.set(rect);
                        #[cfg(feature = "visual-tests")]
                        {
                            crate::visual_tests::record_target(&target, rect);
                            if nav.rows[index].focus.is_focused(_window) {
                                crate::visual_tests::record_target("settings-focused-result", rect);
                            }
                        }
                    }
                });
                group = group.child(
                    result
                        .id(("settings-hit", idx))
                        .role(gpui::Role::Button)
                        .aria_label(title.to_owned())
                        .track_focus(&navigation.rows[index].focus)
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .cursor_pointer()
                        .relative()
                        .when(position != 0, |s| {
                            s.border_t(px(0.5)).border_color(t.c("border-subtle"))
                        })
                        .min_h(px(60. * t.ui_scale()))
                        .py(px(10.))
                        .pl(px(16.))
                        .pr(px(12.))
                        .gap(px(12.))
                        .child(
                            div()
                                .absolute()
                                .left(px(4.))
                                .right(px(4.))
                                .top(px(3.))
                                .bottom(px(3.))
                                .when(over, |d| d.child(hover.fill.target())),
                        )
                        .on_hover(cx.listener(move |_, &over: &bool, _, cx| {
                            if over || hover.active.get() == Some(idx) {
                                hover.active.set(over.then_some(idx));
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.jump_to_setting(&hit, window, cx)
                        }))
                        .child(label)
                        .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
                );
            }
            root = root
                .child(heading(t, section.title(t), Some(size), None, None))
                .child(group);
        }
        root
    }
}
