//! OpenSSH `~/.ssh/config` parsing, `Include` expansion, `ssh -G` resolution,
//! trusted config file verification, and verified editor/reveal opening.
//!
//! Mirrors `src/host-services/ssh-config.ts`, `src/host-services/executable-path.ts`,
//! and `native/desktop/preview/live-ssh-config.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use super::keys::user_home_dir;
use super::probe::CommandRunner;
use super::secrets::zero_bytes;
use super::vault::{
    is_regular_single_link_file, is_valid_ssh_alias, open_regular_readonly, utf16_len,
};

const MAX_DEPTH: usize = 16;
const MAX_SSH_CONFIG_HOSTS: usize = 200;
const RESOLVE_TIMEOUT_MS: u64 = 5_000;
const RESOLVE_MAX_BUFFER: usize = 1024 * 1024;
const MAX_CONFIG_FILE_CHARS: usize = 4_096;
const MAX_CONFIG_READ_BYTES: u64 = 4 * 1024 * 1024;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";

const GIT_HOSTS: &[&str] = &[
    "github.com",
    "ssh.github.com",
    "gitlab.com",
    "altssh.gitlab.com",
    "bitbucket.org",
    "gitee.com",
    "ssh.dev.azure.com",
    "codeberg.org",
    "git.sr.ht",
    "source.developers.google.com",
];

const BLOCKED_EXTENSIONS: &[&str] = &[
    ".exe",
    ".com",
    ".bat",
    ".cmd",
    ".msi",
    ".msp",
    ".msu",
    ".msix",
    ".msixbundle",
    ".appx",
    ".appxbundle",
    ".appinstaller",
    ".scr",
    ".pif",
    ".vbs",
    ".vbe",
    ".jse",
    ".wsf",
    ".wsh",
    ".hta",
    ".cpl",
    ".msc",
    ".reg",
    ".lnk",
    ".ps1",
    ".psm1",
    ".psd1",
    ".appref-ms",
    ".inf",
    ".scf",
    ".gadget",
    ".application",
    ".app",
    ".command",
    ".tool",
    ".action",
    ".workflow",
    ".pkg",
    ".mpkg",
    ".dmg",
    ".mobileconfig",
    ".osx",
    ".terminal",
    ".scpt",
    ".scptd",
    ".applescript",
    ".inetloc",
    ".webloc",
    ".fileloc",
    ".sh",
    ".bash",
    ".zsh",
    ".ksh",
    ".csh",
    ".tcsh",
    ".fish",
    ".desktop",
    ".appimage",
    ".deb",
    ".rpm",
    ".run",
    ".bin",
    ".jar",
    ".jnlp",
    ".url",
];

const WINDOWS_EXTRA_BLOCKED_EXTENSIONS: &[&str] = &[".js", ".chm", ".py", ".pyw", ".pyc", ".pyz"];

/// Environment configuration for SSH config discovery, resolution, and opening.
#[derive(Clone, Debug)]
pub(crate) struct SshConfigEnv {
    pub(crate) home: PathBuf,
    pub(crate) config_file: PathBuf,
    pub(crate) windows: bool,
}

impl SshConfigEnv {
    pub(crate) fn system() -> Result<Self, &'static str> {
        let home = user_home_dir().ok_or(REQUEST_FAILED)?;
        let config_file = default_ssh_config_file(&home);
        Ok(Self {
            home,
            config_file,
            windows: cfg!(windows),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfigLine {
    pub(crate) keyword: String,
    pub(crate) args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfigDirective {
    Host(String),
    Include(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfigAliasSource {
    pub(crate) alias: String,
    pub(crate) file: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedSshConfig {
    pub(crate) user: String,
    pub(crate) hostname: String,
    pub(crate) port: u16,
    pub(crate) proxy_jump: Option<String>,
    #[allow(dead_code)]
    pub(crate) proxy_command: Option<String>,
    pub(crate) host_key_alias: Option<String>,
    pub(crate) user_known_hosts_files: Vec<PathBuf>,
    pub(crate) global_known_hosts_files: Vec<PathBuf>,
    #[allow(dead_code)]
    pub(crate) identity_files: Vec<PathBuf>,
    #[allow(dead_code)]
    pub(crate) identity_agent: Option<String>,
    #[allow(dead_code)]
    pub(crate) hash_known_hosts: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SshConfigEntry {
    pub(crate) alias: String,
    pub(crate) config_file: PathBuf,
    pub(crate) git_only: bool,
    pub(crate) resolved: ResolvedSshConfig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolveFailure {
    Missing,
    Failed,
}

pub(crate) struct TrustedSshConfigSet {
    by_path: HashMap<String, PathBuf>,
    by_real: HashMap<String, PathBuf>,
}

pub(crate) trait ConfigOpener: Sync {
    fn edit(&self, path: &Path) -> bool;
    fn reveal(&self, path: &Path) -> bool;
}

pub(crate) struct SystemConfigOpener;

impl ConfigOpener for SystemConfigOpener {
    fn edit(&self, path: &Path) -> bool {
        let Some(file_str) = path.to_str() else {
            return false;
        };
        #[cfg(windows)]
        {
            let root = std::env::var("SystemRoot")
                .or_else(|_| std::env::var("WINDIR"))
                .unwrap_or_else(|_| r"C:\Windows".to_owned());
            if !is_local_absolute_config_path(&root, true) {
                return false;
            }
            let program = PathBuf::from(root).join("System32").join("notepad.exe");
            spawn_detached(&program, &[file_str])
        }
        #[cfg(target_os = "macos")]
        {
            spawn_detached(Path::new("/usr/bin/open"), &["-e", "--", file_str])
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            for name in ["gnome-text-editor", "gedit", "kate", "mousepad"] {
                let program = PathBuf::from("/usr/bin").join(name);
                if spawn_detached(&program, &["--", file_str]) {
                    return true;
                }
            }
            false
        }
    }

    fn reveal(&self, path: &Path) -> bool {
        let Some(file_str) = path.to_str() else {
            return false;
        };
        #[cfg(windows)]
        {
            let root = std::env::var("SystemRoot")
                .or_else(|_| std::env::var("WINDIR"))
                .unwrap_or_else(|_| r"C:\Windows".to_owned());
            if !is_local_absolute_config_path(&root, true) {
                return false;
            }
            let program = PathBuf::from(root).join("explorer.exe");
            let arg = format!("/select,{file_str}");
            spawn_detached(&program, &[&arg])
        }
        #[cfg(target_os = "macos")]
        {
            spawn_detached(Path::new("/usr/bin/open"), &["-R", "--", file_str])
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            let _ = file_str;
            false
        }
    }
}

fn spawn_detached(program: &Path, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub(crate) fn default_ssh_config_file(home: &Path) -> PathBuf {
    home.join(".ssh").join("config")
}

pub(crate) fn is_git_host(hostname: &str) -> bool {
    let lower = hostname.to_ascii_lowercase();
    GIT_HOSTS.contains(&lower.as_str())
}

pub(crate) fn is_git_only_ssh_host(hostname: &str, username: &str) -> bool {
    username.trim().eq_ignore_ascii_case("git") || is_git_host(hostname)
}

/// Returns `["-F", "<config_file>"]` when `config_file` differs from the default `~/.ssh/config`
/// (or on POSIX when `$HOME` differs from the default user home).
pub(crate) fn custom_ssh_config_args(env: &SshConfigEnv) -> Vec<String> {
    let default_for_env = default_ssh_config_file(&env.home);
    if env.config_file != default_for_env {
        if let Some(s) = env.config_file.to_str() {
            return vec!["-F".to_owned(), s.to_owned()];
        }
    }
    if !env.windows
        && let Some(sys_home) = user_home_dir()
    {
        let a = fs::canonicalize(&env.home).unwrap_or_else(|_| env.home.clone());
        let b = fs::canonicalize(&sys_home).unwrap_or(sys_home);
        if a != b
            && let Some(s) = env.config_file.to_str()
        {
            return vec!["-F".to_owned(), s.to_owned()];
        }
    }
    Vec::new()
}

pub(crate) fn config_line(line: &str) -> Option<ConfigLine> {
    let trimmed_start = line.trim_start_matches([' ', '\t']);
    if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
        return None;
    }
    let kw_end = trimmed_start
        .find(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '=' | '"' | '\''))
        .unwrap_or(trimmed_start.len());
    if kw_end == 0 {
        return None;
    }
    let keyword = trimmed_start[..kw_end].to_ascii_lowercase();
    let mut rest = &trimmed_start[kw_end..];
    rest = rest.trim_start_matches([' ', '\t']);
    if let Some(after_eq) = rest.strip_prefix('=') {
        rest = after_eq.trim_start_matches([' ', '\t']);
    }
    rest = rest.trim_end_matches([' ', '\t', '\r', '\n', '\u{000c}']);

    let chars: Vec<char> = rest.chars().collect();
    let mut args = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == ' ' || chars[i] == '\t' {
            i += 1;
            continue;
        }
        if chars[i] == '#' {
            break;
        }
        let mut arg = String::new();
        let mut quote: Option<char> = None;
        while i < chars.len() {
            let ch = chars[i];
            let next = chars.get(i + 1).copied();
            if ch == '\\' {
                if matches!(next, Some('\'' | '"' | '\\')) || (quote.is_none() && next == Some(' '))
                {
                    if let Some(escaped) = next {
                        arg.push(escaped);
                    }
                    i += 2;
                    continue;
                }
                arg.push(ch);
                i += 1;
            } else if quote.is_none() && (ch == ' ' || ch == '\t') {
                break;
            } else if quote.is_none() && (ch == '"' || ch == '\'') {
                quote = Some(ch);
                i += 1;
            } else if quote == Some(ch) {
                quote = None;
                i += 1;
            } else {
                arg.push(ch);
                i += 1;
            }
        }
        if quote.is_some() {
            return None;
        }
        args.push(arg);
    }

    Some(ConfigLine { keyword, args })
}

pub(crate) fn host_alias(patterns: &[String]) -> Option<String> {
    patterns
        .iter()
        .find(|p| !p.is_empty() && !p.contains(['*', '?', '!', '[']))
        .cloned()
}

pub(crate) fn config_entries(text: &str) -> Vec<ConfigDirective> {
    let mut entries = Vec::new();
    for line in text.split('\n') {
        let Some(parsed) = config_line(line) else {
            continue;
        };
        if parsed.args.is_empty() {
            continue;
        }
        if parsed.keyword == "host" {
            if let Some(alias) = host_alias(&parsed.args) {
                entries.push(ConfigDirective::Host(alias));
            }
        } else if parsed.keyword == "include" {
            entries.push(ConfigDirective::Include(parsed.args));
        }
    }
    entries
}

fn expand_include_path(arg: &str, env: &SshConfigEnv) -> PathBuf {
    if arg == "~" {
        return env.home.clone();
    }
    if let Some(rest) = arg.strip_prefix("~/") {
        return env.home.join(rest);
    }
    if env.windows
        && let Some(rest) = arg.strip_prefix("~\\")
    {
        return env.home.join(rest);
    }
    if arg.starts_with('~') {
        return PathBuf::from(arg);
    }
    let candidate = PathBuf::from(arg);
    if candidate.is_absolute() {
        candidate
    } else {
        env.home.join(".ssh").join(candidate)
    }
}

fn has_glob_chars(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

/// Expands simple POSIX glob patterns (`*`, `?`, `[...]`) used in OpenSSH `Include` directives.
fn expand_glob_paths(pattern: &Path) -> Vec<PathBuf> {
    let Some(pat_str) = pattern.to_str() else {
        return vec![pattern.to_path_buf()];
    };
    if !has_glob_chars(pat_str) {
        return vec![pattern.to_path_buf()];
    }

    // Split into static base directory prefix and remaining segments containing globs.
    let normalized = pat_str.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    let mut base = PathBuf::new();
    let mut first_glob = parts.len();
    for (idx, part) in parts.iter().enumerate() {
        if has_glob_chars(part) {
            first_glob = idx;
            break;
        }
        if idx == 0 && part.is_empty() {
            base.push("/");
        } else if !part.is_empty() {
            if idx == 0 && part.len() == 2 && part.as_bytes()[1] == b':' {
                base.push(format!("{part}\\"));
            } else {
                base.push(part);
            }
        }
    }
    if first_glob == parts.len() {
        return vec![pattern.to_path_buf()];
    }
    let mut current = vec![base];
    for seg in &parts[first_glob..] {
        if seg.is_empty() {
            continue;
        }
        let mut next = Vec::new();
        for dir in &current {
            if has_glob_chars(seg) {
                let Ok(read_dir) = fs::read_dir(dir) else {
                    continue;
                };
                for entry in read_dir.flatten() {
                    let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                        continue;
                    };
                    if glob_segment_match(seg, &name) {
                        next.push(entry.path());
                    }
                }
            } else {
                let child = dir.join(seg);
                if child.exists() {
                    next.push(child);
                }
            }
        }
        current = next;
    }
    current.sort();
    current
}

fn glob_segment_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    glob_match_slice(&p, &n)
}

fn glob_match_slice(p: &[char], n: &[char]) -> bool {
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ni = 0usize;
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ni = ni;
        } else if pi < p.len() && p[pi] == '?' {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '[' {
            if let Some((matched, end_idx)) = match_char_class(&p[pi + 1..], n[ni]) {
                if matched {
                    pi = pi + 1 + end_idx + 1;
                    ni += 1;
                    continue;
                }
            }
            if let Some(sp) = star_pi {
                pi = sp + 1;
                star_ni += 1;
                ni = star_ni;
            } else {
                return false;
            }
        } else if pi < p.len() && p[pi] == n[ni] {
            pi += 1;
            ni += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ni += 1;
            ni = star_ni;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn match_char_class(slice: &[char], target: char) -> Option<(bool, usize)> {
    let mut idx = 0usize;
    let negated = if matches!(slice.first(), Some('!' | '^')) {
        idx += 1;
        true
    } else {
        false
    };
    let mut matched = false;
    while idx < slice.len() {
        if slice[idx] == ']' {
            return Some((if negated { !matched } else { matched }, idx));
        }
        if idx + 2 < slice.len() && slice[idx + 1] == '-' && slice[idx + 2] != ']' {
            if target >= slice[idx] && target <= slice[idx + 2] {
                matched = true;
            }
            idx += 3;
        } else {
            if target == slice[idx] {
                matched = true;
            }
            idx += 1;
        }
    }
    None
}

/// Reads concrete `Host` aliases from `file` following `Include` up to `MAX_DEPTH`.
pub(crate) fn read_config_aliases_with_source(
    file: &Path,
    env: &SshConfigEnv,
) -> Result<Vec<ConfigAliasSource>, &'static str> {
    let mut entries = Vec::new();
    let mut seen_aliases = HashSet::new();
    let mut visited_files = HashSet::new();

    fn visit(
        at: &Path,
        depth: usize,
        env: &SshConfigEnv,
        entries: &mut Vec<ConfigAliasSource>,
        seen_aliases: &mut HashSet<String>,
        visited_files: &mut HashSet<PathBuf>,
    ) -> Result<(), &'static str> {
        let key = fs::canonicalize(at).unwrap_or_else(|_| at.to_path_buf());
        if !visited_files.insert(key) || depth > MAX_DEPTH {
            return Ok(());
        }
        let meta = match fs::metadata(at) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(REQUEST_FAILED),
        };
        if meta.is_dir() {
            return Ok(());
        }
        if meta.len() > MAX_CONFIG_READ_BYTES {
            return Err(REQUEST_FAILED);
        }
        let text = match fs::read_to_string(at) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(REQUEST_FAILED),
        };
        for entry in config_entries(&text) {
            match entry {
                ConfigDirective::Host(alias) => {
                    if seen_aliases.insert(alias.clone()) {
                        entries.push(ConfigAliasSource {
                            alias,
                            file: at.to_path_buf(),
                        });
                    }
                }
                ConfigDirective::Include(paths) => {
                    for arg in paths {
                        let expanded = expand_include_path(&arg, env);
                        for matched in expand_glob_paths(&expanded) {
                            visit(
                                &matched,
                                depth + 1,
                                env,
                                entries,
                                seen_aliases,
                                visited_files,
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    visit(
        file,
        0,
        env,
        &mut entries,
        &mut seen_aliases,
        &mut visited_files,
    )?;
    Ok(entries)
}

fn expand_ssh_path(raw: &str, env: &SshConfigEnv) -> PathBuf {
    if raw == "~" {
        return env.home.clone();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return env.home.join(rest);
    }
    if env.windows
        && let Some(rest) = raw.strip_prefix("~\\")
    {
        return env.home.join(rest);
    }
    PathBuf::from(raw)
}

pub(crate) fn split_ssh_file_list(raw: &str, env: &SshConfigEnv) -> Vec<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if chars[i] == '"' || chars[i] == '\'' {
            let quote = chars[i];
            i += 1;
            let mut value = String::new();
            while i < chars.len() && chars[i] != quote {
                value.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            if !value.is_empty() {
                tokens.push(value);
            }
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i] != ' ' && chars[i] != '\t' {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        let bytes = word.as_bytes();
        let starts_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'\\');
        let starts_path = word == "none"
            || word.starts_with("~/")
            || word.starts_with("~\\")
            || word.starts_with('/')
            || word.starts_with("\\\\")
            || starts_drive;
        if let Some(last) = tokens.last_mut()
            && !starts_path
        {
            last.push(' ');
            last.push_str(&word);
        } else {
            tokens.push(word);
        }
    }

    let mut out = Vec::new();
    for token in tokens {
        if token.is_empty() || token.eq_ignore_ascii_case("none") {
            continue;
        }
        let expanded = expand_ssh_path(&token, env);
        if !out.contains(&expanded) {
            out.push(expanded);
        }
    }
    out
}

/// Parses `ssh -G <alias>` stdout into resolved OpenSSH parameters.
pub(crate) fn parse_resolved_config(stdout: &str, env: &SshConfigEnv) -> Option<ResolvedSshConfig> {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut identity_files = Vec::new();
    let mut user_known_hosts_files = Vec::new();
    let mut global_known_hosts_files = Vec::new();

    for line in stdout.replace('\r', "").split('\n') {
        let Some(space) = line.find(' ') else {
            continue;
        };
        if space == 0 {
            continue;
        }
        let key = line[..space].to_ascii_lowercase();
        let val = line[space + 1..].trim();
        match key.as_str() {
            "identityfile" => {
                if !val.is_empty() && !val.eq_ignore_ascii_case("none") {
                    identity_files.push(expand_ssh_path(val, env));
                }
            }
            "userknownhostsfile" => {
                for p in split_ssh_file_list(val, env) {
                    if !user_known_hosts_files.contains(&p) {
                        user_known_hosts_files.push(p);
                    }
                }
            }
            "globalknownhostsfile" => {
                for p in split_ssh_file_list(val, env) {
                    if !global_known_hosts_files.contains(&p) {
                        global_known_hosts_files.push(p);
                    }
                }
            }
            _ => {
                fields.entry(key).or_insert_with(|| val.to_owned());
            }
        }
    }

    let hostname = fields.get("hostname")?.clone();
    let user = fields.get("user")?.clone();
    if hostname.is_empty() || user.is_empty() {
        return None;
    }
    let port: u16 = fields
        .get("port")
        .map_or("22", String::as_str)
        .parse()
        .ok()?;
    if port == 0 {
        return None;
    }
    let opt_non_none = |k: &str| {
        fields
            .get(k)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
            .cloned()
    };
    let proxy_jump = opt_non_none("proxyjump");
    let proxy_command = opt_non_none("proxycommand");
    let host_key_alias = opt_non_none("hostkeyalias");
    let identity_agent = opt_non_none("identityagent")
        .map(|raw| expand_ssh_path(&raw, env).to_string_lossy().into_owned());
    let hash_known_hosts = fields
        .get("hashknownhosts")
        .is_some_and(|v| v.eq_ignore_ascii_case("yes"));

    Some(ResolvedSshConfig {
        user,
        hostname,
        port,
        proxy_jump,
        proxy_command,
        host_key_alias,
        user_known_hosts_files,
        global_known_hosts_files,
        identity_files,
        identity_agent,
        hash_known_hosts,
    })
}

pub(crate) fn resolve_ssh_config_alias(
    alias: &str,
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
) -> Result<ResolvedSshConfig, ResolveFailure> {
    let mut args = custom_ssh_config_args(env);
    args.push("-G".to_owned());
    args.push("--".to_owned());
    args.push(alias.to_owned());

    let res = runner.run_buffered(
        "ssh",
        &args,
        RESOLVE_TIMEOUT_MS,
        RESOLVE_MAX_BUFFER,
        RESOLVE_MAX_BUFFER,
    );
    if res.spawn_error_code.as_deref() == Some("ENOENT") {
        return Err(ResolveFailure::Missing);
    }
    if res.spawn_error_code.is_some() || res.code != Some(0) || res.truncated || res.timed_out {
        return Err(ResolveFailure::Failed);
    }
    let stdout = String::from_utf8_lossy(&res.stdout);
    parse_resolved_config(&stdout, env).ok_or(ResolveFailure::Failed)
}

/// Discovers and resolves all concrete `Host` entries in the SSH config.
pub(crate) fn list_ssh_config_entries(
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
) -> Result<Vec<SshConfigEntry>, &'static str> {
    let sources = read_config_aliases_with_source(&env.config_file, env)?;
    let mut out = Vec::new();
    for source in sources {
        if out.len() >= MAX_SSH_CONFIG_HOSTS {
            break;
        }
        if !is_valid_ssh_alias(&source.alias) {
            continue;
        }
        match resolve_ssh_config_alias(&source.alias, env, runner) {
            Ok(resolved) => {
                let git_only = is_git_only_ssh_host(&resolved.hostname, &resolved.user);
                out.push(SshConfigEntry {
                    alias: source.alias,
                    config_file: source.file,
                    git_only,
                    resolved,
                });
            }
            Err(ResolveFailure::Missing) => return Err(REQUEST_FAILED),
            Err(ResolveFailure::Failed) => continue,
        }
    }
    Ok(out)
}

pub(crate) fn is_local_absolute_config_path(value: &str, windows: bool) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_CONFIG_FILE_CHARS
        || value.contains(['\0', '\r', '\n'])
    {
        return false;
    }
    if windows {
        let bytes = value.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
    } else {
        value.starts_with('/') && !value.starts_with("//")
    }
}

pub(crate) fn is_blocked_executable_path(file: &str, windows: bool) -> bool {
    let cleaned = if windows {
        file.trim_end().trim_end_matches('.')
    } else {
        file
    };
    let name = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned);
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    if dot == 0 {
        return false;
    }
    let ext = name[dot..].to_ascii_lowercase();
    if BLOCKED_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    if windows && WINDOWS_EXTRA_BLOCKED_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    false
}

fn normalize_comparable_path(path: &Path, windows: bool) -> String {
    let raw = path.to_string_lossy();
    let stripped = strip_verbatim_prefix(&raw, windows);
    if windows {
        stripped.replace('/', "\\").to_ascii_lowercase()
    } else {
        stripped
    }
}

fn strip_verbatim_prefix(raw: &str, windows: bool) -> String {
    if windows {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

fn resolve_safe_regular_config_file(path: &Path, windows: bool) -> Option<PathBuf> {
    let raw = path.to_str()?;
    if !is_local_absolute_config_path(raw, windows) || is_blocked_executable_path(raw, windows) {
        return None;
    }
    let real = fs::canonicalize(path).ok()?;
    let real_clean = PathBuf::from(strip_verbatim_prefix(&real.to_string_lossy(), windows));
    let real_str = real_clean.to_str()?;
    if !is_local_absolute_config_path(real_str, windows)
        || is_blocked_executable_path(real_str, windows)
    {
        return None;
    }
    let info = fs::metadata(&real_clean).ok()?;
    if !info.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !windows && (info.permissions().mode() & 0o111) != 0 {
            return None;
        }
    }
    Some(real_clean)
}

pub(crate) fn discover_trusted_ssh_config_set(env: &SshConfigEnv) -> TrustedSshConfigSet {
    let mut by_path = HashMap::new();
    let mut by_real = HashMap::new();

    let mut register = |candidate: &Path| {
        let key = normalize_comparable_path(candidate, env.windows);
        if by_path.contains_key(&key) {
            return;
        }
        let Some(real) = resolve_safe_regular_config_file(candidate, env.windows) else {
            return;
        };
        by_path.insert(key, candidate.to_path_buf());
        let real_key = normalize_comparable_path(&real, env.windows);
        by_real
            .entry(real_key)
            .or_insert_with(|| candidate.to_path_buf());
    };

    register(&env.config_file);
    if let Ok(entries) = read_config_aliases_with_source(&env.config_file, env) {
        for entry in entries {
            register(&entry.file);
        }
    }
    TrustedSshConfigSet { by_path, by_real }
}

pub(crate) fn verify_trusted_config_file(
    candidate: &str,
    env: &SshConfigEnv,
    preloaded: Option<&TrustedSshConfigSet>,
) -> Option<PathBuf> {
    let trimmed = candidate.trim();
    if !is_local_absolute_config_path(trimmed, env.windows)
        || is_blocked_executable_path(trimmed, env.windows)
    {
        return None;
    }
    let owned;
    let trusted = match preloaded {
        Some(t) => t,
        None => {
            owned = discover_trusted_ssh_config_set(env);
            &owned
        }
    };
    let path = Path::new(trimmed);
    let key = normalize_comparable_path(path, env.windows);
    if let Some(found) = trusted.by_path.get(&key) {
        return Some(found.clone());
    }
    let lmeta = fs::symlink_metadata(path).ok()?;
    if lmeta.file_type().is_symlink() {
        return None;
    }
    let real = resolve_safe_regular_config_file(path, env.windows)?;
    let real_key = normalize_comparable_path(&real, env.windows);
    trusted.by_real.get(&real_key).cloned()
}

pub(crate) fn config_file_for_server(
    server: &Map<String, Value>,
    env: &SshConfigEnv,
) -> Result<PathBuf, &'static str> {
    if let Some(stored) = server.get("configFile").and_then(Value::as_str) {
        return verify_trusted_config_file(stored, env, None).ok_or(OPERATION_RESTRICTED);
    }
    Ok(env.config_file.clone())
}

fn verified_openable_config_file(path: &Path, windows: bool) -> Result<PathBuf, &'static str> {
    let raw = path.to_str().ok_or(OPERATION_RESTRICTED)?;
    if !is_local_absolute_config_path(raw, windows) || is_blocked_executable_path(raw, windows) {
        return Err(OPERATION_RESTRICTED);
    }
    let original = fs::symlink_metadata(path).map_err(|_| OPERATION_RESTRICTED)?;
    if !is_regular_single_link_file(&original) {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(windows)]
    if super::vault::windows_path_nlink(path) != Some(1) {
        return Err(OPERATION_RESTRICTED);
    }

    let canonical = fs::canonicalize(path).map_err(|_| OPERATION_RESTRICTED)?;
    let file = PathBuf::from(strip_verbatim_prefix(&canonical.to_string_lossy(), windows));
    let file_str = file.to_str().ok_or(OPERATION_RESTRICTED)?;
    if !is_local_absolute_config_path(file_str, windows)
        || is_blocked_executable_path(file_str, windows)
    {
        return Err(OPERATION_RESTRICTED);
    }

    let handle = open_regular_readonly(&file).map_err(|_| OPERATION_RESTRICTED)?;
    let info = handle.metadata().map_err(|_| OPERATION_RESTRICTED)?;
    if !is_regular_single_link_file(&info) {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if super::vault::windows_handle_nlink(handle.as_raw_handle()) != Some(1) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if info.dev() != original.dev() || info.ino() != original.ino() {
            return Err(OPERATION_RESTRICTED);
        }
        if !windows && (info.permissions().mode() & 0o111) != 0 {
            return Err(OPERATION_RESTRICTED);
        }
    }

    // Inspect only the leading 4096-byte header for NUL bytes, then scrub buffer.
    let mut header = vec![0u8; 4096];
    let mut read_len = 0usize;
    let mut limited = handle.take(4096);
    while read_len < header.len() {
        match limited.read(&mut header[read_len..]) {
            Ok(0) => break,
            Ok(n) => read_len += n,
            Err(_) => {
                zero_bytes(&mut header);
                return Err(OPERATION_RESTRICTED);
            }
        }
    }
    let has_nul = header[..read_len].contains(&0);
    zero_bytes(&mut header);
    if has_nul {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(file)
}

/// Verifies and opens a server's SSH config file in a safe text editor (or reveals it).
pub(crate) fn open_verified_ssh_config(
    path: &Path,
    windows: bool,
    opener: &dyn ConfigOpener,
) -> Result<&'static str, &'static str> {
    let file = verified_openable_config_file(path, windows)?;
    if opener.edit(&file) {
        return Ok("opened");
    }
    // Re-open and revalidate the exact same file before revealing it in the file manager.
    let rechecked = verified_openable_config_file(path, windows).map_err(|_| REQUEST_FAILED)?;
    if rechecked == file && opener.reveal(&file) {
        return Ok("revealed");
    }
    Err(REQUEST_FAILED)
}
