use super::*;
use regex::Regex;
use std::collections::VecDeque;
use std::sync::OnceLock;

const MAX_BROWSE_LABEL_CHARS: usize = 128;
const MAX_MCP_PROJECTS: usize = 200;
const MAX_SCOPE_PATH_CHARS: usize = 4_096;
const MAX_SETTINGS_BYTES: usize = 8 * 1024 * 1024;

const MAX_PROJECT_SKILLS: usize = 512;
const MAX_SKILL_ID_UTF16: usize = 512;
const MAX_OWN_SKILLS: usize = 200;
const MAX_OWN_DEPTH: usize = 6;
const MAX_OWN_FOLDERS: usize = 1_000;
const SKILL_HEAD_BYTES: u64 = 64 * 1024;
const OWN_NAME_CHARS: usize = 128;
const OWN_DESCRIPTION_CHARS: usize = 1_024;
const SKILL_FILE: &str = "SKILL.md";
const REDACTED: &str = "<redacted>";

const SKILL_FOLDERS: &[&str] = &[
    ".claude/skills",
    ".agents/skills",
    ".codex/skills",
    ".opencode/skills",
    ".opencode/skill",
    ".kilo/skills",
    ".kilo/skill",
    ".gemini/skills",
    ".agent/skills",
    ".dsh/skills",
    ".deveco/skills",
    ".gitlab/duo/skills",
    ".pi/skills",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct McpProjects {
    pub(super) mode: String,
    pub(super) paths: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProjectItemState {
    pub(super) active: bool,
    pub(super) scope: &'static str,
    pub(super) can_toggle: bool,
}

pub(super) struct SettingsDoc {
    pub(super) raw: Option<Vec<u8>>,
    pub(super) value: Value,
    pub(super) hosting_enabled: bool,
}

pub(super) fn execute(
    profile: &Path,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
) -> ResultOf<Value> {
    let home = current_home_dir();
    execute_with_home(profile, data, records, handles, home.as_deref())
}

fn execute_with_home(
    profile: &Path,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
    home: Option<&Path>,
) -> ResultOf<Value> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    let write = match action {
        "skills" => false,
        "toggleSkills" => true,
        _ => return Err(INVALID),
    };
    fields(
        data,
        if write {
            &["handle", "ids", "enabled"]
        } else {
            &["handle"]
        },
    )?;
    let index = authorize_project(handles, records, &data["handle"])?;
    let project_path = &records[index].path;

    let mut toggle_ids: HashSet<String> = HashSet::new();
    let mut toggle_enabled = false;
    if write {
        toggle_enabled = data["enabled"].as_bool().ok_or(INVALID)?;
        let raw_ids = data["ids"]
            .as_array()
            .filter(|arr| !arr.is_empty() && arr.len() <= MAX_PROJECT_SKILLS)
            .ok_or(INVALID)?;
        for entry in raw_ids {
            let id = entry.as_str().ok_or(INVALID)?;
            if id.trim().is_empty()
                || utf16_len(id) > MAX_SKILL_ID_UTF16
                || has_control_char(id)
                || !toggle_ids.insert(id.to_owned())
            {
                return Err(INVALID);
            }
        }
    }

    let doc = load_settings_doc(profile)?;
    if write && doc.hosting_enabled {
        return Err(RESTRICTED);
    }

    let settings_val = if write {
        let mut next = doc.value.clone();
        let next_obj = next.as_object_mut().ok_or(FAILED)?;
        next_obj.insert("version".to_owned(), Value::from(1));
        let skills_arr = match next_obj
            .get_mut("marketplace")
            .and_then(Value::as_object_mut)
            .and_then(|mp| mp.get_mut("skills"))
        {
            Some(Value::Array(arr)) => arr,
            Some(_) => return Err(FAILED),
            None => return Err("not_found"),
        };

        let mut matched_indices = Vec::with_capacity(toggle_ids.len());
        let mut seen_matched = HashSet::with_capacity(toggle_ids.len());
        for (idx, item) in skills_arr.iter().enumerate() {
            let Some(skill) = parse_managed_skill_entry(item)? else {
                continue;
            };
            if !toggle_ids.contains(skill.id.as_str()) {
                continue;
            }
            if seen_matched.insert(skill.id.clone()) {
                matched_indices.push((idx, skill));
            }
        }
        if matched_indices.len() != toggle_ids.len() {
            return Err("not_found");
        }
        for (_, skill) in &matched_indices {
            if !skill.on {
                return Err(RESTRICTED);
            }
        }
        let mut mutated = false;
        for (idx, skill) in matched_indices {
            let next_projects =
                projects_switched(skill.projects.as_ref(), project_path, toggle_enabled)?;
            if next_projects != skill.projects {
                let row = skills_arr[idx].as_object_mut().ok_or(FAILED)?;
                write_projects_field(row, next_projects.as_ref());
                mutated = true;
            }
        }
        if mutated {
            save_settings_doc(profile, &doc, &next)?;
        }
        next
    } else {
        doc.value
    };

    let managed = build_managed_skills(&settings_val, project_path)?;
    let mut reply = json!({
        "action": action,
        "path": project_path,
        "managed": managed,
        "managedSupported": true,
        "ownSupported": true,
    });
    if !write {
        let own = project_own_skills(project_path, home);
        reply["own"] = Value::Array(own);
    }
    Ok(reply)
}

// ---------------------------------------------------------------------------
// Managed skills projection
// ---------------------------------------------------------------------------

struct ManagedSkillRow {
    id: String,
    name: String,
    display_name: Option<String>,
    description: String,
    on: bool,
    projects: Option<McpProjects>,
}

fn is_plugin_entry(obj: &Map<String, Value>, id: &str) -> bool {
    obj.get("source").and_then(Value::as_str) == Some("plugin") || id.starts_with("plugin:")
}

fn is_chosen_bots_only(agents: &Value) -> Option<bool> {
    match agents {
        Value::String(s) if s == "all" => Some(false),
        Value::Array(arr) => Some(arr.is_empty()),
        _ => None,
    }
}

fn parse_managed_skill_entry(item: &Value) -> ResultOf<Option<ManagedSkillRow>> {
    let Some(obj) = item.as_object() else {
        return Ok(None);
    };
    let Some(id) = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    if is_plugin_entry(obj, id) {
        return Ok(None);
    }
    let Some(name) = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(on) = obj.get("on").and_then(Value::as_bool) else {
        return Ok(None);
    };
    let Some(agents_val) = obj.get("agents") else {
        return Ok(None);
    };
    if is_chosen_bots_only(agents_val) != Some(false) {
        return Ok(None);
    }
    let display_name = obj
        .get("displayName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !has_control_char(s))
        .map(str::to_owned);
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let projects = parse_mcp_projects(obj.get("projects"), true)?;
    Ok(Some(ManagedSkillRow {
        id: id.to_owned(),
        name: name.to_owned(),
        display_name,
        description,
        on,
        projects,
    }))
}

fn build_managed_skills(settings: &Value, project_path: &str) -> ResultOf<Vec<Value>> {
    let Some(skills_val) = settings
        .get("marketplace")
        .and_then(Value::as_object)
        .and_then(|mp| mp.get("skills"))
    else {
        return Ok(Vec::new());
    };
    let arr = skills_val.as_array().ok_or(FAILED)?;

    struct Projected {
        id: String,
        sort_title: String,
        title: String,
        description: String,
        state: ProjectItemState,
    }

    let mut rows = Vec::new();
    for item in arr {
        let Some(skill) = parse_managed_skill_entry(item)? else {
            continue;
        };
        let raw_title = skill_title(&skill.name, skill.display_name.as_deref());
        let state = project_item_state(skill.on, skill.projects.as_ref(), project_path);
        rows.push(Projected {
            id: skill.id,
            sort_title: raw_title.to_lowercase(),
            title: sanitize_browse_label(&raw_title, ""),
            description: sanitize_browse_label(&skill.description, ""),
            state,
        });
    }

    rows.sort_by(|a, b| {
        scope_sort_rank(a.state.scope)
            .cmp(&scope_sort_rank(b.state.scope))
            .then_with(|| a.sort_title.cmp(&b.sort_title))
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(rows
        .into_iter()
        .take(MAX_PROJECT_SKILLS)
        .map(|row| {
            json!({
                "id": row.id,
                "title": row.title,
                "description": row.description,
                "active": row.state.active,
                "scope": row.state.scope,
                "canToggle": row.state.can_toggle,
                "pluginDisabled": false,
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Project-own skill scanning (mirrors `src/agent-host/project-skills.ts`)
// ---------------------------------------------------------------------------

fn current_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                let mut combined = drive;
                combined.push(path);
                (!combined.is_empty()).then(|| PathBuf::from(combined))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn inside_real_root(target: &Path, real_root: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(target).ok()?;
    if real == real_root {
        return None;
    }
    let rel = real.strip_prefix(real_root).ok()?;
    if rel.as_os_str().is_empty() {
        return None;
    }
    Some(real)
}

fn read_skill_head(real_file: &Path) -> Option<String> {
    let file = File::open(real_file).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len().min(SKILL_HEAD_BYTES)) as usize);
    file.take(SKILL_HEAD_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn clean_own_line(text: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if matches!(
            ch,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        ) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(ch);
            last_space = false;
        }
    }
    let trimmed = cleaned.trim_end();
    trimmed.chars().take(max_chars).collect()
}

fn posix_rel_path(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn project_own_skills(project_path: &str, home: Option<&Path>) -> Vec<Value> {
    let root = Path::new(project_path);
    let Ok(real_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    if !real_root.is_dir() {
        return Vec::new();
    }
    if let Some(home_path) = home {
        let real_home = fs::canonicalize(home_path).unwrap_or_else(|_| home_path.to_path_buf());
        if real_root == real_home {
            return Vec::new();
        }
    }

    let mut queue: VecDeque<(PathBuf, usize)> = SKILL_FOLDERS
        .iter()
        .map(|rel| {
            let mut dir = root.to_path_buf();
            for part in rel.split('/') {
                dir.push(part);
            }
            (dir, 0usize)
        })
        .collect();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut found: Vec<(String, String, String)> = Vec::new();

    while let Some((folder, depth)) = queue.pop_front() {
        if found.len() >= MAX_OWN_SKILLS || seen.len() >= MAX_OWN_FOLDERS {
            break;
        }
        let Some(real_dir) = inside_real_root(&folder, &real_root) else {
            continue;
        };
        if !seen.insert(real_dir) {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&folder) else {
            continue;
        };
        let mut child_dirs: Vec<String> = Vec::new();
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
                child_dirs.push(name);
            }
        }

        if depth > 0 && has_skill_file {
            let Some(real_file) = inside_real_root(&folder.join(SKILL_FILE), &real_root) else {
                continue;
            };
            let Some(text) = read_skill_head(&real_file) else {
                continue;
            };
            let fields = parse_frontmatter(&text);
            let fallback_name = folder
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let raw_name = fields
                .get("name")
                .map(|s| clean_own_line(s, OWN_NAME_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| clean_own_line(fallback_name, OWN_NAME_CHARS));
            let raw_desc = fields
                .get("description")
                .map(|s| clean_own_line(s, OWN_DESCRIPTION_CHARS))
                .unwrap_or_default();
            let Some(rel_folder) = folder.strip_prefix(root).ok().map(posix_rel_path) else {
                continue;
            };
            if !is_safe_relative_repo_path(&rel_folder) {
                continue;
            }
            found.push((
                sanitize_browse_label(&raw_name, ""),
                sanitize_browse_label(&raw_desc, ""),
                sanitize_browse_label(&rel_folder, ""),
            ));
            continue;
        }

        if depth >= MAX_OWN_DEPTH {
            continue;
        }
        child_dirs.sort();
        for name in child_dirs {
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            queue.push_back((folder.join(name), depth + 1));
        }
    }

    found.sort_by(|a, b| {
        a.0.to_lowercase()
            .cmp(&b.0.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.2.cmp(&b.2))
    });
    found
        .into_iter()
        .take(MAX_PROJECT_SKILLS)
        .map(|(name, description, folder)| {
            json!({
                "name": name,
                "description": description,
                "folder": folder,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Minimal YAML frontmatter parser (mirrors `src/agent-host/marketplace/frontmatter.ts`)
// ---------------------------------------------------------------------------

fn parse_fm_key_line(line: &str) -> Option<(&str, &str)> {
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
    if after.is_empty() {
        return Some((key, ""));
    }
    let first = after.as_bytes()[0];
    if first == b' ' || first == b'\t' {
        Some((key, after.trim_start()))
    } else {
        None
    }
}

fn strip_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace() {
            return s[..i].trim_end();
        }
    }
    s.trim_end()
}

fn fm_quoted(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let quote = chars.next()?;
    let mut out = String::new();
    let mut iter = chars.peekable();
    while let Some(ch) = iter.next() {
        if quote == '\'' && ch == '\'' {
            if iter.peek() == Some(&'\'') {
                out.push('\'');
                iter.next();
            } else {
                return Some(out);
            }
        } else if quote == '"' && ch == '\\' {
            if let Some(next) = iter.next() {
                match next {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
        } else if quote == '"' && ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn fm_joined(lines: &[String], literal: bool) -> String {
    let mut out = String::new();
    let mut breaks = 0usize;
    let mut indented = false;
    for line in lines {
        if line.trim().is_empty() {
            breaks += 1;
            continue;
        }
        let deeper = line.starts_with([' ', '\t']);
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

fn fm_scalar(raw: &str, more: &[String]) -> Option<String> {
    if raw.starts_with('|') || raw.starts_with('>') {
        let fold = raw.starts_with('>');
        let indent = more
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
            .min()
            .unwrap_or(0);
        let stripped: Vec<String> = more
            .iter()
            .map(|l| {
                if l.trim().is_empty() {
                    String::new()
                } else {
                    l[indent.min(l.len())..].to_owned()
                }
            })
            .collect();
        return Some(fm_joined(&stripped, !fold));
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        let mut combined = raw.to_owned();
        for l in more {
            combined.push(' ');
            combined.push_str(l.trim());
        }
        return fm_quoted(&combined);
    }
    if raw.is_empty()
        && more.first().is_some_and(|l| {
            let t = l.trim_start();
            t.starts_with("- ") || parse_fm_key_line(t).is_some()
        })
    {
        return None;
    }
    let mut lines = Vec::with_capacity(1 + more.len());
    lines.push(strip_inline_comment(raw).to_owned());
    for l in more {
        lines.push(l.trim().to_owned());
    }
    Some(fm_joined(&lines, false))
}

fn parse_frontmatter(text: &str) -> HashMap<String, String> {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = stripped
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return HashMap::new();
    }
    let Some(end) = lines.iter().enumerate().skip(1).find_map(|(i, l)| {
        let t = l.trim_end();
        (t == "---" || t == "...").then_some(i)
    }) else {
        return HashMap::new();
    };
    let body = &lines[1..end];
    let mut out = HashMap::new();
    let mut idx = 0usize;
    while idx < body.len() {
        let line = body[idx];
        idx += 1;
        let Some((key, rest)) = parse_fm_key_line(line) else {
            continue;
        };
        let mut more = Vec::new();
        while idx < body.len() {
            let next = body[idx];
            let is_cont = next.trim().is_empty()
                || next.starts_with([' ', '\t'])
                || next == "-"
                || next.starts_with("- ")
                || next.starts_with("-\t");
            if !is_cont {
                break;
            }
            more.push(next.to_owned());
            idx += 1;
        }
        while more.last().is_some_and(|l| l.trim().is_empty()) {
            more.pop();
        }
        if let Some(val) = fm_scalar(rest.trim_end(), &more) {
            out.insert(key.to_owned(), val);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shared settings.json storage, project-scope math, title & redaction helpers
// ---------------------------------------------------------------------------

fn read_settings_bytes(profile: &Path) -> ResultOf<Option<Vec<u8>>> {
    validate_profile_root(profile)?;
    let Some((path, meta)) = probe_rel_entry(profile, &["settings.json"])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("host_start_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return Err(RESTRICTED);
        }
    }
    if meta.len() > MAX_SETTINGS_BYTES as u64 {
        return Err(FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_SETTINGS_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err(FAILED);
    }
    Ok(Some(bytes))
}

pub(super) fn load_settings_doc(profile: &Path) -> ResultOf<SettingsDoc> {
    let raw = read_settings_bytes(profile)?;
    let value = match &raw {
        Some(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|_| FAILED)?;
            let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
            serde_json::from_str::<Value>(trimmed).map_err(|_| FAILED)?
        }
        None => json!({ "version": 1 }),
    };
    let obj = value.as_object().ok_or(FAILED)?;
    if !obj.is_empty()
        && let Some(ver) = obj.get("version")
        && json_safe_nonneg_u64(ver) != Some(1)
    {
        return Err(FAILED);
    }
    let hosting_enabled = obj
        .get("hosting")
        .and_then(Value::as_object)
        .and_then(|h| h.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(SettingsDoc {
        raw,
        value,
        hosting_enabled,
    })
}

pub(super) fn save_settings_doc(profile: &Path, doc: &SettingsDoc, next: &Value) -> ResultOf<()> {
    if doc.hosting_enabled {
        return Err(RESTRICTED);
    }
    let current = read_settings_bytes(profile)?;
    if current != doc.raw {
        return Err("conflict");
    }
    let mut serialized = serde_json::to_string(next).map_err(|_| FAILED)?;
    serialized.push('\n');
    let bytes = serialized.into_bytes();
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err(FAILED);
    }
    if doc.raw.as_deref() == Some(bytes.as_slice()) {
        return Ok(());
    }
    let target = profile.join("settings.json");
    let mut tmp = tempfile::NamedTempFile::new_in(profile).map_err(|_| FAILED)?;
    tmp.write_all(&bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| FAILED)?;
    tmp.persist(&target).map_err(|_| FAILED)?;
    Ok(())
}

pub(super) fn parse_mcp_projects(
    val: Option<&Value>,
    strict: bool,
) -> ResultOf<Option<McpProjects>> {
    let Some(raw) = val else {
        return Ok(None);
    };
    let Some(obj) = raw.as_object() else {
        return if strict { Err(FAILED) } else { Ok(None) };
    };
    let Some(mode) = obj
        .get("mode")
        .and_then(Value::as_str)
        .filter(|m| *m == "only" || *m == "except")
    else {
        return if strict { Err(FAILED) } else { Ok(None) };
    };
    let Some(paths_arr) = obj.get("paths").and_then(Value::as_array) else {
        return if strict { Err(FAILED) } else { Ok(None) };
    };
    if paths_arr.len() > MAX_MCP_PROJECTS {
        return if strict { Err(FAILED) } else { Ok(None) };
    }
    let mut paths = Vec::with_capacity(paths_arr.len());
    let mut seen = HashSet::with_capacity(paths_arr.len());
    for entry in paths_arr {
        let Some(p) = entry.as_str() else {
            return if strict { Err(FAILED) } else { Ok(None) };
        };
        if utf16_len(p) > MAX_SCOPE_PATH_CHARS || !is_absolute_path(p, HOST_IS_WINDOWS) {
            return if strict { Err(FAILED) } else { Ok(None) };
        }
        if seen.insert(p) {
            paths.push(p.to_owned());
        }
    }
    Ok(Some(McpProjects {
        mode: mode.to_owned(),
        paths,
    }))
}

fn served_in_project(projects: Option<&McpProjects>, project_path: &str) -> bool {
    let Some(projects) = projects else {
        return true;
    };
    let listed = projects.paths.iter().any(|p| p == project_path);
    if projects.mode == "only" {
        listed
    } else {
        !listed
    }
}

pub(super) fn project_item_state(
    on: bool,
    projects: Option<&McpProjects>,
    project_path: &str,
) -> ProjectItemState {
    if !on {
        return ProjectItemState {
            active: false,
            scope: "disabled-global",
            can_toggle: false,
        };
    }
    let active = served_in_project(projects, project_path);
    let only_count = match projects {
        Some(p) if p.mode == "only" => p.paths.iter().collect::<HashSet<_>>().len(),
        _ => 0,
    };
    let scope = if !active {
        "disabled-project"
    } else if only_count == 0 {
        "global"
    } else if only_count == 1 {
        "only-this"
    } else {
        "only-selected"
    };
    ProjectItemState {
        active,
        scope,
        can_toggle: true,
    }
}

pub(super) fn projects_switched(
    projects: Option<&McpProjects>,
    project_path: &str,
    enabled: bool,
) -> ResultOf<Option<McpProjects>> {
    if served_in_project(projects, project_path) == enabled {
        return Ok(projects.cloned());
    }
    if utf16_len(project_path) > MAX_SCOPE_PATH_CHARS
        || !is_absolute_path(project_path, HOST_IS_WINDOWS)
    {
        return Err("conflict");
    }
    let Some(current) = projects else {
        return Ok(Some(McpProjects {
            mode: "except".to_owned(),
            paths: vec![project_path.to_owned()],
        }));
    };
    let adds = (current.mode == "only") == enabled;
    let paths = if adds {
        let mut next = current.paths.clone();
        if !next.iter().any(|p| p == project_path) {
            if next.len() >= MAX_MCP_PROJECTS {
                return Err("conflict");
            }
            next.push(project_path.to_owned());
        }
        next
    } else {
        current
            .paths
            .iter()
            .filter(|p| p.as_str() != project_path)
            .cloned()
            .collect()
    };
    if current.mode == "except" && paths.is_empty() {
        Ok(None)
    } else {
        Ok(Some(McpProjects {
            mode: current.mode.clone(),
            paths,
        }))
    }
}

pub(super) fn write_projects_field(obj: &mut Map<String, Value>, projects: Option<&McpProjects>) {
    match projects {
        Some(p) => {
            obj.insert(
                "projects".to_owned(),
                json!({
                    "mode": p.mode,
                    "paths": p.paths,
                }),
            );
        }
        None => {
            obj.remove("projects");
        }
    }
}

pub(super) fn scope_sort_rank(scope: &str) -> u8 {
    match scope {
        "global" | "only-this" | "only-selected" => 0,
        "disabled-project" => 1,
        _ => 2,
    }
}

fn is_safe_relative_repo_path(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > 512
        || trimmed.contains('\0')
        || has_control_char(trimmed)
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
    {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !trimmed
        .replace('\\', "/")
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn display_title(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        || !bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-')
        })
    {
        return name.to_owned();
    }
    let normalized = name.replace('_', "-");
    let slug_title = match normalized.as_str() {
        "aspnet-core" => Some("ASP.NET Core"),
        "chatgpt-apps" => Some("ChatGPT Apps"),
        "next-js" => Some("Next.js"),
        "node-js" => Some("Node.js"),
        _ => None,
    };
    if let Some(title) = slug_title {
        return title.to_owned();
    }
    let mut out = Vec::new();
    for (i, word) in name.split(['-', '_']).filter(|w| !w.is_empty()).enumerate() {
        let cased = match word {
            "ai" => Some("AI"),
            "api" => Some("API"),
            "aspnet" => Some("ASP.NET"),
            "aws" => Some("AWS"),
            "cd" => Some("CD"),
            "cf" => Some("CF"),
            "chatgpt" => Some("ChatGPT"),
            "ci" => Some("CI"),
            "claude" => Some("Claude"),
            "cli" => Some("CLI"),
            "codex" => Some("Codex"),
            "css" => Some("CSS"),
            "csv" => Some("CSV"),
            "devops" => Some("DevOps"),
            "docx" => Some("DOCX"),
            "gh" => Some("gh"),
            "github" => Some("GitHub"),
            "gitlab" => Some("GitLab"),
            "graphql" => Some("GraphQL"),
            "html" => Some("HTML"),
            "http" => Some("HTTP"),
            "https" => Some("HTTPS"),
            "ios" => Some("iOS"),
            "js" => Some("JS"),
            "json" => Some("JSON"),
            "k8s" => Some("K8s"),
            "llm" => Some("LLM"),
            "lsp" => Some("LSP"),
            "macos" => Some("macOS"),
            "mcp" => Some("MCP"),
            "md" => Some("MD"),
            "nextjs" => Some("Next.js"),
            "nodejs" => Some("Node.js"),
            "oauth" => Some("OAuth"),
            "openai" => Some("OpenAI"),
            "pdf" => Some("PDF"),
            "postgres" => Some("Postgres"),
            "postgresql" => Some("PostgreSQL"),
            "pptx" => Some("PPTX"),
            "pr" => Some("PR"),
            "react" => Some("React"),
            "rest" => Some("REST"),
            "sdk" => Some("SDK"),
            "seo" => Some("SEO"),
            "sql" => Some("SQL"),
            "ssh" => Some("SSH"),
            "svg" => Some("SVG"),
            "ts" => Some("TS"),
            "typescript" => Some("TypeScript"),
            "ui" => Some("UI"),
            "url" => Some("URL"),
            "ux" => Some("UX"),
            "xlsx" => Some("XLSX"),
            "yaml" => Some("YAML"),
            _ => None,
        };
        if let Some(exact) = cased {
            out.push(exact.to_owned());
        } else if i == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                let mut s = first.to_ascii_uppercase().to_string();
                s.push_str(chars.as_str());
                out.push(s);
            }
        } else {
            out.push(word.to_owned());
        }
    }
    out.join(" ")
}

fn skill_title(name: &str, display_name: Option<&str>) -> String {
    display_name
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| display_title(name))
}

fn is_plain_non_secret_value(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true" | "false" | "null" | "undefined" | "none" | "<redacted>"
    ) {
        return true;
    }
    if !val.is_empty() && val.bytes().all(|b| b == b'*') {
        return true;
    }
    let trimmed = val.strip_prefix('-').unwrap_or(val);
    if trimmed.is_empty() {
        return false;
    }
    let mut dot_seen = false;
    for b in trimmed.bytes() {
        if b == b'.' && !dot_seen {
            dot_seen = true;
        } else if !b.is_ascii_digit() {
            return false;
        }
    }
    !trimmed.starts_with('.') && !trimmed.ends_with('.')
}

/// Redacts secrets in single-line browse/UI labels, matching `createRedactor()`
/// in `src/shared/log/redact.ts` and `sanitizeBrowseLabel` in `live-projects.ts`.
pub(super) fn sanitize_browse_label(value: &str, fallback: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = redact_browse_text(&collapsed);
    let bounded: String = redacted.chars().take(MAX_BROWSE_LABEL_CHARS).collect();
    if bounded.is_empty() {
        fallback.to_owned()
    } else {
        bounded
    }
}

fn redact_browse_text(text: &str) -> String {
    static PRIVATE_KEY_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static AUTH_KV_RE: OnceLock<Regex> = OnceLock::new();
    static COOKIE_KV_RE: OnceLock<Regex> = OnceLock::new();
    static TOKEN_RE: OnceLock<Regex> = OnceLock::new();
    static URL_PASS_RE: OnceLock<Regex> = OnceLock::new();
    static NAMED_KV_RE: OnceLock<Regex> = OnceLock::new();

    let s = PRIVATE_KEY_RE
        .get_or_init(|| {
            Regex::new(
                r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
            )
            .expect("private key regex")
        })
        .replace_all(text, REDACTED);

    let s = BEARER_RE
        .get_or_init(|| {
            Regex::new(r"\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}").expect("bearer regex")
        })
        .replace_all(&s, "$1 <redacted>");

    let s = AUTH_KV_RE
        .get_or_init(|| {
            Regex::new(r#"(?i)(\b(?:proxy[_ -]?)?authorization["']?\s*[:=]\s*)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^"'\s,;}\]]+))"#)
                .expect("auth kv regex")
        })
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let (quote, val) = if let Some(m) = caps.get(2) {
                ("\"", m.as_str())
            } else if let Some(m) = caps.get(3) {
                ("'", m.as_str())
            } else {
                ("", caps.get(4).map_or("", |m| m.as_str()))
            };
            let trimmed = val.trim();
            if trimmed.eq_ignore_ascii_case("bearer")
                || trimmed.eq_ignore_ascii_case("basic")
                || trimmed.to_ascii_lowercase().starts_with("bearer <redacted>")
                || trimmed.to_ascii_lowercase().starts_with("basic <redacted>")
                || is_plain_non_secret_value(trimmed)
            {
                caps[0].to_owned()
            } else {
                format!("{}{quote}{REDACTED}{quote}", &caps[1])
            }
        });

    let s = COOKIE_KV_RE
        .get_or_init(|| {
            Regex::new(r#"(?i)(\b(?:set[_ -]?cookie|cookies?)["']?\s*[:=]\s*)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^"'\s&,;}\]]+))"#)
                .expect("cookie kv regex")
        })
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let (quote, val) = if let Some(m) = caps.get(2) {
                ("\"", m.as_str())
            } else if let Some(m) = caps.get(3) {
                ("'", m.as_str())
            } else {
                ("", caps.get(4).map_or("", |m| m.as_str()))
            };
            if is_plain_non_secret_value(val.trim()) {
                caps[0].to_owned()
            } else {
                format!("{}{quote}{REDACTED}{quote}", &caps[1])
            }
        });

    let s = TOKEN_RE
        .get_or_init(|| {
            Regex::new(
                r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16}\b|eyJ[A-Za-z0-9_-]{8,2048}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})",
            )
            .expect("token regex")
        })
        .replace_all(&s, REDACTED);

    let s = if s.contains("://") && s.contains('@') {
        URL_PASS_RE
            .get_or_init(|| {
                Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]{0,31}://[^\s:/@"']+:)[^\s@/"']+@"#)
                    .expect("url pass regex")
            })
            .replace_all(&s, "${1}<redacted>@")
            .into_owned()
    } else {
        s.into_owned()
    };

    NAMED_KV_RE
        .get_or_init(|| {
            Regex::new(
                r#"(?i)(\b[A-Za-z0-9_.-]*(?:api[_-]?key|secret|token|passw(?:or)?d|pwd|pass[_-]?(?:phrase|code)|credential|(?:private|access|session|signing|(?:en|de)cryption|master|ssh)[_-]?key|auth[_-]?(?:key|header))([A-Za-z0-9_.-]*)["']?\s*[:=]\s*)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^"'\s&,;}\]]+))"#,
            )
            .expect("named secret kv regex")
        })
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let suffix = caps.get(2).map_or("", |m| m.as_str()).to_ascii_lowercase();
            let is_path_suffix = matches!(
                suffix.trim_start_matches(['_', '.', '-']),
                "path"
                    | "paths"
                    | "file"
                    | "files"
                    | "file_path"
                    | "file_paths"
                    | "file_name"
                    | "file_names"
                    | "filename"
                    | "filenames"
                    | "dir"
                    | "dirs"
                    | "directory"
                    | "folder"
                    | "folders"
                    | "location"
                    | "locations"
                    | "fingerprint"
                    | "fingerprints"
            );
            let (quote, val) = if let Some(m) = caps.get(3) {
                ("\"", m.as_str())
            } else if let Some(m) = caps.get(4) {
                ("'", m.as_str())
            } else {
                ("", caps.get(5).map_or("", |m| m.as_str()))
            };
            if is_path_suffix || is_plain_non_secret_value(val.trim()) {
                caps[0].to_owned()
            } else {
                format!("{}{quote}{REDACTED}{quote}", &caps[1])
            }
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon_dir(path: &Path) -> String {
        repositories::canonicalize_existing_dir(path.to_str().unwrap())
            .unwrap_or_else(|| path.to_str().unwrap().to_owned())
    }

    struct SkillsFixture {
        _dir: tempfile::TempDir,
        profile: PathBuf,
        home: PathBuf,
        project: String,
        extra: String,
        records: Vec<ProjectRecord>,
        handles: Vec<(String, String)>,
    }

    impl SkillsFixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = PathBuf::from(canon_dir(dir.path()));
            let profile = root.join("profile");
            let home = root.join("home");
            let project_dir = root.join("alpha");
            let extra_dir = root.join("extra-root");
            fs::create_dir_all(profile.join("state")).unwrap();
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&project_dir).unwrap();
            fs::create_dir_all(&extra_dir).unwrap();
            let project = canon_dir(&project_dir);
            let extra = canon_dir(&extra_dir);
            let projects_json = json!({
                "version": 1,
                "projects": [{
                    "name": "Alpha",
                    "path": project,
                    "folders": [extra],
                    "addedAt": 10,
                    "lastOpenedAt": 10
                }]
            });
            fs::write(
                profile.join("state").join("projects.json"),
                projects_json.to_string(),
            )
            .unwrap();
            let records = parse_projects_file(&projects_json, HOST_IS_WINDOWS)
                .unwrap()
                .projects;
            Self {
                _dir: dir,
                profile,
                home,
                project: project.clone(),
                extra,
                records,
                handles: vec![(project, "h-alpha".to_owned())],
            }
        }

        fn call(&self, request: Value) -> ResultOf<Value> {
            execute_with_home(
                &self.profile,
                &request,
                &self.records,
                &self.handles,
                Some(&self.home),
            )
        }
    }

    fn seed_settings(profile: &Path, value: Value) {
        fs::write(profile.join("settings.json"), value.to_string()).unwrap();
    }

    #[test]
    fn skills_read_and_toggle_match_scope_rules_and_redact_secrets() {
        let f = SkillsFixture::new();
        let secret = "sk-super-secret-skill-token-123456";
        let own_dir = Path::new(&f.project)
            .join(".agents")
            .join("skills")
            .join("format");
        fs::create_dir_all(&own_dir).unwrap();
        fs::write(
            own_dir.join("SKILL.md"),
            format!(
                "---\nname: Format\ndescription: Uses Bearer {secret} and token={secret}\n---\nbody\n"
            ),
        )
        .unwrap();
        // Nested SKILL.md inside an already-matched skill must not be listed separately.
        let inner = own_dir.join("nested");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("SKILL.md"), "---\nname: inner\n---\n").unwrap();

        seed_settings(
            &f.profile,
            json!({
                "version": 1,
                "marketplace": {
                    "skills": [
                        {
                            "id": "kettu:buildxxxxx",
                            "name": "build",
                            "description": format!("Build helper api_key={secret}"),
                            "source": "kettu",
                            "origin": "@o/build",
                            "version": "1.0.0",
                            "agents": "all",
                            "on": true
                        },
                        {
                            "id": "kettu:deployxxxx",
                            "name": "deploy",
                            "description": "Deploy helper.",
                            "source": "kettu",
                            "origin": "@o/deploy",
                            "version": "1.0.0",
                            "agents": ["claude-code"],
                            "on": true
                        },
                        {
                            "id": "kettu:pausedxxxx",
                            "name": "paused",
                            "description": "Disabled globally.",
                            "source": "kettu",
                            "origin": "@o/paused",
                            "version": "1.0.0",
                            "agents": "all",
                            "on": false
                        },
                        {
                            "id": "kettu:botonlyxxx",
                            "name": "bot-only",
                            "description": "Only chosen bots.",
                            "source": "kettu",
                            "origin": "@o/bot-only",
                            "version": "1.0.0",
                            "agents": [],
                            "on": true
                        },
                        {
                            "id": "plugin:p0123456789ab:review",
                            "name": "review",
                            "description": "Plugin skill.",
                            "source": "plugin",
                            "origin": "review-kit",
                            "version": "1.0.0",
                            "agents": "all",
                            "on": true
                        }
                    ]
                }
            }),
        );

        let reply = f
            .call(json!({"action": "skills", "handle": "h-alpha"}))
            .unwrap();
        let serialized = reply.to_string();
        assert!(
            !serialized.contains(secret),
            "secret leaked in skills reply"
        );
        assert_eq!(reply["action"], "skills");
        assert_eq!(reply["path"], f.project);
        assert_eq!(reply["managedSupported"], true);
        assert_eq!(reply["ownSupported"], true);

        let own = reply["own"].as_array().unwrap();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["name"], "Format");
        assert_eq!(own[0]["folder"], ".agents/skills/format");
        assert!(own[0].get("path").is_none());

        let managed = reply["managed"].as_array().unwrap();
        let ids: Vec<&str> = managed.iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            vec!["kettu:buildxxxxx", "kettu:deployxxxx", "kettu:pausedxxxx"]
        );
        assert_eq!(managed[0]["title"], "Build");
        assert_eq!(managed[0]["scope"], "global");
        assert_eq!(managed[0]["canToggle"], true);
        assert_eq!(managed[2]["scope"], "disabled-global");
        assert_eq!(managed[2]["canToggle"], false);
        assert!(managed.iter().all(|s| s.get("origin").is_none()));

        // Validation and permission rejections do not touch settings.json.
        let before_bytes = fs::read(f.profile.join("settings.json")).unwrap();
        assert_eq!(
            f.call(json!({"action": "toggleSkills", "handle": "bogus", "ids": ["kettu:buildxxxxx"], "enabled": false})),
            Err("project_unavailable")
        );
        assert_eq!(
            f.call(json!({"action": "toggleSkills", "handle": "h-alpha", "ids": ["kettu:buildxxxxx", "kettu:pausedxxxx"], "enabled": false})),
            Err(RESTRICTED)
        );
        assert_eq!(
            f.call(json!({"action": "toggleSkills", "handle": "h-alpha", "ids": ["plugin:p0123456789ab:review"], "enabled": true})),
            Err("not_found")
        );
        assert_eq!(
            f.call(json!({"action": "toggleSkills", "handle": "h-alpha", "ids": ["kettu:botonlyxxx"], "enabled": false})),
            Err("not_found")
        );
        assert_eq!(
            f.call(json!({"action": "toggleSkills", "handle": "h-alpha", "ids": ["kettu:buildxxxxx", "kettu:buildxxxxx"], "enabled": false})),
            Err(INVALID)
        );
        assert_eq!(
            fs::read(f.profile.join("settings.json")).unwrap(),
            before_bytes
        );

        // Toggle both active skills off for this project.
        let off = f
            .call(json!({
                "action": "toggleSkills",
                "handle": "h-alpha",
                "ids": ["kettu:buildxxxxx", "kettu:deployxxxx"],
                "enabled": false
            }))
            .unwrap();
        assert_eq!(off["action"], "toggleSkills");
        assert!(off.get("own").is_none());
        assert_eq!(off["ownSupported"], true);
        let off_managed = off["managed"].as_array().unwrap();
        assert!(off_managed.iter().all(|s| s["active"] == false));
        assert_eq!(off_managed[0]["scope"], "disabled-project");

        let saved: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            saved["marketplace"]["skills"][0]["projects"],
            json!({"mode": "except", "paths": [f.project]})
        );
        assert_eq!(saved["marketplace"]["skills"][0]["on"], true);

        // Restore build: removes empty except list cleanly.
        let restored = f
            .call(json!({
                "action": "toggleSkills",
                "handle": "h-alpha",
                "ids": ["kettu:buildxxxxx"],
                "enabled": true
            }))
            .unwrap();
        let active_ids: Vec<&str> = restored["managed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["active"] == true)
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(active_ids, vec!["kettu:buildxxxxx"]);
        let saved_after: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert!(
            saved_after["marketplace"]["skills"][0]
                .get("projects")
                .is_none()
        );
        assert_eq!(
            saved_after["marketplace"]["skills"][1]["projects"],
            json!({"mode": "except", "paths": [f.project]})
        );
    }

    #[test]
    fn skills_home_directory_returns_no_own_skills_and_hosting_defers_before_write() {
        let f = SkillsFixture::new();
        let home_skill = f.home.join(".claude").join("skills").join("mine");
        fs::create_dir_all(&home_skill).unwrap();
        fs::write(home_skill.join("SKILL.md"), "---\nname: mine\n---\n").unwrap();
        let home_str = canon_dir(&f.home);
        assert!(project_own_skills(&home_str, Some(&f.home)).is_empty());

        // Hosting mode restricts toggleSkills before any mutation.
        seed_settings(
            &f.profile,
            json!({
                "version": 1,
                "hosting": { "enabled": true },
                "marketplace": {
                    "skills": [{
                        "id": "kettu:buildxxxxx",
                        "name": "build",
                        "description": "Build.",
                        "source": "kettu",
                        "origin": "@o/build",
                        "version": "1.0.0",
                        "agents": "all",
                        "on": true
                    }]
                }
            }),
        );
        let before = fs::read(f.profile.join("settings.json")).unwrap();
        assert_eq!(
            f.call(json!({
                "action": "toggleSkills",
                "handle": "h-alpha",
                "ids": ["kettu:buildxxxxx"],
                "enabled": false
            })),
            Err(RESTRICTED)
        );
        assert_eq!(fs::read(f.profile.join("settings.json")).unwrap(), before);
    }

    #[test]
    fn skills_only_scope_and_extra_folder_preserved_across_toggles() {
        let f = SkillsFixture::new();
        seed_settings(
            &f.profile,
            json!({
                "version": 1,
                "marketplace": {
                    "skills": [{
                        "id": "kettu:scopedxxxx",
                        "name": "scoped",
                        "description": "Only-selected skill.",
                        "source": "kettu",
                        "origin": "@o/scoped",
                        "version": "1.0.0",
                        "agents": "all",
                        "on": true,
                        "projects": { "mode": "only", "paths": [f.extra] }
                    }]
                }
            }),
        );
        let read = f
            .call(json!({"action": "skills", "handle": "h-alpha"}))
            .unwrap();
        assert_eq!(read["managed"][0]["scope"], "disabled-project");
        assert_eq!(read["managed"][0]["active"], false);

        let on = f
            .call(json!({
                "action": "toggleSkills",
                "handle": "h-alpha",
                "ids": ["kettu:scopedxxxx"],
                "enabled": true
            }))
            .unwrap();
        assert_eq!(on["managed"][0]["scope"], "only-selected");
        assert_eq!(on["managed"][0]["active"], true);

        let off = f
            .call(json!({
                "action": "toggleSkills",
                "handle": "h-alpha",
                "ids": ["kettu:scopedxxxx"],
                "enabled": false
            }))
            .unwrap();
        assert_eq!(off["managed"][0]["scope"], "disabled-project");
        let saved: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            saved["marketplace"]["skills"][0]["projects"],
            json!({"mode": "only", "paths": [f.extra]})
        );
    }
}
