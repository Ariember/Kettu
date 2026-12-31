//! Local profile first-visit link-digest storage (`<profile>/browser-visits.json`).
//!
//! Mirrors `native/desktop/preview/live-site-visits.ts`. Stores only SHA-256
//! digests of normalized hosts and sites; never leaks paths or secrets and
//! uses atomic persistence.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::is_regular_single_link_file;
use super::persist::{REQUEST_FAILED, write_file_atomic};

const VISITS_FILE_NAME: &str = "browser-visits.json";
const MAX_VISITS: usize = 200;
const MAX_FILE_BYTES: u64 = 40 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Visit {
    host: String,
    site: String,
}

fn is_digest(value: &Value) -> Option<&str> {
    let s = value.as_str()?;
    (s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(s)
}

fn parse_visit(value: &Value) -> Option<Visit> {
    let obj = value.as_object()?;
    if obj.len() != 2 {
        return None;
    }
    let host = is_digest(obj.get("host")?)?;
    let site = is_digest(obj.get("site")?)?;
    Some(Visit {
        host: host.to_owned(),
        site: site.to_owned(),
    })
}

fn read_visits(file: &Path) -> Result<Vec<Visit>, &'static str> {
    let lmeta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let opened = match File::open(file) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = opened.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_FILE_BYTES) as usize);
    opened
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let parsed: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let arr = parsed.as_array().ok_or(REQUEST_FAILED)?;
    if arr.len() > MAX_VISITS {
        return Err(REQUEST_FAILED);
    }
    let mut seen_hosts = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let entry = parse_visit(item).ok_or(REQUEST_FAILED)?;
        if !seen_hosts.insert(entry.host.clone()) {
            return Err(REQUEST_FAILED);
        }
        out.push(entry);
    }
    Ok(out)
}

fn visits_to_json(visits: &[Visit]) -> Value {
    Value::Array(
        visits
            .iter()
            .map(|v| json!({ "host": v.host, "site": v.site }))
            .collect(),
    )
}

pub(super) fn handle_site_visits(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let count = data.len();
    let op = data.get("op").and_then(Value::as_str);
    let file = profile.join(VISITS_FILE_NAME);

    if count == 2 && op == Some("load") {
        let visits = read_visits(&file)?;
        return Ok((json!({ "visits": visits_to_json(&visits) }), None));
    }

    let next: Vec<Visit> = if count == 3
        && op == Some("opened")
        && let Some(entry) = data.get("visit").and_then(parse_visit)
    {
        let mut records = read_visits(&file)?;
        records.retain(|r| r.host != entry.host);
        records.push(entry);
        if records.len() > MAX_VISITS {
            let drop_count = records.len() - MAX_VISITS;
            records.drain(..drop_count);
        }
        records
    } else if count == 3
        && op == Some("forget")
        && let Some(site) = data.get("site").and_then(is_digest)
    {
        let mut records = read_visits(&file)?;
        records.retain(|r| r.site != site);
        records
    } else if count == 3 && op == Some("clear") && data.get("confirm") == Some(&Value::Bool(true)) {
        // Confirmed reset can repair a corrupt file without parsing its contents.
        Vec::new()
    } else {
        return Err("invalid_request");
    };

    let serialized = serde_json::to_string(&visits_to_json(&next)).map_err(|_| REQUEST_FAILED)?;
    write_file_atomic(&file, serialized.as_bytes())?;
    Ok((json!({ "saved": true }), None))
}
