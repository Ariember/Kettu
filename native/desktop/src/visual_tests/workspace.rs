//! Opt-in end-to-end check. Only the initial, empty frame may be captured.
//! The actual Node child gets a private temporary profile before its first RPC.
use super::{host::wait_for, input::key};
use crate::{Page, Pane, Workbench, files_live::Document, terminal_live::Action};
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
    let executor = cx.update(|_, cx| {
        view.update(cx, |app, cx| app.prepare_isolated_host(&profile, cx));
        cx.background_executor().clone()
    })?;
    executor.timer(std::time::Duration::from_millis(100)).await;
    cx.update(|_, cx| assert!(view.read(cx).host.is_none()))?;
    key("enter", cx).await?;
    if !cx.update(|_, cx| {
        let app = view.read(cx);
        app.onboarding.is_none() && app.host.is_some()
    })? {
        return Err(io::Error::other("Enter did not connect from the welcome screen").into());
    }
    let result = check(&project, view, cx).await;
    let exited = cx.update(|_, cx| view.read(cx).stop_isolated_host())?;
    exited.recv().await?.map_err(io::Error::other)?;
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
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.open_live_project(project.to_str().unwrap(), cx)
        })
    })?;
    wait_for("temporary project", view, cx, |app| {
        !app.sessions[app.active].project.is_empty()
    })
    .await?;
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
        })
    })?;
    for pinned in [true, false] {
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                let path = &app.sessions[app.active].project;
                let target = app.live.as_ref().unwrap().project_pin_target(path).unwrap();
                app.change_project_pin(&target, cx);
            })
        })?;
        wait_for("project pin acknowledgement", view, cx, |app| {
            let live = app.live.as_ref().unwrap();
            let path = &app.sessions[app.active].project;
            !live.project_pin_pending(path)
                && live
                    .project(path)
                    .is_some_and(|project| project.pinned_at().is_some() == pinned)
        })
        .await?;
    }
    // A new chat must be able to mention a file before the Files pane has
    // ever been opened. Complete by keyboard without submitting the draft.
    cx.update(|window, cx| view.update(cx, |app, cx| app.composer.focus(window, cx)))?;
    for stroke in ["@", "s", "a", "m"] {
        key(stroke, cx).await?;
    }
    wait_for("file mention results", view, cx, |app| {
        app.live_files.projects.values().any(|workspace| {
            workspace.mentions("sam").is_ok_and(|matches| {
                matches.is_some_and(|rows| rows.paths.iter().any(|p| p.as_ref() == "sample.txt"))
            })
        })
    })
    .await?;
    key("tab", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert_eq!(app.composer.value(cx), "@sample.txt ");
            assert!(app.composer.open_menu.is_none());
            assert!(app.sessions[app.active].is_draft());
            app.composer.set_value(String::new(), window, cx);
        })
    })?;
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
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.attach_paths(app.active, vec![project.join("sample.txt")], cx);
        })
    })?;
    wait_for("project file in composer", view, cx, |app| {
        app.composer.has_selected_file("sample.txt")
    })
    .await?;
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
