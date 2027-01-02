use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::tz::TimeZone;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::{is_external_bot, service, service_at, tool_summary};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

// 2026-06-15T12:00:00Z
const NOW_MS: i64 = 1_781_524_800_000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-bots-test-{}-{}-{}",
            std::process::id(),
            label,
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    fn write_json(&self, rel: &str, val: &Value) {
        self.write(rel, &serde_json::to_string_pretty(val).expect("json"));
    }

    fn init_bots_db(&self) -> Connection {
        let state_dir = self.dir.join("state");
        fs::create_dir_all(&state_dir).expect("create state dir");
        let conn = Connection::open(state_dir.join("bots.db")).expect("open bots.db");
        conn.execute_batch(
            "
            CREATE TABLE lists (
              seq INTEGER PRIMARY KEY,
              kind TEXT NOT NULL,
              owner TEXT NOT NULL,
              id TEXT NOT NULL,
              at INTEGER NOT NULL,
              json TEXT NOT NULL,
              UNIQUE (kind, owner, id)
            );
            CREATE TABLE requests (
              id TEXT PRIMARY KEY,
              bot_id TEXT NOT NULL,
              host_id TEXT,
              session_id TEXT,
              task_id TEXT NOT NULL,
              open INTEGER NOT NULL,
              archived INTEGER NOT NULL,
              created_at INTEGER NOT NULL,
              updated_at INTEGER NOT NULL,
              parent_id TEXT,
              source_session TEXT,
              thread_id TEXT,
              outside INTEGER NOT NULL,
              json TEXT NOT NULL
            );
            PRAGMA user_version = 1;
            ",
        )
        .expect("init bots.db schema");
        conn
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        // Remove any Windows junctions safely before deleting the parent tree.
        #[cfg(windows)]
        {
            fn remove_reparse_dirs(dir: &Path) {
                use std::os::windows::fs::MetadataExt;
                let Ok(entries) = fs::read_dir(dir) else {
                    return;
                };
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Ok(meta) = fs::symlink_metadata(&p) {
                        if meta.file_attributes() & 0x400 != 0 {
                            let _ = fs::remove_dir(&p).or_else(|_| fs::remove_file(&p));
                        } else if meta.is_dir() {
                            remove_reparse_dirs(&p);
                        }
                    }
                }
            }
            remove_reparse_dirs(&self.dir);
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn valid_bot_json(id: &str, name: &str, handle: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "handle": handle,
        "description": "Code reviewer",
        "avatar": { "kind": "preset", "preset": "fox", "palette": "indigo" },
        "agentId": "claude-code",
        "model": "claude-sonnet-4-5",
        "effort": "high",
        "grants": [],
        "limitsVersion": 2,
        "grantsVersion": 1,
        "limits": {
            "maxConcurrent": null,
            "maxDaily": null,
            "timeLimitMinutes": null,
            "maxUnattendedRounds": null
        },
        "paused": false,
        "mainSessionId": null,
        "chats": [],
        "createdAt": NOW_MS - 40 * DAY_MS,
        "updatedAt": NOW_MS - 40 * DAY_MS
    })
}

fn call_list(profile: &Path) -> Result<Value, &'static str> {
    service_at(
        profile,
        &json!({ "action": "list" }),
        NOW_MS,
        &TimeZone::UTC,
    )
}

#[test]
fn tool_summary_discloses_only_local_public_identity_for_a_direct_user() {
    let p = TempProfile::new("tool-summary");
    let caller = json!({"id":"caller","origin":"user","parentId":null});
    let sessions = |row: &Value| {
        p.write_json(
            "state/sessions.json",
            &json!({"version":1,"sessions":[row]}),
        );
    };
    sessions(&caller);
    let mut public = valid_bot_json("bot-999999", "Reviewer", "reviewer");
    public["channels"] = json!({"dm":{"enabled":true,"token":"private-token"}});
    public["webhooks"] = json!([{"url":"private-link"}]);
    public["chats"] = json!([{"title":"private-chat"}]);
    public["description"] = json!("private-note");
    p.write_json("bots/bot-999999/bot.json", &public);
    p.write("bots/bot-999999/ROLE.md", "private-role");
    p.write("state/bots.db", "invalid ledger should never be opened");
    let mut hidden = valid_bot_json("bot-888888", "Private", "hidden");
    hidden["collab"] = json!({"private":true,"exceptions":["caller"]});
    p.write_json("bots/bot-888888/bot.json", &hidden);
    let mut external = valid_bot_json("bot-777777", "External", "outside");
    external["external"] = json!({"account":"private-account"});
    p.write_json("bots/bot-777777/bot.json", &external);
    let list = tool_summary(p.path(), "caller", None).unwrap();
    assert_eq!(list["bots"].as_array().unwrap().len(), 1);
    assert_eq!(list["bots"][0]["agentId"], "claude-code");
    let read = |target| tool_summary(p.path(), "caller", Some(target));
    let info = read("@REVIEWER").unwrap();
    assert_eq!(info["bot"]["agent"], "claude-code");
    assert_eq!(info["bot"]["model"], "claude-sonnet-4-5");
    assert_eq!(info, read("bot-999999").unwrap());
    assert!(!json!([list, info]).to_string().contains("private-"));
    for target in ["@hidden", "bot-888888", "outside", "unknown"] {
        assert_eq!(read(target), Err("not_found"));
    }
    hidden["collab"]["private"] = json!("false");
    p.write_json("bots/bot-888888/bot.json", &hidden);
    assert_eq!(read("@hidden"), Err("not_found"));
    for key in [
        "startedBy",
        "remoteStartedBy",
        "parentId",
        "side",
        "bot",
        "task",
        "routine",
        "archivedAt",
        "origin",
    ] {
        let mut row = caller.clone();
        row[key] = json!("untrusted");
        sessions(&row);
        assert_eq!(read("@reviewer"), Err("operation_restricted"), "{key}");
    }
}

#[test]
fn request_envelope_validation_and_unsupported_actions() {
    let p = TempProfile::new("envelope");
    assert_eq!(service(p.path(), &json!("bad")), Err("invalid_request"));
    assert_eq!(service(p.path(), &json!({})), Err("invalid_request"));
    assert_eq!(
        service(p.path(), &json!({ "action": 123 })),
        Err("invalid_request")
    );
    assert_eq!(
        service(p.path(), &json!({ "action": "list", "extra": true })),
        Err("unexpected_field")
    );
    assert_eq!(
        service(p.path(), &json!({ "action": "get", "botId": "bot-abc123" })),
        Err("not_found")
    );
    assert_eq!(
        service(p.path(), &json!({ "action": "agentOptions" })),
        Err("unsupported_op")
    );
}

#[test]
fn empty_profile_and_missing_profile_return_exact_ts_empty_snapshot() {
    let missing = std::env::temp_dir().join(format!(
        "kettu-bots-missing-{}",
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&missing);
    let res = call_list(&missing).expect("missing profile should return empty list");
    assert_eq!(
        res,
        json!({
            "action": "list",
            "bots": [],
            "requests": [],
            "requestsBefore": {},
            "botGroups": { "groups": [], "members": {} },
            "botGroupsSupported": true
        })
    );

    let p = TempProfile::new("empty");
    let res2 = call_list(p.path()).expect("empty profile without bots dir");
    assert_eq!(res2, res);

    fs::create_dir_all(p.path().join("bots")).expect("create empty bots dir");
    let res3 = call_list(p.path()).expect("empty bots dir");
    assert_eq!(res3, res);
}

#[test]
fn empty_profile_preserves_sanitized_bot_groups() {
    let p = TempProfile::new("groups-only");
    p.write_json(
        "state/bot-groups.json",
        &json!({
            "version": 1,
            "groups": [
                { "id": "grp-b", "name": "  Ops  ", "order": 5, "pinnedAt": 1234 },
                { "id": "grp-a", "name": "Dev", "order": 1 },
                { "id": "grp-a", "name": "Dup", "order": 0 },
                { "id": "bad id", "name": "Invalid", "order": 0 }
            ],
            "members": {
                "bot-abc123": "grp-a",
                "bot-ghost1": "missing-group"
            },
            "pins": {
                "bot-abc123": { "pinnedAt": 999, "pinScope": "sidebar" },
                "bot-badpin": { "pinnedAt": -1 }
            }
        }),
    );

    let res = call_list(p.path()).expect("empty bots with groups");
    assert_eq!(res["bots"], json!([]));
    assert_eq!(res["botGroupsSupported"], json!(true));
    assert_eq!(
        res["botGroups"],
        json!({
            "groups": [
                { "id": "grp-a", "name": "Dev", "order": 0 },
                { "id": "grp-b", "name": "Ops", "order": 1, "pinnedAt": 1234 }
            ],
            "members": {
                "bot-abc123": "grp-a"
            },
            "pins": {
                "bot-abc123": { "pinnedAt": 999, "pinScope": "sidebar" }
            }
        })
    );
}

#[test]
fn local_bot_snapshot_projects_fields_grants_avatars_chats_requests_and_strips_secrets() {
    let p = TempProfile::new("full-local");
    let mut bot = valid_bot_json("bot-alpha1", "Alpha Reviewer", "alpha");
    bot["avatar"] = json!({
        "kind": "pack",
        "packId": "origami-pack",
        "avatarId": "fox-01",
        "mode": "tinted",
        "file": "secret-local-idle.svg",
        "palette": "sage",
        "stateFiles": { "idle": "a.svg", "working": "b.svg" },
        "rigFile": "rig.json",
        "rigAssets": ["layer.png"]
    });
    bot["grants"] = json!([
        {
            "kind": "project",
            "hostId": null,
            "hostName": "This computer",
            "path": "E:\\work\\repo",
            "name": "repo",
            "level": "write"
        },
        {
            "kind": "folder",
            "hostId": null,
            "hostName": "This computer",
            "path": "E:\\work\\docs",
            "level": "read"
        },
        {
            "kind": "folder",
            "hostId": null,
            "path": "C:\\Users\\alice\\.ssh",
            "level": "full"
        },
        {
            "kind": "computer",
            "hostId": null,
            "hostName": "This computer",
            "level": "read"
        },
        {
            "kind": "ssh",
            "serverId": "srv-1",
            "name": "Prod Box",
            "level": "read"
        },
        {
            "kind": "mcp_tool",
            "server": "github",
            "tool": "list_issues",
            "grantedAt": 1000
        }
    ]);
    bot["grantHolds"] = json!([
        { "kind": "ssh", "serverId": "srv-1", "was": "read" }
    ]);
    bot["webhooks"] = json!([
        {
            "id": "wh-disabled-12345678",
            "name": "CI Hook",
            "enabled": false,
            "maxLevel": "read",
            "tokenHash": "SUPER_SECRET_TOKEN_HASH",
            "secretToken": "sk-live-secret-token"
        }
    ]);
    bot["channels"] = json!({
        "telegram": {
            "enabled": false,
            "botToken": "123456:SECRET_TELEGRAM_TOKEN",
            "maxLevel": "read"
        }
    });
    bot["ownTools"] = json!([
        { "kind": "skill", "id": "sk-1", "name": "review", "title": "Code Review", "source": "local" }
    ]);
    bot["installedTools"] = json!(false);
    bot["mainSessionId"] = json!("sess-main-1");
    bot["defaultChatId"] = json!("chat-1");
    bot["chats"] = json!([
        {
            "id": "chat-1",
            "kind": "main",
            "sessionId": "sess-main-1",
            "title": "Main chat",
            "archived": false,
            "createdAt": NOW_MS - 10 * DAY_MS,
            "updatedAt": NOW_MS - 1000
        }
    ]);

    p.write_json("bots/bot-alpha1/bot.json", &bot);
    p.write(
        "bots/bot-alpha1/ROLE.md",
        "# Alpha\nReview PRs carefully.\n",
    );
    p.write("memory/bots/bot-alpha1/MEMORY.md", "index");
    p.write("memory/bots/bot-alpha1/note-one.md", "entry 1");
    p.write("memory/bots/bot-alpha1/note-two.md", "entry 2");
    p.write("memory/bots/bot-alpha1/INVALID NAME.md", "ignored");
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "sess-main-1",
                    "archivedAt": null,
                    "unread": false,
                    "bot": { "botId": "bot-alpha1", "role": "main" }
                }
            ]
        }),
    );
    p.write_json(
        "state/bots-handoffs.json",
        &json!({
            "version": 1,
            "handoffs": [],
            "history": [
                {
                    "id": "ho-1",
                    "fromBotId": null,
                    "toBotId": "bot-alpha1",
                    "fromSessionId": "sess-user-1",
                    "title": "Audit build",
                    "chain": ["bot-alpha1"],
                    "status": "completed",
                    "createdAt": NOW_MS - DAY_MS,
                    "endedAt": NOW_MS - DAY_MS + 5000
                }
            ]
        }),
    );

    let conn = p.init_bots_db();
    let req_today = json!({
        "id": "req-1",
        "botId": "bot-alpha1",
        "title": "Check lint",
        "prompt": "PRIVATE_USER_PROMPT_DO_NOT_EXPOSE",
        "source": { "kind": "main", "sessionId": "sess-main-1", "asked": "PRIVATE_ASKED" },
        "targetHostId": null,
        "targetHostName": "This computer",
        "targetPlatform": "win32",
        "projectPath": "E:\\secret-user-project\\private-repo",
        "projectName": "private-repo",
        "agentId": "claude-code",
        "level": "full",
        "sessionId": "sess-work-1",
        "status": "delivered",
        "summary": "All lint checks passed.",
        "error": null,
        "createdAt": NOW_MS - 60_000,
        "updatedAt": NOW_MS - 30_000,
        "startedAt": NOW_MS - 59_000,
        "endedAt": NOW_MS - 30_000,
        "archivedAt": null
    });
    let req_failed = json!({
        "id": "req-2",
        "botId": "bot-alpha1",
        "title": "Push branch",
        "prompt": "ANOTHER_SECRET_PROMPT",
        "source": { "kind": "main" },
        "targetHostId": null,
        "targetHostName": "This computer",
        "targetPlatform": "win32",
        "projectPath": "E:\\secret-user-project\\private-repo",
        "projectName": "private-repo",
        "agentId": "claude-code",
        "level": "read",
        "sessionId": "sess-work-2",
        "status": "failed",
        "summary": null,
        "error": "401 Unauthorized: Bearer sk-secret-999999",
        "failureSeen": false,
        "createdAt": NOW_MS - 2 * DAY_MS,
        "updatedAt": NOW_MS - 2 * DAY_MS + 1000,
        "startedAt": NOW_MS - 2 * DAY_MS,
        "endedAt": NOW_MS - 2 * DAY_MS + 1000,
        "archivedAt": null
    });
    for req in [&req_today, &req_failed] {
        conn.execute(
            "INSERT INTO requests (id, bot_id, host_id, session_id, task_id, open, archived, created_at, updated_at, parent_id, source_session, thread_id, outside, json) \
             VALUES (?1, ?2, NULL, ?3, ?1, ?4, 0, ?5, ?6, NULL, NULL, NULL, 0, ?7)",
            rusqlite::params![
                req["id"].as_str().unwrap(),
                "bot-alpha1",
                req["sessionId"].as_str().unwrap(),
                if req["failureSeen"] == json!(false) { 1 } else { 0 },
                req["createdAt"].as_i64().unwrap(),
                req["updatedAt"].as_i64().unwrap(),
                serde_json::to_string(req).unwrap(),
            ],
        )
        .expect("insert request");
    }
    drop(conn);

    // Matching clean-shutdown `leaveForOlder` snapshot in `bots-requests.json`
    // merges cleanly without error.
    p.write_json(
        "state/bots-requests.json",
        &json!({ "version": 1, "requests": [req_today] }),
    );

    let res = call_list(p.path()).expect("local bot snapshot should succeed");
    let serialized = serde_json::to_string(&res).unwrap();

    // Zero secret/token/prompt/private path leakage.
    assert!(!serialized.contains("SUPER_SECRET_TOKEN_HASH"));
    assert!(!serialized.contains("sk-live-secret-token"));
    assert!(!serialized.contains("SECRET_TELEGRAM_TOKEN"));
    assert!(!serialized.contains("sk-secret-999999"));
    assert!(!serialized.contains("PRIVATE_USER_PROMPT"));
    assert!(!serialized.contains("PRIVATE_ASKED"));
    assert!(!serialized.contains("secret-local-idle.svg"));
    assert!(!serialized.contains("rig.json"));
    assert!(!serialized.contains("E:\\\\secret-user-project"));
    assert!(!serialized.contains(".ssh"));

    let bots = res["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 1);
    let b = &bots[0];
    assert_eq!(b["id"], json!("bot-alpha1"));
    assert_eq!(b["name"], json!("Alpha Reviewer"));
    assert_eq!(b["handle"], json!("alpha"));
    assert_eq!(b["status"], json!("idle"));
    assert_eq!(b["unread"], json!(true)); // unseen failed request drives unread
    assert_eq!(b["memoryCount"], json!(2));
    assert_eq!(b["todayCount"], json!(1));
    assert_eq!(b["computerGrantLevel"], json!("read"));
    assert_eq!(b["projectGrants"][0]["level"], json!("full")); // upgraded from write
    assert_eq!(b["folderGrants"].as_array().unwrap().len(), 1); // .ssh dropped!
    assert_eq!(b["sshGrants"][0]["level"], json!("exec"));
    assert_eq!(b["sshGrants"][0]["held"], json!(true));
    assert_eq!(b["grantHolds"][0]["id"], json!("h_0"));
    assert_eq!(b["mcpToolGrants"][0]["server"], json!("github"));
    assert_eq!(b["ownTools"][0]["id"], json!("sk-1"));
    assert_eq!(b["useInstalledTools"], json!(false));
    assert_eq!(b["avatar"]["kind"], json!("pack"));
    assert_eq!(b["avatar"]["isImage"], json!(true));
    assert!(b["avatar"].get("file").is_none());
    assert_eq!(b["handoffs"].as_array().unwrap().len(), 1);
    assert_eq!(b["handoffs"][0]["id"], json!("ho-1"));
    assert_eq!(b["roleHash"].as_str().unwrap().len(), 64);

    let reqs = res["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0]["id"], json!("req-1"));
    assert_eq!(reqs[1]["id"], json!("req-2"));
    assert_eq!(reqs[1]["errorKind"], json!("auth"));
    assert!(reqs[1].get("error").is_none());
    assert!(reqs[1].get("prompt").is_none());
    assert!(reqs[1].get("projectPath").is_none());
}

#[test]
fn external_bot_list_and_get_only_expose_the_matching_account_summary() {
    let p = TempProfile::new("external-summary");
    for provider in ["muse", "dots", "cue"] {
        let mut bot = valid_bot_json("bot-ext001", provider, provider);
        bot["agentId"] = json!(format!("external~{provider}-0123456789ab"));
        bot["external"] = json!({
            "provider": provider, "color": "teal", "receiveOff": true,
            "accountId": "private-account", "handoffAllowed": [{"botId":"private-bot"}]
        });
        bot["externalState"] = json!({"state":"ready", "accountName":"private-name"});
        p.write_json("bots/bot-ext001/bot.json", &bot);
        let list = call_list(p.path()).unwrap();
        let get = service(p.path(), &json!({"action":"get","botId":"bot-ext001"})).unwrap();
        for item in [&list["bots"][0], &get["bot"]] {
            assert_eq!(
                item["external"],
                json!({"provider":provider, "color":"teal", "receiveOff":true})
            );
            assert!(item.get("externalState").is_none());
            assert!(!item.to_string().contains("private-"));
        }
        assert_eq!(is_external_bot(p.path(), "bot-ext001"), provider != "cue");
    }
}

#[test]
fn external_bot_routing_requires_a_matching_record_and_drops_invalid_metadata() {
    let p = TempProfile::new("external-invalid");
    let mut bot = valid_bot_json("bot-ext001", "Dots", "dots");
    bot["external"] = json!({"provider":"dots","color":"invalid","receiveOff":"true"});
    p.write_json("bots/bot-ext001/bot.json", &bot);
    assert!(!is_external_bot(p.path(), "bot-ext001"));
    assert!(
        call_list(p.path()).unwrap()["bots"][0]
            .get("external")
            .is_none()
    );

    bot["agentId"] = json!("external~muse-0123456789ab");
    p.write_json("bots/bot-ext001/bot.json", &bot);
    assert!(!is_external_bot(p.path(), "bot-ext001"));
    assert_eq!(call_list(p.path()).unwrap()["bots"], json!([]));
    assert_eq!(
        service(p.path(), &json!({"action":"get","botId":"bot-ext001"})),
        Err("not_found")
    );

    bot["agentId"] = json!("external~dots-0123456789ab");
    p.write_json("bots/bot-ext001/bot.json", &bot);
    assert_eq!(
        call_list(p.path()).unwrap()["bots"][0]["external"],
        json!({"provider":"dots"})
    );
    for invalid in ["", "bot-missed", "../bots/bot-ext001", "bot-ext001/.."] {
        assert!(!is_external_bot(p.path(), invalid));
    }
    bot["id"] = json!("bot-other1");
    p.write_json("bots/bot-ext001/bot.json", &bot);
    assert!(!is_external_bot(p.path(), "bot-ext001"));
}

#[test]
fn list_projects_webhooks_active_requests_legacy_limits_handoffs_and_merged_requests() {
    // 1. External Bot is projected cleanly without failing list
    let p_ext = TempProfile::new("ext-bot");
    let mut ext = valid_bot_json("bot-ext001", "Muse", "muse");
    ext["agentId"] = json!("external~muse-0123456789ab");
    ext["external"] = json!({ "provider": "muse" });
    p_ext.write_json("bots/bot-ext001/bot.json", &ext);
    let ext_list = call_list(p_ext.path()).expect("external bot list");
    assert_eq!(ext_list["bots"].as_array().unwrap().len(), 1);
    assert_eq!(ext_list["bots"][0]["id"], json!("bot-ext001"));

    // 2. Enabled channel binding projects cleanly
    let p_ch = TempProfile::new("enabled-channel");
    let mut ch_bot = valid_bot_json("bot-ch0001", "Chan", "chan");
    ch_bot["channels"] = json!({ "telegram": { "enabled": true, "maxLevel": "read" } });
    p_ch.write_json("bots/bot-ch0001/bot.json", &ch_bot);
    let ch_list = call_list(p_ch.path()).expect("channel bot list");
    assert_eq!(ch_list["bots"][0]["idleEligible"], json!(false));

    // 3. Enabled webhook + queued webhookSessions contribute to todayCount and activeCount
    let p_wh = TempProfile::new("enabled-webhook");
    let mut wh_bot = valid_bot_json("bot-wh0001", "Hook", "hook");
    wh_bot["webhooks"] =
        json!([{ "id": "wh-1234567890123456", "name": "CI", "enabled": true, "maxLevel": "read" }]);
    p_wh.write_json("bots/bot-wh0001/bot.json", &wh_bot);
    p_wh.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "webhookSessions": {
                "bot-wh0001": {
                    "sessions": [{
                        "webhookId": "wh-1234567890123456",
                        "keyHash": "a".repeat(64),
                        "requestId": null,
                        "place": "",
                        "lastUsedAt": NOW_MS - 1000,
                        "waiting": [{
                            "deliveryId": "wh_1",
                            "at": NOW_MS - 500,
                            "title": "CI",
                            "data": "body",
                            "key": "k1",
                            "repeatId": null
                        }],
                        "seen": []
                    }],
                    "followUps": { "at": NOW_MS - 2000, "count": 2 }
                }
            }
        }),
    );
    let wh_list = call_list(p_wh.path()).expect("webhook bot list");
    assert_eq!(wh_list["bots"][0]["status"], json!("running"));
    assert_eq!(wh_list["bots"][0]["activeCount"], json!(1));
    assert_eq!(wh_list["bots"][0]["todayCount"], json!(3));

    // 4. Legacy limitsVersion != 2 normalizes in memory cleanly
    let p_leg = TempProfile::new("legacy-limits");
    let mut leg_bot = valid_bot_json("bot-leg001", "Old", "old");
    leg_bot["limitsVersion"] = json!(1);
    p_leg.write_json("bots/bot-leg001/bot.json", &leg_bot);
    let leg_list = call_list(p_leg.path()).expect("legacy limits list");
    assert_eq!(leg_list["bots"].as_array().unwrap().len(), 1);

    // 5. Running Bot request in bots.db drives status = "running" and activeCount = 1
    let p_run = TempProfile::new("running-req");
    p_run.write_json(
        "bots/bot-run001/bot.json",
        &valid_bot_json("bot-run001", "Runner", "runner"),
    );
    let conn = p_run.init_bots_db();
    let running_req = json!({
        "id": "req-running",
        "botId": "bot-run001",
        "title": "Working",
        "prompt": "do work",
        "source": { "kind": "main" },
        "targetHostId": null,
        "projectPath": "E:\\work\\repo",
        "projectName": "repo",
        "agentId": "claude-code",
        "sessionId": "sess-1",
        "status": "running",
        "createdAt": NOW_MS - 1000,
        "updatedAt": NOW_MS - 500,
        "startedAt": NOW_MS - 1000,
        "endedAt": null,
        "archivedAt": null
    });
    conn.execute(
        "INSERT INTO requests (id, bot_id, host_id, session_id, task_id, open, archived, created_at, updated_at, parent_id, source_session, thread_id, outside, json) \
         VALUES ('req-running', 'bot-run001', NULL, 'sess-1', 'req-running', 1, 0, ?1, ?2, NULL, NULL, NULL, 0, ?3)",
        rusqlite::params![
            NOW_MS - 1000,
            NOW_MS - 500,
            serde_json::to_string(&running_req).unwrap(),
        ],
    )
    .expect("insert running req");
    drop(conn);
    let run_list = call_list(p_run.path()).expect("running request list");
    assert_eq!(run_list["bots"][0]["status"], json!("running"));
    assert_eq!(run_list["bots"][0]["activeCount"], json!(1));
    assert_eq!(run_list["requests"][0]["id"], json!("req-running"));

    // 6. Active delivery waiting on user choice drives status = "needs_you"
    let p_del = TempProfile::new("delivery-waits");
    p_del.write_json(
        "bots/bot-del001/bot.json",
        &valid_bot_json("bot-del001", "Deliver", "deliver"),
    );
    p_del.write_json(
        "state/bots-requests.json",
        &json!({
            "version": 1,
            "requests": [{
                "id": "req-del",
                "botId": "bot-del001",
                "title": "Ready",
                "prompt": "p",
                "source": { "kind": "main" },
                "targetHostId": null,
                "projectPath": "E:\\work\\repo",
                "projectName": "repo",
                "agentId": "claude-code",
                "sessionId": "sess-1",
                "status": "delivered",
                "createdAt": NOW_MS - 1000,
                "updatedAt": NOW_MS - 500,
                "startedAt": NOW_MS - 1000,
                "endedAt": NOW_MS - 500,
                "archivedAt": null,
                "delivery": { "empty": false, "steps": [] }
            }]
        }),
    );
    let del_list = call_list(p_del.path()).expect("waiting delivery list");
    assert_eq!(del_list["bots"][0]["status"], json!("needs_you"));
    assert_eq!(del_list["bots"][0]["needsYouCount"], json!(1));

    // 7. In-flight handoff is projected with running status
    let p_ho = TempProfile::new("inflight-handoff");
    p_ho.write_json(
        "bots/bot-ho0001/bot.json",
        &valid_bot_json("bot-ho0001", "Handoff", "handoff"),
    );
    p_ho.write_json(
        "state/bots-handoffs.json",
        &json!({
            "version": 1,
            "handoffs": [{
                "id": "ho-live",
                "toBotId": "bot-ho0001",
                "fromSessionId": "sess-0",
                "title": "Live Handoff",
                "status": "running",
                "createdAt": NOW_MS - 500
            }],
            "history": []
        }),
    );
    let ho_list = call_list(p_ho.path()).expect("active handoff list");
    assert_eq!(ho_list["bots"][0]["handoffs"][0]["id"], json!("ho-live"));
    assert_eq!(
        ho_list["bots"][0]["handoffs"][0]["status"],
        json!("running")
    );

    // 8. Newer bots-requests.json overlays bots.db cleanly
    let p_div = TempProfile::new("divergent-requests");
    p_div.write_json(
        "bots/bot-div001/bot.json",
        &valid_bot_json("bot-div001", "Div", "div"),
    );
    let conn = p_div.init_bots_db();
    drop(conn);
    p_div.write_json(
        "state/bots-requests.json",
        &json!({
            "version": 1,
            "requests": [{
                "id": "req-only-in-file",
                "botId": "bot-div001",
                "title": "Newer",
                "prompt": "p",
                "source": { "kind": "main" },
                "targetHostId": null,
                "projectPath": "E:\\work\\repo",
                "projectName": "repo",
                "agentId": "claude-code",
                "sessionId": null,
                "status": "cancelled",
                "createdAt": NOW_MS - 1000,
                "updatedAt": NOW_MS - 500,
                "startedAt": null,
                "endedAt": NOW_MS - 500,
                "archivedAt": null
            }]
        }),
    );
    let div_list = call_list(p_div.path()).expect("merged fallback requests");
    assert_eq!(div_list["requests"][0]["id"], json!("req-only-in-file"));
}

#[test]
fn local_service_actions_handle_get_groups_pause_idle_holds_folder_and_paging() {
    let p = TempProfile::new("local-actions");
    let mut b = valid_bot_json("bot-act001", "Actor", "actor");
    b["grantHolds"] = json!([
        { "kind": "webhook", "webhookId": "wh-1234567890123456", "was": "commands" }
    ]);
    b["webhooks"] = json!([
        { "id": "wh-1234567890123456", "name": "Deploy", "enabled": true, "maxLevel": "commands" }
    ]);
    p.write_json("bots/bot-act001/bot.json", &b);

    // get
    let got = service_at(
        p.path(),
        &json!({ "action": "get", "botId": "bot-act001" }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("get bot");
    assert_eq!(got["action"], json!("get"));
    assert_eq!(got["bot"]["id"], json!("bot-act001"));
    assert_eq!(got["bot"]["grantHolds"].as_array().unwrap().len(), 1);
    assert_eq!(
        service_at(
            p.path(),
            &json!({ "action": "get", "botId": "bot-missing1" }),
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err("not_found")
    );

    // setPaused
    let paused = service_at(
        p.path(),
        &json!({ "action": "setPaused", "botId": "bot-act001", "paused": true }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("pause bot");
    assert_eq!(paused["bot"]["paused"], json!(true));
    assert_eq!(paused["bot"]["status"], json!("paused"));

    // grantConfirm clears hold and upgrades legacy webhook maxLevel
    let confirmed = service_at(
        p.path(),
        &json!({ "action": "grantConfirm", "botId": "bot-act001", "holdId": "h_0" }),
        NOW_MS + 10,
        &TimeZone::UTC,
    )
    .expect("grantConfirm");
    assert_eq!(confirmed["bot"]["grantHolds"], json!([]));

    // dismissIdle
    let dismissed = service_at(
        p.path(),
        &json!({ "action": "dismissIdle", "botIds": ["bot-act001", "bot-none01"] }),
        NOW_MS + 20,
        &TimeZone::UTC,
    )
    .expect("dismissIdle");
    assert_eq!(dismissed["dismissed"], json!(1));

    // groups CRUD + pin + pinGroup
    let created = service_at(
        p.path(),
        &json!({ "action": "createGroup", "name": "Ops", "botIds": ["bot-act001"] }),
        NOW_MS + 30,
        &TimeZone::UTC,
    )
    .expect("createGroup");
    let gid = created["group"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["state"]["members"]["bot-act001"], json!(gid));

    let renamed = service_at(
        p.path(),
        &json!({ "action": "renameGroup", "id": gid, "name": "Platform" }),
        NOW_MS + 40,
        &TimeZone::UTC,
    )
    .expect("renameGroup");
    assert_eq!(renamed["group"]["name"], json!("Platform"));

    let pinned_group = service_at(
        p.path(),
        &json!({ "action": "pinGroup", "id": gid, "pinned": true }),
        NOW_MS + 50,
        &TimeZone::UTC,
    )
    .expect("pinGroup");
    assert_eq!(pinned_group["group"]["pinnedAt"], json!(NOW_MS + 50));

    let pinned_bot = service_at(
        p.path(),
        &json!({ "action": "pin", "botId": "bot-act001", "pinned": true }),
        NOW_MS + 60,
        &TimeZone::UTC,
    )
    .expect("pin bot");
    assert_eq!(pinned_bot["pinned"], json!(true));

    let unassigned = service_at(
        p.path(),
        &json!({ "action": "setGroup", "botId": "bot-act001", "groupId": null }),
        NOW_MS + 70,
        &TimeZone::UTC,
    )
    .expect("setGroup null");
    assert!(unassigned["state"]["members"].get("bot-act001").is_none());

    let deleted = service_at(
        p.path(),
        &json!({ "action": "deleteGroup", "id": gid }),
        NOW_MS + 80,
        &TimeZone::UTC,
    )
    .expect("deleteGroup");
    assert_eq!(deleted["state"]["groups"], json!([]));

    // checkFolder: safe existing directory passes; blocked .ssh is restricted
    let safe_dir = p.path().join("safe-work");
    fs::create_dir_all(&safe_dir).expect("create safe dir");
    let ok_folder = service_at(
        p.path(),
        &json!({ "action": "checkFolder", "path": safe_dir.to_string_lossy() }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("checkFolder ok");
    assert_eq!(ok_folder["ok"], json!(true));
    assert_eq!(ok_folder["name"], json!("safe-work"));

    let blocked_folder = service_at(
        p.path(),
        &json!({ "action": "checkFolder", "path": safe_dir.join(".ssh").to_string_lossy() }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("checkFolder blocked");
    assert_eq!(blocked_folder["ok"], json!(false));
    assert_eq!(blocked_folder["code"], json!("restricted"));

    // listChats, listRequests, keptWork
    let chats = service_at(
        p.path(),
        &json!({ "action": "listChats", "botId": "bot-act001" }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("listChats");
    assert_eq!(chats["chats"].as_array().unwrap().len(), 1);
    let reqs = service_at(
        p.path(),
        &json!({ "action": "listRequests", "botId": "bot-act001" }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("listRequests");
    assert_eq!(reqs["requests"], json!([]));
    let kept = service_at(
        p.path(),
        &json!({ "action": "keptWork", "botId": "bot-act001" }),
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("keptWork");
    assert_eq!(kept["sessions"], json!(0));
}

#[test]
fn rejects_symlinks_and_windows_junctions() {
    #[cfg(windows)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        // NTFS directory junctions work without Administrator privileges and
        // carry FILE_ATTRIBUTE_REPARSE_POINT (0x400).
        std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[cfg(unix)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    // 1. Reparse-point `bots/` directory
    let outside = TempProfile::new("outside-target");
    outside.write_json(
        "bot-link01/bot.json",
        &valid_bot_json("bot-link01", "Outside", "outside"),
    );

    let p_bots = TempProfile::new("link-bots-dir");
    assert!(
        make_dir_link(&p_bots.path().join("bots"), outside.path()),
        "failed to create directory link/junction"
    );
    assert_eq!(call_list(p_bots.path()), Err("operation_restricted"));

    // 2. Reparse-point `bots/bot-link01` directory
    let p_entry = TempProfile::new("link-bot-entry");
    fs::create_dir_all(p_entry.path().join("bots")).expect("create bots dir");
    assert!(make_dir_link(
        &p_entry.path().join("bots").join("bot-link01"),
        &outside.path().join("bot-link01"),
    ));
    assert_eq!(call_list(p_entry.path()), Err("operation_restricted"));

    // 3. Reparse-point `state/` directory
    let p_state = TempProfile::new("link-state-dir");
    assert!(make_dir_link(&p_state.path().join("state"), outside.path()));
    assert_eq!(call_list(p_state.path()), Err("operation_restricted"));

    // 4. Reparse-point `memory/bots/bot-mem001` directory
    let p_mem = TempProfile::new("link-memory-dir");
    p_mem.write_json(
        "bots/bot-mem001/bot.json",
        &valid_bot_json("bot-mem001", "Mem", "mem"),
    );
    fs::create_dir_all(p_mem.path().join("memory").join("bots")).expect("create memory/bots");
    assert!(make_dir_link(
        &p_mem.path().join("memory").join("bots").join("bot-mem001"),
        outside.path(),
    ));
    assert_eq!(call_list(p_mem.path()), Err("operation_restricted"));

    // 5. Reparse-point profile root itself
    let p_root_holder = TempProfile::new("link-profile-root");
    let linked_profile = p_root_holder.path().join("profile-link");
    assert!(make_dir_link(&linked_profile, outside.path()));
    assert_eq!(call_list(&linked_profile), Err("operation_restricted"));
}

#[test]
fn chat_merge_pagination_and_request_cursors_match_ts() {
    let p = TempProfile::new("paging");
    let mut bot = valid_bot_json("bot-page01", "Pager", "pager");
    bot["chats"] = json!([
        {
            "id": "chat-file-newer",
            "kind": "user",
            "sessionId": null,
            "title": "From File (Newer)",
            "archived": false,
            "createdAt": NOW_MS - 10_000,
            "updatedAt": NOW_MS - 100
        }
    ]);
    p.write_json("bots/bot-page01/bot.json", &bot);

    let conn = p.init_bots_db();
    // Insert older DB version of `chat-file-newer` plus 55 additional open chats
    // and 25 archived chats so pagination cursors must be populated.
    let stale_chat = json!({
        "id": "chat-file-newer",
        "kind": "user",
        "sessionId": null,
        "title": "Stale DB Title",
        "archived": false,
        "createdAt": NOW_MS - 10_000,
        "updatedAt": NOW_MS - 5_000
    });
    conn.execute(
        "INSERT INTO lists (kind, owner, id, at, json) VALUES ('chat', 'bot-page01', ?1, ?2, ?3)",
        rusqlite::params![
            "chat-file-newer",
            NOW_MS - 5_000,
            serde_json::to_string(&stale_chat).unwrap()
        ],
    )
    .expect("insert stale chat");

    for i in 0..55i64 {
        let cid = format!("chat-open-{i:03}");
        let ts = NOW_MS - (100_000 - i * 100);
        let c = json!({
            "id": cid,
            "kind": "user",
            "sessionId": null,
            "title": format!("Open {i}"),
            "archived": false,
            "createdAt": ts,
            "updatedAt": ts
        });
        conn.execute(
            "INSERT INTO lists (kind, owner, id, at, json) VALUES ('chat', 'bot-page01', ?1, ?2, ?3)",
            rusqlite::params![cid, ts, serde_json::to_string(&c).unwrap()],
        )
        .expect("insert open chat");
    }
    for i in 0..25i64 {
        let cid = format!("chat-arch-{i:03}");
        let ts = NOW_MS - (200_000 - i * 100);
        let c = json!({
            "id": cid,
            "kind": "user",
            "sessionId": null,
            "title": format!("Archived {i}"),
            "archived": true,
            "createdAt": ts,
            "updatedAt": ts
        });
        conn.execute(
            "INSERT INTO lists (kind, owner, id, at, json) VALUES ('chat', 'bot-page01', ?1, ?2, ?3)",
            rusqlite::params![cid, ts, serde_json::to_string(&c).unwrap()],
        )
        .expect("insert archived chat");
    }

    // Insert 70 older terminal requests (> BOT_LIST_REQUESTS = 60) to verify `requestsBefore`.
    for i in 0..70i64 {
        let rid = format!("req-old-{i:03}");
        let ts = NOW_MS - 5 * DAY_MS + i * 1000;
        let req = json!({
            "id": rid,
            "botId": "bot-page01",
            "title": format!("Task {i}"),
            "prompt": "hidden",
            "source": { "kind": "main" },
            "targetHostId": null,
            "projectPath": "E:\\work\\repo",
            "projectName": "repo",
            "agentId": "claude-code",
            "sessionId": null,
            "status": "cancelled",
            "createdAt": ts,
            "updatedAt": ts,
            "startedAt": null,
            "endedAt": ts,
            "archivedAt": null
        });
        conn.execute(
            "INSERT INTO requests (id, bot_id, host_id, session_id, task_id, open, archived, created_at, updated_at, parent_id, source_session, thread_id, outside, json) \
             VALUES (?1, 'bot-page01', NULL, NULL, ?1, 0, 0, ?2, ?2, NULL, NULL, NULL, 0, ?3)",
            rusqlite::params![rid, ts, serde_json::to_string(&req).unwrap()],
        )
        .expect("insert old request");
    }
    drop(conn);

    let res = call_list(p.path()).expect("paging snapshot");
    let b = &res["bots"][0];
    assert_eq!(b["chatPage"]["openTotal"], json!(56));
    assert!(b["chatPage"]["openBefore"].is_object());
    assert_eq!(b["chatPage"]["archivedTotal"], json!(25));
    assert!(b["chatPage"]["archivedBefore"].is_object());
    assert_eq!(b["chatPage"]["removed"], json!([]));
    // Default/newest chat must retain the newer file title rather than stale DB title.
    assert_eq!(b["chats"][0]["id"], json!("chat-file-newer"));
    assert_eq!(b["chats"][0]["title"], json!("From File (Newer)"));
    assert_eq!(b["chats"][0]["isDefault"], json!(true));

    // Request listing returns newest 60 and sets `requestsBefore["bot-page01"]`.
    let reqs = res["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 60);
    assert_eq!(reqs[0]["id"], json!("req-old-069"));
    assert_eq!(reqs[59]["id"], json!("req-old-010"));
    assert_eq!(
        res["requestsBefore"]["bot-page01"]["id"],
        json!("req-old-010")
    );
}

#[test]
fn idle_eligibility_avatars_error_kinds_and_additional_fail_closed_guards() {
    let p = TempProfile::new("idle-and-avatars");

    // Bot 1: 40 days idle, image avatar with crop (must never expose `file`).
    let mut b1 = valid_bot_json("bot-idle01", "Idle One", "idle-one");
    b1["avatar"] = json!({
        "kind": "image",
        "file": "private-upload.webp",
        "crop": { "x": 10.0, "y": -5.0, "scale": 1.5 }
    });
    p.write_json("bots/bot-idle01/bot.json", &b1);

    // Bot 2: dismissed after creation, legacy preset `architect` -> `fox`, paused.
    let mut b2 = valid_bot_json("bot-idle02", "Dismissed Two", "dismissed-two");
    b2["avatar"] = json!({ "kind": "preset", "preset": "architect", "palette": "rose" });
    b2["idleDismissedAt"] = json!(NOW_MS - 5 * DAY_MS);
    b2["paused"] = json!(true);
    b2["createdAt"] = json!(NOW_MS - 35 * DAY_MS);
    p.write_json("bots/bot-idle02/bot.json", &b2);

    // Bot 3: fake-agent is skipped on wire matching `live-bots.ts::isRealAgent`.
    let mut b3 = valid_bot_json("bot-fake01", "Fake", "fake");
    b3["agentId"] = json!("fake-agent");
    b3["createdAt"] = json!(NOW_MS - 30 * DAY_MS);
    p.write_json("bots/bot-fake01/bot.json", &b3);

    // Remote failed request and session_lost request must null out `sessionId`.
    p.write_json(
        "state/bots-requests.json",
        &json!({
            "version": 1,
            "requests": [
                {
                    "id": "req-remote",
                    "botId": "bot-idle01",
                    "title": "Remote job",
                    "prompt": "secret",
                    "source": { "kind": "main" },
                    "targetHostId": "host-remote-1",
                    "projectPath": "/srv/app",
                    "projectName": "app",
                    "agentId": "claude-code",
                    "sessionId": "sess-remote-1",
                    "status": "failed",
                    "error": "HTTP 429 rate limit exceeded",
                    "createdAt": NOW_MS - 2 * DAY_MS,
                    "updatedAt": NOW_MS - 2 * DAY_MS,
                    "startedAt": NOW_MS - 2 * DAY_MS,
                    "endedAt": NOW_MS - 2 * DAY_MS,
                    "archivedAt": null
                },
                {
                    "id": "req-lost",
                    "botId": "bot-idle01",
                    "title": "Lost job",
                    "prompt": "secret",
                    "source": { "kind": "routine" },
                    "targetHostId": null,
                    "projectPath": "E:\\work\\app",
                    "projectName": "app",
                    "agentId": "claude-code",
                    "sessionId": "sess-lost-1",
                    "status": "failed",
                    "error": "Work session no longer exists",
                    "createdAt": NOW_MS - 3 * DAY_MS,
                    "updatedAt": NOW_MS - 3 * DAY_MS,
                    "startedAt": NOW_MS - 3 * DAY_MS,
                    "endedAt": NOW_MS - 3 * DAY_MS,
                    "archivedAt": null
                }
            ]
        }),
    );

    let res = call_list(p.path()).expect("idle/avatar snapshot");
    let raw = serde_json::to_string(&res).unwrap();
    assert!(!raw.contains("private-upload.webp"));

    let bots = res["bots"].as_array().unwrap();
    assert_eq!(bots.len(), 2); // fake-agent skipped
    assert_eq!(bots[0]["id"], json!("bot-idle01"));
    assert_eq!(bots[0]["idleEligible"], json!(false)); // had work 2 days ago
    assert_eq!(bots[0]["avatar"]["kind"], json!("image"));
    assert_eq!(bots[0]["avatar"]["isImage"], json!(true));
    assert_eq!(bots[0]["avatar"]["crop"]["scale"], json!(1.5));

    assert_eq!(bots[1]["id"], json!("bot-idle02"));
    assert_eq!(bots[1]["status"], json!("paused"));
    assert_eq!(bots[1]["idleEligible"], json!(false)); // dismissed
    assert_eq!(bots[1]["avatar"]["preset"], json!("fox")); // legacy architect -> fox

    let reqs = res["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0]["id"], json!("req-remote"));
    assert_eq!(reqs[0]["remoteHost"], json!(true));
    assert_eq!(reqs[0]["sessionId"], Value::Null);
    assert_eq!(reqs[0]["errorKind"], json!("usage_limit"));
    assert_eq!(reqs[1]["id"], json!("req-lost"));
    assert_eq!(reqs[1]["sessionId"], Value::Null);
    assert_eq!(reqs[1]["errorKind"], json!("session_lost"));

    // Additional integrity guards:
    // 1. Newer bots.db schema version
    let p_ver = TempProfile::new("db-future-ver");
    p_ver.write_json(
        "bots/bot-ver001/bot.json",
        &valid_bot_json("bot-ver001", "Ver", "ver"),
    );
    let conn = p_ver.init_bots_db();
    conn.execute_batch("PRAGMA user_version = 2;")
        .expect("set future version");
    drop(conn);
    assert_eq!(call_list(p_ver.path()), Err("unsupported_version"));

    // 2. Non-empty bots.db-journal
    let p_jrn = TempProfile::new("db-journal");
    p_jrn.write_json(
        "bots/bot-jrn001/bot.json",
        &valid_bot_json("bot-jrn001", "Jrn", "jrn"),
    );
    let conn = p_jrn.init_bots_db();
    drop(conn);
    p_jrn.write("state/bots.db-journal", "uncommitted");
    assert_eq!(call_list(p_jrn.path()), Err("request_failed"));

    // 3. Quarantine unreadable file
    let p_q = TempProfile::new("quarantine");
    p_q.write_json(
        "bots/bot-q00001/bot.json",
        &valid_bot_json("bot-q00001", "Quarantine", "quarantine"),
    );
    p_q.write_json(
        "state/bots-requests-unreadable.json",
        &json!({ "version": 1 }),
    );
    assert_eq!(call_list(p_q.path()), Err("request_failed"));

    // 4. Unsupported running-sessions.json version
    let p_rs = TempProfile::new("running-sessions");
    p_rs.write_json(
        "bots/bot-rs0001/bot.json",
        &valid_bot_json("bot-rs0001", "RS", "rs"),
    );
    p_rs.write_json(
        "state/running-sessions.json",
        &json!({ "version": 2, "sessions": [] }),
    );
    assert_eq!(call_list(p_rs.path()), Err("unsupported_version"));

    // 5. Unsupported bots-channels.json version
    let p_ch = TempProfile::new("channels-file");
    p_ch.write_json(
        "bots/bot-chf001/bot.json",
        &valid_bot_json("bot-chf001", "Ch", "ch"),
    );
    p_ch.write_json(
        "state/bots-channels.json",
        &json!({ "version": 9, "configs": {}, "connections": {} }),
    );
    assert_eq!(call_list(p_ch.path()), Err("unsupported_version"));

    // 6. Future bot-groups.json version fails closed even on empty profile
    let p_bg = TempProfile::new("future-groups");
    p_bg.write_json(
        "state/bot-groups.json",
        &json!({ "version": 2, "groups": [] }),
    );
    assert_eq!(call_list(p_bg.path()), Err("unsupported_version"));

    // 7. Mismatched bot.json id fails closed
    let p_bad = TempProfile::new("bad-bot-id");
    p_bad.write_json(
        "bots/bot-dir001/bot.json",
        &valid_bot_json("bot-other1", "Mismatch", "mismatch"),
    );
    assert_eq!(call_list(p_bad.path()), Err("request_failed"));
}
