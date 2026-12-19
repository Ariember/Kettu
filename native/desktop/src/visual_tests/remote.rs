//! Render remote hosts settings, remote desktop hub states and model provider
//! editing with fixed, purely in-memory fixture responses. No subprocess,
//! network socket, real host or credential store is touched.
use super::{frame, host::wait_for};
use crate::{
    Page, Workbench,
    host::{Host, Request},
    settings::SectionId,
};
use gpui::{AsyncWindowContext, Entity, Result};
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
                            ("settings", "get" | "patch") => {
                                let saved = crate::settings_live::capture(&app.settings);
                                app.receive_settings(id, token, Ok(saved), window, cx);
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
                            ("account", "status") => app.receive_account(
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
                            ("hosts", "list") => {
                                app.receive_hosts(id, token, Ok(hosts_snapshot()), window, cx);
                            }
                            ("hosting", "status") => {
                                app.receive_hosting(id, token, Ok(hosting_snapshot()), window, cx);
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

    // Frame 1: Settings > Remote & access with synthetic online + offline hosts.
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
        "hosts": [
            {
                "id": "00000000000000000000000000000001",
                "name": "Studio Mac",
                "systemName": "studio-mac.local",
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

fn hosting_snapshot() -> Value {
    json!({
        "revision": 1,
        "state": "off",
        "plainTextKey": false,
        "addresses": [],
        "devices": [],
        "pairing": null
    })
}

fn access_snapshot() -> Value {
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

fn providers_snapshot() -> Value {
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
