//! Read-only profile, session, and visible-prompt resolution for native panels.

use super::super::*;
use super::redact::prompt_prefix;
use kettu_host_core::desktop::{
    insights::{InsightsContext, InsightsState},
    sideagents::is_allowed_side_agent,
    sidechat::agent_harness,
};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Component;

const MAX_SESSIONS_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PARENT_DEPTH: usize = 16;
pub(super) const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

#[derive(Clone, Debug)]
pub(super) struct SessionMeta {
    pub(super) agent_id: String,
    pub(super) harness: String,
    pub(super) origin: String,
    pub(super) acp_session_id: String,
    pub(super) parent_acp_session_id: Option<String>,
    pub(super) cwd: String,
    pub(super) config_dir: Option<String>,
    pub(super) archived: bool,
    pub(super) status: Option<String>,
}

impl SessionMeta {
    /// Matches `canReadSession(session, live = true)` in `native/desktop/preview/side.ts`.
    pub(super) fn can_read_live_context(&self) -> bool {
        !self.archived && self.origin == "user" && is_allowed_side_agent(&self.agent_id)
    }

    pub(super) fn can_read_live_requests(&self) -> bool {
        !self.archived && is_allowed_side_agent(&self.agent_id)
    }
}

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(super) fn ensure_safe_dir(path: &Path) -> Result<(), &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err("invalid_path");
    }
    Ok(())
}

pub(super) fn read_safe_json(path: &Path, max_bytes: u64) -> Result<Option<Value>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err("invalid_path");
            }
            if meta.len() > max_bytes {
                return Err("request_failed");
            }
            let bytes = fs::read(path).map_err(|_| "request_failed")?;
            let parsed = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err("request_failed"),
    }
}

pub(super) fn json_safe_nonneg_i64(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        return (0..=MAX_SAFE_INT).contains(&n).then_some(n);
    }
    if let Some(n) = val.as_u64() {
        return (n <= MAX_SAFE_INT as u64).then_some(n as i64);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_INT as f64
    {
        return Some(f as i64);
    }
    None
}

pub(super) fn json_safe_nonneg_u64(val: &Value) -> Option<u64> {
    json_safe_nonneg_i64(val).map(|n| n as u64)
}

pub(super) fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if !b.is_ascii()
        || b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut idx = 19usize;
    let mut ms: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &s[frac_start..idx];
        if !frac.is_empty() {
            let d0 = frac.as_bytes()[0].saturating_sub(b'0') as i64;
            let d1 = frac
                .as_bytes()
                .get(1)
                .map_or(0, |c| c.saturating_sub(b'0') as i64);
            let d2 = frac
                .as_bytes()
                .get(2)
                .map_or(0, |c| c.saturating_sub(b'0') as i64);
            ms = d0 * 100 + d1 * 10 + d2;
        }
    }
    let offset_sec: i64 = if idx >= b.len() || b[idx] == b'Z' || b[idx] == b'z' {
        0
    } else if b[idx] == b'+' || b[idx] == b'-' {
        let sign = if b[idx] == b'+' { 1i64 } else { -1i64 };
        let rest = &s[idx + 1..];
        let (oh, om) = if rest.len() >= 5 && rest.as_bytes()[2] == b':' {
            (
                rest[0..2].parse::<i64>().ok()?,
                rest[3..5].parse::<i64>().ok()?,
            )
        } else if rest.len() >= 4 {
            (
                rest[0..2].parse::<i64>().ok()?,
                rest[2..4].parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - offset_sec;
    let total_ms = secs.checked_mul(1000)?.checked_add(ms)?;
    (0..=MAX_SAFE_INT).contains(&total_ms).then_some(total_ms)
}

pub(super) fn timestamp_ms(val: Option<&Value>) -> Option<i64> {
    let val = val?;
    if let Some(n) = json_safe_nonneg_i64(val) {
        return Some(n);
    }
    val.as_str().and_then(parse_rfc3339_ms)
}

pub(super) fn process_home() -> Option<String> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return dir.into_string().ok();
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut full = drive;
            full.push(path);
            return full.into_string().ok();
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .and_then(|v| v.into_string().ok())
    }
}

pub(super) fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub(super) fn is_safe_token(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(super) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn sanitize_abs_dir(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.contains('\0') || s.chars().any(char::is_control) {
        return None;
    }
    let p = Path::new(s);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(s.to_owned())
}

fn normalize_path_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let body = if trimmed.is_empty() { path } else { trimmed };
    if cfg!(windows) {
        body.replace('\\', "/").to_ascii_lowercase()
    } else {
        body.to_owned()
    }
}

fn is_project_archived(state_dir: &Path, project_path: &str) -> Result<bool, &'static str> {
    if project_path.is_empty() {
        return Ok(false);
    }
    let Some(raw) = read_safe_json(&state_dir.join("projects.json"), MAX_PROJECTS_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let Some(list) = raw.get("projects").and_then(Value::as_array) else {
        return Ok(false);
    };
    let target = normalize_path_key(project_path);
    for proj in list {
        let Some(po) = proj.as_object() else {
            continue;
        };
        let Some(pp) = po.get("path").and_then(Value::as_str) else {
            continue;
        };
        if normalize_path_key(pp) == target {
            return Ok(po.get("archivedAt").is_some_and(|v| !v.is_null()));
        }
    }
    Ok(false)
}

pub(super) fn load_session_meta(
    profile: &Path,
    session_id: &str,
) -> Result<SessionMeta, &'static str> {
    let state_dir = profile.join("state");
    ensure_safe_dir(&state_dir)?;
    let raw = read_safe_json(&state_dir.join("sessions.json"), MAX_SESSIONS_JSON_BYTES)?
        .ok_or("not_found")?;
    let list = raw
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;

    let mut by_id = HashMap::with_capacity(list.len().min(1024));
    for item in list {
        if let Some(obj) = item.as_object()
            && let Some(id) = obj.get("id").and_then(Value::as_str)
        {
            by_id.insert(id, obj);
        }
    }

    let rec = *by_id.get(session_id).ok_or("not_found")?;
    let agent_id = rec
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("request_failed")?
        .to_owned();
    let harness = agent_harness(&agent_id).to_owned();
    let origin = rec
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or("user")
        .to_owned();
    let acp_session_id = rec
        .get("acpSessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let mut archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());

    // Walk subagent parent chain for root parent ACP id and inherited archive state.
    let mut parent_acp_session_id = None;
    let mut cursor = rec;
    let mut seen = HashSet::new();
    seen.insert(session_id);
    for _ in 0..MAX_PARENT_DEPTH {
        let Some(pid) = cursor.get("parentId").and_then(Value::as_str) else {
            break;
        };
        if !seen.insert(pid) {
            break;
        }
        let Some(parent) = by_id.get(pid).copied() else {
            break;
        };
        if parent.get("archivedAt").is_some_and(|v| !v.is_null()) {
            archived = true;
        }
        cursor = parent;
        if origin == "subagent" && parent.get("origin").and_then(Value::as_str) != Some("subagent")
        {
            let acp = parent
                .get("acpSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !acp.is_empty() {
                parent_acp_session_id = Some(acp.to_owned());
            }
            break;
        }
    }

    let is_scratch = rec.get("scratch") == Some(&Value::Bool(true));
    let project_path = rec.get("projectPath").and_then(Value::as_str).unwrap_or("");
    if !is_scratch && !archived && is_project_archived(&state_dir, project_path)? {
        archived = true;
    }

    let worktree_cwd = rec
        .get("worktree")
        .and_then(Value::as_object)
        .and_then(|wt| {
            wt.get("cwd")
                .and_then(Value::as_str)
                .or_else(|| wt.get("path").and_then(Value::as_str))
        });
    let cwd = sanitize_abs_dir(worktree_cwd)
        .or_else(|| sanitize_abs_dir(Some(project_path)))
        .unwrap_or_default();
    let config_dir = sanitize_abs_dir(rec.get("configDir").and_then(Value::as_str));
    let status = rec.get("status").and_then(Value::as_str).map(str::to_owned);

    Ok(SessionMeta {
        agent_id,
        harness,
        origin,
        acp_session_id,
        parent_acp_session_id,
        cwd,
        config_dir,
        archived,
        status,
    })
}

/// Collects normalized prompt prefixes from user messages already displayed in
/// this session's thread, so provider prompts never leak private text onto the wire.
pub(super) fn visible_user_prompts(
    local: &Local,
    path: &Path,
    resume: &Resume,
    id: usize,
    epoch: u32,
    session_id: &str,
) -> HashSet<String> {
    let mut prompts = HashSet::new();
    if let Ok(replay) = history::open_with_cursor(path, id, u64::from(epoch), session_id) {
        for frame in &replay.frames {
            if frame.get("op").and_then(Value::as_str) != Some("thread") {
                continue;
            }
            if let Some(messages) = frame.get("messages").and_then(Value::as_array) {
                for msg in messages {
                    if msg.get("kind").and_then(Value::as_str) == Some("user")
                        && let Some(text) = msg.get("text").and_then(Value::as_str)
                    {
                        let p = prompt_prefix(text);
                        if !p.is_empty() {
                            prompts.insert(p);
                        }
                    }
                }
            }
        }
    }

    // Supplement with full thread outline so earlier user prompts remain matched
    // when paging older model requests.
    let registered = local.registered_agents();
    let locale = local.locale();
    let archived_lookup = |handle: &str| resume.archives.archived_session(handle);
    let turns = &local.turns;
    let is_live_session = |sid: &str| turns.owns(sid);
    let ctx = InsightsContext {
        profile: path,
        raw_settings: &local.raw,
        registered_settings: &registered,
        locale,
        row_id: id,
        bound_session: Some(session_id),
        active_sessions: &resume.sessions,
        archived_lookup: &archived_lookup,
        is_live_session: &is_live_session,
        now_ms: now_ms(),
    };
    let mut state = InsightsState::default();
    if let Ok(reply) = state.handle(&ctx, &json!({ "action": "outline" }))
        && let Some(entries) = reply.get("entries").and_then(Value::as_array)
    {
        for entry in entries {
            for field in ["body", "text"] {
                if let Some(text) = entry.get(field).and_then(Value::as_str) {
                    let p = prompt_prefix(text);
                    if !p.is_empty() {
                        prompts.insert(p);
                    }
                }
            }
        }
    }

    prompts
}

pub(super) fn path_if_safe_file(path: PathBuf) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(&path).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn parse_rfc3339_ms_rejects_multibyte_utf8_without_panicking() {
        assert_eq!(parse_rfc3339_ms("2026-01-01T12:34:中文"), None);
        assert_eq!(parse_rfc3339_ms("2026-01-01T12:34:56+中文"), None);
    }
}
