//! A host selected inside Settings is independent of the active session and
//! never installs a remote snapshot into the window's local preferences.
use super::{
    SectionId, SubPage, blocked_apps, catalog,
    controls::{
        PillTone, card, first_group_head, ghost_btn, group_head, inline_select_menu, page_header,
        primary_btn, row_label, secondary_btn, select_trigger_keyed, setting_content, status_pill,
        switch_btn,
    },
};
use crate::{
    Workbench,
    hosts_live::{HostConnState, HostItem, platform_icon},
    settings_live::{LiveHarnessProgram, localize_agent_error},
    ui::{col, row},
};
use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
struct Choice {
    value: Value,
    label: String,
    #[serde(default)]
    localized: bool,
}

impl Choice {
    fn label(&self, t: crate::ui::Theme) -> String {
        if !self.localized {
            return self.label.clone();
        }
        let label = t.setting(&self.label);
        if let Some(n) = self.value.as_u64() {
            let value = n.to_string();
            return label
                .replace("{{count}}", &value)
                .replace("{{minutes}}", &value);
        }
        label.to_owned()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    key: String,
    item: Option<String>,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    editable: bool,
    #[serde(default)]
    display: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    custom_program: bool,
    #[serde(default)]
    can_choose_program: bool,
    #[serde(default)]
    missing_custom_program: bool,
    #[serde(default)]
    has_found_program: bool,
}

impl Field {
    fn search_id(&self, index: usize) -> String {
        self.item.clone().unwrap_or_else(|| format!("row-{index}"))
    }

    fn display_text(&self, t: crate::ui::Theme) -> String {
        let value = self.value.as_str().unwrap_or("");
        match (self.key.as_str(), value) {
            ("git.git", "found") => {
                return self
                    .display
                    .clone()
                    .unwrap_or_else(|| t.setting("git.git.found").to_owned());
            }
            ("git.git", "missing") => return t.setting("git.git.notFound").into(),
            ("git.gh", "signed-out") => return t.setting("git.gh.signedOut").into(),
            ("git.gh", "not-installed") => return t.tr("Not installed", "未安装").into(),
            ("git.gh", "ready") => {
                return self.display.as_deref().map_or_else(
                    || t.setting("git.gh.ready").to_owned(),
                    |name| t.setting("git.gh.signedInAs").replace("{{account}}", name),
                );
            }
            ("terminal.shell", "login") => return t.setting("terminal.shell.loginShell").into(),
            ("terminal.shell", "windows") => return "pwsh / Windows PowerShell".into(),
            ("terminal.shell" | "git.git" | "git.gh", "unavailable") => {
                return t.tr("Unavailable", "不可用").into();
            }
            ("remote.direct-port", "unset") => return t.setting("remote.direct.port.unset").into(),
            ("remote.direct-listen", "all") => return t.setting("remote.direct.listen.all").into(),
            ("remote.direct-listen", "none") => {
                return t.setting("remote.direct.listen.none").into();
            }
            ("remote.inbox-min-free", _) if let Some(bytes) = self.value.as_u64() => {
                return crate::artifacts_live::format_bytes_short(bytes);
            }
            _ => {}
        }
        self.display
            .clone()
            .or_else(|| {
                self.choices
                    .iter()
                    .find(|c| c.value == self.value)
                    .map(|c| c.label(t))
            })
            .unwrap_or_else(|| match &self.value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => "—".into(),
            })
    }
}

#[derive(Debug, Deserialize)]
struct ConfirmDisable {
    item: String,
    running: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    host_id: String,
    generation: u64,
    section: String,
    fields: Vec<Field>,
    confirm_disable: Option<ConfirmDisable>,
    #[serde(default)]
    program: Option<LiveHarnessProgram>,
}

pub(crate) struct Scope {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) mark: &'static str,
    generation: Option<u64>,
    requested: Option<SectionId>,
    pending: Option<u32>,
    snapshot: Option<Snapshot>,
    failed: bool,
    program_harness: Option<String>,
    program: Option<LiveHarnessProgram>,
    pending_program_op: Option<(String, &'static str)>,
    program_input: Option<Entity<InputState>>,
    program_input_synced: Option<String>,
    program_error_code: Option<(String, &'static str)>,
}

impl Scope {
    pub(super) fn new(host: &HostItem) -> Self {
        Self {
            id: host.id.clone(),
            name: host.name.clone(),
            mark: platform_icon(&host.platform),
            generation: host.generation,
            requested: None,
            pending: None,
            snapshot: None,
            failed: false,
            program_harness: None,
            program: None,
            pending_program_op: None,
            program_input: None,
            program_input_synced: None,
            program_error_code: None,
        }
    }

    pub(crate) fn pending(&self, token: u32) -> bool {
        token != 0 && self.pending == Some(token)
    }

    pub(crate) fn receive(&mut self, result: Result<Value, String>) {
        self.pending = None;
        let pending_op = self.pending_program_op.take();
        if let Some((_harness_id, op)) = pending_op {
            match result {
                Ok(v) => {
                    let snapshot = serde_json::from_value::<Snapshot>(v).ok().filter(|s| {
                        s.host_id == self.id
                            && s.generation > 0
                            && self.generation == Some(s.generation)
                            && self
                                .requested
                                .is_some_and(|section| section_code(section) == s.section)
                    });
                    if let Some(s) = snapshot {
                        self.program = s.program.clone();
                        self.snapshot = Some(s);
                        self.failed = false;
                        self.program_error_code = None;
                        if op != "read" {
                            self.program_input_synced = None;
                        }
                    } else {
                        self.program_error_code = Some(("request_failed".to_owned(), op));
                    }
                }
                Err(code) => {
                    self.program_error_code = Some((code, op));
                }
            }
            return;
        }
        let snapshot = result
            .ok()
            .and_then(|v| serde_json::from_value::<Snapshot>(v).ok())
            .filter(|s| {
                s.host_id == self.id
                    && s.generation > 0
                    && self.generation == Some(s.generation)
                    && self
                        .requested
                        .is_some_and(|section| section_code(section) == s.section)
            });
        self.failed = snapshot.is_none();
        if self.requested != Some(SectionId::Harnesses) {
            self.clear_program_state();
        }
        self.snapshot = snapshot;
    }

    fn clear_program_state(&mut self) {
        self.program_harness = None;
        self.program = None;
        self.pending_program_op = None;
        self.program_input = None;
        self.program_input_synced = None;
        self.program_error_code = None;
    }

    pub(crate) fn disconnected(&mut self) {
        self.generation = None;
        self.requested = None;
        self.failed = true;
        self.pending = None;
        self.snapshot = None;
        self.clear_program_state();
    }

    fn sync_generation(&mut self, generation: Option<u64>) -> bool {
        if self.generation == generation {
            return false;
        }
        self.disconnected();
        self.generation = generation;
        true
    }

    pub(crate) fn sync_host(&mut self, hosts: &[HostItem]) -> bool {
        let host = hosts.iter().find(|h| h.id == self.id && !h.is_removed());
        if let Some(host) = host {
            self.name.clone_from(&host.name);
            self.mark = platform_icon(&host.platform);
        }
        self.sync_generation(
            host.filter(|h| h.state == HostConnState::Online)
                .and_then(|h| h.generation),
        )
    }

    /// Only use the visible remote projection. Never search this window's
    /// local agents, application approvals, or memory on a different host.
    pub(super) fn search(
        &self,
        terms: &[&str],
        results: &mut super::SearchResults,
        t: crate::ui::Theme,
    ) {
        results.scope_to_host(terms, t, &self.name);
        let (Some(snapshot), Some(section)) = (&self.snapshot, self.requested) else {
            return;
        };
        if self.failed || Some(snapshot.generation) != self.generation {
            return;
        }
        results.retain(|hit| {
            hit.section != section
                || snapshot
                    .fields
                    .iter()
                    .any(|f| f.key == hit.key && (f.label.is_none() || f.item.is_none()))
        });
        for (i, field) in snapshot.fields.iter().enumerate() {
            let Some(label) = &field.label else {
                continue;
            };
            let target = field.search_id(i);
            let display = field
                .display
                .as_deref()
                .or_else(|| field.value.as_str())
                .unwrap_or("");
            results.add_item(
                terms,
                &field.key,
                catalog::Candidate::new(&target, label, display),
            );
        }
    }

    pub(super) fn blocked_apps(&self) -> blocked_apps::View {
        let fields = self
            .snapshot
            .as_ref()
            .into_iter()
            .flat_map(|s| &s.fields)
            .filter(|field| field.key == blocked_apps::KEY);
        let supported = fields
            .clone()
            .any(|field| field.value == false && field.editable);
        let entries = fields
            .filter_map(|field| {
                Some(blocked_apps::Entry {
                    id: field.display.clone()?,
                    name: field.label.clone()?,
                    token: field.item.clone()?,
                })
            })
            .collect();
        blocked_apps::View {
            entries,
            supported,
            pending: self.pending.is_some(),
            failed: self.failed,
        }
    }

    fn password_request(&self, index: usize) -> Option<Value> {
        let request = self.data(SectionId::Permissions, Some((index, json!(true))))?;
        (request["edit"]["key"] == "general.agent-passwords").then_some(request)
    }

    fn pending_disable(&self) -> Option<(String, usize, Value)> {
        let snapshot = self.snapshot.as_ref()?;
        let confirm = snapshot
            .confirm_disable
            .as_ref()
            .filter(|c| c.running > 0)?;
        let index = snapshot.fields.iter().position(|field| {
            field.key == "agents.agents"
                && field.item.as_ref() == Some(&confirm.item)
                && field.value == true
        })?;
        let mut request = self.data(SectionId::Agents, Some((index, json!(false))))?;
        request["edit"]["confirmedRunning"] = json!(confirm.running);
        Some((
            snapshot.fields[index].label.clone()?,
            confirm.running,
            request,
        ))
    }

    fn data(&self, section: SectionId, change: Option<(usize, Value)>) -> Option<Value> {
        self.generation?;
        let mut request =
            json!({"action":"hostSettings","hostId":self.id,"section":section_code(section)});
        if let Some((index, next)) = change {
            let snapshot = self.snapshot.as_ref()?;
            if snapshot.section != section_code(section)
                || self.generation != Some(snapshot.generation)
                || self.requested != Some(section)
            {
                return None;
            }
            let field = snapshot.fields.get(index)?;
            if !field.editable || self.failed || self.pending.is_some() || field.value == next {
                return None;
            }
            if field.choices.is_empty() {
                if !field.value.is_boolean() || !next.is_boolean() {
                    return None;
                }
            } else if !field.choices.iter().any(|choice| choice.value == next) {
                return None;
            }
            request["edit"] = json!({"generation":snapshot.generation,"key":field.key, "before":field.value,"value":next});
            if let Some(item) = &field.item {
                request["edit"]["item"] = json!(item);
            }
        }
        Some(request)
    }

    fn harness_program_data(
        &self,
        harness_id: &str,
        op: &'static str,
        path: Option<&str>,
    ) -> Option<Value> {
        let generation = self.generation?;
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.section != "harnesses"
            || self.requested != Some(SectionId::Harnesses)
            || self.generation != Some(snapshot.generation)
            || self.failed
            || self.pending.is_some()
        {
            return None;
        }
        if !snapshot
            .fields
            .iter()
            .any(|f| f.key == "harnesses.installed" && f.item.as_deref() == Some(harness_id))
        {
            return None;
        }
        let mut edit = json!({
            "generation": generation,
            "key": "harnesses.program",
            "item": harness_id,
            "op": op,
        });
        if let Some(file) = path {
            let trimmed = file.trim();
            if trimmed.is_empty() {
                return None;
            }
            edit["path"] = json!(trimmed);
        } else if matches!(op, "set" | "useFound") {
            return None;
        }
        Some(json!({
            "action": "hostSettings",
            "hostId": self.id,
            "section": "harnesses",
            "edit": edit,
        }))
    }
}

fn localize_remote_program_error(code: &str, op: &str, t: crate::ui::Theme) -> String {
    let kind = match op {
        "read" => "agentProgram",
        "set" => "setBinary",
        "reset" => "resetBinary",
        "useFound" => "useFoundBinary",
        _ => "setBinary",
    };
    localize_agent_error(code, Some(kind), t)
}

fn section_code(section: SectionId) -> &'static str {
    match section {
        SectionId::Conversation => "conversation",
        SectionId::Agents => "agents",
        SectionId::Roles => "roles",
        SectionId::Harnesses => "harnesses",
        SectionId::Providers => "providers",
        SectionId::Memory => "memory",
        SectionId::Workflows => "workflows",
        SectionId::Bots => "bots",
        SectionId::Devtools => "devtools",
        SectionId::Artifacts => "artifacts",
        SectionId::Remote => "remote",
        SectionId::SshServers => "ssh-servers",
        SectionId::Permissions => "permissions",
        SectionId::Storage => "storage",
        SectionId::Advanced => "advanced",
        _ => "",
    }
}

fn page_description(t: crate::ui::Theme, section: SectionId, name: &str) -> String {
    let text = match section {
        SectionId::Conversation => t.setting("pages.conversation_web"),
        SectionId::Agents => t.setting("pages.agents_web"),
        SectionId::Roles => t.setting("pages.roles_web"),
        SectionId::Harnesses => t.setting("pages.harnesses"),
        SectionId::Providers => t.setting("pages.providers_web"),
        SectionId::Memory => t.setting("pages.memory_web"),
        SectionId::Workflows => t.setting("pages.workflows_web"),
        SectionId::Bots => t.setting("pages.bots_web"),
        SectionId::Devtools => t.setting("pages.devtools_web"),
        SectionId::Artifacts => t.setting("pages.artifactsSection"),
        SectionId::Remote => t.setting("pages.remote_web"),
        SectionId::SshServers => t.setting("pages.ssh-servers"),
        SectionId::Permissions => t.setting("pages.permissions_web"),
        SectionId::Storage => t.setting("pages.storage_web"),
        SectionId::Advanced => t.setting("pages.advanced_web"),
        _ => return name.to_owned(),
    };
    text.replace("{{host}}", name)
}

impl Workbench {
    fn confirm_host_passwords(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.settings.host_scope.as_ref() else {
            return;
        };
        let Some(expected) = scope.password_request(index) else {
            return;
        };
        let t = self.theme;
        let title = format!(
            "{} · {}",
            scope.name,
            t.setting("general.agentPasswords.name")
        );
        self.settings.request_confirmation(
            title,
            t.setting("general.agentPasswords.description"),
            t.tr("Allow", "允许"),
            window,
            cx,
            move |app, _, cx| {
                if app.overlay == Some(crate::actions::Overlay::Settings)
                    && app.settings.section == SectionId::Permissions
                    && app
                        .settings
                        .host_scope
                        .as_ref()
                        .and_then(|s| s.password_request(index))
                        .as_ref()
                        == Some(&expected)
                {
                    let mut request = expected;
                    request["edit"]["confirmed"] = json!(true);
                    app.send_host_settings(request, cx);
                } else {
                    app.notice(
                        t.tr(
                            "This computer changed. Check its settings again.",
                            "电脑状态已变化，请重新检查设置。",
                        ),
                        cx,
                    );
                }
            },
        );
    }

    pub(crate) fn confirm_remote_agent_disable(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != Some(crate::actions::Overlay::Settings)
            || self.settings.section != SectionId::Agents
            || !self.settings.search_query().is_empty()
            || self.settings.confirmation.is_some()
        {
            return;
        }
        let Some((name, running, expected)) = self
            .settings
            .host_scope
            .as_ref()
            .and_then(Scope::pending_disable)
        else {
            return;
        };
        let t = self.theme;
        let body = t.setting(if running == 1 {
            "agents.enable.confirmBody_one"
        } else {
            "agents.enable.confirmBody_other"
        });
        self.settings.request_confirmation(
            t.setting("agents.enable.confirmTitle")
                .replace("{{name}}", &name),
            body.replace("{{count}}", &running.to_string()),
            t.setting("agents.enable.confirm"),
            window,
            cx,
            move |app, _, cx| {
                if app.settings.section == SectionId::Agents
                    && app
                        .settings
                        .host_scope
                        .as_ref()
                        .and_then(Scope::pending_disable)
                        .is_some_and(|(_, _, request)| request == expected)
                {
                    app.send_host_settings(expected, cx);
                } else {
                    app.notice(
                        t.tr(
                            "This computer changed. Check its settings again.",
                            "电脑状态已变化，请重新检查设置。",
                        ),
                        cx,
                    );
                }
            },
        );
    }

    pub(super) fn change_scoped_block(
        &mut self,
        target: Option<&str>,
        id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = &self.settings.host_scope else {
            return;
        };
        let Some(snapshot) = &scope.snapshot else {
            return;
        };
        let Some(index) = snapshot.fields.iter().position(|field| {
            field.key == blocked_apps::KEY
                && match target {
                    Some(item) => field.item.as_deref() == Some(item) && field.value == true,
                    None => field.value == false,
                }
        }) else {
            return;
        };
        let Some(mut data) = scope.data(
            SectionId::Permissions,
            Some((index, json!(target.is_none()))),
        ) else {
            return;
        };
        if target.is_none() {
            data["edit"]["id"] = json!(id);
            data["edit"]["name"] = json!(name);
        }
        self.send_host_settings(data, cx);
    }

    fn request_host_settings(&mut self, change: Option<(usize, Value)>, cx: &mut Context<Self>) {
        let section = self.settings.section;
        let Some(data) = self
            .settings
            .host_scope
            .as_ref()
            .and_then(|s| s.data(section, change))
        else {
            return;
        };
        self.send_host_settings(data, cx);
    }

    fn send_host_settings(&mut self, data: Value, cx: &mut Context<Self>) {
        let section = self.settings.section;
        let token = self.send_service("hosts", 0, data, cx);
        let scope = self
            .settings
            .host_scope
            .as_mut()
            .expect("host selection checked");
        scope.requested = Some(section);
        scope.pending = token;
        scope.failed = token.is_none();
        if scope
            .snapshot
            .as_ref()
            .is_some_and(|s| s.section != section_code(section))
            || scope.failed
        {
            scope.snapshot = None;
        }
        cx.notify();
    }

    fn request_host_harness_program(
        &mut self,
        harness_id: &str,
        op: &'static str,
        path: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = self
            .settings
            .host_scope
            .as_ref()
            .and_then(|s| s.harness_program_data(harness_id, op, path))
        else {
            if matches!(op, "set" | "useFound")
                && let Some(scope) = self.settings.host_scope.as_mut()
            {
                scope.program_error_code = Some(("invalid_path".to_owned(), op));
                cx.notify();
            }
            return;
        };
        let token = self.send_service("hosts", 0, data, cx);
        let scope = self
            .settings
            .host_scope
            .as_mut()
            .expect("host selection checked");
        scope.requested = Some(SectionId::Harnesses);
        scope.pending = token;
        if token.is_some() {
            scope.pending_program_op = Some((harness_id.to_owned(), op));
            scope.program_error_code = None;
        } else {
            scope.program_error_code = Some(("request_failed".to_owned(), op));
        }
        cx.notify();
    }

    pub(super) fn render_scoped_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let current = self.settings.section;
        let scope = self.settings.host_scope.as_ref().expect("scoped section");
        let host = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.host(&scope.id));
        let online =
            host.is_some_and(|h| h.state == HostConnState::Online && h.generation.is_some());
        let connecting = host.is_some_and(|h| h.state == HostConnState::Connecting);
        let host_id = scope.id.clone();
        let name = host.map_or_else(|| scope.name.clone(), |h| h.name.clone());
        let mut page = col().child(page_header(
            t,
            current.title(t),
            &page_description(t, current, &name),
        ));
        if !online {
            let scope = self.settings.host_scope.as_mut().expect("scoped section");
            scope.disconnected();
            self.live_hosts.incoming.tunnels.disconnected();
            let status = if connecting {
                t.setting("hosts.state.connecting")
            } else if host.is_some() {
                t.setting("hosts.failed.not_connected")
            } else {
                t.setting("hosts.failed.unknown_host")
            };
            return page.child(
                card(t, true).child(div().p(px(16.)).child(status.replace("{{name}}", &name))),
            );
        }
        if scope.requested != Some(current) && scope.pending.is_none() {
            self.request_host_settings(None, cx);
        }
        let scope = self.settings.host_scope.as_ref().expect("scoped section");
        let pending = scope.pending.is_some();
        if scope.failed && !pending {
            return page.child(
                card(t, true).child(
                    row()
                        .p(px(16.))
                        .gap(px(12.))
                        .justify_between()
                        .child(row_label(
                            t,
                            t.tr("Could not load or apply settings", "无法读取或应用设置"),
                            Some(t.tr(
                                "Check the connection and access on this computer.",
                                "请检查这台电脑的连接和访问权限。",
                            )),
                        ))
                        .child(secondary_btn(
                            t,
                            "scope-reload",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |app, _, cx| app.request_host_settings(None, cx),
                        )),
                ),
            );
        }
        let Some(snapshot) = &scope.snapshot else {
            return page.child(
                card(t, true).child(
                    div()
                        .p(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading settings…", "正在读取设置…")),
                ),
            );
        };
        if snapshot.section != section_code(current) {
            return page.child(
                card(t, true).child(
                    div()
                        .p(px(16.))
                        .child(t.tr("Saving settings…", "正在保存设置…")),
                ),
            );
        }
        if current == SectionId::Permissions && self.settings.subpage == Some(SubPage::BlockedApps)
        {
            return self.render_blocked_apps(window, cx);
        }
        if current == SectionId::Harnesses {
            let needs_input = self
                .settings
                .host_scope
                .as_ref()
                .is_some_and(|s| s.program_harness.is_some() && s.program_input.is_none());
            if needs_input {
                let placeholder = if self
                    .settings
                    .host_scope
                    .as_ref()
                    .is_some_and(|s| s.mark == "WindowsMark")
                {
                    t.tr(
                        r"C:\path\to\agent.exe or script.cjs",
                        r"C:\path\to\agent.exe 或 script.cjs",
                    )
                } else {
                    t.tr(
                        "/usr/local/bin/agent or /path/to/script.cjs",
                        "/usr/local/bin/agent 或 /path/to/script.cjs",
                    )
                };
                let inp = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .validate(|val, _| val.len() <= 32_767)
                });
                if let Some(scope) = self.settings.host_scope.as_mut() {
                    scope.program_input = Some(inp);
                }
            }
            if let Some(scope) = self.settings.host_scope.as_mut()
                && let (Some(hid), Some(prog), Some(inp)) = (
                    scope.program_harness.as_deref(),
                    scope.program.as_ref(),
                    scope.program_input.clone(),
                )
                && prog.harness_id == hid
            {
                let initial = prog.override_path.clone().unwrap_or_default();
                let sync_key = format!("{hid}:{initial}");
                if scope.program_input_synced.as_deref() != Some(sync_key.as_str()) {
                    inp.update(cx, |state, cx| state.set_value(initial, window, cx));
                    scope.program_input_synced = Some(sync_key);
                }
            }
        }
        let scope = self.settings.host_scope.as_ref().expect("scoped section");
        let snapshot = scope.snapshot.as_ref().expect("snapshot checked");
        let rows = self.settings.row_state();
        let mut list = card(t, true);
        let mut group = None;
        let mut count = 0;
        for (i, field) in snapshot.fields.iter().enumerate() {
            let Some(meta) = catalog::host_field(current, &field.key, t, &name) else {
                continue;
            };
            if group.as_ref() != Some(&meta.group) {
                if count > 0 {
                    page = page.child(list);
                }
                if !meta.group.is_empty() {
                    let heading = if group.is_none() {
                        first_group_head
                    } else {
                        group_head
                    };
                    page = page.child(heading(t, &meta.group, None, None, None));
                }
                count = 0;
                list = card(t, meta.group.is_empty());
                group = Some(meta.group);
            }
            if field.key == blocked_apps::KEY {
                if field.value == false {
                    let size = snapshot
                        .fields
                        .iter()
                        .filter(|f| f.key == blocked_apps::KEY && f.value == true)
                        .count();
                    list = list.child(self.blocked_apps_link(size, count == 0, cx));
                    count += 1;
                }
                continue;
            }
            let id = meta.id;
            let blocked = field.key == "computer-use.blocked-apps";
            let is_app = blocked || field.key == "computer-use.allowed-apps";
            let is_harness = current == SectionId::Harnesses && field.key == "harnesses.installed";
            let label = if is_app && field.item.is_none() {
                t.setting(if blocked {
                    "computer.blockedApps.none"
                } else {
                    "computer.allowedApps.none"
                })
            } else {
                field.label.as_deref().unwrap_or(&meta.title)
            };
            let hint = if is_app {
                Some(field.display.as_deref().unwrap_or_else(|| {
                    t.setting(if blocked {
                        "computer.blockedApps.description"
                    } else {
                        "computer.allowedApps.description"
                    })
                }))
            } else if field.key == "terminal.shell" && field.value == "windows" {
                Some(t.setting("terminal.shell.descriptionWindows"))
            } else if field.key == "agents.at-limit" {
                Some(meta.title.as_str())
            } else if field.label.is_some() {
                None
            } else {
                (!meta.description.is_empty()).then_some(meta.description.as_str())
            };
            let control = if is_harness {
                let mut right = row().flex_wrap().gap(px(6.));
                let ver = field.display_text(t);
                if ver != "—" {
                    right = right.child(
                        div()
                            .max_w(px(140.))
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .truncate()
                            .child(ver),
                    );
                }
                if field.missing_custom_program {
                    right =
                        right.child(status_pill(t, PillTone::Warning, t.tr("Missing", "未找到")));
                } else if field.custom_program {
                    right = right.child(status_pill(t, PillTone::Accent, t.tr("Custom", "自定义")));
                }
                if field.editable
                    && let Some(hid) = field.item.clone()
                {
                    let expanded = scope.program_harness.as_deref() == Some(hid.as_str());
                    let btn_label = if expanded {
                        t.tr("Close", "收起")
                    } else if field.missing_custom_program || field.has_found_program {
                        t.setting("agents.chooseBinary")
                    } else {
                        t.setting("agents.program")
                    };
                    right = right.child(secondary_btn(
                        t,
                        ("scoped-harness-program", i),
                        btn_label,
                        None,
                        cx,
                        move |app, _, cx| {
                            let opening =
                                app.settings.host_scope.as_ref().is_none_or(|s| {
                                    s.program_harness.as_deref() != Some(hid.as_str())
                                });
                            if let Some(scope) = app.settings.host_scope.as_mut() {
                                if opening {
                                    scope.program_harness = Some(hid.clone());
                                    scope.program = None;
                                    scope.program_input_synced = None;
                                    scope.program_error_code = None;
                                } else {
                                    scope.clear_program_state();
                                }
                            }
                            if opening {
                                app.request_host_harness_program(&hid, "read", None, cx);
                            } else {
                                cx.notify();
                            }
                        },
                    ));
                }
                right.into_any_element()
            } else if is_app {
                if field.item.is_some() && field.editable && !pending {
                    let expected = scope.data(current, Some((i, json!(false))));
                    secondary_btn(
                        t,
                        (
                            if blocked {
                                "scope-remove-blocked"
                            } else {
                                "scope-remove-allowed"
                            },
                            i,
                        ),
                        t.setting("computer.allowedApps.remove"),
                        None,
                        cx,
                        move |app, win, cx| {
                            // Only the reviewed list on this particular connection may be changed.
                            if let Some(request) =
                                app.settings.host_scope.as_ref().and_then(|scope| {
                                    scope.data(app.settings.section, Some((i, json!(false))))
                                })
                                && Some(&request) == expected.as_ref()
                            {
                                app.settings.focus_active_nav(win, cx);
                                app.send_host_settings(request, cx);
                            }
                        },
                    )
                    .into_any_element()
                } else {
                    div().into_any_element()
                }
            } else if field.editable && !field.choices.is_empty() && !pending {
                let labels = field.choices.iter().map(|o| o.label(t)).collect::<Vec<_>>();
                let options: Vec<_> = labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| (i, label.as_str(), None))
                    .collect();
                let selected = field.choices.iter().position(|o| o.value == field.value);
                let label = selected.map(|i| labels[i].as_str()).unwrap_or("—");
                let open =
                    self.settings.open_menu == Some(id) && self.settings.select_anchor.item == i;
                let values = field
                    .choices
                    .iter()
                    .map(|o| o.value.clone())
                    .collect::<Vec<_>>();
                let before = field.value.clone();
                let key = field.key.clone();
                let item = field.item.clone();
                let owner = scope.id.clone();
                let generation = scope.generation;
                col()
                    .child(select_trigger_keyed(t, id, i, open, None, label, cx))
                    .when(open, |el| {
                        el.child(inline_select_menu(
                            t,
                            id,
                            selected.unwrap_or(usize::MAX),
                            &options,
                            cx,
                            move |app, next, _, cx| {
                                let unchanged = app
                                    .settings
                                    .host_scope
                                    .as_ref()
                                    .filter(|s| s.id == owner && s.generation == generation)
                                    .and_then(|s| s.snapshot.as_ref()?.fields.get(i))
                                    .is_some_and(|f| {
                                        f.key == key && f.item == item && f.value == before
                                    });
                                if unchanged && let Some(next) = values.get(next) {
                                    app.request_host_settings(Some((i, next.clone())), cx);
                                }
                            },
                        ))
                    })
                    .into_any_element()
            } else if let Some(on) = field.value.as_bool() {
                let needs_confirmation = !on && field.key == "general.agent-passwords";
                switch_btn(
                    t,
                    ("scoped-setting", i),
                    on,
                    !field.editable || pending,
                    cx,
                    move |app, window, cx| {
                        if needs_confirmation {
                            app.confirm_host_passwords(i, window, cx);
                        } else {
                            app.request_host_settings(Some((i, json!(!on))), cx);
                        }
                    },
                )
                .aria_label(label.to_owned())
                .into_any_element()
            } else {
                div()
                    .max_w(px(202.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .truncate()
                    .child(field.display_text(t))
                    .into_any_element()
            };
            let control = crate::ui::test_target(div(), &format!("scoped-{id}-{i}")).child(control);
            let item =
                setting_content(t, rows, label, hint, control).id(("settings-scoped-field", i));
            list = list.child(if field.label.is_some() && rows.flashed_item.is_some() {
                rows.apply_item(item, id, t, count == 0, label, &field.search_id(i))
            } else {
                rows.apply(item, id, t, count == 0, label)
            });
            if is_harness
                && let Some(hid) = field.item.as_deref()
                && scope.program_harness.as_deref() == Some(hid)
            {
                let loaded = scope.program.as_ref().filter(|p| p.harness_id == hid);
                let busy = pending || scope.pending_program_op.is_some();
                let mut panel = col()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .bg(t.c("bg-app"))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"));
                if let Some(prog) = loaded {
                    if let Some(path) = prog.path.as_deref() {
                        panel = panel.child(
                            div()
                                .font_family(self.settings.code_family())
                                .text_size(px(t.ui - 1.5))
                                .line_height(px(17.))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(path.to_owned())),
                        );
                    } else if let Some(cmd) = prog.command.as_deref() {
                        panel = panel.child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(
                                    t.setting("agents.programOnPath")
                                        .replace("{{command}}", cmd),
                                ),
                        );
                    }
                    if prog.missing_path.is_some() || prog.found_path.is_some() {
                        let missing_note = match prog.missing_path.as_deref() {
                            Some(path) => {
                                if t.zh {
                                    format!("之前选择的程序已不在该位置：{path}")
                                } else {
                                    format!("The previously chosen program is no longer at {path}.")
                                }
                            }
                            None => t
                                .tr(
                                    "The previously chosen program could not be found.",
                                    "之前选择的程序已找不到。",
                                )
                                .to_owned(),
                        };
                        let mut warn_box = col()
                            .p(px(10.))
                            .gap(px(6.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.c("warning"))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Selected program not found", "找不到所选程序")),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .line_height(px(17.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(missing_note)),
                            );
                        if let Some(found) = prog.found_path.as_deref() {
                            let found_label = if t.zh {
                                format!("在 PATH 中找到：{found}")
                            } else {
                                format!("Found on PATH: {found}")
                            };
                            let use_hid = hid.to_owned();
                            let found_owned = found.to_owned();
                            warn_box = warn_box
                                .child(
                                    div()
                                        .font_family(self.settings.code_family())
                                        .text_size(px(t.ui - 1.5))
                                        .line_height(px(17.))
                                        .text_color(t.c("shell-ink"))
                                        .child(SharedString::from(found_label)),
                                )
                                .child(row().justify_end().child(primary_btn(
                                    t,
                                    ("scoped-harness-use-found", i),
                                    t.tr("Use the one on PATH", "改用 PATH 中的"),
                                    None,
                                    cx,
                                    move |app, _, cx| {
                                        if app
                                            .settings
                                            .host_scope
                                            .as_ref()
                                            .is_some_and(|s| s.pending.is_none())
                                        {
                                            app.request_host_harness_program(
                                                &use_hid,
                                                "useFound",
                                                Some(&found_owned),
                                                cx,
                                            );
                                        }
                                    },
                                )));
                        }
                        panel = panel.child(warn_box);
                    }
                } else {
                    panel = panel.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Reading program path…", "正在读取程序路径…")),
                    );
                }
                let can_choose = loaded.map_or(field.can_choose_program, |p| p.can_choose);
                let can_reset = loaded.map_or(field.custom_program, |p| p.custom_program);
                if can_choose || can_reset {
                    let save_hid = hid.to_owned();
                    let reset_hid = hid.to_owned();
                    let mut controls_row = row().flex_wrap().gap(px(8.));
                    if can_choose && let Some(inp) = scope.program_input.as_ref() {
                        controls_row = controls_row.child(
                            row()
                                .flex_1()
                                .min_w(px(200.))
                                .h(px(30.))
                                .px(px(10.))
                                .rounded(px(7.))
                                .bg(t.c("shell-card"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .child(
                                    Input::new(inp)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .px_0()
                                        .py_0()
                                        .w_full()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-ink")),
                                ),
                        );
                    }
                    if can_reset {
                        controls_row = controls_row.child(ghost_btn(
                            t,
                            ("scoped-harness-reset", i),
                            t.setting("agents.reset"),
                            cx,
                            move |app, _, cx| {
                                if !busy {
                                    app.request_host_harness_program(&reset_hid, "reset", None, cx);
                                }
                            },
                        ));
                    }
                    if can_choose {
                        controls_row = controls_row.child(primary_btn(
                            t,
                            ("scoped-harness-save", i),
                            if busy {
                                t.tr("Saving…", "保存中…")
                            } else {
                                t.tr("Save", "保存")
                            },
                            None,
                            cx,
                            move |app, _, cx| {
                                if busy {
                                    return;
                                }
                                let typed = app
                                    .settings
                                    .host_scope
                                    .as_ref()
                                    .and_then(|s| s.program_input.as_ref())
                                    .map(|input| input.read(cx).value().trim().to_owned())
                                    .unwrap_or_default();
                                app.request_host_harness_program(
                                    &save_hid,
                                    "set",
                                    Some(&typed),
                                    cx,
                                );
                            },
                        ));
                    }
                    panel = panel.child(controls_row);
                }
                let host_note = if t.zh {
                    format!(
                        "路径会在 {name} 上校验并保存（支持可执行程序及 .cjs / .js / .mjs 脚本）。"
                    )
                } else {
                    format!(
                        "Validated and saved on {name} (supports native executables and .cjs / .js / .mjs scripts)."
                    )
                };
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(16.))
                        .text_color(t.c("shell-faint"))
                        .child(SharedString::from(host_note)),
                );
                if let Some((code, op)) = scope.program_error_code.as_ref() {
                    panel = panel.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(localize_remote_program_error(
                                code, op, t,
                            ))),
                    );
                }
                list = list.child(panel);
            }
            count += 1;
        }
        if count == 0 {
            list = list.child(
                div()
                    .p(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No entries on this computer.", "这台电脑上没有可用条目。")),
            );
        }
        page = page.child(list);
        if current == SectionId::Remote {
            page = page.child(self.render_scoped_remote_tunnels(&host_id, &name, window, cx));
        }
        if matches!(current, SectionId::Remote | SectionId::Permissions) {
            let note = if current == SectionId::Remote {
                t.setting("remote.readOnly.note")
            } else {
                t.setting("computer.readOnly.note")
            };
            page = page.child(
                div()
                    .mt(px(8.))
                    .text_color(t.c("shell-muted"))
                    .text_size(px(t.ui - 1.))
                    .child(note.replace("{{host}}", &name)),
            );
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            id: "A".into(),
            name: "A".into(),
            mark: "WindowsMark",
            generation: Some(3),
            requested: Some(SectionId::Workflows),
            pending: Some(2),
            snapshot: None,
            failed: false,
            program_harness: None,
            program: None,
            pending_program_op: None,
            program_input: None,
            program_input_synced: None,
            program_error_code: None,
        }
    }
    #[test]
    fn password_access_needs_the_same_host_permission_and_connection() {
        let mut s = scope();
        s.requested = Some(SectionId::Permissions);
        s.receive(Ok(
            json!({"hostId":"A","generation":3,"section":"permissions",
                "fields":[
                    {"key":"general.strict-permissions","value":false,"editable":true},
                    {"key":"general.agent-passwords","value":false,"editable":true}
                ]
            }),
        ));
        let request = s.password_request(1).unwrap();
        assert_eq!(request["hostId"], "A");
        assert_eq!(
            request["edit"],
            json!({
                "key": "general.agent-passwords", "before": false, "value": true, "generation": 3
            })
        );
        assert!(s.password_request(0).is_none());
        s.sync_generation(Some(4));
        assert!(s.password_request(1).is_none());
    }

    #[test]
    fn confirmed_disable_is_bound_to_the_running_count_agent_and_connection() {
        let mut s = scope();
        s.requested = Some(SectionId::Agents);
        let mut snapshot = json!({"hostId":"A","generation":3,"section":"agents",
            "fields":[
                {"key":"agents.agents","item":"claude-code","label":"Claude Code","value":true,"editable":true},
                {"key":"agents.agents","item":"codex","label":"Work Codex","value":true,"editable":true},
                {"key":"general.default-agent","value":null,"editable":true,"choices":[{"value":"codex","label":"Work Codex"}]}
            ], "confirmDisable":{"item":"codex","running":1}
        });
        s.receive(Ok(snapshot.clone()));
        assert!(
            s.data(SectionId::Agents, Some((1, json!("false"))))
                .is_none()
        );
        assert!(
            s.data(SectionId::Agents, Some((2, json!("claude-code"))))
                .is_none()
        );
        assert!(
            s.data(SectionId::Agents, Some((2, json!("codex"))))
                .is_some()
        );
        let (name, count, first) = s.pending_disable().unwrap();
        assert_eq!((name.as_str(), count), ("Work Codex", 1));
        assert_eq!(
            first["edit"],
            json!({"key":"agents.agents","item":"codex","before":true,"value":false,"generation":3,"confirmedRunning":1})
        );
        snapshot["confirmDisable"]["running"] = json!(2);
        s.receive(Ok(snapshot.clone()));
        assert_ne!(s.pending_disable().unwrap().2, first);
        snapshot["confirmDisable"]["item"] = json!("missing");
        s.receive(Ok(snapshot));
        assert!(s.pending_disable().is_none());
        s.sync_generation(Some(4));
        assert!(s.pending_disable().is_none());
    }

    #[test]
    fn remote_search_only_matches_visible_items_on_the_selected_computer() {
        let mut s = scope();
        s.requested = Some(SectionId::Agents);
        s.receive(Ok(json!({"hostId":"A","generation":3,"section":"agents","fields":[
            {"key":"agents.agents","item":"opaque-id","label":"Studio Codex","value":true,"editable":true}
        ]})));
        let t = crate::ui::Theme {
            dark: false,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut results = super::super::SearchResults::default();
        results.add_item(
            &["studio"],
            "memory.entries",
            catalog::Candidate::new("local", "Studio local", ""),
        );
        assert_eq!(results.hits.len(), 1);
        s.search(&["studio"], &mut results, t);
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].item.as_ref().unwrap().id, "opaque-id");
        assert_eq!(results.per_section[SectionId::Memory.index()], 0);
        s.search(&["opaque-id"], &mut results, t);
        assert!(results.hits.is_empty());
        s.disconnected();
        s.search(&["studio"], &mut results, t);
        assert!(results.hits.is_empty());
        assert_eq!(
            t.setting("agents.enable.confirmBody_one"),
            t.setting("agents.enable.confirmBody_other")
        );
    }

    #[test]
    fn host_reconnect_discards_old_fields_and_late_responses() {
        let mut scope = scope();
        assert!(!scope.sync_generation(Some(3)));
        assert!(scope.pending(2));
        let raw = json!({"hostId":"A","generation":3,"section":"workflows","fields":[{"key":"agents.workflow-enabled","editable":true,"value":true}]});
        scope.receive(Ok(raw.clone()));
        scope.pending = Some(9);
        assert!(scope.sync_generation(Some(4)));
        assert!(!scope.pending(9));
        assert!(scope.snapshot.is_none() && scope.requested.is_none());
        scope.requested = Some(SectionId::Workflows);
        scope.receive(Ok(raw));
        assert!(scope.failed && scope.snapshot.is_none());
        assert!(scope.sync_host(&[]));
        assert!(scope.data(SectionId::Workflows, None).is_none());
    }
    #[test]
    fn response_is_bound_to_the_request_and_computer() {
        let mut s = scope();
        assert!(!s.pending(0));
        assert!(!s.pending(1));
        assert!(s.pending(2));
        let mut raw = json!({"hostId":"B","generation":3,"section":"workflows","fields":[{"key":"agents.workflow-enabled","editable":true,"value":true}]});
        s.receive(Ok(raw.clone()));
        assert!(s.failed);
        assert!(
            s.data(SectionId::Workflows, Some((0, json!(false))))
                .is_none()
        );
        raw["hostId"] = json!("A");
        s.receive(Ok(raw));
        assert!(!s.failed);
        let request = s
            .data(SectionId::Workflows, Some((0, json!(false))))
            .unwrap();
        assert_eq!(
            request,
            json!({"action":"hostSettings","hostId":"A","section":"workflows","edit":{"key":"agents.workflow-enabled","generation":3,"before":true,"value":false}})
        );
        assert_eq!(section_code(SectionId::SshServers), "ssh-servers");
        assert_eq!(section_code(SectionId::Conversation), "conversation");
        assert!(
            s.data(SectionId::Devtools, Some((0, json!(false))))
                .is_none()
        );
        s.disconnected();
        assert!(
            s.data(SectionId::Workflows, Some((0, json!(false))))
                .is_none()
        );
    }

    #[test]
    fn remote_direct_fields_format_localized_values_and_match_search() {
        let mut s = scope();
        s.requested = Some(SectionId::Remote);
        s.receive(Ok(json!({
            "hostId": "A",
            "generation": 3,
            "section": "remote",
            "fields": [
                {"key": "remote.direct", "value": true, "editable": false},
                {"key": "remote.direct-web", "value": true, "editable": false},
                {"key": "remote.direct-port", "value": "unset", "editable": false},
                {"key": "remote.direct-listen", "value": "all", "editable": false}
            ]
        })));
        let en = crate::ui::Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = crate::ui::Theme { zh: true, ..en };
        let fields = &s.snapshot.as_ref().unwrap().fields;
        assert_eq!(
            fields[2].display_text(en),
            en.setting("remote.direct.port.unset")
        );
        assert_eq!(
            fields[2].display_text(zh),
            zh.setting("remote.direct.port.unset")
        );
        assert_eq!(
            fields[3].display_text(en),
            en.setting("remote.direct.listen.all")
        );
        assert_eq!(
            fields[3].display_text(zh),
            zh.setting("remote.direct.listen.all")
        );

        let none_field: Field = serde_json::from_value(json!({
            "key": "remote.direct-listen",
            "value": "none",
            "editable": false
        }))
        .unwrap();
        assert_eq!(
            none_field.display_text(en),
            en.setting("remote.direct.listen.none")
        );
        let picked_field: Field = serde_json::from_value(json!({
            "key": "remote.direct-listen",
            "value": "picked",
            "display": "en0, 10.0.0.5",
            "editable": false
        }))
        .unwrap();
        assert_eq!(picked_field.display_text(en), "en0, 10.0.0.5");

        let mut results = super::super::SearchResults::default();
        s.search(&["listen"], &mut results, en);
        assert!(
            results
                .hits
                .iter()
                .any(|hit| hit.section == SectionId::Remote && hit.key == "remote.direct-listen")
        );
        let mut web_results = super::super::SearchResults::default();
        s.search(&["lan", "http"], &mut web_results, en);
        assert!(
            web_results
                .hits
                .iter()
                .any(|hit| hit.section == SectionId::Remote && hit.key == "remote.direct-web")
        );
    }

    #[test]
    fn remote_harness_program_requests_are_bound_and_errors_stay_inline() {
        let mut s = scope();
        s.requested = Some(SectionId::Harnesses);
        s.receive(Ok(json!({
            "hostId": "A",
            "generation": 3,
            "section": "harnesses",
            "fields": [{
                "key": "harnesses.installed",
                "item": "zcode",
                "label": "ZCode",
                "value": "1.2.0",
                "editable": true,
                "canChooseProgram": true,
                "missingCustomProgram": true,
                "hasFoundProgram": true
            }]
        })));
        let field = &s.snapshot.as_ref().unwrap().fields[0];
        assert!(field.can_choose_program);
        assert!(field.missing_custom_program);
        assert!(field.has_found_program);
        assert_eq!(
            s.harness_program_data("zcode", "read", None),
            Some(json!({
                "action": "hostSettings",
                "hostId": "A",
                "section": "harnesses",
                "edit": {
                    "generation": 3,
                    "key": "harnesses.program",
                    "item": "zcode",
                    "op": "read"
                }
            }))
        );
        assert!(s.harness_program_data("unknown", "read", None).is_none());
        assert!(
            s.harness_program_data("zcode", "set", Some("   "))
                .is_none()
        );
        assert_eq!(
            s.harness_program_data("zcode", "set", Some(" /opt/zcode.cjs ")),
            Some(json!({
                "action": "hostSettings",
                "hostId": "A",
                "section": "harnesses",
                "edit": {
                    "generation": 3,
                    "key": "harnesses.program",
                    "item": "zcode",
                    "op": "set",
                    "path": "/opt/zcode.cjs"
                }
            }))
        );

        // Inline error preserves snapshot and surfaces localized message without wiping page.
        s.program_harness = Some("zcode".into());
        s.pending_program_op = Some(("zcode".into(), "set"));
        s.receive(Err("invalid_path".into()));
        assert!(!s.failed);
        assert!(s.snapshot.is_some());
        assert_eq!(
            s.program_error_code,
            Some(("invalid_path".to_owned(), "set"))
        );

        // Successful program read populates program details and clears error.
        s.pending_program_op = Some(("zcode".into(), "read"));
        s.receive(Ok(json!({
            "hostId": "A",
            "generation": 3,
            "section": "harnesses",
            "fields": [{
                "key": "harnesses.installed",
                "item": "zcode",
                "label": "ZCode",
                "value": "1.2.0",
                "editable": true,
                "canChooseProgram": true,
                "customProgram": true
            }],
            "program": {
                "harnessId": "zcode",
                "command": "zcode",
                "onPath": true,
                "canChoose": true,
                "customProgram": true,
                "kettuCopy": false,
                "path": "/opt/zcode.cjs",
                "overridePath": "/opt/zcode.cjs",
                "movedTo": null,
                "foundPath": "/usr/local/bin/zcode",
                "missingPath": "/opt/old/zcode.cjs",
                "version": "1.2.0",
                "method": "npm",
                "envVariable": null,
                "problemKind": null,
                "problemReason": null,
                "unusedCommand": null,
                "unusedVersion": null,
                "unusedWhyKind": null,
                "unusedWhyDetail": null
            }
        })));
        assert!(s.program_error_code.is_none());
        assert_eq!(
            s.program.as_ref().and_then(|p| p.found_path.as_deref()),
            Some("/usr/local/bin/zcode")
        );

        // Disconnecting discards remote program state.
        s.disconnected();
        assert!(s.program_harness.is_none());
        assert!(s.program.is_none());
        assert!(s.program_error_code.is_none());
    }
}
