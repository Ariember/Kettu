//! Exercise only the read path against a synthetic peer. A picker, filesystem
//! mutation or transfer request would be an unexpected operation in this test.
use crate::{
    Workbench,
    settings::SubPage,
    visual_tests::{
        controls::hit,
        frame,
        input::{check, key},
    },
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn respond(data: &Value) -> Value {
    let host_id = "00000000000000000000000000000001";
    assert_eq!(data["hostId"], host_id);
    assert_eq!(data["generation"], 4);
    assert!(data["page"].as_u64().is_some_and(|p| p > 0));
    assert!(data.get("path").is_none());
    let mut response = match data["op"].as_str() {
        Some("open" | "list") => {
            let open = data["op"] == "open";
            if !open {
                assert_eq!(data["revision"], 1);
                assert_eq!(data["index"], 0);
                assert_eq!(data["navigation"], "child");
            }
            let folder = if open {
                "/Users/demo"
            } else {
                "/Users/demo/Documents"
            };
            let rows = if open {
                [
                    ("dir", "Documents"),
                    ("dir", "Downloads"),
                    ("file", "README.md"),
                ]
            } else {
                [
                    ("file", "Getting started.md"),
                    ("file", "Notes.txt"),
                    ("file", "Roadmap.md"),
                ]
            };
            let entries = rows
                .into_iter()
                .map(|(kind, name)| {
                    json!({
                        "kind":kind,"name":name,"size":96,"mtimeMs":1766010300000_i64,
                        "hidden":false,"protected":false,"readable":true,"writable":true,
                    })
                })
                .collect::<Vec<_>>();
            json!({"kind":"directory","folder":folder,"revision":if open{1}else{2},
                "entries":entries,"hidden":false,"roots":["Home","Documents","Downloads","/"],
                "skipped":0,"truncated":false,"writable":true,"parent":true,
            })
        }
        Some("inspect") => {
            assert_eq!(data["revision"], 2);
            assert_eq!(data["index"], 0);
            json!({"kind":"preview","preview":3,"index":0,"format":"text",
                "editable":true,"redacted":false,"text":"# Getting started\n\nThis preview belongs to Studio Mac.\n"})
        }
        Some("dismiss") => json!({"kind":"closed"}),
        _ => panic!("Unexpected file operation requested by the isolated fixture"),
    };
    response["hostId"] = json!(host_id);
    response["page"] = data["page"].clone();
    response["generation"] = json!(4);
    response
}

fn at_detail(app: &Workbench, cx: &gpui::App) -> bool {
    app.overlay == Some(crate::actions::Overlay::Settings)
        && app.fixture_file_selection().is_none()
        && app.computer_file_exit_risks(cx) == (false, false)
        && matches!(&app.settings.subpage,Some(SubPage::HostDetail(id)) if id.ends_with("001"))
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("host-files", cx)))?;
    frame(path, "remote-computer-files-row", cx).await?;
    hit("computer-browse", cx).await?;
    frame(path, "remote-computer-files", cx).await?;
    check(
        view,
        cx,
        "open the connected computer home directory",
        |app, _| app.fixture_file_selection() == Some((1, None, false)),
    )?;
    hit("files-select-0", cx).await?;
    frame(path, "remote-computer-files-child", cx).await?;
    check(
        view,
        cx,
        "the child directory has its own revision",
        |app, _| app.fixture_file_selection() == Some((2, None, false)),
    )?;
    key("mod-f", cx).await?;
    frame(path, "remote-computer-files-find", cx).await?;
    let focused = cx.update(|window, cx| view.read(cx).fixture_filter_focused(window, cx))?;
    check(view, cx, "Find focuses the folder filter", |_, _| focused)?;
    key("r", cx).await?;
    check(view, cx, "Find filters the open folder only", |app, cx| {
        app.fixture_file_filter(cx).as_deref() == Some("r")
            && app.settings.search_query().is_empty()
    })?;
    key("backspace", cx).await?;
    check(view, cx, "the folder filter is clear", |app, cx| {
        app.fixture_file_filter(cx).as_deref() == Some("")
    })?;
    hit("files-select-0", cx).await?;
    frame(path, "remote-computer-files-preview", cx).await?;
    check(
        view,
        cx,
        "the selected text entry has an inline editor",
        |app, _| app.fixture_file_selection() == Some((2, Some(0), true)),
    )?;
    hit("files-inline-editor", cx).await?;
    key("mod-a", cx).await?;
    key("x", cx).await?;
    check(
        view,
        cx,
        "editing the remote preview is an unsaved exit risk",
        |app, cx| {
            app.fixture_file_change(cx) == Some(("x".into(), false))
                && app.computer_file_exit_risks(cx) == (true, false)
        },
    )?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| app.fixture_cancel_computer_quit(window, cx))
    })?;
    frame(path, "remote-computer-files-quit-cancel", cx).await?;
    check(
        view,
        cx,
        "cancelling quit keeps all edits and clears the prompt",
        |app, cx| {
            !app.fixture_quit_pending() && app.fixture_file_change(cx) == Some(("x".into(), false))
        },
    )?;
    key("mod-w", cx).await?;
    frame(path, "remote-computer-files-unsaved", cx).await?;
    check(
        view,
        cx,
        "Close asks before discarding the remote edit",
        |app, cx| app.fixture_file_change(cx) == Some(("x".into(), true)),
    )?;
    key("escape", cx).await?;
    check(view, cx, "Escape cancels discarding", |app, cx| {
        app.fixture_file_change(cx) == Some(("x".into(), false))
    })?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape cannot bypass the discard confirmation",
        |app, cx| app.fixture_file_change(cx) == Some(("x".into(), true)),
    )?;
    hit("files-confirm-action", cx).await?;
    check(
        view,
        cx,
        "only explicit discard releases the dirty editor",
        at_detail,
    )?;
    for key_name in ["mod-w", "escape"] {
        hit("computer-browse", cx).await?;
        check(
            view,
            cx,
            "reopened the same computer's file dialog",
            |app, _| app.fixture_file_selection() == Some((1, None, false)),
        )?;
        key(key_name, cx).await?;
        check(
            view,
            cx,
            "closing a clean dialog keeps Settings on computer detail",
            at_detail,
        )?;
    }
    Ok(())
}
