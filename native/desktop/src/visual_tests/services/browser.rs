//! Exercise profile management and direct connection with an offline host.
use super::{frame, wait_for};
use crate::{
    Workbench,
    links::Engine,
    visual_tests::{
        controls::{bounds, hit},
        input::key,
    },
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

pub(super) async fn session_tools(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let board = bounds("session-board")?;
    let files = bounds("show-files")?;
    let panel = bounds("toggle-panel")?;
    // At 125% DPI, successive 30px steps alternate between 37 and 38 device pixels.
    let scale = cx.update(|window, _| window.scale_factor())?;
    let aligned = |actual: gpui::Pixels, expected: f32| {
        let delta = (actual.as_f32() - expected).abs() * scale;
        assert!(
            delta <= 0.501,
            "expected {expected}px, got {actual:?} at {scale}x"
        );
    };
    for icon in [board, files, panel] {
        aligned(icon.size.width, 16.);
        aligned(icon.size.height, 16.);
        aligned(icon.center().y, crate::layout::HEADER / 2.);
    }
    for (left, right) in [(board, files), (files, panel)] {
        aligned(right.center().x - left.center().x, 30.);
    }
    assert!(bounds("composer-external-browser").is_err());
    hit("composer-plus-btn", cx).await?;
    frame(path, "external-browser-menu", cx).await?;
    hit("composer-external-browser", cx).await?;
    wait_for("external browser controls", view, cx, |app| {
        app.composer.open_menu.is_none()
            && app.session_browser.open_row == Some(app.active)
            && app.session_browser.session(app.active).is_some()
            && !app.session_browser.loading_tabs
    })
    .await?;
    frame(path, "external-browser-controls", cx).await?;
    key("escape", cx).await?;
    assert!(cx.update(|_, cx| view.read(cx).session_browser.open_row.is_none())?);
    Ok(())
}

#[derive(Default)]
pub(super) struct Connector {
    revision: usize,
    registered: bool,
    connected: bool,
    second: bool,
    downloaded: bool,
}

impl Connector {
    pub(super) fn respond(&mut self, data: &Value) -> Value {
        let action = data["command"].as_str().expect("browser command");
        let mut ping = None;
        match action {
            "register" => {
                assert_eq!(data["confirmed"], true);
                self.registered = true
            }
            "prefer" | "ping" => {
                assert_eq!(data["revision"], self.revision);
                assert_eq!(data["index"], 1);
                assert!(self.registered);
                if action == "prefer" {
                    self.second = true
                } else {
                    ping = Some(json!({"index":1,"latency":8}))
                }
            }
            "test" => self.connected = true,
            "download" => {
                assert!(self.registered && self.second);
                assert_eq!(data["revision"], self.revision);
                assert_eq!(data["target"], "edge");
                self.downloaded = true;
            }
            "disconnect" => self.connected = false,
            "status" => {}
            _ => panic!("unexpected browser request"),
        }
        self.revision += 1;
        let profiles = if self.registered {
            json!([
                {"name":"Work","browser":"Chrome","extension":"1.1","preferred":!self.second},
                {"name":"Orbit","browser":"Microsoft Edge","extension":"1.2","preferred":self.second}
            ])
        } else {
            json!([])
        };
        let mut direct = json!({"port":45201,"connected":self.connected,"browser":"Chrome"});
        if self.connected {
            direct["version"] = json!("145.0")
        }
        let updates=self.second.then(||json!({
            "version":"1.3.0","checking":false,"offline":true,"failed":false,"dismissed":false,
            "notes":["Profile names can now be changed from the extension."],
            "hashed":["chrome","edge"],"outdated":[{"index":0,"target":"chrome"},{"index":1,"target":"edge"}],
            "download":if self.downloaded{"downloaded"}else{"idle"},"target":self.downloaded.then_some("edge"),
            "verified":self.downloaded,"source":"github"
        }));
        json!({"action":"browserConnection","revision":self.revision,"registered":self.registered,"updates":updates,
        "direct":direct,"profiles":profiles,"ping":ping,"installed":[
            {"name":"Google Chrome","registered":self.registered,"ready":true,"represented":self.registered},
            {"name":"Microsoft Edge","registered":self.registered,"ready":false,"represented":self.registered}
        ]})
    }
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    wait_for("connector status", view, cx, |a| {
        a.live_settings.browser_connection.snapshot.installed.len() == 2
    })
    .await?;
    hit("browser-register-0", cx).await?;
    wait_for("extension profiles", view, cx, |a| {
        a.live_settings.browser_connection.snapshot.profiles.len() == 2
    })
    .await?;
    frame(path, "browser-profiles", cx).await?;
    hit("browser-ping-1", cx).await?;
    wait_for("profile ping", view, cx, |a| {
        a.live_settings.browser_connection.snapshot.ping.is_some()
    })
    .await?;
    hit("browser-prefer-1", cx).await?;
    wait_for("default profile", view, cx, |a| {
        a.live_settings.browser_connection.snapshot.profiles[1].preferred
    })
    .await?;
    frame(path, "browser-default", cx).await?;
    hit("browser-release-1", cx).await?;
    wait_for("browser update review", view, cx, |app| {
        app.browser_update_focus().is_some()
    })
    .await?;
    frame(path, "browser-update", cx).await?;
    super::super::input::key("tab", cx).await?;
    cx.update(|window, cx| {
        assert!(
            view.read(cx)
                .browser_update_focus()
                .is_some_and(|scope| scope.contains_focused(window, cx))
        );
    })?;
    hit("browser-download-release", cx).await?;
    wait_for("browser download receipt", view, cx, |app| {
        app.browser_download_received()
    })
    .await?;
    frame(path, "browser-downloaded", cx).await?;
    cx.update(|window, cx| {
        assert!(
            view.read(cx)
                .browser_update_focus()
                .is_some_and(|scope| scope.contains_focused(window, cx)),
            "The download receipt must keep the keyboard inside the update dialog"
        );
    })?;
    super::super::input::key("escape", cx).await?;
    wait_for("dismiss extension update", view, cx, |app| {
        app.browser_update_focus().is_none()
    })
    .await?;
    hit("segment-seg-browser-engine-2", cx).await?;
    wait_for("Chrome connection steps", view, cx, |a| {
        a.settings.browser.default_engine == Engine::Autoconnect
    })
    .await?;
    frame(path, "browser-direct", cx).await?;
    hit("browser-test-0", cx).await?;
    wait_for("browser test", view, cx, |a| {
        a.live_settings.browser_connection.snapshot.direct.connected
    })
    .await?;
    frame(path, "browser-direct-connected", cx).await?;
    hit("browser-disconnect-0", cx).await?;
    wait_for("browser disconnect", view, cx, |a| {
        !a.live_settings.browser_connection.snapshot.direct.connected
    })
    .await?;
    hit("segment-seg-browser-engine-0", cx).await?;
    Ok(())
}
