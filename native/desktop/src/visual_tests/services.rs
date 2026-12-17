//! Render the service-backed views with fixed, non-private responses. The
//! command channel is local to this empty scene; no subprocess can be started.
use super::{frame, host::wait_for};
use crate::{
    Page, Pane, Workbench,
    host::{Host, Request, live::Project},
    settings::SectionId,
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

const PROJECT: &str = "/workspace/Orbit";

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
            let live = app.live.get_or_insert_default();
            live.projects.push(Project {
                path: PROJECT.into(),
                name: "Orbit".into(),
                missing: false,
            });
            app.sessions[app.active].project = PROJECT.to_owned();
            app.settings.usage_local_scan = false;
            app.settings.strict_command_guard = false;
            app.load_live_settings(cx);
            cx.notify();
        })
    })?;
    let weak = view.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(line) = commands.recv().await {
            let Some(view) = weak.upgrade() else {break};
            let Request::Service {service,token,data} = line.request else {break};
            let id = line.id;
            if cx.update(|window,cx| view.update(cx,|app,cx|{
                let action = data["action"].as_str().unwrap_or("");
                match (service,action) {
                    ("settings","get"|"patch") => {
                        let saved = crate::settings_live::capture(&app.settings);
                        app.receive_settings(id,token,Ok(saved),window,cx);
                    }
                    ("settings","today") => app.receive_settings(id,token,Ok(json!({
                        "total":48320,"cost":1.84,"unpriced":0,"recorded":true,"logs":[],"scanning":false
                    })),window,cx),
                    ("account","status") => app.receive_account(id,token,Ok(json!({
                        "revision":1,"cloud":true,"account":{"state":"signed-out"},
                        "agents":[{"id":"codex","name":"Codex","state":"available"}]
                    })),window,cx),
                    ("usage","load") => app.receive_usage(id,token,Ok(crate::usage_live::fixture::sample_snapshot_json()),window,cx),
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
                    ("terminal","list"|"resize") => {
                        let mut screen = terminal(&data);
                        let reply = if action=="list" {json!({"project":PROJECT,"session":null,"action":"list","tabs":[screen]})}
                            else {json!({"project":PROJECT,"session":null,"action":"resize","terminal":"pty"})};
                        app.receive_terminal(id,token,Ok(reply),window,cx);
                        screen["action"]=json!("screen");
                        app.receive_terminal(id,0,Ok(screen),window,cx);
                    }
                    _ => return,
                }
                cx.notify();
            })).is_err(){break}
        }
    }).detach();
    wait_for("settings and usage", view, cx, |app| {
        app.live_settings.loaded() && app.live_settings.today.is_some()
    })
    .await?;
    for (name, section) in [
        ("preferences", SectionId::General),
        ("account", SectionId::Account),
        ("developer", SectionId::Devtools),
        ("usage-settings", SectionId::Usage),
    ] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.settings.open_section(section);
                app.navigate(Page::Settings, window, cx);
            })
        })?;
        frame(path, name, cx).await?;
    }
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
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
            app.show_pane(Some(Pane::Files), cx);
        })
    })?;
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
    Ok(())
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
