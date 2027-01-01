//! Atomic, symlink-safe filesystem storage for `<profile>/marketplace/roles/*.md`
//! matching `src/agent-host/roles/service.ts` and `native/desktop/preview/live-roles.ts`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use super::format::{RoleDefinition, parse_role, project_role, serialize_role};
use super::wire::{ROLE_FILE_BYTES, SaveMode, SaveRequest, WireRole, is_valid_role_slug};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(windows)]
fn is_windows_reserved_slug(slug: &str) -> bool {
    let base = slug.split('.').next().unwrap_or(slug);
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(not(windows))]
fn is_windows_reserved_slug(_slug: &str) -> bool {
    false
}

/// Canonicalizes and validates the profile directory without traversing symlinks for its target.
pub(super) fn validate_profile_root(profile: &Path) -> Result<PathBuf, &'static str> {
    if !profile.is_absolute() {
        return Err("operation_restricted");
    }
    let canonical = fs::canonicalize(profile).map_err(|_| "operation_restricted")?;
    let meta = fs::symlink_metadata(&canonical).map_err(|_| "operation_restricted")?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    Ok(canonical)
}

/// Probes `<real_profile>/marketplace/roles` without creating directories.
/// Rejects symlinks, reparse points, and non-directory entries with `operation_restricted`.
pub(super) fn probe_roles_dir(real_profile: &Path) -> Result<Option<PathBuf>, &'static str> {
    let mut cur = real_profile.to_path_buf();
    for part in ["marketplace", "roles"] {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if !meta.is_dir() || is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(Some(cur))
}

/// Ensures `<real_profile>/marketplace/roles` exists step-by-step without following symlinks.
pub(super) fn ensure_roles_dir(real_profile: &Path) -> Result<PathBuf, &'static str> {
    let mut cur = real_profile.to_path_buf();
    for part in ["marketplace", "roles"] {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if !meta.is_dir() || is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                match fs::create_dir(&cur) {
                    Ok(()) => {}
                    Err(create_err) if create_err.kind() == ErrorKind::AlreadyExists => {}
                    Err(_) => return Err("request_failed"),
                }
                let meta = fs::symlink_metadata(&cur).map_err(|_| "request_failed")?;
                if !meta.is_dir() || is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(cur)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Option<File> {
    if !lstat_meta.is_file() || is_symlink_or_reparse(lstat_meta) {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).ok()?;
    let opened_meta = file.metadata().ok()?;
    if !opened_meta.is_file() || is_symlink_or_reparse(&opened_meta) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return None;
        }
    }
    Some(file)
}

fn read_role_file_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) || meta.len() > ROLE_FILE_BYTES as u64 {
        return None;
    }
    let file = open_safe_regular_file(path, &meta)?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(ROLE_FILE_BYTES));
    file.take(ROLE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > ROLE_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn list_dir_entries(roles_dir: &Path) -> Result<Vec<String>, &'static str> {
    let read_dir = match fs::read_dir(roles_dir) {
        Ok(iter) => iter,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("request_failed"),
    };
    let mut names = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|_| "request_failed")?;
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Lists all valid user roles from `<profile>/marketplace/roles/*.md` sorted by filename.
pub(super) fn list_roles(profile: &Path) -> Result<Vec<WireRole>, &'static str> {
    let real_profile = validate_profile_root(profile)?;
    let Some(roles_dir) = probe_roles_dir(&real_profile)? else {
        return Ok(Vec::new());
    };
    let file_names = list_dir_entries(&roles_dir)?;
    let mut out = Vec::new();
    for file_name in file_names {
        if file_name.starts_with('.') || !file_name.ends_with(".md") {
            continue;
        }
        let stem = &file_name[..file_name.len() - 3];
        if !is_valid_role_slug(stem) {
            continue;
        }
        let file_path = roles_dir.join(&file_name);
        let Some(text) = read_role_file_text(&file_path) else {
            continue;
        };
        let Some(def) = parse_role(&text) else {
            continue;
        };
        if let Ok(wire) = project_role(stem, def) {
            out.push(wire);
        }
    }
    Ok(out)
}

fn temp_role_path(roles_dir: &Path, slug: &str) -> Result<PathBuf, &'static str> {
    use std::fmt::Write as _;
    let mut entropy = [0u8; 16];
    getrandom::fill(&mut entropy).map_err(|_| "request_failed")?;
    let mut hex = String::with_capacity(32);
    for byte in entropy {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(roles_dir.join(format!(".{slug}.{}.{hex}.tmp", std::process::id())))
}

fn write_temp_file(tmp_path: &Path, content: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp_path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn is_hardlink_unsupported(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::PermissionDenied
            | ErrorKind::Unsupported
            | ErrorKind::InvalidInput
            | ErrorKind::CrossesDevices
    )
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    let (Ok(meta_a), Ok(meta_b)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    if !meta_a.is_file()
        || !meta_b.is_file()
        || is_symlink_or_reparse(&meta_a)
        || is_symlink_or_reparse(&meta_b)
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta_a.dev() == meta_b.dev() && meta_a.ino() == meta_b.ino()
    }
    #[cfg(not(unix))]
    {
        match (fs::canonicalize(a), fs::canonicalize(b)) {
            (Ok(canon_a), Ok(canon_b)) => canon_a == canon_b,
            _ => false,
        }
    }
}

/// Atomically creates a new role file, refusing to overwrite any existing entry at `target_path`.
fn write_new_role_file(
    roles_dir: &Path,
    target_path: &Path,
    markdown: &str,
    slug: &str,
) -> Result<(), &'static str> {
    let tmp_path = temp_role_path(roles_dir, slug)?;
    if write_temp_file(&tmp_path, markdown).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    match fs::hard_link(&tmp_path, target_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            if err.kind() == ErrorKind::AlreadyExists {
                return Err("conflict");
            }
            if is_hardlink_unsupported(&err) {
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(target_path)
                {
                    Ok(mut file) => {
                        if file.write_all(markdown.as_bytes()).is_err() || file.sync_all().is_err()
                        {
                            let _ = fs::remove_file(target_path);
                            return Err("request_failed");
                        }
                        return Ok(());
                    }
                    Err(fallback_err) if fallback_err.kind() == ErrorKind::AlreadyExists => {
                        return Err("conflict");
                    }
                    Err(_) => return Err("request_failed"),
                }
            }
            Err("request_failed")
        }
    }
}

/// Atomically replaces an existing role file in place.
fn replace_role_file(
    roles_dir: &Path,
    target_path: &Path,
    markdown: &str,
    slug: &str,
) -> Result<(), &'static str> {
    if let Ok(meta) = fs::symlink_metadata(target_path)
        && (!meta.is_file() || is_symlink_or_reparse(&meta))
    {
        return Err("operation_restricted");
    }
    let tmp_path = temp_role_path(roles_dir, slug)?;
    if write_temp_file(&tmp_path, markdown).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    if fs::rename(&tmp_path, target_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    Ok(())
}

/// Safely handles case-only renames (e.g. `Review.md` -> `review.md`) across case-sensitive
/// and case-insensitive filesystems without losing content.
fn rename_case_only_role_file(
    roles_dir: &Path,
    previous_path: &Path,
    target_path: &Path,
    markdown: &str,
    slug: &str,
) -> Result<(), &'static str> {
    let tmp_path = temp_role_path(roles_dir, slug)?;
    if write_temp_file(&tmp_path, markdown).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    match fs::hard_link(&tmp_path, target_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            let _ = fs::remove_file(previous_path);
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            if !is_same_file(previous_path, target_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err("conflict");
            }
            if fs::rename(previous_path, target_path).is_err()
                || fs::rename(&tmp_path, target_path).is_err()
            {
                let _ = fs::remove_file(&tmp_path);
                return Err("request_failed");
            }
            Ok(())
        }
        Err(err) if is_hardlink_unsupported(&err) => {
            let target_exists = match fs::symlink_metadata(target_path) {
                Ok(_) => true,
                Err(stat_err) if stat_err.kind() == ErrorKind::NotFound => false,
                Err(_) => {
                    let _ = fs::remove_file(&tmp_path);
                    return Err("request_failed");
                }
            };
            if !target_exists {
                if fs::rename(&tmp_path, target_path).is_err() {
                    let _ = fs::remove_file(&tmp_path);
                    return Err("request_failed");
                }
                let _ = fs::remove_file(previous_path);
                return Ok(());
            }
            if !is_same_file(previous_path, target_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err("conflict");
            }
            if fs::rename(previous_path, target_path).is_err()
                || fs::rename(&tmp_path, target_path).is_err()
            {
                let _ = fs::remove_file(&tmp_path);
                return Err("request_failed");
            }
            Ok(())
        }
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            Err("request_failed")
        }
    }
}

/// Validates ownership/conflicts, preserves existing `needs` on partial edits, serializes
/// canonical Markdown, and persists the role file atomically.
pub(super) fn save_role(profile: &Path, req: &SaveRequest) -> Result<WireRole, &'static str> {
    if is_windows_reserved_slug(&req.slug)
        || req
            .previous_slug
            .as_deref()
            .is_some_and(is_windows_reserved_slug)
    {
        return Err("invalid_request");
    }

    let real_profile = validate_profile_root(profile)?;
    let current = list_roles(&real_profile)?;
    let existing_dir = probe_roles_dir(&real_profile)?;
    let entries = match &existing_dir {
        Some(dir) => list_dir_entries(dir)?,
        None => Vec::new(),
    };

    let target_file = format!("{}.md", req.slug);
    let inherited_needs = match req.mode {
        SaveMode::Create => {
            if current.iter().any(|r| r.slug == req.slug)
                || entries.iter().any(|e| e.eq_ignore_ascii_case(&target_file))
            {
                return Err("conflict");
            }
            None
        }
        SaveMode::Edit => {
            let prev = req.previous_slug.as_deref().ok_or("invalid_request")?;
            let existing = current.iter().find(|r| r.slug == prev).ok_or("not_found")?;
            let prev_file = format!("{prev}.md");

            if req.slug == prev {
                let has_exact = entries.iter().any(|e| e == &target_file);
                let has_other_case = entries
                    .iter()
                    .any(|e| e != &target_file && e.eq_ignore_ascii_case(&target_file));
                if !has_exact && has_other_case {
                    return Err("conflict");
                }
            } else {
                if current.iter().any(|r| r.slug == req.slug) {
                    return Err("conflict");
                }
                if !entries.iter().any(|e| e == &prev_file) {
                    return Err("not_found");
                }
                if prev.eq_ignore_ascii_case(&req.slug) {
                    if entries
                        .iter()
                        .any(|e| e != &prev_file && e.eq_ignore_ascii_case(&target_file))
                    {
                        return Err("conflict");
                    }
                } else if entries.iter().any(|e| e.eq_ignore_ascii_case(&target_file)) {
                    return Err("conflict");
                }
            }
            Some(existing.needs.clone())
        }
    };

    let effective_needs = req.needs.clone().or(inherited_needs).unwrap_or_default();

    let definition = RoleDefinition {
        title: Some(req.title.clone()),
        description: req.description.clone().unwrap_or_default(),
        suggests: req.suggests.clone().unwrap_or_default(),
        needs: effective_needs,
        body: req.body.clone(),
    };

    let markdown = serialize_role(&definition)?;
    if markdown.len() > ROLE_FILE_BYTES {
        return Err("text_too_long");
    }
    let parsed = parse_role(&markdown).ok_or("invalid_request")?;

    let roles_dir = ensure_roles_dir(&real_profile)?;
    let target_path = roles_dir.join(&target_file);

    match req.mode {
        SaveMode::Create => {
            write_new_role_file(&roles_dir, &target_path, &markdown, &req.slug)?;
        }
        SaveMode::Edit => {
            let prev = req.previous_slug.as_deref().ok_or("invalid_request")?;
            let prev_path = roles_dir.join(format!("{prev}.md"));
            if prev == req.slug {
                if entries.iter().any(|e| e == &target_file) {
                    replace_role_file(&roles_dir, &target_path, &markdown, &req.slug)?;
                } else {
                    write_new_role_file(&roles_dir, &target_path, &markdown, &req.slug)?;
                }
            } else {
                let prev_meta = fs::symlink_metadata(&prev_path).map_err(|err| {
                    if err.kind() == ErrorKind::NotFound {
                        "not_found"
                    } else {
                        "request_failed"
                    }
                })?;
                if !prev_meta.is_file() || is_symlink_or_reparse(&prev_meta) {
                    return Err("operation_restricted");
                }
                if prev.eq_ignore_ascii_case(&req.slug) {
                    rename_case_only_role_file(
                        &roles_dir,
                        &prev_path,
                        &target_path,
                        &markdown,
                        &req.slug,
                    )?;
                } else {
                    write_new_role_file(&roles_dir, &target_path, &markdown, &req.slug)?;
                    let _ = fs::remove_file(&prev_path);
                }
            }
        }
    }

    project_role(&req.slug, parsed)
}

/// Deletes an existing user role file after verifying it is a regular non-symlink role file.
pub(super) fn delete_role(profile: &Path, slug: &str) -> Result<(), &'static str> {
    if is_windows_reserved_slug(slug) {
        return Err("not_found");
    }
    let real_profile = validate_profile_root(profile)?;
    let current = list_roles(&real_profile)?;
    if !current.iter().any(|r| r.slug == slug) {
        return Err("not_found");
    }
    let roles_dir = probe_roles_dir(&real_profile)?.ok_or("not_found")?;
    let target_path = roles_dir.join(format!("{slug}.md"));
    let meta = fs::symlink_metadata(&target_path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    fs::remove_file(&target_path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            "not_found"
        } else {
            "request_failed"
        }
    })
}
