//! Offline standard migration folder (`kettu-migration.json`), Bot export (`.zip`),
//! and `ROLE.md` / `SOUL.md` folder inspector and workspace `space/` extractor.
//!
//! Enforces strict path-traversal, symlink-escape, zip-bomb, credential-path, and
//! secret-scanning protections. Mirrors `src/agent-host/migration/offline-import.ts`
//! and `src/agent-host/migration/bot-package.ts`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use zip::{CompressionMethod, ZipArchive};

use super::contract::{
    MIGRATION_MAX_BOT_HANDLE_CHARS, MIGRATION_MAX_BOT_ID_CHARS, MIGRATION_MAX_BOT_MEMORIES,
    MIGRATION_MAX_BOT_NAME_CHARS, MIGRATION_MAX_BOT_ROUTINES, MIGRATION_MAX_BOT_SKILL_REFS,
    MIGRATION_MAX_TEXT_CHARS, MIGRATION_MAX_WORKSPACE_FILES, MIGRATION_SCHEMA_VERSION, MigratedBot,
    MigratedBotMemory, MigratedBotRoutine, MigrationPlanV1, SkippedItem,
    normalize_self_contained_avatar, path_basename, slice_chars, slugify_bot_handle,
    validate_migration_plan_v1,
};
use super::runner::now_iso_string;
use super::secrets::{
    is_migration_credential_path, sanitize_migration_plan_secrets, scan_migration_file_for_secrets,
};

const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_BOT_FILE_BYTES: usize = 512 * 1024;
const MAX_ZIP_ARCHIVE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 2_000;
const MAX_SPACE_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SPACE_FILES: usize = MIGRATION_MAX_WORKSPACE_FILES;
const MAX_PREVIEW_SPACE_FILES: usize = 10_000;
const MAX_SKIPPED_SPACE_ITEMS: usize = 1_000;
const MAX_SPACE_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const UNIX_FILE_TYPE_MASK: u32 = 0o170_000;
const UNIX_SYMLINK_MODE: u32 = 0o120_000;

const GENERATED_INDEX_NOTE: &str =
    "Oinas writes this list from the entry files beside it; change those, not this file.";
const LEGACY_INDEX_NOTE: &str =
    "Kettu writes this list from the entry files beside it; change those, not this file.";

#[derive(Clone, Debug)]
pub struct OfflineBotSource {
    pub bot_id: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct OfflineInspectResult {
    pub plan: MigrationPlanV1,
    pub source_label: String,
    pub bot_source: Option<OfflineBotSource>,
}

#[derive(Clone, Debug)]
pub struct WorkspaceMoveFile {
    pub path: String,
    pub data_base64: String,
}

fn is_macos_extra(name: &str, is_folder: bool) -> bool {
    if is_folder {
        name.eq_ignore_ascii_case("__macosx")
    } else {
        name.starts_with("._")
    }
}

fn is_bot_folder_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("memory") || name.eq_ignore_ascii_case("space")
}

fn is_bot_defining_file(name: &str) -> bool {
    name.eq_ignore_ascii_case("bot.json")
        || name.eq_ignore_ascii_case("role.md")
        || name.eq_ignore_ascii_case("soul.md")
}

fn is_generated_memory_index(filename: &str, content: &str) -> bool {
    if !filename.eq_ignore_ascii_case("memory.md") {
        return false;
    }
    content.contains(GENERATED_INDEX_NOTE) || content.contains(LEGACY_INDEX_NOTE)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

fn is_safe_contained_path(root_dir: &Path, candidate: &Path) -> bool {
    let Ok(resolved_root) = fs::canonicalize(root_dir) else {
        return false;
    };
    if fs::symlink_metadata(candidate).is_err() {
        return false;
    }
    let Ok(real_candidate) = fs::canonicalize(candidate) else {
        return false;
    };
    real_candidate == resolved_root || real_candidate.starts_with(&resolved_root)
}

fn is_own_entry(root_dir: &Path, full_path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(full_path) else {
        return false;
    };
    if is_symlink_or_reparse(&meta) {
        return false;
    }
    is_safe_contained_path(root_dir, full_path)
}

fn read_safe_text_file(root_dir: &Path, file_path: &Path, max_bytes: usize) -> Option<String> {
    if !is_own_entry(root_dir, file_path) {
        return None;
    }
    let meta = fs::metadata(file_path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let file = File::open(file_path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

pub fn is_safe_zip_entry_name(entry_name: &str) -> bool {
    if entry_name.is_empty() || entry_name.contains('\0') {
        return false;
    }
    let normalized = entry_name.replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') {
        return false;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !normalized.split('/').any(|seg| seg == "..")
}

fn zip_path_parts(entry_name: &str) -> Vec<String> {
    entry_name
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_owned)
        .collect()
}

fn path_inside<'a>(parts: &'a [String], folder: &str) -> Option<&'a [String]> {
    if folder.is_empty() {
        return if parts.is_empty() { None } else { Some(parts) };
    }
    let outer: Vec<&str> = folder.split('/').collect();
    if parts.len() <= outer.len() {
        return None;
    }
    for (i, seg) in outer.iter().enumerate() {
        if parts[i] != *seg {
            return None;
        }
    }
    Some(&parts[outer.len()..])
}

fn find_name_ci<'a>(names: &'a [String], wanted: &str) -> Option<&'a str> {
    if let Some(exact) = names.iter().find(|n| n.as_str() == wanted) {
        return Some(exact.as_str());
    }
    let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted
        .into_iter()
        .find(|cand| cand.eq_ignore_ascii_case(wanted))
}

fn outer_folder(top_folders: &[String]) -> Option<String> {
    let filtered: BTreeSet<&str> = top_folders
        .iter()
        .map(String::as_str)
        .filter(|n| !is_macos_extra(n, true))
        .collect();
    if filtered.len() != 1 {
        return None;
    }
    let only = *filtered.iter().next()?;
    if is_bot_folder_name(only) {
        return None;
    }
    Some(only.to_owned())
}

#[derive(Default)]
struct BotMeta {
    name: Option<String>,
    handle: Option<String>,
    description: Option<String>,
    avatar: Option<Value>,
    skill_refs: Vec<String>,
    routines: Vec<MigratedBotRoutine>,
}

fn parse_bot_meta_json(raw: Option<&str>) -> BotMeta {
    let Some(text) = raw else {
        return BotMeta::default();
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) else {
        return BotMeta::default();
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let handle = obj
        .get("handle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let avatar = obj.get("avatar").and_then(normalize_self_contained_avatar);
    let skill_refs = obj
        .get("skillRefs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let routines = obj
        .get("routines")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let rec = entry.as_object()?;
                    let r_name = rec.get("name")?.as_str()?.trim();
                    let sched = rec.get("schedule")?.as_str()?.trim();
                    if r_name.is_empty() || sched.is_empty() {
                        return None;
                    }
                    let prompt = rec.get("prompt").and_then(Value::as_str).map(str::to_owned);
                    Some(MigratedBotRoutine {
                        name: r_name.to_owned(),
                        schedule: sched.to_owned(),
                        prompt,
                        enabled: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    BotMeta {
        name,
        handle,
        description,
        avatar,
        skill_refs,
        routines,
    }
}

fn normalize_offline_bot_identity(
    prefix: &str,
    raw_name: &str,
    raw_handle: Option<&str>,
) -> (String, String, String) {
    let trimmed_name = slice_chars(raw_name, MIGRATION_MAX_BOT_NAME_CHARS);
    let name = if trimmed_name.trim().is_empty() {
        "Imported Bot".to_owned()
    } else {
        trimmed_name.trim().to_owned()
    };
    let fallback = {
        let s = slice_chars(&slugify_bot_handle(&name), MIGRATION_MAX_BOT_HANDLE_CHARS);
        if s.is_empty() { "bot".to_owned() } else { s }
    };
    let handle = raw_handle
        .map(|h| {
            slice_chars(h, MIGRATION_MAX_BOT_HANDLE_CHARS)
                .trim()
                .to_owned()
        })
        .filter(|h| !h.is_empty())
        .unwrap_or(fallback);
    let id = slice_chars(&format!("{prefix}-{handle}"), MIGRATION_MAX_BOT_ID_CHARS);
    (id, name, handle)
}

fn finalize_offline_bot_plan(
    raw_plan: MigrationPlanV1,
    source_label: String,
    source_path: PathBuf,
) -> Result<OfflineInspectResult, &'static str> {
    let sanitized = sanitize_migration_plan_secrets(raw_plan);
    let json_val = serde_json::to_value(&sanitized).map_err(|_| "request_failed")?;
    let validated = validate_migration_plan_v1(&json_val).map_err(|_| "invalid_request")?;
    let bot_source = validated.bots.first().map(|bot| OfflineBotSource {
        bot_id: bot.id.clone(),
        path: source_path,
    });
    Ok(OfflineInspectResult {
        plan: validated,
        source_label,
        bot_source,
    })
}

fn inspect_standard_manifest(manifest_file: &Path) -> Result<OfflineInspectResult, &'static str> {
    let root_dir = manifest_file.parent().ok_or("invalid_request")?;
    if !is_own_entry(root_dir, manifest_file) {
        return Err("operation_restricted");
    }
    let meta = fs::metadata(manifest_file).map_err(|_| "not_found")?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES as u64 {
        return Err("invalid_request");
    }
    let raw_text = read_safe_text_file(root_dir, manifest_file, MAX_MANIFEST_BYTES)
        .ok_or("invalid_request")?;
    let parsed: Value = serde_json::from_str(&raw_text).map_err(|_| "invalid_request")?;
    let validated = validate_migration_plan_v1(&parsed).map_err(|_| "invalid_request")?;
    let sanitized = sanitize_migration_plan_secrets(validated);
    let label = root_dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Offline migration folder")
        .to_owned();
    Ok(OfflineInspectResult {
        plan: sanitized,
        source_label: label,
        bot_source: None,
    })
}

struct PackageFiles {
    folder: String,
    bot_json: Option<String>,
    role: Option<String>,
    soul: Option<String>,
    memory: Option<String>,
    memory_folder: Option<String>,
    space_folder: Option<String>,
}

fn list_folder_entries(dir: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            folders.push(name);
        } else if meta.is_file() {
            files.push(name);
        }
    }
    folders.sort();
    files.sort();
    (folders, files)
}

fn read_bot_package_from_folder(target_folder: &Path) -> Result<PackageFiles, &'static str> {
    let read_dir_bot = |rel: &str| -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        let dir = if rel.is_empty() {
            target_folder.to_path_buf()
        } else {
            target_folder.join(rel)
        };
        let (_, files) = list_folder_entries(&dir);
        let read_named = |wanted: &str| -> Option<String> {
            let name = find_name_ci(&files, wanted)?;
            read_safe_text_file(target_folder, &dir.join(name), MAX_BOT_FILE_BYTES)
        };
        let bot_json = read_named("bot.json");
        let role = read_named("ROLE.md");
        let soul = if role.is_none() {
            read_named("SOUL.md")
        } else {
            None
        };
        let memory = read_named("MEMORY.md")
            .filter(|m| !m.trim().is_empty() && !is_generated_memory_index("MEMORY.md", m));
        (bot_json, role, soul, memory)
    };

    let (root_json, root_role, root_soul, root_mem) = read_dir_bot("");
    let (chosen_folder, bot_json, role, soul, memory) =
        if root_json.is_some() || root_role.is_some() || root_soul.is_some() {
            (String::new(), root_json, root_role, root_soul, root_mem)
        } else {
            let (top_folders, _) = list_folder_entries(target_folder);
            if let Some(outer) = outer_folder(&top_folders) {
                let (j, r, s, m) = read_dir_bot(&outer);
                (outer, j, r, s, root_mem.or(m))
            } else {
                // Refuse a folder holding several Bots.
                let mut holding = 0usize;
                for name in &top_folders {
                    if is_macos_extra(name, true) || is_bot_folder_name(name) {
                        continue;
                    }
                    let (_, sub_files) = list_folder_entries(&target_folder.join(name));
                    if sub_files.iter().any(|f| is_bot_defining_file(f)) {
                        holding += 1;
                    }
                }
                if holding >= 2 {
                    return Err("invalid_request");
                }
                (String::new(), root_json, root_role, root_soul, root_mem)
            }
        };

    let active_dir = if chosen_folder.is_empty() {
        target_folder.to_path_buf()
    } else {
        target_folder.join(&chosen_folder)
    };
    let (sub_folders, _) = list_folder_entries(&active_dir);
    let resolve_sub = |wanted: &str| -> Option<String> {
        let name = find_name_ci(&sub_folders, wanted)?;
        Some(if chosen_folder.is_empty() {
            name.to_owned()
        } else {
            format!("{chosen_folder}/{name}")
        })
    };
    Ok(PackageFiles {
        bot_json,
        role,
        soul,
        memory,
        memory_folder: resolve_sub("memory"),
        space_folder: resolve_sub("space"),
        folder: chosen_folder,
    })
}

fn list_folder_skill_refs(folder_path: &Path) -> Vec<String> {
    let skills_dir = folder_path.join(".agents").join("skills");
    if !is_safe_contained_path(folder_path, &skills_dir) {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(&skills_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let full = skills_dir.join(&name);
        if !is_safe_contained_path(folder_path, &full) {
            continue;
        }
        out.push(format!(".agents/skills/{name}"));
        if out.len() > MIGRATION_MAX_BOT_SKILL_REFS {
            break;
        }
    }
    out
}

fn count_folder_space_files(
    folder_path: &Path,
    space_dir: &Path,
    skipped: &mut Vec<SkippedItem>,
    bot_name: &str,
) -> (usize, usize, usize) {
    if !is_safe_contained_path(folder_path, space_dir) {
        return (0, 0, 0);
    }
    let mut total = 0usize;
    let mut eligible = 0usize;
    let mut markdown = 0usize;
    let mut rejected = 0usize;
    let mut skipped_space = 0usize;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        folder_path: &Path,
        dir: &Path,
        prefix: &str,
        bot_name: &str,
        skipped: &mut Vec<SkippedItem>,
        total: &mut usize,
        eligible: &mut usize,
        markdown: &mut usize,
        rejected: &mut usize,
        skipped_space: &mut usize,
    ) {
        if *total >= MAX_PREVIEW_SPACE_FILES {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, full) in entries {
            if *total >= MAX_PREVIEW_SPACE_FILES {
                break;
            }
            let Ok(lmeta) = fs::symlink_metadata(&full) else {
                continue;
            };
            if is_macos_extra(&name, lmeta.is_dir()) {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if is_migration_credential_path(&rel) {
                skipped.push(SkippedItem {
                    source: "orca".to_owned(),
                    category: "credential".to_owned(),
                    label: format!("{bot_name}/space/{rel}"),
                    reason: "Credential file excluded from workspace import".to_owned(),
                    path: Some(full.to_string_lossy().into_owned()),
                });
                continue;
            }
            if is_symlink_or_reparse(&lmeta) || !is_safe_contained_path(folder_path, &full) {
                *rejected += 1;
                skipped.push(SkippedItem {
                    source: "orca".to_owned(),
                    category: "symlink-escape".to_owned(),
                    label: format!("{bot_name}/space/{rel}"),
                    reason: "Symlink in bot folder was not followed".to_owned(),
                    path: Some(full.to_string_lossy().into_owned()),
                });
                continue;
            }
            if lmeta.is_dir() {
                walk(
                    folder_path,
                    &full,
                    &rel,
                    bot_name,
                    skipped,
                    total,
                    eligible,
                    markdown,
                    rejected,
                    skipped_space,
                );
            } else if lmeta.is_file() {
                if lmeta.len() > MAX_SPACE_FILE_BYTES as u64 {
                    if *skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                        *skipped_space += 1;
                        skipped.push(SkippedItem {
                            source: "orca".to_owned(),
                            category: "unsupported".to_owned(),
                            label: format!("{bot_name}/space/{rel}"),
                            reason: "File exceeds workspace size limit".to_owned(),
                            path: Some(rel),
                        });
                    }
                    continue;
                }
                *total += 1;
                if name.to_ascii_lowercase().ends_with(".md") {
                    *markdown += 1;
                }
                if *eligible < MAX_SPACE_FILES {
                    *eligible += 1;
                } else if *skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    *skipped_space += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "Workspace file count exceeds limit".to_owned(),
                        path: Some(rel),
                    });
                }
            }
        }
    }

    walk(
        folder_path,
        space_dir,
        "",
        bot_name,
        skipped,
        &mut total,
        &mut eligible,
        &mut markdown,
        &mut rejected,
        &mut skipped_space,
    );
    (total, markdown, rejected)
}

fn inspect_bot_folder(target_folder: &Path) -> Result<OfflineInspectResult, &'static str> {
    let mut skipped = Vec::new();
    let mut rejected = 0usize;
    let files = read_bot_package_from_folder(target_folder)?;
    let folder_path = if files.folder.is_empty() {
        target_folder.to_path_buf()
    } else {
        target_folder.join(&files.folder)
    };
    let role_source = if files.role.is_some() {
        "ROLE.md"
    } else if files.soul.is_some() {
        "SOUL.md"
    } else {
        "none"
    };
    let role_text = files.role.as_deref().or(files.soul.as_deref());
    if role_text.is_none() && files.bot_json.is_none() {
        return Err("invalid_request");
    }

    let meta = parse_bot_meta_json(files.bot_json.as_deref());
    if meta.routines.len() > MIGRATION_MAX_BOT_ROUTINES {
        return Err("invalid_request");
    }
    let fallback_name = folder_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Imported Bot");
    let (id, name, handle) = normalize_offline_bot_identity(
        "offline-bot",
        meta.name.as_deref().unwrap_or(fallback_name),
        meta.handle.as_deref(),
    );

    let mut memories = Vec::new();
    if let Some(mem) = files.memory {
        memories.push(MigratedBotMemory {
            filename: "MEMORY.md".to_owned(),
            content: slice_chars(&mem, MIGRATION_MAX_TEXT_CHARS),
        });
    }

    if let Some(ref mem_rel) = files.memory_folder {
        let mem_dir = target_folder.join(mem_rel);
        if is_safe_contained_path(&folder_path, &mem_dir)
            && let Ok(rd) = fs::read_dir(&mem_dir)
        {
            for entry in rd.flatten() {
                let Ok(entry_name) = entry.file_name().into_string() else {
                    continue;
                };
                let full_path = entry.path();
                let Ok(lmeta) = fs::symlink_metadata(&full_path) else {
                    continue;
                };
                if is_macos_extra(&entry_name, lmeta.is_dir()) {
                    continue;
                }
                if is_migration_credential_path(&entry_name) {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "credential".to_owned(),
                        label: format!("{name}/{entry_name}"),
                        reason: "Credential file excluded from offline import".to_owned(),
                        path: Some(full_path.to_string_lossy().into_owned()),
                    });
                    continue;
                }
                if is_symlink_or_reparse(&lmeta)
                    || !is_safe_contained_path(&folder_path, &full_path)
                {
                    rejected += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "symlink-escape".to_owned(),
                        label: format!("{name}/{entry_name}"),
                        reason: "Symlink in bot folder was not followed".to_owned(),
                        path: Some(full_path.to_string_lossy().into_owned()),
                    });
                    continue;
                }
                if !entry_name.to_ascii_lowercase().ends_with(".md") {
                    continue;
                }
                let Some(content) =
                    read_safe_text_file(&folder_path, &full_path, MAX_BOT_FILE_BYTES)
                else {
                    continue;
                };
                if is_generated_memory_index(&entry_name, &content) || content.trim().is_empty() {
                    continue;
                }
                if memories.len() >= MIGRATION_MAX_BOT_MEMORIES {
                    return Err("invalid_request");
                }
                memories.push(MigratedBotMemory {
                    filename: format!("memory/{entry_name}"),
                    content: slice_chars(&content, MIGRATION_MAX_TEXT_CHARS),
                });
            }
        }
    }

    let mut skill_set = HashSet::new();
    let mut merged_skills = Vec::new();
    for s in meta
        .skill_refs
        .into_iter()
        .chain(list_folder_skill_refs(&folder_path))
    {
        if skill_set.insert(s.clone()) {
            merged_skills.push(s);
        }
    }
    if merged_skills.len() > MIGRATION_MAX_BOT_SKILL_REFS {
        return Err("invalid_request");
    }

    let (space_total, space_md, space_rejected) = match files.space_folder {
        Some(ref rel) => {
            count_folder_space_files(&folder_path, &target_folder.join(rel), &mut skipped, &name)
        }
        None => (0, 0, 0),
    };
    rejected += space_rejected;

    let bot = MigratedBot {
        id,
        source: "orca".to_owned(),
        name: name.clone(),
        handle,
        description: meta.description,
        role_markdown: slice_chars(role_text.unwrap_or(""), MIGRATION_MAX_TEXT_CHARS),
        memories,
        skill_refs: merged_skills,
        routines: meta.routines,
        source_path: folder_path.to_string_lossy().into_owned(),
        origin: Some("folder".to_owned()),
        role_source: Some(role_source.to_owned()),
        avatar: meta.avatar,
        workspace_file_count: Some(space_total),
        workspace_markdown_count: Some(space_md),
        archive_size_bytes: None,
        zip_checked: None,
        zip_traversal_rejected_count: (rejected > 0).then_some(rejected),
    };

    finalize_offline_bot_plan(
        MigrationPlanV1 {
            schema_version: MIGRATION_SCHEMA_VERSION,
            migrator_version: "offline-folder".to_owned(),
            generated_at: now_iso_string(),
            sources: Vec::new(),
            projects: Vec::new(),
            sessions: Vec::new(),
            bots: vec![bot],
            repo_init_scripts: Vec::new(),
            skipped,
            warnings: Vec::new(),
        },
        name,
        folder_path,
    )
}

struct CheckedZipFile {
    index: usize,
    name: String,
    parts: Vec<String>,
    declared_size: u64,
}

fn open_checked_zip(
    zip_path: &Path,
) -> Result<
    (
        ZipArchive<File>,
        u64,
        Vec<CheckedZipFile>,
        Vec<String>,
        Vec<SkippedItem>,
    ),
    &'static str,
> {
    let meta = fs::symlink_metadata(zip_path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_ZIP_ARCHIVE_BYTES {
        return Err("invalid_request");
    }
    let archive_size = meta.len();
    let file = File::open(zip_path).map_err(|_| "not_found")?;
    let mut archive = ZipArchive::new(file).map_err(|_| "invalid_request")?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err("invalid_request");
    }

    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut rejected = Vec::new();

    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|_| "invalid_request")?;
        if !matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err("invalid_request");
        }
        let raw_name = entry.name().to_owned();
        let is_sym = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|m| (m & UNIX_FILE_TYPE_MASK) == UNIX_SYMLINK_MODE);
        if is_sym {
            rejected.push(SkippedItem {
                source: "orca".to_owned(),
                category: "symlink-escape".to_owned(),
                label: raw_name,
                reason: "Archive entry is a symbolic link and was rejected".to_owned(),
                path: None,
            });
            continue;
        }
        let clean = raw_name
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_owned();
        if !is_safe_zip_entry_name(&clean) {
            rejected.push(SkippedItem {
                source: "orca".to_owned(),
                category: "symlink-escape".to_owned(),
                label: raw_name,
                reason: "Archive entry contains disallowed path traversal".to_owned(),
                path: None,
            });
            continue;
        }
        let parts = zip_path_parts(&clean);
        if parts.is_empty() {
            continue;
        }
        let is_dir = entry.is_dir() || clean.ends_with('/');
        if parts
            .iter()
            .enumerate()
            .any(|(i, part)| is_macos_extra(part, is_dir || i + 1 < parts.len()))
        {
            continue;
        }
        if is_dir {
            folders.push(parts.join("/"));
        } else {
            files.push(CheckedZipFile {
                index: idx,
                name: parts.join("/"),
                parts,
                declared_size: entry.size(),
            });
        }
    }

    Ok((archive, archive_size, files, folders, rejected))
}

fn read_zip_entry_bounded(
    archive: &mut ZipArchive<File>,
    index: usize,
    max_bytes: usize,
) -> Result<Vec<u8>, &'static str> {
    let entry = archive.by_index(index).map_err(|_| "invalid_request")?;
    if entry.size() > max_bytes as u64 {
        return Err("entry_too_large");
    }
    let mut buf = Vec::new();
    entry
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "invalid_request")?;
    if buf.len() > max_bytes {
        return Err("entry_too_large");
    }
    Ok(buf)
}

fn read_bot_package_from_zip(
    archive: &mut ZipArchive<File>,
    checked: &[CheckedZipFile],
    folders: &[String],
) -> Result<PackageFiles, &'static str> {
    let mut folder_paths: Vec<Vec<String>> = checked
        .iter()
        .map(|f| f.parts[..f.parts.len().saturating_sub(1)].to_vec())
        .collect();
    for f in folders {
        folder_paths.push(zip_path_parts(f));
    }

    let named: HashMap<String, usize> = checked
        .iter()
        .filter(|f| !is_migration_credential_path(&f.name))
        .map(|f| (f.name.clone(), f.index))
        .collect();

    let folders_in = |folder: &str| -> Vec<String> {
        let mut set = BTreeSet::new();
        for fp in &folder_paths {
            if let Some(inside) = path_inside(fp, folder)
                && let Some(first) = inside.first()
            {
                set.insert(first.clone());
            }
        }
        set.into_iter().collect()
    };

    let files_in = |folder: &str| -> Vec<String> {
        let mut out = Vec::new();
        for f in checked {
            if is_migration_credential_path(&f.name) {
                continue;
            }
            if let Some(inside) = path_inside(&f.parts, folder)
                && inside.len() == 1
            {
                out.push(inside[0].clone());
            }
        }
        out.sort();
        out
    };

    let read_dir_bot = |archive: &mut ZipArchive<File>,
                        folder: &str|
     -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        let names = files_in(folder);
        let mut read_named = |wanted: &str| -> Option<String> {
            let name = find_name_ci(&names, wanted)?;
            let key = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            let &idx = named.get(&key)?;
            let bytes = read_zip_entry_bounded(archive, idx, MAX_BOT_FILE_BYTES).ok()?;
            String::from_utf8(bytes).ok()
        };
        let bot_json = read_named("bot.json");
        let role = read_named("ROLE.md");
        let soul = if role.is_none() {
            read_named("SOUL.md")
        } else {
            None
        };
        let memory = read_named("MEMORY.md")
            .filter(|m| !m.trim().is_empty() && !is_generated_memory_index("MEMORY.md", m));
        (bot_json, role, soul, memory)
    };

    let (root_json, root_role, root_soul, root_mem) = read_dir_bot(archive, "");
    let (chosen_folder, bot_json, role, soul, memory) =
        if root_json.is_some() || root_role.is_some() || root_soul.is_some() {
            (String::new(), root_json, root_role, root_soul, root_mem)
        } else {
            let top = folders_in("");
            if let Some(outer) = outer_folder(&top) {
                let (j, r, s, m) = read_dir_bot(archive, &outer);
                (outer, j, r, s, root_mem.or(m))
            } else {
                let mut holding = 0usize;
                for name in &top {
                    if is_macos_extra(name, true) || is_bot_folder_name(name) {
                        continue;
                    }
                    if files_in(name).iter().any(|f| is_bot_defining_file(f)) {
                        holding += 1;
                    }
                }
                if holding >= 2 {
                    return Err("invalid_request");
                }
                (String::new(), root_json, root_role, root_soul, root_mem)
            }
        };

    let sub_folders = folders_in(&chosen_folder);
    let resolve_sub = |wanted: &str| -> Option<String> {
        let name = find_name_ci(&sub_folders, wanted)?;
        Some(if chosen_folder.is_empty() {
            name.to_owned()
        } else {
            format!("{chosen_folder}/{name}")
        })
    };

    Ok(PackageFiles {
        bot_json,
        role,
        soul,
        memory,
        memory_folder: resolve_sub("memory"),
        space_folder: resolve_sub("space"),
        folder: chosen_folder,
    })
}

fn inspect_zip_archive(zip_path: &Path) -> Result<OfflineInspectResult, &'static str> {
    let (mut archive, archive_size, checked_files, folders, rejected_items) =
        open_checked_zip(zip_path)?;
    let rejected_count = rejected_items.len();
    let mut skipped = rejected_items;

    let mut readable = Vec::with_capacity(checked_files.len());
    for file in checked_files {
        if is_migration_credential_path(&file.name) {
            skipped.push(SkippedItem {
                source: "orca".to_owned(),
                category: "credential".to_owned(),
                label: file.name,
                reason: "Credential file excluded from archive import".to_owned(),
                path: None,
            });
        } else {
            readable.push(file);
        }
    }

    // Case 1: Archive contains standard `kettu-migration.json` outside `space/`.
    if let Some(manifest_file) = readable.iter().find(|f| {
        f.parts.last().is_some_and(|p| p == "kettu-migration.json")
            && !f.parts[..f.parts.len().saturating_sub(1)]
                .iter()
                .any(|p| p.eq_ignore_ascii_case("space"))
    }) {
        let bytes = read_zip_entry_bounded(&mut archive, manifest_file.index, MAX_MANIFEST_BYTES)
            .map_err(|_| "invalid_request")?;
        let text = String::from_utf8(bytes).map_err(|_| "invalid_request")?;
        let parsed: Value = serde_json::from_str(&text).map_err(|_| "invalid_request")?;
        let mut validated = validate_migration_plan_v1(&parsed).map_err(|_| "invalid_request")?;
        validated.skipped.extend(skipped);
        let merged = sanitize_migration_plan_secrets(validated);
        return Ok(OfflineInspectResult {
            plan: merged,
            source_label: path_basename(&zip_path.to_string_lossy()),
            bot_source: None,
        });
    }

    // Case 2: Kettu Bot export `.zip`.
    let pkg = read_bot_package_from_zip(&mut archive, &readable, &folders)?;
    let role_source = if pkg.role.is_some() {
        "ROLE.md"
    } else if pkg.soul.is_some() {
        "SOUL.md"
    } else {
        "none"
    };
    let role_text = pkg.role.as_deref().or(pkg.soul.as_deref());
    if pkg.bot_json.is_none() && role_text.is_none() {
        return Err("invalid_request");
    }

    let meta = parse_bot_meta_json(pkg.bot_json.as_deref());
    if meta.routines.len() > MIGRATION_MAX_BOT_ROUTINES
        || meta.skill_refs.len() > MIGRATION_MAX_BOT_SKILL_REFS
    {
        return Err("invalid_request");
    }
    let stem = zip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Imported Bot");
    let (id, name, handle) = normalize_offline_bot_identity(
        "offline-zip",
        meta.name.as_deref().unwrap_or(stem),
        meta.handle.as_deref(),
    );

    let mut memories = Vec::new();
    if let Some(mem) = pkg.memory {
        memories.push(MigratedBotMemory {
            filename: "MEMORY.md".to_owned(),
            content: slice_chars(&mem, MIGRATION_MAX_TEXT_CHARS),
        });
    }
    if let Some(ref mem_folder) = pkg.memory_folder {
        for file in &readable {
            let Some(inside) = path_inside(&file.parts, mem_folder) else {
                continue;
            };
            if inside.len() != 1 || !inside[0].to_ascii_lowercase().ends_with(".md") {
                continue;
            }
            let Ok(bytes) = read_zip_entry_bounded(&mut archive, file.index, MAX_BOT_FILE_BYTES)
            else {
                continue;
            };
            let Ok(content) = String::from_utf8(bytes) else {
                continue;
            };
            if content.trim().is_empty() || is_generated_memory_index(&inside[0], &content) {
                continue;
            }
            if memories.len() >= MIGRATION_MAX_BOT_MEMORIES {
                return Err("invalid_request");
            }
            memories.push(MigratedBotMemory {
                filename: format!("memory/{}", inside[0]),
                content: slice_chars(&content, MIGRATION_MAX_TEXT_CHARS),
            });
        }
    }

    let mut workspace_file_count = 0usize;
    let mut workspace_markdown_count = 0usize;
    let mut eligible_space_files = 0usize;
    let mut space_bytes = 0usize;
    let mut skipped_space = 0usize;

    if let Some(ref space_folder) = pkg.space_folder {
        for file in &readable {
            let Some(inside) = path_inside(&file.parts, space_folder) else {
                continue;
            };
            let rel = inside.join("/");
            if !is_safe_zip_entry_name(&rel) {
                continue;
            }
            if file.declared_size > MAX_SPACE_FILE_BYTES as u64 {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped_space += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{name}/space/{rel}"),
                        reason: "File exceeds workspace size limit".to_owned(),
                        path: Some(rel),
                    });
                }
                continue;
            }
            if eligible_space_files >= MAX_SPACE_FILES {
                workspace_file_count += 1;
                if rel.to_ascii_lowercase().ends_with(".md") {
                    workspace_markdown_count += 1;
                }
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped_space += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{name}/space/{rel}"),
                        reason: "Workspace file count exceeds limit".to_owned(),
                        path: Some(rel),
                    });
                }
                continue;
            }
            if space_bytes.saturating_add(file.declared_size as usize) > MAX_SPACE_TOTAL_BYTES {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{name}/space/{rel}"),
                        reason: "Workspace total size limit reached".to_owned(),
                        path: Some(rel),
                    });
                }
                break;
            }
            let actual =
                match read_zip_entry_bounded(&mut archive, file.index, MAX_SPACE_FILE_BYTES) {
                    Ok(b) => b.len(),
                    Err("entry_too_large") => {
                        if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                            skipped_space += 1;
                            skipped.push(SkippedItem {
                                source: "orca".to_owned(),
                                category: "unsupported".to_owned(),
                                label: format!("{name}/space/{rel}"),
                                reason: "File exceeds workspace size limit".to_owned(),
                                path: Some(rel),
                            });
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
            if space_bytes.saturating_add(actual) > MAX_SPACE_TOTAL_BYTES {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{name}/space/{rel}"),
                        reason: "Workspace total size limit reached".to_owned(),
                        path: Some(rel),
                    });
                }
                break;
            }
            space_bytes += actual;
            eligible_space_files += 1;
            workspace_file_count += 1;
            if rel.to_ascii_lowercase().ends_with(".md") {
                workspace_markdown_count += 1;
            }
        }
    }

    let bot = MigratedBot {
        id,
        source: "orca".to_owned(),
        name: name.clone(),
        handle,
        description: meta.description,
        role_markdown: slice_chars(role_text.unwrap_or(""), MIGRATION_MAX_TEXT_CHARS),
        memories,
        skill_refs: meta.skill_refs,
        routines: meta.routines,
        source_path: zip_path.to_string_lossy().into_owned(),
        origin: Some("kettu-zip".to_owned()),
        role_source: Some(role_source.to_owned()),
        avatar: meta.avatar,
        workspace_file_count: Some(workspace_file_count),
        workspace_markdown_count: Some(workspace_markdown_count),
        archive_size_bytes: Some(archive_size),
        zip_checked: Some(true),
        zip_traversal_rejected_count: (rejected_count > 0).then_some(rejected_count),
    };

    finalize_offline_bot_plan(
        MigrationPlanV1 {
            schema_version: MIGRATION_SCHEMA_VERSION,
            migrator_version: "offline-zip".to_owned(),
            generated_at: now_iso_string(),
            sources: Vec::new(),
            projects: Vec::new(),
            sessions: Vec::new(),
            bots: vec![bot],
            repo_init_scripts: Vec::new(),
            skipped,
            warnings: Vec::new(),
        },
        path_basename(&zip_path.to_string_lossy()),
        zip_path.to_path_buf(),
    )
}

/// Inspects an offline migration folder, Bot `.zip`, `kettu-migration.json`, or
/// `ROLE.md` / `SOUL.md` target into a validated, secret-sanitized `MigrationPlanV1`.
pub fn inspect_offline_target(target_path: &Path) -> Result<OfflineInspectResult, &'static str> {
    let resolved = fs::canonicalize(target_path).map_err(|_| "not_found")?;
    let meta = fs::metadata(&resolved).map_err(|_| "not_found")?;

    if meta.is_dir() {
        let manifest = resolved.join("kettu-migration.json");
        if fs::metadata(&manifest).is_ok_and(|m| m.is_file()) {
            return inspect_standard_manifest(&manifest);
        }
        return inspect_bot_folder(&resolved);
    }

    if meta.is_file() {
        let lower = resolved.to_string_lossy().to_ascii_lowercase();
        if lower.ends_with(".zip") {
            return inspect_zip_archive(&resolved);
        }
        let base = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if base == "kettu-migration.json" || lower.ends_with(".json") {
            return inspect_standard_manifest(&resolved);
        }
        if base == "role.md" || base == "soul.md" {
            let parent = resolved.parent().ok_or("invalid_request")?;
            return inspect_bot_folder(parent);
        }
    }

    Err("invalid_request")
}

fn push_workspace_file(
    bot_name: &str,
    rel: String,
    data: &[u8],
    files: &mut Vec<WorkspaceMoveFile>,
    skipped: &mut Vec<SkippedItem>,
) {
    if let Some(secret) = scan_migration_file_for_secrets(data) {
        skipped.push(SkippedItem {
            source: "orca".to_owned(),
            category: "secret-memory".to_owned(),
            label: format!("{bot_name}/space/{rel}"),
            reason: format!(
                "Workspace file skipped because it contains suspected secret ({secret})"
            ),
            path: Some(rel),
        });
        return;
    }
    files.push(WorkspaceMoveFile {
        path: rel,
        data_base64: STANDARD.encode(data),
    });
}

/// Safely extracts non-credential, secret-scanned `space/` files from an offline
/// Bot `.zip` archive or folder.
pub fn extract_bot_workspace_files(
    target_path: &Path,
    bot_name: &str,
) -> Result<(Vec<WorkspaceMoveFile>, Vec<SkippedItem>), &'static str> {
    let resolved = fs::canonicalize(target_path).map_err(|_| "not_found")?;
    let meta = fs::metadata(&resolved).map_err(|_| "not_found")?;

    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut total_bytes = 0usize;
    let mut skipped_space = 0usize;

    if meta.is_file()
        && resolved
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".zip")
    {
        let (mut archive, _, checked_files, folders, rejected_items) = open_checked_zip(&resolved)?;
        skipped.extend(rejected_items);
        let pkg = read_bot_package_from_zip(&mut archive, &checked_files, &folders)?;
        let Some(ref space_folder) = pkg.space_folder else {
            return Ok((files, skipped));
        };
        for file in &checked_files {
            let Some(inside) = path_inside(&file.parts, space_folder) else {
                continue;
            };
            let rel = inside.join("/");
            if !is_safe_zip_entry_name(&rel) {
                continue;
            }
            if is_migration_credential_path(&rel) {
                skipped.push(SkippedItem {
                    source: "orca".to_owned(),
                    category: "credential".to_owned(),
                    label: format!("{bot_name}/space/{rel}"),
                    reason: "Credential file excluded from workspace import".to_owned(),
                    path: Some(rel),
                });
                continue;
            }
            if file.declared_size > MAX_SPACE_FILE_BYTES as u64 {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped_space += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "File exceeds workspace size limit".to_owned(),
                        path: Some(rel),
                    });
                }
                continue;
            }
            if files.len() >= MAX_SPACE_FILES {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped_space += 1;
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "Workspace file count exceeds limit".to_owned(),
                        path: Some(rel),
                    });
                }
                continue;
            }
            let data = match read_zip_entry_bounded(&mut archive, file.index, MAX_SPACE_FILE_BYTES)
            {
                Ok(d) => d,
                Err("entry_too_large") => {
                    if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                        skipped_space += 1;
                        skipped.push(SkippedItem {
                            source: "orca".to_owned(),
                            category: "unsupported".to_owned(),
                            label: format!("{bot_name}/space/{rel}"),
                            reason: "File exceeds workspace size limit".to_owned(),
                            path: Some(rel),
                        });
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            if total_bytes.saturating_add(data.len()) > MAX_SPACE_TOTAL_BYTES {
                if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "unsupported".to_owned(),
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "Workspace total size limit reached".to_owned(),
                        path: Some(rel),
                    });
                }
                break;
            }
            total_bytes += data.len();
            push_workspace_file(bot_name, rel, &data, &mut files, &mut skipped);
        }
        return Ok((files, skipped));
    }

    if meta.is_dir() {
        let pkg = read_bot_package_from_folder(&resolved)?;
        let Some(ref space_folder) = pkg.space_folder else {
            return Ok((files, skipped));
        };
        let space_dir = resolved.join(space_folder);
        if !is_safe_contained_path(&resolved, &space_dir) {
            return Ok((files, skipped));
        }

        let mut stack: Vec<(PathBuf, String)> = vec![(space_dir, String::new())];
        let mut visited_files = 0usize;
        let mut space_full = false;

        while let Some((dir, prefix)) = stack.pop() {
            if space_full || visited_files >= MAX_PREVIEW_SPACE_FILES {
                break;
            }
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<(String, PathBuf)> = rd
                .flatten()
                .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));

            let mut subdirs = Vec::new();
            for (name, full) in entries {
                if space_full || visited_files >= MAX_PREVIEW_SPACE_FILES {
                    break;
                }
                let Ok(lmeta) = fs::symlink_metadata(&full) else {
                    continue;
                };
                if is_macos_extra(&name, lmeta.is_dir()) {
                    continue;
                }
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                if !is_safe_zip_entry_name(&rel) || is_migration_credential_path(&rel) {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: if is_migration_credential_path(&rel) {
                            "credential".to_owned()
                        } else {
                            "symlink-escape".to_owned()
                        },
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "Unsafe or credential file excluded from workspace import"
                            .to_owned(),
                        path: Some(full.to_string_lossy().into_owned()),
                    });
                    continue;
                }
                if is_symlink_or_reparse(&lmeta) || !is_safe_contained_path(&resolved, &full) {
                    skipped.push(SkippedItem {
                        source: "orca".to_owned(),
                        category: "symlink-escape".to_owned(),
                        label: format!("{bot_name}/space/{rel}"),
                        reason: "Symlink in bot folder was not followed".to_owned(),
                        path: Some(full.to_string_lossy().into_owned()),
                    });
                    continue;
                }
                if lmeta.is_dir() {
                    subdirs.push((full, rel));
                } else if lmeta.is_file() {
                    visited_files += 1;
                    if lmeta.len() > MAX_SPACE_FILE_BYTES as u64 {
                        if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                            skipped_space += 1;
                            skipped.push(SkippedItem {
                                source: "orca".to_owned(),
                                category: "unsupported".to_owned(),
                                label: format!("{bot_name}/space/{rel}"),
                                reason: "File exceeds workspace size limit".to_owned(),
                                path: Some(rel),
                            });
                        }
                        continue;
                    }
                    if files.len() >= MAX_SPACE_FILES {
                        if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                            skipped_space += 1;
                            skipped.push(SkippedItem {
                                source: "orca".to_owned(),
                                category: "unsupported".to_owned(),
                                label: format!("{bot_name}/space/{rel}"),
                                reason: "Workspace file count exceeds limit".to_owned(),
                                path: Some(rel),
                            });
                        }
                        continue;
                    }
                    if total_bytes.saturating_add(lmeta.len() as usize) > MAX_SPACE_TOTAL_BYTES {
                        if skipped_space < MAX_SKIPPED_SPACE_ITEMS {
                            skipped_space += 1;
                            skipped.push(SkippedItem {
                                source: "orca".to_owned(),
                                category: "unsupported".to_owned(),
                                label: format!("{bot_name}/space/{rel}"),
                                reason: "Workspace total size limit reached".to_owned(),
                                path: Some(rel),
                            });
                        }
                        space_full = true;
                        break;
                    }
                    if let Ok(data) = fs::read(&full) {
                        total_bytes += data.len();
                        push_workspace_file(bot_name, rel, &data, &mut files, &mut skipped);
                    }
                }
            }
            for sub in subdirs.into_iter().rev() {
                stack.push(sub);
            }
        }
    }

    Ok((files, skipped))
}
