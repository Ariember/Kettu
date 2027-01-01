//! Local offline reads, detail chunking, terminal-row inspection, authorization,
//! and safe `settings.json` edits for `skills.*` and top-level `detail(kind="skill")`.
//!
//! Mirrors `native/desktop/preview/live-market-skills.ts`, `src/shared/skill-usage.ts`,
//! `src/shared/marketplace-get.ts`, and `src/agent-host/marketplace/skills.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::harness_of;

use super::builtin::{
    BuiltinFeatureFlags, builtin_skills_wire, effective_disabled_groups, profile_account_signed_in,
    resolve_builtin_skill,
};
use super::storage::{
    AgentOption, CachedCatalogSkill, MarketSettings, SkillAgents, SkillRollbackEntry, SkillTree,
    SkillUsageData, StoredSkill, cached_catalog_skill_dir, copy_skill_folder, current_epoch_ms,
    current_home_dir_opt, has_active_skill_terminal_sync, has_pending_catalog_download,
    inspect_local_skill_source_status, is_symlink_or_reparse, load_effective_settings,
    load_skill_rollbacks, load_skill_usage, load_skills_catalog_cache, managed_skill_dir,
    prepare_settings_for_write, project_skill_terminal_rows, random_hex_handle, read_skill_tree,
    reconcile_skill_terminal, remove_skill_rollback_entry, write_settings_json,
};
use super::text::{
    DETAIL_CHUNK_FILES_MAX, DETAIL_CHUNK_MD_BYTES, DETAIL_INLINE_FILES, DETAIL_INLINE_MD_BYTES,
    MAX_AGENTS, MAX_BATCH_FOLDERS, MAX_BATCH_IDS, MAX_DESC_CHARS, MAX_DISPLAY_CHARS,
    MAX_FILE_PATH_CHARS, MAX_FILES, MAX_LICENSE_CHARS, MAX_PATH_CHARS, MAX_SKILL_DESC_CHARS,
    MAX_SKILL_MD_BYTES, MAX_SKILL_TITLE_CHARS, MAX_TITLE_CHARS, MAX_TOOLS, MAX_URL_CHARS,
    builtin_skill_group, catalog_skill_id, display_title, extract_allowed_tools,
    extract_skill_license, find_skill_repo, format_catalog_publisher, has_forbidden_chars,
    home_short, infer_skill_category, infer_skill_scenario, is_hex_prefixed_handle, is_real_agent,
    is_valid_listing_id, is_valid_skill_id, is_valid_skill_name, safe_relative_file_name,
    safe_token, safe_token_label, sanitize_market_multiline, sanitize_market_text,
    sanitize_skill_multiline, sanitize_skill_text, short_version, slice_utf8_chunk,
    strip_frontmatter, summarize_list_description,
};

const SKILL_UNUSED_THRESHOLD_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const RECENT_UPDATE_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const UNDO_GRACE_MS: i64 = 10 * 60 * 1000;
const MAX_UNDO_ENTRIES: usize = 32;

#[derive(Clone, Debug)]
struct StagedSkillUndo {
    profile: PathBuf,
    skill_raw: Value,
    skill: StoredSkill,
    expires_at: i64,
}

fn staged_skill_undos() -> &'static Mutex<HashMap<String, StagedSkillUndo>> {
    static UNDOS: OnceLock<Mutex<HashMap<String, StagedSkillUndo>>> = OnceLock::new();
    UNDOS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Handles top-level `{ "action": "detail", "kind": "builtin-skill", "id": ... }`
/// from the real built-in skill catalog and any materialized `marketplace/kettu-skills/` files.
pub(crate) fn handle_top_builtin_skill_detail(
    profile: &Path,
    settings: &MarketSettings,
    id: &str,
) -> Result<Value, &'static str> {
    let signed_in = profile_account_signed_in(profile, settings);
    let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
    let Some(resolved) = resolve_builtin_skill(profile, settings, &flags, id)? else {
        return Err("not_found");
    };
    let tree = resolved.tree;
    let name = safe_token_label(&tree.name, 80).unwrap_or_else(|| id.to_owned());
    let title_raw = sanitize_market_text(&display_title(&name), MAX_TITLE_CHARS);
    let title = if title_raw.is_empty() {
        name.clone()
    } else {
        title_raw
    };
    let description = sanitize_market_text(&tree.description, MAX_DESC_CHARS);
    let markdown_preview = sanitize_market_multiline(&tree.skill_md, MAX_SKILL_MD_BYTES);
    let files: Vec<Value> = tree
        .files
        .iter()
        .filter_map(|f| {
            let safe_name = safe_relative_file_name(&f.path)?;
            Some(json!({
                "name": safe_name,
                "size": f.size,
            }))
        })
        .collect();
    Ok(json!({
        "action": "detail",
        "kind": "builtin-skill",
        "id": id,
        "missing": false,
        "detail": {
            "kind": "builtin-skill",
            "name": name,
            "title": title,
            "description": description,
            "markdownPreview": markdown_preview,
            "files": files,
            "truncated": tree.truncated,
        }
    }))
}

/// Handles top-level `{ "action": "detail", "kind": "skill", "id": ... }` directly
/// from disk for installed managed skills and unpacked catalog skills.
pub(crate) fn handle_top_skill_detail(
    profile: &Path,
    settings: &MarketSettings,
    id: &str,
) -> Result<Value, &'static str> {
    let tree = resolve_local_skill_tree(profile, settings, id, false)?.ok_or("not_found")?;
    let name = safe_token_label(&tree.name, 80).unwrap_or_else(|| id.to_owned());
    let title_raw = sanitize_market_text(&display_title(&name), MAX_TITLE_CHARS);
    let title = if title_raw.is_empty() {
        name.clone()
    } else {
        title_raw
    };
    let description = sanitize_market_text(&tree.description, MAX_DESC_CHARS);
    let markdown_preview = sanitize_market_multiline(&tree.skill_md, MAX_SKILL_MD_BYTES);
    let files: Vec<Value> = tree
        .files
        .iter()
        .filter_map(|f| {
            let safe_name = safe_relative_file_name(&f.path)?;
            Some(json!({
                "name": safe_name,
                "size": f.size,
            }))
        })
        .collect();
    Ok(json!({
        "action": "detail",
        "kind": "skill",
        "id": id,
        "missing": false,
        "detail": {
            "kind": "skill",
            "name": name,
            "title": title,
            "description": description,
            "markdownPreview": markdown_preview,
            "files": files,
            "truncated": tree.truncated,
        }
    }))
}

/// Dispatches `skills.*` actions.
pub(crate) fn handle_skills_action(
    profile: &Path,
    settings: &MarketSettings,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    assert_skills_action_keys(data, action)?;

    match action {
        "skills.state" => {
            let refresh = match data.get("refresh") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("invalid_request"),
            };
            let reply = handle_skills_state(profile, settings, refresh)?;
            Ok((reply, None))
        }
        "skills.detail" => {
            let kind = data
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(kind, "installed" | "catalog" | "community" | "builtin") {
                return Err("invalid_request");
            }
            let id = parse_skill_id_arg(data.get("id"))?;
            let reply = handle_skill_detail(profile, settings, kind, id)?;
            Ok((reply, None))
        }
        "skills.detailChunk" => {
            let kind = data
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(kind, "installed" | "catalog" | "community" | "builtin") {
                return Err("invalid_request");
            }
            let id = parse_skill_id_arg(data.get("id"))?;
            let md_offset = parse_opt_int_range(data.get("markdownOffset"), 0, MAX_SKILL_MD_BYTES)?;
            let files_offset = parse_opt_int_range(data.get("filesOffset"), 0, MAX_FILES)?;
            let files_limit =
                parse_opt_int_range(data.get("filesLimit"), 1, DETAIL_CHUNK_FILES_MAX)?;
            if md_offset.is_none() && files_offset.is_none() {
                return Err("invalid_request");
            }
            let reply = handle_skill_detail_chunk(
                profile,
                settings,
                kind,
                id,
                md_offset,
                files_offset,
                files_limit,
            )?;
            Ok((reply, None))
        }
        "skills.listTerminal" => {
            let reply = handle_list_terminal(profile, settings)?;
            Ok((reply, None))
        }
        "skills.setEnabled" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            handle_set_enabled(profile, settings, skill_id, enabled)
        }
        "skills.setEnabledBatch" => {
            let skill_ids = parse_skill_id_list(data.get("skillIds"))?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            handle_set_enabled_batch(profile, settings, &skill_ids, enabled)
        }
        "skills.setAgents" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            let agents = parse_agents_choice(data.get("agents"), false)?;
            handle_set_agents(profile, settings, skill_id, &agents)
        }
        "skills.setBuiltinEnabled" => {
            let name = data
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| is_valid_skill_name(s))
                .ok_or("invalid_request")?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            handle_set_builtin_enabled(profile, settings, name, enabled)
        }
        "skills.installCatalog" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            if catalog_skill_id(skill_id).is_none() {
                return Err("invalid_request");
            }
            let _ = parse_agents_choice(data.get("agents"), true)?;
            if let Some(v) = data.get("confirm")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "skills.installCommunity" => {
            if !data
                .get("listingId")
                .and_then(Value::as_str)
                .is_some_and(is_valid_listing_id)
            {
                return Err("invalid_request");
            }
            let _ = parse_agents_choice(data.get("agents"), true)?;
            if let Some(v) = data.get("confirm")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            if !settings.cloud_enabled || settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "skills.inspectGithub" => {
            validate_github_url_input(data.get("url"))?;
            Err("request_failed")
        }
        "skills.installGithub" => {
            validate_github_url_input(data.get("url"))?;
            let _ = parse_agents_choice(data.get("agents"), true)?;
            if !data.get("confirm").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "skills.inspectLocal" => {
            let paths = if let Some(folders) = data.get("folders") {
                parse_path_list(folders, MAX_BATCH_FOLDERS)?
            } else {
                vec![parse_path_input(data.get("path"))?]
            };
            let reply = handle_inspect_local(settings, &paths)?;
            Ok((reply, None))
        }
        "skills.installLocal" => {
            let folders = parse_path_list(
                data.get("folders").ok_or("invalid_request")?,
                MAX_BATCH_FOLDERS,
            )?;
            let agents = parse_agents_choice(data.get("agents"), true)?;
            validate_conflict_strategy(data.get("conflict"))?;
            let conflict = data
                .get("conflict")
                .and_then(Value::as_str)
                .unwrap_or("check");
            let new_name = match data.get("newName") {
                None => None,
                Some(v) => {
                    let s = v
                        .as_str()
                        .filter(|n| is_valid_skill_name(n))
                        .ok_or("invalid_request")?;
                    Some(s)
                }
            };
            let confirmed = data
                .get("confirm")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            if !confirmed {
                return Err("operation_restricted");
            }
            handle_install_local(profile, settings, &folders, &agents, conflict, new_name)
        }
        "skills.importExternal" => {
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "extskill_") {
                return Err("invalid_request");
            }
            let _ = parse_agents_choice(data.get("agents"), true)?;
            validate_conflict_strategy(data.get("conflict"))?;
            if let Some(new_name) = data.get("newName")
                && !new_name.as_str().is_some_and(is_valid_skill_name)
            {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("not_found")
        }
        "skills.importExternalAll" => {
            let _ = parse_agents_choice(data.get("agents"), true)?;
            if let Some(conflict) = data.get("conflict")
                && !matches!(conflict.as_str(), Some("replace" | "rename"))
            {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("not_found")
        }
        "skills.localSources" => {
            let filter_ids = if let Some(ids) = data.get("skillIds") {
                let arr = ids.as_array().ok_or("invalid_request")?;
                if arr.len() > MAX_BATCH_IDS {
                    return Err("invalid_request");
                }
                let mut set = HashSet::with_capacity(arr.len());
                for item in arr {
                    set.insert(parse_skill_id_arg(Some(item))?.to_owned());
                }
                Some(set)
            } else {
                None
            };
            let reply = handle_local_sources(profile, settings, filter_ids.as_ref());
            Ok((reply, None))
        }
        "skills.syncLocal" => {
            let items = data
                .get("items")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if items.is_empty() || items.len() > MAX_BATCH_IDS {
                return Err("invalid_request");
            }
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let obj = item.as_object().ok_or("invalid_request")?;
                for key in obj.keys() {
                    if key != "id" && key != "confirmed" {
                        return Err("unexpected_field");
                    }
                }
                let id = parse_skill_id_arg(obj.get("id"))?.to_owned();
                let confirmed = match obj.get("confirmed") {
                    None => None,
                    Some(conf) => {
                        let s = conf.as_str().ok_or("invalid_request")?;
                        Some(safe_token(s, 256).ok_or("invalid_request")?)
                    }
                };
                parsed.push((id, confirmed));
            }
            handle_sync_local(profile, settings, &parsed)
        }
        "skills.setTerminalSync" => {
            let agent_id = data
                .get("agentId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let on = data
                .get("on")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            if !is_real_agent(agent_id) {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            let rows = reconcile_skill_terminal(profile, settings, Some((agent_id, on)))?;
            Ok((
                json!({
                    "action": "skills.setTerminalSync",
                    "rows": rows,
                }),
                None,
            ))
        }
        "skills.checkUpdates" => {
            if let Some(ids) = data.get("skillIds") {
                let arr = ids.as_array().ok_or("invalid_request")?;
                if arr.len() > MAX_BATCH_IDS {
                    return Err("invalid_request");
                }
                for item in arr {
                    parse_skill_id_arg(Some(item))?;
                }
            }
            Err("request_failed")
        }
        "skills.update" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            let existing = settings
                .skills
                .iter()
                .find(|s| s.id == skill_id)
                .ok_or("not_found")?;
            if existing.is_plugin() || existing.source == "local" || settings.hosting_enabled {
                return Err("operation_restricted");
            }
            if existing.source == "kettu" && !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "skills.reload" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            handle_reload_skill(profile, settings, skill_id)
        }
        "skills.rollBack" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            handle_roll_back_skill(profile, settings, skill_id)
        }
        "skills.uninstall" => {
            let skill_id = parse_skill_id_arg(data.get("skillId"))?;
            let confirmed = data
                .get("confirm")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            if !confirmed {
                return Err("operation_restricted");
            }
            handle_uninstall_skill(profile, settings, skill_id)
        }
        "skills.undoUninstall" => {
            let token = data
                .get("undoToken")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(token, "skillundo_") {
                return Err("invalid_request");
            }
            handle_undo_uninstall_skill(profile, settings, token)
        }
        _ => Err("invalid_request"),
    }
}

// ---------------------------------------------------------------------------
// Offline skill detail & chunking
// ---------------------------------------------------------------------------

fn handle_skills_state(
    profile: &Path,
    settings: &MarketSettings,
    refresh: bool,
) -> Result<Value, &'static str> {
    let catalog_cache = load_skills_catalog_cache(profile)?;
    let usage_data = load_skill_usage(profile)?;
    let rollbacks = load_skill_rollbacks(profile)?;
    let now_ms = current_epoch_ms();
    let signed_in = profile_account_signed_in(profile, settings);
    let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;

    let enabled_agent_ids: Vec<&str> = settings.agents.iter().map(|a| a.id.as_str()).collect();
    let mut local_changed_count = 0usize;
    let installed: Vec<Value> = settings
        .skills
        .iter()
        .map(|skill| {
            let local_src = if skill.source == "local" {
                let status = inspect_local_skill_source_status(profile, skill);
                if status["state"] == "changed" {
                    local_changed_count += 1;
                }
                Some(status)
            } else {
                None
            };
            project_installed_skill(
                skill,
                catalog_cache.get(&skill.id),
                &enabled_agent_ids,
                &usage_data,
                &rollbacks,
                local_src,
                now_ms,
            )
        })
        .collect();
    let unused_count = installed
        .iter()
        .filter(|item| item["usage"]["unusedIn30Days"].as_bool() == Some(true))
        .count();
    let builtin = builtin_skills_wire(settings, &flags);
    let terminal = project_skill_terminal_rows(profile, settings)?;
    let recent_updates: Vec<Value> = rollbacks
        .iter()
        .filter(|entry| {
            !entry.id.starts_with("plugin:")
                && is_within_recent_update_window(entry.updated_at, now_ms)
        })
        .map(|entry| {
            json!({
                "id": entry.id,
                "name": entry.name,
                "fromVersion": short_version(entry.from_version.as_deref()),
                "toVersion": short_version(entry.to_version.as_deref()),
                "updatedAt": entry.updated_at,
                "automatic": entry.automatic,
            })
        })
        .collect();

    Ok(json!({
        "action": "skills.state",
        "generatedAt": now_ms,
        "cloudEnabled": settings.cloud_enabled,
        "canEdit": !settings.hosting_enabled,
        "trackedSince": usage_data.tracked_since,
        "unusedCount": unused_count,
        "updatesCount": 0,
        "rollbacksCount": recent_updates.len(),
        "localChangedCount": local_changed_count,
        "installed": installed,
        "builtin": builtin,
        "external": [],
        "terminal": terminal,
        "recentUpdates": recent_updates,
        "agents": project_agent_options(&settings.agents),
        "errors": {
            "catalog": refresh,
            "usage": false,
            "terminal": false,
            "builtin": false,
            "localSources": false,
        },
    }))
}

fn handle_skill_detail(
    profile: &Path,
    settings: &MarketSettings,
    kind: &str,
    id: &str,
) -> Result<Value, &'static str> {
    if kind == "builtin" {
        if !is_valid_skill_name(id) {
            return Err("invalid_request");
        }
        let signed_in = profile_account_signed_in(profile, settings);
        let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
        let Some(resolved) = resolve_builtin_skill(profile, settings, &flags, id)? else {
            return Ok(missing_skill_detail(kind, id, &settings.agents));
        };
        let staged = stage_detail_content(Some(&resolved.tree));
        let allowed_tools = extract_allowed_tools(&resolved.tree.skill_md);
        let title = resolved.wire["title"]
            .as_str()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| display_title(id));
        let description = resolved.wire["description"]
            .as_str()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                sanitize_skill_text(&resolved.tree.description, MAX_SKILL_DESC_CHARS)
            });
        return Ok(json!({
            "action": "skills.detail",
            "kind": "builtin",
            "id": id,
            "missing": false,
            "name": id,
            "title": title,
            "description": description,
            "publisher": "Kettu",
            "official": true,
            "trust": "official",
            "sourceKind": "builtin",
            "sourceLabel": "Built into Oinas",
            "version": Value::Null,
            "license": Value::Null,
            "allowedTools": allowed_tools,
            "markdown": staged.markdown,
            "markdownTotalBytes": staged.markdown_total_bytes,
            "markdownLoadedBytes": staged.markdown_loaded_bytes,
            "hasMoreMarkdown": staged.has_more_markdown,
            "about": Value::Null,
            "files": staged.files,
            "filesTotalCount": staged.files_total_count,
            "hasMoreFiles": staged.has_more_files,
            "truncated": staged.truncated,
            "installed": Value::Null,
            "builtin": resolved.wire,
            "nameConflict": Value::Null,
            "asksBeforeInstall": false,
            "canInstall": false,
            "update": Value::Null,
            "recentUpdate": Value::Null,
            "localSource": Value::Null,
            "agents": project_agent_options(&settings.agents),
        }));
    }
    if kind == "community" {
        if !is_valid_listing_id(id) {
            return Err("invalid_request");
        }
        if !settings.cloud_enabled {
            return Err("operation_restricted");
        }
        return Err("request_failed");
    }
    if kind == "catalog" && catalog_skill_id(id).is_none() {
        return Err("invalid_request");
    }

    let matched_kept = settings.skills.iter().find(|s| s.id == id);
    let catalog_cache = load_skills_catalog_cache(profile)?;
    let cat = catalog_cache.get(id);
    if matched_kept.is_none() && cat.is_none() {
        return Ok(missing_skill_detail(kind, id, &settings.agents));
    }

    let usage_data = load_skill_usage(profile)?;
    let rollbacks = load_skill_rollbacks(profile)?;
    let now_ms = current_epoch_ms();

    let tree = if let Some(kept) = matched_kept {
        read_skill_tree(&managed_skill_dir(profile, kept))?
    } else if let Some(c) = cat {
        read_cached_catalog_tree(profile, c)?
    } else {
        None
    };

    let local_source_val = matched_kept
        .filter(|s| s.source == "local")
        .map(|s| inspect_local_skill_source_status(profile, s));

    let enabled_agent_ids: Vec<&str> = settings.agents.iter().map(|a| a.id.as_str()).collect();
    let installed_wire = matched_kept.map(|kept| {
        project_installed_skill(
            kept,
            cat,
            &enabled_agent_ids,
            &usage_data,
            &rollbacks,
            local_source_val.clone(),
            now_ms,
        )
    });

    let name = matched_kept
        .map(|s| s.name.as_str())
        .or_else(|| cat.map(|c| c.name.as_str()))
        .unwrap_or(id);

    let repo_meta = cat.and_then(|c| find_skill_repo(&c.repository));
    let trust = repo_meta.map(|m| m.trust).unwrap_or("community");
    let official = trust == "official";

    let allowed_tools: Vec<String> = if let Some(c) = cat {
        c.allowed_tools
            .iter()
            .filter_map(|t| safe_token(t, 200))
            .take(MAX_TOOLS)
            .collect()
    } else if let Some(t) = tree.as_ref() {
        extract_allowed_tools(&t.skill_md)
    } else {
        Vec::new()
    };

    let license = cat
        .and_then(|c| c.license.as_deref())
        .and_then(|l| safe_token(l, MAX_LICENSE_CHARS))
        .or_else(|| {
            tree.as_ref()
                .and_then(|t| extract_skill_license(&t.skill_md))
        });

    let name_conflict = if matched_kept.is_none()
        && let Some(c) = cat
    {
        settings
            .skills
            .iter()
            .find(|s| s.name == c.name && s.id != c.id)
            .map(|existing| {
                json!({
                    "id": existing.id,
                    "name": existing.name,
                    "originLabel": format_origin_label(existing, &catalog_cache),
                })
            })
    } else {
        None
    };

    let staged = stage_detail_content(tree.as_ref());
    let source_kind = matched_kept.map(|s| s.source.as_str()).unwrap_or("catalog");
    let source_label = if let Some(meta) = repo_meta {
        let formatted = format_catalog_publisher(meta.publisher);
        if formatted.is_empty() {
            meta.publisher.to_owned()
        } else {
            formatted
        }
    } else if let Some(ref inst) = installed_wire {
        inst["originLabel"].as_str().unwrap_or("").to_owned()
    } else {
        String::new()
    };

    let title = installed_wire
        .as_ref()
        .and_then(|v| v["title"].as_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| display_title(name));
    let raw_desc = cat
        .map(|c| c.description.as_str())
        .or_else(|| matched_kept.map(|s| s.description.as_str()))
        .unwrap_or("");
    let description = sanitize_skill_text(raw_desc, MAX_SKILL_DESC_CHARS);
    let publisher = installed_wire
        .as_ref()
        .and_then(|v| v["publisher"].as_str())
        .map(ToOwned::to_owned)
        .or_else(|| {
            repo_meta.map(|m| {
                let p = format_catalog_publisher(m.publisher);
                if p.is_empty() {
                    m.publisher.to_owned()
                } else {
                    p
                }
            })
        })
        .unwrap_or_else(|| "Skill".to_owned());

    let version = short_version(
        matched_kept
            .and_then(|s| s.version.as_deref())
            .or_else(|| cat.and_then(|c| c.commit.as_deref())),
    );
    let asks_before_install = source_kind != "plugin"
        && (matches!(source_kind, "github" | "local")
            || trust == "community"
            || !allowed_tools.is_empty());
    let can_install = !settings.hosting_enabled
        && matched_kept.is_none()
        && cat.is_some()
        && name_conflict.is_none();
    let recent_update = installed_wire
        .as_ref()
        .map(|v| v["recentUpdate"].clone())
        .unwrap_or(Value::Null);

    Ok(json!({
        "action": "skills.detail",
        "kind": kind,
        "id": id,
        "missing": false,
        "name": name,
        "title": title,
        "description": description,
        "publisher": publisher,
        "official": official,
        "trust": trust,
        "sourceKind": source_kind,
        "sourceLabel": source_label,
        "version": version,
        "license": license,
        "allowedTools": allowed_tools,
        "markdown": staged.markdown,
        "markdownTotalBytes": staged.markdown_total_bytes,
        "markdownLoadedBytes": staged.markdown_loaded_bytes,
        "hasMoreMarkdown": staged.has_more_markdown,
        "about": Value::Null,
        "files": staged.files,
        "filesTotalCount": staged.files_total_count,
        "hasMoreFiles": staged.has_more_files,
        "truncated": staged.truncated,
        "installed": installed_wire,
        "builtin": Value::Null,
        "nameConflict": name_conflict,
        "asksBeforeInstall": asks_before_install,
        "canInstall": can_install,
        "update": Value::Null,
        "recentUpdate": recent_update,
        "localSource": local_source_val.unwrap_or(Value::Null),
        "agents": project_agent_options(&settings.agents),
    }))
}

fn handle_skill_detail_chunk(
    profile: &Path,
    settings: &MarketSettings,
    kind: &str,
    id: &str,
    markdown_offset: Option<usize>,
    files_offset: Option<usize>,
    files_limit: Option<usize>,
) -> Result<Value, &'static str> {
    let tree = if kind == "builtin" {
        if !is_valid_skill_name(id) {
            return Err("invalid_request");
        }
        let signed_in = profile_account_signed_in(profile, settings);
        let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
        resolve_builtin_skill(profile, settings, &flags, id)?
            .ok_or("not_found")?
            .tree
    } else {
        if kind == "community" {
            if !is_valid_listing_id(id) {
                return Err("invalid_request");
            }
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            return Err("request_failed");
        }
        if kind == "catalog" && catalog_skill_id(id).is_none() {
            return Err("invalid_request");
        }
        resolve_local_skill_tree(profile, settings, id, kind == "catalog")?.ok_or("not_found")?
    };

    let body_raw = strip_frontmatter(&tree.skill_md);
    let (md_clean, md_bytes, md_trunc) = sanitize_skill_multiline(body_raw, MAX_SKILL_MD_BYTES);
    let (all_files, files_trunc) = project_skill_files(&tree.files);
    let truncated = md_trunc || files_trunc || tree.truncated;

    let (md_chunk, md_offset_out, md_loaded_bytes) = if let Some(offset) = markdown_offset {
        let clamped = offset.min(md_bytes);
        let (chunk, end_byte) = slice_utf8_chunk(&md_clean, clamped, DETAIL_CHUNK_MD_BYTES);
        (chunk, clamped, end_byte)
    } else {
        (String::new(), md_bytes, md_bytes)
    };

    let (files_slice, files_offset_out) = if let Some(offset) = files_offset {
        let clamped = offset.min(all_files.len());
        let limit = files_limit
            .unwrap_or(DETAIL_INLINE_FILES)
            .clamp(1, DETAIL_CHUNK_FILES_MAX);
        let end = (clamped + limit).min(all_files.len());
        (all_files[clamped..end].to_vec(), clamped)
    } else {
        (Vec::new(), all_files.len())
    };

    let has_more_files = files_offset_out + files_slice.len() < all_files.len();
    let files_json: Vec<Value> = files_slice
        .into_iter()
        .map(|(path, size)| json!({ "path": path, "size": size }))
        .collect();

    Ok(json!({
        "action": "skills.detailChunk",
        "kind": kind,
        "id": id,
        "markdownChunk": md_chunk,
        "markdownOffset": md_offset_out,
        "markdownLoadedBytes": md_loaded_bytes,
        "markdownTotalBytes": md_bytes,
        "hasMoreMarkdown": md_loaded_bytes < md_bytes,
        "files": files_json,
        "filesOffset": files_offset_out,
        "filesTotalCount": all_files.len(),
        "hasMoreFiles": has_more_files,
        "truncated": truncated,
    }))
}

fn resolve_local_skill_tree(
    profile: &Path,
    settings: &MarketSettings,
    id: &str,
    catalog_only: bool,
) -> Result<Option<SkillTree>, &'static str> {
    if !catalog_only
        && let Some(kept) = settings.skills.iter().find(|s| s.id == id)
        && let Some(tree) = read_skill_tree(&managed_skill_dir(profile, kept))?
    {
        return Ok(Some(tree));
    }
    let catalog_cache = load_skills_catalog_cache(profile)?;
    if let Some(cat) = catalog_cache.get(id) {
        return read_cached_catalog_tree(profile, cat);
    }
    Ok(None)
}

fn read_cached_catalog_tree(
    profile: &Path,
    cat: &CachedCatalogSkill,
) -> Result<Option<SkillTree>, &'static str> {
    let Some(dir_name) = cat.dir.as_deref() else {
        return Ok(None);
    };
    let Some((owner, repo)) = cat.repository.split_once('/') else {
        return Ok(None);
    };
    let skill_dir = cached_catalog_skill_dir(profile, owner, repo, dir_name, &cat.name);
    if has_pending_catalog_download(&skill_dir)? {
        return Ok(None);
    }
    read_skill_tree(&skill_dir)
}

struct StagedDetailContent {
    markdown: String,
    markdown_total_bytes: usize,
    markdown_loaded_bytes: usize,
    has_more_markdown: bool,
    files: Vec<Value>,
    files_total_count: usize,
    has_more_files: bool,
    truncated: bool,
}

fn stage_detail_content(tree: Option<&SkillTree>) -> StagedDetailContent {
    let raw_md = tree.map(|t| t.skill_md.as_str()).unwrap_or("");
    let body_raw = strip_frontmatter(raw_md);
    let (md_clean, md_bytes, md_trunc) = sanitize_skill_multiline(body_raw, MAX_SKILL_MD_BYTES);
    let (all_files, files_trunc) = tree
        .map(|t| project_skill_files(&t.files))
        .unwrap_or_else(|| (Vec::new(), false));
    let truncated = md_trunc || files_trunc || tree.is_some_and(|t| t.truncated);

    let (md_initial, md_loaded) = if md_bytes > DETAIL_INLINE_MD_BYTES {
        slice_utf8_chunk(&md_clean, 0, DETAIL_INLINE_MD_BYTES)
    } else {
        (md_clean, md_bytes)
    };
    let initial_files: Vec<Value> = all_files
        .iter()
        .take(DETAIL_INLINE_FILES)
        .map(|(path, size)| json!({ "path": path, "size": size }))
        .collect();
    let has_more_files = initial_files.len() < all_files.len();

    StagedDetailContent {
        markdown: md_initial,
        markdown_total_bytes: md_bytes,
        markdown_loaded_bytes: md_loaded,
        has_more_markdown: md_loaded < md_bytes,
        files: initial_files,
        files_total_count: all_files.len(),
        has_more_files,
        truncated,
    }
}

fn project_skill_files(files: &[super::storage::SkillFileEntry]) -> (Vec<(String, u64)>, bool) {
    let truncated = files.len() > MAX_FILES;
    let mut out = Vec::new();
    for entry in files.iter().take(MAX_FILES) {
        let clean = entry.path.trim().replace('\\', "/");
        if clean.is_empty() || clean.len() > MAX_FILE_PATH_CHARS || has_forbidden_chars(&clean) {
            continue;
        }
        out.push((clean, entry.size));
    }
    (out, truncated)
}

fn project_agent_options(agents: &[AgentOption]) -> Vec<Value> {
    agents
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "harness": a.harness,
                "name": a.name,
            })
        })
        .collect()
}

fn missing_skill_detail(kind: &str, id: &str, agents: &[AgentOption]) -> Value {
    let source_kind = match kind {
        "builtin" => "builtin",
        "community" => "kettu",
        _ => "catalog",
    };
    json!({
        "action": "skills.detail",
        "kind": kind,
        "id": id,
        "missing": true,
        "name": id,
        "title": id,
        "description": "",
        "publisher": "",
        "official": false,
        "trust": "community",
        "sourceKind": source_kind,
        "sourceLabel": "",
        "version": Value::Null,
        "license": Value::Null,
        "allowedTools": [],
        "markdown": "",
        "markdownTotalBytes": 0,
        "markdownLoadedBytes": 0,
        "hasMoreMarkdown": false,
        "about": Value::Null,
        "files": [],
        "filesTotalCount": 0,
        "hasMoreFiles": false,
        "truncated": false,
        "installed": Value::Null,
        "builtin": Value::Null,
        "nameConflict": Value::Null,
        "asksBeforeInstall": false,
        "canInstall": false,
        "update": Value::Null,
        "recentUpdate": Value::Null,
        "localSource": Value::Null,
        "agents": project_agent_options(agents),
    })
}

fn project_installed_skill(
    skill: &StoredSkill,
    cat: Option<&CachedCatalogSkill>,
    enabled_agents: &[&str],
    usage_data: &SkillUsageData,
    rollbacks: &[SkillRollbackEntry],
    local_source: Option<Value>,
    now_ms: i64,
) -> Value {
    let repo_meta = cat.and_then(|c| find_skill_repo(&c.repository));
    let (publisher, verified) = if let Some(meta) = repo_meta {
        let p = format_catalog_publisher(meta.publisher);
        (
            if p.is_empty() {
                meta.publisher.to_owned()
            } else {
                p
            },
            matches!(meta.trust, "official" | "verified"),
        )
    } else if skill.source == "catalog" {
        let owner = catalog_skill_id(&skill.id)
            .and_then(|(repo, _)| repo.split('/').next())
            .unwrap_or("");
        let p = format_catalog_publisher(owner);
        (
            if p.is_empty() {
                if owner.is_empty() {
                    "Catalog".to_owned()
                } else {
                    owner.to_owned()
                }
            } else {
                p
            },
            false,
        )
    } else if skill.source == "kettu" {
        let p = skill
            .origin
            .strip_prefix('@')
            .and_then(|rest| rest.split('/').next())
            .filter(|h| !h.is_empty())
            .map(|h| format!("@{h}"))
            .unwrap_or_else(|| "Kettu Marketplace".to_owned());
        (p, false)
    } else if skill.source == "github" {
        let lower = skill.origin.to_ascii_lowercase();
        let owner = lower
            .find("github.com/")
            .and_then(|idx| skill.origin[idx + "github.com/".len()..].split('/').next())
            .unwrap_or("");
        let p = format_catalog_publisher(owner);
        (
            if p.is_empty() {
                if owner.is_empty() {
                    "GitHub".to_owned()
                } else {
                    owner.to_owned()
                }
            } else {
                p
            },
            false,
        )
    } else if skill.source == "plugin" {
        let p = sanitize_skill_text(&skill.origin, MAX_DISPLAY_CHARS);
        (if p.is_empty() { "Plugin".to_owned() } else { p }, false)
    } else {
        ("You".to_owned(), false)
    };

    let use_group = if let Some(c) = cat {
        let fallback = repo_meta.map(|m| m.category).unwrap_or("development");
        let category = infer_skill_category(&c.name, &c.description, fallback);
        infer_skill_scenario(&c.name, &c.description, Some(category))
    } else {
        "other"
    };

    let usage = evaluate_skill_usage(
        skill,
        usage_data.usage.get(&skill.id).copied(),
        enabled_agents,
        now_ms,
        usage_data.tracked_since,
    );

    let recent_update = rollbacks
        .iter()
        .find(|entry| {
            entry.id == skill.id && is_within_recent_update_window(entry.updated_at, now_ms)
        })
        .map(|entry| {
            json!({
                "id": entry.id,
                "name": entry.name,
                "fromVersion": short_version(entry.from_version.as_deref()),
                "toVersion": short_version(entry.to_version.as_deref()),
                "updatedAt": entry.updated_at,
                "automatic": entry.automatic,
            })
        });

    let from_plugin = skill.is_plugin();
    let title_raw = skill
        .display_name
        .clone()
        .unwrap_or_else(|| display_title(&skill.name));
    let title_clean = sanitize_skill_text(&title_raw, MAX_SKILL_TITLE_CHARS);
    let title = if title_clean.is_empty() {
        skill.name.clone()
    } else {
        title_clean
    };
    let summarized = summarize_list_description(&skill.description);
    let desc_input = if summarized.is_empty() {
        skill.description.as_str()
    } else {
        summarized.as_str()
    };
    let description = sanitize_skill_text(desc_input, MAX_SKILL_DESC_CHARS);
    let agents_json = match &skill.agents {
        SkillAgents::All => Value::String("all".to_owned()),
        SkillAgents::List(list) => json!(list),
    };
    let pub_clean = sanitize_skill_text(&publisher, MAX_DISPLAY_CHARS);
    let publisher_out = if pub_clean.is_empty() {
        "Skill".to_owned()
    } else {
        pub_clean
    };

    let origin_label = format_origin_label_single(skill, cat);

    json!({
        "id": skill.id,
        "name": skill.name,
        "title": title,
        "description": description,
        "source": skill.source,
        "originLabel": origin_label,
        "version": short_version(skill.version.as_deref()),
        "rawVersion": skill.version,
        "agents": agents_json,
        "on": skill.on,
        "canRemove": !from_plugin,
        "canUpdate": !from_plugin && skill.source != "local",
        "canReload": !from_plugin,
        "publisher": publisher_out,
        "verified": verified,
        "useGroup": use_group,
        "usage": usage,
        "update": Value::Null,
        "recentUpdate": recent_update,
        "localSource": local_source.unwrap_or(Value::Null),
    })
}

fn format_origin_label(
    skill: &StoredSkill,
    catalog: &HashMap<String, CachedCatalogSkill>,
) -> String {
    format_origin_label_single(skill, catalog.get(&skill.id))
}

fn format_origin_label_single(skill: &StoredSkill, cat: Option<&CachedCatalogSkill>) -> String {
    match skill.source.as_str() {
        "catalog" => {
            if let Some(c) = cat
                && let Some(meta) = find_skill_repo(&c.repository)
            {
                let p = format_catalog_publisher(meta.publisher);
                return if p.is_empty() {
                    meta.publisher.to_owned()
                } else {
                    p
                };
            }
            if let Some((repo, _)) = catalog_skill_id(&skill.id) {
                return repo.to_owned();
            }
            skill.origin.clone()
        }
        "github" => {
            let lower = skill.origin.to_ascii_lowercase();
            if let Some(idx) = lower.find("github.com/") {
                let tail = skill.origin[idx + "github.com/".len()..].trim_end_matches('/');
                let parts: Vec<&str> = tail.split('/').filter(|p| !p.is_empty()).collect();
                if parts.len() >= 2 {
                    return format!("{}/{}", parts[0], parts[1].trim_end_matches(".git"));
                }
            }
            "GitHub".to_owned()
        }
        "kettu" => {
            let s = sanitize_skill_text(&skill.origin, MAX_DISPLAY_CHARS);
            if s.is_empty() {
                "Kettu Marketplace".to_owned()
            } else {
                s
            }
        }
        "plugin" => {
            let s = sanitize_skill_text(&skill.origin, MAX_DISPLAY_CHARS);
            if s.is_empty() { "Plugin".to_owned() } else { s }
        }
        _ => {
            if skill.origin.is_empty() {
                "Local folder".to_owned()
            } else {
                home_short(&skill.origin)
            }
        }
    }
}

fn is_harness_skill_usage_observable(agent_id: &str) -> bool {
    harness_of(agent_id) != "codex"
}

fn evaluate_skill_usage(
    skill: &StoredSkill,
    entry: Option<super::storage::SkillUsageEntry>,
    enabled_agents: &[&str],
    now_ms: i64,
    tracked_since: Option<i64>,
) -> Value {
    let observable = match &skill.agents {
        SkillAgents::List(list) if !list.is_empty() => {
            list.iter().any(|id| is_harness_skill_usage_observable(id))
        }
        SkillAgents::List(_) => true,
        SkillAgents::All => {
            if enabled_agents.is_empty() {
                true
            } else {
                enabled_agents
                    .iter()
                    .any(|id| is_harness_skill_usage_observable(id))
            }
        }
    };

    if !skill.on {
        return json!({
            "observable": observable,
            "kind": "off",
            "unusedIn30Days": false,
            "lastUsedAt": entry.and_then(|e| e.last_used_at),
            "disabledAt": entry.and_then(|e| e.disabled_at),
        });
    }

    if !observable {
        return json!({
            "observable": false,
            "kind": "unknown",
            "unusedIn30Days": false,
            "lastUsedAt": Value::Null,
            "disabledAt": Value::Null,
        });
    }

    if let Some(last_used_at) = entry.and_then(|e| e.last_used_at) {
        let stale = now_ms.saturating_sub(last_used_at) >= SKILL_UNUSED_THRESHOLD_MS;
        return json!({
            "observable": true,
            "kind": if stale { "stale" } else { "used" },
            "unusedIn30Days": stale,
            "lastUsedAt": last_used_at,
            "disabledAt": Value::Null,
        });
    }

    let since = entry
        .map(|e| e.first_seen_at)
        .or(tracked_since)
        .unwrap_or(now_ms);
    let never_stale = now_ms.saturating_sub(since) >= SKILL_UNUSED_THRESHOLD_MS;
    json!({
        "observable": true,
        "kind": if never_stale { "never_stale" } else { "never_fresh" },
        "unusedIn30Days": never_stale,
        "lastUsedAt": Value::Null,
        "disabledAt": Value::Null,
    })
}

fn is_within_recent_update_window(updated_at: i64, now_ms: i64) -> bool {
    let age = now_ms.saturating_sub(updated_at);
    (-60_000..=RECENT_UPDATE_WINDOW_MS).contains(&age)
}

// ---------------------------------------------------------------------------
// Local terminal rows (`skills.listTerminal`) and auto-sync helper
// ---------------------------------------------------------------------------

fn handle_list_terminal(profile: &Path, settings: &MarketSettings) -> Result<Value, &'static str> {
    if current_home_dir_opt().is_none() {
        return Err("request_failed");
    }
    let rows = project_skill_terminal_rows(profile, settings)?;
    Ok(json!({
        "action": "skills.listTerminal",
        "rows": rows,
    }))
}

fn sync_terminal_if_active(profile: &Path, next_raw: &Value) -> Result<(), &'static str> {
    if has_active_skill_terminal_sync(profile)? {
        let updated = load_effective_settings(profile, next_raw)?;
        let _ = reconcile_skill_terminal(profile, &updated, None)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Safe persisted edits (`skills.setEnabled`, `setEnabledBatch`, `setAgents`, `setBuiltinEnabled`)
// ---------------------------------------------------------------------------

fn handle_set_enabled(
    profile: &Path,
    settings: &MarketSettings,
    skill_id: &str,
    enabled: bool,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;

    let mut found = false;
    for entry in arr.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) != Some(skill_id) {
            continue;
        }
        let is_plugin = obj.get("source").and_then(Value::as_str) == Some("plugin")
            || skill_id.starts_with("plugin:");
        if is_plugin {
            return Err("operation_restricted");
        }
        obj.insert("on".to_owned(), Value::Bool(enabled));
        found = true;
        break;
    }
    if !found {
        return Err("not_found");
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;
    Ok((
        json!({
            "action": "skills.setEnabled",
            "skillId": skill_id,
            "enabled": enabled,
        }),
        Some(next_val),
    ))
}

fn handle_set_enabled_batch(
    profile: &Path,
    settings: &MarketSettings,
    skill_ids: &[String],
    enabled: bool,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let id_set: HashSet<&str> = skill_ids.iter().map(String::as_str).collect();

    let mut changed_count = 0usize;
    if let Some(arr) = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
    {
        for entry in arr.iter_mut() {
            let Some(obj) = entry.as_object_mut() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !id_set.contains(id) {
                continue;
            }
            let is_plugin = obj.get("source").and_then(Value::as_str) == Some("plugin")
                || id.starts_with("plugin:");
            if is_plugin {
                continue;
            }
            let cur_on = obj.get("on").and_then(Value::as_bool).unwrap_or(false);
            if cur_on != enabled {
                obj.insert("on".to_owned(), Value::Bool(enabled));
                changed_count += 1;
            }
        }
    }

    if changed_count == 0 {
        return Ok((
            json!({
                "action": "skills.setEnabledBatch",
                "enabled": enabled,
                "changedCount": 0,
            }),
            None,
        ));
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;
    Ok((
        json!({
            "action": "skills.setEnabledBatch",
            "enabled": enabled,
            "changedCount": changed_count,
        }),
        Some(next_val),
    ))
}

fn handle_set_agents(
    profile: &Path,
    settings: &MarketSettings,
    skill_id: &str,
    agents: &SkillAgents,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;

    let agents_val = match agents {
        SkillAgents::All => Value::String("all".to_owned()),
        SkillAgents::List(list) => json!(list),
    };

    let mut found = false;
    for entry in arr.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) != Some(skill_id) {
            continue;
        }
        obj.insert("agents".to_owned(), agents_val.clone());
        found = true;
        break;
    }
    if !found {
        return Err("not_found");
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;
    Ok((
        json!({
            "action": "skills.setAgents",
            "skillId": skill_id,
            "agents": agents_val,
        }),
        Some(next_val),
    ))
}

pub(crate) fn apply_set_builtin_skill_enabled(
    profile: &Path,
    settings: &MarketSettings,
    name: &str,
    enabled: bool,
) -> Result<Value, &'static str> {
    let Some(group) = builtin_skill_group(name) else {
        return Err("not_found");
    };
    let signed_in = profile_account_signed_in(profile, settings);
    let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
    let eff_disabled = effective_disabled_groups(settings, &flags);
    if eff_disabled.contains(group) {
        return Err("operation_restricted");
    }

    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let mp = next_raw
        .entry("marketplace".to_owned())
        .or_insert_with(|| json!({ "mcp": [], "skills": [] }));
    let mp_obj = mp.as_object_mut().ok_or("request_failed")?;
    if !mp_obj.contains_key("mcp") {
        mp_obj.insert("mcp".to_owned(), json!([]));
    }
    if !mp_obj.contains_key("skills") {
        mp_obj.insert("skills".to_owned(), json!([]));
    }

    let mut off: Vec<String> = settings.disabled_builtin_skills.clone();
    if enabled {
        off.retain(|item| item != name);
    } else if !off.iter().any(|item| item == name) {
        off.push(name.to_owned());
    }
    if off.is_empty() {
        mp_obj.remove("disabledBuiltinSkills");
    } else {
        mp_obj.insert("disabledBuiltinSkills".to_owned(), json!(off));
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    Ok(next_val)
}

fn handle_set_builtin_enabled(
    profile: &Path,
    settings: &MarketSettings,
    name: &str,
    enabled: bool,
) -> Result<(Value, Option<Value>), &'static str> {
    let next_val = apply_set_builtin_skill_enabled(profile, settings, name, enabled)?;
    Ok((
        json!({
            "action": "skills.setBuiltinEnabled",
            "name": name,
            "enabled": enabled,
        }),
        Some(next_val),
    ))
}

// ---------------------------------------------------------------------------
// Local skill operations: localSources, syncLocal, inspectLocal, installLocal,
// reload, rollBack, uninstall, undoUninstall
// ---------------------------------------------------------------------------

fn handle_local_sources(
    profile: &Path,
    settings: &MarketSettings,
    filter_ids: Option<&HashSet<String>>,
) -> Value {
    let mut sources = Map::new();
    for skill in &settings.skills {
        if skill.source != "local" {
            continue;
        }
        if let Some(ids) = filter_ids
            && !ids.contains(&skill.id)
        {
            continue;
        }
        sources.insert(
            skill.id.clone(),
            inspect_local_skill_source_status(profile, skill),
        );
    }
    json!({
        "action": "skills.localSources",
        "sources": Value::Object(sources),
    })
}

fn sync_tools_digest(tools: &[String]) -> String {
    let mut sorted = tools.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut hasher = Sha256::new();
    for t in &sorted {
        hasher.update(t.as_bytes());
        hasher.update(b"\0");
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn handle_sync_local(
    profile: &Path,
    settings: &MarketSettings,
    items: &[(String, Option<String>)],
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let mut synced_ids = Vec::new();
    let mut same_ids = Vec::new();
    let mut asks = Vec::new();
    let mut failed = Vec::new();
    let mut any_settings_changed = false;

    for (skill_id, confirmed) in items {
        let Some(skill) = settings.skills.iter().find(|s| s.id == *skill_id) else {
            failed.push(json!({
                "id": skill_id,
                "name": skill_id,
                "title": display_title(skill_id),
                "reason": "Skill not found.",
            }));
            continue;
        };
        let title = sanitize_skill_text(
            skill
                .display_name
                .as_deref()
                .unwrap_or(&display_title(&skill.name)),
            MAX_SKILL_TITLE_CHARS,
        );
        if skill.source != "local" || skill.is_plugin() {
            failed.push(json!({
                "id": skill.id,
                "name": skill.name,
                "title": title,
                "reason": "Skill does not track a local folder.",
            }));
            continue;
        }
        let status = inspect_local_skill_source_status(profile, skill);
        match status["state"].as_str() {
            Some("same") => {
                same_ids.push(skill.id.clone());
                continue;
            }
            Some("changed") => {}
            _ => {
                failed.push(json!({
                    "id": skill.id,
                    "name": skill.name,
                    "title": title,
                    "reason": status["problem"].as_str().unwrap_or("Local source folder is missing."),
                }));
                continue;
            }
        }
        let src_path = Path::new(&skill.origin);
        let Ok(Some(src_tree)) = read_skill_tree(src_path) else {
            failed.push(json!({
                "id": skill.id,
                "name": skill.name,
                "title": title,
                "reason": "Could not read local SKILL.md.",
            }));
            continue;
        };
        let managed = managed_skill_dir(profile, skill);
        let old_tools: HashSet<String> = read_skill_tree(&managed)
            .ok()
            .flatten()
            .map(|t| extract_allowed_tools(&t.skill_md).into_iter().collect())
            .unwrap_or_default();
        let new_tools = extract_allowed_tools(&src_tree.skill_md);
        let added_tools: Vec<String> = new_tools
            .iter()
            .filter(|t| !old_tools.contains(*t))
            .cloned()
            .collect();
        if !added_tools.is_empty() {
            let digest = sync_tools_digest(&added_tools);
            if confirmed.as_deref() != Some(digest.as_str()) {
                asks.push(json!({
                    "id": skill.id,
                    "name": skill.name,
                    "title": title,
                    "tools": added_tools,
                    "digest": digest,
                }));
                continue;
            }
        }
        if copy_skill_folder(src_path, &managed).is_err() {
            failed.push(json!({
                "id": skill.id,
                "name": skill.name,
                "title": title,
                "reason": "Failed to copy updated skill files.",
            }));
            continue;
        }
        let new_desc = sanitize_skill_text(&src_tree.description, MAX_SKILL_DESC_CHARS);
        if let Some(arr) = next_raw
            .get_mut("marketplace")
            .and_then(Value::as_object_mut)
            .and_then(|mp| mp.get_mut("skills"))
            .and_then(Value::as_array_mut)
        {
            for entry in arr.iter_mut() {
                if let Some(obj) = entry.as_object_mut()
                    && obj.get("id").and_then(Value::as_str) == Some(skill.id.as_str())
                    && obj.get("description").and_then(Value::as_str) != Some(new_desc.as_str())
                {
                    obj.insert("description".to_owned(), Value::String(new_desc.clone()));
                    any_settings_changed = true;
                }
            }
        }
        synced_ids.push(skill.id.clone());
    }

    let updated_raw = if any_settings_changed {
        let next_val = Value::Object(next_raw);
        write_settings_json(profile, &next_val)?;
        sync_terminal_if_active(profile, &next_val)?;
        Some(next_val)
    } else {
        None
    };

    Ok((
        json!({
            "action": "skills.syncLocal",
            "syncedIds": synced_ids,
            "sameIds": same_ids,
            "asks": asks,
            "failed": failed,
        }),
        updated_raw,
    ))
}

fn discover_local_skill_folders(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 || out.len() >= 64 {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(root) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return;
    }
    if fs::symlink_metadata(root.join("SKILL.md"))
        .is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_file())
    {
        out.push(root.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_str()?;
            if s.starts_with('.') || s == "node_modules" {
                return None;
            }
            Some(e.path())
        })
        .collect();
    children.sort();
    for child in children {
        discover_local_skill_folders(&child, depth + 1, out);
    }
}

fn handle_inspect_local(
    settings: &MarketSettings,
    paths: &[String],
) -> Result<Value, &'static str> {
    let mut folders = Vec::new();
    for p in paths {
        let path = Path::new(p);
        if !path.is_absolute() {
            return Err("invalid_request");
        }
        let meta = fs::symlink_metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "not_found"
            } else {
                "request_failed"
            }
        })?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err("operation_restricted");
        }
        discover_local_skill_folders(path, 0, &mut folders);
    }

    let mut items = Vec::new();
    for folder in folders {
        let folder_str = folder.to_string_lossy().into_owned();
        let Ok(Some(tree)) = read_skill_tree(&folder) else {
            continue;
        };
        let valid_name = is_valid_skill_name(&tree.name);
        let conflict = settings
            .skills
            .iter()
            .find(|s| s.name == tree.name)
            .map(|existing| {
                json!({
                    "id": existing.id,
                    "name": existing.name,
                    "originLabel": format_origin_label_single(existing, None),
                })
            });
        let allowed_tools = extract_allowed_tools(&tree.skill_md);
        let license = extract_skill_license(&tree.skill_md);
        items.push(json!({
            "folder": folder_str,
            "folderShort": home_short(&folder_str),
            "name": tree.name,
            "title": sanitize_skill_text(&display_title(&tree.name), MAX_SKILL_TITLE_CHARS),
            "description": sanitize_skill_text(&tree.description, MAX_SKILL_DESC_CHARS),
            "valid": valid_name,
            "problem": if valid_name { Value::Null } else { json!("Invalid skill name in SKILL.md.") },
            "license": license,
            "allowedTools": allowed_tools,
            "fileCount": tree.files.len(),
            "conflict": conflict,
        }));
    }

    Ok(json!({
        "action": "skills.inspectLocal",
        "items": items,
    }))
}

fn handle_install_local(
    profile: &Path,
    settings: &MarketSettings,
    folders: &[String],
    agents: &SkillAgents,
    conflict_strategy: &str,
    new_name: Option<&str>,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let mp = next_raw
        .entry("marketplace".to_owned())
        .or_insert_with(|| json!({ "mcp": [], "skills": [] }));
    let mp_obj = mp.as_object_mut().ok_or("request_failed")?;
    let skills_arr = mp_obj
        .entry("skills".to_owned())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("request_failed")?;

    let agents_val = match agents {
        SkillAgents::All => Value::String("all".to_owned()),
        SkillAgents::List(list) => json!(list),
    };

    let mut installed = Vec::new();
    let mut conflicts = Vec::new();

    for folder_str in folders {
        let folder = Path::new(folder_str);
        if !folder.is_absolute() {
            return Err("invalid_request");
        }
        let Some(tree) = read_skill_tree(folder)? else {
            return Err("not_found");
        };
        let mut target_name = if folders.len() == 1
            && conflict_strategy == "rename"
            && let Some(renamed) = new_name
        {
            renamed.to_owned()
        } else {
            tree.name.clone()
        };
        if !is_valid_skill_name(&target_name) {
            return Err("invalid_request");
        }

        let existing_idx = skills_arr.iter().position(|entry| {
            entry.get("name").and_then(Value::as_str) == Some(target_name.as_str())
        });
        if let Some(idx) = existing_idx {
            let is_plugin = skills_arr[idx].get("source").and_then(Value::as_str) == Some("plugin")
                || skills_arr[idx]
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("plugin:"));
            if is_plugin {
                return Err("operation_restricted");
            }
            match conflict_strategy {
                "check" => {
                    conflicts.push(json!({
                        "folder": folder_str,
                        "name": target_name,
                        "existingId": skills_arr[idx].get("id").cloned().unwrap_or(Value::Null),
                    }));
                    continue;
                }
                "replace" => {
                    skills_arr.remove(idx);
                }
                "rename" => {
                    let mut suffix = 2usize;
                    let base = target_name.clone();
                    while skills_arr.iter().any(|e| {
                        e.get("name").and_then(Value::as_str) == Some(target_name.as_str())
                    }) {
                        let candidate = format!("{base}-{suffix}");
                        if !is_valid_skill_name(&candidate) {
                            return Err("conflict");
                        }
                        target_name = candidate;
                        suffix += 1;
                    }
                }
                _ => return Err("invalid_request"),
            }
        }

        let skill_id = format!("local:{target_name}");
        let stored = StoredSkill {
            id: skill_id.clone(),
            name: target_name.clone(),
            display_name: None,
            description: sanitize_skill_text(&tree.description, MAX_SKILL_DESC_CHARS),
            source: "local".to_owned(),
            origin: folder_str.clone(),
            version: None,
            agents: agents.clone(),
            on: true,
            copy: None,
        };
        let dst = managed_skill_dir(profile, &stored);
        let _ = copy_skill_folder(folder, &dst)?;
        skills_arr.push(json!({
            "id": stored.id,
            "name": stored.name,
            "description": stored.description,
            "source": "local",
            "origin": stored.origin,
            "version": Value::Null,
            "agents": &agents_val,
            "on": true,
        }));
        installed.push(json!({
            "id": stored.id,
            "name": stored.name,
            "title": sanitize_skill_text(&display_title(&stored.name), MAX_SKILL_TITLE_CHARS),
        }));
    }

    if installed.is_empty() && !conflicts.is_empty() {
        return Ok((
            json!({
                "action": "skills.installLocal",
                "installed": [],
                "conflicts": conflicts,
            }),
            None,
        ));
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;
    Ok((
        json!({
            "action": "skills.installLocal",
            "installed": installed,
            "conflicts": conflicts,
        }),
        Some(next_val),
    ))
}

fn handle_reload_skill(
    profile: &Path,
    settings: &MarketSettings,
    skill_id: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let existing = settings
        .skills
        .iter()
        .find(|s| s.id == skill_id)
        .ok_or("not_found")?;
    if existing.is_plugin() {
        return Err("operation_restricted");
    }
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let dir = managed_skill_dir(profile, existing);
    let tree = read_skill_tree(&dir)?.ok_or("not_found")?;
    let new_desc = sanitize_skill_text(&tree.description, MAX_SKILL_DESC_CHARS);

    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    for entry in arr.iter_mut() {
        if let Some(obj) = entry.as_object_mut()
            && obj.get("id").and_then(Value::as_str) == Some(skill_id)
        {
            obj.insert("description".to_owned(), Value::String(new_desc.clone()));
            break;
        }
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    let updated_settings = load_effective_settings(profile, &next_val)?;
    let updated_skill = updated_settings
        .skills
        .iter()
        .find(|s| s.id == skill_id)
        .ok_or("not_found")?;
    let catalog_cache = load_skills_catalog_cache(profile)?;
    let usage_data = load_skill_usage(profile)?;
    let rollbacks = load_skill_rollbacks(profile)?;
    let enabled_agent_ids: Vec<&str> = updated_settings
        .agents
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    let local_src = (updated_skill.source == "local")
        .then(|| inspect_local_skill_source_status(profile, updated_skill));
    let wire = project_installed_skill(
        updated_skill,
        catalog_cache.get(skill_id),
        &enabled_agent_ids,
        &usage_data,
        &rollbacks,
        local_src,
        current_epoch_ms(),
    );
    Ok((
        json!({
            "action": "skills.reload",
            "skillId": skill_id,
            "skill": wire,
        }),
        Some(next_val),
    ))
}

fn handle_roll_back_skill(
    profile: &Path,
    settings: &MarketSettings,
    skill_id: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let existing = settings
        .skills
        .iter()
        .find(|s| s.id == skill_id)
        .ok_or("not_found")?;
    if existing.is_plugin() {
        return Err("operation_restricted");
    }
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let rollbacks = load_skill_rollbacks(profile)?;
    let entry = rollbacks
        .into_iter()
        .find(|e| e.id == skill_id)
        .ok_or("not_found")?;
    let Some(prev_skill) = super::storage::parse_stored_skill(&entry.previous_raw) else {
        return Err("request_failed");
    };

    if let Some(ref rb_dir) = entry.dir {
        let backup = profile
            .join("marketplace")
            .join("skill-rollbacks")
            .join(rb_dir);
        let backup_skill_dir = if backup.join(&prev_skill.name).is_dir() {
            backup.join(&prev_skill.name)
        } else {
            backup
        };
        if backup_skill_dir.is_dir() {
            let dst = managed_skill_dir(profile, &prev_skill);
            let _ = copy_skill_folder(&backup_skill_dir, &dst)?;
        }
    }

    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    let mut replaced = false;
    for slot in arr.iter_mut() {
        if slot.get("id").and_then(Value::as_str) == Some(skill_id) {
            *slot = entry.previous_raw.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        return Err("not_found");
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    remove_skill_rollback_entry(profile, skill_id)?;
    sync_terminal_if_active(profile, &next_val)?;

    let updated_settings = load_effective_settings(profile, &next_val)?;
    let restored = updated_settings
        .skills
        .iter()
        .find(|s| s.id == skill_id)
        .ok_or("not_found")?;
    let catalog_cache = load_skills_catalog_cache(profile)?;
    let usage_data = load_skill_usage(profile)?;
    let remaining_rollbacks = load_skill_rollbacks(profile)?;
    let enabled_agent_ids: Vec<&str> = updated_settings
        .agents
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    let wire = project_installed_skill(
        restored,
        catalog_cache.get(skill_id),
        &enabled_agent_ids,
        &usage_data,
        &remaining_rollbacks,
        None,
        current_epoch_ms(),
    );
    Ok((
        json!({
            "action": "skills.rollBack",
            "skillId": skill_id,
            "skill": wire,
        }),
        Some(next_val),
    ))
}

fn handle_uninstall_skill(
    profile: &Path,
    settings: &MarketSettings,
    skill_id: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let existing = settings
        .skills
        .iter()
        .find(|s| s.id == skill_id)
        .ok_or("not_found")?
        .clone();
    if existing.is_plugin() {
        return Err("operation_restricted");
    }
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("skills"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    let pos = arr
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(skill_id))
        .ok_or("not_found")?;
    let removed_raw = arr.remove(pos);

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;

    let undo_token = random_hex_handle("skillundo")?;
    let now = current_epoch_ms();
    {
        let mut guard = staged_skill_undos().lock().map_err(|_| "request_failed")?;
        guard.retain(|_, v| v.expires_at > now);
        while guard.len() >= MAX_UNDO_ENTRIES {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        guard.insert(
            undo_token.clone(),
            StagedSkillUndo {
                profile: profile.to_path_buf(),
                skill_raw: removed_raw,
                skill: existing.clone(),
                expires_at: now + UNDO_GRACE_MS,
            },
        );
    }

    Ok((
        json!({
            "action": "skills.uninstall",
            "skillId": skill_id,
            "title": display_title(&existing.name),
            "undoToken": undo_token,
        }),
        Some(next_val),
    ))
}

fn handle_undo_uninstall_skill(
    profile: &Path,
    settings: &MarketSettings,
    undo_token: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let staged = {
        let mut guard = staged_skill_undos().lock().map_err(|_| "request_failed")?;
        guard.remove(undo_token)
    }
    .ok_or("not_found")?;

    let now = current_epoch_ms();
    if staged.expires_at <= now || staged.profile != profile {
        return Err("not_found");
    }

    let mp = next_raw
        .entry("marketplace".to_owned())
        .or_insert_with(|| json!({ "mcp": [], "skills": [] }));
    let mp_obj = mp.as_object_mut().ok_or("request_failed")?;
    let arr = mp_obj
        .entry("skills".to_owned())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("request_failed")?;
    arr.retain(|e| e.get("id").and_then(Value::as_str) != Some(staged.skill.id.as_str()));
    arr.push(staged.skill_raw);

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    sync_terminal_if_active(profile, &next_val)?;

    let updated_settings = load_effective_settings(profile, &next_val)?;
    let restored = updated_settings
        .skills
        .iter()
        .find(|s| s.id == staged.skill.id)
        .ok_or("not_found")?;
    let catalog_cache = load_skills_catalog_cache(profile)?;
    let usage_data = load_skill_usage(profile)?;
    let rollbacks = load_skill_rollbacks(profile)?;
    let enabled_agent_ids: Vec<&str> = updated_settings
        .agents
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    let local_src =
        (restored.source == "local").then(|| inspect_local_skill_source_status(profile, restored));
    let wire = project_installed_skill(
        restored,
        catalog_cache.get(&restored.id),
        &enabled_agent_ids,
        &usage_data,
        &rollbacks,
        local_src,
        now,
    );

    Ok((
        json!({
            "action": "skills.undoUninstall",
            "skillId": restored.id,
            "skill": wire,
        }),
        Some(next_val),
    ))
}

// ---------------------------------------------------------------------------
// Request validators matching `native/desktop/preview/live-market-skills.ts`
// ---------------------------------------------------------------------------

fn assert_skills_action_keys(data: &Map<String, Value>, action: &str) -> Result<(), &'static str> {
    let allowed: &[&str] = match action {
        "skills.state" => &["action", "refresh"],
        "skills.detail" => &["action", "kind", "id"],
        "skills.detailChunk" => &[
            "action",
            "kind",
            "id",
            "markdownOffset",
            "filesOffset",
            "filesLimit",
        ],
        "skills.installCatalog" => &["action", "skillId", "agents", "confirm"],
        "skills.installCommunity" => &["action", "listingId", "agents", "confirm"],
        "skills.inspectGithub" => &["action", "url"],
        "skills.installGithub" => &["action", "url", "agents", "confirm"],
        "skills.inspectLocal" => &["action", "path", "folders"],
        "skills.installLocal" => &[
            "action", "folders", "agents", "conflict", "newName", "confirm",
        ],
        "skills.importExternal" => &["action", "handle", "agents", "conflict", "newName"],
        "skills.importExternalAll" => &["action", "agents", "conflict"],
        "skills.localSources" => &["action", "skillIds"],
        "skills.syncLocal" => &["action", "items"],
        "skills.setEnabled" => &["action", "skillId", "enabled"],
        "skills.setEnabledBatch" => &["action", "skillIds", "enabled"],
        "skills.setAgents" => &["action", "skillId", "agents"],
        "skills.setBuiltinEnabled" => &["action", "name", "enabled"],
        "skills.listTerminal" => &["action"],
        "skills.setTerminalSync" => &["action", "agentId", "on"],
        "skills.checkUpdates" => &["action", "skillIds"],
        "skills.update" => &["action", "skillId"],
        "skills.reload" => &["action", "skillId"],
        "skills.rollBack" => &["action", "skillId"],
        "skills.uninstall" => &["action", "skillId", "confirm"],
        "skills.undoUninstall" => &["action", "undoToken"],
        _ => return Err("invalid_request"),
    };
    for key in data.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_skill_id_arg(value: Option<&Value>) -> Result<&str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_skill_id(s) {
        return Err("invalid_request");
    }
    Ok(s)
}

fn parse_skill_id_list(value: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let arr = value.and_then(Value::as_array).ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > MAX_BATCH_IDS {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_skill_id_arg(Some(item))?.to_owned());
    }
    Ok(out)
}

fn parse_agents_choice(
    value: Option<&Value>,
    default_all: bool,
) -> Result<SkillAgents, &'static str> {
    match value {
        None if default_all => Ok(SkillAgents::All),
        None => Err("invalid_request"),
        Some(Value::String(s)) if s == "all" => Ok(SkillAgents::All),
        Some(Value::Array(arr)) if arr.len() <= MAX_AGENTS => {
            let mut out = Vec::with_capacity(arr.len());
            let mut seen = HashSet::new();
            for item in arr {
                let id = item.as_str().ok_or("invalid_request")?;
                if !is_real_agent(id) {
                    return Err("invalid_request");
                }
                if seen.insert(id) {
                    out.push(id.to_owned());
                }
            }
            Ok(SkillAgents::List(out))
        }
        _ => Err("invalid_request"),
    }
}

fn parse_opt_int_range(
    value: Option<&Value>,
    min: usize,
    max: usize,
) -> Result<Option<usize>, &'static str> {
    let Some(v) = value else {
        return Ok(None);
    };
    let n = v.as_u64().ok_or("invalid_request")?;
    let n = usize::try_from(n).map_err(|_| "invalid_request")?;
    if n < min || n > max {
        return Err("invalid_request");
    }
    Ok(Some(n))
}

fn parse_path_input(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_CHARS || has_forbidden_chars(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_path_list(value: &Value, max_len: usize) -> Result<Vec<String>, &'static str> {
    let arr = value.as_array().ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > max_len {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_path_input(Some(item))?);
    }
    Ok(out)
}

fn validate_conflict_strategy(value: Option<&Value>) -> Result<(), &'static str> {
    if let Some(v) = value
        && !matches!(v.as_str(), Some("check" | "replace" | "rename"))
    {
        return Err("invalid_request");
    }
    Ok(())
}

fn validate_github_url_input(value: Option<&Value>) -> Result<(), &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_CHARS || has_forbidden_chars(trimmed) {
        return Err("invalid_request");
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") {
        return Err("invalid_request");
    }
    if lower.starts_with("https://") {
        let rest = &trimmed["https://".len()..];
        let host = rest.split('/').next().unwrap_or("");
        if !host.eq_ignore_ascii_case("github.com")
            || rest.contains('?')
            || rest.contains('#')
            || host.contains('@')
        {
            return Err("invalid_request");
        }
    }
    Ok(())
}
