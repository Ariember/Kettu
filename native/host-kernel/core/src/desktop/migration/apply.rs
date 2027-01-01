//! Preview summary calculation and idempotent plan application for external
//! tool migration and Unified Import Bot.
//!
//! Preserves all existing data across `projects.json`, `sessions.json`, `bots/`,
//! `memory/bots/`, and `routines.json`. Never mutates external tool directories,
//! never silently grants project access to Bots, always creates migrated routines
//! strictly paused (`enabled: false`), and never executes repo init scripts.
//!
//! Mirrors `src/agent-host/migration/service.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::desktop::account::store::{
    check_profile_dir, ensure_private_dir, read_checked_file, write_file_atomic,
};

use super::contract::{
    BotImportOverride, MigratedBot, MigratedSession, MigrationApplyOptions, MigrationPlanV1,
    MigrationPreviewSummary, MigrationWarning, SkippedItem, canonical_config_dir_key,
    canonicalize_existing_ancestor, normalize_migration_path, normalize_self_contained_avatar,
    opens_in_any_folder, path_basename, path_key, random_hex, resolve_harness_id, slice_chars,
    slugify_bot_handle, source_label, validate_migration_plan_v1,
};
use super::detect::DetectEnv;
use super::offline::{WorkspaceMoveFile, extract_bot_workspace_files};
use super::runner::clear_cache;
use super::secrets::{sanitize_migration_plan_secrets, scan_migration_text_for_secrets};
use super::sessions::{
    ImportSessionParams, ReplicaTurn, add_project_to_index, default_agent_from_raw,
    find_imported_session_in_index, import_session, primary_config_dir_for, read_projects_index,
    read_sessions_index, registered_agents_from_raw, save_projects_index,
};

const MAX_ROUTINES_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PROJECT_SCRIPTS: usize = 32;
const BOT_LIMITS_VERSION: u64 = 2;
const BOT_GRANTS_VERSION: u64 = 1;
const BOT_ROLE_CHARS: usize = 20_000;
const BOT_DESCRIPTION_CHARS: usize = 240;
const MEMORY_TITLE_CHARS: usize = 80;
const MEMORY_DESCRIPTION_CHARS: usize = 200;
const MEMORY_BODY_CHARS: usize = 8_000;
const MEMORY_INDEX_NOTE: &str =
    "Oinas writes this list from the entry files beside it; change those, not this file.";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationApplyReceipt {
    pub projects_added: usize,
    pub projects_skipped: usize,
    pub projects_repeated: usize,
    pub projects_failed: usize,
    pub sessions_imported: usize,
    pub sessions_native_imported: usize,
    pub sessions_replica_imported: usize,
    pub sessions_skipped: usize,
    pub sessions_failed: usize,
    pub bots_created: usize,
    pub bot_memories_imported: usize,
    pub bot_routines_created_paused: usize,
    pub repo_init_scripts_saved: usize,
    pub skipped_items: Vec<SkippedItem>,
    pub warnings: Vec<MigrationWarning>,
    pub cache_cleared: bool,
    pub errors: Vec<String>,
    pub created_bot_ids: Vec<String>,
}

pub fn needs_offline_package(bot: &MigratedBot) -> bool {
    matches!(bot.origin.as_deref(), Some("kettu-zip" | "folder"))
        && bot.workspace_file_count.unwrap_or(0) > 0
}

pub fn without_unread_workspaces(
    mut plan: MigrationPlanV1,
    verified_bot_id: Option<&str>,
) -> MigrationPlanV1 {
    let mut unread_warnings = Vec::new();
    for bot in &mut plan.bots {
        if needs_offline_package(bot) && verified_bot_id != Some(bot.id.as_str()) {
            bot.workspace_file_count = Some(0);
            bot.workspace_markdown_count = Some(0);
            unread_warnings.push(MigrationWarning {
                source: bot.source.clone(),
                code: "bot_workspace_unavailable".to_owned(),
                label: Some(bot.name.clone()),
                message: "Workspace files were not read from an offline package".to_owned(),
                path: None,
            });
        }
    }
    plan.warnings.extend(unread_warnings);
    plan
}

fn is_five_field_cron(expr: &str) -> bool {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    parts.len() == 5
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'*' | b',' | b'/' | b'-'))
        })
}

fn map_plan_tier(tier: &str) -> &'static str {
    match tier {
        "A" => "native",
        "B" => "resumable",
        _ => "replica",
    }
}

struct SessionTarget {
    agent_id: Option<String>,
    source_harness: Option<String>,
    known_harness: Option<&'static str>,
    force_replica: bool,
    owner_id: Option<String>,
    source_dir: String,
    config_dir: Option<String>,
    isolated: bool,
    import_id: String,
}

fn resolve_session_target(
    session: &MigratedSession,
    raw_settings: &Value,
    env: &DetectEnv,
) -> SessionTarget {
    let is_win = env.is_windows;
    let all_agents = registered_agents_from_raw(raw_settings);
    let enabled_agents: Vec<_> = all_agents.iter().filter(|a| !a.disabled).collect();
    let preferred_default = default_agent_from_raw(raw_settings);
    let fallback = preferred_default
        .as_deref()
        .and_then(|def| enabled_agents.iter().find(|a| a.id == def).copied())
        .or_else(|| enabled_agents.first().copied());

    let known_harness = resolve_harness_id(&session.harness_id);
    let native_id = session
        .native_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(harness) = known_harness else {
        let named = session
            .canonical_config_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|d| canonicalize_existing_ancestor(d, is_win))
            .unwrap_or_else(|| {
                let slug: String = session
                    .harness_id
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                Path::new(&env.home_dir)
                    .join(format!(".{slug}"))
                    .to_string_lossy()
                    .into_owned()
            });
        return SessionTarget {
            agent_id: fallback.map(|a| a.id.clone()),
            source_harness: fallback.map(|a| a.harness_id.clone()),
            known_harness: None,
            force_replica: true,
            owner_id: None,
            source_dir: named.clone(),
            config_dir: Some(named),
            isolated: false,
            import_id: session.dedupe_key.clone(),
        };
    };

    let primary_dir = primary_config_dir_for(harness, env, None);
    let primary_canonical = canonicalize_existing_ancestor(&primary_dir, is_win);
    let primary_key = canonical_config_dir_key(Some(&primary_canonical), is_win);

    let named = session
        .canonical_config_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            let dir = if harness == "zcode" {
                primary_config_dir_for(harness, env, Some(raw))
            } else {
                raw.to_owned()
            };
            let canonical = canonicalize_existing_ancestor(&dir, is_win);
            let key = canonical_config_dir_key(Some(&canonical), is_win);
            (canonical, key)
        });

    let in_default = named.as_ref().is_none_or(|(_, k)| *k == primary_key);
    let harness_agents: Vec<_> = all_agents
        .iter()
        .filter(|a| a.harness_id == harness)
        .collect();
    let owners: Vec<_> = harness_agents
        .iter()
        .copied()
        .filter(|a| {
            let a_key = a.config_dir.as_deref().map(|d| {
                let resolved = primary_config_dir_for(harness, env, Some(d));
                canonical_config_dir_key(
                    Some(&canonicalize_existing_ancestor(&resolved, is_win)),
                    is_win,
                )
            });
            if in_default {
                a_key.is_none() || a_key.as_deref() == Some(primary_key.as_str())
            } else {
                a_key.as_deref() == named.as_ref().map(|(_, k)| k.as_str())
            }
        })
        .collect();

    let enabled_harness: Vec<_> = harness_agents
        .iter()
        .copied()
        .filter(|a| !a.disabled)
        .collect();
    let exact = owners.iter().copied().find(|a| !a.disabled);
    let source_dir = if in_default {
        primary_canonical
    } else {
        named
            .map(|(p, _)| p)
            .unwrap_or_else(|| primary_canonical.clone())
    };
    let force_replica = exact.is_none() || native_id.is_none();

    SessionTarget {
        agent_id: exact
            .or_else(|| enabled_harness.first().copied())
            .or(fallback)
            .map(|a| a.id.clone()),
        source_harness: Some(harness.to_owned()),
        known_harness: Some(harness),
        force_replica,
        owner_id: exact
            .or_else(|| owners.first().copied())
            .map(|a| a.id.clone()),
        source_dir: source_dir.clone(),
        config_dir: if exact.is_some() && in_default {
            None
        } else {
            Some(source_dir)
        },
        isolated: exact.is_none() && !enabled_harness.is_empty(),
        import_id: native_id
            .map(str::to_owned)
            .unwrap_or_else(|| session.dedupe_key.clone()),
    }
}

fn is_session_already_imported(
    sessions_index: &Value,
    target: &SessionTarget,
    is_windows: bool,
) -> bool {
    if let Some(h) = target.known_harness {
        return find_imported_session_in_index(
            sessions_index,
            h,
            target.owner_id.as_deref(),
            &target.source_dir,
            &target.import_id,
            None,
            None,
            is_windows,
        )
        .is_some();
    }
    crate::desktop::agents::catalog::HARNESS_ORDER
        .iter()
        .any(|&h| {
            find_imported_session_in_index(
                sessions_index,
                h,
                target.owner_id.as_deref(),
                &target.source_dir,
                &target.import_id,
                None,
                None,
                is_windows,
            )
            .is_some()
        })
}

fn import_tier_of(
    session: &MigratedSession,
    target: &SessionTarget,
    cwd_exists: bool,
) -> &'static str {
    if target.force_replica {
        return "replica";
    }
    if !cwd_exists && !target.known_harness.is_some_and(opens_in_any_folder) {
        return "replica";
    }
    map_plan_tier(&session.tier)
}

pub fn build_summary(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    plan: &MigrationPlanV1,
) -> Result<MigrationPreviewSummary, &'static str> {
    let is_win = env.is_windows;
    let projects_index = read_projects_index(profile)?;
    let sessions_index = read_sessions_index(profile)?;

    let existing_project_keys: HashSet<String> = projects_index
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r.get("archivedAt").is_none_or(Value::is_null))
        .filter_map(|r| r.get("path").and_then(Value::as_str))
        .map(|p| path_key(&canonicalize_existing_ancestor(p, is_win), is_win))
        .collect();

    let mut seen_projects = HashSet::new();
    let mut project_names = Vec::new();
    let mut projects_already_added = 0usize;
    let mut projects_repeated = 0usize;
    let mut worktree_set = HashSet::new();

    for project in &plan.projects {
        let p_norm = normalize_migration_path(&project.path, is_win);
        let p_key = path_key(&canonicalize_existing_ancestor(&p_norm, is_win), is_win);
        if !seen_projects.insert(p_key.clone()) {
            projects_repeated += 1;
        } else {
            project_names.push(project.name.clone());
            if existing_project_keys.contains(&p_key) {
                projects_already_added += 1;
            }
        }
        for wt in &project.worktree_paths {
            worktree_set.insert(path_key(&normalize_migration_path(wt, is_win), is_win));
        }
    }
    for session in &plan.sessions {
        if session.external_worktree {
            worktree_set.insert(path_key(
                &normalize_migration_path(&session.cwd, is_win),
                is_win,
            ));
        }
    }

    let mut sessions_already_imported = 0usize;
    let mut sessions_native_count = 0usize;
    let mut sessions_replica_count = 0usize;
    for session in &plan.sessions {
        let target = resolve_session_target(session, raw_settings, env);
        if is_session_already_imported(&sessions_index, &target, is_win) {
            sessions_already_imported += 1;
            continue;
        }
        let cwd = normalize_migration_path(&session.cwd, is_win);
        let cwd_exists = Path::new(&cwd).is_dir();
        if import_tier_of(session, &target, cwd_exists) == "replica" {
            sessions_replica_count += 1;
        } else {
            sessions_native_count += 1;
        }
    }

    let bot_memories_count = plan.bots.iter().map(|b| b.memories.len()).sum();
    let bot_skill_refs_count = plan.bots.iter().map(|b| b.skill_refs.len()).sum();
    let bot_paused_routines_count = plan.bots.iter().map(|b| b.routines.len()).sum();

    let mut seen_script_names = HashSet::new();
    let mut repo_init_script_filenames = Vec::new();
    let mut repo_init_script_previews = Vec::new();
    for s in &plan.repo_init_scripts {
        if seen_script_names.insert(s.filename.clone()) {
            repo_init_script_filenames.push(s.filename.clone());
        }
        let trimmed = s.preview.trim();
        if !trimmed.is_empty() {
            repo_init_script_previews.push(trimmed.to_owned());
        }
    }

    Ok(MigrationPreviewSummary {
        projects_total: project_names.len(),
        projects_new: project_names.len().saturating_sub(projects_already_added),
        projects_already_added,
        projects_repeated,
        project_names,
        external_worktrees_count: worktree_set.len(),
        sessions_total: plan.sessions.len(),
        sessions_new: plan
            .sessions
            .len()
            .saturating_sub(sessions_already_imported),
        sessions_already_imported,
        sessions_native_count,
        sessions_replica_count,
        bots_total: plan.bots.len(),
        bot_names: plan.bots.iter().map(|b| b.name.clone()).collect(),
        bot_memories_count,
        bot_skill_refs_count,
        bot_paused_routines_count,
        repo_init_scripts_count: plan.repo_init_scripts.len(),
        repo_init_script_filenames,
        repo_init_script_previews,
        skipped_count: plan.skipped.len(),
        skipped_items: plan.skipped.clone(),
    })
}

/// Lists existing local Bots as `(name, handle)` pairs directly from `<profile>/bots/*/bot.json`.
pub fn list_existing_bot_identities(profile: &Path) -> Vec<(String, String)> {
    let bots_root = profile.join("bots");
    let Ok(rd) = fs::read_dir(&bots_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let bot_json = dir.join("bot.json");
        if let Ok(Some(bytes)) = read_checked_file(&bot_json, 4 * 1024 * 1024)
            && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes)
            && let (Some(name), Some(handle)) = (
                obj.get("name").and_then(Value::as_str),
                obj.get("handle").and_then(Value::as_str),
            )
        {
            out.push((name.to_owned(), handle.to_owned()));
        }
    }
    out
}

fn build_role_with_skills(bot: &MigratedBot) -> String {
    let base = bot.role_markdown.trim();
    if bot.skill_refs.is_empty() {
        return base.to_owned();
    }
    let existing_lower = base.to_ascii_lowercase();
    let missing: Vec<&String> = bot
        .skill_refs
        .iter()
        .filter(|r| !existing_lower.contains(&r.to_ascii_lowercase()))
        .collect();
    if missing.is_empty() {
        return base.to_owned();
    }
    let section = format!(
        "## Imported Skill Hints\n\n{}",
        missing
            .iter()
            .map(|r| format!("- {r}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    if base.is_empty() {
        format!("{section}\n")
    } else {
        format!("{base}\n\n{section}\n")
    }
}

fn create_standalone_bot(
    profile: &Path,
    name: &str,
    handle: &str,
    description: &str,
    avatar: Value,
    agent_id: &str,
    grants: &[Value],
    role_markdown: &str,
    now_ms: u64,
) -> Result<String, &'static str> {
    check_profile_dir(profile)?;
    let bots_root = profile.join("bots");
    ensure_private_dir(profile, &bots_root)?;

    let mut bot_id = String::new();
    for _ in 0..16 {
        let candidate = format!("bot-{}", random_hex(6)?);
        if !bots_root.join(&candidate).exists() {
            bot_id = candidate;
            break;
        }
    }
    if bot_id.is_empty() {
        return Err("request_failed");
    }

    let bot_dir = bots_root.join(&bot_id);
    let space_dir = bot_dir.join("space");
    ensure_private_dir(profile, &space_dir)?;

    let clean_role = slice_chars(role_markdown, BOT_ROLE_CHARS);
    let clean_desc = slice_chars(description.trim(), BOT_DESCRIPTION_CHARS);

    let mut bot_obj = json!({
        "id": bot_id,
        "name": name,
        "handle": handle,
        "description": clean_desc,
        "avatar": avatar,
        "agentId": agent_id,
        "model": Value::Null,
        "effort": Value::Null,
        "grants": grants,
        "limits": {
            "maxConcurrent": Value::Null,
            "maxDailyRequests": Value::Null,
            "maxRoundsPerRequest": Value::Null,
            "timeLimitMinutes": Value::Null,
            "inactivityLimitMinutes": Value::Null,
        },
        "limitsVersion": BOT_LIMITS_VERSION,
        "grantsVersion": BOT_GRANTS_VERSION,
        "paused": false,
        "mainSessionId": Value::Null,
        "chats": [],
        "createdBy": { "kind": "user", "at": now_ms },
        "createdAt": now_ms,
        "updatedAt": now_ms,
    });
    if !clean_role.is_empty() {
        bot_obj["roleChangedAt"] = json!(now_ms);
    }

    let mut json_text = serde_json::to_string_pretty(&bot_obj).map_err(|_| "request_failed")?;
    json_text.push('\n');
    write_file_atomic(&bot_dir.join("bot.json"), json_text.as_bytes())?;
    write_file_atomic(&bot_dir.join("ROLE.md"), clean_role.as_bytes())?;
    Ok(bot_id)
}

fn write_bot_workspace_files(
    profile: &Path,
    bot_id: &str,
    files: &[WorkspaceMoveFile],
) -> Result<(), &'static str> {
    let space_root = profile.join("bots").join(bot_id).join("space");
    ensure_private_dir(profile, &space_root)?;
    for f in files {
        let rel = f.path.replace('\\', "/");
        if rel.is_empty() || rel.starts_with('/') || rel.contains('\0') {
            continue;
        }
        let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() || parts.iter().any(|&p| p == "." || p == "..") {
            continue;
        }
        let Ok(bytes) = STANDARD.decode(f.data_base64.as_bytes()) else {
            continue;
        };
        let mut target = space_root.clone();
        for seg in &parts[..parts.len() - 1] {
            target.push(seg);
        }
        ensure_private_dir(profile, &target)?;
        target.push(parts[parts.len() - 1]);
        write_file_atomic(&target, &bytes)?;
    }
    Ok(())
}

fn save_bot_memory_entry(
    profile: &Path,
    bot_id: &str,
    agent_id: &str,
    filename: &str,
    content: &str,
    now_ms: u64,
) -> Result<(), &'static str> {
    let dir = profile.join("memory").join("bots").join(bot_id);
    ensure_private_dir(profile, &dir)?;

    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Memory");
    let heading = content
        .lines()
        .find_map(|line| line.strip_prefix("# ").map(str::trim))
        .filter(|s| !s.is_empty())
        .unwrap_or(stem);
    let title = slice_chars(heading, MEMORY_TITLE_CHARS);
    let first_line = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Imported from {filename}"));
    let description = slice_chars(&first_line, MEMORY_DESCRIPTION_CHARS);
    let body = slice_chars(content.trim(), MEMORY_BODY_CHARS);

    let mut slug: String = title
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let mut base = slug.trim_matches('-').to_owned();
    if base.len() > 56 {
        base.truncate(56);
        base = base.trim_end_matches('-').to_owned();
    }
    if base.is_empty() || base == "memory" {
        base = format!("m-{}", random_hex(4)?);
    }

    let mut id = base.clone();
    let mut n = 2usize;
    while dir.join(format!("{id}.md")).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }

    let ts = Timestamp::from_millisecond(now_ms as i64)
        .map(|t| format!("{t:.3}"))
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned());
    let entry_text = format!(
        "---\ntitle: {}\ndescription: {}\ncreated: {ts}\nupdated: {ts}\nagent: {}\nsession: null\n---\n\n{body}\n",
        json!(title),
        json!(description),
        json!(agent_id),
    );
    write_file_atomic(&dir.join(format!("{id}.md")), entry_text.as_bytes())?;

    // Refresh MEMORY.md index file for this bot without losing existing lines.
    let mut index_lines = vec![
        format!("<!-- {MEMORY_INDEX_NOTE} -->"),
        String::new(),
        "# Memory".to_owned(),
        String::new(),
    ];
    if let Ok(rd) = fs::read_dir(&dir) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.ends_with(".md") && !n.eq_ignore_ascii_case("MEMORY.md"))
            .collect();
        names.sort();
        for name in names {
            index_lines.push(format!("- [{name}]({name})"));
        }
    }
    index_lines.push(String::new());
    write_file_atomic(&dir.join("MEMORY.md"), index_lines.join("\n").as_bytes())?;
    Ok(())
}

fn append_paused_bot_routine(
    profile: &Path,
    bot_id: &str,
    agent_id: &str,
    name: &str,
    prompt: &str,
    cron_expr: &str,
    now_ms: u64,
) -> Result<(), &'static str> {
    check_profile_dir(profile)?;
    let state_dir = profile.join("state");
    ensure_private_dir(profile, &state_dir)?;
    let routines_path = state_dir.join("routines.json");

    let mut store: Value = match read_checked_file(&routines_path, MAX_ROUTINES_JSON_BYTES) {
        Ok(Some(bytes)) => {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if v.get("version").and_then(Value::as_u64) != Some(1)
                || !v.get("routines").is_some_and(Value::is_array)
            {
                return Err("request_failed");
            }
            v
        }
        Ok(None) => json!({ "version": 1, "routines": [] }),
        Err(_) => return Err("request_failed"),
    };

    let arr = store
        .get_mut("routines")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;
    let existing_ids: HashSet<String> = arr
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut routine_id = format!("rt-{}", random_hex(6)?);
    while existing_ids.contains(&routine_id) {
        routine_id = format!("rt-{}", random_hex(6)?);
    }

    // Safety invariant: migrated routines are ALWAYS created paused (`enabled: false`).
    arr.push(json!({
        "id": routine_id,
        "name": slice_chars(name.trim(), 120),
        "prompt": slice_chars(prompt.trim(), 100_000),
        "agentId": agent_id,
        "projectPath": Value::Null,
        "botId": bot_id,
        "inheritBotAgent": true,
        "options": [],
        "trigger": {
            "kind": "schedule",
            "schedule": { "kind": "cron", "expression": cron_expr.trim() },
        },
        "scope": { "level": "read", "web": false },
        "timeLimitMinutes": 30,
        "keptRunSessions": 25,
        "enabled": false,
        "createdAt": now_ms,
        "updatedAt": now_ms,
        "checkedThrough": now_ms,
    }));

    let bytes = serde_json::to_vec(&store).map_err(|_| "request_failed")?;
    write_file_atomic(&routines_path, &bytes)
}

fn is_valid_script_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 80
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{00ad}'
                        | '\u{061c}'
                        | '\u{180e}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}'
                        | '\u{feff}'
                )
        })
}

fn is_valid_script_command(cmd: &str) -> bool {
    !cmd.is_empty()
        && cmd.chars().count() <= 4_096
        && !cmd.chars().any(|c| {
            (c.is_control() && c != '\n' && c != '\t')
                || matches!(
                    c,
                    '\u{00ad}'
                        | '\u{061c}'
                        | '\u{180e}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}'
                        | '\u{feff}'
                )
        })
}

fn push_fail(
    warnings: &mut Vec<MigrationWarning>,
    errors: &mut Vec<String>,
    source: &str,
    code: &str,
    label: String,
    message: String,
    path: Option<String>,
) {
    errors.push(format!("\"{label}\": {message}"));
    warnings.push(MigrationWarning {
        source: source.to_owned(),
        code: code.to_owned(),
        label: Some(label),
        message,
        path,
    });
}

/// Applies user-approved categories from a validated `MigrationPlanV1` idempotently.
pub fn apply_plan(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    raw_plan: &MigrationPlanV1,
    options: &MigrationApplyOptions,
    offline_package_path: Option<&PathBuf>,
    now_ms: u64,
) -> Result<(MigrationApplyReceipt, bool), &'static str> {
    let plan_val = serde_json::to_value(raw_plan).map_err(|_| "request_failed")?;
    let validated = validate_migration_plan_v1(&plan_val).map_err(|_| "invalid_request")?;
    let plan = sanitize_migration_plan_secrets(validated);
    let is_win = env.is_windows;

    let mut projects_added = 0usize;
    let mut projects_skipped = 0usize;
    let mut projects_repeated = 0usize;
    let mut projects_failed = 0usize;
    let mut sessions_imported = 0usize;
    let mut sessions_native_imported = 0usize;
    let mut sessions_replica_imported = 0usize;
    let mut sessions_skipped = 0usize;
    let mut sessions_failed = 0usize;
    let mut bots_created = 0usize;
    let mut bot_memories_imported = 0usize;
    let mut bot_routines_created_paused = 0usize;
    let mut repo_init_scripts_saved = 0usize;
    let mut created_bot_ids = Vec::new();
    let mut skipped_items = plan.skipped.clone();
    let mut warnings = plan.warnings.clone();
    let mut errors = Vec::new();
    let mut offline_restored = false;

    // 1. Projects (deduplicated by real path against existing Kettu projects and within the plan)
    if options.import_projects {
        let projects_index = read_projects_index(profile)?;
        let existing_keys: HashSet<String> = projects_index
            .get("projects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| r.get("archivedAt").is_none_or(Value::is_null))
            .filter_map(|r| r.get("path").and_then(Value::as_str))
            .map(|p| path_key(&canonicalize_existing_ancestor(p, is_win), is_win))
            .collect();
        let mut seen = HashSet::new();

        for project in &plan.projects {
            let p_path = normalize_migration_path(&project.path, is_win);
            let p_key = path_key(&canonicalize_existing_ancestor(&p_path, is_win), is_win);
            if !seen.insert(p_key.clone()) {
                projects_repeated += 1;
                continue;
            }
            if existing_keys.contains(&p_key) {
                projects_skipped += 1;
                continue;
            }
            if !Path::new(&p_path).is_dir() {
                warnings.push(MigrationWarning {
                    source: project.source.clone(),
                    code: "project_dir_missing".to_owned(),
                    label: Some(project.name.clone()),
                    message: format!("Project folder does not exist: {p_path}"),
                    path: Some(p_path),
                });
                projects_failed += 1;
                continue;
            }
            match add_project_to_index(profile, &p_path, now_ms, is_win) {
                Ok((_, true)) => projects_added += 1,
                Ok((_, false)) => projects_skipped += 1,
                Err(err) => {
                    projects_failed += 1;
                    push_fail(
                        &mut warnings,
                        &mut errors,
                        &project.source,
                        "project_add_failed",
                        project.name.clone(),
                        err.to_owned(),
                        Some(p_path),
                    );
                }
            }
        }
    }

    // 2. Sessions (idempotent dedupe, Tier A/B/C, externalWorktree: true)
    if options.import_sessions {
        let mut seen_batch_keys = HashSet::new();
        for session in &plan.sessions {
            let target = resolve_session_target(session, raw_settings, env);
            let sessions_index = read_sessions_index(profile)?;
            if !seen_batch_keys.insert(session.dedupe_key.clone())
                || is_session_already_imported(&sessions_index, &target, is_win)
            {
                sessions_skipped += 1;
                continue;
            }
            let label = if session.title.is_empty() {
                session.dedupe_key.clone()
            } else {
                session.title.clone()
            };
            let Some(agent_id) = target.agent_id.clone() else {
                sessions_failed += 1;
                push_fail(
                    &mut warnings,
                    &mut errors,
                    &session.source,
                    "session_import_failed",
                    label,
                    "No enabled agent is available to import this session".to_owned(),
                    Some(session.cwd.clone()),
                );
                continue;
            };

            let mut turns: Vec<ReplicaTurn> = session
                .transcript
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|t| ReplicaTurn {
                    role: t.role.clone(),
                    text: t.text.clone(),
                    at: t
                        .timestamp
                        .as_deref()
                        .and_then(|s| s.parse::<Timestamp>().ok())
                        .map(|ts| ts.as_millisecond()),
                    older_omitted: false,
                })
                .collect();

            let created_ms = session
                .created_at
                .as_deref()
                .and_then(|s| s.parse::<Timestamp>().ok())
                .map(|ts| ts.as_millisecond());
            let updated_ms = session
                .updated_at
                .as_deref()
                .and_then(|s| s.parse::<Timestamp>().ok())
                .map(|ts| ts.as_millisecond());

            let session_cwd = normalize_migration_path(&session.cwd, is_win);
            let session_root = normalize_migration_path(&session.project_root, is_win);
            let cwd_exists = Path::new(&session_cwd).is_dir();
            let root_exists = Path::new(&session_root).is_dir();
            let no_project = !cwd_exists && !root_exists;
            let effective_tier = import_tier_of(session, &target, cwd_exists);

            if effective_tier == "replica" && turns.is_empty() {
                if let (Some(native_id), Some(known_h)) = (
                    session
                        .native_session_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    target.known_harness,
                ) {
                    let stored = super::sessions::extract_turns_from_disk(
                        known_h,
                        target.config_dir.as_deref(),
                        native_id,
                        None,
                        env,
                    );
                    let had_omitted = stored.first().is_some_and(|t| t.older_omitted);
                    turns = stored
                        .into_iter()
                        .filter(|t| scan_migration_text_for_secrets(&t.text).is_none())
                        .collect();
                    if had_omitted && let Some(first) = turns.first_mut() {
                        first.older_omitted = true;
                    }
                }
                if turns.is_empty() {
                    sessions_failed += 1;
                    let msg = if target.isolated {
                        format!("Isolated history is unavailable in {}", target.source_dir)
                    } else {
                        "Session history could not be found on disk".to_owned()
                    };
                    push_fail(
                        &mut warnings,
                        &mut errors,
                        &session.source,
                        "session_import_failed",
                        label,
                        msg,
                        Some(session.cwd.clone()),
                    );
                    continue;
                }
            }

            let source_harness_id = target
                .source_harness
                .clone()
                .unwrap_or_else(|| session.harness_id.clone());
            let import_params = ImportSessionParams {
                agent_id,
                source_harness_id,
                acp_session_id: target.import_id.clone(),
                project_path: if no_project {
                    Some(None)
                } else {
                    Some(Some(if root_exists {
                        session_root.clone()
                    } else {
                        session_cwd.clone()
                    }))
                },
                override_cwd: if no_project {
                    None
                } else {
                    Some(if cwd_exists {
                        session_cwd.clone()
                    } else {
                        session_root.clone()
                    })
                },
                config_dir: target.config_dir.clone(),
                fork: false,
                tier: Some(effective_tier.to_owned()),
                continue_with_agent_id: None,
                auto_add_project: options.import_projects && !no_project,
                remote_session_id: None,
                no_project,
                title: (!session.title.is_empty()).then(|| session.title.clone()),
                model: session.model.clone(),
                created_at: created_ms,
                updated_at: updated_ms,
                external_worktree: session.external_worktree && cwd_exists,
                replica_turns: (effective_tier == "replica").then_some(turns),
                source_file_hint: None,
            };

            match import_session(profile, raw_settings, env, import_params, None, now_ms) {
                Ok(_) => {
                    sessions_imported += 1;
                    if effective_tier == "replica" {
                        sessions_replica_imported += 1;
                    } else {
                        sessions_native_imported += 1;
                    }
                }
                Err(err) => {
                    sessions_failed += 1;
                    let msg = match err {
                        super::sessions::ImportSessionError::CwdMissing { message, .. }
                        | super::sessions::ImportSessionError::UnregisteredConfigDir {
                            message,
                            ..
                        }
                        | super::sessions::ImportSessionError::Code(_, message) => message,
                    };
                    push_fail(
                        &mut warnings,
                        &mut errors,
                        &session.source,
                        "session_import_failed",
                        label,
                        msg,
                        Some(session.cwd.clone()),
                    );
                }
            }
        }
    }

    // 3. Bots (always standalone new Bots, zero silent project grants, paused routines)
    if options.import_bots && !plan.bots.is_empty() {
        let enabled_agents: Vec<_> = registered_agents_from_raw(raw_settings)
            .into_iter()
            .filter(|a| !a.disabled)
            .collect();
        let preferred = default_agent_from_raw(raw_settings);
        let bot_agent_id = preferred
            .as_deref()
            .and_then(|p| {
                enabled_agents
                    .iter()
                    .find(|a| a.id == p)
                    .map(|a| a.id.clone())
            })
            .or_else(|| enabled_agents.first().map(|a| a.id.clone()));

        let overrides_map: HashMap<&str, &BotImportOverride> = options
            .bot_overrides
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|o| (o.bot_id.as_str(), o))
            .collect();
        let filter_override_ids: Option<HashSet<&str>> = options
            .bot_overrides
            .as_ref()
            .filter(|v| !v.is_empty())
            .map(|v| v.iter().map(|o| o.bot_id.as_str()).collect());

        if let Some(bot_agent) = bot_agent_id {
            let existing_bots = list_existing_bot_identities(profile);
            let mut used_handles: HashSet<String> = existing_bots
                .iter()
                .map(|(_, h)| h.trim().to_ascii_lowercase())
                .collect();

            for bot in &plan.bots {
                if let Some(ref only_ids) = filter_override_ids
                    && !only_ids.contains(bot.id.as_str())
                {
                    continue;
                }
                let override_entry = overrides_map.get(bot.id.as_str()).copied();
                let requested_handle = override_entry
                    .and_then(|o| o.handle.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if !bot.handle.trim().is_empty() {
                            bot.handle.as_str()
                        } else {
                            bot.name.as_str()
                        }
                    });
                let base_handle = slugify_bot_handle(requested_handle);
                let mut handle = base_handle.clone();
                let mut suffix = 2usize;
                while used_handles.contains(&handle) {
                    let sfx = format!("-{suffix}");
                    let head = slice_chars(&base_handle, 32usize.saturating_sub(sfx.len()).max(1));
                    handle = format!("{head}{sfx}");
                    suffix += 1;
                }
                used_handles.insert(handle.clone());

                let chosen_name = {
                    let raw = override_entry
                        .and_then(|o| o.name.as_deref())
                        .unwrap_or(&bot.name)
                        .trim();
                    let sliced = slice_chars(raw, 60);
                    if sliced.is_empty() {
                        handle.clone()
                    } else {
                        sliced
                    }
                };

                let avatar = override_entry
                    .and_then(|o| o.avatar.as_ref())
                    .or(bot.avatar.as_ref())
                    .and_then(normalize_self_contained_avatar)
                    .unwrap_or_else(
                        || json!({ "kind": "preset", "preset": "fox", "palette": "fox" }),
                    );

                // Security invariant: NEVER silently grant project access; apply ONLY explicit user overrides.
                let explicit_grants: Vec<Value> = override_entry
                    .map(|o| {
                        o.grants
                            .iter()
                            .map(|g| {
                                json!({
                                    "kind": "project",
                                    "hostId": Value::Null,
                                    "path": g.path,
                                    "name": g.name,
                                    "level": g.level,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let origin_label = match bot.origin.as_deref() {
                    Some("kettu-zip") => "Kettu export",
                    Some("folder") => "local folder",
                    _ => source_label(&bot.source),
                };
                let description = bot
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Migrated from {origin_label}"));
                let role_markdown = build_role_with_skills(bot);

                // Extract workspace files BEFORE creating Bot so missing package leaves no partial Bot.
                let extracted_workspace = if needs_offline_package(bot) {
                    if let Some(pkg_path) = offline_package_path {
                        match extract_bot_workspace_files(pkg_path, &chosen_name) {
                            Ok(ws) => Some(ws),
                            Err(_) => {
                                push_fail(
                                    &mut warnings,
                                    &mut errors,
                                    &bot.source,
                                    "bot_import_failed",
                                    bot.name.clone(),
                                    "Offline Bot package is no longer available".to_owned(),
                                    None,
                                );
                                continue;
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                match create_standalone_bot(
                    profile,
                    &chosen_name,
                    &handle,
                    &description,
                    avatar,
                    &bot_agent,
                    &explicit_grants,
                    &role_markdown,
                    now_ms,
                ) {
                    Ok(created_id) => {
                        bots_created += 1;
                        created_bot_ids.push(created_id.clone());

                        if let Some((ws_files, ws_skipped)) = extracted_workspace {
                            offline_restored = true;
                            let mut seen_skip: HashSet<String> = skipped_items
                                .iter()
                                .map(|i| {
                                    format!(
                                        "{}\0{}\0{}",
                                        i.category,
                                        i.label,
                                        i.path.as_deref().unwrap_or("")
                                    )
                                })
                                .collect();
                            for item in ws_skipped {
                                let key = format!(
                                    "{}\0{}\0{}",
                                    item.category,
                                    item.label,
                                    item.path.as_deref().unwrap_or("")
                                );
                                if seen_skip.insert(key) {
                                    skipped_items.push(item);
                                }
                            }
                            if !ws_files.is_empty()
                                && let Err(ws_err) =
                                    write_bot_workspace_files(profile, &created_id, &ws_files)
                            {
                                warnings.push(MigrationWarning {
                                    source: bot.source.clone(),
                                    code: "bot_workspace_partial".to_owned(),
                                    label: Some(chosen_name.clone()),
                                    message: format!(
                                        "Could not restore all workspace files ({ws_err})"
                                    ),
                                    path: None,
                                });
                            }
                        }

                        // Import clean Bot memories (defense-in-depth secret scan).
                        for mem in &bot.memories {
                            if let Some(secret) = scan_migration_text_for_secrets(&mem.content) {
                                skipped_items.push(SkippedItem {
                                    source: bot.source.clone(),
                                    category: "secret-memory".to_owned(),
                                    label: format!("{}/{}", bot.name, mem.filename),
                                    reason: format!(
                                        "Skipped memory containing suspected secret ({secret})"
                                    ),
                                    path: Some(mem.filename.clone()),
                                });
                                continue;
                            }
                            if mem.content.trim().is_empty() {
                                continue;
                            }
                            match save_bot_memory_entry(
                                profile,
                                &created_id,
                                &bot_agent,
                                &mem.filename,
                                &mem.content,
                                now_ms,
                            ) {
                                Ok(()) => bot_memories_imported += 1,
                                Err(err) => warnings.push(MigrationWarning {
                                    source: bot.source.clone(),
                                    code: "bot_memory_skipped".to_owned(),
                                    label: Some(format!("{}/{}", bot.name, mem.filename)),
                                    message: err.to_owned(),
                                    path: None,
                                }),
                            }
                        }

                        // Create migrated Bot routines strictly PAUSED (`enabled: false`).
                        for routine in &bot.routines {
                            if !is_five_field_cron(&routine.schedule) {
                                warnings.push(MigrationWarning {
                                    source: bot.source.clone(),
                                    code: "routine_schedule_unsupported".to_owned(),
                                    label: Some(format!("{}/{}", bot.name, routine.name)),
                                    message: format!(
                                        "Unsupported routine cron schedule: {}",
                                        routine.schedule
                                    ),
                                    path: None,
                                });
                                continue;
                            }
                            let prompt = routine
                                .prompt
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&routine.name);
                            match append_paused_bot_routine(
                                profile,
                                &created_id,
                                &bot_agent,
                                &routine.name,
                                prompt,
                                &routine.schedule,
                                now_ms,
                            ) {
                                Ok(()) => bot_routines_created_paused += 1,
                                Err(err) => warnings.push(MigrationWarning {
                                    source: bot.source.clone(),
                                    code: "routine_import_failed".to_owned(),
                                    label: Some(format!("{}/{}", bot.name, routine.name)),
                                    message: err.to_owned(),
                                    path: None,
                                }),
                            }
                        }
                    }
                    Err(err) => push_fail(
                        &mut warnings,
                        &mut errors,
                        &bot.source,
                        "bot_import_failed",
                        bot.name.clone(),
                        err.to_owned(),
                        None,
                    ),
                }
            }
        } else {
            for bot in &plan.bots {
                if let Some(ref only_ids) = filter_override_ids
                    && !only_ids.contains(bot.id.as_str())
                {
                    continue;
                }
                push_fail(
                    &mut warnings,
                    &mut errors,
                    &bot.source,
                    "bot_import_failed",
                    bot.name.clone(),
                    "No enabled agent is available to create this Bot".to_owned(),
                    None,
                );
            }
        }
    }

    // 4. Repo init scripts — strictly opt-in; ONLY saves config, NEVER executes any command.
    if options.import_repo_init_scripts && !plan.repo_init_scripts.is_empty() {
        let mut projects_index = read_projects_index(profile)?;
        let mut index_changed = false;
        if let Some(rows) = projects_index
            .get_mut("projects")
            .and_then(Value::as_array_mut)
        {
            for script in &plan.repo_init_scripts {
                let script_proj = normalize_migration_path(&script.project_path, is_win);
                let raw_key = path_key(&script_proj, is_win);
                let real_key = path_key(
                    &canonicalize_existing_ancestor(&script_proj, is_win),
                    is_win,
                );

                let target_row = rows.iter_mut().find(|r| {
                    r.get("archivedAt").is_none_or(Value::is_null)
                        && r.get("path").and_then(Value::as_str).is_some_and(|p| {
                            let pk = path_key(p, is_win);
                            let prk = path_key(&canonicalize_existing_ancestor(p, is_win), is_win);
                            pk == raw_key || pk == real_key || prk == raw_key || prk == real_key
                        })
                });
                let Some(project_row) = target_row else {
                    warnings.push(MigrationWarning {
                        source: script.source.clone(),
                        code: "init_script_project_unregistered".to_owned(),
                        label: Some(script.filename.clone()),
                        message: format!(
                            "Project is not registered in Oinas: {}",
                            script.project_path
                        ),
                        path: Some(script.file_path.clone()),
                    });
                    continue;
                };
                let command = script.preview.replace("\r\n", "\n").trim().to_owned();
                if command.is_empty() {
                    continue;
                }
                let script_name = slice_chars(&format!("Init ({})", script.filename), 80);
                if !is_valid_script_name(&script_name) || !is_valid_script_command(&command) {
                    warnings.push(MigrationWarning {
                        source: script.source.clone(),
                        code: "init_script_invalid".to_owned(),
                        label: Some(script.filename.clone()),
                        message: "Init script contains invalid characters or exceeds size limit"
                            .to_owned(),
                        path: Some(script.file_path.clone()),
                    });
                    continue;
                }

                let obj = project_row.as_object_mut().ok_or("request_failed")?;
                let scripts_arr = obj
                    .entry("scripts".to_owned())
                    .or_insert_with(|| Value::Array(Vec::new()))
                    .as_array_mut()
                    .ok_or("request_failed")?;
                if scripts_arr.iter().any(|s| {
                    s.get("name").and_then(Value::as_str) == Some(script_name.as_str())
                        && s.get("command").and_then(Value::as_str) == Some(command.as_str())
                }) {
                    continue;
                }
                if scripts_arr.len() >= MAX_PROJECT_SCRIPTS {
                    warnings.push(MigrationWarning {
                        source: script.source.clone(),
                        code: "init_script_save_failed".to_owned(),
                        label: Some(script.filename.clone()),
                        message: "Project script limit reached".to_owned(),
                        path: Some(script.file_path.clone()),
                    });
                    continue;
                }
                let script_id = format!("scr-{}", random_hex(6)?);
                scripts_arr.push(json!({
                    "id": script_id,
                    "name": script_name,
                    "command": command,
                    "icon": "wrench",
                }));
                repo_init_scripts_saved += 1;
                index_changed = true;
            }
        }
        if index_changed {
            save_projects_index(profile, &projects_index)?;
        }
    }

    // 5. Clear local migrator cache after finishing (unless explicitly opted out).
    let cache_cleared = if options.clear_cache_after {
        clear_cache(profile).unwrap_or(false)
    } else {
        false
    };

    Ok((
        MigrationApplyReceipt {
            projects_added,
            projects_skipped,
            projects_repeated,
            projects_failed,
            sessions_imported,
            sessions_native_imported,
            sessions_replica_imported,
            sessions_skipped,
            sessions_failed,
            bots_created,
            bot_memories_imported,
            bot_routines_created_paused,
            repo_init_scripts_saved,
            skipped_items,
            warnings,
            cache_cleared,
            errors,
            created_bot_ids,
        },
        offline_restored,
    ))
}

#[allow(dead_code)]
fn _keep_path_basename_used(s: &str) -> String {
    path_basename(s)
}
