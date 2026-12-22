//! Batch filesystem metadata queries (`gitMetadata.*`) for Git status refreshes and repository summaries.

use crate::host_paths;
use crate::js_text::trim_js;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::Path;

const MAX_GIT_METADATA_BYTES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatBatchInput {
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    follow_symlinks: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryMetadataInput {
    root: String,
    #[serde(default)]
    global_config_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SummaryMetadataOutput {
    index_bytes: u64,
    config_stats: Vec<Option<FileMeta>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadOperationInput {
    git_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitOperation {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<[i64; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct FileMeta {
    size: u64,
    mtime_ms: f64,
}

/// Dispatches `gitMetadata.*` operations invoked by the host kernel.
pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "gitMetadata.statBatch" => {
            let req: StatBatchInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let entries = stat_batch(req.root.as_deref(), &req.paths, req.follow_symlinks);
            serde_json::to_value(entries)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "gitMetadata.summaryMetadata" => {
            let req: SummaryMetadataInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let out = read_summary_metadata(&req.root, &req.global_config_paths);
            serde_json::to_value(out)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "gitMetadata.readOperation" => {
            let req: ReadOperationInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let out = read_operation(&req.git_dir);
            serde_json::to_value(out)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        _ => Err(format!("unknown gitMetadata operation: {method}")),
    }
}

fn read_summary_metadata(
    root: &str,
    global_config_paths: &[String],
) -> Option<SummaryMetadataOutput> {
    if root.is_empty() {
        return None;
    }
    let is_windows = cfg!(windows);
    let (git_dir, common_dir) = resolve_git_paths(root, is_windows)?;
    let index_path = host_paths::join_path(&git_dir, "index", is_windows);
    let index_bytes = fs::metadata(&index_path)
        .ok()
        .filter(|meta| meta.is_file())
        .map_or(0, |meta| meta.len());

    let repo_config = host_paths::join_path(&common_dir, "config", is_windows);
    let mut config_stats = Vec::with_capacity(1 + global_config_paths.len());
    config_stats.push(stat_one(Path::new(&repo_config), true));
    for path in global_config_paths {
        config_stats.push(stat_one(Path::new(path), true));
    }

    Some(SummaryMetadataOutput {
        index_bytes,
        config_stats,
    })
}

fn resolve_git_paths(root: &str, is_windows: bool) -> Option<(String, String)> {
    let dot_git = host_paths::join_path(root, ".git", is_windows);
    let info = fs::metadata(&dot_git).ok()?;
    if info.is_dir() {
        return Some((dot_git.clone(), dot_git));
    }
    if !info.is_file() || info.len() == 0 || info.len() > MAX_GIT_METADATA_BYTES as u64 {
        return None;
    }
    let pointer = read_dot_git_pointer_file(root, is_windows)?;
    let git_dir = host_paths::resolve_git_path(root, &pointer, is_windows);
    let mut common_dir = git_dir.clone();
    let common_file = host_paths::join_path(&git_dir, "commondir", is_windows);
    if let Some(common_raw) = read_first_line(&common_file) {
        common_dir = host_paths::resolve_git_path(&git_dir, &common_raw, is_windows);
    }
    Some((git_dir, common_dir))
}

fn read_bounded_text_file(path: &Path) -> Option<String> {
    // Check metadata before opening to avoid blocking on FIFOs or device nodes,
    // then re-check the opened handle to guard against TOCTOU swaps or growth.
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_GIT_METADATA_BYTES as u64 {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let handle_meta = file.metadata().ok()?;
    if !handle_meta.is_file()
        || handle_meta.len() == 0
        || handle_meta.len() > MAX_GIT_METADATA_BYTES as u64
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(handle_meta.len() as usize);
    file.take(MAX_GIT_METADATA_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_GIT_METADATA_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn first_line(content: &str) -> &str {
    trim_js(content.split('\n').next().unwrap_or_default())
}

fn parse_dot_git_pointer(content: &str) -> Option<String> {
    let line = first_line(content);
    let prefix = line.get(..7)?;
    if !prefix.eq_ignore_ascii_case("gitdir:") {
        return None;
    }
    let target = trim_js(&line[7..]);
    (!target.is_empty()).then(|| target.to_owned())
}

pub(crate) fn read_dot_git_pointer_file(folder: &str, is_windows: bool) -> Option<String> {
    let dot_git = host_paths::join_path(folder, ".git", is_windows);
    let content = read_bounded_text_file(Path::new(&dot_git))?;
    parse_dot_git_pointer(&content)
}

pub(crate) fn read_first_line(path: &str) -> Option<String> {
    let content = read_bounded_text_file(Path::new(path))?;
    let line = first_line(&content);
    (!line.is_empty()).then(|| line.to_owned())
}

fn read_operation(git_dir: &str) -> Option<GitOperation> {
    if git_dir.is_empty() {
        return None;
    }
    let base = Path::new(git_dir);
    if fs::metadata(base.join("rebase-merge")).is_ok() {
        return Some(GitOperation {
            kind: "rebase",
            step: read_step(base, "rebase-merge", "msgnum", "end"),
        });
    }
    // `rebase-apply` is also where `git am` stores its state, which is not shown as an operation.
    if fs::metadata(base.join("rebase-apply")).is_ok()
        && fs::metadata(base.join("rebase-apply").join("applying")).is_err()
    {
        return Some(GitOperation {
            kind: "rebase",
            step: read_step(base, "rebase-apply", "next", "last"),
        });
    }
    for (marker, kind) in [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        if fs::metadata(base.join(marker)).is_ok() {
            return Some(GitOperation { kind, step: None });
        }
    }
    None
}

fn read_step(base: &Path, dir: &str, current_file: &str, total_file: &str) -> Option<[i64; 2]> {
    let dir_path = base.join(dir);
    let current = read_step_number(&dir_path.join(current_file))?;
    let total = read_step_number(&dir_path.join(total_file))?;
    if total > 0 {
        Some([current, total])
    } else {
        None
    }
}

fn read_step_number(path: &Path) -> Option<i64> {
    let content = read_bounded_text_file(path)?;
    parse_js_int_base10(&content)
}

/// Mirrors `Number.parseInt(text.trim(), 10)` for bounded integer step files.
fn parse_js_int_base10(input: &str) -> Option<i64> {
    let trimmed = trim_js(input);
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    let end = trimmed.len() - digits.len() + count;
    trimmed[..end].parse().ok()
}

fn stat_batch(
    root: Option<&str>,
    paths: &[String],
    follow_symlinks: bool,
) -> Vec<Option<FileMeta>> {
    let base = root.map(Path::new);
    paths
        .iter()
        .map(|raw| {
            let path = Path::new(raw);
            if let Some(root) = base {
                // Fingerprint paths come from NUL-separated Git output. A rooted
                // path or parent traversal must not redirect the filesystem probe.
                if raw.is_empty()
                    || path
                        .components()
                        .any(|part| !matches!(part, std::path::Component::Normal(_)))
                {
                    return None;
                }
                stat_one(&root.join(path), follow_symlinks)
            } else {
                stat_one(path, follow_symlinks)
            }
        })
        .collect()
}

fn stat_one(path: &Path, follow_symlinks: bool) -> Option<FileMeta> {
    let meta = if follow_symlinks {
        fs::metadata(path).ok()?
    } else {
        fs::symlink_metadata(path).ok()?
    };
    let mtime_ms = metadata_mtime_ms(&meta)?;
    let size = meta.len();
    #[cfg(windows)]
    let size = if !follow_symlinks && meta.file_type().is_symlink() {
        // Windows reports zero for a reparse point. libuv lstat instead
        // counts bytes in the UTF-8 link target, even for dangling links.
        let target = fs::read_link(path).ok()?;
        crate::host_paths::strip_windows_prefix(&target.to_string_lossy()).len() as u64
    } else {
        size
    };
    Some(FileMeta { size, mtime_ms })
}

/// Mirrors Node.js `Stats.mtimeMs` (`st_mtim.tv_sec * 1e3 + st_mtim.tv_nsec / 1e6`).
fn mtime_ms_from_timespec(sec: i64, nsec: i64) -> f64 {
    let ms = (sec as f64) * 1000.0 + (nsec as f64) / 1_000_000.0;
    if ms == 0.0 { 0.0 } else { ms }
}

#[cfg(any(windows, test))]
fn timespec_from_windows_ticks(ticks: u64) -> (i64, i64) {
    const WINDOWS_EPOCH_SECS: i64 = 11_644_473_600;
    const TICKS_PER_SEC: u64 = 10_000_000;
    let sec = (ticks / TICKS_PER_SEC) as i64 - WINDOWS_EPOCH_SECS;
    let nsec = ((ticks % TICKS_PER_SEC) * 100) as i64;
    (sec, nsec)
}

#[cfg(unix)]
fn metadata_mtime_ms(meta: &fs::Metadata) -> Option<f64> {
    use std::os::unix::fs::MetadataExt;
    Some(mtime_ms_from_timespec(meta.mtime(), meta.mtime_nsec()))
}

#[cfg(windows)]
fn metadata_mtime_ms(meta: &fs::Metadata) -> Option<f64> {
    use std::os::windows::fs::MetadataExt;
    let (sec, nsec) = timespec_from_windows_ticks(meta.last_write_time());
    Some(mtime_ms_from_timespec(sec, nsec))
}

#[cfg(not(any(unix, windows)))]
fn metadata_mtime_ms(meta: &fs::Metadata) -> Option<f64> {
    use std::time::UNIX_EPOCH;
    let modified = meta.modified().ok()?;
    let (sec, nsec) = match modified.duration_since(UNIX_EPOCH) {
        Ok(dur) => (
            i64::try_from(dur.as_secs()).ok()?,
            dur.subsec_nanos() as i64,
        ),
        Err(err) => {
            let dur = err.duration();
            let secs = i64::try_from(dur.as_secs()).ok()?;
            let nanos = dur.subsec_nanos() as i64;
            if nanos == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - nanos)
            }
        }
    };
    Some(mtime_ms_from_timespec(sec, nsec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-host-kernel-git-metadata-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn converts_positive_zero_and_negative_timespecs() {
        let epoch = mtime_ms_from_timespec(0, 0);
        assert_eq!(epoch, 0.0);
        assert!(epoch.is_sign_positive());

        assert_eq!(
            mtime_ms_from_timespec(1_797_909_049, 874_904_900),
            1_797_909_049_874.904_8
        );
        assert_eq!(mtime_ms_from_timespec(-1, 0), -1000.0);
        assert_eq!(mtime_ms_from_timespec(-1, 250_000_000), -750.0);
        assert_eq!(mtime_ms_from_timespec(-315_619_200, 0), -315_619_200_000.0);

        let (sec, nsec) = timespec_from_windows_ticks(116_444_736_000_000_000);
        assert_eq!((sec, nsec), (0, 0));
        let (sec, nsec) = timespec_from_windows_ticks(116_444_735_992_500_000);
        assert_eq!((sec, nsec), (-1, 250_000_000));
        assert_eq!(mtime_ms_from_timespec(sec, nsec), -750.0);
        let (sec, nsec) = timespec_from_windows_ticks(134_423_826_498_749_049);
        assert_eq!((sec, nsec), (1_797_909_049, 874_904_900));
        assert_eq!(mtime_ms_from_timespec(sec, nsec), 1_797_909_049_874.904_8);
    }

    #[test]
    fn stat_batch_preserves_order_root_join_and_missing_entries() {
        let dir = make_temp_dir("order");
        let nested = dir.join("sub");
        fs::create_dir_all(&nested).unwrap();
        let file_a = dir.join("a.txt");
        let file_b = nested.join("b.txt");
        fs::write(&file_a, b"hello").unwrap();
        fs::write(&file_b, b"world!!").unwrap();

        let result = run(
            "gitMetadata.statBatch",
            json!({
                "root": dir.to_string_lossy(),
                "paths": ["a.txt", "missing.txt", "sub/b.txt"],
                "followSymlinks": false
            }),
        )
        .unwrap();
        let arr = result.as_array().expect("array result");
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["size"], 5);
        assert!(arr[0]["mtimeMs"].as_f64().is_some());
        assert!(arr[1].is_null());
        assert_eq!(arr[2]["size"], 7);
        let outside = vec![
            file_a.to_string_lossy().into_owned(),
            "../a.txt".to_string(),
        ];
        assert_eq!(
            stat_batch(nested.to_str(), &outside, false),
            vec![None, None]
        );
        assert!(arr[2]["mtimeMs"].as_f64().is_some());

        assert!(run("gitMetadata.unknown", json!({})).is_err());
        assert_eq!(stat_batch(None, &[], true), Vec::<Option<FileMeta>>::new());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stat_batch_distinguishes_lstat_and_stat_for_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = make_temp_dir("symlink");
        let target = dir.join("target.txt");
        fs::write(&target, b"0123456789abcdef0123456789").unwrap();
        let link = dir.join("link.txt");
        symlink("target.txt", &link).unwrap();
        let broken = dir.join("broken.txt");
        symlink("does-not-exist", &broken).unwrap();

        let paths = vec!["link.txt".to_string(), "broken.txt".to_string()];
        let root = dir.to_string_lossy();

        let lstat_out = stat_batch(Some(&root), &paths, false);
        assert_eq!(
            lstat_out[0].expect("link lstat").size,
            "target.txt".len() as u64
        );
        assert_eq!(
            lstat_out[1].expect("broken lstat").size,
            "does-not-exist".len() as u64
        );

        let stat_out = stat_batch(Some(&root), &paths, true);
        assert_eq!(stat_out[0].expect("link stat").size, 26);
        assert!(stat_out[1].is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stat_batch_preserves_negative_unix_mtime() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = make_temp_dir("neg-mtime");
        let file = dir.join("pre-epoch.txt");
        fs::write(&file, b"old").unwrap();

        let c_path = CString::new(file.as_os_str().as_bytes()).unwrap();
        let times = [
            libc::timespec {
                tv_sec: -1,
                tv_nsec: 250_000_000,
            },
            libc::timespec {
                tv_sec: -1,
                tv_nsec: 250_000_000,
            },
        ];
        // SAFETY: `c_path` is NUL-terminated and `times` holds two initialized timespecs.
        let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
        if rc == 0 {
            let out = stat_batch(None, &[file.to_string_lossy().into_owned()], true);
            let meta = out[0].expect("file metadata");
            assert_eq!(meta.size, 3);
            assert!(meta.mtime_ms < 0.0);
            assert!(meta.mtime_ms >= -1000.0);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_worktree_and_submodule_pointers() {
        assert_eq!(
            parse_dot_git_pointer("\u{FEFF}GITDIR: ../.git/modules/sub-a  \r\nignored"),
            Some("../.git/modules/sub-a".to_string())
        );
        assert_eq!(parse_dot_git_pointer("gitdir:   \n"), None);
        assert_eq!(parse_dot_git_pointer("not a gitdir"), None);
    }

    #[test]
    fn summary_metadata_resolves_git_dirs_worktrees_index_and_configs() {
        let dir = make_temp_dir("summary");
        let repo = dir.join("repo");
        let dot_git = repo.join(".git");
        fs::create_dir_all(&dot_git).unwrap();
        fs::write(dot_git.join("index"), vec![0u8; 42]).unwrap();
        fs::write(dot_git.join("config"), b"[core]\n").unwrap();
        let global_cfg = dir.join("global.gitconfig");
        let missing_cfg = dir.join("missing.gitconfig");
        let global_content = b"[user]\n\tname = Test\n";
        fs::write(&global_cfg, global_content).unwrap();

        let res = run(
            "gitMetadata.summaryMetadata",
            json!({
                "root": repo.to_string_lossy(),
                "globalConfigPaths": [
                    global_cfg.to_string_lossy(),
                    missing_cfg.to_string_lossy(),
                ],
            }),
        )
        .unwrap();
        assert_eq!(res["indexBytes"], 42);
        let stats = res["configStats"].as_array().expect("configStats array");
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0]["size"], 7);
        assert_eq!(stats[1]["size"], global_content.len());
        assert!(stats[2].is_null());

        // Linked worktree with BOM, case-insensitive gitdir pointer, and relative commondir.
        let wt_root = dir.join("wt");
        let common_dir = dir.join("common.git");
        let wt_git_dir = common_dir.join("worktrees").join("wt");
        fs::create_dir_all(&wt_root).unwrap();
        fs::create_dir_all(&wt_git_dir).unwrap();
        fs::write(
            wt_root.join(".git"),
            "\u{FEFF}GITDIR: ../common.git/worktrees/wt  \r\nignored",
        )
        .unwrap();
        fs::write(wt_git_dir.join("commondir"), "\u{FEFF}../..\r\n").unwrap();
        fs::write(wt_git_dir.join("index"), vec![1u8; 128]).unwrap();
        let common_content = b"[remote \"origin\"]\n";
        fs::write(common_dir.join("config"), common_content).unwrap();

        let wt_res = run(
            "gitMetadata.summaryMetadata",
            json!({
                "root": wt_root.to_string_lossy(),
                "globalConfigPaths": [],
            }),
        )
        .unwrap();
        assert_eq!(wt_res["indexBytes"], 128);
        assert_eq!(wt_res["configStats"][0]["size"], common_content.len());

        // Directory at index path reports 0 bytes rather than directory metadata length.
        fs::remove_file(wt_git_dir.join("index")).unwrap();
        fs::create_dir_all(wt_git_dir.join("index")).unwrap();
        let dir_index = read_summary_metadata(&wt_root.to_string_lossy(), &[]).unwrap();
        assert_eq!(dir_index.index_bytes, 0);

        // Missing, empty, or oversized .git files return null.
        let plain = dir.join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert!(
            run(
                "gitMetadata.summaryMetadata",
                json!({ "root": plain.to_string_lossy() }),
            )
            .unwrap()
            .is_null()
        );
        fs::write(plain.join(".git"), b"").unwrap();
        assert!(read_summary_metadata(&plain.to_string_lossy(), &[]).is_none());
        fs::write(
            plain.join(".git"),
            format!("gitdir: {}", "a".repeat(MAX_GIT_METADATA_BYTES + 1)),
        )
        .unwrap();
        assert!(read_summary_metadata(&plain.to_string_lossy(), &[]).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_operation_handles_markers_steps_git_am_and_bounds() {
        let dir = make_temp_dir("operation");
        assert!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap()
            .is_null()
        );
        assert!(read_operation("").is_none());

        // Revert < cherry-pick < merge < rebase-apply < rebase-merge precedence.
        fs::write(dir.join("REVERT_HEAD"), b"abc\n").unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "revert" })
        );

        fs::write(dir.join("CHERRY_PICK_HEAD"), b"abc\n").unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "cherry-pick" })
        );

        fs::write(dir.join("MERGE_HEAD"), b"abc\n").unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "merge" })
        );

        // `git am` creates rebase-apply/applying and must not be reported as a rebase.
        let apply_dir = dir.join("rebase-apply");
        fs::create_dir_all(&apply_dir).unwrap();
        fs::write(apply_dir.join("applying"), b"").unwrap();
        fs::write(apply_dir.join("next"), b"1\n").unwrap();
        fs::write(apply_dir.join("last"), b"4\n").unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "merge" })
        );

        // Without applying, rebase-apply is reported as a rebase with next/last steps.
        fs::remove_file(apply_dir.join("applying")).unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "rebase", "step": [1, 4] })
        );

        // rebase-merge overrides rebase-apply and handles invalid, zero, missing, and oversized steps.
        let merge_dir = dir.join("rebase-merge");
        fs::create_dir_all(&merge_dir).unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "rebase" })
        );

        fs::write(merge_dir.join("msgnum"), "\u{FEFF} 2extra\n").unwrap();
        fs::write(merge_dir.join("end"), "5\n").unwrap();
        assert_eq!(
            run(
                "gitMetadata.readOperation",
                json!({ "gitDir": dir.to_string_lossy() }),
            )
            .unwrap(),
            json!({ "kind": "rebase", "step": [2, 5] })
        );

        fs::write(merge_dir.join("end"), "0\n").unwrap();
        assert_eq!(
            read_operation(&dir.to_string_lossy()),
            Some(GitOperation {
                kind: "rebase",
                step: None,
            })
        );

        fs::write(merge_dir.join("end"), "not-a-number\n").unwrap();
        assert_eq!(
            read_operation(&dir.to_string_lossy()),
            Some(GitOperation {
                kind: "rebase",
                step: None,
            })
        );

        fs::write(
            merge_dir.join("msgnum"),
            format!("{}2", " ".repeat(MAX_GIT_METADATA_BYTES)),
        )
        .unwrap();
        fs::write(merge_dir.join("end"), "5\n").unwrap();
        assert_eq!(
            read_operation(&dir.to_string_lossy()),
            Some(GitOperation {
                kind: "rebase",
                step: None,
            })
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
