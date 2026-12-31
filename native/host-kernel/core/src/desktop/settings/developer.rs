//! Local `setScratchRoot`, `pickDeveloperPath`, and scratch-root disk safety
//! validation matching `src/agent-host/scratch.ts`,
//! `native/desktop/preview/live-desktop-preferences.ts`, and
//! `native/desktop/preview/live-developer-tools.ts`.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

use super::persist::{prepare_raw_for_write, write_settings_json};
use super::service::read_state_json;
use super::{
    NEEDS_HOST, has_ascii_control, has_control_char, has_parent_segment, is_absolute_stored_path,
    is_symlink_or_reparse, json_i64_opt, utf16_len,
};

const MAX_SCRATCH_ROOT_CHARS: usize = 4_096;
const MAX_DEV_PATH_CHARS: usize = 4_096;

/// Verifies scratch root safety on disk (absolute, no traversal/control chars,
/// not system/drive/home root, nearest ancestor is a directory, and in direct
/// mode never overlaps any registered project folder or its ancestor).
///
/// Returns:
/// - `Ok(())` when safe
/// - `Err("invalid_request")` when the path violates scratch safety rules
/// - `Err("needs_host")` only when `state/projects.json` is unreadable/corrupt
pub(super) fn assert_safe_scratch_root_on_disk(
    profile: &Path,
    dir: &str,
    direct_mode: bool,
) -> Result<(), &'static str> {
    let home = current_home_dir();
    validate_scratch_root_path(dir, home.as_deref())?;

    let resolved = normalize_platform_path(dir);

    // Walk up until the nearest existing ancestor and verify it is a directory.
    let mut probe = resolved.as_path();
    loop {
        match fs::metadata(probe) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err("invalid_request");
                }
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = probe.parent() else {
                    break;
                };
                if parent == probe {
                    break;
                }
                probe = parent;
            }
            Err(err) if err.kind() == io::ErrorKind::NotADirectory => {
                return Err("invalid_request");
            }
            Err(_) => break,
        }
    }

    let canonical = canonicalize_existing_or_missing(&resolved);
    let canonical_home = home.as_deref().map(normalize_platform_path).map(|h| {
        fs::canonicalize(&h)
            .map(|p| strip_windows_verbatim(&p))
            .unwrap_or(h)
    });

    if let Some(ch) = canonical_home.as_deref() {
        validate_scratch_root_path(&canonical.to_string_lossy(), Some(&ch.to_string_lossy()))?;
    }
    validate_scratch_root_path(&canonical.to_string_lossy(), home.as_deref())?;

    if direct_mode {
        let projects = read_registered_project_paths(profile)?;
        if !projects.is_empty() {
            let mut candidates = vec![canonical.clone()];
            if path_key(&canonical) != path_key(&resolved) {
                candidates.push(resolved);
            }
            for raw_proj in &projects {
                if raw_proj.is_empty() || !is_absolute_stored_path(raw_proj) {
                    continue;
                }
                let norm_proj = normalize_platform_path(raw_proj);
                let canon_proj = canonicalize_existing_or_missing(&norm_proj);
                let mut proj_forms = vec![canon_proj.clone()];
                if path_key(&canon_proj) != path_key(&norm_proj) {
                    proj_forms.push(norm_proj);
                }
                for cand in &candidates {
                    for proj in &proj_forms {
                        if same_path(cand, proj) || is_inside(cand, proj) || is_inside(proj, cand) {
                            return Err("invalid_request");
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

pub(super) fn handle_set_scratch_root(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.keys().any(|k| k != "action" && k != "path") {
        return Err("unexpected_field");
    }
    let Some(path_val) = data.get("path") else {
        return Err("invalid_request");
    };
    let profile_str = profile.to_str().ok_or(NEEDS_HOST)?;
    let current_subdirs = snapshot
        .pointer("/general/scratchSessionSubdirs")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let next_path: Option<String> = match path_val {
        Value::Null => None,
        Value::String(s) => {
            if utf16_len(s) > MAX_SCRATCH_ROOT_CHARS {
                return Err("invalid_request");
            }
            assert_safe_scratch_root_on_disk(profile, s, !current_subdirs)?;
            // Mirror `!(await lstat(path)).isDirectory()`: must exist as a real directory
            // (not a symlink or file).
            let meta = fs::symlink_metadata(s).map_err(|_| "invalid_request")?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("invalid_request");
            }
            Some(s.clone())
        }
        _ => return Err("invalid_request"),
    };

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_subdirs = if next_path.is_none() {
        true
    } else {
        current_subdirs
    };

    // Update desktopPreferences.scratchRoot in raw settings.
    {
        let dp = next_raw
            .entry("desktopPreferences")
            .or_insert_with(|| Value::Object(Map::new()));
        if !dp.is_object() {
            *dp = Value::Object(Map::new());
        }
        if let Some(dp_obj) = dp.as_object_mut() {
            match &next_path {
                Some(p) => {
                    dp_obj.insert("scratchRoot".into(), Value::String(p.clone()));
                }
                None => {
                    dp_obj.insert("scratchRoot".into(), Value::Null);
                }
            }
        }
    }

    if next_path.is_none() {
        let raw_gen = next_raw
            .entry("general")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(g) = raw_gen.as_object_mut() {
            g.insert("scratchSessionSubdirs".into(), Value::Bool(true));
        }
        if let Some(g) = next_snap.get_mut("general").and_then(Value::as_object_mut) {
            g.insert("scratchSessionSubdirs".into(), Value::Bool(true));
        }
    }

    let next_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    let reply = json!({
        "profile": profile_str,
        "scratchRoot": next_path.map_or(Value::Null, Value::String),
        "scratchSessionSubdirs": next_subdirs,
    });
    Ok((reply, Some((next_raw_val, Value::Object(next_snap)))))
}

pub(super) fn handle_pick_developer_path(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 || !data.contains_key("path") {
        return Err("invalid_request");
    }
    let field = data
        .get("field")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if field != "shellPath" && field != "worktreeRoot" {
        return Err("invalid_request");
    }

    let resolved: Option<String> = match data.get("path") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.is_empty()
                || utf16_len(s) > MAX_DEV_PATH_CHARS
                || has_control_char(s)
                || !is_absolute_stored_path(s)
                || has_parent_segment(s)
            {
                return Err("invalid_request");
            }
            let norm = normalize_platform_path(s);
            let norm_str = norm.to_str().ok_or("invalid_request")?.to_owned();
            if field == "worktreeRoot" {
                let meta = fs::metadata(&norm).map_err(|_| "not_found")?;
                if !meta.is_dir() {
                    return Err("invalid_request");
                }
            } else {
                validate_shell_executable(&norm)?;
            }
            Some(norm_str)
        }
        _ => return Err("invalid_request"),
    };

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let prev_dev = next_raw.get("developerPaths").and_then(Value::as_object);
    let mut shell_path = prev_dev
        .and_then(|d| d.get("shellPath"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut worktree_root = prev_dev
        .and_then(|d| d.get("worktreeRoot"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    if field == "shellPath" {
        shell_path = resolved;
    } else {
        worktree_root = resolved;
    }

    if shell_path.is_none() && worktree_root.is_none() {
        next_raw.remove("developerPaths");
    } else {
        next_raw.insert(
            "developerPaths".into(),
            json!({
                "shellPath": shell_path.as_deref(),
                "worktreeRoot": worktree_root.as_deref(),
            }),
        );
    }

    let next_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    Ok((
        json!({
            "shellPath": shell_path,
            "worktreeRoot": worktree_root,
        }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn validate_shell_executable(path: &Path) -> Result<(), &'static str> {
    let meta = fs::metadata(path).map_err(|_| "invalid_request")?;
    if !meta.is_file() {
        return Err("invalid_request");
    }

    #[cfg(windows)]
    {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "exe" | "com" | "cmd" | "bat") {
            return Err("invalid_request");
        }
        if matches!(ext.as_str(), "exe" | "com") && is_windows_pe_gui_binary(path)? {
            return Err("invalid_request");
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (meta.permissions().mode() & 0o111) == 0 {
                return Err("invalid_request");
            }
        }
        // On POSIX, macOS `.app` bundle / Linux ELF GUI detection inspects Info.plist
        // and DT_NEEDED / `.desktop` entries; delegate non-script binaries to Node.
        let s = path.to_string_lossy();
        if s.contains(".app/Contents/MacOS/") {
            return Err(NEEDS_HOST);
        }
        if let Ok(mut f) = File::open(path) {
            let mut magic = [0u8; 4];
            if f.read(&mut magic).unwrap_or(0) == 4 && magic == [0x7f, b'E', b'L', b'F'] {
                return Err(NEEDS_HOST);
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn is_windows_pe_gui_binary(path: &Path) -> Result<bool, &'static str> {
    const DOS_MAGIC: u16 = 0x5a4d;
    const PE_SIG: u32 = 0x0000_4550;
    const PE32_MAGIC: u16 = 0x010b;
    const PE32_PLUS_MAGIC: u16 = 0x020b;
    const IMAGE_SUBSYSTEM_WINDOWS_GUI: u16 = 2;
    const MAX_PE_OFFSET: u64 = 16 * 1024 * 1024;

    let mut file = File::open(path).map_err(|_| "invalid_request")?;
    let mut dos = [0u8; 64];
    if file.read_exact(&mut dos).is_err() {
        return Ok(false);
    }
    if u16::from_le_bytes([dos[0], dos[1]]) != DOS_MAGIC {
        return Ok(false);
    }
    let pe_offset = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]) as u64;
    if pe_offset > MAX_PE_OFFSET {
        return Ok(false);
    }
    if file.seek(SeekFrom::Start(pe_offset)).is_err() {
        return Ok(false);
    }
    let mut header = [0u8; 96];
    let n = file.read(&mut header).unwrap_or(0);
    if n < 24 + 70 {
        return Ok(false);
    }
    if u32::from_le_bytes([header[0], header[1], header[2], header[3]]) != PE_SIG {
        return Ok(false);
    }
    let opt_size = u16::from_le_bytes([header[20], header[21]]);
    if opt_size < 70 {
        return Ok(false);
    }
    let magic = u16::from_le_bytes([header[24], header[25]]);
    if magic != PE32_MAGIC && magic != PE32_PLUS_MAGIC {
        return Ok(false);
    }
    let subsystem = u16::from_le_bytes([header[24 + 68], header[24 + 69]]);
    Ok(subsystem == IMAGE_SUBSYSTEM_WINDOWS_GUI)
}

fn validate_scratch_root_path(value: &str, home: Option<&str>) -> Result<(), &'static str> {
    if value.is_empty()
        || utf16_len(value) > MAX_SCRATCH_ROOT_CHARS
        || value.trim().is_empty()
        || has_ascii_control(value)
    {
        return Err("invalid_request");
    }
    let trimmed = value.trim();
    if trimmed
        .strip_prefix('~')
        .is_some_and(|rest| rest.chars().all(|c| c == '/' || c == '\\'))
    {
        return Err("invalid_request");
    }
    if has_parent_segment(value) {
        return Err("invalid_request");
    }
    let candidate = strip_windows_prefix_str(value);
    if !is_absolute_stored_path(&candidate) {
        return Err("invalid_request");
    }
    let resolved = normalize_platform_path(&candidate);
    if is_root_directory(&resolved) {
        return Err("invalid_request");
    }
    if let Some(h) = home
        && !h.is_empty()
        && is_absolute_stored_path(h)
    {
        let resolved_home = normalize_platform_path(h);
        if path_key(&resolved) == path_key(&resolved_home) {
            return Err("invalid_request");
        }
    }
    Ok(())
}

fn current_home_dir() -> Option<String> {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let drive = std::env::var("HOMEDRIVE").ok()?;
                let path = std::env::var("HOMEPATH").ok()?;
                let combined = format!("{drive}{path}");
                (!combined.is_empty()).then_some(combined)
            })
            .or_else(|| std::env::var("HOME").ok().filter(|s| !s.is_empty()))
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").ok().filter(|s| !s.is_empty())
    }
}

fn strip_windows_prefix_str(value: &str) -> String {
    if cfg!(windows) {
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = value.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    value.to_owned()
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(strip_windows_prefix_str(&s))
}

fn normalize_platform_path(value: &str) -> PathBuf {
    let cleaned = if cfg!(windows) {
        strip_windows_prefix_str(value).replace('/', "\\")
    } else {
        value.to_owned()
    };
    let mut out = PathBuf::new();
    for comp in Path::new(&cleaned).components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_root_directory(path: &Path) -> bool {
    let mut comps = path.components();
    match (comps.next(), comps.next(), comps.next()) {
        (Some(Component::RootDir), None, None) => true,
        (Some(Component::Prefix(_)), Some(Component::RootDir), None) => true,
        (Some(Component::Prefix(_)), None, None) => true,
        _ => false,
    }
}

fn canonicalize_existing_or_missing(resolved: &Path) -> PathBuf {
    let mut current = resolved.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs::canonicalize(&current) {
            Ok(canon) => {
                let mut base = strip_windows_verbatim(&canon);
                for seg in tail.into_iter().rev() {
                    base.push(seg);
                }
                return base;
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                let Some(name) = current.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return resolved.to_path_buf();
                };
                let Some(parent) = current.parent() else {
                    return resolved.to_path_buf();
                };
                if parent == current {
                    return resolved.to_path_buf();
                }
                tail.push(name);
                current = parent.to_path_buf();
            }
            Err(_) => return resolved.to_path_buf(),
        }
    }
}

fn path_key(path: &Path) -> String {
    let mut s = strip_windows_verbatim(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        s = s.replace('/', "\\").to_lowercase();
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
    } else {
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
    }
    s
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    let child_key = path_key(child);
    let parent_key = path_key(parent);
    if child_key == parent_key {
        return false;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    if parent_key.ends_with(sep) {
        child_key.starts_with(&parent_key)
    } else {
        child_key
            .strip_prefix(&parent_key)
            .is_some_and(|rest| rest.starts_with(sep))
    }
}

fn read_registered_project_paths(profile: &Path) -> Result<Vec<String>, &'static str> {
    let Some(doc) = read_state_json(profile, "projects.json")? else {
        return Ok(Vec::new());
    };
    let obj = doc.as_object().ok_or(NEEDS_HOST)?;
    if json_i64_opt(obj.get("version")) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let path = rec.get("path").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        out.push(path.to_owned());
        if let Some(folders) = rec.get("folders").and_then(Value::as_array) {
            for f in folders {
                let fs_str = f.as_str().ok_or(NEEDS_HOST)?;
                out.push(fs_str.to_owned());
            }
        }
    }
    Ok(out)
}
