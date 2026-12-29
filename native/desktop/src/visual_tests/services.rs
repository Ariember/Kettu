//! Render the service-backed views with fixed, non-private responses. The
//! command channel is local to this empty scene; no subprocess can be started.
use super::{frame, host::wait_for};
use crate::{
    Page, Pane, Workbench,
    host::{Host, Request},
    layout::TerminalPlacement,
    settings::SectionId,
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

const PROJECT: &str = "/workspace/Orbit";
mod browser;
mod extensions;
mod pages;
mod permissions;
mod session;
mod sync;
mod system_dialogs;

pub(super) fn desktop_permissions() -> Value {
    system_dialogs::permissions()
}

pub(super) fn project_consents() -> Value {
    system_dialogs::projects()
}

pub(super) fn roles_list() -> Value {
    json!({"roles":[]})
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (host, commands) = Host::fixture();
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.host.is_none() && app.live.is_none() && !app.demo);
            app.host = Some(host);
            app.live = Some(Default::default());
            app.sidebar.host_name = "Orbit Desktop".into();
            app.onboarding = Some(Default::default());
            app.settings.usage_local_scan = false;
            app.settings.strict_command_guard = false;
            cx.notify();
        })
    })?;
    frame(path, "welcome-local", cx).await?;
    super::input::key("enter", cx).await?;
    let initial_check = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(app.onboarding.is_none());
            app.open_live_project("/workspace/Superseded", cx);
            app.open_live_project(PROJECT, cx);
            assert_eq!(app.live_reason(app.active), Some("connecting_project"));
            assert!(commands.is_empty());
            session::load_catalog(app, window, cx);
            assert!(app.live.as_ref().unwrap().agents.is_none());
            app.fixture_update(json!({"op":"agents","discovering":true,"agents":[
                {"id":"antigravity","name":"Google Antigravity","state":"unchecked","models":[],"modes":[]}
            ]}), window, cx);
            assert!(app.live.as_ref().unwrap().discovering);
            let cleanup = commands.try_recv().expect("missing startup session cleanup");
            let Request::Service { service: "sessions", token, data } = cleanup.request else {
                panic!("expected sessions.removeEmpty before opening a project");
            };
            assert_eq!(cleanup.id, 0);
            assert_eq!(data, json!({"action":"removeEmpty","keepHandles":[]}));
            assert!(app.receive_session_controls(cleanup.id,token,&Ok(json!({"action":"removeEmpty","kept":0})),window,cx));
            let open = commands.try_recv().expect("missing startup project");
            assert_eq!(open.id, app.active);
            assert!(matches!(open.request, Request::AddProject {path} if path == PROJECT));
            // Settings can beat the folder acknowledgement. Restoring a
            // previous chat here would redirect the user's explicit choice.
            let settings = commands.try_recv().expect("missing startup preferences");
            let Request::Service { service: "settings", token, data } = settings.request else {
                panic!("expected settings after one project request");
            };
            assert_eq!(data["action"], "get");
            let mut saved = crate::settings_live::capture(&app.settings);
            saved["general"]["defaultAgent"] = json!("antigravity");
            saved["general"]["restoreLastSession"] = json!(true);
            saved["lastSession"] = json!("release");
            app.receive_settings(settings.id, token, Ok(saved), window, cx);
            assert_eq!(app.active, open.id);
            assert!(app.sessions[open.id].is_draft());
            assert!(app.sessions[open.id].live.checking.is_none());
            app.fixture_update(
                json!({"op":"project","id":open.id,"project":{"path":PROJECT,"name":"Orbit","missing":false,"git":true}}),
                window,
                cx,
            );
            assert_eq!(app.sessions[app.active].project, PROJECT);
            let checking = app.sessions[app.active].live.checking.expect("default agent must load before opening the menu");
            assert!(app.composer.open_menu.is_none());
            app.fixture_update(session::agents(), window, cx);
            assert!(!app.live.as_ref().unwrap().discovering);
            assert_eq!(app.live.as_ref().unwrap().agents()[0].id, "codex");
            assert_eq!(app.sessions[app.active].live.checking, Some(checking));
            checking
        })
    })?;
    let tracker = pages::Tracker::default();
    let response_tracker = tracker.clone();
    let reports = system_dialogs::Reports::default();
    let response_reports = reports.clone();
    let developer = system_dialogs::Developer::default();
    let response_developer = developer.clone();
    let weak = view.downgrade();
    cx.spawn(async move |cx| {
        let mut chat = session::Chat::default();
        let mut storage = sync::Storage::default();
        let mut permissions = desktop_permissions();
        let mut connector = browser::Connector::default();
        while let Ok(line) = commands.recv().await {
            let Some(view) = weak.upgrade() else {break};
            let id = line.id;
            if cx.update(|window,cx| view.update(cx,|app,cx|{
                let Request::Service {service,token,data} = line.request else {
                    chat.respond(id, line.request, app, window, cx);
                    return;
                };
                let action = data["action"].as_str().unwrap_or("");
                match (service,action) {
                    ("sessions","discard" | "prepare" | "attachEarly") => {
                        let reply = match action {
                            "prepare" => {
                                let agent = data["agentId"].as_str().unwrap();
                                assert!(!agent.is_empty());
                                json!({"action":"prepare","prepared":{
                                    "agentId":agent, "projectPath":data["projectPath"],
                                    "preparedHandle":"a".repeat(48),"commandsHandle":"b".repeat(48),
                                    "options":[],"notices":[]
                                }, "reused":false})
                            },
                            "attachEarly" => json!({"action":action,"handle":data["handle"].as_str().unwrap(),"attached":true,"throttled":false}),
                            _ => json!({"action":"discard","discarded":data.get("preparedHandle").is_some()}),
                        };
                        assert!(app.receive_session_controls(id,token,&Ok(reply),window,cx));
                    }
                    ("sessions","reportDrafts") => {
                        let count = data["handles"].as_array().unwrap().len();
                        assert!(app.receive_session_controls(id,token,&Ok(json!({"action":"reportDrafts","count":count})),window,cx));
                    }
                    ("search","search") => app.receive_search(id,token,Ok(session::search()),window,cx),
                    // Fixed synthetic response for Ctrl+K live resource projection (`search/resources`).
                    ("search","resources") => {
                        app.receive_search(id,token,Ok(pages::search_resources(&data)),window,cx)
                    }
                    ("options","list") => app.receive_options(id,token,Ok(session::options()),window,cx),
                    ("options","draft"|"setDraft") => app.receive_options(id,token,Ok(session::draft_options(&data)),window,cx),
                    ("settings", "themeState" | "themeAssets") => {
                        let reply = crate::settings::themes::visual::response(&data);
                        app.receive_settings(id, token, Ok(reply), window, cx);
                    }
                    ("settings","sessionBrowser") => {
                        let reply = match data["command"].as_str() {
                            Some("overview") => json!({"action":"sessionBrowser","command":"overview",
                                "profiles":[],"directConnected":false,"pendingShared":false}),
                            Some("focusSession") => json!({"action":"sessionBrowser","command":"focusSession","ok":true}),
                            Some("state") => json!({"action":"sessionBrowser","rowId":id,"engine":"builtin","connected":false}),
                            Some("listTabs") => json!({"action":"sessionBrowser","command":"listTabs","tabs":[]}),
                            command => panic!("unexpected session browser command {command:?}"),
                        };
                        assert!(app.receive_session_browser(id,token,&Ok(reply),window,cx));
                    }
                    ("hosting","presence") => {
                        let present = data["present"].as_bool().unwrap();
                        app.receive_hosting(id,token,Ok(json!({"ok":true,"present":present})),window,cx);
                    }
                    ("settings","browserConnection") =>
                        app.receive_settings(id,token,Ok(connector.respond(&data)),window,cx),
                    ("settings","desktopUpdate") => app.receive_settings(
                        id,
                        token,
                        Ok(json!({
                            "action": "desktopUpdate",
                            "revision": 1,
                            "current": env!("KETTU_APP_VERSION"),
                            "development": env!("KETTU_APP_VERSION") == "0.0.0",
                            "channel": "stable",
                            "phase": "idle",
                            "mode": "link",
                            "checked": false,
                            "target": null,
                            "progress": null,
                            "canCheck": true,
                            "canDownload": false,
                            "canInstall": false,
                            "canCancel": false,
                            "canReveal": false,
                            "errorCode": null
                        })),
                        window,
                        cx,
                    ),
                    ("settings","get"|"patch") => {
                        response_developer.observe(&data);
                        let saved = crate::settings_live::capture(&app.settings);
                        app.receive_settings(id,token,Ok(saved),window,cx);
                    }
                    ("settings","remember" | "rememberProject") => {
                        app.receive_settings(id, token, Ok(json!({"remembered": true})), window, cx)
                    }
                    // Fixed isolated mock for terminal dock placement/height persistence.
                    ("settings","rememberTerminalDock") => {
                        let obj = data
                            .as_object()
                            .expect("settings/rememberTerminalDock payload object");
                        assert_eq!(
                            obj.len(),
                            2,
                            "unexpected settings/rememberTerminalDock fields: {data}",
                        );
                        assert_eq!(
                            obj.get("action").and_then(Value::as_str),
                            Some("rememberTerminalDock"),
                        );
                        let dock = obj
                            .get("terminalDock")
                            .and_then(Value::as_object)
                            .expect("settings/rememberTerminalDock terminalDock object");
                        assert_eq!(dock.len(), 2, "unexpected terminalDock fields: {data}");
                        let placement = dock
                            .get("placement")
                            .and_then(Value::as_str)
                            .expect("terminalDock placement string");
                        assert!(
                            matches!(placement, "side" | "bottom"),
                            "unexpected terminalDock placement: {placement:?}",
                        );
                        let height = dock
                            .get("height")
                            .and_then(Value::as_u64)
                            .expect("terminalDock height integer");
                        assert!(
                            (140..=2400).contains(&height),
                            "unexpected terminalDock height: {height}",
                        );
                        app.receive_settings(
                            id,
                            token,
                            Ok(json!({
                                "remembered": true,
                                "terminalDock": {
                                    "placement": placement,
                                    "height": height
                                }
                            })),
                            window,
                            cx,
                        );
                    }
                    ("ssh", "get") => {
                        assert_eq!(data, json!({"action": "get"}));
                        app.receive_ssh(
                            id, token, Ok(json!({
                                "revision": 1, "enabled": false, "encryptedSecrets": true,
                                "servers": [], "credentials": [], "audit": [],
                                "activeLeases": 0, "activeForwards": 0,
                            })), window, cx,
                        );
                    }
                    ("settings", "siteVisits") => {
                        assert_eq!(data, json!({"action": "siteVisits", "op":"load"}));
                        app.receive_settings(id, token, Ok(json!({"visits": []})), window, cx);
                    }
                    ("settings", "gitTools") => {
                        assert_eq!(data, json!({"action": "gitTools"}));
                        app.receive_settings(
                            id, token, Ok(json!({
                                "gitFound": true, "gitVersion": "2.48.0",
                                "ghState": "not-installed"
                            })), window, cx,
                        );
                    }
                    ("settings", "developerPaths") => {
                        assert_eq!(data, json!({"action": "developerPaths"}));
                        app.receive_settings(
                            id, token, Ok(json!({"shellPath": null, "worktreeRoot": null})), window, cx,
                        );
                    }
                    ("settings", "systemName") => {
                        assert_eq!(data, json!({"action": "systemName"}));
                        app.receive_settings(id, token, Ok(json!({"system": "Windows 11 · x64"})), window, cx);
                    }
                    ("settings", "desktopFolders") => {
                        assert_eq!(data, json!({"action": "desktopFolders"}));
                        let profile = if cfg!(windows) {
                            r"C:\Kettu\Profile"
                        } else {
                            "/workspace/Kettu/Profile"
                        };
                        app.receive_settings(
                            id,
                            token,
                            Ok(json!({
                                "profile": profile,
                                "scratchRoot": null,
                                "scratchSessionSubdirs": true
                            })),
                            window,
                            cx,
                        );
                    }
                    ("admin", "storageStats") => {
                        assert_eq!(data, json!({"action": "storageStats"}));
                        app.receive_admin(
                            id,
                            token,
                            Ok(json!({
                                "action": "storageStats",
                                "stats": {
                                    "total": 0,
                                    "topLevel": 0,
                                    "lastUserStartedAt": null,
                                    "projectCount": 0,
                                    "projects": [],
                                    "botMainChats": 0,
                                    "botWorkSessions": 0
                                }
                            })),
                            window,
                            cx,
                        );
                    }
                    ("admin", "storageScan") => {
                        assert_eq!(data, json!({"action": "storageScan"}));
                        app.receive_admin(
                            id,
                            token,
                            Ok(json!({
                                "action": "storageScan",
                                "revision": 1,
                                "scan": {
                                    "scannedAt": 1_700_000_000_000u64,
                                    "totalBytes": 0,
                                    "cleanableBytes": 0,
                                    "protectedBytes": 0,
                                    "unavailableBytes": 0,
                                    "categories": []
                                }
                            })),
                            window,
                            cx,
                        );
                    }
                    ("migration", "migration.detect") => {
                        assert_eq!(data, json!({"action": "migration.detect"}));
                        app.receive_migration(
                            id,
                            token,
                            &Ok(json!({
                                "action": "migration.detect",
                                "sources": [],
                                "cache": {
                                    "cached": false,
                                    "version": null,
                                    "sizeBytes": 0,
                                    "verified": false
                                }
                            })),
                            window,
                            cx,
                        );
                    }
                    ("migration", "migration.cacheStatus") => {
                        assert_eq!(data, json!({"action": "migration.cacheStatus"}));
                        app.receive_migration(
                            id,
                            token,
                            &Ok(json!({
                                "action": "migration.cacheStatus",
                                "cache": {
                                    "cached": false,
                                    "version": null,
                                    "sizeBytes": 0,
                                    "verified": false
                                }
                            })),
                            window,
                            cx,
                        );
                    }
                    ("admin", "projectConsents") => {
                        assert_eq!(data, json!({"action":"projectConsents"}));
                        app.receive_admin(id, token, Ok(project_consents()), window, cx);
                    }
                    ("settings", "desktopPermissions") => {
                        assert_eq!(data, json!({"action":"desktopPermissions"}));
                        app.receive_settings(id, token, Ok(permissions.clone()), window, cx);
                    }
                    ("settings", "forgetComputerApp") => {
                        assert_eq!(data, json!({"action":"forgetComputerApp","id":"com.example.reader"}));
                        assert_eq!(permissions["allowedApps"][0]["id"], "com.example.reader");
                        permissions["allowedApps"] = json!([]);
                        app.receive_settings(id, token, Ok(permissions.clone()), window, cx);
                    }
                    ("admin", "artifactConsents") => {
                        assert_eq!(data, json!({"action":"artifactConsents"}));
                        app.receive_admin(id, token, Ok(json!({
                            "action":"artifactConsents","revision":1,"items":[]
                        })), window, cx);
                    }
                    ("settings", "browserSites") => {
                        assert_eq!(data, json!({"action":"browserSites"}));
                        app.receive_settings(id, token, Ok(json!({"revision":1,"sites":[]})), window, cx);
                    }
                    ("access", "list") => {
                        assert_eq!(data, json!({"action":"list"}));
                        app.receive_access(id, token, Ok(super::remote::access_snapshot()), window, cx);
                    }
                    ("roles", "list") => {
                        assert_eq!(data, json!({"action":"list"}));
                        app.receive_roles(id, token, Ok(roles_list()), window, cx);
                    }
                    ("hosting", "status") => {
                        assert_eq!(data, json!({"action":"status"}));
                        app.receive_hosting(id, token, Ok(super::remote::hosting_snapshot()), window, cx);
                    }
                    ("providers", "list") => {
                        assert_eq!(data, json!({"action":"list","catalog":true}));
                        app.receive_providers(id, token, Ok(super::remote::providers_snapshot()), window, cx);
                    }
                    ("settings", "releaseNotes") => {
                        app.receive_settings(id, token, Ok(system_dialogs::release_notes(&data)), window, cx);
                    }
                    ("settings", "networkProxy" | "browserProxy") => {
                        assert_eq!(data, json!({"action":action}));
                        let mode = if action == "networkProxy" { "environment" } else { "follow" };
                        app.receive_settings(id, token, Ok(json!({"mode":mode})), window, cx);
                    }
                    ("settings", "agentDraftReport") => {
                        assert_eq!(data,json!({"action":"agentDraftReport","origin":null,"sessionId":null,"agentId":null,"error":null,"language":app.theme.tr("en","zh-CN")}));
                        app.receive_settings(id,token,Ok(json!({"draft":null,"agent":null,"fallbackFrom":null})),window,cx);
                    }
                    ("settings", "diagnostics") => {
                        app.receive_settings(id, token, Ok(response_reports.respond(&data)), window, cx);
                    }
                    ("settings", "extensionStatus") => {
                        assert_eq!(data, json!({"action": "extensionStatus"}));
                        app.receive_settings(
                            id, token, Ok(json!({
                                "available":0, "review":0, "deferred": 0, "failed":false, "names":"", "byKind":{}
                            })), window, cx,
                        );
                    }
                    ("settings", "broughtSites") => {
                            assert_eq!(data, json!({"action":"broughtSites"}));
                            app.receive_settings(id, token, Ok(json!({"revision":1,"sites":[]})), window, cx);
                        }
                        ("settings", "repositoryStar") => {
                        let operation = data["operation"].as_str().unwrap();
                        assert!(matches!(operation, "prompt" | "status"));
                        assert_eq!(data, json!({"action":"repositoryStar","operation":operation}));
                        let mut status = json!({"gh": false, "starred": false, "revision": 1});
                        if operation == "prompt" {
                            status["card"] = json!(false);
                            status["line"] = json!(false);
                        }
                        app.receive_settings(id, token, Ok(status), window, cx);
                    }
                    ("settings","today") => app.receive_settings(id,token,Ok(json!({
                        "total":48320,"cost":1.84,"unpriced":0,"recorded":true,"logs":[],"scanning":false
                    })),window,cx),
                    // Fixed mock for startup agentsOverview triggered by settings load.
                    ("settings","agentsOverview") => {
                        app.receive_settings(id,token,Ok(pages::agents_overview()),window,cx)
                    }
                    ("account","syncBackends" | "syncStatus") =>
                        app.receive_account(id,token,Ok(storage.respond(&data)),window,cx),
                    ("account","profile" | "status") => app.receive_account(id,token,Ok(json!({
                        "revision":1,"cloud":true,"account":{"state":"signed-out"},
                        "agents":[{"id":"codex","name":"Codex","state":"available"}]
                    })),window,cx),
                    ("usage","load") => app.receive_usage(id,token,Ok(crate::usage_live::fixture::sample_snapshot_json()),window,cx),
                    ("usage","limits") => {
                        let snap = crate::usage_live::fixture::sample_snapshot_json();
                        app.receive_usage(id,token,Ok(json!({
                            "action":"limits",
                            "limits":snap["limits"],
                            "agentNames":snap["agentNames"]
                        })),window,cx);
                    }
                    // Fixed mock for automatic sidebar projects/list read.
                    ("projects","list") => {
                        app.receive_projects(id,token,Ok(pages::projects_list()),cx)
                    }
                    ("projects","folderChange") => {
                        assert_eq!(data, json!({"action":"folderChange"}));
                        app.receive_projects(id,token,Ok(json!({
                            "action":"folderChange","change":{"current":null,"last":null}
                        })),cx)
                    }
                    ("files","agentFolder") => {
                        assert_eq!(data, json!({"action":"agentFolder","project":PROJECT}));
                        app.receive_files(id,token,Ok(json!({"folder":null})),window,cx)
                    }
                    ("files","changes") => {
                        assert_eq!(data, json!({"action":"changes","project":PROJECT}));
                        app.receive_files(id,token,Ok(json!({"files":[],"truncated":false})),window,cx)
                    }
                    ("files","roots") => {
                        assert_eq!(data, json!({"action":"roots","project":PROJECT}));
                        app.receive_files(id,token,Ok(json!({
                            "roots":[{"path":PROJECT,"name":"Orbit","label":"Orbit","isPrimary":true}]
                        })),window,cx)
                    }
                    ("files","list") => app.receive_files(id,token,Ok(json!({
                        "paths":["src/main.rs","src/lib.rs","Cargo.toml","README.md"], "folders":["src"],
                        "ignored":[], "ignoredFolders":[], "externalSymlinks":[], "truncated":false
                    })),window,cx),
                    ("files","read") => app.receive_files(id,token,Ok(json!({
                        "kind":"text","text":"fn main() {\n    println!(\"Hello, Orbit!\");\n}\n",
                        "size":45,"version":"a".repeat(64),"redacted":false
                    })),window,cx),
                    ("git","status") => app.receive_git(id,token,Ok(json!({
                        "kind":"repo","branch":"main","oid":"a".repeat(40),"detached":false,
                        "upstream":{"name":"origin/main","ahead":1,"behind":0},"conflicts":0,"insertions":19,
                        "deletions":6,"files":[
                           {"path":"src/main.rs","status":"modified","insertions":8,"deletions":6},
                           {"path":"README.md","status":"untracked","insertions":11,"deletions":0}
                        ],"omitted":0,"commits":[{"subject":"Add project shell","oid":"a".repeat(40),"pushed":false}]
                    })),window,cx),
                    // Fixed single-repository Orbit response for `git/repositories` triggered by `ensure_git_pane`.
                    ("git","repositories") => {
                        let obj = data.as_object().expect("git/repositories payload object");
                        assert_eq!(obj.len(), 3, "unexpected git/repositories fields: {data}");
                        assert_eq!(obj.get("action").and_then(Value::as_str), Some("repositories"));
                        assert_eq!(obj.get("project").and_then(Value::as_str), Some(PROJECT));
                        assert_eq!(app.live_git.project_path(), PROJECT);
                        assert_ne!(app.live_git.version, 0);
                        assert_eq!(
                            obj.get("version").and_then(Value::as_u64),
                            Some(u64::from(app.live_git.version)),
                        );
                        app.receive_git(
                            id,
                            token,
                            Ok(json!({
                                "rootIsRepo": true,
                                "showSwitcher": false,
                                "repositories": [{
                                    "handle": null,
                                    "name": "Orbit",
                                    "location": null,
                                    "source": "root",
                                    "isRoot": true,
                                    "branch": "main",
                                    "upstream": "origin/main",
                                    "ahead": 1,
                                    "behind": 0,
                                    "changed": 2,
                                    "unborn": false,
                                    "failed": false
                                }],
                                "omitted": 0
                            })),
                            window,
                            cx,
                        );
                    }
                    // Fixed minimal response for composer `git/workspace` on the synthetic Orbit repo.
                    ("git","workspace") => {
                        app.receive_git(id,token,Ok(pages::git_workspace(&data)),window,cx)
                    }
                    ("terminal","list"|"resize") => {
                        let mut screen = terminal(&data);
                        let reply = if action=="list" {json!({"project":PROJECT,"session":null,"action":"list","tabs":[screen]})}
                            else {json!({"project":PROJECT,"session":null,"action":"resize","terminal":"pty"})};
                        app.receive_terminal(id,token,Ok(reply),window,cx);
                        screen["action"]=json!("screen");
                        app.receive_terminal(id,0,Ok(screen),window,cx);
                    }
                    // Fixed mocks for live workbench pages exercised in this empty scene.
                    ("inbox","list") => {
                        app.receive_inbox(id,token,Ok(pages::inbox_list(&data)),window,cx)
                    }
                    ("tasks","list") => {
                        app.receive_tasks(id,token,Ok(pages::tasks_list()),window,cx);
                        response_tracker.mark_tasks_list();
                    }
                    ("reminders","list") => {
                        assert_eq!(data, json!({"action":"list"}));
                        app.receive_reminders(id,token,Ok(json!({
                            "action":"list","supported":true,"reminders":[]
                        })),window,cx)
                    }
                    ("workflows","list") => {
                        app.receive_workflows(id,token,Ok(pages::workflows_list()),window,cx)
                    }
                    ("workflows","read") => {
                        app.receive_workflows(id,token,Ok(pages::workflow_read(&data)),window,cx);
                        response_tracker.mark_workflows_read();
                    }
                    ("artifacts","list") => {
                        app.receive_artifacts(id,token,Ok(pages::artifacts_list()),window,cx)
                    }
                    // Fixed mock for side-chat target agent list loaded by Pane::SideChat.
                    ("sideagents","list") => {
                        app.receive_sideagents(id,token,Ok(pages::sideagents_list()),window,cx)
                    }
                    // Fixed minimal response for automatic `rewind/status` queries on live sessions.
                    ("rewind","status") => {
                        app.receive_rewind(id,token,Ok(pages::rewind_status()),window,cx)
                    }
                    // Fixed empty response for automatic `recovery/returnedPreview` queries on live sessions.
                    ("recovery","returnedPreview") => {
                        let scope = data["scope"].as_str().unwrap_or("session");
                        app.receive_recovery(
                            id,
                            token,
                            Ok(json!({
                                "action": "returnedPreview",
                                "scope": scope,
                                "revision": 1,
                                "supported": true,
                                "drafts": [],
                                "more": false
                            })),
                            window,
                            cx,
                        );
                    }
                    // Fixed isolated mocks for `drafts` contract actions with strict payload shape checks.
                    ("drafts","load") => {
                        let obj = data.as_object().expect("drafts/load payload object");
                        assert_eq!(obj.len(), 1, "unexpected drafts/load fields: {data}");
                        assert_eq!(obj.get("action").and_then(Value::as_str), Some("load"));
                        app.receive_drafts(
                            id,
                            token,
                            Ok(json!({
                                "action": "load",
                                "enabled": true,
                                "draft": null,
                                "stash": []
                            })),
                            window,
                            cx,
                        );
                    }
                    ("drafts","save") => {
                        let obj = data.as_object().expect("drafts/save payload object");
                        assert_eq!(obj.len(), 3, "unexpected drafts/save fields: {data}");
                        assert_eq!(obj.get("action").and_then(Value::as_str), Some("save"));
                        assert!(obj.get("draft").is_some_and(Value::is_string));
                        let stash = obj
                            .get("stash")
                            .and_then(Value::as_array)
                            .expect("drafts/save stash array");
                        assert!(stash.len() <= crate::drafts_live::MAX_STASH_ITEMS);
                        assert!(stash.iter().all(Value::is_string));
                        app.receive_drafts(
                            id,
                            token,
                            Ok(json!({
                                "action": "save",
                                "saved": true
                            })),
                            window,
                            cx,
                        );
                    }
                    ("drafts","clearDraft") => {
                        let obj = data.as_object().expect("drafts/clearDraft payload object");
                        assert_eq!(obj.len(), 1, "unexpected drafts/clearDraft fields: {data}");
                        assert_eq!(obj.get("action").and_then(Value::as_str), Some("clearDraft"));
                        app.receive_drafts(
                            id,
                            token,
                            Ok(json!({
                                "action": "clearDraft",
                                "cleared": true
                            })),
                            window,
                            cx,
                        );
                    }
                    // Fixed preview/discard mocks for single-turn file undo reachability check.
                    // `apply` is intentionally omitted so the test can never write or apply edits.
                    ("turnundo","preview") => {
                        app.receive_turnundo(id,token,Ok(pages::turnundo_preview(&data)),window,cx);
                        response_tracker.mark_turnundo_preview();
                    }
                    ("turnundo","discard") => {
                        app.receive_turnundo(id,token,Ok(pages::turnundo_discard(&data)),window,cx);
                        response_tracker.mark_turnundo_discard();
                    }
                    ("routines","list") => app.receive_routines(id,token,Ok(json!({
                        "routines":[],
                        "problem":null,
                        "timeZone":"UTC",
                        "agents":[],
                        "projects":[]
                    })),window,cx),
                    ("market", _) => app.receive_market(id,token,Ok(extensions::market(action, &data)),window,cx),
                    ("settings", "hostWorkspaces") => app.receive_settings(id, token, Ok(json!({"revision":1,"workspaces":[]})),window,cx),
                    ("settings", "hostFilter") => app.receive_settings(id, token, Ok(json!({"action":action,"filter":data["filter"]})),window,cx),
                    ("hosts", "list") => {
                        assert_eq!(data, json!({"action": "list"}));
                        app.receive_hosts(id, token, Ok(json!({"revision": 1, "hosts": []})), window, cx);
                    }
                    ("bots", _) => app.receive_bots(id,token,Ok(extensions::bots(action, &data)),window,cx),
                    (other_service, other_action) => {
                        panic!(
                            "unexpected service request in visual_tests::services: ({other_service:?}, {other_action:?}) payload={data}"
                        );
                    }
                }
                cx.notify();
            })).is_err(){break}
        }
    }).detach();
    wait_for("settings and usage", view, cx, |app| {
        app.live_settings.loaded() && app.live_settings.today.is_some()
    })
    .await?;
    wait_for(
        "default model and effort before opening the picker",
        view,
        cx,
        |app| {
            let row = &app.sessions[app.active];
            app.composer.open_menu.is_none()
                && row.live.agent_id == "antigravity"
                && row.active_model_name() == Some("neon")
                && row.draft_effort() == Some("High")
                && app.live_reason(app.active).is_none()
        },
    )
    .await?;
    frame(path, "default-model", cx).await?;
    browser::session_tools(path, view, cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let menu = crate::composer::ComposerMenu::Model;
            app.toggle_composer_menu(menu, Default::default(), cx);
            let id = app.active;
            assert!(app.sessions[id].live.checking.is_none());
            let mut update = session::draft_agent(id, initial_check);
            update["agent"]["models"][0] = json!({"id":"new","name":"Added model"});
            app.fixture_update(update, window, cx);
            assert_eq!(
                app.sessions[id].live.picker_agent().unwrap().models[0].id,
                "new"
            );
            app.fixture_update(session::draft_agent(id, initial_check), window, cx);
            assert_eq!(
                app.sessions[id].live.picker_agent().unwrap().models[0].id,
                "carbon"
            );
            assert_eq!(app.composer.open_menu, Some(menu));
            app.toggle_composer_menu(menu, Default::default(), cx);
            app.composer.focus(window, cx);
        })
    })?;
    for (name, section) in [
        ("preferences", SectionId::General),
        ("shortcuts", SectionId::Shortcuts),
        ("account", SectionId::Account),
        ("browser", SectionId::Browser),
        ("developer", SectionId::Devtools),
        ("usage-settings", SectionId::Storage),
        ("advanced", SectionId::Advanced),
        ("about", SectionId::About),
    ] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.settings.open_section(section);
                app.navigate(Page::Settings, window, cx);
                if section == SectionId::Advanced {
                    app.flash_setting("advanced-report", cx);
                }
            })
        })?;
        frame(path, name, cx).await?;
        if section == SectionId::About {
            system_dialogs::notes(path, view, cx).await?;
        } else if section == SectionId::Advanced {
            reports.exercise(path, view, cx).await?;
        } else if section == SectionId::Devtools {
            developer.exercise(path, view, cx).await?;
        } else if section == SectionId::Account {
            sync::exercise(path, view, cx).await?;
        } else if section == SectionId::Browser {
            browser::exercise(path, view, cx).await?;
        }
    }
    permissions::exercise(path, view, cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.close_settings(window, cx);
            app.navigate(Page::Usage, window, cx);
        })
    })?;
    wait_for("usage snapshot", view, cx, |app| {
        app.live_usage.snapshot.is_some()
    })
    .await?;
    frame(path, "usage", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.live_usage.picker = Some((
                crate::usage_live::UsagePicker::Agent,
                gpui::point(gpui::px(720.), gpui::px(96.)),
            ));
            cx.notify();
        })
    })?;
    frame(path, "usage-picker", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.live_usage.picker = None;
            // The test host reports no pooled account, so the frame adds one.
            if let Some(snapshot) = app.live_usage.snapshot.as_mut() {
                let limit = |window: &str, label: &str, used: f64, pool: &str| {
                    crate::usage_live::PlanLimit {
                        window: window.into(),
                        label: label.into(),
                        state: "ok".into(),
                        used_percent: Some(used),
                        resets_at: None,
                        observed_at: 0,
                        pool: Some(pool.into()),
                        amount: None,
                        ..Default::default()
                    }
                };
                snapshot.limits.insert(
                    0,
                    crate::usage_live::PlanCard {
                        id: "antigravity".into(),
                        agent_id: "antigravity".into(),
                        harness_id: "antigravity".into(),
                        agent_name: Some("Google Antigravity".into()),
                        name: "Google Antigravity".into(),
                        tier: Some("AI Ultra".into()),
                        limits: vec![
                            limit("five_hour_gemini", "5-hour · Gemini", 7.0, "Gemini"),
                            limit(
                                "five_hour_claude",
                                "5-hour · Claude & GPT",
                                0.0,
                                "Claude & GPT",
                            ),
                            limit("seven_day_gemini", "Weekly · Gemini", 65.0, "Gemini"),
                            limit(
                                "seven_day_claude",
                                "Weekly · Claude & GPT",
                                52.0,
                                "Claude & GPT",
                            ),
                        ],
                        balances: Vec::new(),
                    },
                );
            }
            app.open_plan_popover(true, cx);
        })
    })?;
    frame(path, "plan-popover", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.open_plan_popover(false, cx);
            if let Some(snapshot) = app.live_usage.snapshot.as_mut() {
                snapshot
                    .limits
                    .retain(|card| card.agent_id != "antigravity");
            }
        })
    })?;
    pages::exercise(path, view, cx, &tracker).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
            app.show_pane(Some(Pane::Surfaces), cx);
            app.focus_surfaces(window, cx);
        })
    })?;
    frame(path, "tools", cx).await?;
    super::input::key("f", cx).await?;
    wait_for("file listing", view, cx, |app| {
        app.live_files.projects.values().any(|ws| ws.tree.is_some())
    })
    .await?;
    frame(path, "tree", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.open_live_file("src/main.rs", true, cx))
        })
    })?;
    wait_for("editor", view, cx, |app| {
        app.live_files.projects.values().any(|ws| {
            matches!(
                ws.documents.get("src/main.rs"),
                Some(crate::files_live::Document::Text(_))
            )
        })
    })
    .await?;
    frame(path, "editor", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(Pane::Git), cx)))?;
    wait_for("changes", view, cx, |app| app.live_git.files().len() == 2).await?;
    frame(path, "changes", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(Pane::Terminal), cx)))?;
    wait_for("terminal output", view, cx, |app| {
        app.live_terminal
            .panels
            .values()
            .any(|p| p.tabs.iter().any(|tab| !tab.screen.lines.is_empty()))
    })
    .await?;
    frame(path, "shell", cx).await?;
    let wide_dock = cx.update(|window, cx| {
        let size = window.viewport_size();
        size.width >= gpui::px(1100.)
            && size.height >= gpui::px(560.)
            && !view.read(cx).layout.narrow
    })?;
    if wide_dock {
        let (tab_id, pty_id) = cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                let panel = app
                    .live_terminal
                    .panels
                    .get(&app.active)
                    .expect("active terminal panel before bottom dock");
                assert_eq!(panel.tabs.len(), 1);
                let tab_id = panel.tabs[0].id;
                let pty_id = panel.tabs[0].info.terminal.clone();
                assert_eq!(pty_id, "pty");
                app.move_terminal_placement(TerminalPlacement::Bottom, window, cx);
                assert_eq!(app.layout.terminal_placement, TerminalPlacement::Bottom);
                assert!(app.terminal_bottom_open());
                assert!(app.terminal_visible());
                assert_eq!(app.pane, Some(Pane::Git));
                (tab_id, pty_id)
            })
        })?;
        frame(path, "terminal-bottom", cx).await?;
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                assert_eq!(app.layout.terminal_placement, TerminalPlacement::Bottom);
                assert!(app.terminal_bottom_open());
                assert!(app.terminal_visible());
                assert_eq!(app.pane, Some(Pane::Git));
                assert_eq!(app.live_git.files().len(), 2);
                let panel = app
                    .live_terminal
                    .panels
                    .get(&app.active)
                    .expect("active terminal panel while docked bottom");
                assert_eq!(panel.tabs.len(), 1);
                assert_eq!(panel.tabs[0].id, tab_id);
                assert_eq!(panel.tabs[0].info.terminal, pty_id);
                assert!(!panel.tabs[0].screen.lines.is_empty());
                app.move_terminal_placement(TerminalPlacement::Side, window, cx);
                assert_eq!(app.layout.terminal_placement, TerminalPlacement::Side);
                assert!(!app.terminal_bottom_open());
                assert!(app.terminal_visible());
                assert_eq!(app.pane, Some(Pane::Terminal));
                let panel = app
                    .live_terminal
                    .panels
                    .get(&app.active)
                    .expect("active terminal panel after returning to side");
                assert_eq!(panel.tabs.len(), 1);
                assert_eq!(panel.tabs[0].id, tab_id);
                assert_eq!(panel.tabs[0].info.terminal, pty_id);
            })
        })?;
    }
    session::exercise(path, view, cx, &tracker).await
}

fn terminal(data: &Value) -> Value {
    json!({
        "project":PROJECT,"session":null,"terminal":"pty","name":"pwsh","busy":false,
        "cols":data["cols"].as_u64().unwrap_or(70),"rows":data["rows"].as_u64().unwrap_or(23),
        "lines":["PS /workspace/Orbit> cargo test","    Finished test profile","running 3 tests","test result: ok. 3 passed; 0 failed","","PS /workspace/Orbit> "],
        "runs":[[1,4,12,2,-1,true],[3,13,15,2,-1,false]],"top":0,"base":0,"cursorX":21,"cursorY":5,
        "applicationCursor":false,"bracketedPaste":false
    })
}
