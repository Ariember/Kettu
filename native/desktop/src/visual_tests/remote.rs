//! Render remote hosts settings, remote desktop hub states and model provider
//! editing with fixed, purely in-memory fixture responses. No subprocess,
//! network socket, real host or credential store is touched.
mod files;
pub(super) mod pairing;
mod scope;

use super::{frame, host::wait_for};
use crate::{
    Page, Workbench,
    host::{Host, Request},
    settings::SectionId,
};
use gpui::{AsyncWindowContext, Entity, EntityInputHandler, Result};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const FIXTURE_PROVIDER_ID: &str = "relay-gateway";

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (host, commands) = Host::fixture();
    let selected = scope::Fixture::default();
    let scope = selected.clone();
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            assert!(app.host.is_none() && app.live.is_none() && !app.demo);
            app.host = Some(host);
            app.live = Some(Default::default());
            app.sidebar.host_name = "Orbit Desktop".into();
            app.settings.usage_local_scan = false;
            app.settings.strict_command_guard = false;
            app.fixture_update(catalog(), window, cx);
            app.fixture_update(agents(), window, cx);
            cx.notify();
        })
    })?;

    let rd_loaded = Arc::new(AtomicBool::new(false));
    let rd_loaded_flag = rd_loaded.clone();
    let weak = view.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(line) = commands.recv().await {
            let Some(view) = weak.upgrade() else {
                break;
            };
            let id = line.id;
            if cx
                .update(|window, cx| {
                    view.update(cx, |app, cx| {
                        let Request::Service {
                            service,
                            token,
                            data,
                        } = line.request
                        else {
                            panic!(
                                "unexpected non-service request in visual_tests::remote for row {id}"
                            );
                        };
                        let action = data["action"].as_str().unwrap_or("");
                        match (service, action) {
                            ("settings", "themeState" | "themeAssets") => {
                                let reply = crate::settings::themes::visual::response(&data);
                                app.receive_settings(id, token, Ok(reply), window, cx);
                            }
                            ("settings", "get" | "patch") => {
                                let saved = crate::settings_live::capture(&app.settings);
                                app.receive_settings(id, token, Ok(saved), window, cx);
                            }
                            ("settings", "siteVisits") => {
                                assert_eq!(data, json!({"action": "siteVisits", "op": "load"}));
                                app.receive_settings(id, token, Ok(json!({"visits": []})), window, cx);
                            }
                            ("settings", "today") => app.receive_settings(
                                id,
                                token,
                                Ok(json!({
                                    "total": 0,
                                    "cost": 0.0,
                                    "unpriced": 0,
                                    "recorded": true,
                                    "logs": [],
                                    "scanning": false
                                })),
                                window,
                                cx,
                            ),
                            ("settings", "agentsOverview") => app.receive_settings(
                                id,
                                token,
                                Ok(json!({
                                    "agents": [],
                                    "addable": [],
                                    "idleRelease": null,
                                    "environment": null,
                                    "maxPinnedModels": 6
                                })),
                                window,
                                cx,
                            ),
                            ("settings", "remember" | "rememberProject") => app.receive_settings(
                                id,
                                token,
                                Ok(json!({ "remembered": true })),
                                window,
                                cx,
                            ),
                            ("account", "profile" | "status") => app.receive_account(
                                id,
                                token,
                                Ok(json!({
                                    "revision": 1,
                                    "cloud": false,
                                    "account": { "state": "signed-out" },
                                    "agents": []
                                })),
                                window,
                                cx,
                            ),
                            ("usage", "limits") => app.receive_usage(
                                id,
                                token,
                                Ok(json!({
                                    "action": "limits",
                                    "limits": [],
                                    "agentNames": {}
                                })),
                                window,
                                cx,
                            ),
                            ("projects", "list") => app.receive_projects(
                                id,
                                token,
                                Ok(json!({
                                    "action": "list",
                                    "groups": [],
                                    "projects": [],
                                    "noProject": {
                                        "sessionSort": "activity",
                                        "pinnedSessionSort": "pin"
                                    }
                                })),
                                cx,
                            ),
                            ("inbox", "list") => {
                                let status = data["status"].as_str().unwrap_or("all");
                                app.receive_inbox(
                                    id,
                                    token,
                                    Ok(json!({
                                        "action": "list",
                                        "revision": 1,
                                        "status": status,
                                        "items": []
                                    })),
                                    window,
                                    cx,
                                );
                            }
                            ("tasks", "list") => app.receive_tasks(
                                id,
                                token,
                                Ok(json!({
                                    "action": "list",
                                    "revision": 1,
                                    "tasks": []
                                })),
                                window,
                                cx,
                            ),
                            ("options", "draft") => app.receive_options(
                                id,
                                token,
                                Ok(json!({
                                    "revision": "draft",
                                    "groups": []
                                })),
                                window,
                                cx,
                            ),
                            ("drafts", "load") => app.receive_drafts(
                                id,
                                token,
                                Ok(json!({
                                    "action": "load",
                                    "enabled": true,
                                    "draft": null,
                                    "stash": []
                                })),
                                window,
                                cx,
                            ),
                            ("rewind", "status") => app.receive_rewind(
                                id,
                                token,
                                Ok(json!({
                                    "kind": "status",
                                    "rewound": null,
                                    "canPutBack": false,
                                    "putBackReason": null
                                })),
                                window,
                                cx,
                            ),
                            ("recovery", "returnedPreview") => {
                                let scope = data["scope"].as_str().unwrap_or("session");
                                app.receive_recovery(
                                    id,
                                    token,
                                    Ok(json!({
                                        "action": "returnedPreview",
                                        "scope": scope,
                                        "revision": 1,
                                        "supported": true,
                                        "drafts": [],
                                        "more": false
                                    })),
                                    window,
                                    cx,
                                );
                            }
                            ("bots", "list") => {
                                assert_eq!(data, json!({"action": "list"}));
                                app.receive_bots(
                                    id,
                                    token,
                                    Ok(json!({"action": "list", "bots": [], "requests": []})),
                                    window,
                                    cx,
                                );
                            }
                            ("hosts", "hostSettings") => {
                                app.receive_hosts(id, token, Ok(scope.respond(&data)), window,cx);
                            }
                            ("hosts", "hostFiles") => {
                                let reply = files::respond(&data);
                                app.receive_hosts(id, token, Ok(reply), window, cx);
                            }
                            ("hosts","hostAddresses")=>{
                                assert_eq!(data["hostId"],"00000000000000000000000000000001");
                                assert_eq!(data["selection"],json!(["studio-mac.local:44123"]));
                                assert_eq!(data["expectedRevision"],1);
                                let mut reply=hosts_snapshot();
                                reply["revision"]=json!(2);
                                reply["hosts"][0]["directAddresses"]=data["selection"].clone();
                                app.receive_hosts(id,token,Ok(reply),window,cx);
                            }
                            ("settings", "hostWorkspaces") => app.receive_settings(id, token, Ok(json!({"revision":1,"workspaces":[]})),window,cx),
                    ("settings", "hostFilter") => app.receive_settings(id, token, Ok(json!({"action":action,"filter":data["filter"]})),window,cx),
                    ("market","views.list") => app.receive_market(id,token,Ok(json!({"action":"views.list","plugins":[],"badges":{},"pendingProjectAdds":[]})),window,cx),
                    ("market","slots.list") => app.receive_market(id,token,Ok(json!({"entries":[]})),window,cx),
                    ("hosts","workspacePage") => app.receive_hosts(id,token,Ok(json!({"action":action,"hostId":data["hostId"],"kind":data["kind"],"items":[],"total":0})),window,cx),
                    ("hosts", "list") => {
                                app.receive_hosts(id, token, Ok(hosts_snapshot()), window, cx);
                            }
                            ("hosts", "updateRelay" | "cancelPairing" | "dismissPairing") => {
                                let mut reply=hosts_snapshot();
                                reply["hosts"][0]["directAddresses"]=json!(["studio-mac.local:44123"]);
                                let revision=match action {
                                    "updateRelay" => {
                                        assert_eq!(data["hostId"],"00000000000000000000000000000001");
                                        assert_eq!(data["expectedRevision"],2);
                                        assert!(data["link"]=="K7M9-P4X2");
                                        // Close between submission and the host issuing the pair ID.
                                        assert!(app.close_add_computer(window,cx));
                                        reply["pairing"]=json!({"pairId":45,"mode":"link","phase":"connecting"});
                                        3
                                    }
                                    "cancelPairing" => {
                                        assert_eq!(data["pairId"],45);
                                        reply["pairing"]=json!({"pairId":45,"mode":"link","phase":"cancelled"});
                                        4
                                    }
                                    _ => {
                                        assert_eq!(app.live_hosts.snapshot.as_ref().unwrap().revision,4);
                                        5
                                    }
                                };
                                reply["revision"]=json!(revision);
                                app.receive_hosts(id,token,Ok(reply),window,cx);
                            }
                            ("hosting", "status") => {
                                app.receive_hosting(id, token, Ok(hosting_snapshot()), window, cx);
                            }
                            ("hosting", "deviceActivity") => {
                                assert_eq!(data["deviceId"],"phone");
                                let now = crate::hosts_live::incoming::now_unix_ms();
                                app.receive_hosting(id,token,Ok(json!({"deviceId":"phone","events":[
                                    {"at":now-120000,"kind":"connected"},
                                    {"at":now-3600000,"kind":"renamed","from":"Phone","to":"Orbit Phone","by":"device"},
                                    {"at":now-4000000,"kind":"paired","via":"link"}
                                ]})),window,cx);
                            }
                            ("hosting", "invite") => {
                                let mut data = active_hosting(5);
                                data["pairing"] = json!({
                                    "codeId": 8, "state": "waiting","linkRevision":1,
                                    "expiresAt": crate::hosts_live::incoming::now_unix_ms() + 300_000
                                });
                                app.receive_hosting(id, token, Ok(data), window, cx);
                            }
                            ("hosting", "display") => {
                                assert_eq!(data["codeId"], 8);
                                let expires = app.live_hosts.incoming.snapshot.as_ref().unwrap()
                                    .pairing.as_ref().unwrap().expires_at;
                                let browser=data.get("browserIndex").and_then(Value::as_u64);
                                if let Some(index)=browser{
                                    assert_eq!(index,0);
                                    assert_eq!(data["linkRevision"],1);
                                }
                                let address=if browser.is_some(){"https://app.kettu.sh"}else{"https://kettu.sh"};
                                let link = format!("{address}/pair#{}", "testFixture1234_".repeat(44));
                                app.receive_hosting(id, token, Ok(json!({
                                    "codeId": 8, "expiresAt": expires, "link": link,"linkRevision":1,
                                    "browserIndex":browser,
                                    "browsers":[
                                        {"kind":"hosted","origin":"https://app.kettu.sh","label":"app.kettu.sh"},
                                        {"kind":"direct","origin":"http://192.0.2.1:5400","label":"192.0.2.1:5400"}
                                    ]
                                })), window, cx);
                            }
                            ("hosting", "cancel") => {
                                assert_eq!(data["codeId"], 8);
                                app.receive_hosting(id, token, Ok(active_hosting(7)), window, cx);
                            }
                            ("hosting", "configure") => {
                                assert_eq!(data["field"], "move");
                                assert_eq!(data["slot"], "community");
                                assert_eq!(data["value"], "official");
                                assert_eq!(data["confirmed"], true);
                                let mut next = active_hosting(8);
                                next["relay"]["pools"].as_array_mut().unwrap().swap(0, 1);
                                next["relay"]["listed"] = json!(false);
                                next["relay"]["pools"][1] = json!({
                                    "slot":"community","enabled":true,"state":"conflict","connected":0,
                                    "nodes":[{"name":"Singapore","state":"conflict"}]
                                });
                                app.receive_hosting(id, token, Ok(next), window, cx);
                            }
                            ("hosting", "retryRelay") => {
                                let mut next = active_hosting(9);
                                next["relay"]["pools"].as_array_mut().unwrap().swap(0, 1);
                                app.receive_hosting(id, token, Ok(next), window, cx);
                            }
                            ("sharing", "status") => {
                                app.receive_sharing(id, token, Ok(sharing_snapshot()), window, cx);
                            }
                            ("access", "list") => {
                                app.receive_access(id, token, Ok(access_snapshot()), window, cx);
                            }
                            ("rd", "list") => {
                                app.receive_rd(id, token, Ok(rd_hosts_list()), window, cx);
                                rd_loaded_flag.store(true, Ordering::SeqCst);
                            }
                            ("settings", "desktopPermissions") => {
                                app.receive_settings(id, token, Ok(super::services::desktop_permissions()), window, cx);
                            }
                            ("admin", "projectConsents") => {
                                app.receive_admin(id, token, Ok(super::services::project_consents()), window, cx);
                            }
                            ("roles", "list") => {
                                app.receive_roles(id, token, Ok(super::services::roles_list()), window, cx);
                            }
                            ("providers", "list") => {
                                app.receive_providers(
                                    id,
                                    token,
                                    Ok(providers_snapshot()),
                                    window,
                                    cx,
                                );
                            }
                            ("providerBridge", "status") => {
                                app.receive_provider_bridge(
                                    id,
                                    token,
                                    Ok(provider_bridge_snapshot()),
                                    window,
                                    cx,
                                );
                            }
                            (other_service, other_action) => {
                                panic!(
                                    "unexpected service request in visual_tests::remote: ({other_service:?}, {other_action:?})"
                                );
                            }
                        }
                        cx.notify();
                    })
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();

    wait_for("settings snapshot", view, cx, |app| {
        app.live_settings.loaded()
    })
    .await?;

    // Frame 1: Remote control with synthetic online and offline hosts.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| app.open_host_settings(window, cx));
    })?;
    wait_for(
        "remote hosts, hosting, sharing and access",
        view,
        cx,
        |app| {
            app.live_hosts.snapshot.is_some()
                && app.live_hosts.incoming.snapshot.is_some()
                && app.live_sharing.snapshot.is_some()
                && app.live_access.snapshot.is_some()
        },
    )
    .await?;
    cx.update(|_, cx| {
        let app = view.read(cx);
        let hosts_snap = app.live_hosts.snapshot.as_ref().unwrap();
        let hosts = &hosts_snap.hosts;
        assert_eq!(hosts.len(), 2);
        assert!(hosts.iter().any(|h| h.online));
        assert!(hosts.iter().any(|h| !h.online && !h.is_removed()));
        let relay = hosts_snap.relay.as_ref().unwrap();
        assert_eq!(relay.state, crate::hosts_live::RelayState::Off);
        assert!(!relay.enabled);
        assert!(relay.candidates.is_empty());
        assert!(!app.live_hosts.is_busy());
        assert!(!app.live_hosts.add_open);
        assert!(app.live_hosts.confirm_remove.is_none());
        let hosting = app.live_hosts.incoming.snapshot.as_ref().unwrap();
        assert_eq!(hosting.state, crate::hosts_live::incoming::HostState::Off);
        let sharing = app.live_sharing.snapshot.as_ref().unwrap();
        assert_eq!(sharing.state, crate::sharing_live::SharingPhase::Off);
        assert!(!sharing.installed);
        assert!(!sharing.enabled);
        assert!(!sharing.permissions_ready);
        assert!(!sharing.show_global_indicator());
    })?;
    frame(path, "remote-settings", cx).await?;
    scope::exercise(path, view, cx, &selected).await?;
    super::controls::settings_query("studio mac", view, cx).await?;
    frame(path, "remote-search-computer", cx).await?;
    super::controls::hit("setting-result-remote-this-computer", cx).await?;
    super::input::check(
        view,
        cx,
        "Settings search opens the named computer",
        |app, _| {
            app.settings.search_query().is_empty()
                && matches!(&app.settings.subpage,Some(crate::settings::SubPage::HostDetail(id)) if id.ends_with("001"))
        },
    )?;
    super::input::key("escape", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("remote-this-computer", cx)))?;
    frame(path, "remote-computers", cx).await?;
    super::controls::hit("computer-row-0", cx).await?;
    super::input::check(
        view,
        cx,
        "open the connected computer detail",
        |app, _| matches!(&app.settings.subpage,Some(crate::settings::SubPage::HostDetail(id)) if id.ends_with("001")),
    )?;
    frame(path, "remote-computer-detail", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("host-target", cx)))?;
    frame(path, "remote-computer-route", cx).await?;
    super::controls::hit("edit-host-addresses", cx).await?;
    super::input::check(view, cx, "address dialog owns focus", |app, _| {
        app.host_route_focus().is_some()
    })?;
    frame(path, "remote-addresses", cx).await?;
    super::controls::hit("delete-address-1", cx).await?;
    super::controls::hit("save-addresses", cx).await?;
    wait_for("address update acknowledgement", view, cx, |app| {
        app.host_route_focus().is_none()
            && app.live_hosts.snapshot.as_ref().is_some_and(|s| {
                s.revision == 2 && s.hosts[0].direct_addresses == ["studio-mac.local:44123"]
            })
    })
    .await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("host-target", cx)))?;
    frame(path, "remote-addresses-saved", cx).await?;
    super::controls::hit("edit-host-addresses", cx).await?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "close addresses returns to the same computer",
        |app, _| {
            app.host_route_focus().is_none()
                && matches!(
                    app.settings.subpage,
                    Some(crate::settings::SubPage::HostDetail(_))
                )
        },
    )?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("host-relays", cx)))?;
    frame(path, "remote-computer-relays", cx).await?;
    super::controls::hit("host-update-relay", cx).await?;
    super::input::check(
        view,
        cx,
        "relay update opens a link-only dialog",
        |app, _| {
            app.live_hosts.add_open && app.live_hosts.add_mode == crate::hosts_live::AddMode::Link
        },
    )?;
    frame(path, "remote-computer-update", cx).await?;
    cx.update(|window, cx| {
        let field = view.read(cx).live_hosts.link_input.clone().unwrap();
        field.update(cx, |input, cx| {
            EntityInputHandler::replace_text_in_range(input, None, "k7m9 p4x2", window, cx)
        });
    })?;
    super::input::key("enter", cx).await?;
    wait_for("dismiss the cancelled relay update", view, cx, |app| {
        !app.live_hosts.add_open
            && !app.live_hosts.is_busy()
            && app
                .live_hosts
                .snapshot
                .as_ref()
                .is_some_and(|s| s.revision == 5 && s.pairing.is_none())
    })
    .await?;
    files::exercise(path, view, cx).await?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "back from a computer returns to Remote",
        |app, _| app.settings.subpage.is_none() && app.settings.section == SectionId::Remote,
    )?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.receive_hosting(0, 0, Ok(active_hosting(2)), window, cx);
            app.flash_setting("remote-devices", cx);
        })
    })?;
    frame(path, "remote-devices", cx).await?;
    super::controls::hit("paired-device-0", cx).await?;
    wait_for("paired device history",view,cx,|app|{
        matches!(&app.settings.subpage,Some(crate::settings::SubPage::DeviceDetail(id)) if id=="phone") &&
        !app.live_hosts.incoming.is_busy()
    }).await?;
    frame(path, "remote-device-detail", cx).await?;
    super::controls::hit("edit-device-name", cx).await?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "cancel editing a device without leaving its detail",
        |app, _| matches!(&app.settings.subpage,Some(crate::settings::SubPage::DeviceDetail(id)) if id=="phone"),
    )?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("device-remove-row", cx)))?;
    frame(path, "remote-device-actions", cx).await?;
    super::controls::hit("device-remove", cx).await?;
    frame(path, "remote-device-revoke", cx).await?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "cancel removing the phone without revoking it",
        |app, _| {
            matches!(&app.settings.subpage,Some(crate::settings::SubPage::DeviceDetail(id)) if id=="phone")
                && !app.live_hosts.incoming.is_busy()
        },
    )?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "back from a device returns to Remote",
        |app, _| app.settings.subpage.is_none() && app.settings.section == SectionId::Remote,
    )?;
    super::controls::settings_query("orbit phone", view, cx).await?;
    frame(path, "remote-search-device", cx).await?;
    super::controls::hit("setting-result-remote-devices", cx).await?;
    wait_for("Settings search opens the paired phone and loads its history", view, cx, |app| {
        app.settings.search_query().is_empty() &&
        matches!(&app.settings.subpage,Some(crate::settings::SubPage::DeviceDetail(id)) if id=="phone")
        && !app.live_hosts.incoming.is_busy()
    }).await?;
    super::input::key("escape", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let mut offline = hosting_snapshot();
            offline["revision"] = json!(3);
            offline["enabled"] = json!(true);
            offline["directEnabled"] = json!(false);
            offline["relay"]["issue"] = json!("signed_out");
            offline["relay"]["pools"][0]["state"] = json!("unavailable");
            app.receive_hosting(0, 0, Ok(offline), window, cx);
            app.create_live_hosting_invite(cx);
            assert!(app.hosting_dialog_open());
            assert!(!app.hosting_qr_ready());
            assert!(!app.live_hosts.incoming.is_busy());
        })
    })?;
    frame(path, "remote-awaiting-connection", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.receive_hosting(0, 0, Ok(active_hosting(4)), window, cx);
        })
    })?;
    wait_for("render pairing QR", view, cx, Workbench::hosting_qr_ready).await?;
    frame(path, "remote-pair", cx).await?;
    super::controls::hit("segment-pair-target-1", cx).await?;
    wait_for(
        "render browser QR",
        view,
        cx,
        Workbench::hosting_browser_qr_ready,
    )
    .await?;
    frame(path, "remote-pair-browser", cx).await?;
    super::controls::hit("segment-pair-target-0", cx).await?;
    wait_for("return to app pairing link", view, cx, |app| {
        app.hosting_qr_ready() && !app.hosting_browser_qr_ready()
    })
    .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let mut snap = active_hosting(6);
            snap["pairing"] = json!({
                "state": "confirm", "codeId": 8, "requestId": 1, "name": "Orbit Phone",
                "kind": "ios", "platform": "iOS 18", "model": "iPhone", "code": "123456"
            });
            app.receive_hosting(0, 0, Ok(snap), window, cx);
            assert!(!app.hosting_qr_ready());
        })
    })?;
    frame(path, "remote-verify", cx).await?;
    super::input::key("escape", cx).await?;
    wait_for("cancel phone request", view, cx, |app| {
        app.live_hosts
            .incoming
            .snapshot
            .as_ref()
            .is_some_and(|s| s.revision == 7 && !app.hosting_dialog_open())
    })
    .await?;
    cx.update(|window, cx| {
        let narrow = view.read(cx).settings.narrow_page;
        let size = window.viewport_size();
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: gpui::point(size.width * 0.68, size.height * 0.65),
                delta: gpui::ScrollDelta::Pixels(gpui::point(
                    gpui::px(0.),
                    gpui::px(if narrow { -880. } else { -680. }),
                )),
                ..Default::default()
            }),
            cx,
        );
    })?;
    frame(path, "remote-relays", cx).await?;
    super::split::drag(
        super::controls::bounds("hosting-grip-community")?.center(),
        super::controls::bounds("hosting-grip-official")?.center(),
        cx,
    )
    .await?;
    wait_for("drag relay to a new position", view, cx, |app| {
        app.live_hosts.incoming.snapshot.as_ref().is_some_and(|s| {
            s.revision == 8 && s.relay.pools[0].slot == "official" && !s.relay.listed
        })
    })
    .await?;
    cx.update(|window, cx| {
        let size = window.viewport_size();
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position: gpui::point(size.width * 0.68, size.height * 0.65),
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-200.))),
                ..Default::default()
            }),
            cx,
        );
    })?;
    frame(path, "remote-reconnect", cx).await?;
    super::controls::hit("hosting-relay-actions", cx).await?;
    wait_for("reconnect from a relay conflict", view, cx, |app| {
        app.live_hosts
            .incoming
            .snapshot
            .as_ref()
            .is_some_and(|s| s.revision == 9 && s.relay.pools[1].connected > 0 && s.relay.listed)
    })
    .await?;

    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("remote-own-relay", cx)))?;
    frame(path, "remote-private-relays", cx).await?;
    super::controls::hit("add-private-relay", cx).await?;
    super::input::check(view, cx, "open private relay editor", |app, _| {
        app.relay_address_field().is_some()
    })?;
    cx.update(|window, cx| {
        let field = view.read(cx).relay_address_field().unwrap().clone();
        field.update(cx, |input, cx| {
            EntityInputHandler::replace_text_in_range(
                input,
                None,
                "https://relay.example.org/#key=example-only-test-value",
                window,
                cx,
            )
        });
    })?;
    super::input::check(
        view,
        cx,
        "strip the key from the visible address",
        |app, cx| {
            app.relay_address_field()
                .is_some_and(|field| field.read(cx).value().as_str() == "https://relay.example.org")
        },
    )?;
    frame(path, "remote-private-relay-editor", cx).await?;
    super::input::key("escape", cx).await?;
    super::input::check(
        view,
        cx,
        "discard the draft and stay in remote settings",
        |app, _| {
            app.relay_address_field().is_none()
                && app.overlay == Some(crate::actions::Overlay::Settings)
                && app.settings.section == SectionId::Remote
        },
    )?;
    // Frame 2: Remote Desktop hub host picker with online, P2P-only and offline hosts.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.close_settings(window, cx);
            app.navigate(Page::RemoteDesktop, window, cx);
        });
    })?;
    wait_for("remote desktop host list", view, cx, |_| {
        rd_loaded.load(Ordering::SeqCst)
    })
    .await?;
    frame(path, "remote-desktop-hosts", cx).await?;

    // Frame 3: Remote Desktop hub read-only empty state via push host list update.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.receive_rd(0, 0, Ok(rd_empty_hosts_event()), window, cx);
        });
    })?;
    frame(path, "remote-desktop-empty", cx).await?;

    // Frame 4: Local desktop sharing off state with required system permissions notice.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.receive_sharing(0, 0, Ok(sharing_permissions_snapshot()), window, cx);
            let sharing = app.live_sharing.snapshot.as_ref().unwrap();
            assert_eq!(sharing.revision, 2);
            assert_eq!(sharing.state, crate::sharing_live::SharingPhase::Off);
            assert!(!sharing.enabled);
            assert!(!sharing.permissions_ready);
            assert_eq!(sharing.reason.as_deref(), Some("permissions_required"));
            assert!(!sharing.show_global_indicator());
        });
    })?;
    frame(path, "remote-sharing-permissions", cx).await?;

    // Frame 5: Settings > Model providers with uninstalled protocol bridge and edit form open.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.settings.open_section(SectionId::Providers);
            app.navigate(Page::Settings, window, cx);
        });
    })?;
    wait_for("providers snapshot", view, cx, |app| {
        app.live_providers.snapshot.is_some() && !app.live_providers.is_busy()
    })
    .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_edit_provider_editor(FIXTURE_PROVIDER_ID.to_owned(), window, cx);
            assert!(app.live_providers.editor.is_some());
        });
    })?;
    frame(path, "provider-edit", cx).await
}

fn catalog() -> Value {
    json!({
        "op": "catalog",
        "projects": [],
        "sessions": []
    })
}

fn agents() -> Value {
    json!({
        "op": "agents",
        "defaultAgent": "codex",
        "agents": [
            { "id": "codex", "name": "Codex", "state": "available", "models": [], "modes": [] }
        ]
    })
}

fn hosts_snapshot() -> Value {
    json!({
        "revision": 1,
        "autoUpdateSshDaemons":false,
        "hosts": [
            {
                "id": "00000000000000000000000000000001",
                "name": "Studio Mac",
                "systemName": "studio-mac.local",
                "deviceName": "Orbit Desktop",
                "directAddresses": ["studio-mac.local:44123","192.0.2.14:44123"],
                "routes":{"kind":"lan","failover":false,"mode":"follow","chain":[
                    {"kind":"official","preferred":false,"active":false,"rank":1,"rtt":35,"desktop":true,"pinned":false},
                    {"kind":"community","preferred":false,"active":false,"rank":2,"rtt":63,"desktop":false,"pinned":false}
                ]},
                "generation": 4,
                "addedAt": 1766006300000_i64,
                "platform": "darwin",
                "online": true,
                "state": "online",
                "version": "0.9.4",
                "via": "lan",
                "isSsh": false,
                "lastOnlineAt": 1766010300000_i64
            },
            {
                "id": "00000000000000000000000000000002",
                "name": "Build Box",
                "platform": "linux",
                "online": false,
                "state": "offline",
                "relayProblem": "host_offline",
                "version": "0.9.3",
                "via": "ssh",
                "isSsh": true,
                "sshPort": 2222,
                "sshTarget": "dev@build-box",
                "lastOnlineAt": 1766006700000_i64
            }
        ],
        "pairing": null,
        "identity": {
            "plainTextKey": false,
            "keyFailed": false,
            "degraded": false
        },
        "relay": {
            "state": "off",
            "enabled": false,
            "candidates": []
        }
    })
}

pub(super) fn hosting_snapshot() -> Value {
    json!({
        "revision": 1,
        "state": "off",
        "name":"Orbit Desktop",
        "cloud":true,
        "directEnabled":true,
        "preventSleep":"off",
        "relay": {
            "discoverable":true,"listed":false,"measuring":false,
            "pools":[
                {"slot":"community","enabled":true,"state":"off","connected":0,"nodes":[]},
                {"slot":"official","enabled":false,"state":"off","connected":0,"nodes":[]}
            ]
        },
        "plainTextKey": false,
        "addresses": [],
        "devices": [],
        "pairing": null
    })
}

fn active_hosting(revision: u64) -> Value {
    let now = crate::hosts_live::incoming::now_unix_ms();
    let mut data = hosting_snapshot();
    data["revision"] = json!(revision);
    data["enabled"] = json!(true);
    data["state"] = json!("listening");
    data["configuredPort"] = json!(10086);
    data["port"] = json!(10086);
    data["addresses"] = json!(["192.0.2.10:10086", "198.51.100.12:10086"]);
    data["relay"]["listed"] = json!(true);
    data["relay"]["pools"][0] = json!({
        "slot":"community","enabled":true,"state":"connected","connected":2,"rtt":27,
        "nodes":[
            {"name":"Singapore","state":"connected","rtt":27},
            {"name":"Tokyo","state":"connected","rtt":45},
            {"name":"Frankfurt","state":"standby","rtt":123}
        ]
    });
    data["devices"] = json!([
        {"id":"phone","name":"Orbit Phone","kind":"ios","platform":"iOS 18","online":true},
        {"id":"android","name":"Pixel","kind":"android","platform":"Android 15","lastConnectedAt":now-5400000},
        {"id":"tablet","name":"HUAWEI MatePad 11.5","kind":"harmonyos","platform":"HarmonyOS","lastConnectedAt":now-95000000},
        {"id":"notebook","name":"Studio","kind":"desktop","platform":"darwin","lastConnectedAt":now-380000000}
    ]);
    data
}

pub(super) fn access_snapshot() -> Value {
    json!({
        "revision": 1,
        "activeSessionBound": false,
        "activeSessionTitle": null,
        "remotePairingSupported": false,
        "devices": { "status": "ok", "items": [] },
        "leases": { "status": "ok", "items": [] },
        "forwards": { "status": "ok", "items": [] }
    })
}

fn rd_hosts_list() -> Value {
    json!({
        "hosts": [
            {
                "id": "00000000000000000000000000000001",
                "name": "Studio Mac",
                "platform": "darwin",
                "online": true,
                "state": "online",
                "version": "0.9.4",
                "via": "lan",
                "supportsDataLane": true,
                "supportsP2p": true,
                "onBlockedRdRelay": false
            },
            {
                "id": "00000000000000000000000000000003",
                "name": "Windows Lab",
                "platform": "win32",
                "online": true,
                "state": "online",
                "version": "0.9.4",
                "via": "relay",
                "supportsDataLane": true,
                "supportsP2p": true,
                "onBlockedRdRelay": true
            },
            {
                "id": "00000000000000000000000000000002",
                "name": "Build Box",
                "platform": "linux",
                "online": false,
                "state": "offline",
                "version": "0.9.3",
                "via": null,
                "supportsDataLane": false,
                "supportsP2p": false,
                "onBlockedRdRelay": false
            }
        ],
        "session": null
    })
}

fn rd_empty_hosts_event() -> Value {
    json!({
        "event": "hosts",
        "hosts": []
    })
}

pub(super) fn providers_snapshot() -> Value {
    json!({
        "revision": 1,
        "providers": [
            {
                "id": FIXTURE_PROVIDER_ID,
                "name": "Example Relay",
                "kind": "custom",
                "readOnly": false,
                "isLocal": false,
                "hostLabel": "api.relay.example:8443",
                "protocolHosts": {
                    "anthropic": "api.relay.example:8443",
                    "chat": "api.relay.example:8443"
                },
                "protocols": ["anthropic", "chat"],
                "authKind": "bearer",
                "keyConfigured": true,
                "hasCustomHeaders": false,
                "hasBalanceSpec": false,
                "status": "connected",
                "errorKind": null,
                "latencyMs": 84,
                "protocolStatuses": [
                    { "protocol": "anthropic", "status": "ok", "latencyMs": 84 },
                    { "protocol": "chat", "status": "ok", "latencyMs": 92 }
                ],
                "balance": null,
                "enabledModelCount": 1,
                "totalModelCount": 1,
                "models": [
                    {
                        "id": "example-sonnet",
                        "name": "Example Sonnet",
                        "enabled": true,
                        "recommended": true,
                        "reasoning": true,
                        "contextWindow": 200000,
                        "source": "custom",
                        "missingUpstream": false,
                        "protocols": ["anthropic", "chat"]
                    }
                ]
            }
        ],
        "agents": [
            {
                "agentId": "codex",
                "name": "Codex",
                "harnessId": "codex",
                "supportedProtocols": ["chat", "responses"],
                "officialDisabled": false,
                "defaultSelection": { "kind": "official" },
                "bindings": [],
                "compatibleProviders": [
                    {
                        "providerId": FIXTURE_PROVIDER_ID,
                        "route": { "kind": "direct", "protocol": "chat" }
                    }
                ]
            }
        ],
        "discoveredChecked": false,
        "discovered": [],
        "syncPreview": null,
        "partialWrite": null
    })
}

fn sharing_snapshot() -> Value {
    json!({
        "revision": 1,
        "supported": true,
        "listening": false,
        "installed": false,
        "enabled": false,
        "permissionsReady": false,
        "viewerCount": 0,
        "state": "off"
    })
}

fn sharing_permissions_snapshot() -> Value {
    json!({
        "revision": 2,
        "supported": true,
        "listening": true,
        "installed": true,
        "enabled": false,
        "permissionsReady": false,
        "viewerCount": 0,
        "state": "off",
        "reason": "permissions_required"
    })
}

fn provider_bridge_snapshot() -> Value {
    json!({
        "revision": 1,
        "supported": true,
        "installed": false,
        "version": "",
        "state": "idle"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access_live::Snapshot as AccessSnapshot,
        hosts_live::{
            HostConnState, RelayState, Snapshot as HostsSnapshot,
            incoming::{HostState as HostingState, Snapshot as HostingSnapshot},
        },
        providers_live::Snapshot as ProvidersSnapshot,
        sharing_live::{SharingPhase, Snapshot as SharingSnapshot},
    };

    #[test]
    fn remote_fixtures_deserialize_into_live_snapshots_with_synthetic_data() {
        let hosts: HostsSnapshot = serde_json::from_value(hosts_snapshot()).unwrap();
        assert_eq!(hosts.revision, 1);
        assert_eq!(hosts.hosts.len(), 2);
        assert_eq!(hosts.hosts[0].state, HostConnState::Online);
        assert!(hosts.hosts[0].online);
        assert_eq!(hosts.hosts[1].state, HostConnState::Offline);
        assert!(!hosts.hosts[1].online);
        assert!(!hosts.hosts[1].is_removed());
        assert!(hosts.pairing.is_none());
        let relay = hosts.relay.as_ref().unwrap();
        assert_eq!(relay.state, RelayState::Off);
        assert!(!relay.enabled);
        assert!(relay.candidates.is_empty());

        let hosting: HostingSnapshot = serde_json::from_value(hosting_snapshot()).unwrap();
        assert_eq!(hosting.revision, 1);
        assert_eq!(hosting.state, HostingState::Off);
        assert!(!hosting.plain_text_key);
        assert!(hosting.addresses.is_empty());
        assert!(hosting.devices.is_empty());
        assert!(hosting.pairing.is_none());

        let sharing: SharingSnapshot = serde_json::from_value(sharing_snapshot()).unwrap();
        assert_eq!(sharing.revision, 1);
        assert!(sharing.supported);
        assert!(!sharing.listening);
        assert!(!sharing.installed);
        assert!(!sharing.enabled);
        assert!(!sharing.permissions_ready);
        assert_eq!(sharing.viewer_count, 0);
        assert_eq!(sharing.state, SharingPhase::Off);
        assert!(!sharing.show_global_indicator());

        let sharing_perm: SharingSnapshot =
            serde_json::from_value(sharing_permissions_snapshot()).unwrap();
        assert_eq!(sharing_perm.revision, 2);
        assert!(sharing_perm.supported);
        assert!(sharing_perm.listening);
        assert!(sharing_perm.installed);
        assert!(!sharing_perm.enabled);
        assert!(!sharing_perm.permissions_ready);
        assert_eq!(sharing_perm.state, SharingPhase::Off);
        assert_eq!(sharing_perm.reason.as_deref(), Some("permissions_required"));
        assert!(!sharing_perm.show_global_indicator());

        let access: AccessSnapshot = serde_json::from_value(access_snapshot()).unwrap();
        assert_eq!(access.revision, 1);
        assert_eq!(access.devices.count(), Some(0));
        assert_eq!(access.leases.count(), Some(0));
        assert_eq!(access.forwards.count(), Some(0));

        let providers: ProvidersSnapshot = serde_json::from_value(providers_snapshot()).unwrap();
        assert_eq!(providers.revision, 1);
        assert_eq!(providers.providers.len(), 1);
        assert_eq!(providers.providers[0].id, FIXTURE_PROVIDER_ID);
        assert!(!providers.providers[0].is_read_only());

        let bridge = provider_bridge_snapshot();
        assert_eq!(bridge["revision"], 1);
        assert_eq!(bridge["supported"], true);
        assert_eq!(bridge["installed"], false);
        assert_eq!(bridge["version"], "");
        assert_eq!(bridge["state"], "idle");
        assert!(bridge.get("progress").is_none());
        assert!(bridge.get("reason").is_none());

        let rd = rd_hosts_list();
        assert!(rd["session"].is_null());
        let rd_hosts = rd["hosts"].as_array().unwrap();
        assert_eq!(rd_hosts.len(), 3);
        assert!(rd_hosts.iter().any(|h| h["online"].as_bool() == Some(true)));
        assert!(
            rd_hosts
                .iter()
                .any(|h| h["online"].as_bool() == Some(false))
        );

        let empty = rd_empty_hosts_event();
        assert_eq!(empty["event"], "hosts");
        assert_eq!(empty["hosts"].as_array().unwrap().len(), 0);
    }
}
