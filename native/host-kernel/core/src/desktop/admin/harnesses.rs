//! Read-only, process-free detection of user-installed harness CLI programs.
//!
//! Mirrors `AgentManager.userPrograms()` (`src/agent-host/agents.ts`),
//! `userProgramFound()` (`src/agent-host/catalog.ts`), and `projectDetectedPrograms()`
//! (`native/desktop/preview/live-admin.ts`):
//! - Scans PATH (with Windows PATHEXT), explicit harness env vars, vendor install locations,
//!   and explicit `binaryPath` overrides in settings.
//! - Excludes Kettu-managed installs under `<profile>/harnesses` and `~/.kettu/harnesses`.
//! - Excludes `fake-agent`, deduplicates, and caps at `MAX_HARNESSES`.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{HOST_IS_WINDOWS, MAX_HARNESSES, ResultOf, check_allowed_keys, path_key};
use crate::desktop::agents::catalog::{CATALOG, HarnessSpec, LaunchKind, is_harness_id};

const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];
const MAX_CODEX_SHIM_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct HarnessEnv {
    pub(crate) is_windows: bool,
    pub(crate) arch: String,
    pub(crate) path_dirs: Vec<String>,
    pub(crate) path_exts: Vec<String>,
    pub(crate) user_profile: Option<String>,
    pub(crate) local_app_data: Option<String>,
    pub(crate) home: Option<String>,
    pub(crate) codex_home: Option<String>,
    pub(crate) claude_executable: Option<String>,
    pub(crate) codex_path: Option<String>,
    pub(crate) zcode_executable: Option<String>,
    pub(crate) managed_roots: Vec<PathBuf>,
}

impl HarnessEnv {
    pub(crate) fn from_process(profile: &Path) -> Self {
        let is_windows = HOST_IS_WINDOWS;
        let arch = std::env::consts::ARCH.to_owned();
        let path_val = std::env::var("PATH").unwrap_or_default();
        let pathext_val = std::env::var("PATHEXT").ok();
        let user_profile = std::env::var("USERPROFILE")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let local_app_data = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let home = std::env::var("HOME").ok().filter(|s| !s.trim().is_empty());
        let codex_home = std::env::var("CODEX_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let claude_executable = std::env::var("CLAUDE_CODE_EXECUTABLE")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let codex_path = std::env::var("CODEX_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let zcode_executable = std::env::var("ZCODE_EXECUTABLE")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let mut managed_roots = Vec::new();
        managed_roots.push(profile.join("harnesses"));
        let home_root = if is_windows {
            user_profile.as_deref().or(home.as_deref())
        } else {
            home.as_deref().or(user_profile.as_deref())
        };
        if let Some(root) = home_root {
            managed_roots.push(PathBuf::from(root).join(".kettu").join("harnesses"));
        }

        Self {
            is_windows,
            arch,
            path_dirs: parse_path_entries(&path_val, is_windows),
            path_exts: normalize_path_exts(pathext_val.as_deref(), is_windows),
            user_profile,
            local_app_data,
            home,
            codex_home,
            claude_executable,
            codex_path,
            zcode_executable,
            managed_roots,
        }
    }

    fn env_override(&self, var: &str) -> Option<&str> {
        match var {
            "CLAUDE_CODE_EXECUTABLE" => self.claude_executable.as_deref(),
            "CODEX_PATH" => self.codex_path.as_deref(),
            "ZCODE_EXECUTABLE" => self.zcode_executable.as_deref(),
            _ => None,
        }
    }
}

/// Handles `service: "admin", data: { "action": "harnesses" }`.
pub fn handle(profile: &Path, settings: &Value, data: &Value) -> ResultOf<Value> {
    let obj = data.as_object().ok_or(super::INVALID)?;
    check_allowed_keys(obj, &["action"])?;
    let env = HarnessEnv::from_process(profile);
    let programs = detected_programs_with_env(settings, &env);
    Ok(json!({
        "action": "harnesses",
        "programs": programs,
    }))
}

pub(crate) fn detected_programs_with_env(settings: &Value, env: &HarnessEnv) -> Vec<String> {
    let binary_overrides = extract_binary_overrides(settings);
    let uninstalled = extract_uninstalled(settings);
    let managed_keys: Vec<String> = env
        .managed_roots
        .iter()
        .flat_map(|root| {
            let raw = path_key(&root.to_string_lossy(), env.is_windows);
            let mut out = vec![raw];
            if let Ok(canon) = std::fs::canonicalize(root) {
                let s = canon.to_string_lossy();
                let stripped = if env.is_windows {
                    s.strip_prefix(r"\\?\").unwrap_or(&s)
                } else {
                    &s
                };
                let ckey = path_key(stripped, env.is_windows);
                if !out.contains(&ckey) {
                    out.push(ckey);
                }
            }
            out
        })
        .collect();

    let mut scanner = Scanner::new(env);
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for spec in CATALOG {
        if spec.id == "fake-agent" || !is_harness_id(spec.id) {
            continue;
        }
        if uninstalled.contains(spec.id) || !spec.supported_on_platform(env.is_windows, &env.arch) {
            continue;
        }

        let found = detect_user_program(
            &mut scanner,
            spec,
            binary_overrides.get(spec.id).map(String::as_str),
            &managed_keys,
        );
        if found && seen.insert(spec.id) {
            out.push(spec.id.to_owned());
            if out.len() >= MAX_HARNESSES {
                break;
            }
        }
    }

    out
}

fn extract_binary_overrides(settings: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(agents) = settings.get("agents").and_then(Value::as_object) {
        for (id, entry) in agents {
            if let Some(bin) = entry
                .get("binaryPath")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control))
            {
                out.insert(id.clone(), bin.to_owned());
            }
        }
    }
    if let Some(binaries) = settings.get("agentBinaries").and_then(Value::as_object) {
        for (id, val) in binaries {
            if let Some(bin) = val
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control))
            {
                out.insert(id.clone(), bin.to_owned());
            }
        }
    }
    out
}

fn extract_uninstalled(settings: &Value) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(agents) = settings.get("agents").and_then(Value::as_object) {
        for (id, entry) in agents {
            if entry.get("uninstalled").and_then(Value::as_bool) == Some(true) {
                out.insert(id.clone());
            }
        }
    }
    out
}

fn is_under_managed_root(candidate: &str, managed_keys: &[String], is_windows: bool) -> bool {
    let check = |p: &str| {
        let key = path_key(p, is_windows);
        let sep = if is_windows { '\\' } else { '/' };
        managed_keys.iter().any(|root| {
            key == *root
                || (key.len() > root.len()
                    && key.starts_with(root.as_str())
                    && key.as_bytes()[root.len()] == sep as u8)
        })
    };
    if check(candidate) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(candidate) {
        let s = canon.to_string_lossy();
        let stripped = if is_windows {
            s.strip_prefix(r"\\?\").unwrap_or(&s)
        } else {
            &s
        };
        if check(stripped) {
            return true;
        }
    }
    false
}

fn detect_user_program(
    scanner: &mut Scanner<'_>,
    spec: &HarnessSpec,
    binary_override: Option<&str>,
    managed_keys: &[String],
) -> bool {
    let allow_npm_codex = spec.id == "codex";
    // 1. Explicit binaryPath override outside Kettu-managed directories.
    if let Some(raw_override) = binary_override {
        if let Some(found) = scanner.check_override_executable(
            raw_override,
            spec.requires_native_win_bin,
            allow_npm_codex,
        ) {
            if !is_under_managed_root(&found, managed_keys, scanner.env.is_windows) {
                return true;
            }
        }
    }

    // 2. Explicit harness env var (takes precedence over PATH when set).
    if let Some(env_var) = spec.cli_env_var
        && let Some(raw) = scanner.env.env_override(env_var)
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return scanner
                .check_override_executable(trimmed, spec.requires_native_win_bin, allow_npm_codex)
                .is_some_and(|p| !is_under_managed_root(&p, managed_keys, scanner.env.is_windows));
        }
    }

    // 3. CLI command on PATH or known vendor install locations.
    let cmd = match spec.launch {
        LaunchKind::Binary { command } => Some(command),
        LaunchKind::Package { command, .. } => spec.cli_command.or(command),
        LaunchKind::Uvx { .. } => None,
    };
    if let Some(cmd) = cmd {
        if let Some(found) =
            scanner.find_command_on_path(cmd, spec.requires_native_win_bin, allow_npm_codex)
        {
            if !is_under_managed_root(&found, managed_keys, scanner.env.is_windows) {
                return true;
            }
        }
        for candidate in vendor_installed_candidates(spec.id, scanner.env) {
            if let Some(found) = scanner.check_candidate_path(
                &candidate,
                spec.requires_native_win_bin,
                allow_npm_codex,
            ) {
                if !is_under_managed_root(&found, managed_keys, scanner.env.is_windows) {
                    return true;
                }
            }
        }
    }

    false
}

enum DirListing {
    Entries(HashSet<String>),
    Missing,
    DirectCheck,
}

struct Scanner<'a> {
    env: &'a HarnessEnv,
    dir_cache: HashMap<String, DirListing>,
    exec_cache: HashMap<String, bool>,
}

impl<'a> Scanner<'a> {
    fn new(env: &'a HarnessEnv) -> Self {
        Self {
            env,
            dir_cache: HashMap::new(),
            exec_cache: HashMap::new(),
        }
    }

    fn check_override_executable(
        &mut self,
        raw: &str,
        require_native_win: bool,
        allow_npm_codex: bool,
    ) -> Option<String> {
        if !is_absolute_path(raw, self.env.is_windows) {
            return None;
        }
        self.check_candidate_path(raw, require_native_win, allow_npm_codex)
    }

    fn check_candidate_path(
        &mut self,
        candidate: &str,
        require_native_win: bool,
        allow_npm_codex: bool,
    ) -> Option<String> {
        if !self.env.is_windows {
            return self.check_exec(candidate).then(|| candidate.to_owned());
        }
        if is_script_path(candidate) {
            return (self.check_exec(candidate) && !require_native_win)
                .then(|| candidate.to_owned());
        }
        for name in candidate_names(candidate, &self.env.path_exts, true) {
            if !self.check_exec(&name) {
                continue;
            }
            if !require_native_win || is_windows_native_program(&name) {
                return Some(name);
            }
            if allow_npm_codex && resolve_windows_npm_codex_cmd(&name, &self.env.arch).is_some() {
                return Some(name);
            }
        }
        None
    }

    fn find_command_on_path(
        &mut self,
        command: &str,
        require_native_win: bool,
        allow_npm_codex: bool,
    ) -> Option<String> {
        if command.is_empty()
            || command.contains('/')
            || (self.env.is_windows && command.contains('\\'))
        {
            return None;
        }
        let names = candidate_names(command, &self.env.path_exts, self.env.is_windows);
        for dir in &self.env.path_dirs {
            if !is_absolute_path(dir, self.env.is_windows) {
                continue;
            }
            for name in &names {
                if !self.may_contain(dir, name) {
                    continue;
                }
                let full = join_dir_name(dir, name, self.env.is_windows);
                if !self.check_exec(&full) {
                    continue;
                }
                if !self.env.is_windows || !require_native_win || is_windows_native_program(&full) {
                    return Some(full);
                }
                if allow_npm_codex && resolve_windows_npm_codex_cmd(&full, &self.env.arch).is_some()
                {
                    return Some(full);
                }
            }
        }
        None
    }

    fn may_contain(&mut self, dir: &str, name: &str) -> bool {
        let key = path_key(dir, self.env.is_windows);
        let listing = self
            .dir_cache
            .entry(key)
            .or_insert_with(|| match std::fs::read_dir(dir) {
                Ok(entries) => {
                    let mut set = HashSet::new();
                    for entry in entries {
                        let Ok(entry) = entry else {
                            return DirListing::DirectCheck;
                        };
                        set.insert(entry.file_name().to_string_lossy().to_lowercase());
                    }
                    DirListing::Entries(set)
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
            DirListing::Entries(set) => set.contains(&name.to_lowercase()),
        }
    }

    fn check_exec(&mut self, path: &str) -> bool {
        let key = if self.env.is_windows {
            path.to_lowercase()
        } else {
            path.to_owned()
        };
        if let Some(&cached) = self.exec_cache.get(&key) {
            return cached;
        }
        let ok = is_executable_file(Path::new(path));
        self.exec_cache.insert(key, ok);
        ok
    }
}

fn resolve_windows_npm_codex_cmd(shim_path: &str, arch: &str) -> Option<String> {
    let path = Path::new(shim_path);
    let name = path.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("codex.cmd") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CODEX_SHIM_BYTES {
        return None;
    }
    let npm_root = path.parent()?;
    let node_modules = npm_root.join("node_modules");
    let codex_pkg = node_modules.join("@openai").join("codex");
    let manifest_meta = std::fs::metadata(codex_pkg.join("package.json")).ok()?;
    if !manifest_meta.is_file() || manifest_meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(codex_pkg.join("package.json")).ok()?).ok()?;
    if manifest.get("name").and_then(Value::as_str) != Some("@openai/codex") {
        return None;
    }
    let targets: &[(&str, &str)] = match arch {
        "x86_64" | "x64" => &[("codex-win32-x64", "x86_64-pc-windows-msvc")],
        "aarch64" | "arm64" => &[
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
        ],
        _ => &[],
    };
    for &(pkg_leaf, triple) in targets {
        for candidate in [
            codex_pkg
                .join("node_modules")
                .join("@openai")
                .join(pkg_leaf)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
            node_modules
                .join("@openai")
                .join(pkg_leaf)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
            codex_pkg
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe"),
        ] {
            if is_executable_file(&candidate) {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
}

fn vendor_installed_candidates(harness_id: &str, env: &HarnessEnv) -> Vec<String> {
    let mut out = Vec::new();
    if env.is_windows {
        let profile = env.user_profile.as_deref();
        let local = env.local_app_data.as_deref();
        match harness_id {
            "claude-code" => {
                if let Some(p) = profile {
                    out.push(join_win(p, &[".local", "bin", "claude"]));
                }
            }
            "codex" => {
                if let Some(l) = local {
                    out.push(join_win(
                        l,
                        &["Programs", "OpenAI", "Codex", "bin", "codex"],
                    ));
                }
                let standalone_base = env
                    .codex_home
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| profile.map(|p| join_win(p, &[".codex"])));
                if let Some(base) = standalone_base {
                    out.push(join_win(
                        &base,
                        &["packages", "standalone", "current", "bin", "codex"],
                    ));
                    out.push(join_win(
                        &base,
                        &["packages", "standalone", "current", "codex"],
                    ));
                }
            }
            "antigravity" => {
                if let Some(l) = local {
                    out.push(join_win(l, &["agy", "bin", "agy"]));
                }
                if let Some(p) = profile {
                    out.push(join_win(p, &[".gemini", "bin", "agy"]));
                }
            }
            "opencode" => {
                if let Some(p) = profile {
                    out.push(join_win(p, &[".opencode", "bin", "opencode"]));
                }
            }
            "pi" => {
                if let Some(p) = profile {
                    out.push(join_win(p, &[".local", "bin", "pi"]));
                    out.push(join_win(p, &[".pi", "agent", "bin", "pi"]));
                }
            }
            "zcode" => {
                if let Some(p) = profile {
                    out.push(join_win(p, &[".local", "bin", "zcode"]));
                    out.push(join_win(p, &[".zcode", "runtime", "bin", "zcode.mjs"]));
                }
            }
            _ => {}
        }
    } else if let Some(home) = env.home.as_deref() {
        match harness_id {
            "claude-code" => {
                out.push(join_posix(home, &[".local", "bin", "claude"]));
                out.push(join_posix(home, &[".claude", "local", "claude"]));
            }
            "codex" => out.push(join_posix(home, &[".local", "bin", "codex"])),
            "antigravity" => {
                out.push(join_posix(home, &[".local", "bin", "agy"]));
                out.push(join_posix(home, &[".gemini", "bin", "agy"]));
            }
            "opencode" => out.push(join_posix(home, &[".opencode", "bin", "opencode"])),
            "pi" => {
                out.push(join_posix(home, &[".local", "bin", "pi"]));
                out.push(join_posix(home, &[".pi", "agent", "bin", "pi"]));
            }
            "zcode" => {
                out.push(join_posix(home, &[".local", "bin", "zcode"]));
                out.push(join_posix(home, &[".zcode", "runtime", "bin", "zcode.mjs"]));
            }
            "droid" => out.push(join_posix(home, &[".local", "bin", "droid"])),
            "grok" => out.push(join_posix(home, &[".grok", "bin", "grok"])),
            "kimi" => out.push(join_posix(home, &[".kimi-code", "bin", "kimi"])),
            "minimax" => out.push(join_posix(home, &[".minimax-code", "bin", "mcode"])),
            _ => {}
        }
    }
    out
}

fn join_win(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches(['\\', '/']).replace('/', "\\");
    for part in parts {
        out.push('\\');
        out.push_str(part);
    }
    out
}

fn join_posix(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches('/').to_owned();
    for part in parts {
        out.push('/');
        out.push_str(part);
    }
    out
}

fn parse_path_entries(raw: &str, is_windows: bool) -> Vec<String> {
    let sep = if is_windows { ';' } else { ':' };
    raw.split(sep)
        .map(|entry| {
            if is_windows && entry.len() >= 2 && entry.starts_with('"') && entry.ends_with('"') {
                &entry[1..entry.len() - 1]
            } else {
                entry
            }
        })
        .filter(|entry| !entry.is_empty() && is_absolute_path(entry, is_windows))
        .map(ToString::to_string)
        .collect()
}

fn normalize_path_exts(raw: Option<&str>, is_windows: bool) -> Vec<String> {
    if !is_windows {
        return Vec::new();
    }
    let source = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let exts: Vec<String> = source
        .split(';')
        .map(str::trim)
        .filter(|ext| ext.starts_with('.') && ext.len() > 1)
        .map(ToString::to_string)
        .collect();
    if exts.is_empty() {
        DEFAULT_PATHEXT.iter().map(|s| (*s).to_owned()).collect()
    } else {
        exts
    }
}

fn is_absolute_path(path: &str, is_windows: bool) -> bool {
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
        return vec![command.to_owned()];
    }
    let ext = win32_extname(command).to_ascii_lowercase();
    let has_known = !ext.is_empty()
        && path_exts
            .iter()
            .any(|known| known.to_ascii_lowercase() == ext);
    if has_known {
        vec![command.to_owned()]
    } else {
        path_exts
            .iter()
            .map(|known| format!("{command}{}", known.to_ascii_lowercase()))
            .collect()
    }
}

fn is_windows_native_program(path: &str) -> bool {
    let ext = win32_extname(path);
    ext.eq_ignore_ascii_case(".exe") || ext.eq_ignore_ascii_case(".com")
}

fn is_script_path(path: &str) -> bool {
    let ext = win32_extname(path);
    ext.eq_ignore_ascii_case(".js")
        || ext.eq_ignore_ascii_case(".mjs")
        || ext.eq_ignore_ascii_case(".cjs")
}

fn join_dir_name(dir: &str, name: &str, is_windows: bool) -> String {
    if is_windows {
        let normalized = dir.replace('/', "\\");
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

fn is_executable_file(path: &Path) -> bool {
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, "stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn detects_user_programs_and_excludes_managed_harnesses_and_uninstalled() {
        let tmp = tempfile::tempdir().unwrap();
        let user_bin = tmp.path().join("bin");
        let managed = tmp.path().join("Oinas").join("harnesses");
        let ext = if HOST_IS_WINDOWS { ".exe" } else { "" };
        make_exec(&user_bin.join(format!("codex{ext}")));
        make_exec(&user_bin.join(format!("opencode{ext}")));
        // Managed copy must NOT count as a user-installed program.
        make_exec(&managed.join("pi").join(format!("pi{ext}")));

        let env = HarnessEnv {
            is_windows: HOST_IS_WINDOWS,
            arch: std::env::consts::ARCH.to_owned(),
            path_dirs: vec![
                user_bin.to_string_lossy().to_string(),
                managed.join("pi").to_string_lossy().to_string(),
            ],
            path_exts: if HOST_IS_WINDOWS {
                DEFAULT_PATHEXT.iter().map(|s| (*s).to_owned()).collect()
            } else {
                Vec::new()
            },
            user_profile: Some(tmp.path().join("user").to_string_lossy().to_string()),
            local_app_data: Some(tmp.path().join("local").to_string_lossy().to_string()),
            home: Some(tmp.path().join("user").to_string_lossy().to_string()),
            codex_home: None,
            claude_executable: None,
            codex_path: None,
            zcode_executable: None,
            managed_roots: vec![managed],
        };

        let programs =
            detected_programs_with_env(&json!({"agents":{"opencode":{"uninstalled":true}}}), &env);
        assert_eq!(programs, vec!["codex".to_owned()]);
    }
}
