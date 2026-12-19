//! A host selected inside Settings is independent of the active session and
//! never installs a remote snapshot into the window's local preferences.
use super::{
    SectionId, catalog,
    controls::{
        card, first_group_head, group_head, inline_select_menu, page_header, row_label,
        secondary_btn, select_trigger, setting_content, switch_btn,
    },
};
use crate::{
    Workbench,
    hosts_live::{HostConnState, HostItem, platform_icon},
    ui::{col, row},
};
use gpui::{Context, Div, Window, div, prelude::*, px};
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
    fn label(&self, t: crate::ui::Theme) -> &str {
        if self.localized {
            t.setting(&self.label)
        } else {
            &self.label
        }
    }
}

#[derive(Debug, Deserialize)]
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
                    .map(|c| c.label(t).to_owned())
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
        }
    }

    pub(crate) fn pending(&self, token: u32) -> bool {
        token != 0 && self.pending == Some(token)
    }

    pub(crate) fn receive(&mut self, result: Result<Value, String>) {
        self.pending = None;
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
        self.snapshot = snapshot;
    }

    pub(crate) fn disconnected(&mut self) {
        self.generation = None;
        self.requested = None;
        self.failed = true;
        self.pending = None;
        self.snapshot = None;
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
}

fn section_code(section: SectionId) -> String {
    format!("{section:?}").to_ascii_lowercase()
}

fn page_description(t: crate::ui::Theme, section: SectionId, name: &str) -> String {
    let text = match section {
        SectionId::Remote => t.setting("pages.remote_web"),
        SectionId::Agents => t.setting("pages.agents_web"),
        SectionId::Roles => t.setting("pages.roles_web"),
        SectionId::Harnesses => t.setting("pages.harnesses"),
        SectionId::Providers => t.setting("pages.providers_web"),
        SectionId::Memory => t.setting("pages.memory_web"),
        SectionId::Workflows => t.setting("pages.workflows_web"),
        SectionId::Bots => t.setting("pages.bots_web"),
        SectionId::Devtools => t.setting("pages.devtools_web"),
        SectionId::Permissions => t.setting("pages.permissions_web"),
        SectionId::Artifacts => t.setting("pages.artifactsSection"),
        SectionId::Usage => t.setting("usage:settings.description"),
        SectionId::Storage => t.setting("pages.storage_web"),
        SectionId::Advanced => t.setting("pages.advanced_web"),
        _ => return name.to_owned(),
    };
    text.replace("{{host}}", name)
}

impl Workbench {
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

    pub(super) fn render_scoped_settings(
        &mut self,
        _window: &mut Window,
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
        let name = host.map_or_else(|| scope.name.clone(), |h| h.name.clone());
        let mut page = col().child(page_header(
            t,
            current.title(t),
            &page_description(t, current, &name),
        ));
        if !online {
            let scope = self.settings.host_scope.as_mut().expect("scoped section");
            scope.disconnected();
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
            let id = meta.id;
            let is_app = field.key == "computer-use.allowed-apps";
            let label = if is_app && field.item.is_none() {
                t.setting("computer.allowedApps.none")
            } else {
                field.label.as_deref().unwrap_or(&meta.title)
            };
            let hint = if is_app {
                Some(
                    field
                        .display
                        .as_deref()
                        .unwrap_or_else(|| t.setting("computer.allowedApps.description")),
                )
            } else if field.key == "terminal.shell" && field.value == "windows" {
                Some(t.setting("terminal.shell.descriptionWindows"))
            } else if field.label.is_some() {
                None
            } else {
                (!meta.description.is_empty()).then_some(meta.description.as_str())
            };
            let control = if is_app {
                if field.item.is_some() && field.editable && !pending {
                    let expected = scope.data(current, Some((i, json!(false))));
                    secondary_btn(
                        t,
                        ("scope-remove-allowed", i),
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
                let options: Vec<_> = field
                    .choices
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (i, o.label(t), None))
                    .collect();
                let selected = field.choices.iter().position(|o| o.value == field.value);
                let label = selected.map(|i| field.choices[i].label(t)).unwrap_or("—");
                let values = field
                    .choices
                    .iter()
                    .map(|o| o.value.clone())
                    .collect::<Vec<_>>();
                col()
                    .child(select_trigger(
                        t,
                        id,
                        self.settings.open_menu,
                        None,
                        label,
                        cx,
                    ))
                    .when(self.settings.open_menu == Some(id), |el| {
                        el.child(inline_select_menu(
                            t,
                            id,
                            selected.unwrap_or(usize::MAX),
                            &options,
                            cx,
                            move |app, next, _, cx| {
                                if let Some(next) = values.get(next) {
                                    app.request_host_settings(Some((i, next.clone())), cx);
                                }
                            },
                        ))
                    })
                    .into_any_element()
            } else if let Some(on) = field.value.as_bool() {
                switch_btn(
                    t,
                    ("scoped-setting", i),
                    on,
                    !field.editable || pending,
                    cx,
                    move |app, _, cx| app.request_host_settings(Some((i, json!(!on))), cx),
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
        }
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
        assert!(s.data(SectionId::Bots, Some((0, json!(false)))).is_none());
        s.disconnected();
        assert!(
            s.data(SectionId::Workflows, Some((0, json!(false))))
                .is_none()
        );
    }
}
