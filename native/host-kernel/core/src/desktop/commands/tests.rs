use super::*;

use std::fs;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SECRET: &str = "secret-command-canary-9182";

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn write_json(path: &Path, value: &Value) {
    write_file(path, &serde_json::to_string_pretty(value).unwrap());
}

fn kept_skill_folder(id: &str, copy: Option<&str>) -> String {
    let lower = id.to_ascii_lowercase();
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let clipped = &trimmed[..trimmed.len().min(48)];
    let digest = Sha256::digest(id.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    match copy {
        Some(c) => format!("{clipped}-{hex}-{c}"),
        None => format!("{clipped}-{hex}"),
    }
}

fn seed_threads_db(profile: &Path, rows: &[(&str, &str, &str, Value)]) {
    let db_path = profile.join("state").join("threads.db");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 20;
         CREATE TABLE threads (
           session_id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json TEXT NOT NULL,
           next_pos INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );",
    )
    .unwrap();
    for (sid, agent_id, acp_id, session_json) in rows {
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, 100)",
            rusqlite::params![sid, agent_id, acp_id, session_json.to_string()],
        )
        .unwrap();
    }
}

fn assert_no_leak(value: &Value, forbidden: &[&str]) {
    let text = value.to_string();
    for needle in forbidden {
        assert!(
            !text.contains(needle),
            "wire payload leaked forbidden text {needle:?}: {text}"
        );
    }
}

#[test]
fn validates_wire_requests_and_rejects_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let raw = json!({});
    let empty_prepared = json!({});

    assert_eq!(
        service(tmp.path(), &raw, &json!("bad"), None, &empty_prepared, &[]),
        Err("invalid_request")
    );
    assert_eq!(
        service(tmp.path(), &raw, &json!({}), None, &empty_prepared, &[]),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "runCommand"}),
            None,
            &empty_prepared,
            &[]
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "list", "extra": true}),
            None,
            &empty_prepared,
            &[]
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "list", "commandsHandle": ""}),
            None,
            &empty_prepared,
            &[]
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "list", "commandsHandle": "bad/handle"}),
            None,
            &empty_prepared,
            &[]
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "list", "commandsHandle": "handle-1"}),
            Some("sess-1"),
            &empty_prepared,
            &[]
        ),
        Err("conflict")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({"action": "list", "commandsHandle": "stale-handle"}),
            None,
            &empty_prepared,
            &[]
        ),
        Err("conflict")
    );
}

#[test]
fn fresh_draft_reads_user_commands_metadata_and_parameter_hints() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let commands_dir = profile.join("marketplace").join("commands");

    write_file(
        &commands_dir.join("review.md"),
        r#"---
description: Review changed files
arguments:
  - name: target
    help: Path to review
  - name: focus
    help: Area to check
    required: false
skills: [code-review]
mcp:
  - github
---
Review {{target}} focusing on {{focus}}.
"#,
    );
    write_file(
        &commands_dir.join("audit.md"),
        r#"---
description: >
  Multi-line
  audit prompt
---
Run security checklist.
"#,
    );
    // Invalid files that must be skipped like src/agent-host/commands/service.ts:
    write_file(&commands_dir.join(".hidden.md"), "Hidden prompt\n");
    write_file(
        &commands_dir.join("empty-body.md"),
        "---\ndescription: Empty\n---\n   \n",
    );
    write_file(
        &commands_dir.join("bad-desc.md"),
        "---\ndescription: 123\n---\nBody\n",
    );
    write_file(
        &commands_dir.join("bad-arg.md"),
        "---\narguments:\n  - name: arguments\n---\nBody\n",
    );
    write_file(&commands_dir.join("notes.txt"), "Not markdown\n");

    let reply = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        None,
        &json!({}),
        &[],
    )
    .unwrap();

    assert_eq!(reply["action"], "list");
    assert_eq!(reply["sessionBound"], false);
    assert_eq!(reply["agentId"], Value::Null);
    assert_eq!(reply["agentName"], Value::Null);
    assert_eq!(reply["agentState"], "draft");
    assert!(reply.get("agentError").is_none());

    let commands = reply["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 2);
    assert_eq!(
        commands[0],
        json!({
            "name": "audit",
            "description": "Multi-line audit prompt",
            "kind": "command",
            "sourceKind": "user",
        })
    );
    assert_eq!(
        commands[1],
        json!({
            "name": "review",
            "description": "Review changed files",
            "inputHint": "<target> [focus]",
            "kind": "command",
            "sourceKind": "user",
        })
    );
    assert_no_leak(&reply, &[profile.to_str().unwrap(), "marketplace/commands"]);
}

#[test]
fn yaml_anchors_aliases_tags_directives_and_merges_parse_locally() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let dir = profile.join("marketplace/commands");

    write_file(
        &dir.join("anchored.md"),
        "---\n%YAML 1.2\nbase: &base\n  description: &d anchored text\n<<: *base\n---\nBody\n",
    );
    write_file(
        &dir.join("tagged.md"),
        "---\ndescription: !!str 12345\n---\nBody\n",
    );
    write_file(
        &dir.join("multiline-quote.md"),
        "---\ndescription: \"Line one\n  line two\"\n---\nBody\n",
    );

    let reply = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        None,
        &json!({}),
        &[],
    )
    .unwrap();
    let summary: Vec<(&str, &str)> = reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap(),
                c["description"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("anchored", "anchored text"),
            ("multiline-quote", "Line one line two"),
            ("tagged", "12345"),
        ]
    );
}

#[test]
fn prepared_session_reuses_cached_commands_merges_project_and_user_skills_and_qualifies_clashes() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();
    let project_key = wire::path_key(&project, cache::HOST_IS_WINDOWS).unwrap();

    // User command colliding with agent command `review` plus a non-colliding command `deploy`.
    write_file(
        &profile.join("marketplace/commands/review.md"),
        "---\ndescription: My custom review\narguments:\n  - name: files\n    required: false\n---\nCheck {{files}}\n",
    );
    write_file(
        &profile.join("marketplace/commands/deploy.md"),
        "---\ndescription: Deploy release\n---\nDeploy now\n",
    );

    // Cached agent commands in state/agent-options.json (including /btw, plugin origin, and kettu tool skill to strip).
    let mut by_folder = Map::new();
    by_folder.insert(
        project_key,
        json!([
            {"name": "compact", "description": "Compact folder context"},
            {"name": "review", "description": "Agent native review", "inputHint": "<scope>", "extra": SECRET},
            {"name": "btw", "description": "Omit on draft"}
        ]),
    );
    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "claude-code~work": {
                    "latest": [
                        {"name": "compact", "description": "Compact context"},
                        {"name": "btw", "description": "Side question"},
                        {"name": "legacy-plugin", "description": "Removed", "source": {"kind": "plugin"}},
                        {"name": "stale-kettu", "description": "Strip me", "kind": "skill", "source": {"kind": "kettu"}}
                    ],
                    "byFolder": Value::Object(by_folder)
                }
            }
        }),
    );

    // Authorized project-own skill under .claude/skills/ plus a non-user-invocable skill.
    write_file(
        &project.join(".claude/skills/security-audit/SKILL.md"),
        "---\nname: security-audit\ndescription: Run repo security checks\n---\n# Security\n",
    );
    write_file(
        &project.join(".claude/skills/internal-only/SKILL.md"),
        "---\nname: internal-only\ndescription: Hidden\nuser-invocable: false\n---\n# Internal\n",
    );

    // Enabled on-disk user/marketplace skill plus a disabled one and a plugin-source one.
    let skill_id = "anthropics/skills:pdf";
    let folder = kept_skill_folder(skill_id, None);
    write_file(
        &profile
            .join("marketplace/skills")
            .join(&folder)
            .join("pdf/SKILL.md"),
        "---\nname: pdf\ndescription: Read PDF files\n---\n# PDF\n",
    );
    let raw = json!({
        "skills": [
            {
                "id": skill_id,
                "name": "pdf",
                "description": "Read PDF files",
                "source": "catalog",
                "on": true,
                "agents": "all"
            },
            {
                "id": "local:off",
                "name": "disabled-skill",
                "description": "Off",
                "source": "local",
                "on": false,
                "agents": "all"
            },
            {
                "id": "plugin:old",
                "name": "removed-plugin-skill",
                "description": "Old plugin",
                "source": "plugin",
                "on": true,
                "agents": "all"
            }
        ]
    });

    let prepared = json!({
        "prepared": {
            "preparedHandle": "prep-handle-1",
            "commandsHandle": "cmd-handle-1",
            "sessionId": "prep-sess-1",
            "agentId": "claude-code~work",
            "projectPath": project_str,
            "parentId": Value::Null,
            "openedAt": 12345,
        }
    });
    let projects = vec![(project_str.clone(), "proj-handle-1".to_owned())];

    let reply = service(
        &profile,
        &raw,
        &json!({"action": "list", "commandsHandle": "cmd-handle-1"}),
        None,
        &prepared,
        &projects,
    )
    .unwrap();

    assert_no_leak(
        &reply,
        &[SECRET, &project_str, "prep-sess-1", "prep-handle-1"],
    );
    assert_eq!(reply["sessionBound"], false);
    assert_eq!(reply["agentId"], "claude-code~work");
    assert_eq!(reply["agentName"], "Claude Code \u{00b7} work");
    assert_eq!(reply["agentState"], "loaded");

    let items: Vec<(&str, &str, &str, Option<&str>)> = reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap(),
                c["kind"].as_str().unwrap(),
                c["sourceKind"].as_str().unwrap(),
                c.get("sourceLabel").and_then(Value::as_str),
            )
        })
        .collect();
    assert_eq!(
        items,
        vec![
            ("deploy", "command", "user", None),
            ("user:review", "command", "user", None),
            (
                "compact",
                "command",
                "agent",
                Some("Claude Code \u{00b7} work")
            ),
            (
                "review",
                "command",
                "agent",
                Some("Claude Code \u{00b7} work")
            ),
            (
                "security-audit",
                "skill",
                "agent",
                Some("Claude Code \u{00b7} work")
            ),
            ("pdf", "skill", "agent", Some("Claude Code \u{00b7} work")),
        ]
    );
    assert_eq!(reply["commands"][1]["inputHint"], "[files]");
    assert_eq!(reply["commands"][3]["inputHint"], "<scope>");

    // Passing preparedHandle instead of commandsHandle must conflict.
    assert_eq!(
        service(
            &profile,
            &raw,
            &json!({"action": "list", "commandsHandle": "prep-handle-1"}),
            None,
            &prepared,
            &projects,
        ),
        Err("conflict")
    );
}

#[test]
fn codex_prepared_session_prefixes_project_and_marketplace_skills_with_dollar() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();

    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "codex": {
                    "latest": [
                        {"name": "plan", "description": "Make a plan", "inputHint": "<goal>"}
                    ]
                }
            }
        }),
    );
    write_file(
        &project.join(".agents/skills/triage/SKILL.md"),
        "---\nname: triage\ndescription: Triage bugs\n---\n# Triage\n",
    );
    let skill_id = "openai/skills:docs";
    let folder = kept_skill_folder(skill_id, None);
    write_file(
        &profile
            .join("marketplace/skills")
            .join(&folder)
            .join("docs/SKILL.md"),
        "---\nname: docs\ndescription: Write docs\n---\n# Docs\n",
    );

    let raw = json!({
        "skills": [{
            "id": skill_id,
            "name": "docs",
            "description": "Write docs",
            "source": "catalog",
            "on": true,
            "agents": ["codex"],
            "projects": {"mode": "only", "paths": [&project_str]}
        }]
    });
    let prepared = json!({
        "prepared": {
            "commandsHandle": "codex-h1",
            "agentId": "codex",
            "projectPath": &project_str,
        }
    });
    let reply = service(
        &profile,
        &raw,
        &json!({"action": "list", "commandsHandle": "codex-h1"}),
        None,
        &prepared,
        &[(project_str.clone(), "p1".to_owned())],
    )
    .unwrap();

    let names: Vec<&str> = reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["plan", "$triage", "$docs"]);
    assert_eq!(reply["commands"][1]["kind"], "skill");
    assert_eq!(reply["commands"][2]["kind"], "skill");
}

#[test]
fn tool_route_agent_honors_kettu_mcp_off_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    fs::create_dir_all(&profile).unwrap();

    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "deepseek": {
                    "latest": [
                        {"name": "compact", "description": "Compact conversation"}
                    ]
                }
            }
        }),
    );
    let skill_id = "local:check";
    let folder = kept_skill_folder(skill_id, None);
    write_file(
        &profile
            .join("marketplace/skills")
            .join(&folder)
            .join("check/SKILL.md"),
        "---\nname: check\ndescription: Run check\n---\n# Check\n",
    );

    let prepared = json!({
        "prepared": {
            "commandsHandle": "dsh-h1",
            "agentId": "deepseek",
            "projectPath": Value::Null,
        }
    });

    let raw_on = json!({
        "skills": [{
            "id": skill_id,
            "name": "check",
            "description": "Run check",
            "source": "local",
            "on": true,
            "agents": "all"
        }]
    });
    let reply_on = service(
        &profile,
        &raw_on,
        &json!({"action": "list", "commandsHandle": "dsh-h1"}),
        None,
        &prepared,
        &[],
    )
    .unwrap();
    assert_eq!(reply_on["agentName"], "DeepSeek");
    let names_on: Vec<&str> = reply_on["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names_on, vec!["compact", "check"]);

    let raw_off = json!({
        "mcp": {"kettu": {"off": ["deepseek"]}},
        "skills": raw_on["skills"]
    });
    let reply_off = service(
        &profile,
        &raw_off,
        &json!({"action": "list", "commandsHandle": "dsh-h1"}),
        None,
        &prepared,
        &[],
    )
    .unwrap();
    let names_off: Vec<&str> = reply_off["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names_off, vec!["compact"]);
}

#[test]
fn prepared_session_uses_catalog_fallback_enforces_project_auth_and_respects_skipped_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();
    let project_key = wire::path_key(&project, cache::HOST_IS_WINDOWS).unwrap();

    write_file(
        &project.join(".claude/skills/repo-skill/SKILL.md"),
        "---\nname: repo-skill\ndescription: Project skill\n---\n# Skill\n",
    );

    let prepared = json!({
        "prepared": {
            "commandsHandle": "h1",
            "agentId": "claude-code",
            "projectPath": &project_str,
        }
    });
    let projects = vec![(project_str.clone(), "p1".to_owned())];

    // 1. No agent-options.json cache -> serves project skills for claude-code without error.
    let uncached = service(
        &profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "h1"}),
        None,
        &prepared,
        &projects,
    )
    .unwrap();
    assert_eq!(uncached["agentState"], "loaded");
    assert_eq!(uncached["commands"][0]["name"], "repo-skill");

    // 1b. Codex without cache falls back to its built-in catalog commands.
    let codex_prepared = json!({
        "prepared": {
            "commandsHandle": "h-codex",
            "agentId": "codex",
            "projectPath": Value::Null,
        }
    });
    let codex_uncached = service(
        &profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "h-codex"}),
        None,
        &codex_prepared,
        &[],
    )
    .unwrap();
    let codex_names: Vec<&str> = codex_uncached["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(codex_names.contains(&"plan"));
    assert!(codex_names.contains(&"compact"));
    assert!(codex_names.contains(&"review"));

    let mut by_folder = Map::new();
    by_folder.insert(
        project_key.clone(),
        json!([{"name": "folder-only", "description": "Folder command"}]),
    );
    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "claude-code": {
                    "latest": [{"name": "compact", "description": "Compact"}],
                    "byFolder": Value::Object(by_folder)
                }
            }
        }),
    );

    // 2. Unauthorized project path -> operation_restricted before scanning project dir.
    assert_eq!(
        service(
            &profile,
            &json!({}),
            &json!({"action": "list", "commandsHandle": "h1"}),
            None,
            &prepared,
            &[],
        ),
        Err("operation_restricted")
    );

    // 3. Skipped project hooks gate -> omits byFolder and project skills, keeps global latest.
    let mut skipped_folders = Map::new();
    skipped_folders.insert(
        project_key,
        json!({
            "claude-code": {"decision": "skip", "digest": "abc"}
        }),
    );
    write_json(
        &profile.join("state/project-hooks.json"),
        &json!({
            "version": 2,
            "folders": Value::Object(skipped_folders)
        }),
    );
    let skipped = service(
        &profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "h1"}),
        None,
        &prepared,
        &projects,
    )
    .unwrap();
    let skipped_names: Vec<&str> = skipped["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(skipped_names, vec!["compact"]);

    // 4. fake-agent prepared session is restricted.
    let fake_prepared = json!({
        "prepared": {
            "commandsHandle": "h-fake",
            "agentId": "fake-agent",
            "projectPath": Value::Null,
        }
    });
    assert_eq!(
        service(
            &profile,
            &json!({}),
            &json!({"action": "list", "commandsHandle": "h-fake"}),
            None,
            &fake_prepared,
            &[],
        ),
        Err("operation_restricted")
    );
}

#[test]
fn bound_sessions_handle_archived_stored_unstarted_and_running_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();

    write_file(
        &profile.join("marketplace/commands/help.md"),
        "---\ndescription: Show help\n---\nHelp text\n",
    );
    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "sess-archived",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-1",
                    "projectPath": "/repo",
                    "archivedAt": 1700000000000i64
                },
                {
                    "id": "sess-stored",
                    "agentId": "codex",
                    "acpSessionId": "acp-2",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                },
                {
                    "id": "sess-local-new",
                    "agentId": "claude-code",
                    "acpSessionId": "",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                },
                {
                    "id": "sess-fake",
                    "agentId": "fake-agent",
                    "acpSessionId": "acp-fake",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                }
            ]
        }),
    );

    seed_threads_db(
        profile,
        &[(
            "sess-stored",
            "codex",
            "acp-2",
            json!({
                "title": "Stored",
                "config": [],
                "commands": [
                    {"name": "help", "description": "Codex help"},
                    {"name": "plan", "description": "Plan work", "kind": "command"},
                    {"name": "$audit", "description": "Run audit", "kind": "skill"}
                ]
            }),
        )],
    );

    // 1. Archived session returns agentState="archived" with user commands only.
    let archived = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-archived"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(archived["sessionBound"], true);
    assert_eq!(archived["agentId"], "claude-code");
    assert_eq!(archived["agentName"], "Claude Code");
    assert_eq!(archived["agentState"], "archived");
    assert_eq!(archived["commands"].as_array().unwrap().len(), 1);
    assert_eq!(archived["commands"][0]["name"], "help");

    // 2. Stored cold session reads persisted commands from threads.db and qualifies collisions.
    let stored = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-stored"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(stored["sessionBound"], true);
    assert_eq!(stored["agentId"], "codex");
    assert_eq!(stored["agentState"], "loaded");
    let stored_names: Vec<&str> = stored["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(stored_names, vec!["user:help", "help", "plan", "$audit"]);
    assert_eq!(stored["commands"][3]["kind"], "skill");

    // 3. Unstarted local session with empty acpSessionId and no threads row returns empty agent list.
    let local_new = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-local-new"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(local_new["agentState"], "loaded");
    assert_eq!(local_new["commands"].as_array().unwrap().len(), 1);

    // 4. fake-agent bound session is restricted.
    assert_eq!(
        service(
            profile,
            &json!({}),
            &json!({"action": "list"}),
            Some("sess-fake"),
            &json!({}),
            &[],
        ),
        Err("operation_restricted")
    );

    // 5. Active running session in running-sessions.json reports session_busy with user commands.
    write_json(
        &profile.join("state/running-sessions.json"),
        &json!({"version": 1, "sessions": ["sess-stored"]}),
    );
    let busy = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-stored"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(busy["agentState"], "failed");
    assert_eq!(busy["agentError"], "session_busy");
    assert_eq!(busy["commands"].as_array().unwrap().len(), 1);
    assert_eq!(busy["commands"][0]["name"], "help");
}

#[test]
fn explicit_prepared_commands_and_failure_marker_match_live_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    write_file(
        &profile.join("marketplace/commands/help.md"),
        "---\ndescription: User help\n---\nHelp\n",
    );

    let failed_holder = json!({
        "prepared": {
            "commandsHandle": "h-fail",
            "agentId": "codex",
            "commands": Value::Null,
        }
    });
    let failed = service(
        profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "h-fail"}),
        None,
        &failed_holder,
        &[],
    )
    .unwrap();
    assert_eq!(failed["sessionBound"], false);
    assert_eq!(failed["agentId"], "codex");
    assert_eq!(failed["agentState"], "failed");
    assert_eq!(failed["agentError"], "snapshot_failed");
    assert_eq!(failed["commands"].as_array().unwrap().len(), 1);

    let loaded_holder = json!({
        "prepared": {
            "commandsHandle": "h-ok",
            "agentId": "codex",
            "commands": [
                {"name": "review", "description": "Review", "kind": "skill"},
                {"name": "btw", "description": "Skip on draft"},
                {"name": "bad/name", "description": "Skip invalid"}
            ],
        }
    });
    let loaded = service(
        profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "h-ok"}),
        None,
        &loaded_holder,
        &[],
    )
    .unwrap();
    assert_eq!(loaded["agentState"], "loaded");
    let names: Vec<&str> = loaded["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["help", "review"]);
}

#[test]
fn prepared_child_session_inherits_authorized_parent_project_for_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [{
                "id": "parent-1",
                "agentId": "claude-code",
                "acpSessionId": "acp-p1",
                "projectPath": &project_str,
                "archivedAt": Value::Null
            }]
        }),
    );
    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "claude-code": {
                    "latest": [{"name": "compact", "description": "Compact"}]
                }
            }
        }),
    );
    write_file(
        &project.join(".claude/skills/child-skill/SKILL.md"),
        "---\nname: child-skill\ndescription: Inherited repo skill\n---\n# Skill\n",
    );

    let prepared = json!({
        "prepared": {
            "commandsHandle": "child-h1",
            "agentId": "claude-code",
            "projectPath": Value::Null,
            "parentId": "parent-1",
        }
    });

    // Without parent's project in authorized `projects`, rejects with operation_restricted.
    assert_eq!(
        service(
            &profile,
            &json!({}),
            &json!({"action": "list", "commandsHandle": "child-h1"}),
            None,
            &prepared,
            &[],
        ),
        Err("operation_restricted")
    );

    // With parent's project authorized, inherits project skills cleanly.
    let reply = service(
        &profile,
        &json!({}),
        &json!({"action": "list", "commandsHandle": "child-h1"}),
        None,
        &prepared,
        &[(project_str, "p1".to_owned())],
    )
    .unwrap();
    let names: Vec<&str> = reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["compact", "child-skill"]);
}

#[test]
fn user_commands_parse_real_yaml_blocks_nested_args_and_skip_invalid_files_locally() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let dir = profile.join("marketplace").join("commands");

    // 1. Folded block description with blank lines, deeper indent, and tab after indent,
    //    plus same-indent nested argument list and multiline flow skills.
    write_file(
        &dir.join("folded.md"),
        concat!(
            "---\n",
            "description: >-\n",
            "  First paragraph\n",
            "\n",
            "  Second paragraph\n",
            "    with indented line\n",
            "  \tand tabbed content\n",
            "arguments:\n",
            "- name: target\n",
            "  help: >\n",
            "    Path to inspect\n",
            "    recursively\n",
            "- name: mode\n",
            "  required: false\n",
            "skills: [\n",
            "  code-review, # inline comment\n",
            "  security-audit\n",
            "]\n",
            "---\n",
            "Inspect {{target}} in {{mode}}.\n",
        ),
    );

    // 2. Literal block description, `...` fence, BOM, and CRLF.
    write_file(
        &dir.join("literal.md"),
        concat!(
            "\u{feff}---\r\n",
            "description: |\r\n",
            "  Line one\r\n",
            "  Line two\r\n",
            "arguments:\r\n",
            "  -\r\n",
            "    name: file\r\n",
            "    required: true\r\n",
            "...\r\n",
            "Check {{file}}.\r\n",
        ),
    );

    // 2b. Multiline plain scalar description with a blank line.
    write_file(
        &dir.join("plain-multi.md"),
        concat!(
            "---\n",
            "description: First plain line\n",
            "  continued line\n",
            "\n",
            "  after blank\n",
            "---\n",
            "Run plain.\n",
        ),
    );

    // 3. Multiline flow arguments, JSON-style quoted keys without space after colon.
    write_file(
        &dir.join("json-style.md"),
        r#"---
{"description":"JSON frontmatter","arguments":[{"name":"scope","required":false}],"skills":["lint"]}
---
Run on {{scope}}.
"#,
    );

    // 4. Root `null` frontmatter and no-frontmatter markdown commands are valid with empty desc.
    write_file(&dir.join("null-meta.md"), "---\nnull\n---\nPlain prompt.\n");
    write_file(&dir.join("bare.md"), "Just a prompt body.\n");

    // 5. YAML 1.2 Core Schema: yes/no/-0x10/-.nan stay strings (valid descriptions).
    write_file(
        &dir.join("yaml12-str.md"),
        "---\ndescription: yes\n---\nBody\n",
    );
    write_file(
        &dir.join("yaml12-neg-hex.md"),
        "---\ndescription: -0x10\n---\nBody\n",
    );

    // Invalid files that TS CommandsService skips locally:
    // - duplicate keys (yaml v2 uniqueKeys: true)
    write_file(
        &dir.join("dup-key.md"),
        "---\ndescription: first\ndescription: second\n---\nBody\n",
    );
    write_file(
        &dir.join("dup-flow.md"),
        "---\n{description: first, description: second}\n---\nBody\n",
    );
    write_file(
        &dir.join("dup-arg-key.md"),
        "---\narguments:\n  - name: a\n    name: b\n---\nBody\n",
    );
    // - non-map root frontmatter
    write_file(&dir.join("root-seq.md"), "---\n- one\n- two\n---\nBody\n");
    write_file(&dir.join("root-flow-seq.md"), "---\n[a, b]\n---\nBody\n");
    write_file(&dir.join("root-scalar.md"), "---\njust text\n---\nBody\n");
    write_file(&dir.join("root-num.md"), "---\n42\n---\nBody\n");
    // - invalid block scalar headers and unclosed flow
    write_file(
        &dir.join("bad-block-hdr.md"),
        "---\ndescription: >++\n  text\n---\nBody\n",
    );
    write_file(
        &dir.join("bad-block-zero.md"),
        "---\ndescription: >0\n  text\n---\nBody\n",
    );
    write_file(
        &dir.join("unclosed-flow.md"),
        "---\nskills: [a, b\n---\nBody\n",
    );
    // - YAML 1.2 numbers/bools/null as description
    write_file(
        &dir.join("desc-hex.md"),
        "---\ndescription: 0x10\n---\nBody\n",
    );
    write_file(
        &dir.join("desc-nan.md"),
        "---\ndescription: .nan\n---\nBody\n",
    );
    write_file(&dir.join("desc-null.md"), "---\ndescription:\n---\nBody\n");
    write_file(
        &dir.join("desc-bool.md"),
        "---\ndescription: true\n---\nBody\n",
    );
    // - invalid argument definitions and needs lists
    write_file(
        &dir.join("bad-arg-dup.md"),
        "---\narguments:\n  - name: target\n  - name: target\n---\nBody\n",
    );
    write_file(
        &dir.join("bad-arg-req.md"),
        "---\narguments:\n  - name: target\n    required: \"false\"\n---\nBody\n",
    );
    write_file(
        &dir.join("bad-arg-help.md"),
        "---\narguments:\n  - name: target\n    help:\n---\nBody\n",
    );
    write_file(
        &dir.join("bad-skills.md"),
        "---\nskills:\n  - \"\"\n---\nBody\n",
    );
    // - directory ending in .md is ignored
    fs::create_dir_all(dir.join("folder.md")).unwrap();

    let reply = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        None,
        &json!({}),
        &[],
    )
    .unwrap();

    let commands = reply["commands"].as_array().unwrap();
    let summary: Vec<(&str, &str, Option<&str>)> = commands
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap(),
                c["description"].as_str().unwrap(),
                c.get("inputHint").and_then(Value::as_str),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("bare", "", None),
            (
                "folded",
                "First paragraph Second paragraph with indented line and tabbed content",
                Some("<target> [mode]"),
            ),
            ("json-style", "JSON frontmatter", Some("[scope]")),
            ("literal", "Line one Line two", Some("<file>")),
            ("null-meta", "", None),
            (
                "plain-multi",
                "First plain line continued line after blank",
                None,
            ),
            ("yaml12-neg-hex", "-0x10", None),
            ("yaml12-str", "yes", None),
        ]
    );
}

#[test]
fn invalid_yaml_features_are_skipped_without_failing_command_list() {
    for (name, content) in [
        ("alias.md", "---\ndescription: *ref\n---\nBody\n"),
        (
            "unknown-tag.md",
            "---\ndescription: !custom tagged\n---\nBody\n",
        ),
        ("bad-directive.md", "---\n%UNKNOWN 1.2\n---\nBody\n"),
        ("bad-merge.md", "---\n<<: not-a-map\n---\nBody\n"),
        ("tab-indent.md", "---\narguments:\n\t- name: a\n---\nBody\n"),
        ("compact-seq.md", "---\nskills:\n  - - nested\n---\nBody\n"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        write_file(&tmp.path().join("marketplace/commands").join(name), content);
        let reply = service(
            tmp.path(),
            &json!({}),
            &json!({"action": "list"}),
            None,
            &json!({}),
            &[],
        )
        .unwrap_or_else(|e| panic!("unexpected error for {name}: {e}"));
        assert_eq!(
            reply["commands"].as_array().unwrap().len(),
            0,
            "expected {name} to be skipped"
        );
    }
}

#[test]
fn bound_session_enforces_threads_head_binding_and_replica_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "sess-stale-acp",
                    "agentId": "codex",
                    "acpSessionId": "acp-new",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                },
                {
                    "id": "sess-unstarted",
                    "agentId": "claude-code",
                    "acpSessionId": "",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                },
                {
                    "id": "sess-replica",
                    "agentId": "claude-code",
                    "acpSessionId": "",
                    "importInfo": {"tier": "replica"},
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                },
                {
                    "id": "sess-bad-archived",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-3",
                    "projectPath": "/repo",
                    "archivedAt": "not-a-timestamp"
                }
            ]
        }),
    );

    // 1. Unstarted local session (`acpSessionId: ""`) succeeds locally even without threads.db.
    let unstarted = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-unstarted"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(unstarted["agentState"], "loaded");
    assert_eq!(unstarted["commands"].as_array().unwrap().len(), 0);

    // 2. Malformed archivedAt rejects as corrupt state.
    assert_eq!(
        service(
            profile,
            &json!({}),
            &json!({"action": "list"}),
            Some("sess-bad-archived"),
            &json!({}),
            &[],
        ),
        Err("request_failed")
    );

    // Seed threads.db with a stale acp_session_id for sess-stale-acp and a valid replica row.
    seed_threads_db(
        profile,
        &[
            (
                "sess-stale-acp",
                "codex",
                "acp-old",
                json!({"commands": [{"name": "stale", "description": "Old head"}]}),
            ),
            (
                "sess-replica",
                "claude-code",
                "",
                json!({"commands": [{"name": "compact", "description": "Replica command"}]}),
            ),
        ],
    );

    // 3. Mismatched acp_session_id head reports snapshot_failed instead of stale commands.
    let stale = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-stale-acp"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(stale["agentState"], "failed");
    assert_eq!(stale["agentError"], "snapshot_failed");
    assert_eq!(stale["commands"].as_array().unwrap().len(), 0);

    // 4. Replica-imported session with empty acpSessionId reads its persisted commands.
    let replica = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("sess-replica"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(replica["agentState"], "loaded");
    assert_eq!(replica["commands"][0]["name"], "compact");
}

#[test]
fn prepared_session_enforces_scratch_root_bot_parent_project_filters_and_desc_ellipsis() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();
    let project_str = project.to_string_lossy().into_owned();

    write_json(
        &profile.join("state/agent-options.json"),
        &json!({
            "version": 1,
            "agents": {},
            "commands": {
                "claude-code": {
                    "latest": [{"name": "compact", "description": "Compact"}]
                }
            }
        }),
    );

    // Long project skill description (>240 chars) must clip with trailing ellipsis like live-commands.ts.
    let long_desc = "d".repeat(300);
    write_file(
        &project.join(".claude/skills/long-doc/SKILL.md"),
        &format!("---\nname: long-doc\ndescription: {long_desc}\n---\n# Long\n"),
    );

    // Marketplace skills with project filters for scratch prepared session check.
    let only_id = "local:only-proj";
    let except_id = "local:except-proj";
    write_file(
        &profile
            .join("marketplace/skills")
            .join(kept_skill_folder(only_id, None))
            .join("only-proj/SKILL.md"),
        "---\nname: only-proj\ndescription: Only listed\n---\n",
    );
    write_file(
        &profile
            .join("marketplace/skills")
            .join(kept_skill_folder(except_id, None))
            .join("except-proj/SKILL.md"),
        "---\nname: except-proj\ndescription: Everywhere except listed\n---\n",
    );

    let raw_skills = json!({
        "skills": [
            {
                "id": only_id,
                "name": "only-proj",
                "description": "Only listed",
                "source": "local",
                "on": true,
                "agents": "all",
                "projects": {"mode": "only", "paths": [&project_str]}
            },
            {
                "id": except_id,
                "name": "except-proj",
                "description": "Everywhere except listed",
                "source": "local",
                "on": true,
                "agents": "all",
                "projects": {"mode": "except", "paths": [&project_str]}
            }
        ]
    });

    // 1. Project prepared session clips long project skill description with ellipsis and gets only-proj.
    let proj_prepared = json!({
        "prepared": {
            "commandsHandle": "proj-h1",
            "agentId": "claude-code",
            "projectPath": &project_str,
        }
    });
    let proj_reply = service(
        &profile,
        &raw_skills,
        &json!({"action": "list", "commandsHandle": "proj-h1"}),
        None,
        &proj_prepared,
        &[(project_str.clone(), "p1".to_owned())],
    )
    .unwrap();
    let long_cmd = proj_reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "long-doc")
        .unwrap();
    let clipped = long_cmd["description"].as_str().unwrap();
    assert_eq!(clipped.chars().count(), 240);
    assert!(clipped.ends_with('\u{2026}'));
    let proj_names: Vec<&str> = proj_reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(proj_names.contains(&"only-proj"));
    assert!(!proj_names.contains(&"except-proj"));

    // 2. Scratch prepared session excludes mode=only skills and includes mode=except skills.
    let scratch_prepared = json!({
        "prepared": {
            "commandsHandle": "scratch-h1",
            "agentId": "claude-code",
            "projectPath": Value::Null,
        }
    });
    let scratch_reply = service(
        &profile,
        &raw_skills,
        &json!({"action": "list", "commandsHandle": "scratch-h1"}),
        None,
        &scratch_prepared,
        &[(project_str.clone(), "p1".to_owned())],
    )
    .unwrap();
    let scratch_names: Vec<&str> = scratch_reply["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(scratch_names, vec!["compact", "except-proj"]);

    // 3. Parent with custom general.scratchRoot resolves locally; Bot parent is restricted.
    let custom_scratch = tmp.path().join("custom-scratch");
    let scratch_child = custom_scratch.join("sess-dir");
    fs::create_dir_all(&scratch_child).unwrap();
    let custom_scratch_str = custom_scratch.to_string_lossy().into_owned();
    let scratch_child_str = scratch_child.to_string_lossy().into_owned();

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "parent-plain",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-1",
                    "projectPath": &project_str,
                    "archivedAt": Value::Null
                },
                {
                    "id": "parent-in-custom-scratch",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-1b",
                    "projectPath": &scratch_child_str,
                    "archivedAt": Value::Null
                },
                {
                    "id": "parent-scratch",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-2",
                    "projectPath": &project_str,
                    "scratch": true,
                    "archivedAt": Value::Null
                },
                {
                    "id": "parent-bot",
                    "agentId": "claude-code",
                    "acpSessionId": "acp-3",
                    "projectPath": &project_str,
                    "bot": {"botId": "b1"},
                    "archivedAt": Value::Null
                }
            ]
        }),
    );

    let custom_scratch_raw = json!({"general": {"scratchRoot": &custom_scratch_str}});
    // Parent outside custom scratchRoot resolves as authorized project.
    let plain_res = service(
        &profile,
        &custom_scratch_raw,
        &json!({"action": "list", "commandsHandle": "p-plain"}),
        None,
        &json!({"prepared": {"commandsHandle": "p-plain", "agentId": "claude-code", "parentId": "parent-plain"}}),
        &[(project_str.clone(), "p1".to_owned())],
    )
    .unwrap();
    assert!(
        plain_res["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "long-doc")
    );
    // Parent inside custom scratchRoot resolves as Scratch (no unauthorized error).
    let in_custom = service(
        &profile,
        &custom_scratch_raw,
        &json!({"action": "list", "commandsHandle": "p-custom"}),
        None,
        &json!({"prepared": {"commandsHandle": "p-custom", "agentId": "claude-code", "parentId": "parent-in-custom-scratch"}}),
        &[],
    )
    .unwrap();
    assert_eq!(in_custom["agentState"], "loaded");
    assert!(
        service(
            &profile,
            &custom_scratch_raw,
            &json!({"action": "list", "commandsHandle": "p-scratch"}),
            None,
            &json!({"prepared": {"commandsHandle": "p-scratch", "agentId": "claude-code", "parentId": "parent-scratch"}}),
            &[(project_str.clone(), "p1".to_owned())],
        )
        .is_ok()
    );
    assert_eq!(
        service(
            &profile,
            &json!({}),
            &json!({"action": "list", "commandsHandle": "p-bot"}),
            None,
            &json!({"prepared": {"commandsHandle": "p-bot", "agentId": "claude-code", "parentId": "parent-bot"}}),
            &[(project_str, "p1".to_owned())],
        ),
        Err("operation_restricted")
    );
}

#[test]
fn marketplace_skills_schema_archived_ancestor_and_catalog_harnesses() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();

    // Real settings.json places managed skills under `marketplace.skills`.
    let skill_id = "local:fmt-check";
    write_file(
        &profile
            .join("marketplace/skills")
            .join(kept_skill_folder(skill_id, None))
            .join("fmt-check/SKILL.md"),
        "---\nname: fmt-check\ndescription: Format check\n---\n",
    );
    let raw = json!({
        "version": 1,
        "marketplace": {
            "skills": [{
                "id": skill_id,
                "name": "fmt-check",
                "description": "Format check",
                "source": "local",
                "on": true,
                "agents": "all"
            }]
        }
    });

    // DeepSeek and Pi get built-in catalog commands + marketplace.skills even without agent-options.json.
    for (agent_id, expected_cmd) in [("deepseek", "permission"), ("pi", "autocompact")] {
        let prepared = json!({
            "prepared": {
                "commandsHandle": format!("h-{agent_id}"),
                "agentId": agent_id,
                "projectPath": Value::Null,
            }
        });
        let reply = service(
            profile,
            &raw,
            &json!({"action": "list", "commandsHandle": format!("h-{agent_id}")}),
            None,
            &prepared,
            &[],
        )
        .unwrap();
        let names: Vec<&str> = reply["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&expected_cmd),
            "missing {expected_cmd} for {agent_id}"
        );
        assert!(
            names.contains(&"fmt-check"),
            "missing marketplace skill for {agent_id}"
        );
    }

    // Bound child session whose ancestor is archived inherits archived state.
    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "anc-archived",
                    "agentId": "codex",
                    "acpSessionId": "acp-anc",
                    "projectPath": "/repo",
                    "archivedAt": 1700000000000i64
                },
                {
                    "id": "child-of-archived",
                    "agentId": "codex",
                    "acpSessionId": "acp-ch",
                    "parentId": "anc-archived",
                    "projectPath": "/repo",
                    "archivedAt": Value::Null
                }
            ]
        }),
    );
    let child_reply = service(
        profile,
        &json!({}),
        &json!({"action": "list"}),
        Some("child-of-archived"),
        &json!({}),
        &[],
    )
    .unwrap();
    assert_eq!(child_reply["agentState"], "archived");
    assert_eq!(child_reply["sessionBound"], true);
}
