//! Delay each startup reply independently, without a profile or a Node child.
use super::{controls::bounds, frame, input};
use crate::{
    Workbench,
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
    let (host, commands) = Host::fixture();
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(app.host.is_none() && app.live.is_none());
            app.host = Some(host);
            app.live = Some(Default::default());
            // Captures run in a background window on Windows.
            app.settings.background_motion = true;
            app.begin_startup(window, cx);
            cx.notify();
        })
    })?;
    frame(path, "startup", cx).await?;
    bounds("startup")?;
    input::key("x", cx).await?;
    input::check(view, cx, "no input behind startup", |app, cx| {
        !app.composer.has_pending_input(cx)
    })?;

    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.live.as_mut().unwrap().error = Some("host_start_failed".into());
            cx.notify();
        })
    })?;
    frame(path, "startup-error", cx).await?;
    assert!(bounds("startup").is_err());
    input::check(view, cx, "startup releases the host error", |app, _| {
        app.live_reason(app.active) == Some("host_start_failed")
            && app.live.as_ref().unwrap().startup.is_none()
    })?;

    let request = |name: &str, action: &str| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {
                service,
                token,
                data,
            } = command.request
                && service == name
                && data["action"] == action
            {
                return (command.id, token, data);
            }
        }
        panic!("Missing {name}.{action}");
    };
    let ((theme_id, theme_token, theme), (account_id, account_token, _)) =
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.live.as_mut().unwrap().error = None;
                app.begin_startup(window, cx);
                app.fixture_update(
                    json!({"op":"catalog","projects":[],"sessions":[]}),
                    window,
                    cx,
                );
                let (id, token, _) = request("settings", "get");
                let account = request("account", "profile");
                let saved = crate::settings_live::capture(&app.settings);
                app.receive_settings(id, token, Ok(saved), window, cx);
                assert!(app.live_settings.loaded());
                (request("settings", "themeState"), account)
            })
        })?;
    frame(path, "startup-account", cx).await?;
    bounds("startup")?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.receive_account(
                account_id,
                account_token,
                Ok(json!({
                    "revision":1,"cloud":false,"account":{"state":"signed-out"}
                })),
                window,
                cx,
            );
        })
    })?;
    frame(path, "startup-theme", cx).await?;
    bounds("startup")?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let reply = crate::settings::themes::visual::response(&theme);
            app.receive_settings(theme_id, theme_token, Ok(reply), window, cx);
        })
    })?;
    frame(path, "ready", cx).await?;
    assert!(bounds("startup").is_err());
    input::key("x", cx).await?;
    input::check(
        view,
        cx,
        "composer focused before CLI discovery",
        |app, cx| app.composer.has_pending_input(cx) && app.live.as_ref().unwrap().agents.is_none(),
    )?;
    Ok(())
}
