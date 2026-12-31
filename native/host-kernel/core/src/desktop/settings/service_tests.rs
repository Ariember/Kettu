//! Focused unit and regression tests for `desktop::settings::service`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::{GPUI_PROFILE_LOCK_FILE, NEEDS_HOST, SETTINGS_FILE_NAME, load_settings, service};

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oinas-settings-svc-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let target = self.0.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(target, content).expect("write temp file");
    }

    fn read_settings_json(&self) -> Value {
        let text = fs::read_to_string(self.0.join(SETTINGS_FILE_NAME)).expect("read settings.json");
        serde_json::from_str(&text).expect("valid settings json")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn patch_general_appearance_shortcuts_and_preserves_untouched_host_fields() {
    let dir = TempProfile::new("patch-preserve");
    let secret = "dpapi-sealed-canary-value";
    let initial_disk = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "hostFilter": "this-computer",
        "lastSession": "sess-1",
        "networkProxy": { "sealedUrl": secret, "noProxy": "localhost" },
        "browserProxy": { "sealedUrl": secret, "noProxy": "" },
        "agentNetworks": { "codex": { "sealedUrl": secret, "noProxy": "" } },
        "marketServers": { "sealed": secret },
        "developerPaths": { "shellPath": null, "worktreeRoot": null },
        "desktopPreferences": {
            "agentPasswords": true,
            "computerUse": { "enabled": false, "stopShortcut": "Control+Alt+Shift+." }
        },
        "hosting": { "enabled": false, "name": "Workstation" },
        "detected": ["claude-code", "codex"],
        "agentOverrides": {
            "pi": { "permissionModes": true }
        },
        "notifications": {
            "sounds": { "approval": "chime", "error": "basso" }
        },
        "terminal": {
            "fontSize": 13,
            "fontFamily": "Cascadia Code"
        },
        "onboarding": { "done": true, "step": "agents" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial_disk.to_string());

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    let req = json!({
        "action": "patch",
        "patch": {
            "general": {
                "language": "zh-CN",
                "defaultAgent": "codex",
                "sendKey": "mod-enter",
                "sessionTitleConstraints": "concise"
            },
            "appearance": {
                "theme": "dark",
                "appIcon": "default",
                "trayIconColor": "#abc",
                "textSize": "large",
                "codeSize": "small",
                "zoom": 1.25,
                "uiSize": 14,
                "sidebarStyle": "activity",
                "fonts": { "code": "JetBrains Mono" },
                "toolbarLeft": ["pin", "search"],
                "toolbarRight": ["activity", "new-session", "overview", "all-history", "terminal", "settings"],
                "toolbarHidden": ["settings", "history"]
            },
            "shortcuts": {
                "overrides": {
                    "searchSessions": "mod+shift+k",
                    "newSession": "Mod+N"
                },
                "stopSession": "double-esc",
                "toggleWindow": "alt+space",
                "captureArea": "",
                "captureAreaGlobal": true
            },
            "notifications": {
                "sounds": { "error": "glass" }
            },
            "terminal": {
                "fontSize": 15,
                "fontFamily": null
            },
            "agents": {
                "antigravity": { "autoCompactThreshold": 70 }
            }
        }
    });

    let (resp, next) = service(dir.path(), &raw, &snap, &req, false, None).expect("patch ok");
    let (next_raw, next_snap) = next.expect("write should return updated state");

    // Revision bumped, patch response omits get-only keys while next_snap keeps them.
    assert_eq!(resp["revision"], json!(1));
    assert_eq!(next_snap["revision"], json!(1));
    assert!(resp.get("notificationBadge").is_none());
    assert!(resp.get("hostFilter").is_none());
    assert!(resp.get("computerStopShortcut").is_none());
    assert_eq!(next_snap["hostFilter"], json!("this-computer"));
    assert_eq!(
        next_snap["computerStopShortcut"],
        json!("Control+Alt+Shift+.")
    );
    assert_eq!(next_snap["notificationBadge"], json!(0));

    // Normalized values applied.
    assert_eq!(resp["general"]["language"], json!("zh-CN"));
    assert_eq!(resp["general"]["defaultAgent"], json!("codex"));
    assert_eq!(resp["general"]["sendKey"], json!("mod-enter"));
    assert_eq!(resp["appearance"]["appIcon"], json!("kettu"));
    assert_eq!(resp["appearance"]["trayIconColor"], json!("#AABBCC"));
    assert_eq!(resp["appearance"]["textSize"], json!(16));
    assert_eq!(resp["appearance"]["codeSize"], json!(11));
    assert_eq!(resp["appearance"]["zoom"], json!(1.25));
    assert_eq!(
        resp["shortcuts"]["overrides"],
        json!({ "searchSessions": "Mod+Shift+K" })
    );
    assert_eq!(resp["shortcuts"]["toggleWindow"], json!("Alt+Space"));
    assert_eq!(resp["shortcuts"]["stopSession"], json!("double-esc"));
    assert_eq!(resp["notifications"]["sounds"]["approval"], json!("chime"));
    assert_eq!(resp["notifications"]["sounds"]["error"], json!("glass"));
    assert_eq!(resp["terminal"]["fontSize"], json!(15));
    assert!(resp["terminal"].get("fontFamily").is_none());
    assert_eq!(
        resp["agents"],
        json!({ "antigravity": { "autoCompactThreshold": 70 } })
    );

    // Disk file preserved every untouched host field and version = 1.
    let on_disk = dir.read_settings_json();
    assert_eq!(on_disk, next_raw);
    assert_eq!(on_disk["version"], json!(1));
    assert_eq!(on_disk["defaultAgentCustomized"], json!(true));
    assert_eq!(on_disk["networkProxy"]["sealedUrl"], json!(secret));
    assert_eq!(on_disk["browserProxy"]["sealedUrl"], json!(secret));
    assert_eq!(
        on_disk["agentNetworks"]["codex"]["sealedUrl"],
        json!(secret)
    );
    assert_eq!(on_disk["marketServers"]["sealed"], json!(secret));
    assert_eq!(on_disk["hosting"]["name"], json!("Workstation"));
    assert_eq!(on_disk["detected"], json!(["claude-code", "codex"]));
    assert_eq!(
        on_disk["agentOverrides"]["pi"]["permissionModes"],
        json!(true)
    );
    assert_eq!(
        on_disk["agentOverrides"]["antigravity"]["autoCompactThreshold"],
        json!(70)
    );

    // Reloading through load_settings matches next_snap (aside from runtime revision).
    let (_, reloaded) = load_settings(dir.path(), false, None).expect("reload persisted");
    assert_eq!(reloaded["general"]["language"], json!("zh-CN"));
    assert_eq!(reloaded["appearance"]["trayIconColor"], json!("#AABBCC"));
    assert_eq!(
        reloaded["notifications"]["sounds"]["approval"],
        json!("chime")
    );
    assert_eq!(reloaded["notifications"]["sounds"]["error"], json!("glass"));
    assert_eq!(reloaded["piPermissionModes"], json!(true));
    assert_eq!(
        reloaded["agents"],
        json!({ "antigravity": { "autoCompactThreshold": 70 } })
    );
    assert_eq!(reloaded["customHostName"], json!("Workstation"));
    assert_eq!(reloaded["hostFilter"], json!("this-computer"));
    assert!(reloaded["terminal"].get("fontFamily").is_none());

    // Clearing antigravity autoCompactThreshold removes only antigravity override, keeping pi.
    let clear_req = json!({
        "action": "patch",
        "patch": { "agents": { "antigravity": { "autoCompactThreshold": 85 } } }
    });
    let (resp2, next2) =
        service(dir.path(), &next_raw, &next_snap, &clear_req, false, None).expect("clear agy");
    let (raw2, snap2) = next2.expect("updated");
    assert_eq!(resp2["revision"], json!(2));
    assert!(resp2.get("agents").is_none());
    assert!(snap2.get("agents").is_none());
    assert!(raw2["agentOverrides"].get("antigravity").is_none());
    assert_eq!(raw2["agentOverrides"]["pi"]["permissionModes"], json!(true));
}

#[test]
fn fresh_locked_profile_first_write_preserves_onboarding_and_auto_update_flag() {
    let dir = TempProfile::new("fresh-write");
    dir.write(GPUI_PROFILE_LOCK_FILE, "");

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load fresh");
    assert_eq!(raw, json!({}));
    assert_eq!(snap["updates"]["autoUpdateSafeExtensions"], json!(true));
    assert_eq!(
        snap["onboarding"],
        json!({ "done": false, "step": "welcome" })
    );

    let req = json!({
        "action": "patch",
        "patch": { "general": { "language": "en" } }
    });
    let (_, next) = service(dir.path(), &raw, &snap, &req, false, None).expect("write fresh");
    let (next_raw, _) = next.expect("persisted");
    assert_eq!(next_raw["version"], json!(1));
    assert_eq!(next_raw["promptSuggestionsDefaultOn"], json!(true));
    assert_eq!(
        next_raw["onboarding"],
        json!({ "done": false, "step": "welcome" })
    );
    assert_eq!(next_raw["updates"]["autoUpdateSafeExtensions"], json!(true));

    let (_, reloaded) = load_settings(dir.path(), false, None).expect("reload fresh");
    assert_eq!(
        reloaded["onboarding"],
        json!({ "done": false, "step": "welcome" })
    );
    assert_eq!(reloaded["updates"]["autoUpdateSafeExtensions"], json!(true));
    assert_eq!(reloaded["general"]["language"], json!("en"));
}

#[test]
fn patch_validation_errors_match_live_settings_error_codes() {
    let dir = TempProfile::new("patch-errors");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Empty patch / bad wrapper -> invalid_request
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch", "patch": {} }),
            false,
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch" }),
            false,
            None
        ),
        Err("invalid_request")
    );

    // Unknown section or host-only key -> unexpected_field
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch", "patch": { "remote": { "enabled": true } } }),
            false,
            None
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch", "patch": { "general": { "scratchRoot": "/tmp/x" } } }),
            false,
            None
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch", "patch": { "agents": { "codex": { "enabled": false } } } }),
            false,
            None
        ),
        Err("unexpected_field")
    );

    // Invalid values on allowlisted keys -> invalid_request
    let invalid_patches = [
        json!({ "general": { "language": "fr" } }),
        json!({ "appearance": { "codeSize": -1 } }),
        json!({ "appearance": { "sidebarStyle": "unknown" } }),
        json!({ "appearance": { "toolbarLeft": ["pin"] } }), // missing toolbarRight
        json!({ "appearance": { "toolbarLeft": ["pin"], "toolbarRight": ["pin"] } }), // overlap + missing
        json!({ "appearance": { "sidebarOrder": ["overview"] } }), // missing pages
        json!({ "shortcuts": { "toggleWindow": "Mod+C" } }),       // reserved
        json!({ "shortcuts": { "overrides": { "unknown": "Mod+K" } } }),
        json!({ "shortcuts": { "overrides": { "searchSessions": "K" } } }), // missing modifier
        json!({ "cli": {} }),
        json!({ "cli": { "agents": {} } }),
        json!({ "atLimit": { "codex": { "mode": "swap", "to": [{ "agent": "codex" }] } } }),
        json!({ "agents": { "antigravity": { "autoCompactThreshold": 5 } } }),
    ];
    for patch in invalid_patches {
        let req = json!({ "action": "patch", "patch": patch });
        assert_eq!(
            service(dir.path(), &raw, &snap, &req, false, None),
            Err("invalid_request"),
            "expected invalid_request for {req}"
        );
    }
    assert!(!dir.path().join(SETTINGS_FILE_NAME).exists());
}

#[test]
fn side_effect_patches_and_host_actions_delegate_without_writing() {
    let dir = TempProfile::new("delegate");
    let custom_scratch = if cfg!(windows) {
        r"C:\work\scratch"
    } else {
        "/tmp/scratch"
    };
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "desktopPreferences": { "scratchRoot": custom_scratch },
            "networkProxy": { "sealedUrl": "c2VhbGVk", "noProxy": "" },
            "onboarding": { "done": false, "step": "welcome" }
        })
        .to_string(),
    );
    dir.write("state/sessions.json", r#"{"version":1,"sessions":[]}"#);
    dir.write("remote/account.json", r#"{"version":1}"#);

    let before = fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("before");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    let delegated_requests = [
        // restoreLastSession toggle must purge drafts in Node
        json!({ "action": "patch", "patch": { "general": { "restoreLastSession": false } } }),
        // scratchSessionSubdirs=false with custom scratchRoot needs disk/project check
        json!({ "action": "patch", "patch": { "general": { "scratchSessionSubdirs": false } } }),
        // cloud.enabled toggle triggers account/sync/hosting listeners
        json!({ "action": "patch", "patch": { "cloud": { "enabled": false } } }),
        // cli.agents.enabled=true starts CLI listener
        json!({ "action": "patch", "patch": { "cli": { "agents": { "enabled": true } } } }),
        // usage.fromComputer toggle starts/stops external log scanner
        json!({ "action": "patch", "patch": { "usage": { "fromComputer": true } } }),
        // continueAfterLimit / atLimit with sessions.json present affects background wake
        json!({ "action": "patch", "patch": { "general": { "continueAfterLimit": true } } }),
        json!({ "action": "patch", "patch": { "atLimit": { "codex": { "mode": "wait", "to": [] } } } }),
        // onboarding advancing to sign-in with remote/account.json activates cloud_effective
        json!({ "action": "patch", "patch": { "onboarding": { "step": "sign-in" } } }),
        // sealed proxy read delegates
        json!({ "action": "networkProxy" }),
        // privileged / host-owned actions delegate
        json!({ "action": "setNetworkProxy", "mode": "environment" }),
        json!({ "action": "desktopPermissions" }),
        json!({ "action": "setDesktopPermission", "field": "enabled", "value": true }),
        json!({ "action": "agentToggle", "agentId": "codex", "enabled": false }),
        json!({ "action": "gitTools" }),
        json!({ "action": "desktopUpdate", "command": "status" }),
        json!({ "action": "today" }),
        json!({ "action": "agentsOverview" }),
    ];

    for req in delegated_requests {
        assert_eq!(
            service(dir.path(), &raw, &snap, &req, false, None),
            Err(NEEDS_HOST),
            "expected needs_host for {req}"
        );
    }

    let after = fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("after");
    assert_eq!(before, after, "delegated requests must never mutate disk");
}

#[test]
fn write_failure_returns_request_failed_never_needs_host() {
    let dir = TempProfile::new("write-fail");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Place a directory at settings.json.tmp to force atomic persistence failure.
    fs::create_dir(dir.path().join("settings.json.tmp")).expect("create blocking dir");

    let req = json!({
        "action": "patch",
        "patch": { "appearance": { "theme": "dark" } }
    });
    assert_eq!(
        service(dir.path(), &raw, &snap, &req, false, None),
        Err("request_failed")
    );
    assert!(!dir.path().join(SETTINGS_FILE_NAME).exists());
}

#[test]
fn host_filter_and_workspace_layout_memory_actions() {
    let dir = TempProfile::new("memory-actions");
    let project_dir = dir.path().join("demo-repo");
    fs::create_dir_all(&project_dir).expect("create project dir");
    let project_str = project_dir.to_str().expect("utf8 path").to_owned();

    dir.write(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [
                { "path": project_str, "name": "demo", "addedAt": 1, "lastOpenedAt": 1 }
            ]
        })
        .to_string(),
    );
    dir.write(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                { "id": "sess-a", "origin": "user", "archivedAt": null },
                { "id": "sess-b", "origin": "user", "archivedAt": null },
                { "id": "sess-arch", "origin": "user", "archivedAt": 12345 },
                { "id": "sess-routine", "origin": "routine", "archivedAt": null }
            ]
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // hostFilter write + no-op
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "hostFilter", "filter": "ws:team_1" }),
        false,
        None,
    )
    .expect("set hostFilter");
    assert_eq!(r, json!({ "action": "hostFilter", "filter": "ws:team_1" }));
    let (raw, snap) = next.expect("filter persisted");
    assert_eq!(snap["revision"], json!(0)); // hostFilter does not bump revision
    let (_, noop) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "hostFilter", "filter": "ws:team_1" }),
        false,
        None,
    )
    .expect("noop hostFilter");
    assert!(noop.is_none());
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "hostFilter", "filter": "ws:" }),
            false,
            None
        ),
        Err("invalid_request")
    );

    // rememberBoardView + no-op
    let board = json!({
        "placement": "side",
        "newSession": "wide",
        "lastOpen": true,
        "width": 380
    });
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "rememberBoardView", "boardView": board }),
        false,
        None,
    )
    .expect("boardView");
    assert_eq!(
        r,
        json!({ "remembered": true, "boardView": board, "revision": 1 })
    );
    let (raw, snap) = next.expect("boardView persisted");
    let (r_noop, noop) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "rememberBoardView", "boardView": board }),
        false,
        None,
    )
    .expect("boardView noop");
    assert!(noop.is_none());
    assert_eq!(r_noop["revision"], json!(1));

    // rememberTerminalDock
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "rememberTerminalDock", "terminalDock": { "placement": "bottom", "height": 260.4 } }),
        false,
        None,
    )
    .expect("terminalDock");
    assert_eq!(
        r,
        json!({
            "remembered": true,
            "terminalDock": { "placement": "bottom", "height": 260 },
            "revision": 2
        })
    );
    let (raw, snap) = next.expect("terminalDock persisted");

    // rememberProject valid + unavailable
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "rememberProject", "project": project_str }),
        false,
        None,
    )
    .expect("rememberProject");
    assert_eq!(r, json!({ "remembered": true }));
    let (raw, snap) = next.expect("project persisted");
    assert_eq!(snap["lastProject"], json!(project_str));
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "rememberProject", "project": "/not/registered" }),
            false,
            None
        ),
        Err("project_unavailable")
    );

    // remember valid session, reject archived/routine/unlisted
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "remember", "session": "sess-a" }),
        false,
        None,
    )
    .expect("remember");
    assert_eq!(r, json!({ "remembered": true }));
    let (raw, snap) = next.expect("session persisted");
    assert_eq!(snap["lastSession"], json!("sess-a"));

    for bad_session in ["sess-arch", "sess-routine", "sess-missing"] {
        assert_eq!(
            service(
                dir.path(),
                &raw,
                &snap,
                &json!({ "action": "remember", "session": bad_session }),
                false,
                None
            ),
            Err("invalid_request")
        );
    }

    // rememberSplit valid + unlisted pane rejected
    let split = json!({
        "root": {
            "kind": "split",
            "direction": "row",
            "share": 1,
            "children": [
                { "kind": "pane", "session": "sess-a", "share": 0.2 },
                { "kind": "pane", "session": "sess-b", "share": 0.6 }
            ]
        },
        "focus": "sess-b"
    });
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "rememberSplit", "split": split }),
        false,
        None,
    )
    .expect("rememberSplit");
    assert_eq!(r, json!({ "remembered": true }));
    let (_, snap) = next.expect("split persisted");
    assert_eq!(
        snap["lastSplit"]["root"]["children"][0]["share"],
        json!(0.25)
    );
    assert_eq!(
        snap["lastSplit"]["root"]["children"][1]["share"],
        json!(0.75)
    );
}

#[test]
fn host_workspaces_crud_lifecycle() {
    let dir = TempProfile::new("workspaces");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Empty read starts at revision 1.
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "hostWorkspaces" }),
        false,
        None,
    )
    .expect("list empty");
    assert!(next.is_none());
    assert_eq!(r, json!({ "revision": 1, "workspaces": [] }));

    // Create two workspaces.
    let (r1, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "hostWorkspaceCreate",
            "name": "  Team\nAlpha  ",
            "hostIds": ["this-computer", "remote-1", "remote-1"]
        }),
        false,
        None,
    )
    .expect("create ws1");
    let ws1_id = r1["addedId"].as_str().expect("addedId").to_owned();
    assert_eq!(r1["workspaces"][0]["name"], json!("Team Alpha"));
    assert_eq!(
        r1["workspaces"][0]["hostIds"],
        json!(["this-computer", "remote-1"])
    );
    let (raw, snap) = next.expect("ws1 persisted");

    let (r2, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "hostWorkspaceCreate",
            "name": "Beta",
            "hostIds": ["remote-2"]
        }),
        false,
        None,
    )
    .expect("create ws2");
    let ws2_id = r2["addedId"].as_str().expect("addedId").to_owned();
    let (raw, snap) = next.expect("ws2 persisted");

    // Rename + toggle member + reorder.
    let (r_ren, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "hostWorkspaceRename", "id": ws1_id, "name": "Alpha Renamed" }),
        false,
        None,
    )
    .expect("rename");
    assert_eq!(r_ren["workspaces"][0]["name"], json!("Alpha Renamed"));
    let (raw, snap) = next.expect("rename persisted");

    // Cannot remove the last member of Beta.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "hostWorkspaceToggleMember",
                "id": ws2_id,
                "hostId": "remote-2",
                "included": false
            }),
            false,
            None
        ),
        Err("operation_restricted")
    );

    // Reorder [ws2, ws1].
    let (r_ord, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "hostWorkspaceReorder", "ids": [ws2_id, ws1_id] }),
        false,
        None,
    )
    .expect("reorder");
    assert_eq!(r_ord["workspaces"][0]["id"], json!(ws2_id));
    let (raw, snap) = next.expect("reorder persisted");
    let cur_rev = r_ord["revision"].as_u64().expect("rev");

    // Delete requires confirmed=true and matching expectedRevision.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "hostWorkspaceDelete", "id": ws2_id, "confirmed": false }),
            false,
            None
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "hostWorkspaceDelete",
                "id": ws2_id,
                "confirmed": true,
                "expectedRevision": cur_rev + 5
            }),
            false,
            None
        ),
        Err("conflict")
    );
    let (r_del, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "hostWorkspaceDelete",
            "id": ws2_id,
            "confirmed": true,
            "expectedRevision": cur_rev
        }),
        false,
        None,
    )
    .expect("delete");
    assert_eq!(r_del["removedId"], json!(ws2_id));
    assert_eq!(r_del["workspaces"].as_array().map(Vec::len), Some(1));
    let (raw, _) = next.expect("delete persisted");
    assert!(raw.get("hostWorkspaces").is_some());

    // Reloading through load_settings validates persisted hostWorkspaces.
    load_settings(dir.path(), false, None).expect("reload workspaces");
}

#[test]
fn site_visits_and_plain_reads_work_locally() {
    let dir = TempProfile::new("site-visits-and-reads");
    let dev_path = if cfg!(windows) {
        r"C:\work\trees"
    } else {
        "/work/trees"
    };
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "developerPaths": { "shellPath": null, "worktreeRoot": dev_path },
            "networkProxy": {
                "url": "HTTP://Proxy.Example:80/",
                "noProxy": "localhost,127.0.0.1",
                "applyToBrowser": true
            },
            "browserProxy": { "mode": "direct" },
            "onboarding": { "done": true, "step": "agents" }
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    let (dev, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "developerPaths" }),
        false,
        None,
    )
    .expect("developerPaths");
    assert!(next.is_none());
    assert_eq!(dev, json!({ "shellPath": null, "worktreeRoot": dev_path }));

    let (folders, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "desktopFolders" }),
        false,
        None,
    )
    .expect("desktopFolders");
    assert!(next.is_none());
    assert_eq!(folders["scratchRoot"], Value::Null);
    assert_eq!(folders["scratchSessionSubdirs"], json!(true));

    let (net, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "networkProxy" }),
        false,
        None,
    )
    .expect("networkProxy");
    assert!(next.is_none());
    assert_eq!(
        net,
        json!({
            "mode": "custom",
            "url": "http://proxy.example",
            "noProxy": "localhost,127.0.0.1",
            "authenticated": false,
            "applyToBrowser": true
        })
    );

    let (bp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "browserProxy" }),
        false,
        None,
    )
    .expect("browserProxy");
    assert_eq!(bp, json!({ "mode": "direct" }));

    // siteVisits load / opened / forget / clear
    let host_a = "a".repeat(64);
    let site_a = "1".repeat(64);
    let host_b = "b".repeat(64);
    let site_b = "2".repeat(64);

    let (loaded, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "siteVisits", "op": "load" }),
        false,
        None,
    )
    .expect("load empty visits");
    assert!(next.is_none());
    assert_eq!(loaded, json!({ "visits": [] }));

    let (saved, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "siteVisits",
            "op": "opened",
            "visit": { "host": host_a, "site": site_a }
        }),
        false,
        None,
    )
    .expect("open visit a");
    assert!(next.is_none());
    assert_eq!(saved, json!({ "saved": true }));

    service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "siteVisits",
            "op": "opened",
            "visit": { "host": host_b, "site": site_b }
        }),
        false,
        None,
    )
    .expect("open visit b");

    service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "siteVisits", "op": "forget", "site": site_a }),
        false,
        None,
    )
    .expect("forget site a");

    let (after_forget, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "siteVisits", "op": "load" }),
        false,
        None,
    )
    .expect("load after forget");
    assert_eq!(
        after_forget,
        json!({ "visits": [{ "host": host_b, "site": site_b }] })
    );

    // Corrupt visits file can be repaired with confirmed clear.
    dir.write("browser-visits.json", "{corrupt");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "siteVisits", "op": "load" }),
            false,
            None
        ),
        Err("request_failed")
    );
    service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "siteVisits", "op": "clear", "confirm": true }),
        false,
        None,
    )
    .expect("clear corrupt visits");
    let (after_clear, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "siteVisits", "op": "load" }),
        false,
        None,
    )
    .expect("load after clear");
    assert_eq!(after_clear, json!({ "visits": [] }));
}

#[test]
fn patch_rejects_removed_plugin_and_memory_backend_fields_and_slot_keys() {
    let dir = TempProfile::new("reject-plugin-patches");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    let unexpected_patches = [
        json!({ "appearance": { "pluginSlots": { "p0123456789ab/slot": true } } }),
        json!({ "notifications": { "plugins": false } }),
        json!({ "notifications": { "pluginKinds": { "p0123456789ab/alert": { "sound": "chime" } } } }),
        json!({ "pluginMarketplace": { "skills": [], "mcp": [] } }),
        json!({ "plugins": { "enabled": [] } }),
        json!({ "pluginData": {} }),
        json!({ "memory": { "providers": { "defaultBackend": "plugin:p0123456789ab:mem" } } }),
        json!({ "memoryProviders": { "defaultBackend": "builtin" } }),
        json!({ "memoryRouting": { "global": "builtin" } }),
        json!({ "agents": { "plugin": { "autoCompactThreshold": 70 } } }),
    ];
    for patch in unexpected_patches {
        let req = json!({ "action": "patch", "patch": patch });
        assert_eq!(
            service(dir.path(), &raw, &snap, &req, false, None),
            Err("unexpected_field"),
            "expected unexpected_field for {req}"
        );
    }

    let plugin_slot = "p0123456789ab/slot";
    let invalid_patches = [
        json!({
            "appearance": {
                "sidebarOrder": [
                    "overview",
                    "artifacts",
                    "routines",
                    "marketplace",
                    "usage",
                    "remoteDesktop",
                    plugin_slot
                ]
            }
        }),
        json!({ "appearance": { "sidebarHidden": [plugin_slot] } }),
        json!({
            "appearance": {
                "toolbarLeft": ["pin", plugin_slot],
                "toolbarRight": ["search", "activity", "new-session", "overview", "all-history", "terminal", "settings"]
            }
        }),
        json!({ "appearance": { "toolbarHidden": [plugin_slot] } }),
        json!({ "appearance": { "trayWidgets": [{ "kind": plugin_slot, "size": "2x1" }] } }),
        json!({ "general": { "defaultAgent": "plugin" } }),
        json!({ "general": { "defaultAgent": "plugin~p0123456789ab-bot" } }),
        json!({ "general": { "lastUsedAgent": "plugin~p0123456789ab-bot" } }),
        json!({ "general": { "lightModel": { "mode": "pinned", "agentId": "plugin~p0123456789ab-bot", "model": "m" } } }),
        json!({ "general": { "thinkingTranslationModel": { "mode": "pinned", "agentId": "plugin~p0123456789ab-bot", "model": "m" } } }),
        json!({ "workflow": { "defaultStepAgent": { "mode": "pinned", "agentId": "plugin", "model": "m" } } }),
        json!({ "workflow": { "customModels": { "plugin~p0123456789ab-bot": ["m"] } } }),
        json!({ "atLimit": { "plugin~p0123456789ab-bot": { "mode": "wait", "to": [] } } }),
        json!({ "atLimit": { "codex": { "mode": "swap", "to": [{ "agent": "plugin~p0123456789ab-bot" }] } } }),
    ];
    for patch in invalid_patches {
        let req = json!({ "action": "patch", "patch": patch });
        assert_eq!(
            service(dir.path(), &raw, &snap, &req, false, None),
            Err("invalid_request"),
            "expected invalid_request for {req}"
        );
    }
    assert!(!dir.path().join(SETTINGS_FILE_NAME).exists());
}

#[test]
fn patch_writeback_preserves_unknown_private_and_legacy_plugin_fields_without_leaking() {
    let dir = TempProfile::new("preserve-private-and-legacy");
    let canary = "private-canary-value-999";
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "onboarding": { "done": true, "step": "agents" },
        "pluginMarketplace": {
            "skills": [{ "id": "plugin:p0123456789ab:old", "name": "old", "source": "plugin" }],
            "mcp": []
        },
        "plugins": { "installed": ["p0123456789ab"] },
        "memory": {
            "providers": { "defaultBackend": "plugin:p0123456789ab:mem" }
        },
        "privateVendorState": { "token": canary, "flags": [true, false] },
        "managedSkills": {
            "skills": [{ "id": "kettu:skill-one", "name": "skill-one", "source": "kettu" }],
            "disabledBuiltinSkills": []
        },
        "manualMcp": [
            { "id": "manual:11111111-2222-4333-8444-555555555555", "name": "local-mcp", "source": "manual" }
        ],
        "general": {
            "language": "en",
            "privateNote": canary
        },
        "appearance": {
            "theme": "light",
            "themeComponents": { "sidebar.row": "kettu" },
            "pluginSlots": { "p0123456789ab/slot": true }
        },
        "notifications": {
            "permission": true,
            "plugins": false,
            "pluginKinds": { "p0123456789ab/alert": { "sound": "chime" } }
        }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    let req = json!({
        "action": "patch",
        "patch": {
            "general": { "language": "zh-CN" },
            "appearance": { "theme": "dark" },
            "notifications": { "permission": false },
            "workflow": { "maxWorkingSteps": 8 }
        }
    });
    let (resp, next) = service(dir.path(), &raw, &snap, &req, false, None).expect("patch ok");
    let (next_raw, next_snap) = next.expect("persisted");

    // Public patch response and get snapshot leak nothing private or plugin-related.
    let (get_resp, _) = service(
        dir.path(),
        &next_raw,
        &next_snap,
        &json!({ "action": "get" }),
        false,
        None,
    )
    .expect("get ok");
    for payload in [&resp, &next_snap, &get_resp] {
        let text = payload.to_string();
        assert!(!text.contains(canary));
        assert!(!text.contains("pluginMarketplace"));
        assert!(!text.contains("pluginSlots"));
        assert!(!text.contains("pluginKinds"));
        assert!(!text.contains("privateVendorState"));
        assert!(!text.contains("privateNote"));
        assert!(!text.contains("p0123456789ab"));
        assert!(payload["notifications"].get("plugins").is_none());
        assert!(payload.get("plugins").is_none());
        assert!(payload.get("memory").is_none());
    }

    // Disk file preserved every untouched unknown/private/legacy field and non-plugin data.
    let on_disk = dir.read_settings_json();
    assert_eq!(on_disk, next_raw);
    assert_eq!(on_disk["general"]["language"], json!("zh-CN"));
    assert_eq!(on_disk["general"]["privateNote"], json!(canary));
    assert_eq!(on_disk["appearance"]["theme"], json!("dark"));
    assert_eq!(
        on_disk["appearance"]["themeComponents"],
        json!({ "sidebar.row": "kettu" })
    );
    assert_eq!(
        on_disk["appearance"]["pluginSlots"],
        json!({ "p0123456789ab/slot": true })
    );
    assert_eq!(on_disk["notifications"]["permission"], json!(false));
    assert_eq!(on_disk["notifications"]["plugins"], json!(false));
    assert_eq!(
        on_disk["notifications"]["pluginKinds"],
        json!({ "p0123456789ab/alert": { "sound": "chime" } })
    );
    assert_eq!(on_disk["pluginMarketplace"], initial["pluginMarketplace"]);
    assert_eq!(on_disk["plugins"], initial["plugins"]);
    assert_eq!(on_disk["memory"], initial["memory"]);
    assert_eq!(on_disk["privateVendorState"], initial["privateVendorState"]);
    assert_eq!(on_disk["managedSkills"], initial["managedSkills"]);
    assert_eq!(on_disk["manualMcp"], initial["manualMcp"]);
    assert_eq!(on_disk["workflow"]["maxWorkingSteps"], json!(8));

    // Reloading the written file succeeds and preserves the updated projection cleanly.
    let (_, reloaded) = load_settings(dir.path(), false, None).expect("reload persisted");
    assert_eq!(reloaded["general"]["language"], json!("zh-CN"));
    assert_eq!(reloaded["appearance"]["theme"], json!("dark"));
    assert_eq!(reloaded["notifications"]["permission"], json!(false));
    assert_eq!(reloaded["workflow"]["maxWorkingSteps"], json!(8));
    assert!(!reloaded.to_string().contains(canary));
    assert!(!reloaded.to_string().contains("p0123456789ab"));
}

#[test]
fn system_name_formats_platforms_and_serves_local_request() {
    use super::system_name::{format_system_name, parse_macos_product_version, parse_pretty_name};

    assert_eq!(
        format_system_name("win32", "10.0.26200", "x64", Some("Windows 10 Pro")),
        "Windows 11 (26200, x64)"
    );
    assert_eq!(
        format_system_name(
            "win32",
            "10.0.19045",
            "x64",
            Some("Microsoft Windows 10 Home")
        ),
        "Windows 10 (19045, x64)"
    );
    assert_eq!(
        format_system_name(
            "win32",
            "10.0.20348",
            "x64",
            Some("Windows Server 2022 Datacenter")
        ),
        "Windows Server 2022 (20348, x64)"
    );
    assert_eq!(
        format_system_name("win32", "10.0.26100", "arm64", None),
        "Windows (26100, arm64)"
    );
    assert_eq!(
        format_system_name("darwin", "15.4.1", "arm64", None),
        "macOS 15.4.1 (arm64)"
    );
    assert_eq!(
        format_system_name(
            "linux",
            "6.8.0",
            "x64",
            Some("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n")
        ),
        "Ubuntu 24.04.1 LTS (x64)"
    );
    assert_eq!(
        parse_pretty_name("PRETTY_NAME='Arch Linux'\n"),
        Some("Arch Linux".to_owned())
    );
    assert_eq!(
        parse_macos_product_version(
            "<dict><key>ProductVersion</key>\n\t<string>15.3.2</string></dict>"
        ),
        Some("15.3.2".to_owned())
    );

    let dir = TempProfile::new("system-name");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load cold");
    let (resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "systemName" }),
        false,
        None,
    )
    .expect("systemName local");
    assert!(next.is_none());
    let name = resp["system"].as_str().expect("system string");
    assert!(!name.is_empty() && name.len() <= 256);
    assert!(!name.chars().any(char::is_control));

    let err = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "systemName", "extra": true }),
        false,
        None,
    )
    .unwrap_err();
    assert_eq!(err, "unexpected_field");
}

#[test]
fn theme_state_serves_clean_cold_profile_and_delegates_custom_themes_or_tweaks() {
    let dir = TempProfile::new("theme-state");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load cold");

    let (resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState", "icons": ["Search01Icon", "Settings01Icon"] }),
        false,
        None,
    )
    .expect("clean cold themeState");
    assert!(next.is_none());

    let manifest = &resp["manifest"];
    assert_eq!(manifest["generation"], json!(1));
    assert_eq!(manifest["chosen"], json!("kettu"));
    assert_eq!(manifest["name"], json!("Kettu"));
    assert_eq!(manifest["fallback"], json!(false));
    assert_eq!(manifest["assetCount"], json!(0));
    assert_eq!(manifest["failedCount"], json!(0));
    assert_eq!(manifest["mix"]["backgrounds"], json!("theme"));
    assert_eq!(manifest["mix"]["appIcon"], json!(false));
    assert_eq!(manifest["mix"]["trayIcon"], json!(false));

    let installed = manifest["installed"].as_array().expect("installed array");
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0]["id"], json!("kettu"));
    assert_eq!(installed[0]["source"], json!("builtin"));
    assert_eq!(
        installed[0]["editor"]["light"]["inline"]["foreground"],
        json!("#a8431c")
    );
    assert_eq!(
        installed[0]["editor"]["light"]["inline"]["background"],
        json!("#feeee8")
    );
    assert_eq!(
        installed[0]["editor"]["light"]["inline"]["meets"],
        json!(true)
    );
    assert_eq!(
        installed[0]["editor"]["dark"]["inline"]["foreground"],
        json!("#f2a27c")
    );
    assert_eq!(
        installed[0]["editor"]["dark"]["inline"]["background"],
        json!("#352019")
    );
    assert_eq!(
        installed[0]["editor"]["dark"]["inline"]["meets"],
        json!(true)
    );
    assert_eq!(
        manifest["codeChoices"]
            .as_array()
            .expect("codeChoices")
            .len(),
        65
    );

    // OS junk files in empty theme directories are ignored.
    dir.write("themes/.DS_Store", "");
    dir.write("theme-tweaks/Thumbs.db", "");
    assert!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState" }),
            false,
            None,
        )
        .is_ok()
    );

    // Validation errors fail fast without waking Node.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState", "extra": 1 }),
            false,
            None,
        )
        .unwrap_err(),
        "unexpected_field"
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState", "icons": ["bad-icon!"] }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState", "safeMode": "other" }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Safe mode delegates to Node so `themeExitSafeMode` stays synchronized.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState", "safeMode": "flag" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );

    // Any installed custom theme delegates to Node so custom themes are never lost.
    dir.write(
        "themes/aurora.json",
        "{\"kettuTheme\":2,\"name\":\"Aurora\"}",
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    fs::remove_file(dir.path().join("themes/aurora.json")).expect("remove custom theme");

    // Any tweak directory (including tweaks to built-in `kettu`) delegates to Node.
    dir.write("theme-tweaks/kettu/tweak.json", "{\"version\":1}");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeState" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
}

#[test]
fn theme_state_reports_fallback_when_chosen_theme_is_missing_and_preserves_mix() {
    let dir = TempProfile::new("theme-fallback");
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "appearance": {
                "colorTheme": "removed-theme",
                "themeMix": {
                    "backgrounds": "kettu",
                    "code": "aurora",
                    "appIcon": true,
                    "trayIcon": false
                }
            }
        })
        .to_string(),
    );
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");
    let (resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState" }),
        false,
        None,
    )
    .expect("themeState fallback");

    let manifest = &resp["manifest"];
    assert_eq!(manifest["chosen"], json!("removed-theme"));
    assert_eq!(manifest["fallback"], json!(true));
    assert_eq!(manifest["mix"]["backgrounds"], json!("builtin"));
    assert_eq!(manifest["mix"]["code"], json!("aurora"));
    assert_eq!(manifest["mix"]["appIcon"], json!(true));
    assert_eq!(manifest["mix"]["trayIcon"], json!(false));
}

#[test]
fn git_tools_parses_classifies_projects_and_respects_proxy_boundary() {
    use super::git_tools::{
        AuthClass, GhState, ProbedTools, classify_gh_auth_status, parse_gh_version,
        parse_git_version, project_git_tools,
    };

    assert_eq!(
        parse_git_version("git version 2.49.0.windows.1\n"),
        Some("2.49.0.windows.1".to_owned())
    );
    assert_eq!(
        parse_gh_version("gh version 2.68.0 (2025-03-01)\nhttps://github.com/cli/cli\n"),
        Some("2.68.0".to_owned())
    );

    let ready_json = r#"{"hosts":{"github.com":[{"active":true,"login":"octocat","state":"success","tokenSource":"keyring"}]}}"#;
    assert_eq!(
        classify_gh_auth_status(ready_json, "", Some(0), false),
        AuthClass::Ready {
            account: Some("octocat".to_owned())
        }
    );

    let signed_out_json = r#"{"hosts":{"github.com":[{"active":true,"login":"octocat","state":"error","error":"The token in default is invalid."}]}}"#;
    assert_eq!(
        classify_gh_auth_status(signed_out_json, "", Some(1), false),
        AuthClass::SignedOut
    );

    let empty_hosts_json = r#"{"hosts":{}}"#;
    assert_eq!(
        classify_gh_auth_status(empty_hosts_json, "", Some(1), false),
        AuthClass::SignedOut
    );

    let transient_plain = "error connecting to api.github.com: i/o timeout";
    assert_eq!(
        classify_gh_auth_status("", transient_plain, Some(1), false),
        AuthClass::Transient {
            account: None,
            has_credentials: false,
        }
    );

    // `ghVersion` and `ghAccount` are only emitted when `ghState == "ready"`.
    assert_eq!(
        project_git_tools(&ProbedTools {
            git_found: true,
            git_version: Some("2.49.0".to_owned()),
            gh_state: GhState::SignedOut,
            gh_version: Some("2.68.0".to_owned()),
            gh_account: Some("octocat".to_owned()),
        }),
        json!({
            "gitFound": true,
            "gitVersion": "2.49.0",
            "ghState": "signed-out",
            "ghVersion": null,
            "ghAccount": null,
        })
    );
    assert_eq!(
        project_git_tools(&ProbedTools {
            git_found: true,
            git_version: Some("2.49.0".to_owned()),
            gh_state: GhState::Ready,
            gh_version: Some("2.68.0".to_owned()),
            gh_account: Some("octocat".to_owned()),
        }),
        json!({
            "gitFound": true,
            "gitVersion": "2.49.0",
            "ghState": "ready",
            "ghVersion": "2.68.0",
            "ghAccount": "octocat",
        })
    );

    // Custom network proxy delegates to Node so proxy transport is honored.
    let dir = TempProfile::new("git-tools-proxy");
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "networkProxy": { "url": "http://127.0.0.1:8080", "noProxy": "" }
        })
        .to_string(),
    );
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load proxy settings");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "gitTools" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "gitTools", "extra": 1 }),
            false,
            None,
        )
        .unwrap_err(),
        "unexpected_field"
    );
}

#[test]
fn diagnostics_status_reads_local_markers_and_delegates_stateful_or_debug_flows() {
    let dir = TempProfile::new("diag-status");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load cold");

    let (resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "status" }),
        false,
        None,
    )
    .expect("diagnostics status");
    assert!(next.is_none());
    assert_eq!(resp["failed"], json!(false));
    assert_eq!(resp["verboseUntil"], json!(0));
    assert_eq!(resp["recordingUntil"], json!(0));
    assert_eq!(resp["recorded"], json!(false));
    assert_eq!(resp["inspectorPort"], Value::Null);
    assert_eq!(resp["debugFailed"], json!(false));
    let folder = PathBuf::from(resp["folder"].as_str().expect("folder string"));
    assert!(folder.is_absolute() && folder.ends_with("logs"));
    assert!(folder.is_dir());

    // Valid future `detailed-until.json` is reflected accurately.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let active_until = now_ms + 60_000;
    dir.write("logs/detailed-until.json", &active_until.to_string());
    let (resp_verbose, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "status" }),
        false,
        None,
    )
    .expect("diagnostics verbose");
    assert_eq!(resp_verbose["verboseUntil"], json!(active_until));

    // Expired `detailed-until.json` reports 0.
    dir.write("logs/detailed-until.json", &(now_ms - 1_000).to_string());
    let (resp_expired, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "status" }),
        false,
        None,
    )
    .expect("diagnostics expired");
    assert_eq!(resp_expired["verboseUntil"], json!(0));

    // Corrupt `detailed-until.json` or debug markers delegate to Node.
    dir.write("logs/detailed-until.json", "not-a-number");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "status" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    fs::remove_file(dir.path().join("logs/detailed-until.json")).expect("cleanup detailed");

    dir.write("logs/debug-ports.json", "{}");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "status" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    fs::remove_file(dir.path().join("logs/debug-ports.json")).expect("cleanup debug-ports");

    // Non-status commands delegate to Node; unexpected fields on status fail validation.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "start" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "status", "extra": true }),
            false,
            None,
        )
        .unwrap_err(),
        "unexpected_field"
    );
}

#[test]
fn browser_and_brought_sites_serve_empty_cold_state_and_delegate_populated() {
    let dir = TempProfile::new("sites-cold");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load cold");

    let (browser_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "browserSites" }),
        false,
        None,
    )
    .expect("empty browserSites");
    assert_eq!(browser_resp, json!({ "revision": 1, "sites": [] }));

    let (brought_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "broughtSites" }),
        false,
        None,
    )
    .expect("empty broughtSites");
    assert_eq!(brought_resp, json!({ "revision": 1, "sites": [] }));

    // Empty v1 files still serve locally.
    dir.write(
        "state/browser-origins.json",
        &json!({ "version": 1, "projects": {} }).to_string(),
    );
    dir.write(
        "state/brought-sign-ins.json",
        &json!({ "version": 1, "sites": [] }).to_string(),
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "browserSites" }),
            false,
            None,
        )
        .expect("empty v1 browserSites")
        .0,
        json!({ "revision": 1, "sites": [] })
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "broughtSites" }),
            false,
            None,
        )
        .expect("empty v1 broughtSites")
        .0,
        json!({ "revision": 1, "sites": [] })
    );

    // Populated grants/sites delegate to Node so removal revisions stay authoritative.
    dir.write(
        "state/browser-origins.json",
        &json!({ "version": 1, "projects": { "C:\\repo": ["https://example.com"] } }).to_string(),
    );
    dir.write(
        "state/brought-sign-ins.json",
        &json!({ "version": 1, "sites": [{ "site": "example.com", "browser": "chrome", "profile": "Default", "at": 1 }] }).to_string(),
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "browserSites" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "broughtSites" }),
            false,
            None,
        )
        .unwrap_err(),
        NEEDS_HOST
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "browserSites", "extra": 1 }),
            false,
            None,
        )
        .unwrap_err(),
        "unexpected_field"
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "broughtSites", "extra": 1 }),
            false,
            None,
        )
        .unwrap_err(),
        "unexpected_field"
    );
}
