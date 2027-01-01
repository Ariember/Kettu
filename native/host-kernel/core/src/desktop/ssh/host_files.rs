//! Wire action adapter for `hosts.hostFiles` over [`super::hub::SshHostHub`] and
//! [`super::transfers::jobs::TransferJobController`].

use std::collections::HashSet;
use std::sync::{Arc, Weak};

use serde_json::{Map, Value, json};

use crate::desktop::files::redact_log_text;
use crate::transport::session::{PortErrorCode, SessionError};
use crate::transport::streams::PushOverwriteMode;
use crate::transport::transfer::{MAX_SAFE_JS_INT, MAX_TRANSFER_BYTES, validate_transfer_filename};

use super::hub::{HubError, HubEvent, HubRequestChannel, HubState, SshHostHub};
use super::transfers::jobs::{
    StagedDownloadRequest, StagedUploadRequest, TransferControllerConfig, TransferJobController,
    TransferScope, project_host_files_released_reply, project_host_files_transfer_reply,
};
use super::tunnels::RemoteTunnelsHub;

#[cfg(test)]
mod tests;

const LIMIT: usize = 2_000;
const FILE_READ_LIMIT: u64 = 1024 * 1024;
const MAX_PATH_BYTES: usize = 4_096;
const MAX_HOST_ID_BYTES: usize = 256;
const MAX_NAME_BYTES: usize = 255;
const MAX_ROOT_LABEL_BYTES: usize = 128;
const MAX_ROOTS: usize = 64;
const REDACTED: &str = "<redacted>";

const BASE_FIELDS: &[&str] = &["action", "hostId", "generation", "page", "op"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    host_id: String,
    generation: u64,
    page: u32,
}

#[derive(Debug, Clone)]
struct RootItem {
    label: String,
    path: String,
}

#[derive(Debug, Clone)]
struct Roots {
    sep: char,
    home: String,
    roots: Vec<RootItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Dir,
    Symlink,
}

impl EntryKind {
    fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "file" => Some(Self::File),
            "dir" => Some(Self::Dir),
            "symlink" => Some(Self::Symlink),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Dir => "dir",
            Self::Symlink => "symlink",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    name: String,
    path: String,
    kind: EntryKind,
    size: u64,
    mtime_ms: f64,
    hidden: bool,
    readable: bool,
    writable: bool,
}

struct Directory {
    roots: Roots,
    path: String,
    parent: Option<String>,
    rows: Vec<Entry>,
    revision: u64,
    writable: bool,
}

struct ActivePreview {
    index: usize,
    entry: Entry,
    version: String,
    id: u64,
}

struct ActiveTransfer {
    controller: TransferJobController,
    ticket: String,
    scope: TransferScope,
}

pub struct HostFiles {
    closed: bool,
    epoch: u64,
    sequence: u64,
    current: Option<Scope>,
    channel: Option<HubRequestChannel>,
    pinned_hub: Option<Weak<SshHostHub>>,
    directory: Option<Directory>,
    preview: Option<ActivePreview>,
    transfer: Option<ActiveTransfer>,
    transfer_config: TransferControllerConfig,
}

impl Default for HostFiles {
    fn default() -> Self {
        Self::with_transfer_config(TransferControllerConfig::single_host_transfer())
    }
}

impl HostFiles {
    fn with_transfer_config(transfer_config: TransferControllerConfig) -> Self {
        Self {
            closed: false,
            epoch: 0,
            sequence: 0,
            current: None,
            channel: None,
            pinned_hub: None,
            directory: None,
            preview: None,
            transfer: None,
            transfer_config,
        }
    }

    pub fn active(&self) -> bool {
        if self.closed {
            return false;
        }
        if self.transfer.is_some() {
            return true;
        }
        self.current.is_some()
            && self
                .channel
                .as_ref()
                .is_some_and(HubRequestChannel::is_active)
    }

    pub fn on_hub_event(&mut self, event: &HubEvent) {
        let Some(scope) = self.current.as_ref() else {
            return;
        };
        let is_lifecycle = matches!(
            event,
            HubEvent::StateChanged { .. }
                | HubEvent::Connected { .. }
                | HubEvent::Disconnected { .. }
                | HubEvent::Closed { .. }
                | HubEvent::Resync { .. }
                | HubEvent::Closing { .. }
        );
        if !is_lifecycle {
            return;
        }

        let explicit_invalidate = match event {
            HubEvent::Closed {
                host_id: Some(id), ..
            }
            | HubEvent::Disconnected {
                host_id: Some(id), ..
            }
            | HubEvent::Closing { host_id: id, .. } => id == &scope.host_id,
            HubEvent::Resync {
                host_id: Some(id),
                generation,
            }
            | HubEvent::Connected {
                host_id: id,
                generation,
                ..
            } => id == &scope.host_id && *generation != scope.generation,
            HubEvent::StateChanged {
                state,
                generation,
                host_id: Some(id),
                ..
            } => {
                id == &scope.host_id
                    && (*state != HubState::Online || *generation != scope.generation)
            }
            _ => false,
        };

        let channel_inactive = self.channel.as_ref().is_some_and(|ch| !ch.is_active());

        if explicit_invalidate || channel_inactive {
            self.clear();
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.clear();
    }

    pub fn handle(&mut self, hub: Arc<SshHostHub>, data: &Value) -> Result<Value, &'static str> {
        if self.closed {
            return Err("session_closed");
        }
        let body = data.as_object().ok_or("invalid_request")?;
        let action = body.get("action").and_then(Value::as_str);
        let host_id = body.get("hostId").and_then(Value::as_str);
        if action != Some("hostFiles") || !host_id.is_some_and(|id| is_plain(id, MAX_HOST_ID_BYTES))
        {
            return Err("operation_restricted");
        }
        let scope = Scope {
            host_id: host_id.unwrap().to_owned(),
            generation: parse_integer(body.get("generation"), 1)?,
            page: u32::try_from(parse_integer(body.get("page"), 1)?)
                .map_err(|_| "invalid_request")?,
        };
        let op = body.get("op").and_then(Value::as_str);

        if op == Some("dismiss") {
            check_fields(body, &[])?;
            if self.current.as_ref() == Some(&scope) {
                self.clear();
            }
            return Ok(scope_reply(&scope, json!({ "kind": "closed" })));
        }

        if hub.settings_generation(&scope.host_id) != Some(scope.generation) {
            if self.current.as_ref() == Some(&scope) {
                self.clear();
            }
            return Err("session_closed");
        }

        let same_scope = self.current.as_ref() == Some(&scope);
        if same_scope {
            let same_hub = self
                .pinned_hub
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|pinned| Arc::ptr_eq(&pinned, &hub));
            let active_channel = self
                .channel
                .as_ref()
                .is_some_and(HubRequestChannel::is_active);
            if !same_hub || !active_channel {
                self.clear();
                return Err("session_closed");
            }
        } else {
            let allowed_initial =
                op == Some("open") || (op == Some("prepare") && !body.contains_key("revision"));
            if !allowed_initial {
                return Err("conflict");
            }
            let channel = hub.request_channel().map_err(|err| map_hub_error(&err))?;
            if channel.host_id() != scope.host_id || channel.generation() != scope.generation {
                return Err("session_closed");
            }
            self.clear();
            if self.closed {
                return Err("session_closed");
            }
            self.current = Some(scope.clone());
            self.channel = Some(channel);
            self.pinned_hub = Some(Arc::downgrade(&hub));
        }

        let start_epoch = self.epoch;
        let result = self.dispatch(&hub, &scope, op, body);
        match result {
            Ok(reply) => {
                if self.ensure_active(&hub, &scope).is_err() {
                    self.clear();
                    return Err("session_closed");
                }
                if self.epoch != start_epoch {
                    self.clear();
                    return Err("conflict");
                }
                Ok(reply)
            }
            Err(code) => {
                if !same_scope && self.directory.is_none() && self.transfer.is_none() {
                    self.clear();
                }
                Err(code)
            }
        }
    }

    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.current = None;
        self.channel = None;
        self.pinned_hub = None;
        self.directory = None;
        self.preview = None;
        if let Some(active) = self.transfer.take() {
            active.controller.close();
        }
    }

    fn ensure_active(&self, hub: &SshHostHub, scope: &Scope) -> Result<(), &'static str> {
        if self.closed
            || self.current.as_ref() != Some(scope)
            || hub.settings_generation(&scope.host_id) != Some(scope.generation)
            || !self
                .channel
                .as_ref()
                .is_some_and(HubRequestChannel::is_active)
        {
            return Err("session_closed");
        }
        Ok(())
    }

    fn rpc(
        &self,
        hub: &SshHostHub,
        scope: &Scope,
        method: &str,
        params: Value,
    ) -> Result<Value, &'static str> {
        self.ensure_active(hub, scope)?;
        let channel = self.channel.as_ref().ok_or("session_closed")?;
        let response = channel
            .request_json(method, params, None)
            .map_err(|err| map_hub_error(&err))?;
        self.ensure_active(hub, scope)?;
        Ok(response)
    }

    fn dispatch(
        &mut self,
        hub: &Arc<SshHostHub>,
        scope: &Scope,
        op: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        if self.transfer.is_some() {
            let expected = self.transfer.as_ref().unwrap().ticket.as_str();
            if body.get("ticket").and_then(Value::as_str) != Some(expected) {
                return Err("conflict");
            }
            return match op {
                Some("start") => {
                    check_confirmed(body, &["ticket"])?;
                    let active = self.transfer.as_ref().unwrap();
                    let view = active
                        .controller
                        .start_staged_upload(&active.scope, &active.ticket)
                        .map_err(|err| err.safe_code())?;
                    project_host_files_transfer_reply(&active.scope, &view)
                        .map_err(|err| err.safe_code())
                }
                Some("status") => {
                    check_fields(body, &["ticket"])?;
                    let active = self.transfer.as_ref().unwrap();
                    let view = active
                        .controller
                        .status(&active.scope, &active.ticket)
                        .map_err(|err| err.safe_code())?;
                    project_host_files_transfer_reply(&active.scope, &view)
                        .map_err(|err| err.safe_code())
                }
                Some("release") => {
                    check_fields(body, &["ticket"])?;
                    let active = self.transfer.take().unwrap();
                    let reply_scope = active.scope.clone();
                    let _ = active.controller.release(&active.scope, &active.ticket);
                    active.controller.close();
                    project_host_files_released_reply(&reply_scope).map_err(|err| err.safe_code())
                }
                _ => Err("invalid_request"),
            };
        }

        match op {
            Some("open") => {
                check_fields(body, &[])?;
                let raw_roots = self.rpc(hub, scope, "fs.roots", Value::Null)?;
                let roots = parse_roots(&raw_roots)?;
                let home = roots.home.clone();
                self.load(hub, scope, roots, home, false)
            }
            Some("list") => {
                check_fields(body, &["revision", "navigation", "index", "hidden"])?;
                self.require_listing(body)?;
                let hidden = body
                    .get("hidden")
                    .and_then(Value::as_bool)
                    .ok_or("invalid_request")?;
                let target = match body.get("navigation").and_then(Value::as_str) {
                    Some("child") => {
                        let (_, entry) = self.resolve_row(hub, scope, body, true)?;
                        if entry.kind != EntryKind::Dir {
                            return Err("operation_restricted");
                        }
                        entry.path
                    }
                    Some("parent") => self
                        .directory
                        .as_ref()
                        .and_then(|dir| dir.parent.clone())
                        .ok_or("invalid_request")?,
                    Some("root") => {
                        let idx = parse_usize_index(body.get("index"))?;
                        self.directory
                            .as_ref()
                            .and_then(|dir| dir.roots.roots.get(idx))
                            .map(|root| root.path.clone())
                            .ok_or("invalid_request")?
                    }
                    Some("refresh") => self
                        .directory
                        .as_ref()
                        .map(|dir| dir.path.clone())
                        .ok_or("conflict")?,
                    _ => return Err("invalid_request"),
                };
                let roots = self
                    .directory
                    .as_ref()
                    .map(|dir| dir.roots.clone())
                    .ok_or("conflict")?;
                self.load(hub, scope, roots, target, hidden)
            }
            Some("inspect") => self.inspect(hub, scope, body),
            Some(op @ ("save" | "mkdir" | "rename" | "trash")) => self.change(hub, scope, op, body),
            Some("prepare") => self.prepare_upload(hub, scope, body),
            Some("download") => self.start_download(hub, scope, body),
            _ => Err("invalid_request"),
        }
    }

    fn load(
        &mut self,
        hub: &SshHostHub,
        scope: &Scope,
        roots: Roots,
        folder: String,
        hidden: bool,
    ) -> Result<Value, &'static str> {
        if !is_valid_location(roots.sep, &folder) || is_sensitive(&folder) {
            return Err("operation_restricted");
        }
        let stat = self.rpc(hub, scope, "fs.stat", json!({ "path": folder }))?;
        if stat.get("path").and_then(Value::as_str) != Some(folder.as_str())
            || stat.get("kind").and_then(Value::as_str) != Some("dir")
            || stat.get("readable").and_then(Value::as_bool) != Some(true)
        {
            return Err("operation_restricted");
        }
        let writable = stat.get("writable").and_then(Value::as_bool) == Some(true);

        let contents = self.rpc(
            hub,
            scope,
            "fs.listDir",
            json!({
                "path": folder,
                "includeHidden": hidden,
                "limit": LIMIT,
            }),
        )?;

        let parent_dir = remote_dirname(roots.sep, &folder);
        let expected_parent = (parent_dir != folder).then(|| parent_dir.to_owned());

        let path_matches = contents.get("path").and_then(Value::as_str) == Some(folder.as_str());
        let parent_matches = match (&expected_parent, contents.get("parent")) {
            (None, Some(Value::Null)) => true,
            (Some(exp), Some(Value::String(actual))) => actual == exp,
            _ => false,
        };
        let raw_entries = contents
            .get("entries")
            .and_then(Value::as_array)
            .ok_or("invalid_request")?;
        let truncated = contents
            .get("truncated")
            .and_then(Value::as_bool)
            .ok_or("invalid_request")?;
        if !path_matches || !parent_matches || raw_entries.len() > LIMIT {
            return Err("invalid_request");
        }

        let mut seen = HashSet::with_capacity(raw_entries.len());
        let mut rows = Vec::with_capacity(raw_entries.len());
        for raw in raw_entries {
            let Some(entry) = parse_valid_entry(raw, roots.sep, &folder) else {
                continue;
            };
            if seen.contains(&entry.path)
                || (!hidden && (entry.hidden || entry.name.starts_with('.')))
            {
                continue;
            }
            seen.insert(entry.path.clone());
            rows.push(entry);
        }
        let skipped = raw_entries.len() - rows.len();

        self.sequence = self.sequence.checked_add(1).ok_or("request_failed")?;
        let revision = self.sequence;
        let root_labels: Vec<String> = roots.roots.iter().map(|r| r.label.clone()).collect();
        let projected: Vec<Value> = rows.iter().map(project_entry).collect();

        let has_parent = expected_parent.is_some();
        self.directory = Some(Directory {
            roots,
            path: folder.clone(),
            parent: expected_parent,
            rows,
            revision,
            writable,
        });
        self.preview = None;

        Ok(scope_reply(
            scope,
            json!({
                "kind": "directory",
                "revision": revision,
                "roots": root_labels,
                "folder": folder,
                "parent": has_parent,
                "hidden": hidden,
                "entries": projected,
                "writable": writable,
                "truncated": truncated,
                "skipped": skipped,
            }),
        ))
    }

    fn require_listing(&self, body: &Map<String, Value>) -> Result<&Directory, &'static str> {
        let dir = self.directory.as_ref().ok_or("conflict")?;
        if parse_integer(body.get("revision"), 1)? != dir.revision {
            return Err("conflict");
        }
        Ok(dir)
    }

    fn resolve_row(
        &self,
        hub: &SshHostHub,
        scope: &Scope,
        body: &Map<String, Value>,
        require_readable: bool,
    ) -> Result<(usize, Entry), &'static str> {
        let dir = self.require_listing(body)?;
        let index = parse_usize_index(body.get("index"))?;
        let entry = dir
            .rows
            .get(index)
            .filter(|row| {
                row.kind != EntryKind::Symlink
                    && !is_sensitive(&row.path)
                    && (!require_readable || row.readable)
            })
            .cloned()
            .ok_or("operation_restricted")?;

        let fresh = self.rpc(hub, scope, "fs.stat", json!({ "path": entry.path }))?;
        let fresh_kind = fresh
            .get("kind")
            .and_then(Value::as_str)
            .and_then(EntryKind::from_wire);
        let fresh_size = parse_safe_u64(fresh.get("size"));
        let fresh_mtime = parse_finite_f64(fresh.get("mtimeMs"));
        if fresh.get("path").and_then(Value::as_str) != Some(entry.path.as_str())
            || fresh_kind != Some(entry.kind)
            || fresh_size != Some(entry.size)
            || fresh.get("name").and_then(Value::as_str) != Some(entry.name.as_str())
            || fresh_mtime != Some(entry.mtime_ms)
        {
            return Err("conflict");
        }
        if require_readable && fresh.get("readable").and_then(Value::as_bool) != Some(true) {
            return Err("operation_restricted");
        }
        Ok((index, entry))
    }

    fn inspect(
        &mut self,
        hub: &SshHostHub,
        scope: &Scope,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        check_fields(body, &["revision", "index"])?;
        let (index, entry) = self.resolve_row(hub, scope, body, true)?;
        if entry.kind != EntryKind::File {
            return Err("operation_restricted");
        }
        self.preview = None;
        self.sequence = self.sequence.checked_add(1).ok_or("request_failed")?;
        let preview_id = self.sequence;

        if entry.size > FILE_READ_LIMIT {
            return Ok(scope_reply(
                scope,
                json!({
                    "kind": "preview",
                    "index": index,
                    "preview": preview_id,
                    "format": "too-large",
                }),
            ));
        }

        let file = self.rpc(
            hub,
            scope,
            "fs.read",
            json!({ "path": entry.path, "asText": true }),
        )?;
        if file.get("path").and_then(Value::as_str) != Some(entry.path.as_str()) {
            return Err("conflict");
        }
        let kind = file.get("kind").and_then(Value::as_str).ok_or("conflict")?;
        if matches!(kind, "media" | "binary") {
            return Ok(scope_reply(
                scope,
                json!({
                    "kind": "preview",
                    "index": index,
                    "preview": preview_id,
                    "format": "binary",
                }),
            ));
        }
        if kind == "too-large"
            || file
                .get("size")
                .and_then(Value::as_f64)
                .is_some_and(|size| size > FILE_READ_LIMIT as f64)
        {
            return Ok(scope_reply(
                scope,
                json!({
                    "kind": "preview",
                    "index": index,
                    "preview": preview_id,
                    "format": "too-large",
                }),
            ));
        }

        let raw_text = file.get("text").and_then(Value::as_str).ok_or("conflict")?;
        let file_size = parse_safe_u64(file.get("size")).ok_or("conflict")?;
        let version = file
            .get("version")
            .and_then(Value::as_str)
            .ok_or("conflict")?;
        if kind != "text"
            || file_size != entry.size
            || raw_text.len() > FILE_READ_LIMIT as usize
            || !is_sha256_hex(version)
        {
            return Err("conflict");
        }

        let text = redact_log_text(raw_text);
        let redacted = text != raw_text || text.contains(REDACTED);
        let editable = entry.writable
            && file.get("editable").and_then(Value::as_bool) == Some(true)
            && !redacted;
        if editable {
            self.preview = Some(ActivePreview {
                index,
                entry,
                version: version.to_owned(),
                id: preview_id,
            });
        }

        Ok(scope_reply(
            scope,
            json!({
                "kind": "preview",
                "index": index,
                "preview": preview_id,
                "format": "text",
                "text": text,
                "redacted": redacted,
                "editable": editable,
            }),
        ))
    }

    fn change(
        &mut self,
        hub: &SshHostHub,
        scope: &Scope,
        op: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        let (sep, dir_path, dir_writable) = {
            let dir = self.require_listing(body)?;
            (dir.roots.sep, dir.path.clone(), dir.writable)
        };

        match op {
            "mkdir" => {
                check_confirmed(body, &["revision", "name"])?;
                if !dir_writable {
                    return Err("operation_restricted");
                }
                let target = checked_name(sep, &dir_path, body.get("name"))?;
                let current = self.rpc(hub, scope, "fs.stat", json!({ "path": dir_path }))?;
                if current.get("path").and_then(Value::as_str) != Some(dir_path.as_str())
                    || current.get("kind").and_then(Value::as_str) != Some("dir")
                    || current.get("writable").and_then(Value::as_bool) != Some(true)
                {
                    return Err("operation_restricted");
                }
                self.rpc(hub, scope, "fs.mkdir", json!({ "path": target }))?;
            }
            "save" => {
                check_confirmed(body, &["revision", "index", "preview", "text"])?;
                let text = checked_text(body.get("text"))?;
                let shown = self.preview.as_ref().ok_or("conflict")?;
                if shown.id != parse_integer(body.get("preview"), 1)? {
                    return Err("conflict");
                }
                let expected_index = shown.index;
                let expected_entry = shown.entry.clone();
                let expected_version = shown.version.clone();
                let (index, entry) = self.resolve_row(hub, scope, body, true)?;
                if index != expected_index || entry != expected_entry || !entry.writable {
                    return Err("operation_restricted");
                }
                self.rpc(
                    hub,
                    scope,
                    "fs.write",
                    json!({
                        "path": entry.path,
                        "version": expected_version,
                        "text": text,
                    }),
                )?;
            }
            "rename" | "trash" => {
                let is_rename = op == "rename";
                if is_rename {
                    check_confirmed(body, &["revision", "index", "name"])?;
                } else {
                    check_confirmed(body, &["revision", "index"])?;
                }
                if !dir_writable {
                    return Err("operation_restricted");
                }
                let (_, entry) = self.resolve_row(hub, scope, body, false)?;
                if is_rename {
                    let to = checked_name(sep, &dir_path, body.get("name"))?;
                    if entry.path == to {
                        return Err("invalid_request");
                    }
                    self.rpc(
                        hub,
                        scope,
                        "fs.rename",
                        json!({ "from": entry.path, "to": to }),
                    )?;
                } else {
                    self.rpc(hub, scope, "fs.delete", json!({ "paths": [entry.path] }))?;
                }
            }
            _ => return Err("invalid_request"),
        }

        self.ensure_active(hub, scope)?;
        self.preview = None;
        // Keep the old revision usable only to refresh. A failed refresh must
        // never allow another change based on pre-mutation rows.
        if let Some(dir) = self.directory.as_mut() {
            dir.rows.clear();
            dir.writable = false;
        }
        Ok(scope_reply(scope, json!({ "kind": "changed" })))
    }

    fn prepare_upload(
        &mut self,
        hub: &Arc<SshHostHub>,
        scope: &Scope,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        check_confirmed(body, &["name", "bytes", "revision"])?;
        let name = file_name(body.get("name"))?;
        if !is_plain(&name, MAX_NAME_BYTES) || is_sensitive(&name) {
            return Err("operation_restricted");
        }
        let size = check_size(body.get("bytes"))?;

        let target_dir = if body.contains_key("revision") {
            let (sep, dir_path, dir_writable) = {
                let dir = self.require_listing(body)?;
                (dir.roots.sep, dir.path.clone(), dir.writable)
            };
            if !dir_writable {
                return Err("operation_restricted");
            }
            checked_name(sep, &dir_path, Some(&Value::String(name.clone())))?;
            let stat = self.rpc(hub, scope, "fs.stat", json!({ "path": dir_path }))?;
            if stat.get("path").and_then(Value::as_str) != Some(dir_path.as_str())
                || stat.get("kind").and_then(Value::as_str) != Some("dir")
                || stat.get("writable").and_then(Value::as_bool) != Some(true)
            {
                return Err("operation_restricted");
            }
            Some(dir_path)
        } else {
            None
        };

        self.ensure_active(hub, scope)?;
        let transfer_scope = TransferScope::for_host_files(
            scope.host_id.clone(),
            scope.generation,
            scope.page,
            hub.snapshot().supports_data_lane,
        );
        let controller = TransferJobController::new(
            Arc::clone(hub) as Arc<dyn RemoteTunnelsHub>,
            self.transfer_config.clone(),
        );
        let mut req = StagedUploadRequest::new(name, size);
        req.target_dir = target_dir;
        req.overwrite = PushOverwriteMode::Rename;
        // Sensitivity already checked with exact host-files rules above.
        req.block_sensitive = false;

        let view = match controller.prepare_staged_upload(&transfer_scope, req) {
            Ok(view) => view,
            Err(err) => {
                controller.close();
                return Err(err.safe_code());
            }
        };

        if let Err(code) = self.ensure_active(hub, scope) {
            controller.close();
            return Err(code);
        }

        let reply = match project_host_files_transfer_reply(&transfer_scope, &view) {
            Ok(reply) => reply,
            Err(err) => {
                controller.close();
                return Err(err.safe_code());
            }
        };

        self.transfer = Some(ActiveTransfer {
            controller,
            ticket: view.ticket,
            scope: transfer_scope,
        });
        Ok(reply)
    }

    fn start_download(
        &mut self,
        hub: &Arc<SshHostHub>,
        scope: &Scope,
        body: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        check_confirmed(body, &["revision", "index"])?;
        let dir_path = self.require_listing(body)?.path.clone();

        let mut req = if body.contains_key("index") {
            let (_, entry) = self.resolve_row(hub, scope, body, true)?;
            if entry.kind == EntryKind::File {
                if entry.size > MAX_TRANSFER_BYTES {
                    return Err("operation_restricted");
                }
                StagedDownloadRequest::file(entry.path, entry.size)
            } else {
                StagedDownloadRequest::archive(vec![entry.path])
            }
        } else {
            let stat = self.rpc(hub, scope, "fs.stat", json!({ "path": dir_path }))?;
            if stat.get("path").and_then(Value::as_str) != Some(dir_path.as_str())
                || stat.get("kind").and_then(Value::as_str) != Some("dir")
                || stat.get("readable").and_then(Value::as_bool) != Some(true)
                || is_sensitive(&dir_path)
            {
                return Err("operation_restricted");
            }
            StagedDownloadRequest::archive(vec![dir_path])
        };
        // Sensitivity already checked with exact host-files rules above.
        req.block_sensitive = false;

        let transfer_scope = TransferScope::for_host_files(
            scope.host_id.clone(),
            scope.generation,
            scope.page,
            hub.snapshot().supports_data_lane,
        );
        let controller = TransferJobController::new(
            Arc::clone(hub) as Arc<dyn RemoteTunnelsHub>,
            self.transfer_config.clone(),
        );
        let view = match controller.start_staged_download(&transfer_scope, req) {
            Ok(view) => view,
            Err(err) => {
                controller.close();
                return Err(err.safe_code());
            }
        };

        if let Err(code) = self.ensure_active(hub, scope) {
            controller.close();
            return Err(code);
        }

        let reply = match project_host_files_transfer_reply(&transfer_scope, &view) {
            Ok(reply) => reply,
            Err(err) => {
                controller.close();
                return Err(err.safe_code());
            }
        };

        self.transfer = Some(ActiveTransfer {
            controller,
            ticket: view.ticket,
            scope: transfer_scope,
        });
        Ok(reply)
    }
}

impl Drop for HostFiles {
    fn drop(&mut self) {
        self.close();
    }
}

fn scope_reply(scope: &Scope, mut body: Value) -> Value {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("hostId".to_owned(), json!(scope.host_id));
        obj.insert("generation".to_owned(), json!(scope.generation));
        obj.insert("page".to_owned(), json!(scope.page));
    }
    body
}

fn check_fields(body: &Map<String, Value>, extra: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        let k = key.as_str();
        if !BASE_FIELDS.contains(&k) && !extra.contains(&k) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn check_confirmed(body: &Map<String, Value>, extra: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        let k = key.as_str();
        if k != "confirmed" && !BASE_FIELDS.contains(&k) && !extra.contains(&k) {
            return Err("unexpected_field");
        }
    }
    if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err("operation_restricted");
    }
    Ok(())
}

fn parse_safe_u64(value: Option<&Value>) -> Option<u64> {
    let num = value?.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_JS_INT).then_some(u);
    }
    let f = num.as_f64()?;
    if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > MAX_SAFE_JS_INT as f64 {
        return None;
    }
    Some(f as u64)
}

fn parse_finite_f64(value: Option<&Value>) -> Option<f64> {
    let f = value?.as_f64()?;
    f.is_finite().then_some(f)
}

fn parse_integer(value: Option<&Value>, min: u64) -> Result<u64, &'static str> {
    let n = parse_safe_u64(value).ok_or("invalid_request")?;
    if n < min {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_usize_index(value: Option<&Value>) -> Result<usize, &'static str> {
    let n = parse_integer(value, 0)?;
    usize::try_from(n).map_err(|_| "invalid_request")
}

fn check_size(value: Option<&Value>) -> Result<u64, &'static str> {
    let size = parse_safe_u64(value).ok_or("invalid_request")?;
    if size > MAX_TRANSFER_BYTES {
        return Err("operation_restricted");
    }
    Ok(size)
}

fn file_name(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value.and_then(Value::as_str).ok_or("invalid_path")?;
    validate_transfer_filename(raw)
}

fn checked_text(value: Option<&Value>) -> Result<&str, &'static str> {
    let text = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if text.contains('\0') {
        return Err("invalid_request");
    }
    if text.len() > FILE_READ_LIMIT as usize {
        return Err("text_too_long");
    }
    if text.contains(REDACTED) || redact_log_text(text) != text {
        return Err("operation_restricted");
    }
    Ok(text)
}

fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

fn is_unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'
        )
}

fn is_plain(value: &str, max_bytes: usize) -> bool {
    if value.is_empty() || value.len() > max_bytes {
        return false;
    }
    if value.trim_matches(is_js_whitespace) != value {
        return false;
    }
    if value.chars().any(is_unsafe_char) {
        return false;
    }
    !redact_log_text(value).contains(REDACTED)
}

fn is_valid_location(sep: char, value: &str) -> bool {
    if !is_plain(value, MAX_PATH_BYTES) {
        return false;
    }
    match sep {
        '/' => {
            if !value.starts_with('/') || value.contains("//") {
                return false;
            }
            if value == "/" {
                return true;
            }
            let rest = value[1..].strip_suffix('/').unwrap_or(&value[1..]);
            !rest.is_empty() && rest.split('/').all(|seg| !matches!(seg, "" | "." | ".."))
        }
        '\\' => {
            let bytes = value.as_bytes();
            if bytes.len() < 3
                || !bytes[0].is_ascii_alphabetic()
                || bytes[1] != b':'
                || bytes[2] != b'\\'
            {
                return false;
            }
            if value.contains('/') || value.contains("\\\\") {
                return false;
            }
            if value.len() == 3 {
                return true;
            }
            let rest = value[3..].strip_suffix('\\').unwrap_or(&value[3..]);
            !rest.is_empty() && rest.split('\\').all(|seg| !matches!(seg, "" | "." | ".."))
        }
        _ => false,
    }
}

fn remote_dirname(sep: char, path: &str) -> &str {
    match sep {
        '/' => {
            let trimmed = path.trim_end_matches('/');
            if trimmed.is_empty() {
                return "/";
            }
            match trimmed.rfind('/') {
                Some(0) | None => "/",
                Some(idx) => &trimmed[..idx],
            }
        }
        '\\' => {
            let root = &path[..3];
            let rest = path[3..].trim_end_matches('\\');
            if rest.is_empty() {
                return root;
            }
            match rest.rfind('\\') {
                None => root,
                Some(idx) => &path[..3 + idx],
            }
        }
        _ => path,
    }
}

fn remote_join(sep: char, folder: &str, name: &str) -> String {
    if folder.ends_with(sep) {
        format!("{folder}{name}")
    } else {
        format!("{folder}{sep}{name}")
    }
}

fn child_path(sep: char, folder: &str, name: &str) -> Option<String> {
    if !is_plain(name, MAX_NAME_BYTES) || name.contains(['/', '\\']) || matches!(name, "." | "..") {
        return None;
    }
    if sep == '\\'
        && (name
            .bytes()
            .any(|b| matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*'))
            || name.ends_with('.'))
    {
        return None;
    }
    let result = remote_join(sep, folder, name);
    (is_valid_location(sep, &result) && remote_dirname(sep, &result) == folder).then_some(result)
}

fn checked_name(sep: char, folder: &str, value: Option<&Value>) -> Result<String, &'static str> {
    let safe_name = file_name(value)?;
    let result = child_path(sep, folder, &safe_name).ok_or("operation_restricted")?;
    if is_sensitive(&result) {
        return Err("operation_restricted");
    }
    Ok(result)
}

pub(super) fn is_sensitive(value: &str) -> bool {
    let normalized = value.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&last) = segments.last() else {
        return false;
    };

    for (idx, seg) in segments.iter().enumerate() {
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".ssh" | ".gnupg" | ".aws" | ".azure" | ".kube"
        ) {
            return true;
        }
        if lower == ".config"
            && segments
                .get(idx + 1)
                .is_some_and(|next| next.eq_ignore_ascii_case("gcloud"))
        {
            return true;
        }
    }

    let last_lower = last.to_ascii_lowercase();
    if last_lower == ".env"
        || last_lower.starts_with(".env.")
        || matches!(
            last_lower.as_str(),
            ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".git-credentials"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "credentials.json"
        )
    {
        return true;
    }

    for ext in [".pem", ".key", ".p12", ".pfx"] {
        if last_lower.len() > ext.len() && last_lower.ends_with(ext) {
            return true;
        }
    }

    false
}

fn parse_roots(raw: &Value) -> Result<Roots, &'static str> {
    let obj = raw.as_object().ok_or("invalid_request")?;
    let sep = match obj.get("sep").and_then(Value::as_str) {
        Some("/") => '/',
        Some("\\") => '\\',
        _ => return Err("invalid_request"),
    };
    let home = obj
        .get("home")
        .and_then(Value::as_str)
        .filter(|h| is_valid_location(sep, h))
        .ok_or("invalid_request")?
        .to_owned();
    let arr = obj
        .get("roots")
        .and_then(Value::as_array)
        .ok_or("invalid_request")?;
    if arr.len() > MAX_ROOTS {
        return Err("invalid_request");
    }

    let mut has_home = false;
    let mut roots = Vec::with_capacity(arr.len());
    for item in arr {
        let item_obj = item.as_object().ok_or("invalid_request")?;
        let path = item_obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| is_valid_location(sep, p))
            .ok_or("invalid_request")?;
        let label = item_obj
            .get("label")
            .and_then(Value::as_str)
            .filter(|l| is_plain(l, MAX_ROOT_LABEL_BYTES))
            .ok_or("invalid_request")?;
        if path == home && item_obj.get("kind").and_then(Value::as_str) == Some("home") {
            has_home = true;
        }
        roots.push(RootItem {
            label: label.to_owned(),
            path: path.to_owned(),
        });
    }
    if !has_home {
        return Err("invalid_request");
    }
    Ok(Roots { sep, home, roots })
}

fn parse_valid_entry(raw: &Value, sep: char, folder: &str) -> Option<Entry> {
    let obj = raw.as_object()?;
    let name = obj.get("name")?.as_str()?;
    let path = obj.get("path")?.as_str()?;
    if child_path(sep, folder, name).as_deref() != Some(path) {
        return None;
    }
    let kind = EntryKind::from_wire(obj.get("kind")?.as_str()?)?;
    let size = parse_safe_u64(obj.get("size"))?;
    let mtime_ms = parse_finite_f64(obj.get("mtimeMs"))?;
    let hidden = obj.get("hidden")?.as_bool()?;
    let readable = obj.get("readable")?.as_bool()?;
    let writable = obj.get("writable")?.as_bool()?;
    Some(Entry {
        name: name.to_owned(),
        path: path.to_owned(),
        kind,
        size,
        mtime_ms,
        hidden,
        readable,
        writable,
    })
}

fn project_entry(row: &Entry) -> Value {
    json!({
        "name": row.name,
        "kind": row.kind.as_str(),
        "size": row.size,
        "mtimeMs": row.mtime_ms,
        "hidden": row.hidden,
        "readable": row.readable,
        "writable": row.writable,
        "protected": is_sensitive(&row.path) || row.kind == EntryKind::Symlink,
    })
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn map_hub_error(err: &HubError) -> &'static str {
    match err {
        HubError::StaleGeneration { .. }
        | HubError::Closed
        | HubError::Session(SessionError::StaleGeneration { .. })
        | HubError::Closing(_) => "session_closed",
        HubError::NotOnline => "agent_unavailable",
        HubError::OperationRestricted(_) => "operation_restricted",
        HubError::InvalidConfig(_) | HubError::Session(SessionError::InvalidParam(_)) => {
            "invalid_request"
        }
        HubError::Session(SessionError::CapacityExceeded | SessionError::PreAdoptRpcBusy) => {
            "session_busy"
        }
        HubError::HandshakeTimeout | HubError::WelcomeTimeout | HubError::RequestTimeout => {
            "timeout"
        }
        HubError::Rpc(rpc) => match rpc.code {
            PortErrorCode::Forbidden | PortErrorCode::Restricted => "operation_restricted",
            PortErrorCode::Busy => "session_busy",
            PortErrorCode::InvalidParams => "invalid_request",
            PortErrorCode::NotFound => "not_found",
            PortErrorCode::Conflict => "conflict",
            PortErrorCode::AuthRequired => "auth_required",
            PortErrorCode::Unavailable
            | PortErrorCode::AgentUnavailable
            | PortErrorCode::HostOffline => "agent_unavailable",
            PortErrorCode::UnknownMethod | PortErrorCode::Unsupported => "unsupported_op",
            PortErrorCode::Timeout => "timeout",
            _ => "request_failed",
        },
        _ => "request_failed",
    }
}
