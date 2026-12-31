//! Bounded, symmetric private handoff format between native Rust `Worktrees`
//! and Node.js `WorktreesService` (`Resume.worktrees`).
//!
//! Only minimal confirmation metadata and opaque handles are serialized — never
//! raw setup logs, failure messages, session titles, or credentials. Every
//! restored view is lazily re-verified against authoritative state before any
//! action executes.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::BoundView;
use super::git_inspect::{WorktreeInspection, WorktreeRepoInspection};
use super::paths::{has_control_char, has_parent_dir_segment};
use super::{MAX_REPOSITORIES, is_valid_repo_handle, parse_u32};

pub(super) const RESUME_VERSION: u32 = 1;
pub(super) const MAX_RESUME_VIEWS: usize = 64;
pub(super) const MAX_RESUME_OTHERS: usize = 128;
pub(super) const MAX_RESUME_REPOSITORIES: usize = 128;
pub(super) const MAX_RESUME_ADDABLE: usize = MAX_REPOSITORIES;
pub(super) const MAX_RESUME_BYTES: usize = 128 * 1024;
const MAX_ID_BYTES: usize = 256;
const MAX_BRANCH_BYTES: usize = 1_024;
const MAX_PATH_BYTES: usize = 4_096;

const TOP_KEYS: &[&str] = &["v", "nextVersion", "views"];
const VIEW_KEYS: &[&str] = &[
    "id",
    "sessionId",
    "projectPath",
    "version",
    "branch",
    "path",
    "base",
    "baseOid",
    "state",
    "others",
    "inspection",
    "addable",
];
const INSPECTION_KEYS: &[&str] = &[
    "exists",
    "branchExists",
    "head",
    "uncommitted",
    "unpushed",
    "merged",
    "checkout",
    "unsavedHead",
    "unlisted",
    "repositories",
];
const REPO_INSPECTION_KEYS: &[&str] = &[
    "repo",
    "path",
    "exists",
    "branchExists",
    "head",
    "uncommitted",
    "unpushed",
    "merged",
    "checkout",
    "unsavedHead",
    "unlisted",
];

pub(super) struct ParsedResume {
    pub(super) next_version: u32,
    pub(super) views: HashMap<usize, BoundView>,
}

pub(super) fn export_resume(
    views: &HashMap<usize, BoundView>,
    last_allocated_version: u32,
) -> Option<Value> {
    let mut highest_view = 0u32;
    for view in views.values() {
        if view.version > highest_view {
            highest_view = view.version;
        }
    }
    let last_used = last_allocated_version.max(highest_view);
    if views.is_empty() && last_used == 0 {
        return None;
    }
    let next_version = last_used.saturating_add(1).max(1);

    // Keep the most recently inspected views first when bounded by count or bytes.
    let mut ordered: Vec<(usize, &BoundView)> = views.iter().map(|(&id, v)| (id, v)).collect();
    ordered.sort_by(|a, b| b.1.version.cmp(&a.1.version).then_with(|| a.0.cmp(&b.0)));

    let mut exported_views: Vec<Value> = Vec::new();
    let mut used_handles: HashSet<&str> = HashSet::new();
    // Base envelope bytes: `{"v":1,"nextVersion":...,"views":[]}`
    let mut approx_bytes = 48usize;

    for (row_id, view) in ordered {
        if exported_views.len() >= MAX_RESUME_VIEWS {
            break;
        }
        let Ok(row_id_u32) = u32::try_from(row_id) else {
            continue;
        };
        if view.version == 0 || view.version >= next_version {
            continue;
        }
        let Some((encoded, view_handles)) = encode_view(row_id_u32, view, &used_handles) else {
            continue;
        };
        let encoded_len = serde_json::to_vec(&encoded).ok().map(|b| b.len())?;
        if approx_bytes.saturating_add(encoded_len).saturating_add(1) > MAX_RESUME_BYTES {
            continue;
        }
        approx_bytes = approx_bytes.saturating_add(encoded_len).saturating_add(1);
        for handle in view_handles {
            used_handles.insert(handle);
        }
        exported_views.push(encoded);
    }

    let payload = if exported_views.is_empty() {
        if next_version <= 1 {
            return None;
        }
        json!({
            "v": RESUME_VERSION,
            "nextVersion": next_version,
        })
    } else {
        json!({
            "v": RESUME_VERSION,
            "nextVersion": next_version,
            "views": exported_views,
        })
    };

    if serde_json::to_vec(&payload).is_ok_and(|bytes| bytes.len() <= MAX_RESUME_BYTES) {
        Some(payload)
    } else if next_version > 1 {
        Some(json!({
            "v": RESUME_VERSION,
            "nextVersion": next_version,
        }))
    } else {
        None
    }
}

fn encode_view<'a>(
    row_id: u32,
    view: &'a BoundView,
    used_handles: &HashSet<&str>,
) -> Option<(Value, Vec<&'a str>)> {
    if !valid_id(&view.session_id)
        || !valid_path_field(&view.project_path)
        || !valid_branch(&view.branch)
        || !valid_path_field(&view.path)
        || !valid_base(&view.base)
        || parse_state_str(view.state).is_none()
    {
        return None;
    }
    if let Some(oid) = view.base_oid.as_deref()
        && !is_short_or_full_oid(oid)
    {
        return None;
    }

    // Never truncate `others` or `inspection.repositories`; omit the view instead.
    if view.others.len() > MAX_RESUME_OTHERS {
        return None;
    }
    let mut others = Vec::with_capacity(view.others.len());
    for other in &view.others {
        if !valid_id(other) || other == &view.session_id {
            return None;
        }
        others.push(other.as_str());
    }
    others.sort_unstable();
    others.dedup();

    let inspection = encode_inspection(&view.inspection)?;

    if view.addable_repos.len() > MAX_RESUME_ADDABLE {
        return None;
    }
    let mut addable_pairs: Vec<(&'a str, &'a str)> = Vec::with_capacity(view.addable_repos.len());
    for (handle, path) in &view.addable_repos {
        if !is_valid_repo_handle(handle)
            || used_handles.contains(handle.as_str())
            || !valid_addable_path(path)
        {
            return None;
        }
        addable_pairs.push((handle.as_str(), path.as_str()));
    }
    addable_pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));

    let mut obj = Map::new();
    obj.insert("id".to_owned(), json!(row_id));
    obj.insert("sessionId".to_owned(), json!(view.session_id));
    obj.insert("projectPath".to_owned(), json!(view.project_path));
    obj.insert("version".to_owned(), json!(view.version));
    obj.insert("branch".to_owned(), json!(view.branch));
    obj.insert("path".to_owned(), json!(view.path));
    obj.insert("base".to_owned(), json!(view.base));
    if let Some(oid) = view.base_oid.as_deref() {
        obj.insert("baseOid".to_owned(), json!(oid));
    }
    obj.insert("state".to_owned(), json!(view.state));
    obj.insert("others".to_owned(), json!(others));
    obj.insert("inspection".to_owned(), inspection);

    let handles: Vec<&'a str> = addable_pairs.iter().map(|(h, _)| *h).collect();
    if !addable_pairs.is_empty() {
        let encoded_addable: Vec<Value> = addable_pairs
            .into_iter()
            .map(|(h, p)| json!([h, p]))
            .collect();
        obj.insert("addable".to_owned(), Value::Array(encoded_addable));
    }
    Some((Value::Object(obj), handles))
}

fn encode_inspection(insp: &WorktreeInspection) -> Option<Value> {
    if insp.repositories.len() > MAX_RESUME_REPOSITORIES {
        return None;
    }
    let uncommitted = u32::try_from(insp.uncommitted).ok()?;
    let unpushed = u32::try_from(insp.unpushed).ok()?;
    let head = match insp.head.as_deref() {
        None => Value::Null,
        Some(h) if is_short_or_full_oid(h) => json!(h),
        Some(_) => return None,
    };

    let mut obj = Map::new();
    obj.insert("exists".to_owned(), json!(insp.exists));
    obj.insert("branchExists".to_owned(), json!(insp.branch_exists));
    obj.insert("head".to_owned(), head);
    obj.insert("uncommitted".to_owned(), json!(uncommitted));
    obj.insert("unpushed".to_owned(), json!(unpushed));
    obj.insert("merged".to_owned(), json!(insp.merged));
    if let Some(checkout) = insp.checkout.as_deref() {
        if !is_full_oid(checkout) {
            return None;
        }
        obj.insert("checkout".to_owned(), json!(checkout));
    }
    if insp.unsaved_head {
        obj.insert("unsavedHead".to_owned(), Value::Bool(true));
    }
    if insp.unlisted {
        obj.insert("unlisted".to_owned(), Value::Bool(true));
    }
    if !insp.repositories.is_empty() {
        let mut repos = Vec::with_capacity(insp.repositories.len());
        let mut seen_paths = HashSet::with_capacity(insp.repositories.len());
        for entry in &insp.repositories {
            if !valid_path_field(&entry.repo)
                || !valid_path_field(&entry.path)
                || !seen_paths.insert(entry.path.as_str())
            {
                return None;
            }
            let r_uncommitted = u32::try_from(entry.uncommitted).ok()?;
            let r_unpushed = u32::try_from(entry.unpushed).ok()?;
            let r_head = match entry.head.as_deref() {
                None => Value::Null,
                Some(h) if is_short_or_full_oid(h) => json!(h),
                Some(_) => return None,
            };
            let mut r_obj = Map::new();
            r_obj.insert("repo".to_owned(), json!(entry.repo));
            r_obj.insert("path".to_owned(), json!(entry.path));
            r_obj.insert("exists".to_owned(), json!(entry.exists));
            r_obj.insert("branchExists".to_owned(), json!(entry.branch_exists));
            r_obj.insert("head".to_owned(), r_head);
            r_obj.insert("uncommitted".to_owned(), json!(r_uncommitted));
            r_obj.insert("unpushed".to_owned(), json!(r_unpushed));
            r_obj.insert("merged".to_owned(), json!(entry.merged));
            if let Some(checkout) = entry.checkout.as_deref() {
                if !is_full_oid(checkout) {
                    return None;
                }
                r_obj.insert("checkout".to_owned(), json!(checkout));
            }
            if entry.unsaved_head {
                r_obj.insert("unsavedHead".to_owned(), Value::Bool(true));
            }
            if entry.unlisted {
                r_obj.insert("unlisted".to_owned(), Value::Bool(true));
            }
            repos.push(Value::Object(r_obj));
        }
        obj.insert("repositories".to_owned(), Value::Array(repos));
    }
    Some(Value::Object(obj))
}

pub(super) fn parse_resume(value: &Value) -> Result<ParsedResume, &'static str> {
    let encoded_len = serde_json::to_vec(value)
        .map_err(|_| "invalid_resume")?
        .len();
    if encoded_len > MAX_RESUME_BYTES {
        return Err("invalid_resume");
    }

    let raw = value.as_object().ok_or("invalid_resume")?;
    assert_exact_keys(raw, TOP_KEYS)?;

    if raw.get("v").and_then(parse_u32) != Some(RESUME_VERSION) {
        return Err("invalid_resume");
    }
    let next_version = raw
        .get("nextVersion")
        .and_then(parse_u32)
        .filter(|&v| v >= 1)
        .ok_or("invalid_resume")?;

    let mut views = HashMap::new();
    let mut seen_versions = HashSet::new();
    let mut seen_handles = HashSet::new();

    if let Some(views_val) = raw.get("views") {
        let arr = views_val.as_array().ok_or("invalid_resume")?;
        if arr.len() > MAX_RESUME_VIEWS {
            return Err("invalid_resume");
        }
        for item in arr {
            let (row_id, view) =
                parse_view(item, next_version, &mut seen_versions, &mut seen_handles)?;
            if views.insert(row_id, view).is_some() {
                return Err("invalid_resume");
            }
        }
    }

    Ok(ParsedResume {
        next_version,
        views,
    })
}

fn parse_view(
    value: &Value,
    next_version: u32,
    seen_versions: &mut HashSet<u32>,
    seen_handles: &mut HashSet<String>,
) -> Result<(usize, BoundView), &'static str> {
    let raw = value.as_object().ok_or("invalid_resume")?;
    assert_exact_keys(raw, VIEW_KEYS)?;

    let row_id = raw.get("id").and_then(parse_u32).ok_or("invalid_resume")?;
    let row_id = usize::try_from(row_id).map_err(|_| "invalid_resume")?;

    let session_id = raw
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let project_path = raw
        .get("projectPath")
        .and_then(Value::as_str)
        .filter(|s| valid_path_field(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let version = raw
        .get("version")
        .and_then(parse_u32)
        .filter(|&v| v >= 1 && v < next_version)
        .ok_or("invalid_resume")?;
    if !seen_versions.insert(version) {
        return Err("invalid_resume");
    }

    let branch = raw
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| valid_branch(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let path = raw
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| valid_path_field(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let base = raw
        .get("base")
        .and_then(Value::as_str)
        .filter(|s| valid_base(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let base_oid = match raw.get("baseOid") {
        None => None,
        Some(val) => {
            let s = val
                .as_str()
                .filter(|s| is_short_or_full_oid(s))
                .ok_or("invalid_resume")?;
            Some(s.to_owned())
        }
    };
    let state = raw
        .get("state")
        .and_then(Value::as_str)
        .and_then(parse_state_str)
        .ok_or("invalid_resume")?;

    let others_arr = raw
        .get("others")
        .and_then(Value::as_array)
        .ok_or("invalid_resume")?;
    if others_arr.len() > MAX_RESUME_OTHERS {
        return Err("invalid_resume");
    }
    let mut others = Vec::with_capacity(others_arr.len());
    let mut seen_others = HashSet::with_capacity(others_arr.len());
    for entry in others_arr {
        let s = entry
            .as_str()
            .filter(|s| valid_id(s) && *s != session_id.as_str())
            .ok_or("invalid_resume")?;
        if !seen_others.insert(s) {
            return Err("invalid_resume");
        }
        others.push(s.to_owned());
    }
    others.sort();

    let inspection = parse_inspection(raw.get("inspection").ok_or("invalid_resume")?)?;

    let mut addable_repos = HashMap::new();
    if let Some(addable_val) = raw.get("addable") {
        let arr = addable_val.as_array().ok_or("invalid_resume")?;
        if arr.len() > MAX_RESUME_ADDABLE {
            return Err("invalid_resume");
        }
        for pair in arr {
            let tuple = pair.as_array().ok_or("invalid_resume")?;
            if tuple.len() != 2 {
                return Err("invalid_resume");
            }
            let handle = tuple[0]
                .as_str()
                .filter(|s| is_valid_repo_handle(s))
                .ok_or("invalid_resume")?;
            let repo_path = tuple[1]
                .as_str()
                .filter(|s| valid_addable_path(s))
                .ok_or("invalid_resume")?;
            if !seen_handles.insert(handle.to_owned()) {
                return Err("invalid_resume");
            }
            addable_repos.insert(handle.to_owned(), repo_path.to_owned());
        }
    }

    Ok((
        row_id,
        BoundView {
            session_id,
            project_path,
            version,
            branch,
            path,
            base,
            base_oid,
            state,
            others,
            inspection,
            addable_repos,
            restored: true,
        },
    ))
}

fn parse_inspection(value: &Value) -> Result<WorktreeInspection, &'static str> {
    let raw = value.as_object().ok_or("invalid_resume")?;
    assert_exact_keys(raw, INSPECTION_KEYS)?;

    let exists = raw
        .get("exists")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let branch_exists = raw
        .get("branchExists")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let head = parse_nullable_oid(raw.get("head").ok_or("invalid_resume")?)?;
    let uncommitted = raw
        .get("uncommitted")
        .and_then(parse_u32)
        .ok_or("invalid_resume")? as usize;
    let unpushed = raw
        .get("unpushed")
        .and_then(parse_u32)
        .ok_or("invalid_resume")? as usize;
    let merged = raw
        .get("merged")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let checkout = parse_optional_full_oid(raw.get("checkout"))?;
    let unsaved_head = parse_optional_true(raw.get("unsavedHead"))?;
    let unlisted = parse_optional_true(raw.get("unlisted"))?;

    let mut repositories = Vec::new();
    if let Some(repos_val) = raw.get("repositories") {
        let arr = repos_val.as_array().ok_or("invalid_resume")?;
        if arr.is_empty() || arr.len() > MAX_RESUME_REPOSITORIES {
            return Err("invalid_resume");
        }
        let mut seen_paths = HashSet::with_capacity(arr.len());
        for entry in arr {
            let repo_insp = parse_repo_inspection(entry)?;
            if !seen_paths.insert(repo_insp.path.clone()) {
                return Err("invalid_resume");
            }
            repositories.push(repo_insp);
        }
    }

    Ok(WorktreeInspection {
        exists,
        branch_exists,
        head,
        uncommitted,
        unpushed,
        merged,
        checkout,
        unsaved_head,
        unlisted,
        repositories,
    })
}

fn parse_repo_inspection(value: &Value) -> Result<WorktreeRepoInspection, &'static str> {
    let raw = value.as_object().ok_or("invalid_resume")?;
    assert_exact_keys(raw, REPO_INSPECTION_KEYS)?;

    let repo = raw
        .get("repo")
        .and_then(Value::as_str)
        .filter(|s| valid_path_field(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let path = raw
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| valid_path_field(s))
        .ok_or("invalid_resume")?
        .to_owned();
    let exists = raw
        .get("exists")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let branch_exists = raw
        .get("branchExists")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let head = parse_nullable_oid(raw.get("head").ok_or("invalid_resume")?)?;
    let uncommitted = raw
        .get("uncommitted")
        .and_then(parse_u32)
        .ok_or("invalid_resume")? as usize;
    let unpushed = raw
        .get("unpushed")
        .and_then(parse_u32)
        .ok_or("invalid_resume")? as usize;
    let merged = raw
        .get("merged")
        .and_then(Value::as_bool)
        .ok_or("invalid_resume")?;
    let checkout = parse_optional_full_oid(raw.get("checkout"))?;
    let unsaved_head = parse_optional_true(raw.get("unsavedHead"))?;
    let unlisted = parse_optional_true(raw.get("unlisted"))?;

    Ok(WorktreeRepoInspection {
        repo,
        path,
        exists,
        branch_exists,
        head,
        uncommitted,
        unpushed,
        merged,
        checkout,
        unsaved_head,
        unlisted,
    })
}

fn assert_exact_keys(raw: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in raw.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("invalid_resume");
        }
    }
    Ok(())
}

fn parse_state_str(value: &str) -> Option<&'static str> {
    match value {
        "creating" => Some("creating"),
        "setup" => Some("setup"),
        "setup-failed" => Some("setup-failed"),
        "ready" => Some("ready"),
        "missing" => Some("missing"),
        "removed" => Some("removed"),
        "gone" => Some("gone"),
        _ => None,
    }
}

fn parse_nullable_oid(value: &Value) -> Result<Option<String>, &'static str> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) if is_short_or_full_oid(s) => Ok(Some(s.clone())),
        _ => Err("invalid_resume"),
    }
}

fn parse_optional_full_oid(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::String(s)) if is_full_oid(s) => Ok(Some(s.clone())),
        _ => Err("invalid_resume"),
    }
}

fn parse_optional_true(value: Option<&Value>) -> Result<bool, &'static str> {
    match value {
        None => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        _ => Err("invalid_resume"),
    }
}

fn is_short_or_full_oid(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_full_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_control_char(s)
}

fn valid_branch(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_BRANCH_BYTES && !has_control_char(s)
}

fn valid_base(s: &str) -> bool {
    s.len() <= MAX_BRANCH_BYTES && !has_control_char(s)
}

fn valid_path_field(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_PATH_BYTES && !has_control_char(s)
}

fn valid_addable_path(s: &str) -> bool {
    valid_path_field(s) && !has_parent_dir_segment(s)
}
