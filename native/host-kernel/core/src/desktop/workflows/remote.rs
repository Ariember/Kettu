//! Network-backed workflow actions: GitHub URL import/update (`add` url,
//! `update`) and Kettu Marketplace community workflow preview/install
//! (`communityWorkflow`, `addCommunityWorkflow`).

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};

use crate::desktop::publishing::effective_cloud_enabled;
use crate::desktop::publishing::kettu::resolve_kettu_base;

use super::diff::build_review_summary;
use super::format::{Workflow, parse_workflow};
use super::project::{
    MAX_DESC_CHARS, MAX_DISPLAY_CHARS, MAX_PROBLEM_MSG_CHARS, has_forbidden_multiline,
    project_steps, safe_display,
};
use super::state::{
    LibraryRecord, MAX_LIBRARY, OPERATION_RESTRICTED, PendingRecord, REQUEST_FAILED,
    WORKFLOW_FILE_BYTES, WorkflowOrigin, ensure_safe_dir, file_stem_id, is_valid_handle,
    is_valid_listing_id, is_valid_semver, is_valid_sha256, known_tools_from_raw,
    list_workflow_file_names, load_workflows_file, now_ms, pending_file_of, remove_file_if_exists,
    save_workflows_file, sha256_hex, workflows_dir, write_atomic_bytes, write_new_exclusive,
};
use super::{
    DiskRead, evaluate_entry, handle_approve, mark_replaced, publish_new_workflow_file,
    read_one_workflow, refresh_after_mutation,
};

const FETCH_TIMEOUT_SECS: u64 = 15;
const MAX_MARKET_META_BYTES: usize = 512 * 1024;
const WORKFLOW_FILE_NAME: &str = "workflow.yaml";

/// Converts a GitHub file or raw URL into its canonical `raw.githubusercontent.com`
/// address, or returns `None` for any non-GitHub or malformed URL.
pub(super) fn github_raw_url(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let parts: Vec<&str> = url.path_segments()?.filter(|seg| !seg.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == "..") {
        return None;
    }
    if host == "raw.githubusercontent.com" && parts.len() >= 4 {
        return Some(format!(
            "https://raw.githubusercontent.com/{}",
            parts.join("/")
        ));
    }
    if host == "github.com" && parts.len() >= 5 && parts[2] == "blob" {
        let mut rebuilt = Vec::with_capacity(parts.len() - 1);
        rebuilt.push(parts[0]);
        rebuilt.push(parts[1]);
        rebuilt.extend_from_slice(&parts[3..]);
        return Some(format!(
            "https://raw.githubusercontent.com/{}",
            rebuilt.join("/")
        ));
    }
    None
}

fn build_http_client() -> Result<Client, &'static str> {
    Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .build()
        .map_err(|_| REQUEST_FAILED)
}

fn read_bounded_response(
    mut resp: reqwest::blocking::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, Option<String>), &'static str> {
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("auth_required");
    }
    if status.as_u16() == 404 {
        return Err("not_found");
    }
    if !status.is_success() {
        return Err(REQUEST_FAILED);
    }
    let header_sha = resp
        .headers()
        .get("x-content-sha256")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase());
    let mut bytes = Vec::new();
    resp.by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() > max_bytes {
        return Err("text_too_long");
    }
    Ok((bytes, header_sha))
}

fn download_text(client: &Client, url: &str, max_bytes: usize) -> Result<String, &'static str> {
    let resp = client
        .get(url)
        .header(USER_AGENT, "Oinas")
        .header(ACCEPT, "text/plain, application/x-yaml, */*")
        .send()
        .map_err(|_| REQUEST_FAILED)?;
    let (bytes, _) = read_bounded_response(resp, max_bytes)?;
    let text = String::from_utf8(bytes).map_err(|_| "invalid_request")?;
    if has_forbidden_multiline(&text) {
        return Err("invalid_request");
    }
    Ok(text)
}

fn fetch_json(client: &Client, url: &str) -> Result<Value, &'static str> {
    let resp = client
        .get(url)
        .header(USER_AGENT, "Oinas")
        .header(ACCEPT, "application/json")
        .send()
        .map_err(|_| REQUEST_FAILED)?;
    let (bytes, _) = read_bounded_response(resp, MAX_MARKET_META_BYTES)?;
    serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StageOutcome {
    Same,
    Staged,
    Replaced,
}

/// Mirrors `WorkflowLibrary::replaceOrStage` in `src/agent-host/workflow/library.ts`.
fn replace_or_stage(
    profile: &Path,
    workflow_id: &str,
    record: &mut LibraryRecord,
    text: &str,
    origin: Option<WorkflowOrigin>,
    now: i64,
) -> Result<StageOutcome, &'static str> {
    let next_hash = sha256_hex(text.as_bytes());
    let current = read_one_workflow(profile, workflow_id, None)?;
    let gone = current.text.is_none() && current.problems.is_empty();
    let untouched = record.approved.is_none() && record.installed.as_deref() == Some(&current.hash);

    if gone || (untouched && next_hash != current.hash) {
        let dir = workflows_dir(profile);
        ensure_safe_dir(&dir)?;
        if gone {
            match write_new_exclusive(&current.file, text.as_bytes()) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err("conflict");
                }
                Err(_) => return Err(REQUEST_FAILED),
            }
        } else {
            write_atomic_bytes(&current.file, text.as_bytes())?;
        }
        if record.pending.take().is_some() {
            let _ = remove_file_if_exists(&pending_file_of(profile, workflow_id));
        }
        record.kept = None;
        record.origin = origin;
        record.installed = Some(next_hash);
        mark_replaced(record, text, now);
        return Ok(StageOutcome::Replaced);
    }

    let baseline = record.installed.as_deref().or(record.approved.as_deref());
    if next_hash == current.hash || baseline == Some(next_hash.as_str()) {
        if record.pending.take().is_some() {
            let _ = remove_file_if_exists(&pending_file_of(profile, workflow_id));
        }
        if next_hash == current.hash {
            record.kept = None;
        }
        record.origin = origin;
        record.installed = Some(next_hash);
        return Ok(StageOutcome::Same);
    }

    if record.kept.as_ref().map(|k| k.hash.as_str()) == Some(next_hash.as_str()) {
        if record.pending.take().is_some() {
            let _ = remove_file_if_exists(&pending_file_of(profile, workflow_id));
        }
        if let Some(ref mut kept) = record.kept {
            kept.origin = origin;
        }
        return Ok(StageOutcome::Same);
    }

    write_atomic_bytes(&pending_file_of(profile, workflow_id), text.as_bytes())?;
    let at = match record.pending.as_ref() {
        Some(p) if p.hash == next_hash => p.at,
        _ => now,
    };
    record.pending = Some(PendingRecord {
        hash: next_hash,
        origin,
        at,
    });
    Ok(StageOutcome::Staged)
}

pub(super) fn handle_add_url(
    profile: &Path,
    raw: &Value,
    url: &str,
) -> Result<Value, &'static str> {
    let raw_url = github_raw_url(url).ok_or("invalid_request")?;
    let mut state = load_workflows_file(profile)?;
    let existing = list_workflow_file_names(profile)?;
    let count: HashSet<String> = existing.iter().filter_map(|f| file_stem_id(f)).collect();
    if count.len() >= MAX_LIBRARY {
        return Err(OPERATION_RESTRICTED);
    }

    let client = build_http_client()?;
    let text = download_text(&client, &raw_url, WORKFLOW_FILE_BYTES)?;
    if text.trim().is_empty() {
        return Err("empty_text");
    }
    let parsed = parse_workflow(&text)?;
    let fallback_stem = raw_url
        .rsplit('/')
        .next()
        .and_then(|f| Path::new(f).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("workflow");
    let slug_name = parsed
        .workflow
        .as_ref()
        .map(|w| w.name.as_str())
        .unwrap_or(fallback_stem);

    let id = publish_new_workflow_file(profile, slug_name, &text)?;
    let now = now_ms();
    let hash = sha256_hex(text.as_bytes());
    state.entries.insert(
        id.clone(),
        LibraryRecord {
            source: "github".to_owned(),
            origin: Some(WorkflowOrigin::Github {
                url: url.to_owned(),
            }),
            added_at: now,
            approved: None,
            approved_at: None,
            changed_hash: None,
            changed_at: None,
            disabled: false,
            pending: None,
            kept: None,
            installed: Some(hash.clone()),
        },
    );
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let read = DiskRead {
        id: id.clone(),
        file: workflows_dir(profile).join(format!("{id}.yaml")),
        text: Some(text),
        workflow: parsed.workflow,
        problems: parsed.problems,
        hash,
        mtime_ms: Some(now),
    };
    let workflow_wire = evaluate_entry(&read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("add".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

pub(super) fn handle_update(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
) -> Result<(Value, bool), &'static str> {
    let state = load_workflows_file(profile)?;
    let record = state.entries.get(workflow_id).ok_or("not_found")?;
    let url = match &record.origin {
        Some(WorkflowOrigin::Github { url }) => url.clone(),
        _ => return Err("invalid_request"),
    };
    let raw_url = github_raw_url(&url).ok_or("invalid_request")?;
    let client = build_http_client()?;
    let text = download_text(&client, &raw_url, WORKFLOW_FILE_BYTES)?;

    let mut state = load_workflows_file(profile)?;
    let current = read_one_workflow(profile, workflow_id, None)?;
    let Some(record) = state.entries.get_mut(workflow_id) else {
        return Err("not_found");
    };
    if !matches!(&record.origin, Some(WorkflowOrigin::Github { url: u }) if u == &url) {
        return Err("not_found");
    }
    let now = now_ms();
    let before_pending = record.pending.as_ref().map(|p| p.hash.clone());
    let origin = record.origin.clone();

    let changed = if current.text.as_deref() == Some(text.as_str()) {
        if record.pending.is_some()
            || record.kept.is_some()
            || record.installed.as_deref() != Some(current.hash.as_str())
        {
            replace_or_stage(profile, workflow_id, record, &text, origin, now)?;
            save_workflows_file(profile, &state)?;
        }
        false
    } else {
        let outcome = replace_or_stage(profile, workflow_id, record, &text, origin, now)?;
        let after_pending = record.pending.as_ref().map(|p| p.hash.clone());
        save_workflows_file(profile, &state)?;
        outcome == StageOutcome::Replaced
            || (outcome == StageOutcome::Staged && after_pending != before_pending)
    };

    let known = known_tools_from_raw(raw);
    let fresh_read = read_one_workflow(profile, workflow_id, None)?;
    let workflow_wire = evaluate_entry(&fresh_read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("update".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    out.insert("changed".into(), Value::Bool(changed));
    refresh_after_mutation(profile, raw, &mut out);
    Ok((Value::Object(out), changed))
}

struct CommunityListingMeta {
    id: String,
    version: String,
    handle: String,
    slug: String,
    official: bool,
}

fn fetch_community_workflow(
    raw: &Value,
    listing_id: &str,
) -> Result<(CommunityListingMeta, String), &'static str> {
    if !is_valid_listing_id(listing_id) {
        return Err("invalid_request");
    }
    if !effective_cloud_enabled(raw)? {
        return Err(OPERATION_RESTRICTED);
    }
    let base = resolve_kettu_base(std::env::var("KETTU_ACCOUNT_URL").ok().as_deref());
    let client = build_http_client()?;

    let listing_url = format!("{base}/api/v1/marketplace/listings/{listing_id}");
    let listing_body = fetch_json(&client, &listing_url)?;
    let listing = listing_body
        .get("listing")
        .and_then(Value::as_object)
        .or_else(|| listing_body.as_object())
        .ok_or(REQUEST_FAILED)?;
    if listing.get("kind").and_then(Value::as_str) != Some("workflow") {
        return Err("invalid_request");
    }
    let version = listing
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| is_valid_semver(v))
        .ok_or(REQUEST_FAILED)?
        .to_owned();
    let handle = listing
        .get("handle")
        .and_then(Value::as_str)
        .filter(|h| is_valid_handle(h))
        .ok_or(REQUEST_FAILED)?
        .to_owned();
    let slug = listing
        .get("slug")
        .and_then(Value::as_str)
        .filter(|s| is_valid_handle(s))
        .ok_or(REQUEST_FAILED)?
        .to_owned();
    let official = listing.get("official").and_then(Value::as_bool) == Some(true);

    let version_url = format!("{base}/api/v1/marketplace/listings/{listing_id}/versions/{version}");
    let version_body = fetch_json(&client, &version_url)?;
    let files = version_body
        .get("files")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let wf_file = files
        .iter()
        .find(|f| f.get("path").and_then(Value::as_str) == Some(WORKFLOW_FILE_NAME))
        .and_then(Value::as_object)
        .ok_or("not_found")?;
    let expected_size = wf_file
        .get("size")
        .and_then(Value::as_u64)
        .ok_or(REQUEST_FAILED)?;
    if expected_size as usize > WORKFLOW_FILE_BYTES {
        return Err("text_too_long");
    }
    let expected_sha = wf_file
        .get("sha256")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|s| is_valid_sha256(s))
        .ok_or(REQUEST_FAILED)?;

    let file_url = format!(
        "{base}/api/v1/marketplace/listings/{listing_id}/versions/{version}/files/{WORKFLOW_FILE_NAME}"
    );
    let resp = client
        .get(&file_url)
        .header(USER_AGENT, "Oinas")
        .header(ACCEPT, "application/octet-stream, text/plain, */*")
        .send()
        .map_err(|_| REQUEST_FAILED)?;
    let (bytes, header_sha) =
        read_bounded_response(resp, (expected_size as usize).min(WORKFLOW_FILE_BYTES))?;
    if bytes.len() as u64 != expected_size {
        return Err(REQUEST_FAILED);
    }
    let actual_sha = sha256_hex(&bytes);
    if actual_sha != expected_sha {
        return Err(REQUEST_FAILED);
    }
    if let Some(ref hsha) = header_sha
        && hsha != &actual_sha
    {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| "invalid_request")?;
    if has_forbidden_multiline(&text) {
        return Err("invalid_request");
    }
    Ok((
        CommunityListingMeta {
            id: listing_id.to_owned(),
            version,
            handle,
            slug,
            official,
        },
        text,
    ))
}

fn project_community_preview(listing_id: &str, wf: &Workflow) -> Value {
    let empty_pins = std::collections::BTreeMap::new();
    let steps = project_steps(Some(wf), &empty_pins);
    let summary = build_review_summary(Some(wf), "pending", None, &empty_pins);
    let name = safe_display(&wf.name, MAX_DISPLAY_CHARS);
    json!({
        "name": if name.is_empty() { listing_id.to_owned() } else { name },
        "shortName": wf.short_name.as_deref().map(|s| safe_display(s, 40)).filter(|s| !s.is_empty()),
        "description": safe_display(&wf.description, MAX_DESC_CHARS),
        "when": wf.when.as_deref().map(|s| safe_display(s, MAX_DESC_CHARS)).filter(|s| !s.is_empty()),
        "format": wf.format,
        "stepCount": steps.len(),
        "sendBackLimit": (wf.send_back_limit >= 1).then_some(wf.send_back_limit),
        "maxRounds": wf.max_rounds.filter(|&n| n >= 1),
        "maxDurationMinutes": wf.max_duration_minutes.filter(|&n| n >= 1),
        "steps": steps,
        "mcpTools": summary["mcpTools"],
        "skills": summary["skills"],
        "remoteHosts": summary["remoteHosts"],
        "agentStepCount": summary["agentStepCount"],
        "humanGateCount": summary["humanGateCount"],
    })
}

pub(super) fn handle_community_workflow(
    profile: &Path,
    raw: &Value,
    listing_id: &str,
) -> Result<Value, &'static str> {
    let (meta, text) = fetch_community_workflow(raw, listing_id)?;
    let parsed = parse_workflow(&text)?;
    let (preview, problem) = match parsed.workflow.as_ref() {
        Some(wf) => (Some(project_community_preview(listing_id, wf)), None),
        None => {
            let msg = parsed
                .problems
                .first()
                .map(|p| {
                    let s = if p.at.is_empty() {
                        p.message.clone()
                    } else {
                        format!("{}: {}", p.at, p.message)
                    };
                    safe_display(&s, MAX_PROBLEM_MSG_CHARS)
                })
                .filter(|s| !s.is_empty());
            (None, msg)
        }
    };

    let state = load_workflows_file(profile)?;
    let mut installed_workflow_id = None;
    let mut installed_version = None;
    for (wf_id, rec) in &state.entries {
        if let Some(WorkflowOrigin::Community {
            listing_id: lid,
            version,
            ..
        }) = &rec.origin
            && lid == listing_id
        {
            installed_workflow_id = Some(wf_id.clone());
            installed_version = Some(version.clone());
            break;
        }
    }

    Ok(json!({
        "action": "communityWorkflow",
        "id": listing_id,
        "version": meta.version,
        "problem": problem,
        "workflow": preview,
        "installedWorkflowId": installed_workflow_id,
        "installedVersion": installed_version,
        "takenDown": false,
    }))
}

pub(super) fn handle_add_community_workflow(
    profile: &Path,
    raw: &Value,
    listing_id: &str,
    approve_requested: bool,
    update: bool,
) -> Result<Value, &'static str> {
    let (meta, text) = fetch_community_workflow(raw, listing_id)?;
    let parsed = parse_workflow(&text)?;
    let Some(wf) = parsed.workflow else {
        return Err("invalid_request");
    };

    let mut state = load_workflows_file(profile)?;
    let origin = WorkflowOrigin::Community {
        listing_id: meta.id.clone(),
        version: meta.version.clone(),
        handle: meta.handle.clone(),
        slug: meta.slug.clone(),
        official: meta.official,
    };
    let now = now_ms();
    let hash = sha256_hex(text.as_bytes());
    let existing_id = state
        .entries
        .iter()
        .find_map(|(id, rec)| match &rec.origin {
            Some(WorkflowOrigin::Community {
                listing_id: lid, ..
            }) if lid == listing_id => Some(id.clone()),
            _ => None,
        });

    let wf_id = if let Some(id) = existing_id {
        let rec = state.entries.get_mut(&id).ok_or("not_found")?;
        replace_or_stage(profile, &id, rec, &text, Some(origin), now)?;
        save_workflows_file(profile, &state)?;
        id
    } else {
        let existing = list_workflow_file_names(profile)?;
        let count: HashSet<String> = existing.iter().filter_map(|f| file_stem_id(f)).collect();
        if count.len() >= MAX_LIBRARY {
            return Err(OPERATION_RESTRICTED);
        }
        let id = publish_new_workflow_file(profile, &wf.name, &text)?;
        state.entries.insert(
            id.clone(),
            LibraryRecord {
                source: "community".to_owned(),
                origin: Some(origin),
                added_at: now,
                approved: None,
                approved_at: None,
                changed_hash: None,
                changed_at: None,
                disabled: false,
                pending: None,
                kept: None,
                installed: Some(hash.clone()),
            },
        );
        save_workflows_file(profile, &state)?;
        id
    };

    // Approve covers a first install only, matching live-workflows.ts.
    let approve = approve_requested && !update;
    let known = known_tools_from_raw(raw);
    let read = read_one_workflow(profile, &wf_id, None)?;
    let entry = evaluate_entry(&read, &state, &known, now);
    let workflow_wire = if approve
        && entry.approval == "pending"
        && entry.edited != Some(true)
        && entry.pending.is_none()
        && entry.problems.is_empty()
        && entry.hash == hash
    {
        match handle_approve(profile, raw, &wf_id, &hash) {
            Ok(approved) => approved["workflow"].clone(),
            Err(_) => entry.to_wire(),
        }
    } else {
        entry.to_wire()
    };

    let mut out = Map::new();
    out.insert(
        "action".into(),
        Value::String("addCommunityWorkflow".to_owned()),
    );
    out.insert("id".into(), Value::String(listing_id.to_owned()));
    out.insert("update".into(), Value::Bool(update));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}
