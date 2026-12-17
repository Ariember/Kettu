//! Opt-in end-to-end check. Only the initial, empty frame may be captured.
//! The actual Node child gets a private temporary profile before its first RPC.
use super::{host::wait_for, input::key};
use crate::{Page, Pane, Workbench, files_live::Document, host::Request, terminal_live::Action};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::json;
use std::{fs, io, path::Path, process::Command};

pub(super) async fn exercise(view: &Entity<Workbench>, cx: &mut AsyncWindowContext) -> Result<()> {
    let profile = tempfile::tempdir()?;
    let project = profile.path().join("desktop-test");
    fs::create_dir(&project)?;
    fs::write(project.join("sample.txt"), "hello\n")?;
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git.env_remove(key);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        git.creation_flags(0x08000000);
    }
    if !git
        .current_dir(&project)
        .args(["init", "--quiet", "-b", "main"])
        .output()?
        .status
        .success()
    {
        return Err(io::Error::other("Could not initialize the isolated repository").into());
    }
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.connect_isolated_host(&profile, window, cx)
        })
    })?;
    let result = check(&project, view, cx).await;
    let exited = cx.update(|_, cx| view.read(cx).stop_isolated_host())?;
    let _ = exited.recv().await;
    profile.close()?;
    result
}

fn document(app: &Workbench) -> Option<&crate::files_live::Text> {
    app.live_files.projects.values().find_map(|workspace| {
        match workspace.documents.get("sample.txt")? {
            Document::Text(text) => Some(text),
            _ => None,
        }
    })
}

async fn check(
    project: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    wait_for("live preferences and account", view, cx, |app| {
        app.live_settings.loaded()
            && app.live_settings.today.is_some()
            && app.live_account_status_label() == app.theme.tr("Not signed in", "未登录")
    })
    .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(!app.settings.usage_local_scan);
            app.settings.terminal_font_size = 14;
            app.sync_live_settings(cx);
            app.navigate(Page::Usage, window, cx);
        })
    })?;
    wait_for("live usage", view, cx, |app| {
        app.live_usage.snapshot.is_some()
    })
    .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(!app.live_settings.failed);
            app.navigate(Page::Chat, window, cx);
            assert!(app.send_host(
                Request::AddProject {
                    path: project.to_str().unwrap().to_owned()
                },
                cx
            ));
        })
    })?;
    wait_for("temporary project", view, cx, |app| {
        !app.sessions[app.active].project.is_empty()
    })
    .await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(Pane::Files), cx)))?;
    wait_for("live file list", view, cx, |app| {
        app.live_files.projects.values().any(|w| w.tree.is_some())
    })
    .await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.open_live_file("sample.txt", true, cx))
        })
    })?;
    wait_for("live editor", view, cx, |app| document(app).is_some()).await?;
    cx.update(|window, cx| {
        let editor = document(view.read(cx)).unwrap().editor.clone();
        editor.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    })?;
    key("mod-a", cx).await?;
    key("x", cx).await?;
    wait_for("dirty editor", view, cx, |app| {
        document(app).is_some_and(|doc| doc.dirty)
    })
    .await?;
    key("mod-s", cx).await?;
    wait_for("file save", view, cx, |app| {
        document(app).is_some_and(|doc| !doc.dirty && doc.error.is_none())
    })
    .await?;
    if fs::read_to_string(project.join("sample.txt"))? != "x" {
        return Err(io::Error::other("Saved file differs from the editor").into());
    }
    cx.update(|_, cx| view.update(cx, |app, cx| app.show_pane(Some(Pane::Git), cx)))?;
    wait_for("live Git changes", view, cx, |app| {
        app.live_git
            .files()
            .iter()
            .any(|file| file.path == "sample.txt")
    })
    .await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.new_terminal_tab(cx)))?;
    wait_for("live PTY", view, cx, |app| {
        app.live_terminal
            .panels
            .get(&app.active)
            .is_some_and(|p| p.focused().is_some())
    })
    .await?;
    let tab = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let tab = app.live_terminal.panels[&app.active].focused();
            app.terminal_request(
                Action::Input,
                tab,
                json!({"text":"echo GPUI_TEST_OK\r"}),
                cx,
            );
            tab
        })
    })?;
    wait_for("live terminal output", view, cx, |app| {
        app.live_terminal.panels[&app.active]
            .tabs
            .iter()
            .any(|tab| {
                tab.screen
                    .lines
                    .iter()
                    .any(|line| line.trim() == "GPUI_TEST_OK")
            })
    })
    .await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.terminal_request(Action::Kill { close_panel: false }, tab, json!({}), cx);
        })
    })?;
    wait_for("PTY cleanup", view, cx, |app| {
        app.live_terminal.panels[&app.active].tabs.is_empty()
    })
    .await?;
    println!("GPUI live services passed in an isolated profile.");
    Ok(())
}
