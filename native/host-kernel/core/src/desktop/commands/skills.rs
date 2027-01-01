//! Read-only project-own and user/marketplace skill discovery for locally
//! prepared sessions.
//!
//! Mirrors `src/agent-host/project-skills.ts`, `src/agent-host/marketplace/frontmatter.ts`,
//! `src/agent-host/marketplace/skills.ts`, `src/agent-host/marketplace/skill-tools.ts`,
//! `src/shared/bot-tools.ts`, and `src/shared/mcp-insight.ts`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::harness_of;

use super::cache::HOST_IS_WINDOWS;
use super::wire::{
    MAX_DESC_CHARS, SlashCommand, has_forbidden_control, is_regular_single_link_file,
    normalize_single_line, parse_command_name, path_key, probe_rel_entry,
};

const SKILL_FILE: &str = "SKILL.md";
const MAX_PROJECT_SKILLS: usize = 200;
const MAX_PROJECT_DEPTH: usize = 6;
const MAX_PROJECT_FOLDERS: usize = 1_000;
const SKILL_HEAD_BYTES: u64 = 64 * 1024;
const PROJECT_NAME_CHARS: usize = 128;
const PROJECT_DESC_CHARS: usize = 1024;

/// Project-relative skill roots recognized by each harness.
fn project_skill_roots(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude-code" => &[".claude/skills"],
        "codex" => &[".codex/skills", ".agents/skills"],
        "opencode" => &[
            ".opencode/skills",
            ".opencode/skill",
            ".claude/skills",
            ".agents/skills",
        ],
        "kilo" => &[
            ".kilo/skills",
            ".kilo/skill",
            ".claude/skills",
            ".agents/skills",
        ],
        "pi" => &[".pi/skills"],
        "deepseek" => &[".dsh/skills", ".agents/skills"],
        "gemini" => &[".gemini/skills", ".agents/skills"],
        "antigravity" => &[".agent/skills", ".agents/skills"],
        "deveco" => &[".deveco/skills"],
        "gitlab-duo" => &[".gitlab/duo/skills"],
        _ => &[],
    }
}

/// Matches `skillRoute(agentId)` in `src/agent-host/marketplace/skill-tools.ts`.
fn uses_skill_folders(harness: &str) -> bool {
    matches!(harness, "claude-code" | "codex" | "opencode" | "pi")
}

/// Scans project-own skills strictly inside an already-authorized `project_root`
/// for `agent_id`'s harness, matching `projectOwnSkills` containment rules.
pub(crate) fn load_project_skills(project_root: &Path, agent_id: &str) -> Vec<SlashCommand> {
    let harness = harness_of(agent_id);
    let roots = project_skill_roots(harness);
    if roots.is_empty() {
        return Vec::new();
    }

    let Ok(real_root) = fs::canonicalize(project_root) else {
        return Vec::new();
    };
    if !real_root.is_dir() {
        return Vec::new();
    }

    // A project that is the user's home directory brings no project-own skills,
    // matching `projectOwnSkills` in `src/agent-host/project-skills.ts`.
    if let Some(home) = current_home_dir() {
        let real_home = fs::canonicalize(&home).unwrap_or(home);
        let same_home = match (
            path_key(&real_home, HOST_IS_WINDOWS),
            path_key(&real_root, HOST_IS_WINDOWS),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => real_home == real_root,
        };
        if same_home {
            return Vec::new();
        }
    }

    let mut queue: VecDeque<(PathBuf, usize)> = roots
        .iter()
        .map(|rel| {
            let mut folder = project_root.to_path_buf();
            for part in rel.split('/') {
                folder.push(part);
            }
            (folder, 0usize)
        })
        .collect();

    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut found: Vec<(String, SlashCommand)> = Vec::new();

    while let Some((folder, depth)) = queue.pop_front() {
        if found.len() >= MAX_PROJECT_SKILLS || seen_dirs.len() >= MAX_PROJECT_FOLDERS {
            break;
        }
        let Some(real_dir) = inside_root(&folder, &real_root) else {
            continue;
        };
        if !seen_dirs.insert(real_dir) {
            continue;
        }

        let Ok(read_dir) = fs::read_dir(&folder) else {
            continue;
        };
        let mut child_names: Vec<String> = Vec::new();
        let mut has_skill_file = false;
        for entry in read_dir.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name == SKILL_FILE {
                has_skill_file = true;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() || ft.is_symlink() {
                child_names.push(name);
            }
        }

        if depth > 0 && has_skill_file {
            let skill_path = folder.join(SKILL_FILE);
            let Some(real_file) = inside_root(&skill_path, &real_root) else {
                continue;
            };
            let Some(text) = read_skill_head(&real_file) else {
                continue;
            };
            let fields = parse_skill_frontmatter(&text);
            if fields
                .get("user-invocable")
                .is_some_and(|v| is_false_flag(v))
            {
                continue;
            }
            let fallback_name = folder
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let raw_name = fields
                .get("name")
                .map(|s| sanitize_skill_line(s, PROJECT_NAME_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| sanitize_skill_line(fallback_name, PROJECT_NAME_CHARS));
            if raw_name.is_empty() {
                continue;
            }
            let command_name = format_harness_skill_name(harness, &raw_name);
            let Some(safe_name) = parse_command_name(&command_name) else {
                continue;
            };
            let description = fields
                .get("description")
                .map(|s| sanitize_skill_line(s, PROJECT_DESC_CHARS))
                .map(|s| normalize_single_line(&s, MAX_DESC_CHARS))
                .unwrap_or_default();
            let rel_folder = folder
                .strip_prefix(project_root)
                .ok()
                .map(posix_rel_path)
                .unwrap_or_else(|| safe_name.clone());
            found.push((
                rel_folder,
                SlashCommand {
                    name: safe_name,
                    description,
                    input_hint: None,
                    is_skill: true,
                },
            ));
            continue;
        }

        if depth >= MAX_PROJECT_DEPTH {
            continue;
        }
        child_names.sort();
        for name in child_names {
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            queue.push_back((folder.join(name), depth + 1));
        }
    }

    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut seen_names = HashSet::new();
    let mut out = Vec::with_capacity(found.len());
    for (_, cmd) in found {
        if seen_names.insert(cmd.name.clone()) {
            out.push(cmd);
        }
    }
    out
}

/// Loads enabled, on-disk Marketplace/user skills from `raw["marketplace"]["skills"]`
/// (or top-level `raw["skills"]`) that apply to `(agent_id, tool_project)`, matching
/// `carriesTool` and `servedInProject`.
pub(crate) fn load_marketplace_skills(
    profile: &Path,
    raw: &Value,
    agent_id: &str,
    tool_project: Option<&str>,
) -> Result<Vec<SlashCommand>, &'static str> {
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let root = raw.as_object().ok_or("request_failed")?;
    let harness = harness_of(agent_id);

    // Tool-route agents receive Kettu skills through Kettu's MCP server; when Kettu
    // is turned off for this agent, `toolSkills` returns null.
    if !uses_skill_folders(harness)
        && let Some(mcp_val) = root.get("mcp")
        && !mcp_val.is_null()
    {
        let mcp = mcp_val.as_object().ok_or("request_failed")?;
        if let Some(kettu_val) = mcp.get("kettu")
            && !kettu_val.is_null()
        {
            let kettu = kettu_val.as_object().ok_or("request_failed")?;
            if let Some(off_val) = kettu.get("off")
                && !off_val.is_null()
            {
                let off = off_val.as_array().ok_or("request_failed")?;
                for item in off {
                    let Some(id) = item.as_str() else {
                        return Err("request_failed");
                    };
                    if id == agent_id {
                        return Ok(Vec::new());
                    }
                }
            }
        }
    }

    let skills_val = match root.get("marketplace") {
        Some(mp_val) if !mp_val.is_null() => {
            let mp = mp_val.as_object().ok_or("request_failed")?;
            mp.get("skills").or_else(|| root.get("skills"))
        }
        _ => root.get("skills"),
    };
    let Some(skills_val) = skills_val else {
        return Ok(Vec::new());
    };
    if skills_val.is_null() {
        return Ok(Vec::new());
    }
    let skills = skills_val.as_array().ok_or("request_failed")?;
    if skills.is_empty() {
        return Ok(Vec::new());
    }

    let Some((_, skills_dir_meta)) = probe_rel_entry(profile, &["marketplace", "skills"])? else {
        return Ok(Vec::new());
    };
    if !skills_dir_meta.is_dir() {
        return Err("request_failed");
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in skills {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| is_valid_skill_name(s))
        else {
            continue;
        };
        let Some(source) = obj.get("source").and_then(Value::as_str) else {
            continue;
        };
        // Only recognized non-plugin skill sources are exposed.
        if !matches!(source, "catalog" | "github" | "local" | "kettu") {
            continue;
        }
        if obj.get("on").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        if !agent_included(obj.get("agents"), agent_id) {
            continue;
        }
        if !served_in_project(obj.get("projects"), tool_project) {
            continue;
        }

        let copy = match obj.get("copy") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if is_valid_skill_copy(s) => Some(s.as_str()),
            _ => continue,
        };
        let folder = kept_folder(id, copy);

        let Some((_, file_meta)) = probe_rel_entry(
            profile,
            &["marketplace", "skills", &folder, name, SKILL_FILE],
        )?
        else {
            continue;
        };
        if !is_regular_single_link_file(&file_meta) {
            return Err("operation_restricted");
        }

        let command_name = format_harness_skill_name(harness, name);
        let Some(safe_name) = parse_command_name(&command_name) else {
            continue;
        };
        if !seen.insert(safe_name.clone()) {
            continue;
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !has_forbidden_control(s))
            .map(|s| normalize_single_line(s, MAX_DESC_CHARS))
            .unwrap_or_default();

        out.push(SlashCommand {
            name: safe_name,
            description,
            input_hint: None,
            is_skill: true,
        });
    }

    Ok(out)
}

fn format_harness_skill_name(harness: &str, name: &str) -> String {
    if harness == "codex" && !name.starts_with('$') {
        format!("${name}")
    } else {
        name.to_owned()
    }
}

fn agent_included(agents: Option<&Value>, agent_id: &str) -> bool {
    match agents {
        Some(Value::String(s)) => s == "all",
        Some(Value::Array(list)) => list.iter().any(|item| item.as_str() == Some(agent_id)),
        _ => false,
    }
}

fn served_in_project(projects: Option<&Value>, tool_project: Option<&str>) -> bool {
    let Some(val) = projects else {
        return true;
    };
    if val.is_null() {
        return true;
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    let Some(mode) = obj.get("mode").and_then(Value::as_str) else {
        return false;
    };
    let Some(paths) = obj.get("paths").and_then(Value::as_array) else {
        return false;
    };

    let listed = match tool_project {
        None => false,
        Some(project) => {
            let target_key = path_key(Path::new(project), HOST_IS_WINDOWS);
            paths.iter().any(|p| {
                let Some(entry) = p.as_str() else {
                    return false;
                };
                if entry == project {
                    return true;
                }
                match (&target_key, path_key(Path::new(entry), HOST_IS_WINDOWS)) {
                    (Some(a), Some(b)) => a == &b,
                    _ => false,
                }
            })
        }
    };

    match mode {
        "only" => listed,
        "except" => !listed,
        _ => false,
    }
}

/// Matches `SKILL_NAME = /^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$/`.
fn is_valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.len() {
        0 => false,
        1 => bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit(),
        2..=64 => {
            (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
                && (bytes[bytes.len() - 1].is_ascii_lowercase()
                    || bytes[bytes.len() - 1].is_ascii_digit())
                && bytes[1..bytes.len() - 1]
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        }
        _ => false,
    }
}

fn is_valid_skill_copy(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Exact match for `keptFolder(skill)` in `src/agent-host/marketplace/skills.ts`.
fn kept_folder(id: &str, copy: Option<&str>) -> String {
    let lower = id.to_ascii_lowercase();
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let clipped = &trimmed[..trimmed.len().min(48)];
    let digest = Sha256::digest(id.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    let folder = format!("{clipped}-{hex}");
    match copy {
        Some(suffix) => format!("{folder}-{suffix}"),
        None => folder,
    }
}

fn current_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn inside_root(target: &Path, real_root: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(target).ok()?;
    if real == real_root || !real.starts_with(real_root) {
        return None;
    }
    Some(real)
}

fn read_skill_head(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity(meta.len().min(SKILL_HEAD_BYTES) as usize);
    file.take(SKILL_HEAD_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn is_false_flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no" | "off"
    )
}

fn sanitize_skill_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_ws = false;
    for ch in text.chars() {
        if is_bidi_control(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    let trimmed = out.trim();
    trimmed.chars().take(max_chars).collect()
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch as u32,
        0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

fn posix_rel_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Top-level scalar YAML frontmatter parser matching `frontmatter()` in
/// `src/agent-host/marketplace/frontmatter.ts`.
fn parse_skill_frontmatter(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = stripped
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return out;
    }
    let Some(end) = lines.iter().enumerate().skip(1).find_map(|(i, line)| {
        let trimmed = line.trim_end_matches([' ', '\t']);
        (trimmed == "---" || trimmed == "...").then_some(i)
    }) else {
        return out;
    };
    let body = &lines[1..end];
    let mut idx = 0usize;
    while idx < body.len() {
        let line = body[idx];
        idx += 1;
        let Some((key, raw)) = parse_top_level_key(line) else {
            continue;
        };
        let mut more = Vec::new();
        while idx < body.len() {
            let next = body[idx];
            if next.trim().is_empty()
                || next.starts_with(char::is_whitespace)
                || next == "-"
                || next.starts_with("- ")
                || next.starts_with("-\t")
            {
                more.push(next);
                idx += 1;
            } else {
                break;
            }
        }
        while more.last().is_some_and(|l| l.trim().is_empty()) {
            more.pop();
        }
        if let Some(val) = parse_frontmatter_scalar(raw, &more) {
            out.insert(key.to_owned(), val);
        }
    }
    out
}

fn parse_top_level_key(line: &str) -> Option<(&str, &str)> {
    let colon = line.find(':')?;
    let key = &line[..colon];
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let after = &line[colon + 1..];
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    Some((key, after.trim()))
}

fn parse_frontmatter_scalar(raw: &str, more: &[&str]) -> Option<String> {
    if let Some(fold) = block_scalar_mode(raw) {
        return Some(parse_skill_block_scalar(fold, more));
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        let mut joined = raw.to_owned();
        for line in more {
            joined.push(' ');
            joined.push_str(line.trim());
        }
        return parse_quoted_scalar(&joined);
    }
    if raw.is_empty()
        && let Some(first_more) = more.first()
    {
        let trimmed = first_more.trim_start();
        if trimmed.starts_with("- ") || parse_top_level_key(trimmed).is_some() {
            return None;
        }
    }
    let mut parts = Vec::with_capacity(1 + more.len());
    parts.push(strip_plain_comment(raw));
    for line in more {
        parts.push(line.trim());
    }
    Some(join_yaml_lines(&parts, false))
}

fn block_scalar_mode(raw: &str) -> Option<bool> {
    let head = strip_plain_comment(raw).trim();
    let mut chars = head.chars();
    let first = chars.next()?;
    let fold = match first {
        '>' => true,
        '|' => false,
        _ => return None,
    };
    for ch in chars {
        if !matches!(ch, '+' | '-' | '0'..='9') {
            return None;
        }
    }
    Some(fold)
}

fn strip_plain_comment(text: &str) -> &str {
    let mut prev_ws = false;
    for (idx, ch) in text.char_indices() {
        if ch == '#' && prev_ws {
            return text[..idx].trim_end();
        }
        prev_ws = ch.is_whitespace();
    }
    text.trim_end()
}

fn parse_skill_block_scalar(fold: bool, lines: &[&str]) -> String {
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.bytes().take_while(|b| *b == b' ' || *b == b'\t').count())
        .min()
        .unwrap_or(0);
    let stripped: Vec<&str> = lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                &l[indent.min(l.len())..]
            }
        })
        .collect();
    join_yaml_lines(&stripped, !fold)
}

fn join_yaml_lines(lines: &[&str], literal: bool) -> String {
    let mut out = String::new();
    let mut breaks = 0usize;
    let mut indented = false;
    for line in lines {
        if line.trim().is_empty() {
            breaks += 1;
            continue;
        }
        let deeper = line.starts_with(char::is_whitespace);
        if !out.is_empty() {
            if literal {
                for _ in 0..=breaks {
                    out.push('\n');
                }
            } else if breaks > 0 {
                for _ in 0..breaks {
                    out.push('\n');
                }
            } else if deeper || indented {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }
        out.push_str(line);
        breaks = 0;
        indented = deeper;
    }
    out.trim().to_owned()
}

fn parse_quoted_scalar(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let quote = chars.next()?;
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if quote == '\'' && ch == '\'' {
            if chars.clone().next() == Some('\'') {
                chars.next();
                out.push('\'');
            } else {
                return Some(out);
            }
        } else if quote == '"' && ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => return None,
            }
        } else if quote == '"' && ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}
