//! Persisted workflow library state (`state/workflows.json`), workflow YAML
//! files (`workflows/`, `workflow-approved/`, `workflows/.pending/`), and
//! replaced-file backup copies (`workflow-replaced/`).
//!
//! Preserves exact on-disk schemas from `src/agent-host/workflow/library.ts`
//! and `src/agent-host/workflow/replaced.ts` with atomic sibling-temp writes,
//! symlink/reparse/hardlink guards, automatic v1-to-v2 state migration, and
//! explicit domain errors on unsupported versions or tampered filesystem entries.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::desktop::agents::catalog::is_agent_id;

pub(super) const REQUEST_FAILED: &str = "request_failed";
pub(super) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const UNSUPPORTED_VERSION: &str = "unsupported_version";
pub(super) const INVALID_REQUEST: &str = "invalid_request";

pub(super) const WORKFLOWS_VERSION: u64 = 2;
pub(super) const WORKFLOW_FILE_BYTES: usize = 256 * 1024;
pub(super) const MAX_WORKFLOWS_JSON_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const MAX_LIBRARY: usize = 200;
pub(super) const MAX_CONFIG_BACKUPS: usize = 20;
pub(super) const WORKFLOW_ID_CHARS: usize = 64;
pub(super) const MAX_AUTO_MODEL_POOL: usize = 64;
pub(super) const AUTO_MODEL_ID_CHARS: usize = 200;
pub(super) const STEP_SPEED_CHARS: usize = 60;
pub(super) const STEP_HOST_CHARS: usize = 120;
pub(super) const STEP_PROJECT_CHARS: usize = 500;

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(super) fn is_regular_single_link_file(meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(super) fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Checks `raw` settings.json metadata before local reads or writes.
pub(super) fn validate_raw_settings(raw: &Value, _is_mutation: bool) -> Result<(), &'static str> {
    let Some(obj) = raw.as_object() else {
        return Err(INVALID_REQUEST);
    };
    if let Some(ver) = obj.get("version")
        && ver.as_u64() != Some(1)
    {
        return Err(UNSUPPORTED_VERSION);
    }
    Ok(())
}

pub(super) fn is_valid_workflow_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > WORKFLOW_ID_CHARS {
        return false;
    }
    (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(super) fn is_valid_sha256(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn is_valid_listing_id(id: &str) -> bool {
    id.len() == 10
        && id
            .bytes()
            .all(|b| (b'a'..=b'z').contains(&b) || (b'2'..=b'7').contains(&b))
}

pub(super) fn is_valid_handle(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if bytes.len() == 1 {
        return is_alnum(bytes[0]);
    }
    is_alnum(bytes[0])
        && is_alnum(bytes[bytes.len() - 1])
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&b| is_alnum(b) || b == b'-')
}

pub(super) fn is_valid_semver(s: &str) -> bool {
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut parts = core.split('.');
    for _ in 0..3 {
        let Some(p) = parts.next() else {
            return false;
        };
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if p.len() > 1 && p.starts_with('0') {
            return false;
        }
    }
    if parts.next().is_some() {
        return false;
    }
    if let Some(p) = pre {
        if p.is_empty() {
            return false;
        }
        for ident in p.split('.') {
            if ident.is_empty()
                || !ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn is_valid_copy_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 24 || bytes[15] != b'-' {
        return false;
    }
    bytes[..15].iter().all(u8::is_ascii_digit)
        && bytes[16..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

pub(super) fn is_workflow_permission_mode(value: &str) -> bool {
    matches!(value, "ask" | "accept-edits" | "auto" | "full-access")
}

pub(super) fn is_valid_workflow_source(source: &str) -> bool {
    matches!(source, "github" | "file" | "agent" | "user" | "community")
}

/// Mirrors `workflowSlug` in `src/agent-host/workflow/library.ts`.
pub(super) fn workflow_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in name.nfkd() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 40 {
        slug.truncate(40);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.bytes().any(|b| b.is_ascii_lowercase()) {
        return slug;
    }
    let nfc: String = name.nfc().collect();
    let hash = sha256_hex(nfc.trim().as_bytes());
    format!("workflow-{}", &hash[..8])
}

/// Mirrors `fileStemId` in `src/agent-host/workflow/library.ts`.
pub(super) fn file_stem_id(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".yaml")
        .or_else(|| lower.strip_suffix(".yml"))?;
    if is_valid_workflow_id(stem) {
        Some(stem.to_owned())
    } else {
        None
    }
}

fn candidate_rank(id: &str, name: &str) -> u8 {
    if name == format!("{id}.yaml") {
        0
    } else if name == format!("{id}.yml") {
        1
    } else if name.to_ascii_lowercase().ends_with(".yaml") {
        2
    } else {
        3
    }
}

pub(super) fn sort_candidates(id: &str, names: &mut [String]) {
    names.sort_by(|a, b| {
        candidate_rank(id, a)
            .cmp(&candidate_rank(id, b))
            .then_with(|| a.cmp(b))
    });
}

// ---------------------------------------------------------------------------
// Persisted state/workflows.json schema
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkflowOrigin {
    Github {
        url: String,
    },
    File {
        name: String,
    },
    Agent {
        session_id: String,
        agent_id: String,
    },
    Community {
        listing_id: String,
        version: String,
        handle: String,
        slug: String,
        official: bool,
    },
}

impl WorkflowOrigin {
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Github { .. } => "github",
            Self::File { .. } => "file",
            Self::Agent { .. } => "agent",
            Self::Community { .. } => "community",
        }
    }

    pub(super) fn to_json(&self) -> Value {
        match self {
            Self::Github { url } => json!({ "kind": "github", "url": url }),
            Self::File { name } => json!({ "kind": "file", "name": name }),
            Self::Agent {
                session_id,
                agent_id,
            } => json!({ "kind": "agent", "sessionId": session_id, "agentId": agent_id }),
            Self::Community {
                listing_id,
                version,
                handle,
                slug,
                official,
            } => json!({
                "kind": "community",
                "listingId": listing_id,
                "version": version,
                "handle": handle,
                "slug": slug,
                "official": official,
            }),
        }
    }

    fn from_json(val: &Value) -> Result<Option<Self>, ()> {
        if val.is_null() {
            return Ok(None);
        }
        let Some(obj) = val.as_object() else {
            return Err(());
        };
        let kind = obj.get("kind").and_then(Value::as_str).ok_or(())?;
        match kind {
            "github" => {
                let url = obj.get("url").and_then(Value::as_str).ok_or(())?;
                Ok(Some(Self::Github {
                    url: url.to_owned(),
                }))
            }
            "file" => {
                let name = obj.get("name").and_then(Value::as_str).ok_or(())?;
                Ok(Some(Self::File {
                    name: name.to_owned(),
                }))
            }
            "agent" => {
                let session_id = obj.get("sessionId").and_then(Value::as_str).ok_or(())?;
                let agent_id = obj.get("agentId").and_then(Value::as_str).ok_or(())?;
                if !is_agent_id(agent_id) {
                    return Err(());
                }
                Ok(Some(Self::Agent {
                    session_id: session_id.to_owned(),
                    agent_id: agent_id.to_owned(),
                }))
            }
            "community" => {
                let listing_id = obj.get("listingId").and_then(Value::as_str).ok_or(())?;
                let version = obj.get("version").and_then(Value::as_str).ok_or(())?;
                let handle = obj.get("handle").and_then(Value::as_str).ok_or(())?;
                let slug = obj.get("slug").and_then(Value::as_str).ok_or(())?;
                if !is_valid_listing_id(listing_id)
                    || !is_valid_semver(version)
                    || !is_valid_handle(handle)
                    || !is_valid_handle(slug)
                {
                    return Err(());
                }
                let official = obj.get("official").and_then(Value::as_bool) == Some(true);
                Ok(Some(Self::Community {
                    listing_id: listing_id.to_owned(),
                    version: version.to_owned(),
                    handle: handle.to_owned(),
                    slug: slug.to_owned(),
                    official,
                }))
            }
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingRecord {
    pub(super) hash: String,
    pub(super) origin: Option<WorkflowOrigin>,
    pub(super) at: i64,
}

impl PendingRecord {
    fn to_json(&self) -> Value {
        json!({
            "hash": self.hash,
            "origin": self.origin.as_ref().map_or(Value::Null, WorkflowOrigin::to_json),
            "at": self.at,
        })
    }

    fn from_json(val: &Value, expected_origin: Option<&WorkflowOrigin>) -> Option<Self> {
        let obj = val.as_object()?;
        let hash = obj.get("hash").and_then(Value::as_str)?;
        if !is_valid_sha256(hash) {
            return None;
        }
        let origin = WorkflowOrigin::from_json(obj.get("origin")?).ok()?;
        if let Some(ref o) = origin
            && expected_origin.map(WorkflowOrigin::kind) != Some(o.kind())
        {
            return None;
        }
        let at = parse_nonneg_time(obj.get("at")?)?;
        Some(Self {
            hash: hash.to_owned(),
            origin,
            at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LibraryRecord {
    pub(super) source: String,
    pub(super) origin: Option<WorkflowOrigin>,
    pub(super) added_at: i64,
    pub(super) approved: Option<String>,
    pub(super) approved_at: Option<i64>,
    pub(super) changed_hash: Option<String>,
    pub(super) changed_at: Option<i64>,
    pub(super) disabled: bool,
    pub(super) pending: Option<PendingRecord>,
    pub(super) kept: Option<PendingRecord>,
    pub(super) installed: Option<String>,
}

impl LibraryRecord {
    pub(super) fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("source".into(), Value::String(self.source.clone()));
        map.insert(
            "origin".into(),
            self.origin
                .as_ref()
                .map_or(Value::Null, WorkflowOrigin::to_json),
        );
        map.insert("addedAt".into(), json!(self.added_at));
        map.insert(
            "approved".into(),
            self.approved
                .as_ref()
                .map_or(Value::Null, |h| Value::String(h.clone())),
        );
        if self.approved.is_some() {
            if let Some(at) = self.approved_at {
                map.insert("approvedAt".into(), json!(at));
            }
            if let (Some(ch), Some(ca)) = (&self.changed_hash, self.changed_at) {
                map.insert("changedHash".into(), Value::String(ch.clone()));
                map.insert("changedAt".into(), json!(ca));
            }
        }
        if self.disabled {
            map.insert("disabled".into(), Value::Bool(true));
        }
        if let Some(ref inst) = self.installed {
            map.insert("installed".into(), Value::String(inst.clone()));
        }
        if let Some(ref pending) = self.pending {
            map.insert("pending".into(), pending.to_json());
        }
        if let Some(ref kept) = self.kept {
            map.insert("kept".into(), kept.to_json());
        }
        Value::Object(map)
    }

    pub(super) fn from_json(raw: &Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let source = obj.get("source").and_then(Value::as_str)?;
        if !is_valid_workflow_source(source) {
            return None;
        }
        let origin = WorkflowOrigin::from_json(obj.get("origin")?).ok()?;
        let is_community_source = source == "community";
        let is_community_origin = matches!(origin, Some(WorkflowOrigin::Community { .. }));
        if is_community_source != is_community_origin {
            return None;
        }
        let added_at = parse_json_number_i64(obj.get("addedAt")?)?;
        let approved = match obj.get("approved")? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return None,
        };
        let mut approved_at = None;
        let mut changed_hash = None;
        let mut changed_at = None;
        if let Some(ref approved_val) = approved {
            if let Some(at_val) = obj.get("approvedAt") {
                approved_at = parse_nonneg_time(at_val);
            }
            if let (Some(ch_val), Some(ca_val)) = (obj.get("changedHash"), obj.get("changedAt"))
                && let Some(ch) = ch_val.as_str()
                && (ch.is_empty() || is_valid_sha256(ch))
                && ch != approved_val
                && let Some(ca) = parse_nonneg_time(ca_val)
            {
                changed_hash = Some(ch.to_owned());
                changed_at = Some(ca);
            }
        }
        let disabled = obj.get("disabled").and_then(Value::as_bool) == Some(true);
        let installed = obj
            .get("installed")
            .and_then(Value::as_str)
            .filter(|s| is_valid_sha256(s))
            .map(ToOwned::to_owned);
        let pending = obj
            .get("pending")
            .and_then(|v| PendingRecord::from_json(v, origin.as_ref()));
        let kept = obj
            .get("kept")
            .and_then(|v| PendingRecord::from_json(v, origin.as_ref()));

        Some(Self {
            source: source.to_owned(),
            origin,
            added_at,
            approved,
            approved_at,
            changed_hash,
            changed_at,
            disabled,
            pending,
            kept,
            installed,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepPick {
    pub(super) agent_id: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) fast: Option<Option<bool>>,
    pub(super) service_tier: Option<Option<String>>,
    pub(super) host: Option<Option<String>>,
    pub(super) project: Option<Option<String>>,
    pub(super) permission_mode: Option<Option<String>>,
}

impl StepPick {
    pub(super) fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("agentId".into(), Value::String(self.agent_id.clone()));
        map.insert(
            "model".into(),
            self.model
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        map.insert(
            "effort".into(),
            self.effort
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        if let Some(fast) = self.fast {
            map.insert("fast".into(), fast.map_or(Value::Null, Value::Bool));
        }
        if let Some(ref tier) = self.service_tier {
            map.insert(
                "serviceTier".into(),
                tier.as_ref()
                    .map_or(Value::Null, |v| Value::String(v.clone())),
            );
        }
        if let Some(ref host) = self.host {
            map.insert(
                "host".into(),
                host.as_ref()
                    .map_or(Value::Null, |v| Value::String(v.clone())),
            );
        }
        if let Some(ref project) = self.project {
            map.insert(
                "project".into(),
                project
                    .as_ref()
                    .map_or(Value::Null, |v| Value::String(v.clone())),
            );
        }
        if let Some(ref perm) = self.permission_mode {
            map.insert(
                "permissionMode".into(),
                perm.as_ref()
                    .map_or(Value::Null, |v| Value::String(v.clone())),
            );
        }
        Value::Object(map)
    }

    pub(super) fn from_stored_json(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let agent_id = obj.get("agentId").and_then(Value::as_str)?;
        if !is_agent_id(agent_id) {
            return None;
        }
        let parse_nullable_name = |v: &Value| -> Option<Option<String>> {
            if v.is_null() {
                Some(None)
            } else if let Some(s) = v.as_str()
                && utf16_len(s) <= 200
            {
                Some(Some(s.to_owned()))
            } else {
                None
            }
        };
        let model = parse_nullable_name(obj.get("model")?)?;
        let effort = parse_nullable_name(obj.get("effort")?)?;

        let fast = match obj.get("fast") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::Bool(b)) => Some(Some(*b)),
            Some(_) => return None,
        };
        let parse_opt_text = |key: &str, max: usize| -> Result<Option<Option<String>>, ()> {
            match obj.get(key) {
                None => Ok(None),
                Some(Value::Null) => Ok(Some(None)),
                Some(Value::String(s)) if !s.trim().is_empty() && utf16_len(s) <= max => {
                    Ok(Some(Some(s.clone())))
                }
                Some(_) => Err(()),
            }
        };
        let service_tier = parse_opt_text("serviceTier", STEP_SPEED_CHARS).ok()?;
        let host = parse_opt_text("host", STEP_HOST_CHARS).ok()?;
        let project = parse_opt_text("project", STEP_PROJECT_CHARS).ok()?;
        let permission_mode = match obj.get("permissionMode") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) if is_workflow_permission_mode(s) => Some(Some(s.clone())),
            Some(_) => return None,
        };

        Some(Self {
            agent_id: agent_id.to_owned(),
            model,
            effort,
            fast,
            service_tier,
            host,
            project,
            permission_mode,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AutoModelCandidate {
    pub(super) agent_id: String,
    pub(super) model: String,
}

impl AutoModelCandidate {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "agentId": self.agent_id,
            "model": self.model,
        })
    }
}

pub(super) fn normalize_auto_model_pool(
    candidates: &[AutoModelCandidate],
) -> Vec<AutoModelCandidate> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in candidates {
        let model = item.model.trim();
        if model.is_empty() || !is_agent_id(&item.agent_id) {
            continue;
        }
        let key = format!("{}\0{}", item.agent_id, model);
        if seen.insert(key) {
            out.push(AutoModelCandidate {
                agent_id: item.agent_id.clone(),
                model: model.to_owned(),
            });
            if out.len() >= MAX_AUTO_MODEL_POOL {
                break;
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AutoPickConfig {
    pub(super) agents: BTreeMap<String, bool>,
    pub(super) pool: Option<Vec<AutoModelCandidate>>,
}

impl Default for AutoPickConfig {
    fn default() -> Self {
        Self {
            agents: BTreeMap::new(),
            pool: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkflowsFile {
    pub(super) entries: BTreeMap<String, LibraryRecord>,
    pub(super) pins: BTreeMap<String, BTreeMap<String, StepPick>>,
    pub(super) suggest: bool,
    pub(super) auto_pick: AutoPickConfig,
}

impl Default for WorkflowsFile {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            pins: BTreeMap::new(),
            suggest: true,
            auto_pick: AutoPickConfig::default(),
        }
    }
}

impl WorkflowsFile {
    pub(super) fn to_json(&self) -> Value {
        let mut entries_obj = Map::new();
        for (id, rec) in &self.entries {
            entries_obj.insert(id.clone(), rec.to_json());
        }
        let mut pins_obj = Map::new();
        for (wf_id, steps) in &self.pins {
            if steps.is_empty() {
                continue;
            }
            let mut step_map = Map::new();
            for (step_id, pick) in steps {
                step_map.insert(step_id.clone(), pick.to_json());
            }
            pins_obj.insert(wf_id.clone(), Value::Object(step_map));
        }
        let mut agents_obj = Map::new();
        for (agent_id, allowed) in &self.auto_pick.agents {
            agents_obj.insert(agent_id.clone(), Value::Bool(*allowed));
        }
        let pool_val = match &self.auto_pick.pool {
            None => Value::Null,
            Some(list) => Value::Array(list.iter().map(AutoModelCandidate::to_json).collect()),
        };
        json!({
            "version": WORKFLOWS_VERSION,
            "entries": Value::Object(entries_obj),
            "pins": Value::Object(pins_obj),
            "suggest": self.suggest,
            "autoPick": {
                "agents": Value::Object(agents_obj),
                "pool": pool_val,
            },
        })
    }

    pub(super) fn parse_json(root: &Value) -> Result<Self, &'static str> {
        let obj = root.as_object().ok_or(REQUEST_FAILED)?;
        // Automatically migrate v1 flat `autoPick` maps into v2 `{ agents, pool }`.
        match obj.get("version").and_then(Value::as_u64) {
            Some(1) | Some(WORKFLOWS_VERSION) => {}
            _ => return Err(UNSUPPORTED_VERSION),
        }
        let raw_entries = obj
            .get("entries")
            .and_then(Value::as_object)
            .ok_or(REQUEST_FAILED)?;
        let mut entries = BTreeMap::new();
        for (id, raw) in raw_entries {
            if !is_valid_workflow_id(id) {
                continue;
            }
            if let Some(rec) = LibraryRecord::from_json(raw) {
                entries.insert(id.clone(), rec);
            }
        }
        let mut pins = BTreeMap::new();
        if let Some(raw_pins) = obj.get("pins").and_then(Value::as_object) {
            for (wf_id, steps_val) in raw_pins {
                let Some(steps_obj) = steps_val.as_object() else {
                    continue;
                };
                let mut kept = BTreeMap::new();
                for (step_id, pick_val) in steps_obj {
                    if let Some(pick) = StepPick::from_stored_json(pick_val) {
                        kept.insert(step_id.clone(), pick);
                    }
                }
                if !kept.is_empty() {
                    pins.insert(wf_id.clone(), kept);
                }
            }
        }
        let mut auto_agents = BTreeMap::new();
        let mut auto_pool: Option<Vec<AutoModelCandidate>> = None;
        if let Some(raw_ap) = obj.get("autoPick").and_then(Value::as_object) {
            if raw_ap.contains_key("agents") || raw_ap.contains_key("pool") {
                if let Some(raw_agents) = raw_ap.get("agents").and_then(Value::as_object) {
                    for (agent_id, allowed) in raw_agents {
                        if is_agent_id(agent_id)
                            && let Some(b) = allowed.as_bool()
                        {
                            auto_agents.insert(agent_id.clone(), b);
                        }
                    }
                }
                if let Some(raw_pool) = raw_ap.get("pool").and_then(Value::as_array) {
                    let mut valid = Vec::new();
                    for item in raw_pool {
                        if let Some(o) = item.as_object()
                            && let Some(aid) = o.get("agentId").and_then(Value::as_str)
                            && let Some(model) = o.get("model").and_then(Value::as_str)
                            && is_agent_id(aid)
                            && !model.trim().is_empty()
                            && utf16_len(model) <= AUTO_MODEL_ID_CHARS
                        {
                            valid.push(AutoModelCandidate {
                                agent_id: aid.to_owned(),
                                model: model.to_owned(),
                            });
                        }
                    }
                    auto_pool = Some(normalize_auto_model_pool(&valid));
                }
            } else {
                // Defensive upgrade if an unmigrated v1 map sits inside a v2 file.
                for (agent_id, allowed) in raw_ap {
                    if is_agent_id(agent_id)
                        && let Some(b) = allowed.as_bool()
                    {
                        auto_agents.insert(agent_id.clone(), b);
                    }
                }
            }
        }
        let suggest = obj.get("suggest").and_then(Value::as_bool).unwrap_or(true);
        Ok(Self {
            entries,
            pins,
            suggest,
            auto_pick: AutoPickConfig {
                agents: auto_agents,
                pool: auto_pool,
            },
        })
    }
}

fn parse_nonneg_time(val: &Value) -> Option<i64> {
    let n = parse_json_number_i64(val)?;
    (n >= 0).then_some(n)
}

fn parse_json_number_i64(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        Some(n)
    } else if let Some(u) = val.as_u64() {
        i64::try_from(u).ok()
    } else if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= i64::MIN as f64
        && f <= i64::MAX as f64
    {
        Some(f.trunc() as i64)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Safe file & directory helpers
// ---------------------------------------------------------------------------

pub(super) fn workflows_dir(profile: &Path) -> PathBuf {
    profile.join("workflows")
}

pub(super) fn approved_dir(profile: &Path) -> PathBuf {
    profile.join("workflow-approved")
}

pub(super) fn pending_dir(profile: &Path) -> PathBuf {
    profile.join("workflows").join(".pending")
}

pub(super) fn replaced_dir(profile: &Path) -> PathBuf {
    profile.join("workflow-replaced")
}

pub(super) fn state_workflows_path(profile: &Path) -> PathBuf {
    profile.join("state").join("workflows.json")
}

pub(super) fn read_checked_file_bytes(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<(Vec<u8>, Option<i64>)>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    if lmeta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    if fmeta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let mtime_ms = fmeta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > max_bytes {
        return Err(REQUEST_FAILED);
    }
    Ok(Some((bytes, mtime_ms)))
}

pub(super) fn probe_safe_dir(dir: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(super) fn ensure_safe_dir(dir: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|_| REQUEST_FAILED)?;
            let meta = fs::symlink_metadata(dir).map_err(|_| REQUEST_FAILED)?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            Ok(())
        }
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Loads `<profile>/state/workflows.json`. Missing file returns the empty v2
/// default; v1 files migrate transparently to v2; unsupported versions return
/// `Err("unsupported_version")`, symlink/reparse entries return
/// `Err("operation_restricted")`, and corrupt JSON returns `Err("request_failed")`.
pub(super) fn load_workflows_file(profile: &Path) -> Result<WorkflowsFile, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(WorkflowsFile::default());
    }
    let state_dir = profile.join("state");
    if !probe_safe_dir(&state_dir)? {
        return Ok(WorkflowsFile::default());
    }
    let path = state_workflows_path(profile);
    let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(WorkflowsFile::default());
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    WorkflowsFile::parse_json(&val)
}

/// Atomically persists `<profile>/state/workflows.json`.
pub(super) fn save_workflows_file(
    profile: &Path,
    file: &WorkflowsFile,
) -> Result<(), &'static str> {
    ensure_safe_dir(profile)?;
    let state_dir = profile.join("state");
    ensure_safe_dir(&state_dir)?;
    let path = state_workflows_path(profile);
    let json_bytes = serde_json::to_vec_pretty(&file.to_json()).map_err(|_| REQUEST_FAILED)?;
    write_atomic_bytes(&path, &json_bytes)
}

pub(super) fn write_atomic_bytes(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = target.parent().ok_or(REQUEST_FAILED)?;
    ensure_safe_dir(parent)?;

    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    let mut rand = [0u8; 8];
    getrandom::fill(&mut rand).map_err(|_| REQUEST_FAILED)?;
    let suffix = format!(
        ".tmp.{}.{}.{:016x}",
        std::process::id(),
        now_ms(),
        u64::from_le_bytes(rand)
    );
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(REQUEST_FAILED)?;
    let temp_path = parent.join(format!("{file_name}{suffix}"));

    let mut temp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|_| REQUEST_FAILED)?;

    if let Err(_) = temp_file
        .write_all(bytes)
        .and_then(|()| temp_file.sync_all())
    {
        drop(temp_file);
        let _ = fs::remove_file(&temp_path);
        return Err(REQUEST_FAILED);
    }
    drop(temp_file);

    for attempt in 0..RENAME_RETRIES {
        match fs::rename(&temp_path, target) {
            Ok(()) => return Ok(()),
            Err(err)
                if attempt + 1 < RENAME_RETRIES
                    && matches!(
                        err.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
                    ) =>
            {
                thread::sleep(RENAME_RETRY_BASE * (attempt + 1));
            }
            Err(_) => {
                let _ = fs::remove_file(&temp_path);
                return Err(REQUEST_FAILED);
            }
        }
    }
    let _ = fs::remove_file(&temp_path);
    Err(REQUEST_FAILED)
}

/// Exclusively creates a new file without overwriting an existing one.
/// Returns `Err(io::ErrorKind::AlreadyExists)` when the target already exists.
pub(super) fn write_new_exclusive(target: &Path, bytes: &[u8]) -> Result<(), io::Error> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(target);
        return Err(err);
    }
    Ok(())
}

pub(super) fn remove_file_if_exists(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(REQUEST_FAILED);
            }
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(REQUEST_FAILED),
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

// ---------------------------------------------------------------------------
// Workflow files enumeration & candidate resolution
// ---------------------------------------------------------------------------

pub(super) fn list_workflow_file_names(profile: &Path) -> Result<Vec<String>, &'static str> {
    let dir = workflows_dir(profile);
    if !probe_safe_dir(&dir)? {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&dir).map_err(|_| REQUEST_FAILED)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| REQUEST_FAILED)?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| REQUEST_FAILED)?;
        if is_symlink_or_reparse(&meta) {
            return Err(OPERATION_RESTRICTED);
        }
        if meta.is_file()
            && let Some(name) = entry.file_name().to_str()
        {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".yaml") || lower.ends_with(".yml") {
                names.push(name.to_owned());
            }
        }
    }
    Ok(names)
}

pub(super) fn matching_files_of(profile: &Path, id: &str) -> Result<Vec<PathBuf>, &'static str> {
    if !is_valid_workflow_id(id) {
        return Ok(Vec::new());
    }
    let dir = workflows_dir(profile);
    let names = list_workflow_file_names(profile)?;
    let mut matched: Vec<String> = names
        .into_iter()
        .filter(|name| file_stem_id(name).as_deref() == Some(id))
        .collect();
    sort_candidates(id, &mut matched);
    Ok(matched.into_iter().map(|n| dir.join(n)).collect())
}

pub(super) fn target_file_of(profile: &Path, id: &str) -> Result<PathBuf, &'static str> {
    let files = matching_files_of(profile, id)?;
    Ok(files
        .into_iter()
        .next()
        .unwrap_or_else(|| workflows_dir(profile).join(format!("{id}.yaml"))))
}

pub(super) fn approved_file_of(profile: &Path, id: &str) -> PathBuf {
    approved_dir(profile).join(format!("{id}.yaml"))
}

pub(super) fn pending_file_of(profile: &Path, id: &str) -> PathBuf {
    pending_dir(profile).join(format!("{id}.yaml"))
}

pub(super) fn read_verified_snapshot_text(
    path: &Path,
    expected_hash: &str,
) -> Result<Option<String>, &'static str> {
    if !is_valid_sha256(expected_hash) {
        return Ok(None);
    }
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    if !probe_safe_dir(parent)? {
        return Ok(None);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Ok(None),
    };
    if !is_regular_single_link_file(&meta) || meta.len() > WORKFLOW_FILE_BYTES as u64 {
        return Ok(None);
    }
    let Ok(bytes) = fs::read(path) else {
        return Ok(None);
    };
    if bytes.len() > WORKFLOW_FILE_BYTES {
        return Ok(None);
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    if sha256_hex(text.as_bytes()) == expected_hash {
        Ok(Some(text))
    } else {
        Ok(None)
    }
}

/// Extracts `knownTools` (`mcp` and `skills` by `name` and `id`) from raw
/// `settings.json`, matching `src/agent-host/host.ts` line 2189.
#[derive(Clone, Debug, Default)]
pub(super) struct KnownTools {
    pub(super) mcp: HashSet<String>,
    pub(super) skills: HashSet<String>,
}

pub(super) fn known_tools_from_raw(raw: &Value) -> KnownTools {
    let mut out = KnownTools::default();
    let Some(market) = raw.get("marketplace").and_then(Value::as_object) else {
        return out;
    };
    if let Some(mcp_arr) = market.get("mcp").and_then(Value::as_array) {
        for item in mcp_arr {
            if let Some(obj) = item.as_object() {
                if let Some(name) = obj.get("name").and_then(Value::as_str) {
                    out.mcp.insert(name.to_owned());
                }
                if let Some(id) = obj.get("id").and_then(Value::as_str) {
                    out.mcp.insert(id.to_owned());
                }
            }
        }
    }
    if let Some(skills_arr) = market.get("skills").and_then(Value::as_array) {
        for item in skills_arr {
            if let Some(obj) = item.as_object() {
                if let Some(name) = obj.get("name").and_then(Value::as_str) {
                    out.skills.insert(name.to_owned());
                }
                if let Some(id) = obj.get("id").and_then(Value::as_str) {
                    out.skills.insert(id.to_owned());
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// ReplacedCopies (`<profile>/workflow-replaced/<workflowId>/<copyId>.{yaml,json}`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct ReplacedState {
    pub(super) by: String,
    pub(super) record: Value,
    pub(super) pins: Value,
    pub(super) approved_text: Option<String>,
}

impl ReplacedState {
    fn to_json(&self) -> Value {
        json!({
            "by": self.by,
            "record": self.record,
            "pins": self.pins,
            "approvedText": self.approved_text,
        })
    }
}

pub(super) fn keep_replaced_copy(
    profile: &Path,
    workflow_id: &str,
    source_file: &Path,
    state: &ReplacedState,
    now: i64,
) -> Result<String, &'static str> {
    let mut rand = [0u8; 4];
    getrandom::fill(&mut rand).map_err(|_| REQUEST_FAILED)?;
    let copy_id = format!(
        "{:015}-{:02x}{:02x}{:02x}{:02x}",
        now.max(0),
        rand[0],
        rand[1],
        rand[2],
        rand[3]
    );
    let root = replaced_dir(profile);
    ensure_safe_dir(&root)?;
    let dir = root.join(workflow_id);
    ensure_safe_dir(&dir)?;

    let yaml_path = dir.join(format!("{copy_id}.yaml"));
    let state_path = dir.join(format!("{copy_id}.json"));

    let src_meta = fs::symlink_metadata(source_file).map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&src_meta) || src_meta.len() > WORKFLOW_FILE_BYTES as u64 {
        return Err(REQUEST_FAILED);
    }
    let bytes = fs::read(source_file).map_err(|_| REQUEST_FAILED)?;
    if bytes.len() > WORKFLOW_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }

    if write_new_exclusive(&yaml_path, &bytes).is_err() {
        let _ = drop_replaced_copy(profile, workflow_id, &copy_id);
        return Err(REQUEST_FAILED);
    }
    let state_bytes = serde_json::to_vec(&state.to_json()).map_err(|_| REQUEST_FAILED)?;
    if write_atomic_bytes(&state_path, &state_bytes).is_err() {
        let _ = drop_replaced_copy(profile, workflow_id, &copy_id);
        return Err(REQUEST_FAILED);
    }
    Ok(copy_id)
}

pub(super) fn replaced_copy_matches(
    profile: &Path,
    workflow_id: &str,
    copy_id: &str,
    target_file: &Path,
) -> bool {
    let copy_path = replaced_dir(profile)
        .join(workflow_id)
        .join(format!("{copy_id}.yaml"));
    let (Ok(copy_bytes), Ok(cur_bytes)) = (fs::read(copy_path), fs::read(target_file)) else {
        return false;
    };
    copy_bytes == cur_bytes
}

pub(super) fn read_replaced_state(
    profile: &Path,
    workflow_id: &str,
    copy_id: &str,
) -> Result<Option<ReplacedState>, &'static str> {
    if !is_valid_workflow_id(workflow_id) || !is_valid_copy_id(copy_id) {
        return Ok(None);
    }
    let root = replaced_dir(profile);
    if !probe_safe_dir(&root)? {
        return Ok(None);
    }
    let dir = root.join(workflow_id);
    if !probe_safe_dir(&dir)? {
        return Ok(None);
    }
    let state_path = dir.join(format!("{copy_id}.json"));
    let Some((bytes, _)) = read_checked_file_bytes(&state_path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(None);
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Ok(None);
    };
    let Some(by) = obj.get("by").and_then(Value::as_str) else {
        return Ok(None);
    };
    Ok(Some(ReplacedState {
        by: by.to_owned(),
        record: obj.get("record").cloned().unwrap_or(Value::Null),
        pins: obj.get("pins").cloned().unwrap_or(Value::Null),
        approved_text: obj
            .get("approvedText")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }))
}

pub(super) fn put_back_replaced_copy(
    profile: &Path,
    workflow_id: &str,
    copy_id: &str,
    target_file: &Path,
) -> Result<(), &'static str> {
    let copy_path = replaced_dir(profile)
        .join(workflow_id)
        .join(format!("{copy_id}.yaml"));
    let meta = fs::symlink_metadata(&copy_path).map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&meta) || meta.len() > WORKFLOW_FILE_BYTES as u64 {
        return Err(REQUEST_FAILED);
    }
    let bytes = fs::read(&copy_path).map_err(|_| REQUEST_FAILED)?;
    write_atomic_bytes(target_file, &bytes)
}

pub(super) fn prune_replaced_copies(profile: &Path, workflow_id: &str) {
    let dir = replaced_dir(profile).join(workflow_id);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut ids: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let stem = name.split('.').next().unwrap_or("");
        if is_valid_copy_id(stem) && seen.insert(stem.to_owned()) {
            ids.push(stem.to_owned());
        }
    }
    ids.sort();
    if ids.len() <= MAX_CONFIG_BACKUPS {
        return;
    }
    for id in &ids[..ids.len() - MAX_CONFIG_BACKUPS] {
        let _ = drop_replaced_copy(profile, workflow_id, id);
    }
}

pub(super) fn drop_replaced_copy(
    profile: &Path,
    workflow_id: &str,
    copy_id: &str,
) -> Result<(), &'static str> {
    let dir = replaced_dir(profile).join(workflow_id);
    let _ = remove_file_if_exists(&dir.join(format!("{copy_id}.yaml")));
    let _ = remove_file_if_exists(&dir.join(format!("{copy_id}.json")));
    Ok(())
}

pub(super) fn drop_all_replaced_copies(
    profile: &Path,
    workflow_id: &str,
) -> Result<(), &'static str> {
    let root = replaced_dir(profile);
    if !probe_safe_dir(&root)? {
        return Ok(());
    }
    let dir = root.join(workflow_id);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            fs::remove_dir_all(&dir).map_err(|_| REQUEST_FAILED)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}
