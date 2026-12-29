//! Drive only the local hosting service. The phone and the invitation are synthetic.
use super::{Host, Request, Workbench, active_hosting, frame, wait_for};
use crate::{
    host::CommandLine,
    hosts_live::incoming::now_unix_ms,
    visual_tests::{controls, input},
};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::path::Path;

fn take(commands: &async_channel::Receiver<CommandLine>, expected: Value) -> u32 {
    while let Ok(command) = commands.try_recv() {
        let Request::Service {
            service: "hosting",
            token,
            data,
        } = command.request
        else {
            continue;
        };
        if data["action"] == "presence" {
            continue;
        }
        assert_eq!(command.id, 0);
        assert_eq!(data, expected);
        return token;
    }
    panic!("missing hosting request: {expected}");
}

pub(in crate::visual_tests) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (mut host, commands) = Host::fixture();
    host.ready = true;
    let expires = now_unix_ms() + 60_000;
    let request = |id: u64, approved: bool| {
        json!({
            "requestId":id, "name":"Travel Phone", "kind":"ios", "platform":"iOS 18",
            "code":"012345", "expiresAt":expires, "approved":approved, "deviceConfirmed":false
        })
    };
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(app.host.is_none() && app.live.is_none() && !app.demo);
            app.host = Some(host);
            app.live = Some(Default::default());
            app.load_live_hosting(cx);
            let token = take(&commands, json!({"action":"status"}));
            app.receive_hosting(0, token, Ok(active_hosting(1)), window, cx);
            let mut snapshot = active_hosting(2);
            snapshot["discovery"] = request(31, false);
            app.receive_hosting(0, 0, Ok(snapshot), window, cx);
            assert!(app.hosting_dialog_open());
        })
    })?;
    frame(path, "account-verify", cx).await?;
    input::key("enter", cx).await?;
    input::click(gpui::point(gpui::px(16.), gpui::px(120.)), cx).await?;
    input::check(
        view,
        cx,
        "approval requires an explicit choice",
        |app, _| app.hosting_dialog_open() && !app.live_hosts.incoming.is_busy(),
    )?;
    controls::hit("approve-account-device", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let token = take(
                &commands,
                json!({"action":"discovery","requestId":31,"accept":true}),
            );
            let mut snapshot = active_hosting(3);
            snapshot["discovery"] = request(31, true);
            app.receive_hosting(0, token, Ok(snapshot), window, cx);
        })
    })?;
    frame(path, "account-waiting", cx).await?;
    assert!(controls::bounds("approve-account-device").is_err());
    controls::hit("reject-account-device", cx).await?;
    let invite = |revision| {
        let mut snapshot = active_hosting(revision);
        snapshot["pairing"] =
            json!({"state":"waiting","codeId":8,"linkRevision":1,"expiresAt":expires});
        snapshot
    };
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let token = take(
                &commands,
                json!({"action":"discovery","requestId":31,"accept":false}),
            );
            app.receive_hosting(0, token, Ok(active_hosting(4)), window, cx);
            assert!(!app.hosting_dialog_open());
            app.open_remote_access_settings(window, cx);
            app.create_live_hosting_invite(cx);
            let token = take(&commands, json!({"action":"invite"}));
            app.receive_hosting(0, token, Ok(invite(5)), window, cx);
            let token = take(&commands, json!({"action":"display","codeId":8}));
            app.receive_hosting(
                0,
                token,
                Ok(json!({
                    "codeId":8,"linkRevision":1,"expiresAt":expires,
                    "link":format!("https://kettu.sh/pair#{}", "testFixture1234_".repeat(12))
                })),
                window,
                cx,
            );
        })
    })?;
    wait_for("render invitation", view, cx, Workbench::hosting_qr_ready).await?;
    frame(path, "account-invite", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let mut snapshot = invite(6);
            snapshot["discovery"] = request(32, false);
            snapshot["discovery"]["deviceConfirmed"] = json!(true);
            app.receive_hosting(0, 0, Ok(snapshot), window, cx);
        })
    })?;
    frame(path, "account-over-qr", cx).await?;
    controls::bounds("approve-account-device")?;
    assert!(controls::bounds("segment-pair-target-1").is_err());
    input::key("escape", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let token = take(
                &commands,
                json!({"action":"discovery","requestId":32,"accept":false}),
            );
            app.receive_hosting(0, token, Ok(invite(7)), window, cx);
            assert!(app.hosting_qr_ready());
        })
    })?;
    frame(path, "account-resume-qr", cx).await?;
    controls::bounds("segment-pair-target-1")?;
    Ok(())
}
