//! Startup recovery for pending project folder moves (`state/project-move-request.json`)
//! and interrupted move journals (`state/project-move/{plan,undo,done,undone,intent}.json`).
//!
//! Runs under the exclusive profile lock before `Local::load` opens any state store.
//! Normal profiles without move markers return immediately without mutating disk.

mod databases;
mod fs_safe;
mod journal;
mod memory;
mod rewrite;

#[cfg(test)]
mod tests;

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use self::databases::{any_db_made, database_room};
use self::fs_safe::{
    ERR_RECOVERY, ERR_RESTRICTED, ERR_START, ERR_STORAGE, HOST_IS_WINDOWS, MAX_AUX_JSON_BYTES,
    MAX_MARKER_BYTES, MAX_PROJECTS_JSON_BYTES, MAX_SESSIONS_JSON_BYTES, MAX_SETTINGS_JSON_BYTES,
    ResultOf, canonical_profile_root, check_regular_single_link, free_disk_bytes, has_control_char,
    probe_rel_entry, read_optional_json, read_safe_json_with_style, read_safe_string,
    serialize_json_like, sorted_dir_names, utf16_len, validate_profile_root, write_atomic_checked,
};
use self::journal::{JournalChange, JournalOp, JournalOutcome, RunJournalError};
use self::memory::{memory_folders_total_bytes, memory_journal_ops};
use self::rewrite::{
    PathMove, is_restricted_target, is_state_move_json, marketplace_after, move_refusal,
    moved_file, parse_known_projects, path_key, validate_profile_target_path,
};

const SPARE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
const MAX_ID_UTF16: usize = 200;
const MAX_PATH_UTF16: usize = 4_096;

#[derive(Clone, Debug)]
struct MoveRequest {
    id: String,
    from: String,
    to: String,
    at: u64,
}

#[derive(Clone, Debug)]
struct MoveResult {
    id: String,
    from: String,
    to: String,
    ok: bool,
}

/// Completes or rolls back an interrupted project folder move and executes any valid
/// pending `state/project-move-request.json` before local stores load.
pub fn recover(profile: &Path, now: i64) -> Result<(), &'static str> {
    let _ = now;
    let profile_exists = validate_profile_root(profile)?;
    if !profile_exists {
        return Ok(());
    }
    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Ok(());
    };
    if !state_meta.is_dir() {
        return Err(ERR_START);
    }

    let has_work = probe_rel_entry(profile, &["state", "project-move"])?.is_some();
    let has_request = probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some();
    if !has_work && !has_request {
        return Ok(());
    }

    let canonical_profile = canonical_profile_root(profile)?;

    let journal_rec = if has_work {
        journal::recover_journal(profile, &canonical_profile)?
    } else {
        journal::JournalRecovery {
            outcome: JournalOutcome::None,
            id: None,
            mv: None,
        }
    };

    if journal_rec.outcome == JournalOutcome::Finished
        && let (Some(id), Some((from, to))) = (&journal_rec.id, &journal_rec.mv)
    {
        sync_settings_marketplace(&canonical_profile, id, from, to)?;
    }

    if !has_request {
        return Ok(());
    }

    let Some(request) = read_move_request(&canonical_profile)? else {
        return Ok(());
    };

    if journal_rec.id.as_deref() == Some(request.id.as_str()) {
        match journal_rec.outcome {
            JournalOutcome::Finished => {
                sync_settings_marketplace(
                    &canonical_profile,
                    &request.id,
                    &request.from,
                    &request.to,
                )?;
                settle_request(&canonical_profile, &request, None)?;
                return Ok(());
            }
            JournalOutcome::Reverted => {
                settle_request(
                    &canonical_profile,
                    &request,
                    Some("The project folder change was interrupted and restored."),
                )?;
                return Ok(());
            }
            JournalOutcome::None => {}
        }
    }

    if let Some(last) = read_last_move_result(&canonical_profile)?
        && last.id == request.id
    {
        if !same_move_paths(&last.from, &last.to, &request.from, &request.to) {
            return Err(ERR_RECOVERY);
        }
        if last.ok {
            sync_settings_marketplace(&canonical_profile, &request.id, &last.from, &last.to)?;
        }
        remove_request_file(&canonical_profile)?;
        return Ok(());
    }

    let mut stored_moves = read_stored_moves(&canonical_profile)?;
    if let Some(existing) = stored_moves.iter().find(|m| m.id == request.id) {
        if !same_move_paths(&existing.from, &existing.to, &request.from, &request.to) {
            return Err(ERR_RECOVERY);
        }
        sync_settings_marketplace(
            &canonical_profile,
            &request.id,
            &existing.from,
            &existing.to,
        )?;
        settle_request(&canonical_profile, &request, None)?;
        return Ok(());
    }

    if any_db_made(&canonical_profile, &request.id)? {
        return Err(ERR_RECOVERY);
    }

    let projects_val = match read_optional_json(
        &canonical_profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )? {
        Some(v) => v,
        None => {
            settle_request(
                &canonical_profile,
                &request,
                Some("Project is no longer registered."),
            )?;
            return Ok(());
        }
    };
    let projects = parse_known_projects(&projects_val)?;
    let req_from_key = path_key(&request.from, HOST_IS_WINDOWS);
    let Some(matched_project) = projects
        .iter()
        .find(|p| path_key(&p.path, HOST_IS_WINDOWS) == req_from_key)
    else {
        settle_request(
            &canonical_profile,
            &request,
            Some("Project is no longer registered."),
        )?;
        return Ok(());
    };
    let from = matched_project.path.clone();

    let (target, refusal) = move_refusal(&from, &request.to, &projects);
    if let Some(reason) = refusal {
        let msg = format!("Project folder move refused ({reason}).");
        settle_request(&canonical_profile, &request, Some(&msg))?;
        return Ok(());
    }
    if is_restricted_target(&canonical_profile, &target)? {
        settle_request(
            &canonical_profile,
            &request,
            Some("Project folder move refused (restricted)."),
        )?;
        return Ok(());
    }

    let mv = PathMove {
        from: from.clone(),
        to: target.clone(),
        is_windows: HOST_IS_WINDOWS,
    };

    if missing_space(&canonical_profile, &mv)? > 0 {
        settle_request(
            &canonical_profile,
            &request,
            Some("Not enough free disk space to change the project folder."),
        )?;
        return Ok(());
    }

    stored_moves.push(MoveRequest {
        id: request.id.clone(),
        from: from.clone(),
        to: target.clone(),
        at: request.at,
    });
    let ops = plan_move_ops(
        &canonical_profile,
        &canonical_profile,
        &request.id,
        &mv,
        &stored_moves,
    )?;
    let change = JournalChange {
        id: request.id.clone(),
        from: from.clone(),
        to: target.clone(),
        ops,
    };

    let settled = MoveRequest {
        id: request.id,
        from,
        to: target,
        at: request.at,
    };

    match journal::run_journal(&canonical_profile, &canonical_profile, change) {
        Ok(()) => {
            settle_request(&canonical_profile, &settled, None)?;
            Ok(())
        }
        Err(RunJournalError::RevertedCleanly(reason)) => {
            settle_request(&canonical_profile, &settled, Some(reason))?;
            Ok(())
        }
        Err(RunJournalError::Restricted(code)) => Err(code),
        Err(RunJournalError::Stuck(code)) => Err(code),
    }
}

fn same_move_paths(a_from: &str, a_to: &str, b_from: &str, b_to: &str) -> bool {
    path_key(a_from, HOST_IS_WINDOWS) == path_key(b_from, HOST_IS_WINDOWS)
        && path_key(a_to, HOST_IS_WINDOWS) == path_key(b_to, HOST_IS_WINDOWS)
}

fn parse_non_negative_timestamp(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if let Some(u) = v.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f <= MAX_SAFE_INT as f64
        && f.fract() == 0.0
    {
        return Some(f as u64);
    }
    None
}

fn parse_move_request_value(raw: &Value, strict_keys: bool) -> ResultOf<MoveRequest> {
    let obj = raw.as_object().ok_or(ERR_RECOVERY)?;
    if strict_keys
        && obj
            .keys()
            .any(|k| !matches!(k.as_str(), "id" | "from" | "to" | "at"))
    {
        return Err(ERR_RECOVERY);
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !has_control_char(s) && utf16_len(s) <= MAX_ID_UTF16)
        .ok_or(ERR_RECOVERY)?
        .to_owned();
    let from = obj
        .get("from")
        .and_then(Value::as_str)
        .filter(|s| !has_control_char(s) && utf16_len(s) <= MAX_PATH_UTF16)
        .ok_or(ERR_RECOVERY)?;
    let to = obj
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| !has_control_char(s) && utf16_len(s) <= MAX_PATH_UTF16)
        .ok_or(ERR_RECOVERY)?;
    validate_profile_target_path(from)?;
    validate_profile_target_path(to)?;
    let at = parse_non_negative_timestamp(obj.get("at")).ok_or(ERR_RECOVERY)?;
    Ok(MoveRequest {
        id,
        from: from.to_owned(),
        to: to.to_owned(),
        at,
    })
}

fn read_move_request(profile: &Path) -> ResultOf<Option<MoveRequest>> {
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "project-move-request.json"])?
    else {
        return Ok(None);
    };
    check_regular_single_link(&path, &meta)?;
    let text = read_safe_string(&path, MAX_MARKER_BYTES)?;
    let raw: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
    Ok(Some(parse_move_request_value(&raw, true)?))
}

fn read_last_move_result(profile: &Path) -> ResultOf<Option<MoveResult>> {
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "project-move-result.json"])?
    else {
        return Ok(None);
    };
    check_regular_single_link(&path, &meta)?;
    let text = read_safe_string(&path, MAX_AUX_JSON_BYTES)?;
    let Ok(raw) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    let Some(obj) = raw.as_object() else {
        return Ok(None);
    };
    let Ok(req) = parse_move_request_value(&raw, false) else {
        return Ok(None);
    };
    let Some(ok) = obj.get("ok").and_then(Value::as_bool) else {
        return Ok(None);
    };
    Ok(Some(MoveResult {
        id: req.id,
        from: req.from,
        to: req.to,
        ok,
    }))
}

fn read_stored_moves(profile: &Path) -> ResultOf<Vec<MoveRequest>> {
    let Some(raw) = read_optional_json(
        profile,
        &["state", "project-moves.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or(ERR_RECOVERY)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(ERR_RECOVERY);
    }
    let arr = obj
        .get("moves")
        .and_then(Value::as_array)
        .ok_or(ERR_RECOVERY)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_move_request_value(item, false)?);
    }
    Ok(out)
}

fn remove_request_file(profile: &Path) -> ResultOf<()> {
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "project-move-request.json"])?
    else {
        return Ok(());
    };
    check_regular_single_link(&path, &meta)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERR_STORAGE),
    }
}

fn settle_request(profile: &Path, request: &MoveRequest, error: Option<&str>) -> ResultOf<()> {
    let mut result = json!({
        "id": request.id,
        "from": request.from,
        "to": request.to,
        "at": request.at,
        "ok": error.is_none(),
    });
    if let Some(err_msg) = error {
        result["error"] = json!(err_msg);
    }
    let bytes = serialize_json_like(&result, false, true)?;
    let dest = profile.join("state").join("project-move-result.json");
    write_atomic_checked(&dest, &bytes)?;
    remove_request_file(profile)?;
    Ok(())
}

fn sync_settings_marketplace(profile: &Path, move_id: &str, from: &str, to: &str) -> ResultOf<()> {
    let Some((settings_path, meta)) = probe_rel_entry(profile, &["settings.json"])? else {
        return Ok(());
    };
    check_regular_single_link(&settings_path, &meta)?;
    let (settings_val, pretty, nl) =
        read_safe_json_with_style(&settings_path, MAX_SETTINGS_JSON_BYTES)?;
    let mv = PathMove {
        from: from.to_owned(),
        to: to.to_owned(),
        is_windows: HOST_IS_WINDOWS,
    };
    let Some(updated) = marketplace_after(&settings_val, move_id, &mv)? else {
        return Ok(());
    };
    let bytes = serialize_json_like(&updated, pretty, nl)?;
    write_atomic_checked(&settings_path, &bytes)
}

fn collect_move_json_files(profile: &Path) -> ResultOf<Vec<(PathBuf, String)>> {
    let mut files = Vec::new();
    if let Some((state_dir, state_meta)) = probe_rel_entry(profile, &["state"])? {
        if !state_meta.is_dir() {
            return Err(ERR_RESTRICTED);
        }
        for name in sorted_dir_names(&state_dir)? {
            if !is_state_move_json(&name) {
                continue;
            }
            let Some((path, meta)) = probe_rel_entry(profile, &["state", &name])? else {
                continue;
            };
            if meta.is_file() {
                check_regular_single_link(&path, &meta)?;
                files.push((path, name));
            }
        }
    }
    if let Some((bots_dir, bots_meta)) = probe_rel_entry(profile, &["bots"])?
        && bots_meta.is_dir()
    {
        for bot in sorted_dir_names(&bots_dir)? {
            let Some((bot_dir, bot_meta)) = probe_rel_entry(profile, &["bots", &bot])? else {
                continue;
            };
            if !bot_meta.is_dir() {
                continue;
            }
            for name in sorted_dir_names(&bot_dir)? {
                if !name.ends_with(".json") || name.contains(".corrupt-") {
                    continue;
                }
                let Some((path, meta)) = probe_rel_entry(profile, &["bots", &bot, &name])? else {
                    continue;
                };
                if meta.is_file() {
                    check_regular_single_link(&path, &meta)?;
                    files.push((path, name));
                }
            }
        }
    }
    if let Some((path, meta)) = probe_rel_entry(profile, &["memory", "settings.json"])?
        && meta.is_file()
    {
        check_regular_single_link(&path, &meta)?;
        files.push((path, "settings.json".to_owned()));
    }
    if let Some((undo_dir, undo_meta)) = probe_rel_entry(profile, &["memory", "undo"])?
        && undo_meta.is_dir()
    {
        for name in sorted_dir_names(&undo_dir)? {
            if !name.ends_with(".json") {
                continue;
            }
            let Some((path, meta)) = probe_rel_entry(profile, &["memory", "undo", &name])? else {
                continue;
            };
            if meta.is_file() {
                check_regular_single_link(&path, &meta)?;
                files.push((path, name));
            }
        }
    }
    Ok(files)
}

fn missing_space(profile: &Path, mv: &PathMove) -> ResultOf<u64> {
    let mut needed = SPARE_BYTES;
    for (file_path, _) in collect_move_json_files(profile)? {
        if let Ok(meta) = fs::symlink_metadata(&file_path) {
            needed = needed.saturating_add(meta.len().saturating_mul(2));
        }
    }
    needed = needed.saturating_add(memory_folders_total_bytes(profile, mv)?);
    needed = needed.saturating_add(database_room(profile, mv)?);
    let Some(avail) = free_disk_bytes(profile) else {
        return Ok(0);
    };
    Ok(needed.saturating_sub(avail))
}

fn plan_move_ops(
    profile: &Path,
    canonical_profile: &Path,
    move_id: &str,
    mv: &PathMove,
    moves_list: &[MoveRequest],
) -> ResultOf<Vec<JournalOp>> {
    let mut ops = Vec::new();
    let moves_json: Vec<Value> = moves_list
        .iter()
        .map(|m| json!({"id": m.id, "from": m.from, "to": m.to, "at": m.at}))
        .collect();
    let moves_bytes =
        serialize_json_like(&json!({"version": 1, "moves": moves_json}), false, true)?;
    ops.push(JournalOp::Write {
        file: canonical_profile.join("state").join("project-moves.json"),
        bytes: moves_bytes,
    });

    for (file_path, file_name) in collect_move_json_files(profile)? {
        let limit = if file_name == "sessions.json" {
            MAX_SESSIONS_JSON_BYTES
        } else {
            MAX_PROJECTS_JSON_BYTES
        };
        let (value, pretty, nl) = read_safe_json_with_style(&file_path, limit)?;
        if let Some(updated) = moved_file(&file_name, &value, mv) {
            let bytes = serialize_json_like(&updated, pretty, nl)?;
            ops.push(JournalOp::Write {
                file: file_path,
                bytes,
            });
        }
    }

    if let Some((settings_path, settings_meta)) = probe_rel_entry(profile, &["settings.json"])? {
        check_regular_single_link(&settings_path, &settings_meta)?;
        let (settings_val, pretty, nl) =
            read_safe_json_with_style(&settings_path, MAX_SETTINGS_JSON_BYTES)?;
        if let Some(updated) = marketplace_after(&settings_val, move_id, mv)? {
            let bytes = serialize_json_like(&updated, pretty, nl)?;
            ops.push(JournalOp::Write {
                file: settings_path,
                bytes,
            });
        }
    }

    ops.extend(memory_journal_ops(profile, mv)?);
    Ok(ops)
}
