use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::storage::current_epoch_ms;
use super::text::{SKILL_REPOSITORIES, display_title, kept_folder, skill_folder};
use super::{MarketListenerStatus, service, service_with_context, service_with_raw};

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

#[test]
fn native_server_catalog_excludes_transport_values_and_process_arguments() {
    use super::native_servers;
    let root = tempfile::tempdir().unwrap();
    let raw = json!({"version":1,"marketplace":{"mcp":[
        {"id":"local","name":"first","spec":{"type":"stdio","command":"private-command","args":["private-arg"],"env":[{"name":"TOKEN","value":"private-env"}]}},
        {"id":"remote","name":"second","spec":{"type":"http","url":"https://example.invalid/private-url","headers":[{"name":"Authorization","value":"private-header"}]}}
    ]}});
    let all = native_servers(root.path(), &raw, None).unwrap();
    assert_eq!(all["servers"].as_array().unwrap().len(), 2);
    for name in ["local", "second"] {
        let result = native_servers(root.path(), &raw, Some(name)).unwrap();
        assert!(result["server"]["name"].is_string());
        assert!(!result.to_string().contains("private-"));
    }
    assert!(!all.to_string().contains("private-"));
    assert_eq!(
        native_servers(root.path(), &raw, Some("missing")),
        Err("not_found")
    );
}

fn sample_settings() -> Value {
    json!({
        "version": 1,
        "general": { "language": "en" },
        "cloud": { "enabled": true, "marketplaceCatalog": false },
        "agents": {
            "claude-code": { "name": "Claude Code" },
            "codex": { "name": "Codex" }
        },
        "mcp": {
            "kettu": {
                "off": [],
                "disabledGroups": ["browser"]
            }
        },
        "marketplace": {
            "skills": [
                {
                    "id": "anthropics/skills:pdf",
                    "name": "pdf",
                    "description": "Work with PDF files cleanly.",
                    "source": "catalog",
                    "origin": "https://github.com/anthropics/skills",
                    "version": "1234567890abcdef1234567890abcdef12345678",
                    "agents": "all",
                    "on": true
                },
                {
                    "id": "plugin:legacy:old-skill",
                    "name": "old-skill",
                    "description": "Legacy plugin skill kept read-only.",
                    "source": "plugin",
                    "origin": "legacy",
                    "version": "1.0.0",
                    "agents": "all",
                    "on": true
                }
            ],
            "mcp": [
                {
                    "id": "manual:srv-1",
                    "name": "srv-1",
                    "title": "Manual Server",
                    "source": "manual",
                    "version": null,
                    "spec": { "type": "stdio", "command": "npx", "args": ["-y", "demo"], "env": [] },
                    "agents": "all",
                    "on": true
                },
                {
                    "id": "plugin:legacy:srv",
                    "name": "legacy-srv",
                    "title": "Legacy Plugin Server",
                    "source": "plugin",
                    "version": "1.0.0",
                    "spec": { "type": "stdio", "command": "node", "args": ["x.js"], "env": [] },
                    "agents": "all",
                    "on": true
                }
            ]
        },
        "untouchedCustomField": { "keep": 42 }
    })
}

fn seed_installed_skill(profile: &Path, id: &str, name: &str, copy: Option<&str>, md: &str) {
    let dir = profile
        .join("marketplace")
        .join("skills")
        .join(kept_folder(id, copy))
        .join(name);
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("SKILL.md"), md).unwrap();
    fs::write(dir.join("scripts").join("helper.py"), "print('ok')\n").unwrap();
    // Ignored OS junk should be excluded from file tree.
    fs::write(dir.join(".DS_Store"), "junk").unwrap();
}

#[test]
fn top_level_validation_and_cloud_gates() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = json!({
        "version": 1,
        "cloud": { "enabled": false, "marketplaceCatalog": false }
    });
    write_json(&profile.join("settings.json"), &raw);

    assert_eq!(service(profile, &raw, &json!({})), Err("invalid_request"));
    assert_eq!(
        service(profile, &raw, &json!({ "action": "unknownAction" })),
        Err("unsupported_op")
    );
    assert_eq!(
        service(profile, &raw, &json!({ "action": "overview", "extra": 1 })),
        Err("unexpected_field")
    );
    let ov = service(profile, &raw, &json!({ "action": "overview" })).expect("offline overview");
    assert_eq!(ov["action"], "overview");
    assert_eq!(ov["cloudEnabled"], false);
    assert_eq!(ov["signedIn"], false);
    assert_eq!(ov["remote"]["community"], "disabled");
    assert_eq!(ov["mcp"]["builtin"]["running"], false);
    assert_eq!(ov["mcp"]["builtin"]["hasError"], false);
    assert!(
        ov["mcp"]["builtin"]["tools"]
            .as_array()
            .is_some_and(|t| !t.is_empty())
    );
    assert!(
        ov["skills"]["builtin"]
            .as_array()
            .is_some_and(|s| s.iter().any(|item| item["name"] == "kettu-artifacts"))
    );
    // Remote hosting still renders read-only overview cleanly while blocking mutations.
    let hosted = json!({
        "version": 1,
        "cloud": { "enabled": false, "marketplaceCatalog": false },
        "hosting": { "enabled": true }
    });
    write_json(&profile.join("settings.json"), &hosted);
    let hosted_ov = service(profile, &hosted, &json!({ "action": "overview" }))
        .expect("read-only hosted overview");
    assert_eq!(hosted_ov["action"], "overview");
    assert_eq!(
        service(
            profile,
            &hosted,
            &json!({ "action": "updateExternalMcp", "enabled": true, "port": 4568 })
        ),
        Err("operation_restricted")
    );
    write_json(&profile.join("settings.json"), &raw);
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "previewMcp", "text": "   " })
        ),
        Err("empty_text")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "previewMcp", "text": "a".repeat(131_073) })
        ),
        Err("text_too_long")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "communityPage", "sort": "popular" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "sharedListing", "address": "@kettu/demo" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "detail", "kind": "community", "id": "abcdefgh23" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "updateExternalMcp", "port": 80 })
        ),
        Err("invalid_request")
    );
    let (ext_reply, ext_next) = service_with_raw(
        profile,
        &raw,
        &json!({ "action": "updateExternalMcp", "enabled": true, "port": 4568 }),
    )
    .expect("updateExternalMcp persists locally");
    assert_eq!(ext_reply["action"], "updateExternalMcp");
    assert_eq!(ext_reply["settings"]["enabled"], true);
    assert_eq!(ext_reply["settings"]["port"], 4568);
    assert_eq!(
        ext_next.unwrap()["mcp"]["kettu"]["external"]["port"],
        json!(4568)
    );
}

#[test]
fn skill_detail_and_chunking_from_installed_files_and_catalog_cache() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    let now = current_epoch_ms();
    let body_line = "Detailed documentation line for PDF processing.\n";
    let large_body = body_line.repeat(1_600); // > 64 KiB for chunking test
    let skill_md = format!(
        "---\nname: pdf\ndescription: Extract text and tables from PDFs.\nlicense: MIT\nallowed-tools:\n  - Read\n  - Bash(pdftotext *)\n---\n\nSee https://user:secret@example.com/docs?token=abc&ok=1 and Bearer secret_token_value_12345.\n{large_body}"
    );
    seed_installed_skill(profile, "anthropics/skills:pdf", "pdf", None, &skill_md);

    write_json(
        &profile.join("state").join("skill-usage.json"),
        &json!({
            "version": 1,
            "trackedSince": now - 10_000,
            "usage": {
                "anthropics/skills:pdf": {
                    "firstSeenAt": now - 10_000,
                    "lastUsedAt": now - 1_000,
                    "disabledAt": null
                }
            }
        }),
    );
    write_json(
        &profile.join("state").join("market-skill-rollbacks.json"),
        &json!({
            "version": 1,
            "entries": {
                "anthropics/skills:pdf": {
                    "id": "anthropics/skills:pdf",
                    "dir": "rb-1",
                    "previous": {
                        "id": "anthropics/skills:pdf",
                        "name": "pdf",
                        "description": "Old",
                        "source": "catalog",
                        "origin": "https://github.com/anthropics/skills",
                        "version": "abcdef1234567890abcdef1234567890abcdef12",
                        "agents": "all",
                        "on": true
                    },
                    "toVersion": "1234567890abcdef1234567890abcdef12345678",
                    "updatedAt": now - 3_600_000,
                    "automatic": true
                }
            }
        }),
    );

    // Top-level `detail` for kind="skill".
    let top = service(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "skill", "id": "anthropics/skills:pdf" }),
    )
    .expect("top skill detail");
    assert_eq!(top["action"], "detail");
    assert_eq!(top["missing"], false);
    assert_eq!(top["detail"]["name"], "pdf");
    assert_eq!(top["detail"]["title"], "PDF");
    let preview = top["detail"]["markdownPreview"].as_str().unwrap();
    assert!(!preview.contains("user:secret"));
    let top_files = top["detail"]["files"].as_array().unwrap();
    assert!(top_files.iter().any(|f| f["name"] == "SKILL.md"));
    assert!(top_files.iter().any(|f| f["name"] == "scripts/helper.py"));
    assert!(!top_files.iter().any(|f| f["name"] == ".DS_Store"));

    // Namespaced `skills.detail` for installed skill.
    let detail = service(
        profile,
        &raw,
        &json!({ "action": "skills.detail", "kind": "installed", "id": "anthropics/skills:pdf" }),
    )
    .expect("skills.detail installed");
    assert_eq!(detail["action"], "skills.detail");
    assert_eq!(detail["missing"], false);
    assert_eq!(detail["name"], "pdf");
    assert_eq!(detail["title"], "PDF");
    assert_eq!(detail["license"], "MIT");
    assert_eq!(detail["allowedTools"], json!(["Read", "Bash(pdftotext *)"]));
    assert_eq!(detail["hasMoreMarkdown"], true);
    assert_eq!(detail["installed"]["version"], "1234567");
    assert_eq!(detail["installed"]["usage"]["kind"], "used");
    assert_eq!(
        detail["installed"]["recentUpdate"]["fromVersion"],
        "abcdef1"
    );
    assert_eq!(detail["installed"]["recentUpdate"]["toVersion"], "1234567");
    let md_first = detail["markdown"].as_str().unwrap();
    assert!(!md_first.contains("user:secret"));
    assert!(!md_first.contains("secret_token_value_12345"));
    assert!(md_first.contains("Bearer [redacted]"));
    assert!(md_first.contains("https://example.com/docs?ok=1"));

    // Stream remaining markdown chunk via `skills.detailChunk`.
    let loaded = detail["markdownLoadedBytes"].as_u64().unwrap();
    let chunk = service(
        profile,
        &raw,
        &json!({
            "action": "skills.detailChunk",
            "kind": "installed",
            "id": "anthropics/skills:pdf",
            "markdownOffset": loaded,
            "filesOffset": 0,
            "filesLimit": 1
        }),
    )
    .expect("skills.detailChunk");
    assert_eq!(chunk["action"], "skills.detailChunk");
    assert!(!chunk["markdownChunk"].as_str().unwrap().is_empty());
    assert_eq!(chunk["files"].as_array().unwrap().len(), 1);
    assert_eq!(chunk["hasMoreFiles"], true);
}

#[test]
fn safe_skill_and_builtin_edits_persist_atomically_and_respect_guards() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    // Toggle installed skill off.
    let (res, next_raw) = service_with_raw(
        profile,
        &raw,
        &json!({ "action": "skills.setEnabled", "skillId": "anthropics/skills:pdf", "enabled": false }),
    )
    .expect("setEnabled");
    assert_eq!(
        res,
        json!({ "action": "skills.setEnabled", "skillId": "anthropics/skills:pdf", "enabled": false })
    );
    let saved_raw = next_raw.expect("updated raw");
    assert_eq!(saved_raw["untouchedCustomField"]["keep"], 42);
    assert_eq!(saved_raw["marketplace"]["skills"][0]["on"], false);

    // Plugin-owned skill is rejected.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "skills.setEnabled", "skillId": "plugin:legacy:old-skill", "enabled": false })
        ),
        Err("operation_restricted")
    );

    // Batch toggle skips plugin entries and returns accurate changedCount.
    let batch = service(
        profile,
        &raw,
        &json!({
            "action": "skills.setEnabledBatch",
            "skillIds": ["anthropics/skills:pdf", "plugin:legacy:old-skill"],
            "enabled": true
        }),
    )
    .expect("setEnabledBatch");
    assert_eq!(batch["changedCount"], 1);

    // Set agents deduplicates and validates real agents.
    let set_agents = service(
        profile,
        &raw,
        &json!({
            "action": "skills.setAgents",
            "skillId": "anthropics/skills:pdf",
            "agents": ["claude-code", "claude-code", "codex"]
        }),
    )
    .expect("setAgents");
    assert_eq!(set_agents["agents"], json!(["claude-code", "codex"]));

    // Built-in skill in a disabled MCP group ("browser") is rejected.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "skills.setBuiltinEnabled", "name": "kettu-browser", "enabled": false })
        ),
        Err("operation_restricted")
    );

    // Built-in skill in an enabled MCP group persists to `marketplace.disabledBuiltinSkills`.
    let builtin_res = service(
        profile,
        &raw,
        &json!({ "action": "skills.setBuiltinEnabled", "name": "kettu-artifacts", "enabled": false }),
    )
    .expect("setBuiltinEnabled");
    assert_eq!(builtin_res["enabled"], false);

    // `editBuiltin` operation="agent" toggles `mcp.kettu.off`.
    let edit_agent = service(
        profile,
        &raw,
        &json!({ "action": "editBuiltin", "operation": "agent", "agentId": "codex", "enabled": false }),
    )
    .expect("editBuiltin agent");
    assert_eq!(edit_agent, json!({ "changed": true }));

    // Verify disk state contains all edits plus untouched fields.
    let disk: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(disk["untouchedCustomField"]["keep"], 42);
    assert_eq!(
        disk["marketplace"]["disabledBuiltinSkills"],
        json!(["kettu-artifacts"])
    );
    assert_eq!(disk["mcp"]["kettu"]["off"], json!(["codex"]));

    // Active terminal skill sync reconciles locally when skills toggle.
    let term_dir = tmp.path().join("claude-term-skills");
    fs::create_dir_all(&term_dir).unwrap();
    write_json(
        &profile.join("state").join("skill-terminal.json"),
        &json!({
            "version": 1,
            "agents": {
                "claude-code": {
                    "on": true,
                    "dir": term_dir.to_string_lossy(),
                    "links": {},
                    "since": 1
                }
            }
        }),
    );
    let toggled = service(
        profile,
        &raw,
        &json!({ "action": "skills.setEnabled", "skillId": "anthropics/skills:pdf", "enabled": false }),
    )
    .expect("toggle with active terminal sync");
    assert_eq!(toggled["enabled"], false);
    let disk_after: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(disk_after["marketplace"]["skills"][0]["on"], false);
}

#[test]
fn servers_calls_and_uninstall_and_avatars_state() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    let now = current_epoch_ms();
    let dt = time::OffsetDateTime::from_unix_timestamp(now / 1_000).unwrap();
    let day = format!(
        "{:04}-{:02}-{:02}.jsonl",
        dt.year(),
        dt.month() as u8,
        dt.day()
    );
    let calls_dir = profile.join("state").join("mcp-calls");
    fs::create_dir_all(&calls_dir).unwrap();
    let lines = format!(
        "{}\n{}\n",
        json!({
            "at": now - 5_000,
            "serverId": "manual:srv-1",
            "sessionId": "sess-1",
            "agentId": "claude-code",
            "tool": "list_issues",
            "ms": 42,
            "bytes": 512,
            "result": "ok"
        }),
        json!({
            "at": now - 2_000,
            "serverId": "manual:srv-1",
            "sessionId": null,
            "agentId": null,
            "tool": "create_issue",
            "ms": 120,
            "bytes": 128,
            "result": "error",
            "error": "rate limit\nexceeded",
            "folder": "/work/repo",
            "app": "cursor"
        })
    );
    fs::write(calls_dir.join(day), lines).unwrap();

    let calls = service(
        profile,
        &raw,
        &json!({
            "action": "servers.calls",
            "serverId": "manual:srv-1",
            "failed": true,
            "range": "day",
            "query": "ISSUE"
        }),
    )
    .expect("servers.calls");
    let arr = calls["calls"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["tool"], "create_issue");
    assert_eq!(arr[0]["inSession"], false);
    assert_eq!(arr[0]["app"], "Cursor");
    assert_eq!(arr[0]["folderLabel"], "repo");
    assert_eq!(arr[0]["error"], "rate limit exceeded");

    // Uninstall requires confirm: true and refuses legacy plugin servers.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "servers.uninstall", "serverId": "manual:srv-1", "confirm": false })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "servers.uninstall", "serverId": "plugin:legacy:srv", "confirm": true })
        ),
        Err("operation_restricted")
    );
    let removed = service(
        profile,
        &raw,
        &json!({ "action": "servers.uninstall", "serverId": "manual:srv-1", "confirm": true }),
    )
    .expect("clean uninstall");
    assert_eq!(
        removed,
        json!({ "action": "servers.uninstall", "serverId": "manual:srv-1", "removed": true })
    );

    // Avatar packs offline read.
    let pack_dir = profile.join("avatar-packs").join("fox-pack");
    fs::create_dir_all(&pack_dir).unwrap();
    write_json(
        &pack_dir.join("avatars.json"),
        &json!({
            "format": 1,
            "id": "fox-pack",
            "version": "1.2.0",
            "name": "Fox Pack",
            "description": "Cute foxes",
            "avatars": []
        }),
    );
    write_json(
        &pack_dir.join(".kettu-source.json"),
        &json!({ "installedAt": 1_700_000_000_000i64 }),
    );
    let avatars =
        service(profile, &raw, &json!({ "action": "avatars.state" })).expect("avatars.state");
    assert_eq!(
        avatars,
        json!({
            "action": "avatars.state",
            "packs": [{ "id": "fox-pack", "name": "Fox Pack", "version": "1.2.0" }]
        })
    );

    // Staging directory in avatar-packs is skipped cleanly when listing installed packs.
    fs::create_dir_all(profile.join("avatar-packs").join(".staging-abc")).unwrap();
    let avatars_with_staging =
        service(profile, &raw, &json!({ "action": "avatars.state" })).expect("skip staging dir");
    assert_eq!(avatars_with_staging["packs"].as_array().unwrap().len(), 1);
}

#[test]
fn nativeext_guards_preserve_remote_desktop_and_dynamic_island_rules() {
    let tmp = TempDir::new().unwrap();
    let raw = sample_settings();

    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({
                "action": "nativeext.install",
                "pluginId": "sh.kettu.remote-desktop",
                "confirmed": false
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({
                "action": "nativeext.probePermissions",
                "pluginId": "sh.kettu.dynamic-island"
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({
                "action": "nativeext.probePermissions",
                "pluginId": "sh.kettu.remote-desktop"
            })
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({
                "action": "nativeext.updateSettings",
                "pluginId": "sh.kettu.remote-desktop",
                "islandStyle": "pill"
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({
                "action": "nativeext.updateSettings",
                "pluginId": "sh.kettu.dynamic-island",
                "islandStyle": "pill"
            })
        ),
        Err("unsupported_op")
    );
}

#[test]
fn catalog_skill_detail_version_checks_and_terminal_fail_closed() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    // Cached v2 catalog skill with unpacked directory serves `skills.detail(kind="catalog")`.
    write_json(
        &profile.join("state").join("market-skills.json"),
        &json!({
            "version": 2,
            "repositories": {
                "anthropics/skills": {
                    "fetchedAt": 1_700_000_000_000i64,
                    "commit": "deadbeef1234567890deadbeef1234567890dead",
                    "etag": null,
                    "dir": "copy-1",
                    "skills": [
                        {
                            "name": "xlsx",
                            "description": "Spreadsheet automation helper.",
                            "path": "skills/xlsx",
                            "license": "Apache-2.0",
                            "allowedTools": []
                        }
                    ]
                }
            }
        }),
    );
    let cat_dir = profile
        .join("marketplace")
        .join("catalog")
        .join("anthropics-skills")
        .join("copy-1")
        .join("xlsx");
    fs::create_dir_all(&cat_dir).unwrap();
    fs::write(
        cat_dir.join("SKILL.md"),
        "---\nname: xlsx\ndescription: Spreadsheet automation helper.\n---\n\n# XLSX\nWorks offline.\n",
    )
    .unwrap();

    let detail = service(
        profile,
        &raw,
        &json!({ "action": "skills.detail", "kind": "catalog", "id": "anthropics/skills:xlsx" }),
    )
    .expect("cached catalog skill detail");
    assert_eq!(detail["missing"], false);
    assert_eq!(detail["name"], "xlsx");
    assert_eq!(detail["title"], "XLSX");
    assert_eq!(detail["official"], true);
    assert_eq!(detail["trust"], "official");
    assert_eq!(detail["asksBeforeInstall"], false);
    assert_eq!(detail["canInstall"], true);
    assert_eq!(detail["version"], "deadbee");
    assert_eq!(detail["license"], "Apache-2.0");

    // Legacy v1 `market-skills.json` migrates in-memory cleanly.
    write_json(
        &profile.join("state").join("market-skills.json"),
        &json!({
            "version": 1,
            "dir": "copy-1",
            "skills": [{ "name": "xlsx", "description": "Legacy v1 xlsx skill." }]
        }),
    );
    let v1_detail = service(
        profile,
        &raw,
        &json!({ "action": "skills.detail", "kind": "catalog", "id": "anthropics/skills:xlsx" }),
    )
    .expect("v1 migrated skill detail");
    assert_eq!(v1_detail["missing"], false);
    assert_eq!(v1_detail["name"], "xlsx");

    // Cold `skills.listTerminal` returns inactive rows.
    let rows = service(profile, &raw, &json!({ "action": "skills.listTerminal" }))
        .expect("cold listTerminal");
    let arr = rows["rows"].as_array().unwrap();
    assert!(
        arr.iter()
            .any(|r| r["agentId"] == "claude-code" && r["on"] == false)
    );
    assert!(
        arr.iter()
            .any(|r| r["agentId"] == "codex" && r["on"] == false)
    );

    // Corrupt `market-keys.json` rejects uninstall BEFORE mutating disk.
    fs::write(profile.join("market-keys.json"), "{}").unwrap();
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "servers.uninstall", "serverId": "manual:srv-1", "confirm": true })
        ),
        Err("request_failed")
    );
    let disk: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(disk["marketplace"]["mcp"].as_array().unwrap().len(), 2);

    // Valid `market-keys.json` is cleaned up alongside settings on uninstall.
    write_json(
        &profile.join("market-keys.json"),
        &json!({
            "version": 3,
            "encrypted": false,
            "contents": {
                "values": { "manual:srv-1": { "API_KEY": "secret" } },
                "oauth": {},
                "agentEnv": {}
            }
        }),
    );
    let cleaned = service(
        profile,
        &raw,
        &json!({ "action": "servers.uninstall", "serverId": "manual:srv-1", "confirm": true }),
    )
    .expect("uninstall cleans market-keys");
    assert_eq!(cleaned["removed"], true);
    let keys_after: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("market-keys.json")).unwrap())
            .unwrap();
    assert!(
        keys_after["contents"]["values"]
            .get("manual:srv-1")
            .is_none()
    );

    // Active remote hosting (`hosting.enabled == true`) blocks local mutations with operation_restricted.
    let mut hosted = raw.clone();
    hosted["hosting"] = json!({ "enabled": true });
    write_json(&profile.join("settings.json"), &hosted);
    assert_eq!(
        service(
            profile,
            &hosted,
            &json!({ "action": "skills.setEnabled", "skillId": "anthropics/skills:pdf", "enabled": false })
        ),
        Err("operation_restricted")
    );
}

#[test]
fn helper_title_and_folder_match_typescript() {
    assert_eq!(display_title("pdf"), "PDF");
    assert_eq!(display_title("code-review"), "Code review");
    assert_eq!(display_title("next-js"), "Next.js");
    assert_eq!(display_title("mcp-builder"), "MCP builder");
    let f = skill_folder("anthropics/skills:pdf");
    assert!(f.starts_with("anthropics-skills-pdf-"));
    assert_eq!(f.len(), "anthropics-skills-pdf-".len() + 12);
    assert_eq!(
        kept_folder("anthropics/skills:pdf", Some("0123456789abcdef")),
        format!("{f}-0123456789abcdef")
    );
}

const COMMUNITY_WORKFLOW_YAML: &str = r#"format: 2
name: Ship Feature
short_name: Ship
description: Plan, implement and verify a feature safely.
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: Write a concise plan.
    next: human-gate
  - id: human-gate
    name: Approve spec
    mode: input
    prompt: Confirm scope before coding.
    branches:
      - label: Approved
        to: implement
      - label: Cancel
        end: dropped
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement and test.
    next: done
"#;

const LOCAL_WORKFLOW_YAML: &str = r#"format: 2
name: Local Scratch
description: Purely local workflow without a Marketplace listing.
steps:
  - id: run
    name: Run
    mode: auto
    prompt: Do local work.
    next: done
"#;

fn all_curated_mcp_ids() -> Vec<&'static str> {
    vec![
        "io.github.github/github-mcp-server",
        "com.notion/mcp",
        "app.linear/linear",
        "com.figma.mcp/mcp",
        "io.github.microsoft/playwright-mcp",
        "io.github.upstash/context7",
        "io.github.getsentry/sentry-mcp",
        "com.stripe/mcp",
        "io.github.klingai-dev/kling-ai",
        "io.github.ChromeDevTools/chrome-devtools-mcp",
        "com.gitlab/mcp",
        "com.microsoft/microsoft-learn-mcp",
        "dev.svelte/mcp",
        "com.postman/postman-mcp-server",
        "com.circleci/mcp",
        "io.github.buildkite/buildkite-mcp-server",
        "io.github.SonarSource/sonarqube-mcp-server",
        "io.snyk/mcp",
        "co.huggingface/hf-mcp-server",
        "com.clerk/mcp",
        "com.resend/mcp",
        "com.paypal.mcp/mcp",
        "com.vercel/vercel-mcp",
        "com.cloudflare.mcp/mcp",
        "com.microsoft/azure",
        "io.github.hashicorp/terraform-mcp-server",
        "io.github.grafana/mcp-grafana",
        "io.github.TencentCloudBase/cloudbase-mcp",
        "com.supabase/mcp",
        "com.neon/mcp",
        "io.github.timescale/pg-aiguide",
        "io.prisma/mcp",
        "io.github.ClickHouse/mcp-clickhouse",
        "com.posthog/mcp",
        "io.github.mongodb-js/mongodb-mcp-server",
        "com.planetscale/mcp",
        "io.github.motherduckdb/motherduck",
        "io.github.firebase/firebase-mcp",
        "com.amplitude/mcp-server",
        "ai.exa/exa",
        "io.github.firecrawl/firecrawl-mcp-server",
        "com.apify/apify-mcp-server",
        "io.github.brave/brave-search-mcp-server",
        "io.github.tavily-ai/tavily-mcp",
        "ai.perplexity/mcp-server",
        "com.atlassian/atlassian-mcp-server",
        "com.airtable/mcp",
        "net.todoist/mcp",
        "com.zapier/mcp",
        "com.monday/monday.com",
        "io.github.yuque/yuque-mcp",
        "com.canva.mcp/mcp",
        "io.github.miroapp/mcp-server",
        "com.webflow/mcp",
        "io.github.klingai-dev/kling-ai-cn",
        "io.sanity.www/mcp",
        "com.wix/mcp",
        "io.github.mapbox/mcp-server",
    ]
}

fn seed_fresh_catalog_and_skills_caches(profile: &Path, now: i64) {
    write_json(
        &profile.join("state").join("market-catalog.json"),
        &json!({
            "version": 1,
            "fetchedAt": now - 60_000,
            "ids": all_curated_mcp_ids(),
            "entries": {
                "io.github.github/github-mcp-server": {
                    "server": {
                        "name": "io.github.github/github-mcp-server",
                        "title": "GitHub",
                        "description": "Official GitHub MCP server.",
                        "version": "1.5.0",
                        "repository": { "url": "https://github.com/github/github-mcp-server" },
                        "remotes": [
                            { "type": "streamable-http", "url": "https://api.githubcopilot.com/mcp/" }
                        ]
                    },
                    "_meta": {
                        "io.modelcontextprotocol.registry/official": {
                            "status": "active",
                            "updatedAt": "2026-04-01T00:00:00Z"
                        }
                    }
                },
                "com.figma.mcp/mcp": {
                    "server": {
                        "name": "com.figma.mcp/mcp",
                        "title": "Figma",
                        "description": "Upstream description overridden for desktop local MCP.",
                        "version": "2.0.0",
                        "websiteUrl": "https://www.figma.com/developers",
                        "remotes": [
                            { "type": "streamable-http", "url": "https://mcp.figma.com/mcp" }
                        ]
                    },
                    "_meta": {
                        "io.modelcontextprotocol.registry/official": {
                            "status": "active",
                            "updatedAt": "2026-04-02T00:00:00Z"
                        }
                    }
                }
            }
        }),
    );

    let mut repos = serde_json::Map::new();
    for meta in SKILL_REPOSITORIES {
        let id = format!("{}/{}", meta.owner, meta.repo);
        let skills = if id == "anthropics/skills" {
            json!([
                {
                    "name": "pdf",
                    "description": "Work with PDF documents cleanly.",
                    "path": "skills/pdf",
                    "license": "MIT",
                    "allowedTools": ["Read"]
                }
            ])
        } else {
            json!([])
        };
        repos.insert(
            id,
            json!({
                "fetchedAt": now - 60_000,
                "commit": "abcdef1234567890abcdef1234567890abcdef12",
                "etag": null,
                "dir": "copy-1",
                "skills": skills,
            }),
        );
    }
    write_json(
        &profile.join("state").join("market-skills.json"),
        &json!({
            "version": 2,
            "repositories": Value::Object(repos),
        }),
    );
}

#[test]
fn overview_reports_live_listener_status_via_callback_and_never_fabricates() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = json!({
        "version": 1,
        "cloud": { "enabled": false, "marketplaceCatalog": false },
        "mcp": {
            "kettu": {
                "off": ["codex"],
                "external": { "enabled": true }
            }
        }
    });
    write_json(&profile.join("settings.json"), &raw);

    // Without live listener callback, `running` is never fabricated as true.
    let cold = service(profile, &raw, &json!({ "action": "overview" })).expect("cold overview");
    assert_eq!(cold["mcp"]["builtin"]["running"], false);
    assert_eq!(cold["mcp"]["builtin"]["hasError"], false);
    assert_eq!(cold["mcp"]["builtin"]["externalEnabled"], true);
    assert_eq!(cold["mcp"]["builtin"]["offAgents"], json!(["codex"]));

    // With live listener callback, exact broker state is reflected.
    let live_status = MarketListenerStatus {
        builtin_running: true,
        builtin_has_error: false,
        external_enabled: true,
        external_http_enabled: true,
        external_http_port: Some(4568),
        external_http_error: None,
        external_active_connections: 2,
    };
    let (live_ov, _) =
        service_with_context(profile, &raw, &json!({ "action": "overview" }), || {
            Some(live_status.clone())
        })
        .expect("live overview");
    assert_eq!(live_ov["mcp"]["builtin"]["running"], true);
    assert_eq!(live_ov["mcp"]["builtin"]["hasError"], false);
    assert_eq!(live_ov["mcp"]["builtin"]["externalEnabled"], true);

    let (detail_err, _) = service_with_context(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "builtin-kettu", "id": "kettu" }),
        || {
            Some(MarketListenerStatus {
                builtin_running: false,
                builtin_has_error: true,
                external_enabled: false,
                ..MarketListenerStatus::default()
            })
        },
    )
    .expect("builtin-kettu detail");
    assert_eq!(detail_err["missing"], false);
    assert_eq!(detail_err["detail"]["kind"], "builtin-kettu");
    assert_eq!(detail_err["detail"]["builtin"]["running"], false);
    assert_eq!(detail_err["detail"]["builtin"]["hasError"], true);
    assert_eq!(detail_err["detail"]["builtin"]["externalEnabled"], false);
}

#[test]
fn overview_and_discover_project_cached_catalog_skills_workflows_and_mcp_servers() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let now = current_epoch_ms();
    let raw = json!({
        "version": 1,
        "general": { "language": "en" },
        "cloud": { "enabled": true, "marketplaceCatalog": false },
        "computerUse": { "enabled": true },
        "workflow": { "enabled": true, "suggest": true },
        "agents": {
            "claude-code": { "name": "Claude Code" },
            "codex": { "name": "Codex" }
        },
        "marketplace": {
            "skills": [],
            "mcp": [
                {
                    "id": "manual:srv-1",
                    "name": "srv-1",
                    "title": "Manual Server",
                    "source": "manual",
                    "version": null,
                    "spec": { "type": "stdio", "command": "npx", "args": ["-y", "demo"], "env": [] },
                    "agents": "all",
                    "on": true
                }
            ]
        }
    });
    write_json(&profile.join("settings.json"), &raw);
    seed_fresh_catalog_and_skills_caches(profile, now);

    // Seed signed-in account, SSH server, MCP tools state, and real workflows.
    write_json(
        &profile.join("remote").join("account.json"),
        &json!({
            "version": 1,
            "profile": {
                "id": "acct-test",
                "email": "dev@example.test",
                "name": "Dev",
                "avatarUrl": "https://cdn.example.invalid/a.png"
            },
            "subscription": "active",
            "token": "synthetic-token",
            "encrypted": false,
            "plainText": true
        }),
    );
    write_json(
        &profile.join("ssh-servers.json"),
        &json!({ "servers": [{ "id": "prod-1", "deletedAt": null }] }),
    );
    write_json(
        &profile.join("state").join("mcp-tools.json"),
        &json!({
            "version": 1,
            "servers": {
                "manual:srv-1": {
                    "accepted": {
                        "list_items": {
                            "name": "list_items",
                            "description": "Lists items cleanly. Extra detail.",
                            "inputSchema": { "type": "object" }
                        }
                    },
                    "latest": {
                        "list_items": {
                            "name": "list_items",
                            "description": "Lists items cleanly. Extra detail.",
                            "inputSchema": { "type": "object" }
                        },
                        "create_item": {
                            "name": "create_item",
                            "description": "Creates a new item.",
                            "inputSchema": { "type": "object" }
                        }
                    },
                    "updatedAt": now - 1_000
                }
            }
        }),
    );

    fs::create_dir_all(profile.join("workflows")).unwrap();
    fs::write(
        profile.join("workflows").join("ship-feature.yaml"),
        COMMUNITY_WORKFLOW_YAML,
    )
    .unwrap();
    fs::write(
        profile.join("workflows").join("local-only.yaml"),
        LOCAL_WORKFLOW_YAML,
    )
    .unwrap();
    write_json(
        &profile.join("state").join("workflows.json"),
        &json!({
            "version": 2,
            "entries": {
                "ship-feature": {
                    "source": "community",
                    "origin": {
                        "kind": "community",
                        "listingId": "abcdefgh23",
                        "version": "1.2.0",
                        "handle": "kettu",
                        "slug": "ship-feature",
                        "official": true
                    },
                    "addedAt": now - 10_000,
                    "approved": null
                },
                "local-only": {
                    "source": "user",
                    "origin": null,
                    "addedAt": now - 5_000,
                    "approved": null
                }
            },
            "pins": {},
            "suggest": true,
            "autoPick": { "agents": {}, "pool": null }
        }),
    );

    let ov = service(profile, &raw, &json!({ "action": "overview" })).expect("full overview");
    assert_eq!(ov["cloudEnabled"], true);
    assert_eq!(ov["signedIn"], true);
    assert_eq!(ov["community"]["signedIn"], true);
    assert_eq!(ov["remote"]["catalog"], "ready");
    assert_eq!(ov["remote"]["skills"], "ready");
    assert_eq!(ov["remote"]["community"], "idle");
    assert_eq!(ov["catalog"]["stale"], false);
    assert_eq!(ov["skills"]["stale"], false);

    // Curated MCP sections include GitHub and Figma with curated overrides.
    let featured = ov["catalog"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "featured")
        .expect("featured section");
    let featured_items = featured["items"].as_array().unwrap();
    let figma = featured_items
        .iter()
        .find(|i| i["id"] == "com.figma.mcp/mcp")
        .expect("figma item");
    assert_eq!(figma["brand"], "figma");
    assert_eq!(figma["official"], true);
    assert_eq!(figma["transport"], "http");
    assert_eq!(figma["requiresAuth"], false);
    let github = featured_items
        .iter()
        .find(|i| i["id"] == "io.github.github/github-mcp-server")
        .expect("github item");
    assert_eq!(github["brand"], "github");
    assert_eq!(github["requiresAuth"], true);

    // Cached skills catalog and built-in skills (including SSH & computer-use).
    let cat_skills = ov["skills"]["catalog"].as_array().unwrap();
    assert!(
        cat_skills
            .iter()
            .any(|s| s["id"] == "anthropics/skills:pdf")
    );
    let builtin_skills = ov["skills"]["builtin"].as_array().unwrap();
    assert!(builtin_skills.iter().any(|s| s["name"] == "kettu-ssh"));
    assert!(
        builtin_skills
            .iter()
            .any(|s| s["name"] == "kettu-computer-use")
    );
    let builtin_tools = ov["mcp"]["builtin"]["tools"].as_array().unwrap();
    assert!(builtin_tools.iter().any(|t| t["name"] == "ssh_exec"));
    assert!(
        builtin_tools
            .iter()
            .any(|t| t["name"] == "marketplace_publish")
    );

    // Real community-origin workflow projected as card; local-only NOT fabricated.
    let wf_cards = ov["community"]["items"].as_array().unwrap();
    assert_eq!(wf_cards.len(), 1);
    assert_eq!(wf_cards[0]["id"], "abcdefgh23");
    assert_eq!(wf_cards[0]["installedId"], "ship-feature");
    assert_eq!(wf_cards[0]["kind"], "workflow");
    assert_eq!(wf_cards[0]["handle"], "kettu");
    assert_eq!(wf_cards[0]["official"], true);
    assert_eq!(wf_cards[0]["version"], "1.2.0");
    assert_eq!(wf_cards[0]["stepsCount"], 3);

    // Installed MCP server status reflects tool diff counts and per-agent carry/tokens.
    let servers = ov["mcp"]["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0]["serverId"], "manual:srv-1");
    assert_eq!(servers[0]["toolsCount"], 2);
    assert_eq!(servers[0]["activeToolsCount"], 1);
    assert_eq!(servers[0]["pendingToolChanges"], 1);
    let agent_costs = servers[0]["agents"].as_array().unwrap();
    let claude = agent_costs
        .iter()
        .find(|a| a["agentId"] == "claude-code")
        .unwrap();
    let codex = agent_costs
        .iter()
        .find(|a| a["agentId"] == "codex")
        .unwrap();
    assert_eq!(claude["carry"], "names");
    assert_eq!(codex["carry"], "full");
    assert!(codex["tokens"].as_u64().unwrap() > claude["tokens"].as_u64().unwrap());

    // `discover` handles cached reads locally and rejects offline remote refreshes honestly.
    let disc_cat = service(
        profile,
        &raw,
        &json!({ "action": "discover", "source": "catalog", "mode": "cached" }),
    )
    .expect("discover cached catalog");
    assert_eq!(disc_cat["started"], false);
    assert_eq!(disc_cat["remote"]["catalog"], "ready");
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "discover", "source": "catalog", "mode": "refresh" })
        ),
        Err("request_failed")
    );
    let disc_all = service(
        profile,
        &raw,
        &json!({ "action": "discover", "source": "all", "mode": "cached" }),
    )
    .expect("discover all cached");
    assert_eq!(disc_all["started"], false);
    assert_eq!(disc_all["remote"]["catalog"], "ready");
    assert_eq!(disc_all["remote"]["skills"], "ready");
}

#[test]
fn builtin_skill_details_skills_state_and_builtin_mcp_edits() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    // Default built-in skill detail when `marketplace/kettu-skills` is not materialized yet.
    let top_builtin = service(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "builtin-skill", "id": "kettu-artifacts" }),
    )
    .expect("top builtin-skill detail");
    assert_eq!(top_builtin["missing"], false);
    assert_eq!(top_builtin["detail"]["kind"], "builtin-skill");
    assert_eq!(top_builtin["detail"]["name"], "kettu-artifacts");
    assert!(
        top_builtin["detail"]["markdownPreview"]
            .as_str()
            .unwrap()
            .contains("create_artifact")
    );

    // Disabled/unconfigured conditional built-in skill (`kettu-ssh` without ssh-servers.json) -> not_found.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({ "action": "detail", "kind": "builtin-skill", "id": "kettu-ssh" })
        ),
        Err("not_found")
    );

    // Materialized on-disk `marketplace/kettu-skills/<hash>/kettu-artifacts/SKILL.md` takes precedence.
    let mat_dir = profile
        .join("marketplace")
        .join("kettu-skills")
        .join("set-001")
        .join("kettu-artifacts");
    fs::create_dir_all(&mat_dir).unwrap();
    fs::write(
        mat_dir.join("SKILL.md"),
        "---\nname: kettu-artifacts\ndescription: Materialized disk guide.\n---\n\n# Disk Artifacts Guide\n",
    )
    .unwrap();
    fs::write(mat_dir.join("reference.md"), "Extra ref\n").unwrap();

    let ns_detail = service(
        profile,
        &raw,
        &json!({ "action": "skills.detail", "kind": "builtin", "id": "kettu-artifacts" }),
    )
    .expect("skills.detail builtin");
    assert_eq!(ns_detail["missing"], false);
    assert_eq!(ns_detail["sourceKind"], "builtin");
    assert_eq!(ns_detail["builtin"]["name"], "kettu-artifacts");
    assert!(
        ns_detail["markdown"]
            .as_str()
            .unwrap()
            .contains("Disk Artifacts Guide")
    );
    assert_eq!(ns_detail["filesTotalCount"], 2);

    let chunk = service(
        profile,
        &raw,
        &json!({
            "action": "skills.detailChunk",
            "kind": "builtin",
            "id": "kettu-artifacts",
            "markdownOffset": 0,
            "filesOffset": 1,
            "filesLimit": 5
        }),
    )
    .expect("skills.detailChunk builtin");
    assert_eq!(chunk["files"].as_array().unwrap().len(), 1);
    assert_eq!(chunk["hasMoreFiles"], false);

    // `skills.state` offline vs refresh=true (sets errors.catalog=true without fabricating remote sync).
    let st = service(profile, &raw, &json!({ "action": "skills.state" })).expect("skills.state");
    assert_eq!(st["action"], "skills.state");
    assert_eq!(st["installed"].as_array().unwrap().len(), 2);
    assert!(
        st["builtin"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "kettu-browser" && s["disabledByGroup"] == true)
    );
    let st_refresh = service(
        profile,
        &raw,
        &json!({ "action": "skills.state", "refresh": true }),
    )
    .expect("skills.state refresh returns local state with catalog error flag");
    assert_eq!(st_refresh["errors"]["catalog"], true);
    assert_eq!(st_refresh["installed"].as_array().unwrap().len(), 2);

    // `editBuiltin` operations: group, tool (locked refusal & single-tool convergence), preset.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({
                "action": "editBuiltin",
                "operation": "tool",
                "group": "sessions",
                "name": "read_kettu_guide",
                "enabled": false
            })
        ),
        Err("operation_restricted")
    );

    let (tool_off, next1) = service_with_raw(
        profile,
        &raw,
        &json!({
            "action": "editBuiltin",
            "operation": "tool",
            "group": "plan",
            "name": "set_plan",
            "enabled": false
        }),
    )
    .expect("disable sole tool in plan");
    assert_eq!(tool_off, json!({ "changed": true }));
    let raw1 = next1.unwrap();
    // Turning off the only tool in `plan` promotes `plan` into `disabledGroups`.
    assert!(
        raw1["mcp"]["kettu"]["disabledGroups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g == "plan")
    );

    let (preset_res, next2) = service_with_raw(
        profile,
        &raw1,
        &json!({ "action": "editBuiltin", "operation": "preset", "preset": "full" }),
    )
    .expect("preset full");
    assert_eq!(preset_res, json!({ "changed": true }));
    let raw2 = next2.unwrap();
    assert_eq!(raw2["mcp"]["kettu"]["disabledGroups"], json!([]));
    assert_eq!(raw2["mcp"]["kettu"]["disabledTools"], json!([]));

    let (grp_res, next3) = service_with_raw(
        profile,
        &raw2,
        &json!({ "action": "editBuiltin", "operation": "group", "group": "terminal", "enabled": false }),
    )
    .expect("disable terminal group");
    assert_eq!(grp_res, json!({ "changed": true }));
    assert_eq!(
        next3.unwrap()["mcp"]["kettu"]["disabledGroups"],
        json!(["terminal"])
    );

    // `builtinAgents` returns valid structure.
    let ba = service(profile, &raw2, &json!({ "action": "builtinAgents" })).expect("builtinAgents");
    assert_eq!(ba["action"], "builtinAgents");
    assert!(ba["agents"].is_array());
    assert!(ba["offAgents"].is_array());
}

#[test]
fn mcp_detail_servers_detail_and_fail_closed_boundaries() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let now = current_epoch_ms();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);
    seed_fresh_catalog_and_skills_caches(profile, now);

    // Clean accepted tools snapshot (no pending diff).
    write_json(
        &profile.join("state").join("mcp-tools.json"),
        &json!({
            "version": 1,
            "servers": {
                "manual:srv-1": {
                    "accepted": {
                        "list_items": {
                            "name": "list_items",
                            "description": "Lists items cleanly.",
                            "inputSchema": { "type": "object" }
                        }
                    },
                    "latest": {
                        "list_items": {
                            "name": "list_items",
                            "description": "Lists items cleanly.",
                            "inputSchema": { "type": "object" }
                        }
                    },
                    "updatedAt": now - 1_000
                }
            }
        }),
    );

    let dt = time::OffsetDateTime::from_unix_timestamp(now / 1_000).unwrap();
    let day = format!(
        "{:04}-{:02}-{:02}.jsonl",
        dt.year(),
        dt.month() as u8,
        dt.day()
    );
    let calls_dir = profile.join("state").join("mcp-calls");
    fs::create_dir_all(&calls_dir).unwrap();
    fs::write(
        calls_dir.join(day),
        format!(
            "{}\n",
            json!({
                "at": now - 4_000,
                "serverId": "manual:srv-1",
                "sessionId": "s1",
                "agentId": "claude-code",
                "tool": "list_items",
                "ms": 20,
                "bytes": 120,
                "result": "ok"
            })
        ),
    )
    .unwrap();

    // Top-level `detail(kind="mcp")` for clean installed server and missing server.
    let top_mcp = service(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "mcp", "id": "manual:srv-1" }),
    )
    .expect("top mcp detail");
    assert_eq!(top_mcp["missing"], false);
    assert_eq!(top_mcp["detail"]["status"]["toolsCount"], 1);
    assert_eq!(top_mcp["detail"]["tools"].as_array().unwrap().len(), 1);

    let missing_mcp = service(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "mcp", "id": "manual:unknown" }),
    )
    .expect("missing mcp detail");
    assert_eq!(missing_mcp["missing"], true);
    assert_eq!(missing_mcp["detail"], Value::Null);

    // `servers.detail` for cached catalog server (Figma) and clean installed server.
    let cat_srv = service(
        profile,
        &raw,
        &json!({ "action": "servers.detail", "serverId": "com.figma.mcp/mcp" }),
    )
    .expect("servers.detail catalog");
    assert_eq!(cat_srv["kind"], "catalog");
    assert_eq!(cat_srv["official"], true);
    assert_eq!(cat_srv["brand"], "figma");
    assert_eq!(cat_srv["spec"]["url"], "http://127.0.0.1:3845/mcp");

    let inst_srv = service(
        profile,
        &raw,
        &json!({ "action": "servers.detail", "serverId": "manual:srv-1" }),
    )
    .expect("servers.detail installed");
    assert_eq!(inst_srv["kind"], "installed");
    assert_eq!(inst_srv["spec"]["commandLine"], "npx -y demo");
    assert_eq!(inst_srv["status"]["lastUsedAgentId"], "claude-code");
    assert_eq!(inst_srv["status"]["lastUsedAt"], now - 4_000);

    // Refreshing cached server and missing kettu server return clean local detail shapes.
    let refreshed_cat = service(
        profile,
        &raw,
        &json!({ "action": "servers.detail", "serverId": "com.figma.mcp/mcp", "refreshCatalog": true }),
    )
    .expect("servers.detail cached fallback on refresh");
    assert_eq!(refreshed_cat["kind"], "catalog");

    let missing_kettu = service(
        profile,
        &raw,
        &json!({ "action": "servers.detail", "serverId": "kettu:abcdefgh23" }),
    )
    .expect("missing kettu server detail");
    assert_eq!(missing_kettu["kind"], "missing");

    // Pending tool diff stages a real one-shot review handle and can be accepted locally!
    write_json(
        &profile.join("state").join("mcp-tools.json"),
        &json!({
            "version": 1,
            "servers": {
                "manual:srv-1": {
                    "accepted": {},
                    "latest": {
                        "new_tool": {
                            "name": "new_tool",
                            "description": "Added tool.",
                            "inputSchema": { "type": "object" }
                        }
                    },
                    "updatedAt": now
                }
            }
        }),
    );
    let top_diff = service(
        profile,
        &raw,
        &json!({ "action": "detail", "kind": "mcp", "id": "manual:srv-1" }),
    )
    .expect("top mcp detail with pending diff");
    let mcp_handle = top_diff["detail"]["diffReviewHandle"]
        .as_str()
        .expect("mcpdiff handle");
    assert!(mcp_handle.starts_with("mcpdiff_"));
    assert_eq!(top_diff["detail"]["addedTools"], json!(["new_tool"]));

    let srv_diff = service(
        profile,
        &raw,
        &json!({ "action": "servers.detail", "serverId": "manual:srv-1" }),
    )
    .expect("servers.detail with pending diff");
    let srv_handle = srv_diff["toolChanges"]["diffReviewHandle"]
        .as_str()
        .expect("srvdiff handle");
    assert!(srv_handle.starts_with("srvdiff_"));

    let accepted = service(
        profile,
        &raw,
        &json!({
            "action": "servers.acceptTools",
            "serverId": "manual:srv-1",
            "handle": srv_handle,
            "names": ["new_tool"],
            "confirm": true
        }),
    )
    .expect("servers.acceptTools");
    assert_eq!(accepted["status"]["pendingToolChanges"], 0);
    // Consumed one-shot handle cannot be reused.
    assert_eq!(
        service(
            profile,
            &raw,
            &json!({
                "action": "servers.acceptTools",
                "serverId": "manual:srv-1",
                "handle": srv_handle,
                "names": ["new_tool"],
                "confirm": true
            })
        ),
        Err("not_found")
    );

    // Valid v3 `market-keys.json` reports real OAuth connection state in `overview`.
    let oauth_raw = json!({
        "version": 1,
        "cloud": { "enabled": false, "marketplaceCatalog": false },
        "marketplace": {
            "skills": [],
            "mcp": [
                {
                    "id": "io.github.github/github-mcp-server",
                    "name": "github",
                    "title": "GitHub",
                    "source": "registry",
                    "version": "1.0.0",
                    "spec": {
                        "type": "http",
                        "transport": "streamable-http",
                        "url": "https://api.githubcopilot.com/mcp/",
                        "headers": [],
                        "oauth": { "flow": "device" }
                    },
                    "agents": "all",
                    "on": true
                }
            ]
        }
    });
    write_json(&profile.join("settings.json"), &oauth_raw);
    write_json(
        &profile.join("market-keys.json"),
        &json!({
            "version": 3,
            "encrypted": false,
            "contents": {
                "values": {},
                "oauth": { "io.github.github/github-mcp-server": json!({
                    "v": 1, "kind": "device", "savedAt": 1, "url": "https://api.githubcopilot.com/mcp/",
                    "tokens": {"access":"test-access","type":"Bearer"}
                }).to_string() },
                "agentEnv": {}
            }
        }),
    );
    let oauth_ov = service(profile, &oauth_raw, &json!({ "action": "overview" }))
        .expect("overview reads market-keys oauth state");
    assert_eq!(
        oauth_ov["mcp"]["servers"][0]["connectionState"],
        "connected"
    );
    assert_eq!(oauth_ov["mcp"]["servers"][0]["runState"], "idle");

    // Local search and unsupported namespace checks.
    let searched = service(
        profile,
        &raw,
        &json!({ "action": "search", "query": "figma" }),
    )
    .expect("local catalog search");
    assert_eq!(searched["action"], "search");
    assert!(
        searched["mcp"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "com.figma.mcp/mcp")
    );
    assert_eq!(
        service(profile, &raw, &json!({ "action": "nativeext.state" })),
        Err("invalid_request")
    );
    assert_eq!(
        service(profile, &raw, &json!({ "action": "nativeext.overview" })),
        Err("unsupported_op")
    );
    assert_eq!(
        service(profile, &raw, &json!({ "action": "computers.list" })),
        Err("unsupported_op")
    );
    assert_eq!(
        service(profile, &raw, &json!({ "action": "publish.list" })),
        Err("unsupported_op")
    );
}

#[test]
fn local_mcp_mutations_manual_import_and_local_skill_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    fs::create_dir_all(&profile).unwrap();
    let raw = sample_settings();
    write_json(&profile.join("settings.json"), &raw);

    // 1. Server mutations: setOn, setAgents, setToolOff, setRun, setTerminal, setEndpoint.
    let (res_on, raw1) = service_with_raw(
        &profile,
        &raw,
        &json!({ "action": "servers.setOn", "serverId": "manual:srv-1", "on": false }),
    )
    .expect("servers.setOn");
    assert_eq!(res_on["installed"]["on"], false);
    let raw1 = raw1.unwrap();

    let (res_run, raw2) = service_with_raw(
        &profile,
        &raw1,
        &json!({
            "action": "servers.setRun",
            "serverId": "manual:srv-1",
            "mode": "folder",
            "idleMinutes": 30,
            "startSeconds": 45
        }),
    )
    .expect("servers.setRun");
    assert_eq!(res_run["installed"]["run"]["mode"], "folder");
    assert_eq!(res_run["installed"]["run"]["idleMinutes"], 30);
    let raw2 = raw2.unwrap();

    let (res_ep, raw3) = service_with_raw(
        &profile,
        &raw2,
        &json!({
            "action": "servers.setEndpoint",
            "serverId": "manual:srv-1",
            "commandLine": "npx -y @example/mcp-server --port 9000"
        }),
    )
    .expect("servers.setEndpoint");
    assert_eq!(
        res_ep["spec"]["commandLine"],
        "npx -y @example/mcp-server --port 9000"
    );
    let raw3 = raw3.unwrap();

    // 2. Manual MCP paste preview -> addMcp -> manualMcp -> manageMcp(disable).
    let preview = service(
        &profile,
        &raw3,
        &json!({
            "action": "previewMcp",
            "text": "{\"mcpServers\":{\"local-docs\":{\"url\":\"https://docs.example.test/mcp\"}}}"
        }),
    )
    .expect("previewMcp");
    assert_eq!(preview["mode"], "preview");
    let handle = preview["rows"][0]["handle"].as_str().unwrap().to_owned();
    let (added, raw4) = service_with_raw(
        &profile,
        &raw3,
        &json!({ "action": "addMcp", "handle": handle, "confirmed": true }),
    )
    .expect("addMcp");
    assert_eq!(added["mode"], "installed");
    let raw4 = raw4.unwrap();

    let manual = service(&profile, &raw4, &json!({ "action": "manualMcp" })).expect("manualMcp");
    let docs_handle = manual["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "local-docs")
        .unwrap()["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let (managed, raw5) = service_with_raw(
        &profile,
        &raw4,
        &json!({
            "action": "manageMcp",
            "handle": docs_handle,
            "operation": "disable",
            "confirmed": true
        }),
    )
    .expect("manageMcp disable");
    assert_eq!(managed["rows"][0]["on"], false);
    let raw5 = raw5.unwrap();

    // 3. Local skill inspect -> installLocal -> localSources -> syncLocal -> uninstall -> undoUninstall.
    let local_skill_src = tmp.path().join("my-skill");
    fs::create_dir_all(&local_skill_src).unwrap();
    fs::write(
        local_skill_src.join("SKILL.md"),
        "---\nname: my-skill\ndescription: Initial local skill\n---\n\n# My Skill\n",
    )
    .unwrap();
    let src_str = local_skill_src.to_string_lossy().into_owned();

    let inspected = service(
        &profile,
        &raw5,
        &json!({ "action": "skills.inspectLocal", "path": &src_str }),
    )
    .expect("skills.inspectLocal");
    assert_eq!(inspected["items"][0]["name"], "my-skill");
    assert_eq!(inspected["items"][0]["valid"], true);

    let (inst_skill, raw6) = service_with_raw(
        &profile,
        &raw5,
        &json!({
            "action": "skills.installLocal",
            "folders": [&src_str],
            "agents": "all",
            "confirm": true
        }),
    )
    .expect("skills.installLocal");
    assert_eq!(inst_skill["installed"][0]["id"], "local:my-skill");
    let raw6 = raw6.unwrap();

    let src_same = service(
        &profile,
        &raw6,
        &json!({ "action": "skills.localSources", "skillIds": ["local:my-skill"] }),
    )
    .expect("skills.localSources same");
    assert_eq!(src_same["sources"]["local:my-skill"]["state"], "same");

    // Modify local source and sync back into managed store.
    fs::write(
        local_skill_src.join("SKILL.md"),
        "---\nname: my-skill\ndescription: Updated local skill\n---\n\n# My Skill v2\n",
    )
    .unwrap();
    let src_changed = service(
        &profile,
        &raw6,
        &json!({ "action": "skills.localSources", "skillIds": ["local:my-skill"] }),
    )
    .expect("skills.localSources changed");
    assert_eq!(src_changed["sources"]["local:my-skill"]["state"], "changed");

    let (synced, raw7) = service_with_raw(
        &profile,
        &raw6,
        &json!({ "action": "skills.syncLocal", "items": [{ "id": "local:my-skill" }] }),
    )
    .expect("skills.syncLocal");
    assert_eq!(synced["syncedIds"], json!(["local:my-skill"]));
    let raw7 = raw7.unwrap();

    // Uninstall + undoUninstall round-trip.
    let (uninst, raw8) = service_with_raw(
        &profile,
        &raw7,
        &json!({ "action": "skills.uninstall", "skillId": "local:my-skill", "confirm": true }),
    )
    .expect("skills.uninstall");
    let undo_token = uninst["undoToken"].as_str().unwrap().to_owned();
    assert!(undo_token.starts_with("skillundo_"));
    let raw8 = raw8.unwrap();

    let (undone, _raw9) = service_with_raw(
        &profile,
        &raw8,
        &json!({ "action": "skills.undoUninstall", "undoToken": undo_token }),
    )
    .expect("skills.undoUninstall");
    assert_eq!(undone["skillId"], "local:my-skill");
    assert_eq!(undone["skill"]["description"], "Updated local skill");
}
