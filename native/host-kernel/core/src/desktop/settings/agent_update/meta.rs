//! Static harness install/registry metadata, process-free PATH tool checks,
//! and bounded read-only `state/acp-registry.json` loading.

use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde_json::Value;

use crate::desktop::agents::catalog::{HarnessSpec, LaunchKind};

use super::super::persist::REQUEST_FAILED;
use super::super::{is_regular_single_link_file, is_symlink_or_reparse};

const STATE_DIR_NAME: &str = "state";
const REGISTRY_FILE_NAME: &str = "acp-registry.json";
const MAX_REGISTRY_FILE_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];

#[derive(Clone, Copy, Debug)]
pub(super) struct HarnessUpdateMeta {
    pub(super) registry_id: &'static str,
    pub(super) from_vendor: bool,
    pub(super) has_archive: bool,
    pub(super) npm: Option<&'static str>,
    pub(super) npm_unsupported_on_windows: bool,
    pub(super) brew: bool,
    pub(super) winget: bool,
    pub(super) requires_node: Option<&'static str>,
    pub(super) requires_uv: Option<&'static str>,
}

const DEFAULT_META: HarnessUpdateMeta = HarnessUpdateMeta {
    registry_id: "",
    from_vendor: false,
    has_archive: false,
    npm: None,
    npm_unsupported_on_windows: false,
    brew: false,
    winget: false,
    requires_node: None,
    requires_uv: None,
};

pub(super) fn update_meta(harness_id: &str) -> HarnessUpdateMeta {
    match harness_id {
        "claude-code" => HarnessUpdateMeta {
            registry_id: "claude-acp",
            from_vendor: true,
            npm: Some("@anthropic-ai/claude-code"),
            npm_unsupported_on_windows: true,
            brew: true,
            winget: true,
            ..DEFAULT_META
        },
        "codex" => HarnessUpdateMeta {
            registry_id: "codex-acp",
            npm: Some("@openai/codex"),
            brew: true,
            ..DEFAULT_META
        },
        "opencode" => HarnessUpdateMeta {
            registry_id: "opencode",
            npm: Some("@opencode/cli"),
            brew: true,
            ..DEFAULT_META
        },
        "pi" => HarnessUpdateMeta {
            registry_id: "pi-acp",
            npm: Some("@earendil-works/pi-coding-agent"),
            ..DEFAULT_META
        },
        "deepseek" => HarnessUpdateMeta {
            registry_id: "deepseek",
            from_vendor: true,
            requires_node: Some("24.22.3"),
            ..DEFAULT_META
        },
        "auggie" => HarnessUpdateMeta {
            registry_id: "auggie",
            npm: Some("@augmentcode/auggie"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "codebuddy" => HarnessUpdateMeta {
            registry_id: "codebuddy-code",
            npm: Some("@tencent-ai/codebuddy-code"),
            brew: true,
            ..DEFAULT_META
        },
        "deepagents" => HarnessUpdateMeta {
            registry_id: "deepagents",
            ..DEFAULT_META
        },
        "dimcode" => HarnessUpdateMeta {
            registry_id: "dimcode",
            ..DEFAULT_META
        },
        "dirac" => HarnessUpdateMeta {
            registry_id: "dirac",
            npm: Some("dirac-cli"),
            requires_node: Some("22.13"),
            ..DEFAULT_META
        },
        "glm" => HarnessUpdateMeta {
            registry_id: "glm",
            requires_node: Some("20.19"),
            ..DEFAULT_META
        },
        "nova" => HarnessUpdateMeta {
            registry_id: "nova",
            npm: Some("@compass-ai/nova"),
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "qoder" => HarnessUpdateMeta {
            registry_id: "qoder",
            npm: Some("@qoder-ai/qodercli"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "qoder-cn" => HarnessUpdateMeta {
            registry_id: "qoder-cn",
            from_vendor: true,
            npm: Some("@qodercn-ai/qoderclicn"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "sigit" => HarnessUpdateMeta {
            registry_id: "sigit",
            ..DEFAULT_META
        },
        "autohand" => HarnessUpdateMeta {
            registry_id: "autohand",
            has_archive: true,
            npm: Some("autohand-cli"),
            brew: true,
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "antigravity" => HarnessUpdateMeta {
            registry_id: "antigravity-acp",
            ..DEFAULT_META
        },
        "gemini" => HarnessUpdateMeta {
            registry_id: "gemini",
            npm: Some("@google/gemini-cli"),
            brew: true,
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "copilot" => HarnessUpdateMeta {
            registry_id: "github-copilot-cli",
            npm: Some("@github/copilot"),
            brew: true,
            winget: true,
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "qwen" => HarnessUpdateMeta {
            registry_id: "qwen-code",
            npm: Some("@qwen-code/qwen-code"),
            brew: true,
            ..DEFAULT_META
        },
        "grok" => HarnessUpdateMeta {
            registry_id: "grok",
            npm: Some("@xai-official/grok"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "cline" => HarnessUpdateMeta {
            registry_id: "cline",
            npm: Some("cline"),
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "droid" => HarnessUpdateMeta {
            registry_id: "droid",
            npm: Some("droid"),
            brew: true,
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "bob" => HarnessUpdateMeta {
            registry_id: "bob",
            npm: Some("@ibm/bob"),
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "minimax" => HarnessUpdateMeta {
            registry_id: "minimax",
            npm: Some("@minimax-ai/code-acp"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "cursor" => HarnessUpdateMeta {
            registry_id: "cursor",
            has_archive: true,
            ..DEFAULT_META
        },
        "kimi" => HarnessUpdateMeta {
            registry_id: "kimi",
            npm: Some("@moonshot-ai/kimi-code"),
            requires_node: Some("20"),
            ..DEFAULT_META
        },
        "amp" => HarnessUpdateMeta {
            registry_id: "amp-acp",
            has_archive: true,
            ..DEFAULT_META
        },
        "goose" => HarnessUpdateMeta {
            registry_id: "goose",
            has_archive: true,
            ..DEFAULT_META
        },
        "kilo" => HarnessUpdateMeta {
            registry_id: "kilo",
            has_archive: true,
            npm: Some("@kilocode/cli"),
            brew: true,
            ..DEFAULT_META
        },
        "omp" => HarnessUpdateMeta {
            registry_id: "omp",
            brew: true,
            ..DEFAULT_META
        },
        "hermes" => HarnessUpdateMeta {
            registry_id: "hermes",
            ..DEFAULT_META
        },
        "muse" => HarnessUpdateMeta {
            registry_id: "muse",
            has_archive: true,
            ..DEFAULT_META
        },
        "codewhale" => HarnessUpdateMeta {
            registry_id: "codewhale",
            npm: Some("codewhale"),
            winget: true,
            ..DEFAULT_META
        },
        "kimchi" => HarnessUpdateMeta {
            registry_id: "kimchi",
            has_archive: true,
            ..DEFAULT_META
        },
        "devin" => HarnessUpdateMeta {
            registry_id: "devin",
            has_archive: true,
            ..DEFAULT_META
        },
        "cortex-code" => HarnessUpdateMeta {
            registry_id: "cortex-code",
            has_archive: true,
            ..DEFAULT_META
        },
        "corust-agent" => HarnessUpdateMeta {
            registry_id: "corust-agent",
            has_archive: true,
            ..DEFAULT_META
        },
        "crow-cli" => HarnessUpdateMeta {
            registry_id: "crow-cli",
            has_archive: true,
            ..DEFAULT_META
        },
        "junie" => HarnessUpdateMeta {
            registry_id: "junie",
            has_archive: true,
            ..DEFAULT_META
        },
        "mistral-vibe" => HarnessUpdateMeta {
            registry_id: "mistral-vibe",
            has_archive: true,
            ..DEFAULT_META
        },
        "poolside" => HarnessUpdateMeta {
            registry_id: "poolside",
            has_archive: true,
            ..DEFAULT_META
        },
        "stakpak" => HarnessUpdateMeta {
            registry_id: "stakpak",
            has_archive: true,
            ..DEFAULT_META
        },
        "vtcode" => HarnessUpdateMeta {
            registry_id: "vtcode",
            has_archive: true,
            ..DEFAULT_META
        },
        "fast-agent" => HarnessUpdateMeta {
            registry_id: "fast-agent",
            requires_uv: Some("0.12.0"),
            ..DEFAULT_META
        },
        "minion" => HarnessUpdateMeta {
            registry_id: "minion",
            ..DEFAULT_META
        },
        "zcode" => HarnessUpdateMeta {
            registry_id: "zcode",
            ..DEFAULT_META
        },
        "kiro" => HarnessUpdateMeta {
            registry_id: "kiro",
            has_archive: true,
            ..DEFAULT_META
        },
        "trae" => HarnessUpdateMeta {
            registry_id: "trae",
            ..DEFAULT_META
        },
        "deveco" => HarnessUpdateMeta {
            registry_id: "deveco",
            npm: Some("@deveco/deveco-code"),
            requires_node: Some("22"),
            ..DEFAULT_META
        },
        "doubao" => HarnessUpdateMeta {
            registry_id: "doubao",
            npm: Some("@bytedance/doubao-cli"),
            requires_node: Some("18"),
            ..DEFAULT_META
        },
        "gitlab-duo" => HarnessUpdateMeta {
            registry_id: "gitlab-duo",
            has_archive: true,
            ..DEFAULT_META
        },
        _ => DEFAULT_META,
    }
}

pub(super) fn follows_registry(spec: &HarnessSpec, meta: &HarnessUpdateMeta) -> bool {
    match spec.launch {
        LaunchKind::Uvx { .. } => true,
        LaunchKind::Package { .. } => !meta.from_vendor,
        LaunchKind::Binary { .. } => meta.has_archive && !meta.from_vendor,
    }
}

#[derive(Clone, Debug)]
pub(super) struct ToolEnv {
    pub(super) is_windows: bool,
    pub(super) arch: String,
    pub(super) node: bool,
    pub(super) npm: bool,
    pub(super) uvx: bool,
    pub(super) brew: bool,
    pub(super) winget: bool,
}

impl ToolEnv {
    /// Checks PATH using filesystem metadata only without spawning child processes.
    pub(super) fn from_process() -> Self {
        let is_windows = cfg!(windows);
        let arch = env::consts::ARCH.to_owned();
        let path_val = env::var("PATH").unwrap_or_default();
        let dirs = parse_path_entries(&path_val, is_windows);
        let exts = normalize_path_exts(env::var("PATHEXT").ok().as_deref(), is_windows);

        let has = |cmd: &str| find_on_path(&dirs, &exts, cmd, is_windows);
        Self {
            is_windows,
            arch,
            node: has("node"),
            npm: has("npm"),
            uvx: has("uvx"),
            brew: !is_windows && has("brew"),
            winget: is_windows && has("winget"),
        }
    }
}

fn parse_path_entries(raw: &str, is_windows: bool) -> Vec<String> {
    let sep = if is_windows { ';' } else { ':' };
    raw.split(sep)
        .map(|entry| entry.trim().trim_matches('"'))
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn normalize_path_exts(raw: Option<&str>, is_windows: bool) -> Vec<String> {
    if !is_windows {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(val) = raw {
        for part in val.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = if trimmed.starts_with('.') {
                trimmed.to_ascii_uppercase()
            } else {
                format!(".{}", trimmed.to_ascii_uppercase())
            };
            if !out.contains(&normalized) {
                out.push(normalized);
            }
        }
    }
    if out.is_empty() {
        out.extend(DEFAULT_PATHEXT.iter().map(|s| (*s).to_owned()));
    }
    out
}

fn find_on_path(dirs: &[String], exts: &[String], cmd: &str, is_windows: bool) -> bool {
    let candidates: Vec<String> = if is_windows {
        exts.iter().map(|ext| format!("{cmd}{ext}")).collect()
    } else {
        vec![cmd.to_owned()]
    };
    for dir in dirs {
        let base = Path::new(dir);
        if !base.is_absolute() {
            continue;
        }
        for name in &candidates {
            let candidate = base.join(name);
            if is_executable_file(&candidate) {
                return true;
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o111) == 0 {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RegistryReleaseKind {
    Archive { has_sha256: bool },
    Package,
    Uvx,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CachedRegistryRelease {
    pub(super) kind: RegistryReleaseKind,
    pub(super) version: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct RegistryCache {
    pub(super) read_at: Option<i64>,
    agents: HashMap<String, Value>,
}

impl RegistryCache {
    pub(super) fn release_for(
        &self,
        spec: &HarnessSpec,
        meta: &HarnessUpdateMeta,
        is_windows: bool,
        arch: &str,
    ) -> Option<CachedRegistryRelease> {
        if meta.registry_id.is_empty() {
            return None;
        }
        let agent = self.agents.get(meta.registry_id)?.as_object()?;
        let version = agent.get("version")?.as_str()?;
        if !is_stable_semver(version) {
            return None;
        }
        let dist = agent.get("distribution").and_then(Value::as_object)?;
        match spec.launch {
            LaunchKind::Uvx { package } => {
                let raw_pkg = dist.get("uvx")?.as_object()?.get("package")?.as_str()?;
                let (name, pinned) = split_uvx_package(raw_pkg)?;
                if normalize_pypi(name) != normalize_pypi(package) {
                    return None;
                }
                let chosen = pinned.unwrap_or(version);
                is_stable_semver(chosen).then(|| CachedRegistryRelease {
                    kind: RegistryReleaseKind::Uvx,
                    version: chosen.to_owned(),
                })
            }
            LaunchKind::Package { package, .. } => {
                let raw_pkg = dist.get("npx")?.as_object()?.get("package")?.as_str()?;
                let (name, pinned) = split_npm_package(raw_pkg)?;
                if name != package {
                    return None;
                }
                let chosen = pinned.unwrap_or(version);
                is_stable_semver(chosen).then(|| CachedRegistryRelease {
                    kind: RegistryReleaseKind::Package,
                    version: chosen.to_owned(),
                })
            }
            LaunchKind::Binary { .. } => {
                let key = archive_key(is_windows, arch)?;
                let target = dist.get("binary")?.as_object()?.get(key)?.as_object()?;
                let url = target.get("archive")?.as_str()?;
                if !url.starts_with("https://") {
                    return None;
                }
                let cmd = target.get("cmd")?.as_str()?;
                if cmd.is_empty() {
                    return None;
                }
                if let Some(args) = target.get("args")
                    && !args
                        .as_array()
                        .is_some_and(|a| a.iter().all(Value::is_string))
                {
                    return None;
                }
                let has_sha256 = match target.get("sha256") {
                    Some(Value::String(hash)) => is_sha256_hex(hash),
                    None => false,
                    Some(_) => return None,
                };
                Some(CachedRegistryRelease {
                    kind: RegistryReleaseKind::Archive { has_sha256 },
                    version: version.to_owned(),
                })
            }
        }
    }
}

pub(super) fn load_registry_cache(profile: &Path) -> Result<RegistryCache, &'static str> {
    let state_dir = profile.join(STATE_DIR_NAME);
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(RegistryCache::default()),
        Err(_) => return Err(REQUEST_FAILED),
    }

    let path = state_dir.join(REGISTRY_FILE_NAME);
    let lmeta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(RegistryCache::default()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err("operation_restricted");
    }
    if lmeta.len() > MAX_REGISTRY_FILE_BYTES {
        return Ok(RegistryCache::default());
    }
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(RegistryCache::default()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err("operation_restricted");
    }
    if fmeta.len() > MAX_REGISTRY_FILE_BYTES {
        return Ok(RegistryCache::default());
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_REGISTRY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_REGISTRY_FILE_BYTES {
        return Ok(RegistryCache::default());
    }

    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(RegistryCache::default());
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(RegistryCache::default());
    };
    let Some(obj) = root.as_object() else {
        return Ok(RegistryCache::default());
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Ok(RegistryCache::default());
    }
    let read_at = obj
        .get("readAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.trunc() as i64);
    let Some(list) = obj.get("agents").and_then(Value::as_array) else {
        return Ok(RegistryCache::default());
    };
    let mut agents = HashMap::with_capacity(list.len());
    for item in list {
        if let Some(id) = item
            .as_object()
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
        {
            agents.insert(id.to_owned(), item.clone());
        }
    }
    Ok(RegistryCache { read_at, agents })
}

fn archive_key(is_windows: bool, arch: &str) -> Option<&'static str> {
    let norm_arch = match arch {
        "x86_64" | "x64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => return None,
    };
    if is_windows {
        Some(if norm_arch == "x86_64" {
            "windows-x86_64"
        } else {
            "windows-aarch64"
        })
    } else if cfg!(target_os = "macos") {
        Some(if norm_arch == "x86_64" {
            "darwin-x86_64"
        } else {
            "darwin-aarch64"
        })
    } else {
        Some(if norm_arch == "x86_64" {
            "linux-x86_64"
        } else {
            "linux-aarch64"
        })
    }
}

fn is_stable_semver(value: &str) -> bool {
    let mut parts = value.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [a, b, c]
        .iter()
        .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|ch| ch.is_ascii_digit()))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_pypi(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        }
    }
    out
}

fn split_uvx_package(raw: &str) -> Option<(&str, Option<&str>)> {
    if let Some((name, ver)) = raw.split_once("==") {
        if name.is_empty() || ver.is_empty() {
            return None;
        }
        return Some((name, Some(ver)));
    }
    if let Some((name, ver)) = raw.split_once('@') {
        if name.is_empty() || ver.is_empty() {
            return None;
        }
        return Some((name, Some(ver)));
    }
    (!raw.is_empty()).then_some((raw, None))
}

fn split_npm_package(raw: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = raw.strip_prefix('@') {
        let slash = rest.find('/')?;
        let after_slash = 1 + slash + 1;
        if let Some(rel_at) = raw[after_slash..].find('@') {
            let at = after_slash + rel_at;
            let ver = &raw[at + 1..];
            if ver.is_empty() {
                return None;
            }
            return Some((&raw[..at], Some(ver)));
        }
        return Some((raw, None));
    }
    if let Some((name, ver)) = raw.split_once('@') {
        if name.is_empty() || ver.is_empty() {
            return None;
        }
        return Some((name, Some(ver)));
    }
    (!raw.is_empty()).then_some((raw, None))
}
