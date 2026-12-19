//! Drive the signed-out route and switch between private destinations using
//! only the visible buttons and rows. No real profile or network is used.
use super::{frame, wait_for};
use crate::{
    Workbench,
    visual_tests::{
        controls::hit,
        input::{check, key},
    },
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default)]
pub(super) struct Storage {
    revision: usize,
    selected: usize,
}

impl Storage {
    pub(super) fn respond(&mut self, data: &Value) -> Value {
        if data["action"] == "syncStatus" {
            assert_ne!(self.selected, 0, "signed-out cloud must remain idle");
            return json!({"action":"sync","revision":self.revision,"state":"no-key",
                "hasKey":false,"freshThemes":true,"handoffPeers":["Studio"]});
        }
        assert_eq!(data["action"], "syncBackends");
        if let Some(index) = data.get("index") {
            assert_eq!(data["revision"], self.revision);
            self.selected = index.as_u64().unwrap() as usize;
            assert!(matches!(self.selected, 0 | 1 | 3));
        }
        self.revision += 1;
        json!({"action":"syncBackends","revision":self.revision,"selected":self.selected,
            "relayPush":true,"items":[
                {"kind":"official","name":""},
                {"kind":"relay","name":"Studio","hint":"https://relay.example.org"},
                {"kind":"relay","name":"Not ready","reason":"missing_access_key"},
                {"kind":"plugin","name":"Archive"}
            ]
        })
    }
}

/// Open both enrollment paths without creating, requesting or entering a key.
/// The fixture only accepts status queries and changes to its in-memory destination.
async fn enrollment(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    wait_for("enrollment available", view, cx, |app| {
        app.sync_storage_capture_state() == Some((1, true, false))
    })
    .await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("live-sync-host-state", cx)))?;
    frame(dir, "sync-enrollment", cx).await?;
    hit("sync-onboard-start", cx).await?;
    check(
        view,
        cx,
        "first run shows all ordinary supported categories",
        |app, _| app.sync_starter_for_capture() == Some((true, true, true)),
    )?;
    frame(dir, "sync-enrollment-scope", cx).await?;
    hit("domain-themes", cx).await?;
    hit("sync-client", cx).await?;
    hit("sync-general", cx).await?;
    check(
        view,
        cx,
        "an empty first run cannot be selected",
        |app, _| app.sync_starter_for_capture() == Some((true, false, false)),
    )?;
    key("escape", cx).await?;
    check(view, cx, "cancel drops the pending enrollment", |app, _| {
        app.sync_starter_for_capture().is_none() && app.sync_dialog_focus().is_none()
    })?;

    hit("sync-onboard-peer", cx).await?;
    frame(dir, "sync-receive-key", cx).await?;
    hit("sync-restore-instead", cx).await?;
    check(
        view,
        cx,
        "switching from peer opens a masked input",
        |app, cx| app.restoring_key_for_capture(cx),
    )?;
    frame(dir, "sync-restore-key", cx).await?;
    hit("sync-restore-disabled", cx).await?;
    check(
        view,
        cx,
        "an empty restore form never starts a request",
        |app, cx| app.restoring_key_for_capture(cx),
    )?;
    hit("sync-peer-instead", cx).await?;
    check(
        view,
        cx,
        "switching back discards the input and keeps the dialog",
        |app, cx| !app.restoring_key_for_capture(cx) && app.sync_dialog_focus().is_some(),
    )?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "dismissal leaves the private destination selected",
        |app, _| {
            app.sync_dialog_focus().is_none()
                && app.sync_storage_capture_state() == Some((1, true, false))
        },
    )
}

async fn choose(
    dir: &Path,
    name: &str,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    selected: usize,
) -> Result<()> {
    wait_for(name, view, cx, |app| {
        app.sync_storage_capture_state() == Some((selected, true, false))
    })
    .await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("backend", cx)))?;
    frame(dir, name, cx).await?;
    hit("sync-storage-menu", cx).await?;
    wait_for("open storage menu", view, cx, |app| {
        app.sync_storage_capture_state() == Some((selected, true, true))
    })
    .await
}

pub(super) async fn exercise(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("sync", cx)))?;
    frame(dir, "account-sync-link", cx).await?;
    hit("settings-account-sync", cx).await?;
    wait_for("available storage", view, cx, |app| {
        app.sync_storage_capture_state() == Some((0, false, false))
    })
    .await?;
    frame(dir, "sync-signed-out", cx).await?;
    hit("guest-relay", cx).await?;
    enrollment(dir, view, cx).await?;
    choose(dir, "sync-own-relay", view, cx, 1).await?;
    frame(dir, "sync-storage-menu", cx).await?;
    hit("sync-storage-option-2", cx).await?;
    check(view, cx, "relay with no key cannot be picked", |app, _| {
        app.sync_storage_capture_state() == Some((1, true, true))
    })?;
    hit("sync-storage-option-3", cx).await?;
    choose(dir, "sync-storage-plugin", view, cx, 3).await?;
    hit("sync-storage-option-0", cx).await?;
    wait_for(
        "clear private storage status on return to cloud",
        view,
        cx,
        |app| app.sync_storage_capture_state() == Some((0, false, false)),
    )
    .await?;
    cx.update(|window, cx| view.update(cx, |app, cx| app.leave_live_cloud_sync(window, cx)))?;
    Ok(())
}
