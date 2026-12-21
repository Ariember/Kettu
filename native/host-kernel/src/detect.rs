//! Fast PATH, PATHEXT, and candidate executable probing for agent detection.
//!
//! Mirrors the exact shell lookup order and security rules of `src/agent-host/find-command.ts`
//! and `findCandidateFile` in `src/agent-host/installed-cli.ts`, without reading environment
//! variables directly so secrets never cross into the native kernel.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];
/// Minimum number of bare commands in a batch before enumerating PATH directories once.
const DIR_CACHE_MIN_COMMANDS: usize = 3;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidateSpec {
    path: String,
    #[serde(default)]
    allow_script: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindCommandsInput {
    platform: String,
    #[serde(default)]
    path_dirs: Vec<String>,
    #[serde(default)]
    path_exts: Option<Vec<String>>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    candidates: Vec<CandidateSpec>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindCommandsOutput {
    matches: Vec<String>,
    candidates: Vec<Option<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanBatchInput {
    platform: String,
    #[serde(default)]
    path_dirs: Vec<String>,
    #[serde(default)]
    path_exts: Option<Vec<String>>,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    candidates: Vec<CandidateSpec>,
    #[serde(default)]
    executables: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanBatchOutput {
    commands: BTreeMap<String, Vec<String>>,
    candidates: Vec<Option<String>>,
    executables: Vec<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckExecutablesInput {
    platform: String,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckExecutablesOutput {
    results: Vec<bool>,
}

pub fn run(op: &str, input: Value) -> Result<Value, String> {
    match op {
        "detect.find_commands" => {
            let parsed: FindCommandsInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid detect.find_commands input: {err}"))?;
            let out = run_find_commands(parsed)?;
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode detect.find_commands output: {err}"))
        }
        "detect.scan_batch" => {
            let parsed: ScanBatchInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid detect.scan_batch input: {err}"))?;
            let out = run_scan_batch(parsed)?;
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode detect.scan_batch output: {err}"))
        }
        "detect.check_executables" => {
            let parsed: CheckExecutablesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid detect.check_executables input: {err}"))?;
            let out = run_check_executables(parsed)?;
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode detect.check_executables output: {err}"))
        }
        _ => Err(format!("unsupported detect operation: {op}")),
    }
}

fn host_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn validate_platform(platform: &str) -> Result<bool, String> {
    let is_windows = match platform {
        "win32" => true,
        "darwin" | "linux" => false,
        other => return Err(format!("unsupported detect platform: {other}")),
    };
    let host = host_platform();
    if platform != host {
        return Err(format!(
            "detect platform mismatch: requested {platform} on {host} host"
        ));
    }
    Ok(is_windows)
}

fn run_find_commands(input: FindCommandsInput) -> Result<FindCommandsOutput, String> {
    let is_windows = validate_platform(&input.platform)?;
    let path_exts = normalize_path_exts(input.path_exts.as_deref(), is_windows);
    let mut exec_cache = HashMap::new();
    let mut no_dir_cache: Option<&mut DirCache> = None;

    let matches = match input.command.as_deref() {
        Some(command) => find_commands_impl(
            command,
            &input.path_dirs,
            &path_exts,
            is_windows,
            input.limit,
            &mut no_dir_cache,
            &mut exec_cache,
        ),
        None => Vec::new(),
    };

    let candidates = input
        .candidates
        .iter()
        .map(|candidate| {
            resolve_candidate(
                candidate,
                &input.path_dirs,
                &path_exts,
                is_windows,
                &mut no_dir_cache,
                &mut exec_cache,
            )
        })
        .collect();

    Ok(FindCommandsOutput {
        matches,
        candidates,
    })
}

fn run_scan_batch(input: ScanBatchInput) -> Result<ScanBatchOutput, String> {
    let is_windows = validate_platform(&input.platform)?;
    let path_exts = normalize_path_exts(input.path_exts.as_deref(), is_windows);
    let mut exec_cache = HashMap::new();

    let bare_command_count = input
        .commands
        .iter()
        .filter(|cmd| !is_absolute(cmd, is_windows) && !has_path_separator(cmd, is_windows))
        .count();

    let mut dir_cache_storage = DirCache::default();
    let mut dir_cache = if bare_command_count >= DIR_CACHE_MIN_COMMANDS {
        Some(&mut dir_cache_storage)
    } else {
        None
    };

    let mut commands = BTreeMap::new();
    for command in &input.commands {
        if commands.contains_key(command) {
            continue;
        }
        let found = find_commands_impl(
            command,
            &input.path_dirs,
            &path_exts,
            is_windows,
            None,
            &mut dir_cache,
            &mut exec_cache,
        );
        commands.insert(command.clone(), found);
    }

    let candidates = input
        .candidates
        .iter()
        .map(|candidate| {
            resolve_candidate(
                candidate,
                &input.path_dirs,
                &path_exts,
                is_windows,
                &mut dir_cache,
                &mut exec_cache,
            )
        })
        .collect();

    let executables = input
        .executables
        .iter()
        .map(|path| check_exec(path, is_windows, &mut exec_cache))
        .collect();

    Ok(ScanBatchOutput {
        commands,
        candidates,
        executables,
    })
}

fn run_check_executables(input: CheckExecutablesInput) -> Result<CheckExecutablesOutput, String> {
    let is_windows = validate_platform(&input.platform)?;
    let mut exec_cache = HashMap::new();
    let results = input
        .paths
        .iter()
        .map(|path| check_exec(path, is_windows, &mut exec_cache))
        .collect();
    Ok(CheckExecutablesOutput { results })
}

enum DirListing {
    /// Directory read succeeded; stores lowercased entry names as a sound negative filter.
    /// Every positive hit still runs `is_executable_file` on the exact target path.
    Entries(HashSet<String>),
    /// Directory does not exist or is not a directory (`ENOENT` / `ENOTDIR`).
    Missing,
    /// Directory cannot be enumerated (e.g. `EACCES`), so candidates are checked directly.
    DirectCheck,
}

#[derive(Default)]
struct DirCache {
    entries: HashMap<String, DirListing>,
}

impl DirCache {
    fn key(dir: &str, is_windows: bool) -> String {
        if is_windows {
            let normalized = if dir.contains('/') {
                dir.replace('/', "\\")
            } else {
                dir.to_string()
            };
            let trimmed = normalized.trim_end_matches('\\');
            if trimmed.is_empty() {
                normalized.to_lowercase()
            } else {
                trimmed.to_lowercase()
            }
        } else {
            let trimmed = dir.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }

    fn may_contain(&mut self, dir: &str, name: &str, is_windows: bool) -> bool {
        let key = Self::key(dir, is_windows);
        let listing = self
            .entries
            .entry(key)
            .or_insert_with(|| match std::fs::read_dir(dir) {
                Ok(read_dir) => {
                    let mut names = HashSet::new();
                    for entry in read_dir {
                        let Ok(entry) = entry else {
                            // A partial listing cannot rule out a command.
                            return DirListing::DirectCheck;
                        };
                        names.insert(entry.file_name().to_string_lossy().to_lowercase());
                    }
                    DirListing::Entries(names)
                }
                Err(err)
                    if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                {
                    DirListing::Missing
                }
                Err(_) => DirListing::DirectCheck,
            });

        match listing {
            DirListing::Missing => false,
            DirListing::DirectCheck => true,
            DirListing::Entries(names) => names.contains(&name.to_lowercase()),
        }
    }
}

fn normalize_path_exts(raw: Option<&[String]>, is_windows: bool) -> Vec<String> {
    if !is_windows {
        return Vec::new();
    }
    match raw {
        Some(list) => list
            .iter()
            .map(|ext| ext.trim())
            .filter(|ext| ext.starts_with('.'))
            .map(ToString::to_string)
            .collect(),
        None => DEFAULT_PATHEXT
            .iter()
            .map(|ext| (*ext).to_string())
            .collect(),
    }
}

/// Matches Node.js `path.win32.isAbsolute` / `path.posix.isAbsolute`.
fn is_absolute(path: &str, is_windows: bool) -> bool {
    if !is_windows {
        return path.starts_with('/');
    }
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes[0] == b'/' || bytes[0] == b'\\' {
        return true;
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

fn has_path_separator(command: &str, is_windows: bool) -> bool {
    command.contains('/') || (is_windows && command.contains('\\'))
}

/// Matches Node.js `path.win32.extname`.
fn win32_extname(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "";
    }
    let base_start = trimmed
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    let base = &trimmed[base_start..];
    if base.is_empty() || base == "." || base == ".." {
        return "";
    }
    match base.rfind('.') {
        Some(pos) if pos > 0 => &base[pos..],
        _ => "",
    }
}

fn candidate_names(command: &str, path_exts: &[String], is_windows: bool) -> Vec<String> {
    if !is_windows {
        return vec![command.to_string()];
    }
    let ext = win32_extname(command).to_lowercase();
    let has_known = !ext.is_empty() && path_exts.iter().any(|known| known.to_lowercase() == ext);
    if has_known {
        vec![command.to_string()]
    } else {
        path_exts
            .iter()
            .map(|known| format!("{command}{}", known.to_lowercase()))
            .collect()
    }
}

fn join_dir_name(dir: &str, name: &str, is_windows: bool) -> String {
    if is_windows {
        let normalized = if dir.contains('/') {
            dir.replace('/', "\\")
        } else {
            dir.to_string()
        };
        let trimmed = normalized.trim_end_matches('\\');
        if trimmed.is_empty() {
            if normalized.starts_with("\\\\") {
                format!("\\\\{name}")
            } else {
                format!("\\{name}")
            }
        } else {
            format!("{trimmed}\\{name}")
        }
    } else {
        let trimmed = dir.trim_end_matches('/');
        if trimmed.is_empty() {
            format!("/{name}")
        } else {
            format!("{trimmed}/{name}")
        }
    }
}

fn is_script_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".cjs"))
        || (bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".mjs"))
        || (bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".js"))
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(not(unix))]
    {
        is_regular_file(path)
    }
    #[cfg(unix)]
    {
        if !is_regular_file(path) {
            return false;
        }
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` is a valid NUL-terminated byte string for the duration of this call.
        unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
    }
}

fn check_exec(path: &str, is_windows: bool, exec_cache: &mut HashMap<String, bool>) -> bool {
    let key = if is_windows {
        path.to_lowercase()
    } else {
        path.to_string()
    };
    if let Some(&cached) = exec_cache.get(&key) {
        return cached;
    }
    let result = is_executable_file(Path::new(path));
    exec_cache.insert(key, result);
    result
}

fn find_commands_impl(
    command: &str,
    path_dirs: &[String],
    path_exts: &[String],
    is_windows: bool,
    limit: Option<usize>,
    dir_cache: &mut Option<&mut DirCache>,
    exec_cache: &mut HashMap<String, bool>,
) -> Vec<String> {
    if limit == Some(0) {
        return Vec::new();
    }
    let names = candidate_names(command, path_exts, is_windows);
    if is_absolute(command, is_windows) {
        for name in &names {
            if check_exec(name, is_windows, exec_cache) {
                return vec![name.clone()];
            }
        }
        return Vec::new();
    }
    if has_path_separator(command, is_windows) {
        return Vec::new();
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut matches: Vec<String> = Vec::new();
    for dir in path_dirs {
        if !is_absolute(dir, is_windows) {
            continue;
        }
        for name in &names {
            if let Some(cache) = dir_cache.as_deref_mut()
                && !cache.may_contain(dir, name, is_windows)
            {
                continue;
            }
            let file = join_dir_name(dir, name, is_windows);
            if !check_exec(&file, is_windows, exec_cache) {
                continue;
            }
            let key = if is_windows {
                file.to_lowercase()
            } else {
                file.clone()
            };
            if seen.insert(key) {
                matches.push(file);
                if limit.is_some_and(|max| matches.len() >= max) {
                    return matches;
                }
            }
            break;
        }
    }
    matches
}

fn resolve_candidate(
    candidate: &CandidateSpec,
    path_dirs: &[String],
    path_exts: &[String],
    is_windows: bool,
    dir_cache: &mut Option<&mut DirCache>,
    exec_cache: &mut HashMap<String, bool>,
) -> Option<String> {
    let found = find_commands_impl(
        &candidate.path,
        path_dirs,
        path_exts,
        is_windows,
        Some(1),
        dir_cache,
        exec_cache,
    );
    if let Some(first) = found.into_iter().next() {
        return Some(first);
    }
    if candidate.allow_script
        && is_script_path(&candidate.path)
        && is_regular_file(Path::new(&candidate.path))
    {
        return Some(candidate.path.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-detect-test-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self { path: dir }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_exec(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, content).expect("write file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).expect("chmod +x");
        }
    }

    #[test]
    fn path_and_extname_helpers_match_node_rules() {
        assert!(is_absolute("C:\\bin", true));
        assert!(is_absolute("C:/bin", true));
        assert!(is_absolute("\\\\server\\share\\bin", true));
        assert!(is_absolute("\\bin", true));
        assert!(!is_absolute("C:bin", true));
        assert!(!is_absolute("relative\\bin", true));
        assert!(is_absolute("/usr/bin", false));
        assert!(!is_absolute("usr/bin", false));

        assert_eq!(win32_extname("codex.exe"), ".exe");
        assert_eq!(win32_extname("C:\\dir.exe\\codex"), "");
        assert_eq!(win32_extname(".hidden"), "");
        assert_eq!(win32_extname(".."), "");
        assert_eq!(win32_extname("foo.bar.CMD"), ".CMD");

        let exts = vec![".EXE".to_string(), ".CMD".to_string()];
        assert_eq!(
            candidate_names("codex", &exts, true),
            vec!["codex.exe", "codex.cmd"]
        );
        assert_eq!(candidate_names("codex.CMD", &exts, true), vec!["codex.CMD"]);
        assert_eq!(
            candidate_names("foo.bar", &exts, true),
            vec!["foo.bar.exe", "foo.bar.cmd"]
        );
        assert_eq!(candidate_names("codex", &exts, false), vec!["codex"]);

        assert_eq!(
            join_dir_name("C:\\bin\\", "codex.exe", true),
            "C:\\bin\\codex.exe"
        );
        assert_eq!(join_dir_name("C:\\", "codex.exe", true), "C:\\codex.exe");
        assert_eq!(join_dir_name("/usr/bin/", "codex", false), "/usr/bin/codex");
        assert_eq!(join_dir_name("/", "codex", false), "/codex");

        assert!(is_script_path("/opt/zcode/zcode.cjs"));
        assert!(is_script_path("C:\\zcode\\zcode.MJS"));
        assert!(is_script_path("cli.js"));
        assert!(!is_script_path("cli.exe"));
    }

    #[test]
    fn rejects_unknown_op_and_mismatched_platform() {
        let unknown = run("detect.nope", json!({}));
        assert!(unknown.is_err());

        let wrong_platform = if cfg!(windows) { "darwin" } else { "win32" };
        let mismatch = run(
            "detect.check_executables",
            json!({ "platform": wrong_platform, "paths": [] }),
        );
        assert!(mismatch.is_err());
    }

    #[test]
    fn batch_scan_respects_path_priority_dedup_security_and_scripts() {
        let tmp = TempDir::new("batch");
        let bin1 = tmp.path.join("bin1");
        let bin2 = tmp.path.join("bin2");
        let missing = tmp.path.join("missing");
        let extra = tmp.path.join("extra");
        fs::create_dir_all(&bin1).unwrap();
        fs::create_dir_all(&bin2).unwrap();
        fs::create_dir_all(&extra).unwrap();

        let platform = host_platform();
        if cfg!(windows) {
            // Directory named `codex.exe` must be skipped so `codex.cmd` wins in `bin1`.
            fs::create_dir_all(bin1.join("codex.exe")).unwrap();
            write_exec(&bin1.join("codex.cmd"), "@echo off\r\n");
            write_exec(&bin2.join("codex.exe"), "mz");
            write_exec(&bin1.join("agy.exe"), "mz");
            write_exec(&extra.join("claude.exe"), "mz");
        } else {
            fs::create_dir_all(bin1.join("codex")).unwrap();
            write_exec(&bin2.join("codex"), "#!/bin/sh\n");
            write_exec(&bin1.join("agy"), "#!/bin/sh\n");
            write_exec(&extra.join("claude"), "#!/bin/sh\n");
        }

        let script = extra.join("zcode.cjs");
        fs::write(&script, "module.exports = {}\n").unwrap();

        let bin1_str = bin1.to_string_lossy().into_owned();
        let bin2_str = bin2.to_string_lossy().into_owned();
        let missing_str = missing.to_string_lossy().into_owned();
        let claude_candidate = extra.join("claude").to_string_lossy().into_owned();
        let script_str = script.to_string_lossy().into_owned();

        let out = run(
            "detect.scan_batch",
            json!({
                "platform": platform,
                "pathDirs": ["relative-ignored", bin1_str, bin1_str, missing_str, bin2_str],
                "pathExts": [".EXE", ".CMD"],
                "commands": ["codex", "agy", "missing", "./agy", "sub/agy"],
                "candidates": [
                    { "path": claude_candidate, "allowScript": false },
                    { "path": script_str, "allowScript": true }
                ],
                "executables": [
                    bin1.to_string_lossy(),
                    if cfg!(windows) {
                        bin1.join("agy.exe").to_string_lossy().into_owned()
                    } else {
                        bin1.join("agy").to_string_lossy().into_owned()
                    }
                ]
            }),
        )
        .expect("scan_batch succeeds");

        let commands = out["commands"].as_object().unwrap();
        if cfg!(windows) {
            assert_eq!(
                commands["codex"],
                json!([
                    bin1.join("codex.cmd").to_string_lossy(),
                    bin2.join("codex.exe").to_string_lossy()
                ])
            );
            assert_eq!(
                commands["agy"],
                json!([bin1.join("agy.exe").to_string_lossy()])
            );
            assert_eq!(
                out["candidates"][0],
                json!(extra.join("claude.exe").to_string_lossy())
            );
        } else {
            assert_eq!(
                commands["codex"],
                json!([bin2.join("codex").to_string_lossy()])
            );
            assert_eq!(commands["agy"], json!([bin1.join("agy").to_string_lossy()]));
            assert_eq!(
                out["candidates"][0],
                json!(extra.join("claude").to_string_lossy())
            );
        }
        assert_eq!(commands["missing"], json!([]));
        assert_eq!(commands["./agy"], json!([]));
        assert_eq!(commands["sub/agy"], json!([]));
        assert_eq!(out["candidates"][1], json!(script.to_string_lossy()));
        assert_eq!(out["executables"], json!([false, true]));

        // Single-command find with limit: 1 stops after first match.
        let limited = run(
            "detect.find_commands",
            json!({
                "platform": platform,
                "pathDirs": [bin1.to_string_lossy(), bin2.to_string_lossy()],
                "pathExts": [".EXE", ".CMD"],
                "command": "codex",
                "limit": 1
            }),
        )
        .expect("find_commands succeeds");
        assert_eq!(limited["matches"].as_array().unwrap().len(), 1);
    }
}
