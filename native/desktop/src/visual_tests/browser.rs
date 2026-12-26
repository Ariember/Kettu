//! Isolated desktop controls with a real blank WebView2 and no network or agent.
use super::{controls::hit, frame, input::key, wait_for_frame};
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
            app.sessions[id].append([Message::User("Check the local form".into())]);
            app.show_pane(Some(Pane::Browser), cx);
            id
        })
    })?;
    frame(path, "browser-empty", cx).await?;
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
    assert_eq!(expect_action("navigate")["url"], "a");
    let push = |op: &str, control: &str, cx: &mut AsyncWindowContext| {
        cx.update(|window,cx|view.update(cx,|app,cx|{
            let frame=json!({"event":"builtinBrowser","generation":1,"op":op,"control":control,"seq":1});
            assert!(app.receive_session_browser(id,0,&Ok(frame),window,cx));
        }))
    };
    push("create", "", cx)?;
    push("state", "agent", cx)?;
    frame(path, "browser-agent", cx).await?;
    hit("builtin-takeOver", cx).await?;
    expect_action("takeOver");
    push("state", "you", cx)?;
    frame(path, "browser-user", cx).await?;
    hit("builtin-handBack", cx).await?;
    expect_action("handBack");
    push("close", "", cx)?;
    Ok(())
}
