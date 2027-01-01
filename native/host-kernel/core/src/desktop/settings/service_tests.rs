//! Focused unit and regression tests for `desktop::settings::service`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::{GPUI_PROFILE_LOCK_FILE, SETTINGS_FILE_NAME, load_settings, service};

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
fn side_effect_patches_apply_natively_and_unknown_actions_return_unsupported_op() {
    let dir = TempProfile::new("native-patches");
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
            "hosting": { "enabled": true, "name": "My Desk" },
            "desktopPreferences": { "scratchRoot": custom_scratch },
            "networkProxy": { "sealedUrl": "c2VhbGVk", "noProxy": "" },
            "onboarding": { "done": false, "step": "welcome" }
        })
        .to_string(),
    );
    dir.write("composer-drafts.json", "{}");
    dir.write("composer-drafts.json.tmp", "{}");
    dir.write(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "sess-limited",
                    "origin": "user",
                    "archivedAt": null,
                    "lastTurn": { "continuesAt": 1900000000000i64 }
                }
            ]
        })
        .to_string(),
    );
    dir.write("state/projects.json", "{corrupt");
    dir.write("remote/account.json", r#"{"version":1}"#);

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Corrupt projects.json fails closed on direct scratch safety check without mutating disk.
    let before = fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("before");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "patch", "patch": { "general": { "scratchSessionSubdirs": false } } }),
            false,
            None,
        ),
        Err("request_failed")
    );
    assert_eq!(
        before,
        fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("unchanged")
    );

    // Unrecognized or externally routed actions return unsupported_op without mutating disk.
    for unknown_req in [
        json!({ "action": "desktopPermissions" }),
        json!({ "action": "setDesktopPermission", "field": "enabled", "value": true }),
        json!({ "action": "agentUnknownOperation", "agentId": "codex", "enabled": false }),
        json!({ "action": "desktopUpdate", "command": "status" }),
        json!({ "action": "today" }),
        json!({ "action": "agentsOverview" }),
    ] {
        assert_eq!(
            service(dir.path(), &raw, &snap, &unknown_req, false, None),
            Err("unsupported_op"),
            "expected unsupported_op for {unknown_req}"
        );
    }

    // restoreLastSession=false commits natively even with hosting.enabled=true and purges drafts.
    let (r1, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "patch", "patch": { "general": { "restoreLastSession": false } } }),
        false,
        None,
    )
    .expect("restoreLastSession native");
    assert_eq!(r1["general"]["restoreLastSession"], json!(false));
    let (raw, snap) = next.expect("persisted");
    assert!(!dir.path().join("composer-drafts.json").exists());
    assert!(!dir.path().join("composer-drafts.json.tmp").exists());
    assert_eq!(raw["hosting"]["enabled"], json!(true));
    assert_eq!(raw["hosting"]["name"], json!("My Desk"));

    // cloud.enabled, cli.agents.enabled, usage.fromComputer, continueAfterLimit, atLimit, onboarding
    // all commit natively while preserving unrelated host-only keys.
    let (r2, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "patch",
            "patch": {
                "cloud": { "enabled": false },
                "cli": { "agents": { "enabled": true } },
                "usage": { "fromComputer": true },
                "general": { "continueAfterLimit": true },
                "atLimit": { "codex": { "mode": "wait", "to": [] } },
                "onboarding": { "step": "sign-in" }
            }
        }),
        false,
        None,
    )
    .expect("native combined patch");
    assert_eq!(r2["cloud"]["enabled"], json!(false));
    assert_eq!(r2["cli"]["agents"]["enabled"], json!(true));
    assert_eq!(r2["usage"]["fromComputer"], json!(true));
    assert_eq!(r2["general"]["continueAfterLimit"], json!(true));
    assert_eq!(r2["onboarding"]["step"], json!("sign-in"));
    let (raw_after, _) = next.expect("combined persisted");
    assert_eq!(raw_after["hosting"]["enabled"], json!(true));
    assert_eq!(raw_after["networkProxy"]["sealedUrl"], json!("c2VhbGVk"));
}

#[test]
fn write_failure_returns_request_failed() {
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

    // Safe mode works natively and blocks non-exit actions until exited.
    let (safe_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState", "safeMode": "flag" }),
        false,
        None,
    )
    .expect("themeState safeMode");
    assert_eq!(
        safe_resp["manifest"]["safeMode"],
        json!({ "active": true, "reason": "flag" })
    );
    assert_eq!(safe_resp["manifest"]["chosen"], json!("kettu"));
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeChoose", "generation": 1, "id": "kettu" }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let (exited, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeExitSafeMode", "generation": 1, "keepBuiltin": false }),
        false,
        None,
    )
    .expect("themeExitSafeMode");
    assert!(exited["manifest"].get("safeMode").is_none());

    // Standalone custom JSON themes and plain tweaks now serve locally.
    dir.write(
        "themes/aurora.json",
        "{\"kettuTheme\":2,\"name\":\"Aurora\"}",
    );
    let (with_aurora, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState" }),
        false,
        None,
    )
    .expect("custom json theme served locally");
    assert_eq!(
        with_aurora["manifest"]["installed"]
            .as_array()
            .expect("installed")
            .len(),
        2
    );

    dir.write(
        "theme-tweaks/kettu/tweak.json",
        "{\"version\":1,\"fonts\":{\"prose\":\"inter\"}}",
    );
    let (with_tweak, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState" }),
        false,
        None,
    )
    .expect("builtin tweak served locally");
    assert_eq!(
        with_tweak["manifest"]["installed"][0]["tweaked"],
        json!(true)
    );
    assert_eq!(
        with_tweak["manifest"]["installed"][0]["editor"]["prose"],
        json!("inter")
    );

    // Packages or tweaks with CSS, HTML components, minKettuVersion, or corrupt JSON return explicit domain errors.
    dir.write("theme-tweaks/kettu/theme.css", ":root { color: red; }");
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
        "unsupported_op"
    );
    fs::remove_file(dir.path().join("theme-tweaks/kettu/theme.css")).expect("rm tweak css");

    dir.write(
        "themes/with-css/theme.json",
        "{\"kettuTheme\":2,\"name\":\"With Css\"}",
    );
    dir.write("themes/with-css/theme.css", ":root { --bg-app: #fff; }");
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
        "unsupported_op"
    );
    fs::remove_dir_all(dir.path().join("themes/with-css")).expect("rm with-css");

    dir.write(
        "themes/with-comp/theme.json",
        "{\"kettuTheme\":2,\"name\":\"With Comp\"}",
    );
    dir.write("themes/with-comp/components/sidebar.html", "<div></div>");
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
        "unsupported_op"
    );
    fs::remove_dir_all(dir.path().join("themes/with-comp")).expect("rm with-comp");

    dir.write(
        "themes/needs-ver.json",
        "{\"kettuTheme\":2,\"name\":\"Future\",\"minKettuVersion\":\"9.9.9\"}",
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
        "unsupported_version"
    );
    fs::remove_file(dir.path().join("themes/needs-ver.json")).expect("rm needs-ver");

    dir.write("themes/broken.json", "{not-json");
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
        "request_failed"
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

    // Corrupt network proxy fails closed before spawning git/gh; valid proxies resolve cleanly.
    let dir = TempProfile::new("git-tools-proxy");
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "networkProxy": { "url": "not-a-valid-proxy", "noProxy": "" }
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
        "request_failed"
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
fn diagnostics_handles_recording_cleanup_debug_markers_and_validation_locally() {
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

    // Corrupt `detailed-until.json` returns request_failed.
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
        "request_failed"
    );
    fs::remove_file(dir.path().join("logs/detailed-until.json")).expect("cleanup detailed");

    // `debug-ports.json` is parsed locally to surface `inspectorPort`.
    dir.write("logs/debug-ports.json", r#"{"inspectorPort":9229}"#);
    let (with_port, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "status" }),
        false,
        None,
    )
    .expect("diagnostics with debug port");
    assert_eq!(with_port["inspectorPort"], json!(9229));
    fs::remove_file(dir.path().join("logs/debug-ports.json")).expect("cleanup debug-ports");

    // start -> stop -> delete -> prepareDebug -> drop all execute locally.
    let (started, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "start" }),
        false,
        None,
    )
    .expect("diagnostics start");
    assert!(started["recordingUntil"].as_u64().unwrap_or(0) > 0);
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "delete" }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let (stopped, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "stop" }),
        false,
        None,
    )
    .expect("diagnostics stop");
    assert_eq!(stopped["recordingUntil"], json!(0));
    assert_eq!(stopped["recorded"], json!(true));

    dir.write("logs/gpui-2026-12-30.log", "{\"ok\":true}\n");
    let (deleted, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "delete" }),
        false,
        None,
    )
    .expect("diagnostics delete");
    assert_eq!(deleted["recorded"], json!(false));
    assert!(!dir.path().join("logs/gpui-2026-12-30.log").exists());

    service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "prepareDebug" }),
        false,
        None,
    )
    .expect("diagnostics prepareDebug");
    assert!(dir.path().join("logs/debug-once.json").is_file());

    // Unimplemented report bundling commands return unsupported_op; unknown commands return invalid_request.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "submit", "id": 1, "confirmed": true }),
            false,
            None,
        )
        .unwrap_err(),
        "unsupported_op"
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "diagnostics", "command": "bogus" }),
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

    // Empty v1 files still serve locally (each read advances the per-profile revision).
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
        json!({ "revision": 2, "sites": [] })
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
        json!({ "revision": 2, "sites": [] })
    );

    // Populated grants/sites serve locally and support revision-checked removal.
    let proj_path = if cfg!(windows) {
        r"C:\repo"
    } else {
        "/tmp/repo"
    };
    dir.write(
        "state/browser-origins.json",
        &json!({ "version": 1, "projects": { proj_path: ["https://example.com", "https://docs.rs"] } }).to_string(),
    );
    dir.write(
        "state/brought-sign-ins.json",
        &json!({
            "version": 1,
            "sites": [
                { "site": "example.com", "browser": "chrome", "profile": "Default", "at": 10 },
                { "site": "github.com", "browser": "edge", "profile": "Work", "at": 20 }
            ]
        })
        .to_string(),
    );

    let (browser_list, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "browserSites" }),
        false,
        None,
    )
    .expect("populated browserSites");
    assert_eq!(browser_list["sites"].as_array().map(Vec::len), Some(2));
    assert_eq!(browser_list["sites"][0]["name"], json!("example.com"));
    assert_eq!(browser_list["sites"][0]["projects"], json!(["repo"]));
    let browser_rev = browser_list["revision"].as_u64().expect("browser rev");

    // Wrong revision is restricted; matching revision removes by index and bumps revision.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "removeBrowserSite", "index": 0, "revision": browser_rev + 9 }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let (after_rm_browser, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "removeBrowserSite", "index": 0, "revision": browser_rev }),
        false,
        None,
    )
    .expect("removeBrowserSite");
    assert_eq!(after_rm_browser["removed"], json!("example.com"));
    assert_eq!(after_rm_browser["sites"].as_array().map(Vec::len), Some(1));
    assert_eq!(after_rm_browser["revision"], json!(browser_rev + 1));

    let (brought_list, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "broughtSites" }),
        false,
        None,
    )
    .expect("populated broughtSites");
    assert_eq!(brought_list["sites"].as_array().map(Vec::len), Some(2));
    assert_eq!(brought_list["sites"][0]["site"], json!("github.com"));
    let brought_rev = brought_list["revision"].as_u64().expect("brought rev");

    let (after_rm_brought, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "removeBroughtSite", "site": "github.com", "revision": brought_rev }),
        false,
        None,
    )
    .expect("removeBroughtSite");
    assert_eq!(after_rm_brought["removed"], json!("github.com"));
    assert_eq!(after_rm_brought["sites"].as_array().map(Vec::len), Some(1));
    assert_eq!(after_rm_brought["revision"], json!(brought_rev + 1));

    // Corrupt files fail with request_failed matching the Node host.
    dir.write("state/browser-origins.json", "{bad");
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
        "request_failed"
    );
    dir.write("state/brought-sign-ins.json", "{bad");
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
        "request_failed"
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

#[test]
fn custom_themes_full_local_lifecycle_and_asset_paging() {
    let dir = TempProfile::new("custom-themes-full");

    // 1) Standalone JSON theme.
    dir.write(
        "themes/aurora.json",
        &json!({
            "kettuTheme": 2,
            "name": "Aurora",
            "author": "Oinas",
            "version": "1.2.0",
            "light": {
                "code": "github-light",
                "colors": { "bg-app": "#f7f9fc", "text-primary": "#141820" }
            },
            "dark": {
                "code": "tokyo-night",
                "colors": { "bg-app": "#10141c", "text-primary": "#e5ecff" }
            }
        })
        .to_string(),
    );

    // 2) Format 2 package theme with PNG, WOFF2, WAV, code JSON, and declarative options.
    let pkg_assets = dir.path().join("themes/glass/assets");
    fs::create_dir_all(&pkg_assets).expect("create glass assets");

    let mut png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    png.resize(32, 0);
    fs::write(pkg_assets.join("bg.png"), &png).expect("write bg.png");
    fs::write(pkg_assets.join("search.png"), &png).expect("write search.png");
    fs::write(pkg_assets.join("json.png"), &png).expect("write json.png");

    let mut woff2 = b"wOF2".to_vec();
    woff2.resize(64, 0);
    fs::write(pkg_assets.join("custom.woff2"), &woff2).expect("write font");

    let mut wav = b"RIFF\x24\x00\x00\x00WAVE".to_vec();
    wav.resize(24, 0);
    fs::write(pkg_assets.join("done.wav"), &wav).expect("write wav");

    fs::write(
        pkg_assets.join("code-dark.json"),
        &json!({
            "colors": {
                "editor.foreground": "#d0d8ff",
                "editorLineNumber.foreground": "#667085"
            },
            "tokenColors": [
                { "scope": "keyword", "settings": { "foreground": "#ff88cc" } },
                { "scope": "comment", "settings": { "foreground": "#8899aa" } }
            ]
        })
        .to_string(),
    )
    .expect("write code theme");

    dir.write(
        "themes/glass/theme.json",
        &json!({
            "kettuTheme": 2,
            "name": "Frosted Glass",
            "version": "2.0.0",
            "preview": "assets/bg.png",
            "fonts": {
                "prose": "GlassSans",
                "faces": [{ "family": "GlassSans", "src": "assets/custom.woff2" }]
            },
            "tokens": { "radius": 8 },
            "backgrounds": {
                "window": { "src": "assets/bg.png", "fit": "cover", "overlay": "#000000", "overlayOpacity": 0.4 }
            },
            "icons": {
                "app": "assets/search.png",
                "ui": { "search": "assets/search.png" },
                "files": { "json": "assets/json.png" }
            },
            "sounds": { "turnEnded": "assets/done.wav" },
            "options": [
                {
                    "id": "compact",
                    "type": "toggle",
                    "label": { "en": "Compact", "zh-CN": "紧凑" },
                    "default": false,
                    "whenTrue": { "tokens": { "radius": 4 } }
                },
                {
                    "id": "accent",
                    "type": "choice",
                    "label": "Accent",
                    "default": "blue",
                    "choices": [
                        { "value": "blue", "label": "Blue" },
                        { "value": "amber", "label": "Amber", "patch": { "dark": { "colors": { "attention": "#f59e0b" } } } }
                    ]
                },
                {
                    "id": "blurLevel",
                    "type": "range",
                    "label": "Blur",
                    "default": 4,
                    "min": 0,
                    "max": 24,
                    "step": 2,
                    "unit": "px",
                    "target": "backgrounds.window.blur"
                }
            ],
            "light": { "colors": { "bg-app": "#ffffff", "text-primary": "#111111" } },
            "dark": { "code": "assets/code-dark.json", "colors": { "bg-app": "#121216", "text-primary": "#f0f0f4" } }
        })
        .to_string(),
    );
    dir.write(
        "theme-sources.json",
        &json!({
            "version": 1,
            "catalog": {},
            "marketplace": {},
            "github": {
                "glass": { "url": "https://github.com/acme/glass", "repo": "acme/glass" }
            }
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // 1. themeState with Chinese locale resolves localized option labels.
    let (state_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeState", "icons": ["Search01Icon"] }),
        true,
        None,
    )
    .expect("themeState");
    let m = &state_resp["manifest"];
    assert_eq!(m["generation"], json!(1));
    let installed = m["installed"].as_array().expect("installed");
    assert_eq!(installed.len(), 3);
    let glass_entry = installed
        .iter()
        .find(|e| e["id"] == "glass")
        .expect("glass entry");
    assert_eq!(glass_entry["source"], json!("github"));
    assert_eq!(glass_entry["repo"], json!("acme/glass"));
    assert_eq!(glass_entry["options"][0]["label"], json!("紧凑"));
    assert_eq!(glass_entry["icons"], json!(true));

    // 2. themeChoose switches to `glass`, persists colorTheme, and stages binary assets.
    let (choose_resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeChoose", "generation": 1, "id": "glass" }),
        false,
        None,
    )
    .expect("themeChoose glass");
    let (raw, snap) = next.expect("colorTheme persisted");
    assert_eq!(snap["appearance"]["colorTheme"], json!("glass"));
    assert_eq!(choose_resp["manifest"]["chosen"], json!("glass"));
    assert_eq!(
        choose_resp["manifest"]["light"]["values"]["radius-card"],
        json!(16.0)
    );
    assert!(choose_resp["manifest"]["light"]["ui"]["Search01Icon"].is_u64());
    assert!(choose_resp["manifest"]["sounds"]["turnEnded"].is_u64());
    assert!(choose_resp["manifest"]["dark"]["syntax"]["keyword"]["color"].is_u64());
    let asset_count = choose_resp["manifest"]["assetCount"]
        .as_u64()
        .expect("assetCount");
    assert!(asset_count >= 4);

    // 3. themeAssets pages binary assets; wrong generation conflicts; bad offset fails.
    let (page_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeAssets", "generation": 1, "offset": 0 }),
        false,
        None,
    )
    .expect("themeAssets");
    assert_eq!(page_resp["generation"], json!(1));
    assert_eq!(page_resp["offset"], json!(0));
    assert_eq!(page_resp["next"], Value::Null);
    assert_eq!(
        page_resp["resources"].as_array().map(Vec::len),
        Some(asset_count as usize)
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeAssets", "generation": 2, "offset": 0 }),
            false,
            None,
        )
        .unwrap_err(),
        "conflict"
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeAssets", "generation": 1, "offset": 999 }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // 4. themePreview + themePreviewAssets.
    let (prev_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themePreview", "generation": 1, "id": "glass" }),
        false,
        None,
    )
    .expect("themePreview");
    assert_eq!(prev_resp["preview"]["chosen"], json!("glass"));
    assert!(prev_resp["preview"]["light"]["cover"].is_u64());
    let (prev_assets, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themePreviewAssets", "generation": 1, "id": "glass", "offset": 0 }),
        false,
        None,
    )
    .expect("themePreviewAssets");
    assert!(
        !prev_assets["resources"]
            .as_array()
            .expect("resources")
            .is_empty()
    );

    // 5. themeMix toggles icons & mixes code from aurora; rejects invalid part ownership.
    let (mix_resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeMix", "generation": 1, "part": "themeIcons", "choice": true }),
        false,
        None,
    )
    .expect("themeMix icons");
    let (raw, snap) = next.expect("mix persisted");
    assert_eq!(mix_resp["manifest"]["mix"]["appIcon"], json!(true));
    assert_eq!(mix_resp["manifest"]["mix"]["trayIcon"], json!(true));
    assert!(mix_resp["manifest"]["light"]["app"].is_u64());

    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeMix", "generation": 1, "part": "sounds", "choice": "aurora" }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // 6. themeOptions applies toggle/range/choice and persists `tweak.json`.
    let (opt_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeOptions", "generation": 1, "id": "glass", "option": "compact", "value": true }),
        false,
        None,
    )
    .expect("themeOptions toggle");
    assert_eq!(
        opt_resp["manifest"]["light"]["values"]["radius"],
        json!(4.0)
    );
    assert!(dir.path().join("theme-tweaks/glass/tweak.json").is_file());

    let (opt_range, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeOptions", "generation": 1, "id": "glass", "option": "blurLevel", "value": 12 }),
        false,
        None,
    )
    .expect("themeOptions range");
    assert_eq!(
        opt_range["manifest"]["light"]["backgrounds"]["window"]["blur"],
        json!(12.0)
    );

    // 7. themeEdit modifies prose, code, inline, overlayOpacity, and resetPicture.
    let (edit_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeEdit", "generation": 1, "id": "glass", "field": "prose", "value": "GlassSans" }),
        false,
        None,
    )
    .expect("themeEdit prose");
    assert_eq!(edit_resp["manifest"]["fonts"]["prose"], json!("GlassSans"));

    let (edit_inline, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeEdit", "generation": 1, "id": "glass", "mode": "dark", "field": "inline", "value": "blue" }),
        false,
        None,
    )
    .expect("themeEdit inline");
    let glass_after = edit_inline["manifest"]["installed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "glass")
        .unwrap();
    assert_eq!(
        glass_after["editor"]["dark"]["inline"]["preset"],
        json!("blue")
    );

    let (edit_blur, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "themeEdit",
            "generation": 1,
            "id": "glass",
            "mode": "dark",
            "region": "window",
            "field": "overlayOpacity",
            "value": 0.75
        }),
        false,
        None,
    )
    .expect("themeEdit overlayOpacity");
    assert_eq!(
        edit_blur["manifest"]["dark"]["backgrounds"]["window"]["overlayOpacity"],
        json!(0.75)
    );

    // `darken` rejects invalid non-null value or themes with no contrast issues cleanly.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeEdit", "generation": 1, "id": "glass", "mode": "dark", "field": "darken", "value": true }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // 8. themeExport works for standalone/builtin and rejects package with font faces.
    let (exp_aurora, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeExport", "generation": 1, "id": "aurora" }),
        false,
        None,
    )
    .expect("export aurora");
    assert_eq!(exp_aurora["exported"]["name"], json!("Aurora"));
    assert!(
        exp_aurora["exported"]["text"]
            .as_str()
            .unwrap()
            .contains("\"kettuTheme\": 2")
    );
    let (exp_builtin, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeExport", "generation": 1, "id": "kettu" }),
        false,
        None,
    )
    .expect("export builtin");
    assert_eq!(exp_builtin["exported"]["name"], json!("My Theme"));
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeExport", "generation": 1, "id": "glass" }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // 9. themeReset clears tweaks.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeReset", "generation": 1, "id": "glass", "confirmed": false }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );
    let (reset_resp, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeReset", "generation": 1, "id": "glass", "confirmed": true }),
        false,
        None,
    )
    .expect("themeReset");
    assert!(!dir.path().join("theme-tweaks/glass").exists());
    assert_eq!(
        reset_resp["manifest"]["light"]["values"]["radius"],
        json!(8.0)
    );

    // 10. themeRemove deletes chosen theme, switches back to kettu, and prunes theme-sources.json.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeRemove", "generation": 1, "id": "kettu", "confirmed": true }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let (rm_resp, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "themeRemove", "generation": 1, "id": "glass", "confirmed": true }),
        false,
        None,
    )
    .expect("themeRemove glass");
    let (raw_after_rm, snap_after_rm) = next.expect("reverted to kettu");
    assert_eq!(snap_after_rm["appearance"]["colorTheme"], json!("kettu"));
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeCssOpen", "generation": 1, "id": "aurora" }),
            false,
            None,
        )
        .unwrap_err(),
        "conflict"
    );
    let (raw, snap) = (raw_after_rm, snap_after_rm);
    assert_eq!(rm_resp["manifest"]["chosen"], json!("kettu"));
    assert!(!dir.path().join("themes/glass").exists());
    let sources_after: Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join("theme-sources.json")).expect("read sources"),
    )
    .expect("valid sources");
    assert!(sources_after.get("github").is_none());

    // Unimplemented packaging/CSS/install theme actions return unsupported_op cleanly.
    for unsupported in [
        json!({ "action": "themeInstall", "generation": 1, "path": "/tmp/a.json", "confirmed": true }),
        json!({ "action": "themeCssOpen", "generation": 1, "id": "aurora" }),
        json!({ "action": "themePackagePrepare", "generation": 1, "id": "aurora" }),
    ] {
        assert_eq!(
            service(dir.path(), &raw, &snap, &unsupported, false, None).unwrap_err(),
            "unsupported_op"
        );
    }
    // themeReveal requires confirmed=true and rejects builtin kettu with operation_restricted.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "themeReveal", "generation": 1, "id": "kettu", "confirmed": true }),
            false,
            None,
        )
        .unwrap_err(),
        "operation_restricted"
    );
}

#[test]
fn developer_paths_and_scratch_root_local_writes_and_safety_checks() {
    let dir = TempProfile::new("dev-and-scratch");
    let worktrees = dir.path().join("my-worktrees");
    let scratch = dir.path().join("my-scratch");
    let project = dir.path().join("my-project");
    fs::create_dir_all(&worktrees).expect("mkdir worktrees");
    fs::create_dir_all(&scratch).expect("mkdir scratch");
    fs::create_dir_all(&project).expect("mkdir project");

    let worktrees_str = worktrees.to_str().unwrap().to_owned();
    let scratch_str = scratch.to_str().unwrap().to_owned();
    let project_str = project.to_str().unwrap().to_owned();

    dir.write(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [{ "path": project_str, "name": "proj", "addedAt": 1, "lastOpenedAt": 1 }]
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // pickDeveloperPath worktreeRoot set + clear
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "pickDeveloperPath", "field": "worktreeRoot", "path": worktrees_str }),
        false,
        None,
    )
    .expect("set worktreeRoot");
    assert_eq!(r["worktreeRoot"], json!(worktrees_str));
    let (raw, snap) = next.expect("worktree persisted");

    let (r_clear, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "pickDeveloperPath", "field": "worktreeRoot", "path": null }),
        false,
        None,
    )
    .expect("clear worktreeRoot");
    assert_eq!(r_clear["worktreeRoot"], Value::Null);
    let (raw, snap) = next.expect("worktree cleared");

    // setScratchRoot valid dir
    let (sr, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "setScratchRoot", "path": scratch_str }),
        false,
        None,
    )
    .expect("setScratchRoot");
    assert_eq!(sr["scratchRoot"], json!(scratch_str));
    let (raw, snap) = next.expect("scratchRoot persisted");

    // patch scratchSessionSubdirs=false works locally when scratchRoot does not overlap any project
    let (p_direct, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "patch", "patch": { "general": { "scratchSessionSubdirs": false } } }),
        false,
        None,
    )
    .expect("enable direct scratch mode");
    assert_eq!(p_direct["general"]["scratchSessionSubdirs"], json!(false));
    let (raw, snap) = next.expect("direct mode persisted");

    // Overlapping a registered project in direct mode is rejected cleanly.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "setScratchRoot", "path": project_str }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Clearing scratchRoot resets scratchSessionSubdirs back to true.
    let (sr_clear, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "setScratchRoot", "path": null }),
        false,
        None,
    )
    .expect("clear scratchRoot");
    assert_eq!(sr_clear["scratchRoot"], Value::Null);
    assert_eq!(sr_clear["scratchSessionSubdirs"], json!(true));
    let (_, snap_after) = next.expect("cleared persisted");
    assert_eq!(snap_after["general"]["scratchSessionSubdirs"], json!(true));
}

#[test]
fn proxy_writes_plain_and_seals_credentials_natively() {
    let dir = TempProfile::new("proxy-writes");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Plain custom URL strips single trailing slash and normalizes lowercase host.
    let (r, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "setNetworkProxy",
            "mode": "custom",
            "url": "http://Proxy.Local:8080/",
            "noProxy": "localhost,127.0.0.1",
            "applyToBrowser": true
        }),
        false,
        None,
    )
    .expect("set custom network proxy");
    assert_eq!(
        r,
        json!({
            "mode": "custom",
            "url": "http://proxy.local:8080",
            "noProxy": "localhost,127.0.0.1",
            "authenticated": false,
            "applyToBrowser": true
        })
    );
    let (raw, snap) = next.expect("network proxy persisted");

    // IPv6 literal proxy URL is accepted.
    let (r6, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "setBrowserProxy",
            "mode": "custom",
            "url": "socks5://[::1]:1080",
            "noProxy": ""
        }),
        false,
        None,
    )
    .expect("set ipv6 browser proxy");
    assert_eq!(r6["url"], json!("socks5://[::1]:1080"));
    let (raw, snap) = next.expect("browser proxy persisted");

    // Inline credentials on SOCKS are rejected with invalid_request without mutating disk.
    let before = fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("before");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "setNetworkProxy",
                "mode": "custom",
                "url": "socks5://alice:secret@proxy.local:1080",
                "noProxy": ""
            }),
            false,
            None,
        )
        .unwrap_err(),
        "invalid_request"
    );
    assert_eq!(
        before,
        fs::read_to_string(dir.path().join(SETTINGS_FILE_NAME)).expect("after")
    );

    // Sealed authenticated proxy round-trip, keepUrl bypass edits, and unavailable-cipher checks.
    struct XorCipher {
        key: u8,
        avail: bool,
    }
    impl crate::desktop::account::vault::CredentialCipher for XorCipher {
        fn available(&self) -> bool {
            self.avail
        }
        fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(plaintext.iter().map(|b| b ^ self.key).collect())
        }
        fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
            Ok(ciphertext.iter().map(|b| b ^ self.key).collect())
        }
    }

    let cipher_on = XorCipher {
        key: 0x5a,
        avail: true,
    };
    let cipher_off = XorCipher {
        key: 0x5a,
        avail: false,
    };

    let auth_req = json!({
        "action": "setNetworkProxy",
        "mode": "custom",
        "url": "http://alice:secret@Proxy.Local:8080/",
        "noProxy": "localhost"
    });
    assert_eq!(
        super::proxy::handle_proxy_write_with(
            dir.path(),
            &raw,
            &snap,
            auth_req.as_object().unwrap(),
            false,
            &cipher_off,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    let (sealed_reply, next) = super::proxy::handle_proxy_write_with(
        dir.path(),
        &raw,
        &snap,
        auth_req.as_object().unwrap(),
        false,
        &cipher_on,
    )
    .expect("seal authenticated proxy");
    assert_eq!(
        sealed_reply,
        json!({
            "mode": "custom",
            "url": "http://proxy.local:8080",
            "noProxy": "localhost",
            "authenticated": true
        })
    );
    let (raw, snap) = next.expect("sealed proxy persisted");
    assert!(raw["networkProxy"].get("url").is_none());
    assert!(raw["networkProxy"]["sealedUrl"].as_str().is_some());

    // Read returns endpoint + authenticated=true without exposing credentials.
    let read_req = json!({ "action": "networkProxy" });
    let (read_reply, _) = super::proxy::handle_proxy_read_with(
        &raw,
        read_req.as_object().unwrap(),
        false,
        &cipher_on,
    )
    .expect("read sealed proxy");
    assert_eq!(read_reply, sealed_reply);
    assert_eq!(
        super::proxy::handle_proxy_read_with(
            &raw,
            read_req.as_object().unwrap(),
            false,
            &cipher_off,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // keepUrl=true preserves sealed credentials for the same endpoint and rejects host transplant.
    let keep_ok = json!({
        "action": "setNetworkProxy",
        "mode": "custom",
        "url": "http://proxy.local:8080",
        "noProxy": "localhost,internal.local",
        "keepUrl": true
    });
    let (kept_reply, next) = super::proxy::handle_proxy_write_with(
        dir.path(),
        &raw,
        &snap,
        keep_ok.as_object().unwrap(),
        false,
        &cipher_on,
    )
    .expect("keepUrl same endpoint");
    assert_eq!(kept_reply["authenticated"], json!(true));
    assert_eq!(kept_reply["noProxy"], json!("localhost,internal.local"));
    let (raw_kept, snap_kept) = next.expect("kept persisted");
    assert_eq!(
        raw_kept["networkProxy"]["sealedUrl"],
        raw["networkProxy"]["sealedUrl"]
    );

    let keep_wrong_host = json!({
        "action": "setNetworkProxy",
        "mode": "custom",
        "url": "http://evil.example:8080",
        "noProxy": "",
        "keepUrl": true
    });
    assert_eq!(
        super::proxy::handle_proxy_write_with(
            dir.path(),
            &raw_kept,
            &snap_kept,
            keep_wrong_host.as_object().unwrap(),
            false,
            &cipher_on,
        )
        .unwrap_err(),
        "invalid_request"
    );

    let (resolved_url, resolved_no_proxy) =
        super::proxy::resolve_network_proxy_env_with(&raw_kept, &cipher_on)
            .expect("resolve sealed proxy env")
            .expect("proxy present");
    assert_eq!(
        resolved_url.as_str().expect("utf8 url"),
        "http://alice:secret@Proxy.Local:8080"
    );
    assert_eq!(resolved_no_proxy, "localhost,internal.local");
    assert_eq!(
        super::proxy::resolve_network_proxy_env_with(&raw_kept, &cipher_off).unwrap_err(),
        "operation_restricted"
    );
}

#[test]
fn reduced_patch_fallbacks_and_diagnostics_details_work_locally() {
    let dir = TempProfile::new("reduced-fallbacks");
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "lastSession": "sess-1",
            "usage": { "fromComputer": true },
            "onboarding": { "done": true, "step": "agents" }
        })
        .to_string(),
    );
    // Clean sessions.json with no quota-limited turns.
    dir.write(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{ "id": "sess-1", "origin": "user", "archivedAt": null }]
        })
        .to_string(),
    );
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // restoreLastSession=false without composer-drafts.json commits locally and clears lastSession.
    let (r1, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "patch", "patch": { "general": { "restoreLastSession": false } } }),
        false,
        None,
    )
    .expect("restoreLastSession local");
    assert_eq!(r1["general"]["restoreLastSession"], json!(false));
    let (raw, snap) = next.expect("persisted");
    assert_eq!(snap["lastSession"], Value::Null);
    assert_eq!(raw["lastSession"], Value::Null);

    // cloud.enabled=false without remote/account.json commits locally.
    let (r2, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "patch", "patch": { "cloud": { "enabled": false } } }),
        false,
        None,
    )
    .expect("cloud.enabled local");
    assert_eq!(r2["cloud"]["enabled"], json!(false));
    let (raw, snap) = next.expect("persisted");

    // continueAfterLimit and atLimit without continuesAt sessions commit locally.
    let (r3, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "patch",
            "patch": {
                "general": { "continueAfterLimit": true },
                "atLimit": { "codex": { "mode": "wait", "to": [] } }
            }
        }),
        false,
        None,
    )
    .expect("continueAfterLimit local");
    assert_eq!(r3["general"]["continueAfterLimit"], json!(true));
    let (raw, snap) = next.expect("persisted");

    // usage.fromComputer true -> false commits locally.
    let (r4, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "patch", "patch": { "usage": { "fromComputer": false } } }),
        false,
        None,
    )
    .expect("usage.fromComputer off local");
    assert_eq!(r4["usage"]["fromComputer"], json!(false));
    let (raw, snap) = next.expect("persisted");

    // diagnostics command="details" toggles logs/detailed-until.json locally.
    let (d_on, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "details", "enabled": true }),
        false,
        None,
    )
    .expect("diagnostics details on");
    assert!(next.is_none());
    assert!(d_on["verboseUntil"].as_u64().unwrap_or(0) > 0);
    assert!(dir.path().join("logs/detailed-until.json").is_file());

    let (d_off, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "diagnostics", "command": "details", "enabled": false }),
        false,
        None,
    )
    .expect("diagnostics details off");
    assert!(next.is_none());
    assert_eq!(d_off["verboseUntil"], json!(0));
    assert!(!dir.path().join("logs/detailed-until.json").exists());
}
