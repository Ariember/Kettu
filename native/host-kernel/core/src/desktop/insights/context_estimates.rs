//! Local context definition token estimates (`skills` and `mcpServers`) for
//! `sessions.contextEstimates`, matching `src/agent-host/codex/context.ts`
//! and `src/agent-host/acp/agy-context.ts`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::desktop::agents::catalog::harness_of;
use crate::desktop::runtime::mcp;

use super::project::project_context_estimates;
use super::store::SessionRecord;

const UTF8_BYTES_PER_TOKEN: usize = 4;
const SKILL_FRONTMATTER_BYTES: u64 = 16 * 1024;
const MAX_SKILL_DIRS: usize = 256;

fn estimated_tokens(bytes: usize) -> u64 {
    bytes.div_ceil(UTF8_BYTES_PER_TOKEN) as u64
}

fn process_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut full = drive;
            full.push(path);
            return Some(PathBuf::from(full));
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn parse_skill_frontmatter(raw: &str) -> (Option<String>, Option<String>) {
    let normalized = raw.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return (None, None);
    };
    let Some(end) = rest.find("\n---") else {
        return (None, None);
    };
    let header = &rest[..end];
    let mut name = None;
    let mut description = None;
    for line in header.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("name:") {
            let cleaned = v.trim().trim_matches(['"', '\'']).trim();
            if !cleaned.is_empty() {
                name = Some(cleaned.to_owned());
            }
        } else if let Some(v) = trimmed.strip_prefix("description:") {
            let cleaned = v.trim().trim_matches(['"', '\'']).trim();
            if !cleaned.is_empty() {
                description = Some(cleaned.to_owned());
            }
        }
    }
    (name, description)
}

fn scan_skills_root(root: &Path, seen: &mut HashSet<String>, out: &mut Vec<(String, Option<u64>)>) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten().take(MAX_SKILL_DIRS) {
        let skill_dir = entry.path();
        if !skill_dir.is_dir() {
            continue;
        }
        let skill_file = skill_dir.join("SKILL.md");
        let Ok(meta) = fs::symlink_metadata(&skill_file) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(file) = File::open(&skill_file) else {
            continue;
        };
        let mut buf = String::new();
        if file
            .take(SKILL_FRONTMATTER_BYTES)
            .read_to_string(&mut buf)
            .is_err()
        {
            continue;
        }
        let fallback_name = entry.file_name().to_string_lossy().into_owned();
        let (parsed_name, parsed_desc) = parse_skill_frontmatter(&buf);
        let name = parsed_name.unwrap_or(fallback_name);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        let desc = parsed_desc.unwrap_or_default();
        let line = format!("- {name}: {desc} (file: {})\n", skill_file.display());
        out.push((name, Some(estimated_tokens(line.len()))));
    }
}

fn sort_estimates(items: &mut [(String, Option<u64>)]) {
    items.sort_by(|a, b| {
        let ka = a.1.map_or(-1i128, i128::from);
        let kb = b.1.map_or(-1i128, i128::from);
        kb.cmp(&ka).then_with(|| a.0.cmp(&b.0))
    });
}

/// Computes local context definition estimates matching upstream `sessions.contextEstimates`:
/// returns `None` when the session is not live or its harness does not support context
/// estimates (`codex` and `antigravity`). Never spawns external processes or invents fake
/// tool token counts for unprobed stdio MCP servers.
pub(crate) fn estimate_context(
    profile: &Path,
    raw_settings: &Value,
    record: Option<&SessionRecord>,
    is_live: bool,
) -> Option<Value> {
    if !is_live {
        return None;
    }
    let rec = record?;
    let harness = harness_of(&rec.agent_id);
    if !matches!(harness, "codex" | "antigravity") {
        return None;
    }

    let cwd = Path::new(rec.work_dir());
    let mut skill_roots = Vec::new();
    if cwd.is_absolute() {
        skill_roots.push(cwd.join(".agents").join("skills"));
        if harness == "codex" {
            skill_roots.push(cwd.join(".codex").join("skills"));
        } else {
            skill_roots.push(cwd.join(".gemini").join("skills"));
        }
    }
    if let Some(cfg) = rec.config_dir.as_deref() {
        skill_roots.push(PathBuf::from(cfg).join("skills"));
    } else if let Some(home) = process_home() {
        if harness == "codex" {
            let codex_home = std::env::var("CODEX_HOME")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"));
            skill_roots.push(codex_home.join("skills"));
        } else {
            skill_roots.push(home.join(".gemini").join("skills"));
            skill_roots.push(home.join(".gemini").join("config").join("skills"));
        }
    }

    let mut seen_skills = HashSet::new();
    let mut skills = Vec::new();
    for root in &skill_roots {
        scan_skills_root(root, &mut seen_skills, &mut skills);
    }
    sort_estimates(&mut skills);

    let mcp_servers = if cwd.is_absolute() {
        mcp::servers(profile, raw_settings, &rec.agent_id, cwd)
            .ok()
            .map(|list| {
                let mut seen = HashSet::new();
                let mut out: Vec<(String, Option<u64>)> = Vec::new();
                for server in list {
                    if let Some(name) = server
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && seen.insert(name.to_owned())
                    {
                        // Stdio MCP servers are never spawned during estimation; tokens stay null.
                        out.push((name.to_owned(), None));
                    }
                }
                sort_estimates(&mut out);
                out
            })
    } else {
        None
    };

    Some(project_context_estimates(
        Some(&skills),
        mcp_servers.as_deref(),
    ))
}
