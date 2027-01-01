//! Project config consents (`projectConsents`, `allowProjectConsent`, `resetProjectConsent`)
//! and artifact capability consents (`artifactConsents`, `revokeArtifactConsent`).
//!
//! Mirrors `native/desktop/preview/live-admin.ts`, `src/shared/project-config-consent.ts`,
//! `src/agent-host/project-mcp.ts`, `src/agent-host/project-hooks.ts`, and
//! `src/agent-host/sessions/project-gate.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{
    CONFLICT, FAILED, HOST_IS_WINDOWS, INVALID, MAX_AGENT_CHARS, MAX_CONSENTS, MAX_JSON_BYTES,
    MAX_NAME_CHARS, MAX_TITLE_CHARS, NOT_FOUND, RESTRICTED, ResultOf, check_allowed_keys,
    folder_name, has_control_char, is_valid_artifact_id, is_valid_project_handle,
    json_safe_nonneg_u64, parse_expected_revision, path_key, project_handle_of, read_safe_json,
    require_confirmed, safe_folder_hint, sanitize_optional_text, sanitize_str, sanitize_text,
    write_atomic_json,
};
use crate::desktop::agents::catalog::is_harness_id;
use crate::desktop::artifacts;

const PROJECT_MCP_VERSION: u64 = 3;
const PROJECT_HOOKS_VERSION: u64 = 2;
const PROJECTS_VERSION: u64 = 1;

const READ_KEYS: &[&str] = &["action"];
const MUTATION_KEYS: &[&str] = &["action", "id", "confirmed", "expectedRevision"];

const KNOWN_CONSENT_HARNESSES: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "gemini",
    "kilo",
    "pi",
    "qwen",
    "copilot",
    "cline",
    "cursor",
    "grok",
    "antigravity",
    "codebuddy",
    "hermes",
    "kiro",
    "deveco",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct WireProjectConsent {
    id: String,
    name: String,
    folder_hint: String,
    status: &'static str,
    all: bool,
    allowed_count: usize,
    skipped_count: usize,
    harnesses: Vec<String>,
    has_mcp: bool,
}

impl WireProjectConsent {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "folderHint": self.folder_hint,
            "status": self.status,
            "all": self.all,
            "allowedCount": self.allowed_count,
            "skippedCount": self.skipped_count,
            "harnesses": self.harnesses,
            "hasMcp": self.has_mcp,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BoundProjectConsent {
    folder: String,
    item: WireProjectConsent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WireArtifactConsent {
    id: String,
    title: String,
    project_label: String,
    capabilities: Vec<String>,
    agent: Option<String>,
}

impl WireArtifactConsent {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "projectLabel": self.project_label,
            "capabilities": self.capabilities,
            "agent": self.agent,
        })
    }
}

#[derive(Default)]
pub struct ConsentState {
    project_revision: u64,
    project_by_handle: HashMap<String, BoundProjectConsent>,
    artifact_revision: u64,
    artifact_by_id: HashMap<String, WireArtifactConsent>,
}

impl ConsentState {
    /// Handles `projectConsents`, `allowProjectConsent`, `resetProjectConsent`,
    /// `artifactConsents`, and `revokeArtifactConsent`.
    ///
    /// Returns `(reply, artifact_events)` where `artifact_events` are notifications to emit
    /// on service `"artifacts"` (e.g. `{"event":"consentsChanged"}`).
    pub fn handle(
        &mut self,
        profile: &Path,
        data: &Value,
        local_project_approval: bool,
    ) -> ResultOf<(Value, Vec<Value>)> {
        let obj = data.as_object().ok_or(INVALID)?;
        let action = obj.get("action").and_then(Value::as_str).ok_or(INVALID)?;
        match action {
            "projectConsents" => {
                check_allowed_keys(obj, READ_KEYS)?;
                Ok((
                    self.load_project_consents(profile, "projectConsents")?,
                    vec![],
                ))
            }
            "allowProjectConsent" | "resetProjectConsent" => {
                check_allowed_keys(obj, MUTATION_KEYS)?;
                require_confirmed(obj)?;
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_valid_project_handle(s))
                    .ok_or(INVALID)?;
                let expected_revision = parse_expected_revision(obj)?;
                let grant = action == "allowProjectConsent";
                let reply = self.change_project_consent(
                    profile,
                    action,
                    grant,
                    id,
                    expected_revision,
                    local_project_approval,
                )?;
                Ok((reply, vec![]))
            }
            "artifactConsents" => {
                check_allowed_keys(obj, READ_KEYS)?;
                let reply = self.load_artifact_consents(profile, "artifactConsents")?;
                Ok((reply, vec![]))
            }
            "revokeArtifactConsent" => {
                check_allowed_keys(obj, MUTATION_KEYS)?;
                require_confirmed(obj)?;
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_valid_artifact_id(s))
                    .ok_or(INVALID)?;
                let expected_revision = parse_expected_revision(obj)?;
                self.revoke_artifact_consent(profile, id, expected_revision)
            }
            _ => Err(INVALID),
        }
    }

    fn load_project_consents(&mut self, profile: &Path, action: &str) -> ResultOf<Value> {
        let bound = read_and_project_project_consents(profile)?;
        self.project_by_handle.clear();
        for entry in &bound {
            self.project_by_handle
                .insert(entry.item.id.clone(), entry.clone());
        }
        self.project_revision += 1;
        Ok(json!({
            "action": action,
            "revision": self.project_revision,
            "items": bound.iter().map(|e| e.item.to_json()).collect::<Vec<_>>(),
        }))
    }

    fn change_project_consent(
        &mut self,
        profile: &Path,
        action: &str,
        grant: bool,
        handle: &str,
        expected_revision: u64,
        local_project_approval: bool,
    ) -> ResultOf<Value> {
        if grant && !local_project_approval {
            return Err(RESTRICTED);
        }
        if self.project_revision == 0 || expected_revision != self.project_revision {
            return Err(CONFLICT);
        }
        let known = self
            .project_by_handle
            .get(handle)
            .cloned()
            .ok_or(NOT_FOUND)?;
        if grant && known.item.status == "allowed" {
            return Err(CONFLICT);
        }

        // Re-read from disk and verify the exact same folder consent still exists.
        let live_bound = read_and_project_project_consents(profile)?;
        let live_match = live_bound
            .iter()
            .find(|entry| entry.item.id == handle && entry.folder == known.folder);
        let Some(live_match) = live_match else {
            self.project_by_handle.clear();
            for entry in &live_bound {
                self.project_by_handle
                    .insert(entry.item.id.clone(), entry.clone());
            }
            self.project_revision += 1;
            return Err(NOT_FOUND);
        };
        if live_match.item != known.item {
            return Err(CONFLICT);
        }

        // Consume the reviewed snapshot before mutating so concurrent requests cannot reuse it.
        self.project_by_handle.clear();
        if grant {
            allow_project_config_folder(profile, &live_match.folder)?;
        } else {
            reset_project_config_folder(profile, &live_match.folder)?;
        }
        self.load_project_consents(profile, action)
    }

    fn load_artifact_consents(&mut self, profile: &Path, action: &str) -> ResultOf<Value> {
        let items = read_and_project_artifact_consents(profile)?;
        self.artifact_by_id.clear();
        for item in &items {
            self.artifact_by_id.insert(item.id.clone(), item.clone());
        }
        self.artifact_revision += 1;
        Ok(json!({
            "action": action,
            "revision": self.artifact_revision,
            "items": items.iter().map(WireArtifactConsent::to_json).collect::<Vec<_>>(),
        }))
    }

    fn revoke_artifact_consent(
        &mut self,
        profile: &Path,
        artifact_id: &str,
        expected_revision: u64,
    ) -> ResultOf<(Value, Vec<Value>)> {
        if self.artifact_revision == 0 || expected_revision != self.artifact_revision {
            return Err(CONFLICT);
        }
        let known = self
            .artifact_by_id
            .get(artifact_id)
            .cloned()
            .ok_or(NOT_FOUND)?;

        // Re-read from SQLite and verify the exact same consent snapshot still exists.
        let live_items = read_and_project_artifact_consents(profile)?;
        let live_match = live_items.iter().find(|item| item.id == known.id);
        let Some(live_match) = live_match else {
            self.artifact_by_id.clear();
            for item in &live_items {
                self.artifact_by_id.insert(item.id.clone(), item.clone());
            }
            self.artifact_revision += 1;
            return Err(NOT_FOUND);
        };
        if *live_match != known {
            return Err(CONFLICT);
        }

        self.artifact_by_id.clear();
        let (_, events) = artifacts::admin_consents(profile, Some(&live_match.id))?;
        let reply = self.load_artifact_consents(profile, "revokeArtifactConsent")?;
        Ok((reply, events))
    }
}

struct FolderConsentSummary {
    status: &'static str,
    all: bool,
    allowed_count: usize,
    skipped_count: usize,
    harnesses: Vec<String>,
    has_mcp: bool,
}

fn summarize_folder_consent(
    mcp: Option<&Value>,
    hooks: Option<&Value>,
) -> Option<FolderConsentSummary> {
    let mut allowed_count = 0usize;
    let mut skipped_count = 0usize;
    let mut all = false;
    let mut has_mcp = false;

    if let Some(mcp_obj) = mcp.and_then(Value::as_object) {
        if mcp_obj.get("all").and_then(Value::as_bool) == Some(true) {
            all = true;
            has_mcp = true;
        }
        for map_key in ["servers", "earlier"] {
            if let Some(map) = mcp_obj.get(map_key).and_then(Value::as_object) {
                for allowed in map.values().filter_map(Value::as_bool) {
                    has_mcp = true;
                    if allowed {
                        allowed_count += 1;
                    } else {
                        skipped_count += 1;
                    }
                }
            }
        }
        if let Some(named) = mcp_obj.get("named").and_then(Value::as_object) {
            if let Some(use_arr) = named.get("use").and_then(Value::as_array) {
                let count = use_arr.iter().filter(|v| v.is_string()).count();
                if count > 0 {
                    has_mcp = true;
                    allowed_count += count;
                }
            }
            if let Some(skip_arr) = named.get("skip").and_then(Value::as_array) {
                let count = skip_arr.iter().filter(|v| v.is_string()).count();
                if count > 0 {
                    has_mcp = true;
                    skipped_count += count;
                }
            }
        }
    }

    let mut harnesses = Vec::new();
    if let Some(hooks_obj) = hooks.and_then(Value::as_object) {
        for (harness, entry) in hooks_obj {
            if KNOWN_CONSENT_HARNESSES.contains(&harness.as_str()) {
                harnesses.push(harness.clone());
            }
            if let Some(decision) = entry
                .as_object()
                .and_then(|o| o.get("decision"))
                .and_then(Value::as_str)
            {
                match decision {
                    "all" => {
                        all = true;
                        allowed_count += 1;
                    }
                    "use" => allowed_count += 1,
                    "skip" => skipped_count += 1,
                    _ => {}
                }
            }
        }
    }
    harnesses.sort();

    let has_allowed = all || allowed_count > 0;
    let has_skipped = skipped_count > 0;
    if !has_allowed && !has_skipped {
        return None;
    }

    let status = if has_skipped && has_allowed {
        "mixed"
    } else if has_skipped {
        "skipped"
    } else {
        "allowed"
    };

    Some(FolderConsentSummary {
        status,
        all,
        allowed_count,
        skipped_count,
        harnesses,
        has_mcp,
    })
}

fn status_rank(status: &str) -> u8 {
    match status {
        "skipped" => 0,
        "mixed" => 1,
        _ => 2,
    }
}

fn read_folder_store(
    profile: &Path,
    filename: &str,
    expected_version: u64,
) -> ResultOf<(Option<Vec<u8>>, Map<String, Value>)> {
    let Some((bytes, raw)) = read_safe_json(profile, &["state", filename], MAX_JSON_BYTES)? else {
        return Ok((None, Map::new()));
    };
    let obj = raw.as_object().ok_or(FAILED)?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(expected_version) {
        return Err(FAILED);
    }
    let folders = obj
        .get("folders")
        .and_then(Value::as_object)
        .ok_or(FAILED)?
        .clone();
    Ok((Some(bytes), folders))
}

fn load_project_display_map(profile: &Path) -> ResultOf<HashMap<String, (String, String)>> {
    let mut map = HashMap::new();
    let Some((_, raw)) = read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?
    else {
        return Ok(map);
    };
    let Some(obj) = raw.as_object() else {
        return Ok(map);
    };
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(PROJECTS_VERSION) {
        return Ok(map);
    }
    let Some(projects) = obj.get("projects").and_then(Value::as_array) else {
        return Ok(map);
    };
    for proj in projects {
        let Some(pobj) = proj.as_object() else {
            continue;
        };
        let Some(path) = pobj.get("path").and_then(Value::as_str) else {
            continue;
        };
        let name = pobj
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| folder_name(path, HOST_IS_WINDOWS));
        let main_key = path_key(path, HOST_IS_WINDOWS);
        map.entry(main_key)
            .or_insert_with(|| (path.to_owned(), name));
    }
    for proj in projects {
        let Some(folders) = proj.get("folders").and_then(Value::as_array) else {
            continue;
        };
        for extra in folders.iter().filter_map(Value::as_str) {
            let extra_key = path_key(extra, HOST_IS_WINDOWS);
            map.entry(extra_key)
                .or_insert_with(|| (extra.to_owned(), folder_name(extra, HOST_IS_WINDOWS)));
        }
    }
    Ok(map)
}

fn read_and_project_project_consents(profile: &Path) -> ResultOf<Vec<BoundProjectConsent>> {
    let (_, mcp_folders) = read_folder_store(profile, "project-mcp.json", PROJECT_MCP_VERSION)?;
    let (_, hooks_folders) =
        read_folder_store(profile, "project-hooks.json", PROJECT_HOOKS_VERSION)?;
    if mcp_folders.is_empty() && hooks_folders.is_empty() {
        return Ok(Vec::new());
    }

    let project_by_key = load_project_display_map(profile)?;
    let mut all_folders: Vec<String> = Vec::new();
    let mut seen_folders = HashSet::new();
    for key in mcp_folders.keys().chain(hooks_folders.keys()) {
        if seen_folders.insert(key.clone()) {
            all_folders.push(key.clone());
        }
    }

    struct RawRow {
        folder: String,
        display_path: String,
        display_name: String,
        summary: FolderConsentSummary,
    }

    let mut raw_rows = Vec::new();
    for folder in all_folders {
        if folder.is_empty() || has_control_char(&folder) {
            return Err(FAILED);
        }
        let Some(summary) =
            summarize_folder_consent(mcp_folders.get(&folder), hooks_folders.get(&folder))
        else {
            continue;
        };
        let (display_path, display_name) = match project_by_key.get(&folder) {
            Some((p, n)) => (p.clone(), n.clone()),
            None => (folder.clone(), folder_name(&folder, HOST_IS_WINDOWS)),
        };
        raw_rows.push(RawRow {
            folder,
            display_path,
            display_name,
            summary,
        });
    }

    raw_rows.sort_by(|a, b| {
        status_rank(a.summary.status)
            .cmp(&status_rank(b.summary.status))
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.display_path.cmp(&b.display_path))
    });

    let mut seen_ids = HashSet::new();
    let mut out = Vec::new();
    for row in raw_rows {
        let id = project_handle_of(&row.folder);
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let folder_hint = safe_folder_hint(Some(&row.display_path), "project");
        let fallback_hint = safe_folder_hint(Some(&row.folder), "Project");
        let fallback_name = fallback_hint.rsplit('/').next().unwrap_or("Project");
        let name = sanitize_str(&row.display_name, MAX_NAME_CHARS, fallback_name);

        let mut harnesses = Vec::new();
        let mut seen_h = HashSet::new();
        for h in row.summary.harnesses {
            if is_harness_id(&h) && h != "fake-agent" && seen_h.insert(h.clone()) {
                harnesses.push(h);
            }
        }

        out.push(BoundProjectConsent {
            folder: row.folder,
            item: WireProjectConsent {
                id,
                name,
                folder_hint,
                status: row.summary.status,
                all: row.summary.all,
                allowed_count: row.summary.allowed_count,
                skipped_count: row.summary.skipped_count,
                harnesses,
                has_mcp: row.summary.has_mcp,
            },
        });
        if out.len() >= MAX_CONSENTS {
            break;
        }
    }
    Ok(out)
}

fn mcp_entry_has_skipped(entry: &Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    if obj
        .get("servers")
        .and_then(Value::as_object)
        .is_some_and(|m| m.values().any(|v| v.as_bool() == Some(false)))
    {
        return true;
    }
    if obj
        .get("earlier")
        .and_then(Value::as_object)
        .is_some_and(|m| m.values().any(|v| v.as_bool() == Some(false)))
    {
        return true;
    }
    if obj
        .get("named")
        .and_then(Value::as_object)
        .and_then(|n| n.get("skip"))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }
    false
}

fn allow_project_config_folder(profile: &Path, folder: &str) -> ResultOf<()> {
    let key = path_key(folder, HOST_IS_WINDOWS);

    // 1. project-mcp.json (version 3)
    let (mcp_before, mut mcp_folders) =
        read_folder_store(profile, "project-mcp.json", PROJECT_MCP_VERSION)?;
    if let Some(before_entry) = mcp_folders.get(&key).cloned()
        && mcp_entry_has_skipped(&before_entry)
    {
        let obj = before_entry.as_object().ok_or(FAILED)?;
        let mut after = Map::new();
        if obj.get("all").and_then(Value::as_bool) == Some(true) {
            after.insert("all".to_owned(), Value::Bool(true));
        }
        let mut servers = Map::new();
        if let Some(s) = obj.get("servers").and_then(Value::as_object) {
            for digest in s.keys() {
                servers.insert(digest.clone(), Value::Bool(true));
            }
        }
        after.insert("servers".to_owned(), Value::Object(servers));

        if let Some(e) = obj.get("earlier").and_then(Value::as_object)
            && !e.is_empty()
        {
            let mut earlier = Map::new();
            for digest in e.keys() {
                earlier.insert(digest.clone(), Value::Bool(true));
            }
            after.insert("earlier".to_owned(), Value::Object(earlier));
        }
        if let Some(n) = obj.get("named").and_then(Value::as_object) {
            let mut merged = Vec::new();
            let mut seen = HashSet::new();
            for field in ["use", "skip"] {
                if let Some(arr) = n.get(field).and_then(Value::as_array) {
                    for item in arr.iter().filter_map(Value::as_str) {
                        if seen.insert(item.to_owned()) {
                            merged.push(Value::String(item.to_owned()));
                        }
                    }
                }
            }
            if !merged.is_empty() {
                after.insert("named".to_owned(), json!({ "use": merged, "skip": [] }));
            }
        }
        mcp_folders.insert(key.clone(), Value::Object(after));
        let next_doc = json!({
            "version": PROJECT_MCP_VERSION,
            "folders": Value::Object(mcp_folders),
        });
        write_atomic_json(
            profile,
            &["state", "project-mcp.json"],
            &next_doc,
            mcp_before.as_deref(),
            MAX_JSON_BYTES,
        )?;
    }

    // 2. project-hooks.json (version 2)
    let (hooks_before, mut hooks_folders) =
        read_folder_store(profile, "project-hooks.json", PROJECT_HOOKS_VERSION)?;
    if let Some(before_entry) = hooks_folders.get(&key).cloned()
        && let Some(harnesses_obj) = before_entry.as_object()
    {
        let mut changed = false;
        let mut next_harnesses = Map::new();
        for (harness, entry) in harnesses_obj {
            let Some(eobj) = entry.as_object() else {
                continue;
            };
            if eobj.get("decision").and_then(Value::as_str) == Some("skip") {
                changed = true;
                if let Some(digest) = eobj.get("digest").and_then(Value::as_str) {
                    next_harnesses.insert(
                        harness.clone(),
                        json!({ "decision": "use", "digest": digest }),
                    );
                }
                // Legacy digest-less skip entries are removed rather than blindly promoted to all.
            } else {
                next_harnesses.insert(harness.clone(), entry.clone());
            }
        }
        if changed {
            if next_harnesses.is_empty() {
                hooks_folders.remove(&key);
            } else {
                hooks_folders.insert(key, Value::Object(next_harnesses));
            }
            let next_doc = json!({
                "version": PROJECT_HOOKS_VERSION,
                "folders": Value::Object(hooks_folders),
            });
            write_atomic_json(
                profile,
                &["state", "project-hooks.json"],
                &next_doc,
                hooks_before.as_deref(),
                MAX_JSON_BYTES,
            )?;
        }
    }

    Ok(())
}

fn reset_project_config_folder(profile: &Path, folder: &str) -> ResultOf<()> {
    let key = path_key(folder, HOST_IS_WINDOWS);

    let (mcp_before, mut mcp_folders) =
        read_folder_store(profile, "project-mcp.json", PROJECT_MCP_VERSION)?;
    if mcp_folders.remove(&key).is_some() {
        let next_doc = json!({
            "version": PROJECT_MCP_VERSION,
            "folders": Value::Object(mcp_folders),
        });
        write_atomic_json(
            profile,
            &["state", "project-mcp.json"],
            &next_doc,
            mcp_before.as_deref(),
            MAX_JSON_BYTES,
        )?;
    }

    let (hooks_before, mut hooks_folders) =
        read_folder_store(profile, "project-hooks.json", PROJECT_HOOKS_VERSION)?;
    if hooks_folders.remove(&key).is_some() {
        let next_doc = json!({
            "version": PROJECT_HOOKS_VERSION,
            "folders": Value::Object(hooks_folders),
        });
        write_atomic_json(
            profile,
            &["state", "project-hooks.json"],
            &next_doc,
            hooks_before.as_deref(),
            MAX_JSON_BYTES,
        )?;
    }

    Ok(())
}

fn read_and_project_artifact_consents(profile: &Path) -> ResultOf<Vec<WireArtifactConsent>> {
    let (reply, _) = artifacts::admin_consents(profile, None)?;
    let rows = reply.get("rows").and_then(Value::as_array).ok_or(FAILED)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in rows {
        let obj = entry.as_object().ok_or(FAILED)?;
        let id = obj
            .get("artifactId")
            .and_then(Value::as_str)
            .filter(|s| is_valid_artifact_id(s))
            .ok_or(FAILED)?;
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let raw_caps = obj
            .get("capabilities")
            .and_then(Value::as_array)
            .ok_or(FAILED)?;
        let mut capabilities = Vec::new();
        for cap in raw_caps.iter().filter_map(Value::as_str) {
            if matches!(cap, "files" | "sample") && !capabilities.iter().any(|c| c == cap) {
                capabilities.push(cap.to_owned());
            }
        }
        let title = sanitize_text(obj.get("title"), MAX_TITLE_CHARS, "Untitled artifact");
        let project_label = safe_folder_hint(obj.get("project").and_then(Value::as_str), "project");
        let agent = if capabilities.iter().any(|c| c == "sample") {
            sanitize_optional_text(obj.get("agent"), MAX_AGENT_CHARS)?
        } else {
            None
        };
        out.push(WireArtifactConsent {
            id: id.to_owned(),
            title,
            project_label,
            capabilities,
            agent,
        });
        if out.len() >= MAX_CONSENTS {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn project_consents_allow_and_reset_enforce_revision_and_atomic_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let alpha = if HOST_IS_WINDOWS {
            r"c:\users\secret\work\alpha"
        } else {
            "/users/secret/work/alpha"
        };
        fs::write(
            state_dir.join("project-mcp.json"),
            json!({
                "version": 3,
                "folders": {
                    alpha: {
                        "servers": { "d1": false, "d2": true },
                        "named": { "use": ["a"], "skip": ["b"] }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            state_dir.join("project-hooks.json"),
            json!({
                "version": 2,
                "folders": {
                    alpha: {
                        "codex": { "decision": "skip", "digest": "abc" },
                        "claude-code": { "decision": "skip" }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mut state = ConsentState::default();
        let (list, _) = state
            .handle(tmp.path(), &json!({"action": "projectConsents"}), true)
            .unwrap();
        assert_eq!(list["action"], "projectConsents");
        assert_eq!(list["revision"], 1);
        let item = &list["items"][0];
        assert_eq!(item["status"], "mixed");
        assert_eq!(item["folderHint"], "work/alpha");
        assert_eq!(item["hasMcp"], true);
        assert_eq!(item["allowedCount"], 2);
        assert_eq!(item["skippedCount"], 4);
        assert!(!list.to_string().contains("secret"));
        let handle = item["id"].as_str().unwrap().to_owned();

        // Remote (local_project_approval=false) must be denied for allowProjectConsent.
        assert_eq!(
            state.handle(
                tmp.path(),
                &json!({
                    "action": "allowProjectConsent",
                    "id": handle,
                    "confirmed": true,
                    "expectedRevision": 1
                }),
                false
            ),
            Err(RESTRICTED)
        );

        // Wrong revision fails with conflict.
        assert_eq!(
            state.handle(
                tmp.path(),
                &json!({
                    "action": "allowProjectConsent",
                    "id": handle,
                    "confirmed": true,
                    "expectedRevision": 99
                }),
                true
            ),
            Err(CONFLICT)
        );

        // Local allow flips skipped entries and removes digest-less skip.
        let (allowed, _) = state
            .handle(
                tmp.path(),
                &json!({
                    "action": "allowProjectConsent",
                    "id": handle,
                    "confirmed": true,
                    "expectedRevision": 1
                }),
                true,
            )
            .unwrap();
        assert_eq!(allowed["action"], "allowProjectConsent");
        assert_eq!(allowed["revision"], 2);
        assert_eq!(allowed["items"][0]["status"], "allowed");
        assert_eq!(allowed["items"][0]["skippedCount"], 0);
        // claude-code digest-less skip was removed rather than promoted.
        assert_eq!(allowed["items"][0]["harnesses"], json!(["codex"]));

        // Second allow on already-allowed folder fails with conflict.
        assert_eq!(
            state.handle(
                tmp.path(),
                &json!({
                    "action": "allowProjectConsent",
                    "id": handle,
                    "confirmed": true,
                    "expectedRevision": 2
                }),
                true
            ),
            Err(CONFLICT)
        );

        // Reset removes folder from both stores.
        let (reset, _) = state
            .handle(
                tmp.path(),
                &json!({
                    "action": "resetProjectConsent",
                    "id": handle,
                    "confirmed": true,
                    "expectedRevision": 2
                }),
                true,
            )
            .unwrap();
        assert_eq!(reset["action"], "resetProjectConsent");
        assert_eq!(reset["revision"], 3);
        assert_eq!(reset["items"], json!([]));
    }
}
