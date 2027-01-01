//! Repo-local Git filter, config-include, and submodule discovery for safe
//! command hardening.
//!
//! Mirrors `src/agent-host/git/safe-config.ts`: read and inspection Git
//! commands neutralize every repo-local, worktree, included, and submodule
//! `filter.<name>.{clean,smudge,process,required}` driver without waking the
//! Node.js host, while explicit user write/checkout/stash-mutation commands
//! preserve configured filters so drivers like `git-lfs` or `git-crypt` never
//! silently commit plaintext or check out unsmudged blobs.

use super::{
    MAX_CONFIG_BYTES, OPERATION_RESTRICTED, REQUEST_FAILED, RepoDirs, is_symlink_or_reparse,
    read_bounded_utf8, resolve_git_marker,
};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

const MAX_CONFIG_FILES: usize = 64;
const MAX_INCLUDE_DEPTH: usize = 10;
const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_INDEX_ENTRIES: usize = 500_000;
const MAX_INDEX_PATH_BYTES: usize = 4_096;
const MAX_MODULE_WALK_DEPTH: usize = 6;
const MAX_TOP_LEVEL_SUBMODULE_DIRS: usize = 128;
const S_IFMT: u32 = 0o170_000;
const S_IFGITLINK: u32 = 0o160_000;

/// Returns whether repository clean/smudge/process filters should remain active
/// for this explicit user write/checkout/index subcommand.
pub(super) fn allows_repo_filters(verb: Option<&str>, next_arg: Option<&str>) -> bool {
    match verb {
        Some(
            "add" | "commit" | "update-index" | "checkout" | "switch" | "restore" | "reset"
            | "merge" | "rebase" | "cherry-pick" | "revert" | "pull" | "am" | "apply",
        ) => true,
        Some("stash") => !matches!(next_arg, Some("list" | "show")),
        Some("worktree") => next_arg == Some("add"),
        _ => false,
    }
}

/// Verifies that the primary repo config files, if present, are regular
/// non-symlink files within the size limit.
pub(super) fn verify_repo_config_files(dirs: &RepoDirs) -> Result<(), &'static str> {
    for cfg in [
        dirs.common_dir.join("config"),
        dirs.git_dir.join("config.worktree"),
    ] {
        let _ = read_bounded_utf8(&cfg, MAX_CONFIG_BYTES)?;
    }
    Ok(())
}

/// Discovers every `[filter "<name>"]` subsection defined by a repository's
/// local config, worktree config, included files, submodules, or embedded
/// gitlink repositories. Fails closed via `Err(OPERATION_RESTRICTED)` on
/// symlinked, oversized, unreadable, non-UTF-8, or over-limit configs/indexes.
pub(super) fn discover_repo_local_filter_names(
    dirs: &RepoDirs,
    explicit_index: Option<&Path>,
) -> Result<Vec<String>, &'static str> {
    let mut filter_names: BTreeSet<String> = BTreeSet::new();
    let mut visited_configs: HashSet<PathBuf> = HashSet::new();
    let mut visited_repos: HashSet<PathBuf> = HashSet::new();
    let mut config_queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut files_read: usize = 0;

    let mut drain_config_queue =
        |queue: &mut VecDeque<(PathBuf, usize)>| -> Result<bool, &'static str> {
            let mut saw_sha256 = false;
            while let Some((file, depth)) = queue.pop_front() {
                if depth > MAX_INCLUDE_DEPTH {
                    return Err(OPERATION_RESTRICTED);
                }
                let Some(text) = read_bounded_utf8(&file, MAX_CONFIG_BYTES)? else {
                    continue;
                };
                let canonical = fs::canonicalize(&file).map_err(|_| OPERATION_RESTRICTED)?;
                if !visited_configs.insert(canonical) {
                    continue;
                }
                if files_read >= MAX_CONFIG_FILES {
                    return Err(OPERATION_RESTRICTED);
                }
                files_read += 1;

                let parsed = parse_git_config_text(&text, false);
                if parsed.object_format_sha256 {
                    saw_sha256 = true;
                }
                for name in parsed.filter_names {
                    filter_names.insert(name);
                }
                for inc in parsed.include_paths {
                    let target = resolve_include_target(&inc, &file)?;
                    queue.push_back((target, depth + 1));
                }
            }
            Ok(saw_sha256)
        };

    let root_index = explicit_index
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dirs.git_dir.join("index"));
    let mut repo_queue: VecDeque<(RepoDirs, PathBuf)> = VecDeque::new();
    repo_queue.push_back((
        RepoDirs {
            work_tree: dirs.work_tree.clone(),
            git_dir: dirs.git_dir.clone(),
            common_dir: dirs.common_dir.clone(),
        },
        root_index,
    ));

    while let Some((current, index_file)) = repo_queue.pop_front() {
        let repo_key = fs::canonicalize(&current.git_dir).map_err(|_| OPERATION_RESTRICTED)?;
        if !visited_repos.insert(repo_key) {
            continue;
        }
        if visited_repos.len() > MAX_CONFIG_FILES {
            return Err(OPERATION_RESTRICTED);
        }

        config_queue.push_back((current.common_dir.join("config"), 0));
        config_queue.push_back((current.git_dir.join("config.worktree"), 0));
        let is_sha256 = drain_config_queue(&mut config_queue)?;

        // 1. Standard submodules stored under `<common_dir>/modules/**/config`.
        let modules_dir = current.common_dir.join("modules");
        for cfg in collect_module_configs(&modules_dir)? {
            config_queue.push_back((cfg, 0));
        }
        let _ = drain_config_queue(&mut config_queue)?;

        let Some(repo_root) = current.work_tree.as_deref() else {
            continue;
        };

        let mut sub_candidates: Vec<PathBuf> = Vec::new();
        let mut seen_candidates: HashSet<PathBuf> = HashSet::new();
        let mut push_candidate = |candidate: PathBuf| {
            if seen_candidates.insert(candidate.clone()) {
                sub_candidates.push(candidate);
            }
        };

        // 2. Tracked gitlinks at any nesting depth directly from `<git_dir>/index`.
        for rel in read_index_gitlinks(&index_file, is_sha256)? {
            if let Some(joined) = join_safe_rel(repo_root, &rel) {
                push_candidate(joined);
            } else {
                return Err(OPERATION_RESTRICTED);
            }
        }

        // 3. Submodules declared in `.gitmodules`.
        let gitmodules_path = repo_root.join(".gitmodules");
        if let Some(gitmodules_text) = read_bounded_utf8(&gitmodules_path, MAX_CONFIG_BYTES)? {
            let parsed = parse_git_config_text(&gitmodules_text, true);
            for rel in parsed.submodule_paths {
                if let Some(joined) = join_safe_rel(repo_root, &rel) {
                    push_candidate(joined);
                } else {
                    return Err(OPERATION_RESTRICTED);
                }
            }
        }

        // 4. Top-level embedded gitlink directories (fallback for split indexes).
        if visited_repos.len() == 1 {
            for candidate in scan_top_level_git_dirs(repo_root)? {
                push_candidate(candidate);
            }
        }

        for sub_root in sub_candidates {
            let marker = sub_root.join(".git");
            let meta = match fs::symlink_metadata(&marker) {
                Ok(m) => m,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    continue;
                }
                Err(_) => return Err(OPERATION_RESTRICTED),
            };
            if repo_queue.len() + visited_repos.len() >= MAX_CONFIG_FILES {
                return Err(OPERATION_RESTRICTED);
            }
            let (git_dir, common_dir) = resolve_git_marker(&sub_root, &marker, &meta)?;
            let sub_index = git_dir.join("index");
            repo_queue.push_back((
                RepoDirs {
                    work_tree: Some(sub_root),
                    git_dir,
                    common_dir,
                },
                sub_index,
            ));
        }
    }

    Ok(filter_names.into_iter().collect())
}

#[derive(Default)]
struct ParsedGitConfig {
    filter_names: Vec<String>,
    include_paths: Vec<String>,
    submodule_paths: Vec<String>,
    object_format_sha256: bool,
}

fn parse_git_config_text(content: &str, collect_submodules: bool) -> ParsedGitConfig {
    let mut out = ParsedGitConfig::default();
    let mut seen_filters: HashSet<String> = HashSet::new();
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut section = String::new();

    let skip_hws = |idx: &mut usize| {
        while *idx < len && matches!(bytes[*idx], b' ' | b'\t') {
            *idx += 1;
        }
    };
    let skip_line = |idx: &mut usize| {
        while *idx < len && bytes[*idx] != b'\n' {
            *idx += 1;
        }
    };

    while i < len {
        skip_hws(&mut i);
        if i >= len {
            break;
        }
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            i += 1;
            continue;
        }
        if b == b'#' || b == b';' {
            skip_line(&mut i);
            continue;
        }
        if b == b'[' {
            i += 1;
            skip_hws(&mut i);
            let name_start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            section = content[name_start..i].to_ascii_lowercase();
            let mut subsection: Option<String> = None;

            if i < len && bytes[i] == b'.' {
                i += 1;
                let sub_start = i;
                while i < len && bytes[i] != b']' && bytes[i] != b'\n' {
                    i += 1;
                }
                subsection = Some(content[sub_start..i].trim().to_ascii_lowercase());
            } else {
                skip_hws(&mut i);
                if i < len && bytes[i] == b'"' {
                    i += 1;
                    let mut sub = String::new();
                    while i < len && bytes[i] != b'"' && bytes[i] != b'\n' {
                        if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] != b'\n' {
                            let rest = &content[i + 1..];
                            if let Some(ch) = rest.chars().next() {
                                sub.push(ch);
                                i += 1 + ch.len_utf8();
                                continue;
                            }
                        }
                        let rest = &content[i..];
                        if let Some(ch) = rest.chars().next() {
                            sub.push(ch);
                            i += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                    }
                    subsection = Some(sub);
                }
                while i < len && bytes[i] != b']' && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            if i < len && bytes[i] == b']' {
                i += 1;
            }
            if section == "filter"
                && let Some(sub) = subsection
                && !sub.is_empty()
                && !sub.contains(['\n', '\0'])
                && seen_filters.insert(sub.clone())
            {
                out.filter_names.push(sub);
            }
            continue;
        }

        let key_start = i;
        while i < len && !matches!(bytes[i], b'=' | b'\n' | b'\r' | b'#' | b';' | b' ' | b'\t') {
            i += 1;
        }
        let key = content[key_start..i].to_ascii_lowercase();
        skip_hws(&mut i);
        if i < len && bytes[i] == b'=' {
            i += 1;
            let value = read_config_value(content, &mut i);
            if key == "path" && !value.is_empty() {
                if section == "include" || section == "includeif" {
                    out.include_paths.push(value);
                } else if collect_submodules && section == "submodule" {
                    out.submodule_paths.push(value);
                }
            } else if section == "extensions"
                && key == "objectformat"
                && value.eq_ignore_ascii_case("sha256")
            {
                out.object_format_sha256 = true;
            }
        } else {
            skip_line(&mut i);
        }
    }

    out
}

fn read_config_value(content: &str, i: &mut usize) -> String {
    let bytes = content.as_bytes();
    let len = bytes.len();
    while *i < len && matches!(bytes[*i], b' ' | b'\t') {
        *i += 1;
    }
    let mut raw = String::new();
    let mut in_quotes = false;
    while *i < len {
        let b = bytes[*i];
        if b == b'\n' {
            break;
        }
        if b == b'\r' {
            *i += 1;
            continue;
        }
        if !in_quotes && (b == b'#' || b == b';') {
            while *i < len && bytes[*i] != b'\n' {
                *i += 1;
            }
            break;
        }
        if b == b'"' {
            in_quotes = !in_quotes;
            *i += 1;
            continue;
        }
        if b == b'\\' {
            if *i + 1 < len && bytes[*i + 1] == b'\n' {
                *i += 2;
                continue;
            }
            if *i + 2 < len && bytes[*i + 1] == b'\r' && bytes[*i + 2] == b'\n' {
                *i += 3;
                continue;
            }
            if *i + 1 < len {
                let next = bytes[*i + 1];
                match next {
                    b'n' => {
                        raw.push('\n');
                        *i += 2;
                    }
                    b't' => {
                        raw.push('\t');
                        *i += 2;
                    }
                    b'b' => {
                        raw.push('\x08');
                        *i += 2;
                    }
                    _ => {
                        if let Some(ch) = content[*i + 1..].chars().next() {
                            raw.push(ch);
                            *i += 1 + ch.len_utf8();
                        } else {
                            *i += 1;
                        }
                    }
                }
                continue;
            }
        }
        if let Some(ch) = content[*i..].chars().next() {
            raw.push(ch);
            *i += ch.len_utf8();
        } else {
            break;
        }
    }
    if in_quotes {
        raw
    } else {
        raw.trim_end_matches([' ', '\t']).to_owned()
    }
}

fn resolve_include_target(include_path: &str, from_config: &Path) -> Result<PathBuf, &'static str> {
    if include_path.is_empty() || include_path.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    if let Some(rest) = include_path
        .strip_prefix("~/")
        .or_else(|| include_path.strip_prefix("~\\"))
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|v| !v.is_empty())
            .ok_or(OPERATION_RESTRICTED)?;
        let home_path = PathBuf::from(home);
        if !home_path.is_absolute() {
            return Err(OPERATION_RESTRICTED);
        }
        return Ok(home_path.join(rest));
    }
    let path = Path::new(include_path);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let base = from_config.parent().ok_or(OPERATION_RESTRICTED)?;
        Ok(base.join(path))
    }
}

fn join_safe_rel(repo_root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.chars().any(char::is_control) {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let mut joined = repo_root.to_path_buf();
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        joined.push(seg);
    }
    (joined != repo_root).then_some(joined)
}

fn collect_module_configs(modules_dir: &Path) -> Result<Vec<PathBuf>, &'static str> {
    let meta = match fs::symlink_metadata(modules_dir) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(_) => return Err(OPERATION_RESTRICTED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    let mut found = Vec::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((modules_dir.to_path_buf(), 0));

    while let Some((dir, depth)) = queue.pop_front() {
        if depth > MAX_MODULE_WALK_DEPTH {
            return Err(OPERATION_RESTRICTED);
        }
        let entries = fs::read_dir(&dir).map_err(|_| REQUEST_FAILED)?;
        for entry in entries {
            let entry = entry.map_err(|_| REQUEST_FAILED)?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let full = entry.path();
            let meta = fs::symlink_metadata(&full).map_err(|_| OPERATION_RESTRICTED)?;
            if is_symlink_or_reparse(&meta) {
                if matches!(name_str, "config" | "config.worktree") {
                    return Err(OPERATION_RESTRICTED);
                }
                continue;
            }
            if meta.is_file() && matches!(name_str, "config" | "config.worktree") {
                if found.len() >= MAX_CONFIG_FILES {
                    return Err(OPERATION_RESTRICTED);
                }
                found.push(full);
            } else if meta.is_dir() {
                if matches!(name_str, "objects" | "refs" | "logs" | "hooks" | "info") {
                    continue;
                }
                queue.push_back((full, depth + 1));
            }
        }
    }
    Ok(found)
}

fn read_index_gitlinks(index_path: &Path, sha256: bool) -> Result<Vec<String>, &'static str> {
    let lmeta = match fs::symlink_metadata(index_path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(_) => return Err(OPERATION_RESTRICTED),
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() || lmeta.len() > MAX_INDEX_BYTES {
        return Err(OPERATION_RESTRICTED);
    }
    let file = match File::open(index_path) {
        Ok(f) => f,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&fmeta) || !fmeta.is_file() || fmeta.len() > MAX_INDEX_BYTES {
        return Err(OPERATION_RESTRICTED);
    }
    let mut bytes = Vec::with_capacity((fmeta.len() as usize).min(64 * 1024));
    file.take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err(OPERATION_RESTRICTED);
    }
    parse_git_index_gitlinks(&bytes, if sha256 { 32 } else { 20 })
}

fn parse_git_index_gitlinks(buf: &[u8], hash_size: usize) -> Result<Vec<String>, &'static str> {
    if buf.len() < 12 || &buf[0..4] != b"DIRC" {
        return Err(OPERATION_RESTRICTED);
    }
    let version = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if !(2..=4).contains(&version) {
        return Err(OPERATION_RESTRICTED);
    }
    let raw_count = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
    if raw_count > MAX_INDEX_ENTRIES {
        return Err(OPERATION_RESTRICTED);
    }

    let mut gitlinks = Vec::new();
    let mut offset = 12usize;
    let mut prev_path: Vec<u8> = Vec::new();
    let fixed_size = 42 + hash_size;

    for _ in 0..raw_count {
        let entry_start = offset;
        if entry_start + fixed_size > buf.len() {
            return Err(OPERATION_RESTRICTED);
        }
        let mode = u32::from_be_bytes([
            buf[entry_start + 24],
            buf[entry_start + 25],
            buf[entry_start + 26],
            buf[entry_start + 27],
        ]);
        let flags = u16::from_be_bytes([
            buf[entry_start + 40 + hash_size],
            buf[entry_start + 41 + hash_size],
        ]);
        offset = entry_start + fixed_size;
        if version >= 3 && (flags & 0x4000) != 0 {
            offset += 2;
            if offset > buf.len() {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if version < 4 {
            let Some(rel_nul) = memchr::memchr(0, &buf[offset..]) else {
                return Err(OPERATION_RESTRICTED);
            };
            let nul = offset + rel_nul;
            if (mode & S_IFMT) == S_IFGITLINK {
                if gitlinks.len() >= MAX_CONFIG_FILES {
                    return Err(OPERATION_RESTRICTED);
                }
                let path =
                    std::str::from_utf8(&buf[offset..nul]).map_err(|_| OPERATION_RESTRICTED)?;
                gitlinks.push(path.to_owned());
            }
            let raw_len = nul - entry_start + 1;
            offset = entry_start + ((raw_len + 7) & !7);
        } else {
            if offset >= buf.len() {
                return Err(OPERATION_RESTRICTED);
            }
            let mut byte = buf[offset];
            offset += 1;
            let mut strip = usize::from(byte & 0x7f);
            let mut shift_rounds = 0u8;
            while (byte & 0x80) != 0 {
                if offset >= buf.len() || shift_rounds >= 4 {
                    return Err(OPERATION_RESTRICTED);
                }
                byte = buf[offset];
                offset += 1;
                strip = ((strip + 1) << 7) | usize::from(byte & 0x7f);
                shift_rounds += 1;
            }
            let Some(rel_nul) = memchr::memchr(0, &buf[offset..]) else {
                return Err(OPERATION_RESTRICTED);
            };
            let nul = offset + rel_nul;
            let suffix = &buf[offset..nul];
            let keep = prev_path
                .len()
                .checked_sub(strip)
                .ok_or(OPERATION_RESTRICTED)?;
            if keep.saturating_add(suffix.len()) > MAX_INDEX_PATH_BYTES {
                return Err(OPERATION_RESTRICTED);
            }
            prev_path.truncate(keep);
            prev_path.extend_from_slice(suffix);
            if (mode & S_IFMT) == S_IFGITLINK {
                if gitlinks.len() >= MAX_CONFIG_FILES {
                    return Err(OPERATION_RESTRICTED);
                }
                let path = std::str::from_utf8(&prev_path).map_err(|_| OPERATION_RESTRICTED)?;
                gitlinks.push(path.to_owned());
            }
            offset = nul + 1;
        }
    }
    Ok(gitlinks)
}

fn scan_top_level_git_dirs(repo_root: &Path) -> Result<Vec<PathBuf>, &'static str> {
    let entries = match fs::read_dir(repo_root) {
        Ok(e) => e,
        Err(_) => return Ok(Vec::new()),
    };
    let mut found = Vec::new();
    let mut checked = 0usize;
    for entry in entries {
        if checked >= MAX_TOP_LEVEL_SUBMODULE_DIRS {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("node_modules") {
            continue;
        }
        let full = entry.path();
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if !meta.is_dir() || is_symlink_or_reparse(&meta) {
            continue;
        }
        checked += 1;
        found.push(full);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct Dir(PathBuf);

    impl Dir {
        fn new(label: &str) -> Self {
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-git-safecfg-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_filters_includes_submodules_and_sha256_config() {
        let parsed = parse_git_config_text(
            concat!(
                "# comment [filter \"ignored\"]\n",
                "[filter \"MyLFS\"]\n",
                "\tclean = git-lfs clean -- %f\n",
                "[filter.Legacy]\n",
                "\tsmudge = tool\n",
                "[include]\n",
                "\tpath = extra.gitconfig\n",
                "[includeIf \"gitdir:/tmp/\"]\n",
                "\tpath = \"cond.cfg\"\n",
                "[extensions]\n",
                "\tobjectFormat = sha256\n",
                "[submodule \"sub\"]\n",
                "\tpath = libs/sub\n",
            ),
            true,
        );
        assert_eq!(parsed.filter_names, vec!["MyLFS", "legacy"]);
        assert_eq!(parsed.include_paths, vec!["extra.gitconfig", "cond.cfg"]);
        assert_eq!(parsed.submodule_paths, vec!["libs/sub"]);
        assert!(parsed.object_format_sha256);
    }

    #[test]
    fn parses_v2_and_v4_git_index_gitlinks() {
        // Build minimal v2 DIRC with one regular file and one gitlink.
        let mut v2 = Vec::new();
        v2.extend_from_slice(b"DIRC");
        v2.extend_from_slice(&2u32.to_be_bytes());
        v2.extend_from_slice(&2u32.to_be_bytes());
        for (mode, path) in [
            (0o100_644u32, b"a.txt".as_slice()),
            (0o160_000u32, b"deps/sub".as_slice()),
        ] {
            let start = v2.len();
            v2.extend_from_slice(&[0u8; 24]);
            v2.extend_from_slice(&mode.to_be_bytes());
            v2.extend_from_slice(&[0u8; 12]);
            v2.extend_from_slice(&[0x11u8; 20]);
            v2.extend_from_slice(&(path.len() as u16).to_be_bytes());
            v2.extend_from_slice(path);
            v2.push(0);
            while (v2.len() - start) % 8 != 0 {
                v2.push(0);
            }
        }
        assert_eq!(
            parse_git_index_gitlinks(&v2, 20).unwrap(),
            vec!["deps/sub".to_owned()]
        );

        assert_eq!(
            parse_git_index_gitlinks(&v2[..v2.len() - 12], 20),
            Err(OPERATION_RESTRICTED)
        );

        // Build minimal v4 DIRC with prefix-compressed gitlink path.
        let mut v4 = Vec::new();
        v4.extend_from_slice(b"DIRC");
        v4.extend_from_slice(&4u32.to_be_bytes());
        v4.extend_from_slice(&2u32.to_be_bytes());
        // Entry 1: "vendor/a" (regular file)
        v4.extend_from_slice(&[0u8; 24]);
        v4.extend_from_slice(&0o100_644u32.to_be_bytes());
        v4.extend_from_slice(&[0u8; 12]);
        v4.extend_from_slice(&[0x22u8; 20]);
        v4.extend_from_slice(&8u16.to_be_bytes());
        v4.push(0); // strip 0
        v4.extend_from_slice(b"vendor/a\0");
        // Entry 2: strip 1 -> "vendor/" + "sub" (gitlink)
        v4.extend_from_slice(&[0u8; 24]);
        v4.extend_from_slice(&0o160_000u32.to_be_bytes());
        v4.extend_from_slice(&[0u8; 12]);
        v4.extend_from_slice(&[0x33u8; 20]);
        v4.extend_from_slice(&10u16.to_be_bytes());
        let strip_at = v4.len();
        v4.push(1); // strip 1
        v4.extend_from_slice(b"sub\0");
        assert_eq!(
            parse_git_index_gitlinks(&v4, 20).unwrap(),
            vec!["vendor/sub".to_owned()]
        );
        v4[strip_at] = 9;
        assert_eq!(parse_git_index_gitlinks(&v4, 20), Err(OPERATION_RESTRICTED));
    }

    #[test]
    fn discovers_filters_across_worktree_includes_and_modules() {
        let tmp = Dir::new("discover");
        let main_git = tmp.0.join("main/.git");
        let wt_root = tmp.0.join("wt");
        let wt_git = main_git.join("worktrees/wt");
        let mod_cfg = main_git.join("modules/sub/config");
        fs::create_dir_all(&wt_git).unwrap();
        fs::create_dir_all(mod_cfg.parent().unwrap()).unwrap();
        fs::create_dir_all(&wt_root).unwrap();
        fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", wt_git.to_str().unwrap()),
        )
        .unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        fs::write(
            main_git.join("config"),
            "[filter \"lfs\"]\n\tclean = git-lfs clean\n[include]\n\tpath = included.cfg\n",
        )
        .unwrap();
        fs::write(
            main_git.join("included.cfg"),
            "[filter \"crypt\"]\n\tsmudge = git-crypt smudge\n",
        )
        .unwrap();
        fs::write(
            wt_git.join("config.worktree"),
            "[filter \"wtfilter\"]\n\tprocess = tool\n",
        )
        .unwrap();
        fs::write(&mod_cfg, "[filter \"subfilter\"]\n\tclean = bad\n").unwrap();

        let dirs = super::super::resolve_repo_dirs(&wt_root).unwrap().unwrap();
        let filters = discover_repo_local_filter_names(&dirs, None).unwrap();
        assert_eq!(filters, vec!["crypt", "lfs", "subfilter", "wtfilter"]);
    }

    #[test]
    fn allows_repo_filters_only_on_explicit_write_subcommands() {
        assert!(!allows_repo_filters(Some("status"), None));
        assert!(!allows_repo_filters(Some("diff"), None));
        assert!(!allows_repo_filters(Some("cat-file"), None));
        assert!(!allows_repo_filters(Some("stash"), Some("list")));
        assert!(!allows_repo_filters(Some("fetch"), None));
        assert!(!allows_repo_filters(Some("push"), None));
        assert!(allows_repo_filters(Some("commit"), None));
        assert!(allows_repo_filters(Some("add"), None));
        assert!(allows_repo_filters(Some("switch"), None));
        assert!(allows_repo_filters(Some("pull"), None));
        assert!(allows_repo_filters(Some("stash"), Some("push")));
        assert!(allows_repo_filters(Some("stash"), Some("pop")));
    }
}
