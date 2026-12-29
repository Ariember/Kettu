//! Isolated desktop controls with real Servo pages and one loopback fixture.
use super::{
    controls::{bounds, hit},
    frame,
    input::{check, key},
    wait_for_frame,
};
use crate::{
    Message, Pane, Workbench,
    host::{CommandLine, Host, Request},
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::json;
use std::{
    path::Path,
    time::{Duration, Instant},
};

async fn wait_reply(
    expected: &str,
    commands: &async_channel::Receiver<CommandLine>,
    id: usize,
    generation: u64,
    accepts: impl Fn(&serde_json::Value) -> bool,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let executor = cx.update(|_, cx| cx.background_executor().clone())?;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service { data, .. } = command.request
                && command.id == id
                && data["action"] == "builtinReply"
                && data["generation"] == generation
            {
                assert!(data["error"].is_null(), "Servo page failed to open");
                if accepts(&data) {
                    return Ok(());
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for Servo {expected}"
        );
        executor.timer(Duration::from_millis(20)).await;
    }
}

// The scene injects GPUI events. Unlike a physical click, these do not
// activate an inactive native window. The surface correctly refuses keys
// until the OS has acknowledged activation.
async fn activate_for_input(cx: &mut AsyncWindowContext) -> Result<()> {
    let executor = cx.update(|window, cx| {
        if !window.is_window_active() {
            window.activate_window();
        }
        cx.background_executor().clone()
    })?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cx.update(|window, _| window.is_window_active())? {
        assert!(
            Instant::now() < deadline,
            "Browser test window did not activate"
        );
        executor.timer(Duration::from_millis(16)).await;
    }
    Ok(())
}

// Serve a single local document. A successful click and keystroke change both
// the pixels in the GPUI pane and the title reported by the real web engine.
fn fixture(zh: bool) -> std::io::Result<crate::browser_live::fixture::Server> {
    let html = r#"<!doctype html><meta charset="utf-8"><title>Fixture</title>
                        <style>
                        body { margin:0; height:100vh; background:#eff6ff }
                        input { position:absolute; left:50%; top:50%; transform:translate(-50%,-50%); width:70%; padding:16px; font:18px system-ui; border-radius:12px; border:2px solid #2563eb }
                        @media (prefers-color-scheme:dark) { body { background:#102036 } input { background:#16273f; color:white } }
                        </style>
                        <input placeholder="PLACEHOLDER" onfocus="document.title='Focused'" oninput="document.title='Typed '+this.value; document.body.style.background='#167664'">"#
                        .replace("PLACEHOLDER", if zh { "输入文字" } else { "Type here" });
    crate::browser_live::fixture::Server::start(html)
}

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
        "address field starts without a renderer",
        |app, _| app.builtin_servo_pages() == 0,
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
            let frame=json!({"event":"builtinBrowser","generation":generation,"title":format!("Page {generation}"),"op":op,"control":control,"seq":1,
                "private":control=="private","agent":control=="agent","shared":matches!(control,"agent"|"idle")});
            assert!(app.receive_session_browser(id,0,&Ok(frame),window,cx));
        }))
    };
    push(1, "create", "private", cx)?;
    wait_reply("first tab", &commands, id, 1, |data| data["seq"] == 1, cx).await?;
    let (executor, zh) =
        cx.update(|_, cx| (cx.background_executor().clone(), view.read(cx).theme.zh))?;
    let server = executor.spawn(async move { fixture(zh) }).await?;
    let url = &server.url;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let request =
                json!({"event":"builtinBrowser","generation":1,"op":"navigate","seq":2,"url":url});
            assert!(app.receive_session_browser(id, 0, &Ok(request), window, cx));
        })
    })?;
    wait_reply(
        "fixture navigation",
        &commands,
        id,
        1,
        |data| data["seq"] == 2 && data["url"] == url.as_str() && data["title"] == "Fixture",
        cx,
    )
    .await?;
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
    push(1, "ownership", "agent", cx)?;
    push(1, "state", "agent", cx)?;
    frame(path, "browser-agent", cx).await?;
    hit("builtin-takeOver", cx).await?;
    expect_action("takeOver");
    push(1, "ownership", "you", cx)?;
    push(1, "state", "you", cx)?;
    frame(path, "browser-user", cx).await?;
    activate_for_input(cx).await?;
    hit("builtin-page", cx).await?;
    wait_reply(
        "field focus",
        &commands,
        id,
        1,
        |data| data["title"] == "Focused",
        cx,
    )
    .await?;
    activate_for_input(cx).await?;
    key("k", cx).await?;
    wait_reply(
        "text input",
        &commands,
        id,
        1,
        |data| data["title"] == "Typed k",
        cx,
    )
    .await?;
    frame(path, "browser-typed", cx).await?;
    key("f6", cx).await?;
    hit("builtin-handBack", cx).await?;
    expect_action("handBack");
    hit("builtin-new", cx).await?;
    assert_eq!(expect_action("new")["generation"], 1);
    push(2, "blank", "private", cx)?;
    check(view, cx, "only the first page has a renderer", |app, _| {
        app.builtin_servo_pages() == 1
    })?;
    frame(path, "browser-tabs", cx).await?;
    hit("builtin-tab-0", cx).await?;
    wait_for_frame("tab selected", cx).await?;
    hit("builtin-close", cx).await?;
    assert_eq!(expect_action("close")["generation"], 1);
    push(1, "close", "", cx)?;
    wait_for_frame("neighbor selected", cx).await?;
    check(view, cx, "blank tab keeps no renderer", |app, _| {
        app.builtin_servo_pages() == 0
    })?;
    hit("builtin-share", cx).await?;
    assert_eq!(expect_action("share")["generation"], 2);
    push(2, "create", "private", cx)?;
    wait_reply("shared tab", &commands, id, 2, |data| data["seq"] == 1, cx).await?;
    push(2, "ownership", "idle", cx)?;
    push(2, "state", "idle", cx)?;
    check(view, cx, "sharing starts a fresh renderer", |app, _| {
        app.builtin_servo_pages() == 1
    })?;
    push(2, "close", "", cx)?;
    check(view, cx, "last close releases the renderer", |app, _| {
        app.builtin_servo_pages() == 0
    })?;
    Ok(())
}
