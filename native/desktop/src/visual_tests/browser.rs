//! Isolated desktop controls with a real blank WebView2 and no network or agent.
use super::{
    controls::{bounds, hit},
    frame,
    input::{check, key},
    wait_for_frame,
};
use crate::{
    Message, Pane, Workbench,
    host::{Host, Request},
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::json;
use std::path::Path;

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (mut host, commands) = Host::fixture();
    host.ready = true;
    let id = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.live.is_none() && app.host.is_none() && !app.demo);
            app.live = Some(Default::default());
            app.host = Some(host);
            let id = app.active;
            app.sessions[id].project = "local-project".into();
            cx.notify();
            id
        })
    })?;
    wait_for_frame("local draft", cx).await?;
    hit("toggle-panel", cx).await?;
    frame(path, "surfaces-draft", cx).await?;
    let terminal = bounds("surface-terminal")?;
    let browser = bounds("surface-browser")?;
    let files = bounds("surface-files")?;
    assert_eq!(terminal.top(), browser.top());
    assert!(terminal.right() < browser.left());
    assert!(bounds("surface-computer").is_err());
    assert!(bounds("surface-board").is_err());
    key("right", cx).await?;
    check(view, cx, "page follows terminal", |app, _| {
        app.surface_selected() == Some(Pane::Browser)
    })?;
    key("right", cx).await?;
    check(view, cx, "files follows page in the grid", |app, _| {
        app.surface_selected() == Some(Pane::Files)
    })?;
    key("end", cx).await?;
    key("right", cx).await?;
    check(view, cx, "wrap past unavailable draft tools", |app, _| {
        app.surface_selected() == Some(Pane::Terminal)
    })?;
    key("down", cx).await?;
    let below = if files.top() == terminal.top() {
        Pane::Git
    } else {
        Pane::Files
    };
    check(view, cx, "down keeps the column", |app, _| {
        app.surface_selected() == Some(below)
    })?;
    if bounds("expand-pane").is_ok() {
        hit("expand-pane", cx).await?;
        frame(path, "surfaces-wide", cx).await?;
        assert_eq!(
            bounds("surface-terminal")?.top(),
            bounds("surface-files")?.top()
        );
        hit("expand-pane", cx).await?;
        hit("add-pane", cx).await?;
    }
    key("p", cx).await?;
    check(view, cx, "open a page before sending", |app, _| {
        app.pane == Some(Pane::Browser) && app.sessions[id].is_draft()
    })?;
    frame(path, "browser-empty", cx).await?;
    check(
        view,
        cx,
        "address field starts without WebView2",
        |app, _| !app.has_builtin_webview_worker(),
    )?;
    hit("builtin-address", cx).await?;
    key("a", cx).await?;
    key("enter", cx).await?;
    wait_for_frame("address submitted", cx).await?;
    let expect_action = |op: &str| {
        let data = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|line| {
                if let Request::Service {
                    service: "settings",
                    data,
                    ..
                } = line.request
                    && line.id == id
                    && data["command"] == "builtin"
                {
                    Some(data)
                } else {
                    None
                }
            })
            .expect("missing browser action");
        assert_eq!(data["op"], op);
        data
    };
    let navigation = expect_action("navigate");
    assert_eq!(navigation["url"], "a");
    assert_eq!(navigation["draft"], true);
    let push = |generation: u64, op: &str, control: &str, cx: &mut AsyncWindowContext| {
        cx.update(|window,cx|view.update(cx,|app,cx|{
            let frame=json!({"event":"builtinBrowser","generation":generation,"title":format!("Page {generation}"),"op":op,"control":control,"seq":1});
            assert!(app.receive_session_browser(id,0,&Ok(frame),window,cx));
        }))
    };
    push(1, "create", "", cx)?;
    push(1, "state", "private", cx)?;
    wait_for_frame("private draft page", cx).await?;
    assert!(bounds("builtin-share").is_err());
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.sessions[id].append([Message::User("Check the local form".into())]);
            cx.notify();
        })
    })?;
    wait_for_frame("started session", cx).await?;
    bounds("builtin-share")?;
    push(1, "state", "agent", cx)?;
    frame(path, "browser-agent", cx).await?;
    hit("builtin-takeOver", cx).await?;
    expect_action("takeOver");
    push(1, "state", "you", cx)?;
    frame(path, "browser-user", cx).await?;
    hit("builtin-handBack", cx).await?;
    expect_action("handBack");
    hit("builtin-new", cx).await?;
    assert_eq!(expect_action("new")["generation"], 1);
    push(2, "blank", "private", cx)?;
    check(view, cx, "first page still owns its worker", |app, _| {
        app.has_builtin_webview_worker()
    })?;
    frame(path, "browser-tabs", cx).await?;
    hit("builtin-tab-0", cx).await?;
    wait_for_frame("tab selected", cx).await?;
    hit("builtin-close", cx).await?;
    assert_eq!(expect_action("close")["generation"], 1);
    push(1, "close", "", cx)?;
    wait_for_frame("neighbor selected", cx).await?;
    check(view, cx, "blank tab keeps no WebView2 worker", |app, _| {
        !app.has_builtin_webview_worker()
    })?;
    hit("builtin-share", cx).await?;
    assert_eq!(expect_action("share")["generation"], 2);
    push(2, "create", "", cx)?;
    push(2, "state", "idle", cx)?;
    check(view, cx, "sharing starts a fresh worker", |app, _| {
        app.has_builtin_webview_worker()
    })?;
    push(2, "close", "", cx)?;
    check(view, cx, "last close releases the worker", |app, _| {
        !app.has_builtin_webview_worker()
    })?;
    Ok(())
}
