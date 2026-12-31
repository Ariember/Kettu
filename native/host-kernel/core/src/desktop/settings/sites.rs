//! Local `browserSites`, `removeBrowserSite`, `broughtSites`, and
//! `removeBroughtSite` handlers backed by `<profile>/state/browser-origins.json`
//! and `<profile>/state/brought-sign-ins.json`.
//!
//! Mirrors `native/desktop/preview/live-browser-sites.ts` and
//! `native/desktop/preview/live-desktop-preferences-brought.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use super::persist::{REQUEST_FAILED, write_file_atomic};
use super::{
    has_control_char, is_absolute_stored_path, is_regular_single_link_file, is_symlink_or_reparse,
    json_i64, json_i64_opt, utf16_len,
};

const BROWSER_ORIGINS_FILE: &str = "browser-origins.json";
const BROUGHT_SIGN_INS_FILE: &str = "brought-sign-ins.json";
const MAX_SITE_FILE_BYTES: u64 = 512 * 1024;
const MAX_BROUGHT_SITES: usize = 2_000;
const MAX_BROUGHT_NAME_CHARS: usize = 200;
const MAX_BROUGHT_SITE_CHARS: usize = 255;
const MAX_ORIGIN_CHARS: usize = 2_048;
const MAX_PROJECT_PATH_CHARS: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
struct BrowserSiteRow {
    origin: String,
    projects: Vec<String>,
}

#[derive(Default)]
struct BrowserSitesState {
    revision: u64,
    rows: Vec<BrowserSiteRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BroughtSiteRow {
    site: String,
    browser: String,
    profile: String,
    at: u64,
}

#[derive(Default)]
struct BroughtSitesState {
    revision: u64,
    rows: Vec<BroughtSiteRow>,
}

fn browser_sites_cache() -> &'static Mutex<HashMap<PathBuf, BrowserSitesState>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, BrowserSitesState>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn brought_sites_cache() -> &'static Mutex<HashMap<PathBuf, BroughtSitesState>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, BroughtSitesState>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn check_state_store_file(profile: &Path, file_name: &str) -> Result<PathBuf, &'static str> {
    if !profile.is_absolute() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("operation_restricted");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    let path = state_dir.join(file_name);
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    Ok(path)
}

fn read_checked_site_json(path: &Path) -> Result<Option<Value>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_SITE_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_SITE_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_SITE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_SITE_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(trimmed)
        .map(Some)
        .map_err(|_| REQUEST_FAILED)
}

fn is_valid_canonical_origin(origin: &str) -> bool {
    if origin.is_empty()
        || utf16_len(origin) > MAX_ORIGIN_CHARS
        || !origin.is_ascii()
        || origin.bytes().any(|b| b <= 0x20 || b >= 0x7f)
    {
        return false;
    }
    let (scheme, rest, default_port) = if let Some(rest) = origin.strip_prefix("https://") {
        ("https", rest, 443u16)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        ("http", rest, 80u16)
    } else {
        return false;
    };
    let _ = scheme;
    if rest.is_empty() || rest.contains(['/', '\\', '?', '#', '@', ' ', '\t', '\r', '\n']) {
        return false;
    }
    if let Some(bracket_rest) = rest.strip_prefix('[') {
        let Some((addr_str, after)) = bracket_rest.split_once(']') else {
            return false;
        };
        let Ok(addr) = addr_str.parse::<Ipv6Addr>() else {
            return false;
        };
        if addr.to_string() != addr_str {
            return false;
        }
        if after.is_empty() {
            return true;
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return false;
        };
        return is_canonical_non_default_port(port_str, default_port);
    }
    if rest.contains(['[', ']']) {
        return false;
    }
    let (host, port_opt) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if host.is_empty()
        || host != host.to_ascii_lowercase()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.'))
    {
        return false;
    }
    match port_opt {
        None => true,
        Some(port_str) => is_canonical_non_default_port(port_str, default_port),
    }
}

fn is_canonical_non_default_port(port_str: &str, default_port: u16) -> bool {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    port != default_port && port.to_string() == port_str
}

fn origin_label(origin: &str) -> &str {
    if let Some(pos) = origin.find("://")
        && origin[..pos].bytes().all(|b| b.is_ascii_lowercase())
        && pos > 0
    {
        let rest = &origin[pos + 3..];
        if !rest.is_empty() {
            return rest;
        }
    }
    origin
}

fn project_basename(project: &str) -> &str {
    let trimmed = project.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return project;
    }
    if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return project;
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|seg| !seg.is_empty())
        .unwrap_or(project)
}

fn parse_browser_grants(value: &Value) -> Result<BTreeMap<String, Vec<String>>, &'static str> {
    let obj = value.as_object().ok_or(REQUEST_FAILED)?;
    if obj.len() != 2 || json_i64_opt(obj.get("version")) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let projects_obj = obj
        .get("projects")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut grants = BTreeMap::new();
    for (project, origins_val) in projects_obj {
        if !is_absolute_stored_path(project)
            || has_control_char(project)
            || utf16_len(project) > MAX_PROJECT_PATH_CHARS
        {
            return Err(REQUEST_FAILED);
        }
        let arr = origins_val.as_array().ok_or(REQUEST_FAILED)?;
        let mut seen = HashSet::with_capacity(arr.len());
        let mut deduped = Vec::with_capacity(arr.len());
        for item in arr {
            let origin = item.as_str().ok_or(REQUEST_FAILED)?;
            if !is_valid_canonical_origin(origin) {
                return Err(REQUEST_FAILED);
            }
            if seen.insert(origin.to_owned()) {
                deduped.push(origin.to_owned());
            }
        }
        grants.insert(project.clone(), deduped);
    }
    Ok(grants)
}

fn group_browser_sites(grants: &BTreeMap<String, Vec<String>>) -> Vec<BrowserSiteRow> {
    let mut order: Vec<String> = Vec::new();
    let mut by_origin: HashMap<String, Vec<String>> = HashMap::new();
    for (project, origins) in grants {
        for origin in origins {
            let entry = by_origin.entry(origin.clone()).or_insert_with(|| {
                order.push(origin.clone());
                Vec::new()
            });
            entry.push(project.clone());
        }
    }
    order
        .into_iter()
        .map(|origin| {
            let projects = by_origin.remove(&origin).unwrap_or_default();
            BrowserSiteRow { origin, projects }
        })
        .collect()
}

pub(super) fn handle_browser_sites(
    profile: &Path,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let remove = action == "removeBrowserSite";
    for key in data.keys() {
        let allowed = if remove {
            matches!(key.as_str(), "action" | "revision" | "index")
        } else {
            key == "action"
        };
        if !allowed {
            return Err("unexpected_field");
        }
    }

    let file = check_state_store_file(profile, BROWSER_ORIGINS_FILE)?;
    let mut grants = match read_checked_site_json(&file)? {
        Some(doc) => parse_browser_grants(&doc)?,
        None => BTreeMap::new(),
    };

    let mut guard = browser_sites_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = guard.entry(profile.to_path_buf()).or_default();

    let mut removed_label: Option<String> = None;
    if remove {
        let index = data
            .get("index")
            .and_then(json_i64)
            .and_then(|n| usize::try_from(n).ok());
        let rev = data
            .get("revision")
            .and_then(json_i64)
            .and_then(|n| u64::try_from(n).ok());
        let Some(row) = index.and_then(|i| state.rows.get(i)).cloned() else {
            return Err("operation_restricted");
        };
        if rev != Some(state.revision) {
            return Err("operation_restricted");
        }
        let current_rows = group_browser_sites(&grants);
        let current_match = current_rows.iter().find(|site| site.origin == row.origin);
        if current_match.is_none_or(|site| site.projects != row.projects) {
            return Err("operation_restricted");
        }
        for project in &row.projects {
            if let Some(origins) = grants.get_mut(project) {
                origins.retain(|o| o != &row.origin);
                if origins.is_empty() {
                    grants.remove(project);
                }
            }
        }
        let _ = check_state_store_file(profile, BROWSER_ORIGINS_FILE)?;
        let mut projects_map = Map::with_capacity(grants.len());
        for (project, origins) in &grants {
            projects_map.insert(
                project.clone(),
                Value::Array(origins.iter().cloned().map(Value::String).collect()),
            );
        }
        let mut text = serde_json::to_string(&json!({
            "version": 1,
            "projects": projects_map,
        }))
        .map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        write_file_atomic(&file, text.as_bytes())?;
        removed_label = Some(origin_label(&row.origin).to_owned());
    }

    state.rows = group_browser_sites(&grants);
    state.revision = state.revision.saturating_add(1);
    let sites_wire: Vec<Value> = state
        .rows
        .iter()
        .map(|row| {
            json!({
                "name": origin_label(&row.origin),
                "projects": row
                    .projects
                    .iter()
                    .map(|p| Value::String(project_basename(p).to_owned()))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();

    let mut reply = Map::new();
    reply.insert("revision".into(), Value::from(state.revision));
    if let Some(removed) = removed_label {
        reply.insert("removed".into(), Value::String(removed));
    }
    reply.insert("sites".into(), Value::Array(sites_wire));
    Ok((Value::Object(reply), None))
}

fn is_valid_brought_site(site: &str) -> bool {
    if site.is_empty() || utf16_len(site) > MAX_BROUGHT_SITE_CHARS {
        return false;
    }
    if site.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '?' | '#' | '@')
    }) {
        return false;
    }
    if site != site.to_lowercase() {
        return false;
    }
    if site.starts_with('.') || site.ends_with('.') || site.contains("..") {
        return false;
    }
    site.contains('.')
}

fn is_sign_in_browser_id(browser: &str) -> bool {
    matches!(
        browser,
        "chrome" | "edge" | "brave" | "arc" | "firefox" | "safari"
    )
}

fn parse_brought_sites(value: &Value) -> Result<Vec<BroughtSiteRow>, &'static str> {
    let obj = value.as_object().ok_or(REQUEST_FAILED)?;
    if obj.len() != 2 || json_i64_opt(obj.get("version")) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let arr = obj
        .get("sites")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let mut by_site: HashMap<String, BroughtSiteRow> = HashMap::with_capacity(arr.len());
    for item in arr {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        let site = rec
            .get("site")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if !is_valid_brought_site(site) {
            return Err(REQUEST_FAILED);
        }
        let browser = rec
            .get("browser")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if !is_sign_in_browser_id(browser) {
            return Err(REQUEST_FAILED);
        }
        let profile_name = rec
            .get("profile")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if utf16_len(profile_name) > MAX_BROUGHT_NAME_CHARS || has_control_char(profile_name) {
            return Err(REQUEST_FAILED);
        }
        let at_i64 = rec.get("at").and_then(json_i64).ok_or(REQUEST_FAILED)?;
        if at_i64 < 0 {
            return Err(REQUEST_FAILED);
        }
        let at = at_i64 as u64;
        let replace = by_site.get(site).is_none_or(|prev| prev.at < at);
        if replace {
            by_site.insert(
                site.to_owned(),
                BroughtSiteRow {
                    site: site.to_owned(),
                    browser: browser.to_owned(),
                    profile: profile_name.to_owned(),
                    at,
                },
            );
        }
    }
    let mut rows: Vec<BroughtSiteRow> = by_site.into_values().collect();
    rows.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.site.cmp(&b.site)));
    rows.truncate(MAX_BROUGHT_SITES);
    Ok(rows)
}

pub(super) fn handle_brought_sites(
    profile: &Path,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let remove = action == "removeBroughtSite";
    for key in data.keys() {
        let allowed = if remove {
            matches!(key.as_str(), "action" | "revision" | "site")
        } else {
            key == "action"
        };
        if !allowed {
            return Err("unexpected_field");
        }
    }

    let file = check_state_store_file(profile, BROUGHT_SIGN_INS_FILE)?;
    let current = match read_checked_site_json(&file)? {
        Some(doc) => parse_brought_sites(&doc)?,
        None => Vec::new(),
    };

    let mut guard = brought_sites_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = guard.entry(profile.to_path_buf()).or_default();

    let mut removed_site: Option<String> = None;
    if remove {
        let site = data
            .get("site")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if !is_valid_brought_site(site) {
            return Err("invalid_request");
        }
        let rev = data
            .get("revision")
            .and_then(json_i64)
            .and_then(|n| u64::try_from(n).ok());
        if rev != Some(state.revision) {
            return Err("operation_restricted");
        }
        if !state.rows.iter().any(|entry| entry.site == site) {
            return Err("not_found");
        }
        let current_len = current.len();
        let remaining: Vec<BroughtSiteRow> = current
            .into_iter()
            .filter(|entry| entry.site != site)
            .collect();
        if remaining.len() == current_len {
            return Err("operation_restricted");
        }
        let _ = check_state_store_file(profile, BROUGHT_SIGN_INS_FILE)?;
        let serialized_sites: Vec<Value> = remaining
            .iter()
            .map(|entry| {
                json!({
                    "site": entry.site,
                    "browser": entry.browser,
                    "profile": entry.profile,
                    "at": entry.at,
                })
            })
            .collect();
        let mut text = serde_json::to_string(&json!({
            "version": 1,
            "sites": serialized_sites,
        }))
        .map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        write_file_atomic(&file, text.as_bytes())?;
        removed_site = Some(site.to_owned());
        state.rows = remaining;
    } else {
        state.rows = current;
    }

    state.revision = state.revision.saturating_add(1);
    let sites_wire: Vec<Value> = state
        .rows
        .iter()
        .map(|entry| {
            json!({
                "site": entry.site,
                "browser": entry.browser,
                "profile": entry.profile,
                "at": entry.at,
            })
        })
        .collect();

    let mut reply = Map::new();
    reply.insert("revision".into(), Value::from(state.revision));
    if let Some(removed) = removed_site {
        reply.insert("removed".into(), Value::String(removed));
    }
    reply.insert("sites".into(), Value::Array(sites_wire));
    Ok((Value::Object(reply), None))
}
