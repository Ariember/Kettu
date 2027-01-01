use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use unicode_segmentation::UnicodeSegmentation;

const MAX_WORKSPACE_FILES: usize = 8;
const MAX_WORKSPACE_BYTES: u64 = 256 * 1024;
const MAX_WORKSPACE_SUGGESTIONS: usize = 32;
const MAX_ICON_IMAGE_BYTES: u64 = 32 * 1024;
const MAX_EMOJI_UTF16: usize = 32;
const MAX_BROWSE_LABEL_CHARS: usize = 128;

const PROJECT_ICON_NAMES: &[&str] = &[
    "folder",
    "code",
    "terminal",
    "git-branch",
    "bug",
    "wrench",
    "settings",
    "globe",
    "server",
    "database",
    "cloud",
    "cpu",
    "smartphone",
    "laptop",
    "sparkles",
    "brain",
    "robot",
    "flask",
    "rocket",
    "bolt",
    "palette",
    "layers",
    "cube",
    "package",
    "file",
    "book",
    "notebook",
    "briefcase",
    "chart",
    "shield",
    "lock",
    "compass",
    "home",
    "star",
    "heart",
    "flame",
    "bulb",
    "coffee",
    "gamepad",
    "music",
    "camera",
    "bookmark",
];

const PROJECT_ICON_COLORS: &[&str] = &[
    "red", "orange", "yellow", "green", "blue", "purple", "pink", "slate",
];

pub(super) fn is_valid_image_cache_file(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "png" | "webp" | "svg")
        && (16..=64).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch)
}

fn is_keycap_emoji(cluster: &str) -> bool {
    let mut chars = cluster.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, '#' | '*' | '0'..='9') {
        return false;
    }
    match (chars.next(), chars.next(), chars.next()) {
        (Some('\u{20E3}'), None, None) => true,
        (Some('\u{FE0F}'), Some('\u{20E3}'), None) => true,
        _ => false,
    }
}

fn is_extended_pictographic_scalar(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x00A9
            | 0x00AE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x231B
            | 0x2328
            | 0x2388
            | 0x23CF
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x24C2
            | 0x25AA..=0x25AB
            | 0x25B6
            | 0x25C0
            | 0x25FB..=0x25FE
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B05..=0x2B07
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1FAFF
    )
}

fn extract_single_emoji(raw: &str) -> Option<&str> {
    if has_control_char(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_EMOJI_UTF16 {
        return None;
    }
    let mut iter = trimmed.graphemes(true);
    let single = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    let mut chars = single.chars();
    let is_flag = matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(a), Some(b), None) if is_regional_indicator(a) && is_regional_indicator(b)
    );
    let is_emoji =
        is_flag || is_keycap_emoji(single) || single.chars().any(is_extended_pictographic_scalar);
    is_emoji.then_some(single)
}

/// Validates a project `icon` update value.
/// Returns `Ok(None)` for `null`, `Ok(Some(value))` for safe built-in `"icon"` or `"emoji"`,
/// `Err(UNSUPPORTED)` for `"image"` uploads/cache references, and `Err(INVALID)` for malformed values.
pub(super) fn validate_icon_input(raw: &Value) -> ResultOf<Option<Value>> {
    if raw.is_null() {
        return Ok(None);
    }
    let obj = raw.as_object().ok_or(INVALID)?;
    let kind = obj.get("kind").and_then(Value::as_str).ok_or(INVALID)?;
    match kind {
        "icon" => {
            let value = obj.get("value").and_then(Value::as_str).ok_or(INVALID)?;
            if !PROJECT_ICON_NAMES.contains(&value) {
                return Err(INVALID);
            }
            match obj.get("color") {
                None | Some(Value::Null) => Ok(Some(json!({"kind": "icon", "value": value}))),
                Some(Value::String(color)) if PROJECT_ICON_COLORS.contains(&color.as_str()) => Ok(
                    Some(json!({"kind": "icon", "value": value, "color": color})),
                ),
                _ => Err(INVALID),
            }
        }
        "emoji" => {
            if obj.get("color").is_some_and(|v| !v.is_null()) {
                return Err(INVALID);
            }
            let raw_val = obj.get("value").and_then(Value::as_str).ok_or(INVALID)?;
            let emoji = extract_single_emoji(raw_val).ok_or(INVALID)?;
            Ok(Some(json!({"kind": "emoji", "value": emoji})))
        }
        "image" => {
            if obj.get("color").is_some_and(|v| !v.is_null()) {
                return Err(INVALID);
            }
            if !obj.get("value").is_some_and(Value::is_string) {
                return Err(INVALID);
            }
            Err(UNSUPPORTED)
        }
        _ => Err(INVALID),
    }
}

/// Reads a safe cached PNG or WebP icon image under `state/project-icons/` and returns a
/// hydrated `data:` URL. Returns `None` on missing, oversized, symlinked, or non-raster files.
pub(super) fn hydrate_cached_image_data_url(profile: &Path, file_name: &str) -> Option<String> {
    if !is_valid_image_cache_file(file_name) {
        return None;
    }
    let mime = if file_name.ends_with(".png") {
        "image/png"
    } else if file_name.ends_with(".webp") {
        "image/webp"
    } else {
        return None;
    };
    let Ok(Some((path, meta))) = probe_rel_entry(profile, &["state", "project-icons", file_name])
    else {
        return None;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ICON_IMAGE_BYTES {
        return None;
    }
    let Ok(file) = open_safe_regular_file(&path, &meta) else {
        return None;
    };
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if file
        .take(MAX_ICON_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.is_empty()
        || bytes.len() as u64 > MAX_ICON_IMAGE_BYTES
    {
        return None;
    }
    let valid_magic = match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    };
    if !valid_magic {
        return None;
    }
    Some(format!(
        "data:{mime};base64,{}",
        BASE64_STANDARD.encode(&bytes)
    ))
}

/// Deletes `<profile>/state/project-icons/<file_name>` if no project in `remaining_projects`
/// still references it. Refuses symlinks and unsafe filenames.
pub(super) fn remove_unused_image_icon(
    profile: &Path,
    file_name: &str,
    remaining_projects: &[Value],
) {
    if !is_valid_image_cache_file(file_name) {
        return;
    }
    let still_used = remaining_projects.iter().any(|row| {
        row.get("icon")
            .and_then(Value::as_object)
            .is_some_and(|icon| {
                icon.get("kind").and_then(Value::as_str) == Some("image")
                    && icon.get("value").and_then(Value::as_str) == Some(file_name)
            })
    });
    if still_used {
        return;
    }
    if let Ok(Some((path, meta))) = probe_rel_entry(profile, &["state", "project-icons", file_name])
        && meta.is_file()
        && !is_symlink_or_reparse(&meta)
    {
        let _ = fs::remove_file(path);
    }
}

pub(super) fn canonicalize_existing_dir(raw: &str) -> Option<String> {
    let real = fs::canonicalize(raw).ok()?;
    if !real.is_dir() {
        return None;
    }
    let text = real.to_str()?;
    #[cfg(windows)]
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    if !is_absolute_path(text, HOST_IS_WINDOWS) || has_control_char(text) {
        return None;
    }
    Some(text.to_owned())
}

fn git_entry_exists(folder: &str) -> bool {
    fs::symlink_metadata(Path::new(folder).join(".git"))
        .is_ok_and(|m| !is_symlink_or_reparse(&m) && (m.is_dir() || m.is_file()))
}

fn rel_key(relative: &str) -> String {
    if HOST_IS_WINDOWS {
        relative.to_lowercase()
    } else {
        relative.to_owned()
    }
}

fn relative_between(base: &str, target: &str) -> Option<String> {
    let base_key = key(base);
    let target_key = key(target);
    let sep = if HOST_IS_WINDOWS { '\\' } else { '/' };
    let prefix = if base_key.ends_with(sep) {
        base_key.clone()
    } else {
        format!("{base_key}{sep}")
    };
    if !target_key.starts_with(&prefix) {
        return None;
    }
    let target_clean = if HOST_IS_WINDOWS {
        strip_windows_prefix(target)
    } else {
        target.to_owned()
    };
    let base_clean = if HOST_IS_WINDOWS {
        strip_windows_prefix(base)
    } else {
        base.to_owned()
    };
    let base_segs: Vec<&str> = base_clean.split(sep).filter(|s| !s.is_empty()).collect();
    let target_segs: Vec<&str> = target_clean.split(sep).filter(|s| !s.is_empty()).collect();
    if target_segs.len() <= base_segs.len() {
        return None;
    }
    let rest = target_segs[base_segs.len()..].join("/");
    normalize_repository_path(&rest)
}

fn join_relative(base: &str, relative: &str) -> String {
    let mut out = PathBuf::from(base);
    for seg in relative.split('/') {
        out.push(seg);
    }
    out.to_string_lossy().into_owned()
}

/// Validates and persists a manually chosen Git repository located inside a registered project's
/// primary folder or one of its associated multi-root `folders`.
///
/// Returns `(project_path, display_repository_path, already_present, mutated)`.
pub(super) fn add_repository(
    data: &Value,
    store: &mut Value,
    records: &[ProjectRecord],
    handles: &Handles,
) -> ResultOf<(String, String, bool, bool)> {
    fields(data, &["handle", "repositoryPath", "browseHandle"])?;
    let index = authorize_project(handles, records, &data["handle"])?;
    let has_path = data.get("repositoryPath").is_some();
    let has_browse = data.get("browseHandle").is_some();
    if has_path == has_browse {
        return Err(INVALID);
    }
    if has_browse {
        let _ = text(&data["browseHandle"], 64)?;
        return Err("project_unavailable");
    }

    let raw_path = text(&data["repositoryPath"], 4096)?;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || !is_absolute_path(trimmed, HOST_IS_WINDOWS) {
        return Err(INVALID);
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(RESTRICTED);
    }
    let canonical_repo = canonicalize_existing_dir(trimmed).ok_or(INVALID)?;
    let record = &records[index];
    let canonical_primary =
        canonicalize_existing_dir(&record.path).unwrap_or_else(|| record.path.clone());

    if key(&canonical_repo) == key(&canonical_primary) {
        if !is_in_repository(&canonical_repo) {
            return Err(INVALID);
        }
        return Ok((record.path.clone(), record.path.clone(), true, false));
    }

    if is_inside(&canonical_repo, &canonical_primary, HOST_IS_WINDOWS) {
        if !git_entry_exists(&canonical_repo) {
            return Err(INVALID);
        }
        let relative = relative_between(&canonical_primary, &canonical_repo).ok_or(INVALID)?;
        let rkey = rel_key(&relative);
        let display_path = join_relative(&record.path, &relative);

        let before_repos = git::project_repositories(
            &record.path,
            &record.folders,
            &record.ignore_repositories,
            &record.remembered_repositories,
        );
        let already_present = before_repos.iter().any(|entry| {
            entry["source"] == "discovered"
                && entry["path"]
                    .as_str()
                    .is_some_and(|p| key(p) == key(&display_path))
        });
        let was_ignored = record
            .ignore_repositories
            .iter()
            .any(|entry| rel_key(entry) == rkey);
        let already_remembered = record
            .remembered_repositories
            .iter()
            .any(|entry| normalize_repository_path(entry).is_some_and(|n| rel_key(&n) == rkey));
        let covered_by_shallow =
            relative.split('/').count() <= 2 && already_present && !already_remembered;
        let need_remember = !covered_by_shallow && !already_remembered;

        if need_remember && record.remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
            return Err(INVALID);
        }

        let mutated = was_ignored || need_remember;
        if mutated {
            let row = &mut store["projects"][index];
            if was_ignored {
                let kept: Vec<Value> = row
                    .get("ignoreRepositories")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|entry| {
                        entry
                            .as_str()
                            .and_then(normalize_repository_path)
                            .is_none_or(|n| rel_key(&n) != rkey)
                    })
                    .cloned()
                    .collect();
                set_optional(
                    row,
                    "ignoreRepositories",
                    (!kept.is_empty()).then(|| json!(kept)),
                );
            }
            if need_remember {
                let mut current: Vec<Value> = row
                    .get("rememberedRepositories")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let exists = current.iter().any(|entry| {
                    entry
                        .as_str()
                        .and_then(normalize_repository_path)
                        .is_some_and(|n| rel_key(&n) == rkey)
                });
                if !exists {
                    if current.len() >= MAX_REMEMBERED_REPOSITORIES {
                        return Err(INVALID);
                    }
                    current.push(json!(relative));
                    row["rememberedRepositories"] = Value::Array(current);
                }
            }
        }

        return Ok((record.path.clone(), display_path, already_present, mutated));
    }

    for folder in &record.folders {
        let canonical_folder = canonicalize_existing_dir(folder).unwrap_or_else(|| folder.clone());
        if key(&canonical_repo) == key(&canonical_folder) {
            if !is_in_repository(&canonical_repo) {
                return Err(INVALID);
            }
            return Ok((record.path.clone(), folder.clone(), true, false));
        }
        if !is_inside(&canonical_repo, &canonical_folder, HOST_IS_WINDOWS) {
            continue;
        }
        if !git_entry_exists(&canonical_repo) {
            return Err(INVALID);
        }
        let Some(rel_in_folder) = relative_between(&canonical_folder, &canonical_repo) else {
            continue;
        };
        let display_path = join_relative(folder, &rel_in_folder);
        let target_key = key(&display_path);

        let before_repos = git::project_repositories(
            &record.path,
            &record.folders,
            &record.ignore_repositories,
            &record.remembered_repositories,
        );
        let already_present = before_repos.iter().any(|entry| {
            entry["source"] == "added"
                && entry["path"].as_str().is_some_and(|p| key(p) == target_key)
        });
        let already_remembered = record
            .remembered_repositories
            .iter()
            .any(|entry| is_absolute_path(entry, HOST_IS_WINDOWS) && key(entry) == target_key);

        let mutated = !already_remembered;
        if mutated {
            if record.remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
                return Err(INVALID);
            }
            let row = &mut store["projects"][index];
            let mut current: Vec<Value> = row
                .get("rememberedRepositories")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let exists = current.iter().any(|entry| {
                entry
                    .as_str()
                    .is_some_and(|s| is_absolute_path(s, HOST_IS_WINDOWS) && key(s) == target_key)
            });
            if !exists {
                if current.len() >= MAX_REMEMBERED_REPOSITORIES {
                    return Err(INVALID);
                }
                current.push(json!(display_path));
                row["rememberedRepositories"] = Value::Array(current);
            }
        }

        return Ok((record.path.clone(), display_path, already_present, mutated));
    }

    Err(INVALID)
}

fn sanitize_label(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    for ch in raw.chars() {
        let is_bidi = matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        let mapped = if ch.is_control() || is_bidi { ' ' } else { ch };
        if mapped.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(mapped);
            prev_ws = false;
        }
    }
    let trimmed = out.trim();
    let bounded: String = trimmed.chars().take(MAX_BROWSE_LABEL_CHARS).collect();
    let redacted = crate::desktop::files::redact_log_text(&bounded);
    let final_str = redacted.trim();
    if final_str.is_empty() {
        fallback.to_owned()
    } else {
        final_str.to_owned()
    }
}

/// Strips JSONC `//` line comments, `/* */` block comments, and trailing commas outside strings.
fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut no_comments = String::with_capacity(len);
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < len {
        let b = bytes[i];
        if in_string {
            let ch = input[i..].chars().next().unwrap();
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push('"');
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        no_comments.push(ch);
        i += ch.len_utf8();
    }

    // Remove trailing commas before `]` or `}` outside string literals.
    let src = no_comments.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut j = 0usize;
    in_string = false;
    escaped = false;
    while j < src.len() {
        let b = src[j];
        if in_string {
            let ch = no_comments[j..].chars().next().unwrap();
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            j += ch.len_utf8();
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < src.len() && src[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < src.len() && matches!(src[k], b']' | b'}') {
                j += 1;
                continue;
            }
        }
        let ch = no_comments[j..].chars().next().unwrap();
        out.push(ch);
        j += ch.len_utf8();
    }
    out
}

/// Reads `*.code-workspace` files in `project_path` (with tolerant JSONC parsing) and returns
/// existing external directories not yet in `existing_folders`.
pub(super) fn discover_workspace_suggestions(
    project_path: &str,
    existing_folders: &[String],
) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(project_path) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_name) = entry.file_name().into_string() else {
            continue;
        };
        if !file_name.to_ascii_lowercase().ends_with(".code-workspace") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_WORKSPACE_BYTES {
            continue;
        }
        files.push((file_name, path, meta));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.truncate(MAX_WORKSPACE_FILES);
    if files.is_empty() {
        return Vec::new();
    }

    let canonical_project =
        canonicalize_existing_dir(project_path).unwrap_or_else(|| project_path.to_owned());
    let mut seen = HashSet::from([key(&canonical_project)]);
    for existing in existing_folders {
        let canon = canonicalize_existing_dir(existing).unwrap_or_else(|| existing.clone());
        seen.insert(key(&canon));
    }

    let mut suggestions = Vec::new();
    for (_, file_path, meta) in files {
        if suggestions.len() >= MAX_WORKSPACE_SUGGESTIONS {
            break;
        }
        let Ok(file) = open_safe_regular_file(&file_path, &meta) else {
            continue;
        };
        let mut raw = String::new();
        if file
            .take(MAX_WORKSPACE_BYTES + 1)
            .read_to_string(&mut raw)
            .is_err()
            || raw.len() as u64 > MAX_WORKSPACE_BYTES
        {
            continue;
        }
        let cleaned = strip_jsonc(raw.trim_start_matches('\u{FEFF}'));
        let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(&cleaned) else {
            continue;
        };
        let Some(folders) = parsed.get("folders").and_then(Value::as_array) else {
            continue;
        };
        for item in folders {
            if suggestions.len() >= MAX_WORKSPACE_SUGGESTIONS {
                break;
            }
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(candidate) = obj.get("path").and_then(Value::as_str) else {
                continue;
            };
            let trimmed = candidate.trim();
            if trimmed.is_empty() || trimmed.contains('\0') || has_control_char(trimmed) {
                continue;
            }
            let resolved = if is_absolute_path(trimmed, HOST_IS_WINDOWS) {
                PathBuf::from(trimmed)
            } else {
                Path::new(project_path).join(trimmed)
            };
            let Some(resolved_str) = resolved.to_str() else {
                continue;
            };
            let Some(canonical) = canonicalize_existing_dir(resolved_str) else {
                continue;
            };
            let ckey = key(&canonical);
            if seen.contains(&ckey) || is_inside(&canonical, &canonical_project, HOST_IS_WINDOWS) {
                continue;
            }
            seen.insert(ckey);
            let fallback = name(&canonical);
            let label = obj
                .get("name")
                .and_then(Value::as_str)
                .map(|s| sanitize_label(s, fallback))
                .unwrap_or_else(|| sanitize_label(fallback, fallback));
            suggestions.push(json!({"path": canonical, "name": label}));
        }
    }
    suggestions
}
