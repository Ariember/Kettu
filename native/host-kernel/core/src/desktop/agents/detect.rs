//! Read-only, process-free local harness discovery over PATH, Windows PATHEXT,
//! known vendor install paths, explicit binary overrides, and Kettu-managed installs.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::catalog::{HarnessSpec, LaunchKind};

const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];
const PARTIAL_PREFIX: &str = ".partial-";
const MAX_INSTALL_JSON_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct DetectEnv {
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
    pub(crate) harnesses_dirs: Vec<PathBuf>,
}

impl DetectEnv {
    /// Captures only non-secret path/locator variables from the current process environment.
    pub(crate) fn from_process(profile: &Path) -> Self {
        let is_windows = cfg!(windows);
        let arch = std::env::consts::ARCH.to_string();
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

        let mut harnesses_dirs = Vec::new();
        let profile_harnesses = profile.join("harnesses");
        if profile_harnesses.is_dir() {
            harnesses_dirs.push(profile_harnesses);
        }
        let home_root = if is_windows {
            user_profile.as_deref().or(home.as_deref())
        } else {
            home.as_deref().or(user_profile.as_deref())
        };
        if let Some(root) = home_root {
            harnesses_dirs.push(PathBuf::from(root).join(".kettu").join("harnesses"));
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
            harnesses_dirs,
        }
    }

    pub(crate) fn env_override(&self, var: &str) -> Option<&str> {
        match var {
            "CLAUDE_CODE_EXECUTABLE" => self.claude_executable.as_deref(),
            "CODEX_PATH" => self.codex_path.as_deref(),
            "ZCODE_EXECUTABLE" => self.zcode_executable.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HarnessDetection {
    /// True when the harness has a runnable program/package on disk and is not marked uninstalled.
    pub(crate) installed: bool,
    /// True when a Kettu-managed npm adapter or SDK package is installed.
    pub(crate) package_installed: bool,
    /// True when a Kettu-managed release archive is installed.
    pub(crate) release_installed: bool,
    /// Version from an installed Kettu package or release archive, if present.
    pub(crate) managed_version: Option<String>,
    /// True when the user's CLI executable was found on PATH, env override, or installedAt.
    pub(crate) cli_found: bool,
    /// True when a user custom `binaryPath` override is set in settings.
    pub(crate) custom_program: bool,
    /// True when a custom `binaryPath` override is set in settings but does not exist on disk.
    pub(crate) missing_custom_program: bool,
    /// True when a fallback program was found even though the custom override is missing.
    pub(crate) has_found_program: bool,
    /// True when a Windows script shim was seen for a native-binary harness (needs host check).
    pub(crate) ambiguous_shim: bool,
}

enum DirListing {
    Entries(HashSet<String>),
    Missing,
    DirectCheck,
}

pub(crate) struct Detector<'a> {
    env: &'a DetectEnv,
    dir_cache: HashMap<String, DirListing>,
    exec_cache: HashMap<String, bool>,
}

impl<'a> Detector<'a> {
    pub(crate) fn new(env: &'a DetectEnv) -> Self {
        Self {
            env,
            dir_cache: HashMap::new(),
            exec_cache: HashMap::new(),
        }
    }

    pub(crate) fn detect(
        &mut self,
        spec: &HarnessSpec,
        binary_override: Option<&str>,
        uninstalled: bool,
    ) -> HarnessDetection {
        let mut out = HarnessDetection::default();
        let override_trimmed = binary_override
            .map(str::trim)
            .filter(|value| !value.is_empty());
        out.custom_program = override_trimmed.is_some();

        if uninstalled || !spec.supported_on_platform(self.env.is_windows, &self.env.arch) {
            return out;
        }

        // Check Kettu-managed package or archive installs first.
        match spec.launch {
            LaunchKind::Package { package, .. } => {
                if let Some(ver) = self.find_installed_package(spec.id, package) {
                    out.package_installed = true;
                    out.managed_version = Some(ver);
                }
            }
            LaunchKind::Binary { .. } => {
                if let Some(ver) = self.find_installed_archive(spec.id) {
                    out.release_installed = true;
                    out.managed_version = Some(ver);
                }
            }
            LaunchKind::Uvx { .. } => {}
        }

        // Check explicit binary override from settings.
        let mut override_valid = false;
        if let Some(raw_override) = override_trimmed {
            if self.check_override_executable(raw_override, spec.requires_native_win_bin) {
                override_valid = true;
            } else {
                out.missing_custom_program = true;
            }
        }

        // Probe environment variable override, PATH, and known vendor install locations.
        let (found_cli, saw_ambiguous_shim) = self.probe_cli(spec);
        out.cli_found = override_valid || found_cli;
        out.ambiguous_shim = saw_ambiguous_shim && !override_valid && !found_cli;
        if out.missing_custom_program && found_cli {
            out.has_found_program = true;
        }

        out.installed = match spec.launch {
            LaunchKind::Package { sdk: true, .. } => {
                // SDK harnesses (Claude Code) require both the user's CLI and the SDK package
                // to be runnable without a first-use install.
                out.package_installed
                    && (override_valid || (!out.missing_custom_program && found_cli))
            }
            LaunchKind::Package {
                command: Some(_), ..
            } => {
                // Package harnesses with a CLI command can run via either Kettu's installed copy
                // or the user's own command on PATH/override.
                if out.missing_custom_program {
                    false
                } else {
                    out.package_installed || override_valid || found_cli
                }
            }
            LaunchKind::Package { command: None, .. } => {
                if out.missing_custom_program {
                    false
                } else {
                    out.package_installed || override_valid
                }
            }
            LaunchKind::Binary { .. } => {
                if out.missing_custom_program {
                    false
                } else {
                    override_valid || found_cli || out.release_installed
                }
            }
            LaunchKind::Uvx { .. } => {
                if out.missing_custom_program {
                    false
                } else {
                    override_valid || self.find_command_on_path("uvx", false).0
                }
            }
        };

        out
    }

    fn probe_cli(&mut self, spec: &HarnessSpec) -> (bool, bool) {
        if let Some(env_var) = spec.cli_env_var
            && let Some(raw) = self.env.env_override(env_var)
        {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if self.check_override_executable(trimmed, spec.requires_native_win_bin) {
                    return (true, false);
                }
                // Explicit env var takes precedence over PATH when set, matching AdapterCli.
                return (false, false);
            }
        }

        let Some(cmd) = (match spec.launch {
            LaunchKind::Binary { command } => Some(command),
            LaunchKind::Package { command, .. } => spec.cli_command.or(command),
            LaunchKind::Uvx { .. } => None,
        }) else {
            return (false, false);
        };

        let (found_on_path, saw_shim) =
            self.find_command_on_path(cmd, spec.requires_native_win_bin);
        if found_on_path {
            return (true, false);
        }

        let mut ambiguous = saw_shim;
        for candidate in vendor_installed_candidates(spec.id, self.env) {
            let (hit, shim) = self.check_candidate_path(&candidate, spec.requires_native_win_bin);
            if hit {
                return (true, false);
            }
            ambiguous |= shim;
        }
        (false, ambiguous)
    }

    fn check_override_executable(&mut self, raw: &str, require_native_win: bool) -> bool {
        if !is_absolute_path(raw, self.env.is_windows) {
            return false;
        }
        let (hit, _) = self.check_candidate_path(raw, require_native_win);
        hit
    }

    fn check_candidate_path(&mut self, candidate: &str, require_native_win: bool) -> (bool, bool) {
        if !self.env.is_windows {
            return (self.check_exec(candidate), false);
        }
        if is_script_path(candidate) {
            return (self.check_exec(candidate) && !require_native_win, false);
        }
        let names = candidate_names(candidate, &self.env.path_exts, true);
        let mut saw_shim = false;
        for name in names {
            if !self.check_exec(&name) {
                continue;
            }
            if !require_native_win || is_windows_native_program(&name) {
                return (true, false);
            }
            saw_shim = true;
        }
        (false, saw_shim)
    }

    fn find_command_on_path(&mut self, command: &str, require_native_win: bool) -> (bool, bool) {
        if command.is_empty()
            || command.contains('/')
            || (self.env.is_windows && command.contains('\\'))
        {
            return (false, false);
        }
        let names = candidate_names(command, &self.env.path_exts, self.env.is_windows);
        let mut saw_shim = false;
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
                    return (true, false);
                }
                saw_shim = true;
            }
        }
        (false, saw_shim)
    }

    fn may_contain(&mut self, dir: &str, name: &str) -> bool {
        let key = dir_cache_key(dir, self.env.is_windows);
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
            path.to_string()
        };
        if let Some(&cached) = self.exec_cache.get(&key) {
            return cached;
        }
        let ok = is_executable_file(Path::new(path));
        self.exec_cache.insert(key, ok);
        ok
    }

    fn find_installed_package(&self, harness_id: &str, package_name: &str) -> Option<String> {
        let mut best: Option<(String, f64)> = None;
        for root in &self.env.harnesses_dirs {
            let base = root.join(harness_id);
            let Ok(entries) = std::fs::read_dir(&base) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with(PARTIAL_PREFIX) {
                    continue;
                }
                let dir = entry.path();
                if let Some((version, installed_at)) =
                    read_valid_package_install(&dir, package_name)
                {
                    let replace = match &best {
                        None => true,
                        Some((best_ver, best_at)) => compare_versions(&version, best_ver)
                            .then_with(|| {
                                installed_at
                                    .partial_cmp(best_at)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                            .is_gt(),
                    };
                    if replace {
                        best = Some((version, installed_at));
                    }
                }
            }
        }
        best.map(|(ver, _)| ver)
    }

    fn find_installed_archive(&self, harness_id: &str) -> Option<String> {
        let mut best: Option<(String, f64)> = None;
        for root in &self.env.harnesses_dirs {
            let base = root.join(harness_id);
            let Ok(entries) = std::fs::read_dir(&base) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with(PARTIAL_PREFIX) {
                    continue;
                }
                let dir = entry.path();
                if let Some((version, installed_at)) = read_valid_archive_install(&dir) {
                    let replace = match &best {
                        None => true,
                        Some((best_ver, best_at)) => compare_versions(&version, best_ver)
                            .then_with(|| {
                                installed_at
                                    .partial_cmp(best_at)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                            .is_gt(),
                    };
                    if replace {
                        best = Some((version, installed_at));
                    }
                }
            }
        }
        best.map(|(ver, _)| ver)
    }
}

fn read_bounded_json(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_INSTALL_JSON_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn resolve_contained_file(base: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\0') {
        return None;
    }
    let rel = Path::new(relative);
    if rel.is_absolute() {
        return None;
    }
    let mut joined = base.to_path_buf();
    let mut depth: usize = 0;
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => {
                joined.push(part);
                depth += 1;
            }
            Component::ParentDir => {
                if depth == 0 {
                    return None;
                }
                joined.pop();
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if depth == 0 {
        return None;
    }
    if is_regular_file(&joined) {
        Some(joined)
    } else {
        None
    }
}

fn read_valid_package_install(dir: &Path, package_name: &str) -> Option<(String, f64)> {
    let record = read_bounded_json(&dir.join("installed.json"))?;
    let obj = record.as_object()?;
    if obj.get("package")?.as_str()? != package_name {
        return None;
    }
    let version = obj.get("version")?.as_str()?.trim();
    if version.is_empty() || version.len() > 48 {
        return None;
    }
    let installed_at = obj.get("installedAt")?.as_f64()?;
    if !installed_at.is_finite() {
        return None;
    }
    let mut pkg_dir = dir.join("node_modules");
    for segment in package_name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        pkg_dir.push(segment);
    }
    let manifest = read_bounded_json(&pkg_dir.join("package.json"))?;
    let mobj = manifest.as_object()?;
    let rel_entry = match mobj.get("bin") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(map)) => {
            if map.len() == 1 {
                map.values().next().and_then(Value::as_str)
            } else {
                let short = package_name
                    .rsplit_once('/')
                    .map(|(_, tail)| tail)
                    .unwrap_or(package_name);
                map.get(short).and_then(Value::as_str)
            }
        }
        None => mobj.get("main").and_then(Value::as_str),
        _ => None,
    }?;
    resolve_contained_file(&pkg_dir, rel_entry)?;
    Some((version.to_string(), installed_at))
}

fn read_valid_archive_install(dir: &Path) -> Option<(String, f64)> {
    let record = read_bounded_json(&dir.join("installed.json"))?;
    let obj = record.as_object()?;
    let version = obj.get("version")?.as_str()?.trim();
    if version.is_empty() || version.len() > 48 {
        return None;
    }
    let _url = obj.get("url")?.as_str()?;
    let _sha256 = obj.get("sha256")?.as_str()?;
    let cmd = obj.get("cmd")?.as_str()?.trim();
    let installed_at = obj.get("installedAt")?.as_f64()?;
    if !installed_at.is_finite() {
        return None;
    }
    let trimmed = cmd
        .strip_prefix("./")
        .or_else(|| cmd.strip_prefix(".\\"))
        .unwrap_or(cmd);
    resolve_contained_file(dir, trimmed)?;
    Some((version.to_string(), installed_at))
}

fn vendor_installed_candidates(harness_id: &str, env: &DetectEnv) -> Vec<String> {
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
                    .map(String::from)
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
            "codex" => {
                out.push(join_posix(home, &[".local", "bin", "codex"]));
            }
            "antigravity" => {
                out.push(join_posix(home, &[".local", "bin", "agy"]));
                out.push(join_posix(home, &[".gemini", "bin", "agy"]));
            }
            "opencode" => {
                out.push(join_posix(home, &[".opencode", "bin", "opencode"]));
            }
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
    let mut out = base.trim_end_matches('/').to_string();
    for part in parts {
        out.push('/');
        out.push_str(part);
    }
    out
}

pub(crate) fn parse_path_entries(raw: &str, is_windows: bool) -> Vec<String> {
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

pub(crate) fn normalize_path_exts(raw: Option<&str>, is_windows: bool) -> Vec<String> {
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
        DEFAULT_PATHEXT.iter().map(|s| (*s).to_string()).collect()
    } else {
        exts
    }
}

pub(crate) fn is_absolute_path(path: &str, is_windows: bool) -> bool {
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
        return vec![command.to_string()];
    }
    let ext = win32_extname(command).to_ascii_lowercase();
    let has_known = !ext.is_empty()
        && path_exts
            .iter()
            .any(|known| known.to_ascii_lowercase() == ext);
    if has_known {
        vec![command.to_string()]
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

fn dir_cache_key(dir: &str, is_windows: bool) -> String {
    if is_windows {
        let normalized = dir.replace('/', "\\");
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
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
            .unwrap_or(false)
    }
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse(s: &str) -> (Vec<u64>, Option<&str>) {
        let trimmed = s.trim().trim_start_matches('v');
        let without_build = trimmed.split('+').next().unwrap_or(trimmed);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };
        let nums = core
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, pre)
    }
    let (an, ap) = parse(a);
    let (bn, bp) = parse(b);
    let len = an.len().max(bn.len());
    for i in 0..len {
        let av = an.get(i).copied().unwrap_or(0);
        let bv = bn.get(i).copied().unwrap_or(0);
        if av != bv {
            return av.cmp(&bv);
        }
    }
    match (ap, bp) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => x.cmp(y),
    }
}
