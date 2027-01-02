//! Isolated desktop controls with a real blank WebView2 and no network or agent.
use super::{
    controls::{bounds, hit},
    frame,
    input::{check, key, mouse},
    wait_for_frame,
};
use crate::{
    Message, Pane, Workbench,
    host::{Host, Request},
};
use gpui::{AsyncWindowContext, Entity, MouseButton, Result};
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

    const ROOT: &str = "E:/workspace/Orbit";
    const FILE: &str = "docs/guide.md#L12";
    const WEB: &str = "https://docs.example.org/guide#quickstart";
    let draft = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            app.live.as_mut().unwrap().projects.push(
                serde_json::from_value(json!({"path":ROOT,"name":"Orbit","missing":false}))
                    .unwrap(),
            );
            app.sessions[id].project = ROOT.into();
            app.sessions[id]
                .live
                .bind_test_hierarchy("links", None, false);
            app.sync_live_sessions(cx);
            let epoch = std::iter::from_fn(|| commands.try_recv().ok())
                .find_map(|line| match line.request {
                    Request::Open { session, epoch } if line.id == id && session == "links" => {
                        Some(epoch)
                    }
                    _ => None,
                })
                .expect("missing thread subscription");
            let t = app.theme;
            let guide = t.tr("Online guide", "在线指南");
            let reply = format!("[guide.md]({FILE}) · [{guide}]({WEB})");
            app.fixture_update(
                json!({"op":"thread","id":id,"epoch":epoch,"from":0,
                    "info":{"status":"ready","model":"Codex"},"running":false,
                    "more":false,"queue":[],"paused":false,
                    "messages":[{"kind":"user","text":t.tr("Where is the guide?", "使用指南在哪里？")},
                        {"kind":"assistant","text":reply}]}),
                window,
                cx,
            );
            app.links.intercepted = Some(Vec::new());
            app.settings.browser_confirm_links = true;
            let draft = t.tr("Unsent draft", "未发送的草稿");
            app.composer.set_value(draft.into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
            draft
        })
    })?;
    wait_for_frame("chat", cx).await?;
    for action in ["open", "reveal"] {
        right_click_link(FILE, view, cx).await?;
        if action == "open" {
            frame(path, "link-menu-file", cx).await?;
            assert!(bounds("link-menu-open")?.bottom() <= bounds("link-menu-reveal")?.top());
            assert!(bounds("link-menu-reveal")?.bottom() <= bounds("link-menu-path")?.top());
            assert!(bounds("link-menu-browser").is_err());
        }
        hit(&format!("link-menu-{action}"), cx).await?;
        let data = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Service {
                    service: "files",
                    data,
                    ..
                } if line.id == id => Some(data),
                _ => None,
            })
            .expect("missing file action");
        assert_eq!(data["action"], action);
        assert_eq!(data["project"], ROOT);
        assert_eq!(data["path"], "docs/guide.md");
        check(view, cx, "file action keeps chat visible", |app, _| {
            !app.links.showing() && app.pane.is_none()
        })?;
    }
    right_click_link(WEB, view, cx).await?;
    frame(path, "link-menu-web", cx).await?;
    assert!(bounds("link-menu-browser")?.bottom() <= bounds("link-menu-session")?.top());
    assert!(bounds("link-menu-session")?.bottom() < bounds("link-menu-copy")?.top());
    assert!(bounds("link-menu-copy")?.bottom() <= bounds("link-menu-markdown")?.top());
    assert!(bounds("link-menu-open").is_err());
    key("escape", cx).await?;
    assert!(cx.update(|window, cx| {
        let app = view.read(cx);
        !app.links.showing() && app.composer.editor_focused(window, cx)
    })?);
    right_click_link(WEB, view, cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "Enter retains first-visit confirmation",
        |app, _| app.links.reviewing("example.org", false),
    )?;
    key("escape", cx).await?;
    right_click_link(WEB, view, cx).await?;
    key("ctrl-enter", cx).await?;
    check(
        view,
        cx,
        "Private pages retain first-visit confirmation",
        |app, _| app.links.reviewing("example.org", false) && app.pane.is_none(),
    )?;
    assert!(bounds("link-remember").is_err());
    hit("link-open", cx).await?;
    let navigation = expect_action("navigate");
    assert_eq!(navigation["generation"], 0);
    assert_eq!(navigation["newTab"], true);
    assert_eq!(navigation["url"], WEB);
    check(
        view,
        cx,
        "Ctrl+Enter opens only a private page",
        |app, cx| {
            app.pane == Some(Pane::Browser)
                && !app.links.showing()
                && app.links.intercepted.as_ref().is_some_and(Vec::is_empty)
                && app.composer.value(cx) == draft
        },
    )?;
    Ok(())
}

async fn right_click_link(
    url: &str,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let link = cx
        .update(|_, cx| view.read(cx).thread.visible_link(url))?
        .ok_or_else(|| std::io::Error::other("Missing Markdown link under test"))?;
    mouse(link, MouseButton::Right, cx).await
}
