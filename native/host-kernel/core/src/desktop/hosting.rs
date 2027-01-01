//! Local desktop `hosting` service handler.
//!
//! Direct hosting is opt-in. The broker binds sockets and authenticates
//! peers before any protected route is made available. Only a local owner
//! request for a specific pending invitation may obtain its link.

pub mod direct;
mod fs_safe;
mod pair;
mod parse;
mod relay;
mod settings;
mod status;
mod store;
mod web;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use fs_safe::{
    CONFLICT, HOST_START_FAILED, INVALID_REQUEST, NOT_FOUND, OPERATION_RESTRICTED,
    SESSION_NOT_STARTED, check_hosting_paths, detect_hostname, now_unix_ms, prepare_hosting_folder,
    validate_profile_root,
};
use parse::{
    DirectStatus, HostingEdit, ParsedRequest, normalize_device_name, parse_direct_status,
    parse_request,
};
use settings::{
    EffectiveSettings, apply_hosting_edit, load_effective_settings, persist_remote_settings,
};
use status::{SnapshotInputs, build_snapshot};
use store::{
    StoredOffDevice, assert_supported_devices_version, peek_account_id, peek_plain_text_key,
    peek_stored_devices, read_device_activity_offline, rename_device_offline,
    revoke_device_offline,
};
use web::HostingWeb;

/// Stateful local handler for desktop `hosting` service requests on one profile.
#[derive(Default)]
pub struct Hosting {
    revision: u64,
    last_port: Option<u16>,
    plain_text_key: bool,
    web_root: Option<PathBuf>,
    web: HostingWeb,
    off_devices: Vec<StoredOffDevice>,
    shown_device_ids: HashSet<String>,
    present: Option<bool>,
    #[cfg(test)]
    now_override: Option<i64>,
    #[cfg(test)]
    hostname_override: Option<String>,
}

pub struct Activation {
    pub plan: direct::Plan,
    settings: EffectiveSettings,
}

impl Activation {
    pub fn commit(self, profile: &Path, raw: &Value) -> Result<(), &'static str> {
        let current = load_effective_settings(profile, raw)?;
        if current.raw_map != self.settings.raw_map {
            return Err(CONFLICT);
        }
        persist_remote_settings(profile, &current.raw_map, &self.settings.remote)
    }
}

impl Hosting {
    /// Configures the packaged web client bundle directory used by `HostingWeb`.
    pub fn set_web_root(&mut self, web_root: Option<PathBuf>) {
        self.web_root = web_root;
    }

    /// Returns the latest committed snapshot revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the latest window presence reported via `hosting.presence`.
    pub fn present(&self) -> Option<bool> {
        self.present
    }

    pub fn web_root(&self) -> Option<PathBuf> {
        self.web_root.clone()
    }

    /// Validate confirmation before binding. Activation is only committed once
    /// the caller has a serving listener, including a working local identity.
    pub fn prepare_start(
        &self,
        profile: &Path,
        raw: &Value,
        data: &Value,
        interfaces: &[direct::Interface],
    ) -> Result<Activation, &'static str> {
        if parse_request(data)? != ParsedRequest::Start {
            return Err(INVALID_REQUEST);
        }
        check_hosting_paths(profile)?;
        assert_supported_devices_version(profile)?;
        let mut settings = load_effective_settings(profile, raw)?;
        if !settings.remote.direct.enabled
            && !(settings.cloud
                && (settings.remote.community_relay || settings.remote.official_relay))
        {
            return Err(if settings.remote.has_any_relay_enabled(settings.cloud) {
                "relay_unavailable"
            } else {
                OPERATION_RESTRICTED
            });
        }
        settings.remote.enabled = true;
        if let Some(port) = data.get("port").and_then(parse::parse_port_val) {
            settings.remote.direct.port = Some(port);
        }
        let plan = direct::build_plan(
            profile,
            settings.clone(),
            interfaces,
            direct::random_direct_port,
        )?
        .ok_or(HOST_START_FAILED)?;
        if plan.direct_enabled {
            settings.remote.direct.port = Some(plan.port);
        }
        Ok(Activation { plan, settings })
    }

    pub fn validate_stop(data: &Value) -> Result<(), &'static str> {
        if parse_request(data)? == ParsedRequest::Stop {
            Ok(())
        } else {
            Err(INVALID_REQUEST)
        }
    }

    pub fn service(
        &mut self,
        profile: &Path,
        raw: &Value,
        data: &Value,
        direct: Option<&Value>,
    ) -> Result<Value, &'static str> {
        self.service_live(profile, raw, data, direct, None)
    }

    pub fn service_live(
        &mut self,
        profile: &Path,
        raw: &Value,
        data: &Value,
        direct: Option<&Value>,
        server: Option<&direct::Server>,
    ) -> Result<Value, &'static str> {
        let request = parse_request(data)?;
        if let ParsedRequest::Presence { present } = request {
            self.present = Some(present);
            return Ok(json!({ "ok": true, "present": present }));
        }
        if request == ParsedRequest::ListenChoices {
            // The broker enumerates the interfaces and calls direct::listen_choices.
            return Err("unsupported_op");
        }
        let parsed = direct
            .map(|v| parse_direct_status(v).ok_or(INVALID_REQUEST))
            .transpose()?;
        validate_profile_root(profile)?;
        let mut effective = load_effective_settings(profile, raw)?;
        let server = server.filter(|s| s.listening());
        let direct_state = parsed.as_ref();
        if matches!(request, ParsedRequest::Stop) {
            if server.is_some() || direct_state.is_some() {
                return Err(CONFLICT);
            }
            if effective.remote.enabled {
                effective.remote.enabled = false;
                persist_remote_settings(profile, &effective.raw_map, &effective.remote)?;
            }
            self.off_devices = peek_stored_devices(profile);
            return Ok(self.commit_snapshot(profile, &effective, None));
        }
        if effective.remote.enabled && direct_state.is_none() && request == ParsedRequest::Status {
            return Err(HOST_START_FAILED);
        }
        let mut request = request;
        if let Some(server) = server {
            match request {
                ParsedRequest::Invite | ParsedRequest::Cancel | ParsedRequest::Answer => {
                    server.pair().request(
                        data,
                        direct.ok_or(HOST_START_FAILED)?,
                        server.relays().route(),
                    )?;
                    request = ParsedRequest::Status;
                }
                ParsedRequest::CopyOrDisplay => {
                    return server.pair().copy_link(
                        data,
                        direct.ok_or(HOST_START_FAILED)?,
                        server.relays().route().is_some(),
                    );
                }
                ParsedRequest::DisconnectDevice => {
                    if data["revision"] != self.revision {
                        return Err(CONFLICT);
                    }
                    let device = data["deviceId"].as_str().ok_or(INVALID_REQUEST)?;
                    if !self.shown_device_ids.contains(device) {
                        return Err(NOT_FOUND);
                    }
                    server.disconnect(device)?;
                    request = ParsedRequest::Status;
                }
                ParsedRequest::RetryRelay | ParsedRequest::Measure => {
                    server.relays().probe(request == ParsedRequest::Measure)?;
                    request = ParsedRequest::Status;
                }
                ParsedRequest::ShortCode => {
                    return Err("relay_unavailable");
                }
                ParsedRequest::RefreshPorts
                | ParsedRequest::DisconnectForwards
                | ParsedRequest::Reset
                | ParsedRequest::AnswerInbox
                | ParsedRequest::Discovery => {
                    return Err("unsupported_op");
                }
                _ => {}
            }
        }
        let bound = matches!(
            request,
            ParsedRequest::Revoke { .. } | ParsedRequest::RenameDevice { .. }
        );
        let mut snapshot = if let Some(server) = server.filter(|_| bound) {
            server
                .pair()
                .with_store(|| self.handle(profile, &mut effective, request, direct_state))?
        } else {
            self.handle(profile, &mut effective, request, direct_state)?
        };
        if let Some(server) = server {
            if data["action"] == "revoke" {
                server.disconnect(data["deviceId"].as_str().ok_or(INVALID_REQUEST)?)?;
            }
            if let Some(devices) = snapshot["devices"].as_array_mut() {
                let online = server.online();
                for device in devices {
                    device["online"] =
                        json!(device["id"].as_str().is_some_and(|id| online.contains(id)));
                }
                snapshot["pairing"] = server.pair().snapshot();
                snapshot["plainTextKey"] = json!(server.pair().plain_text_key());
                server.relays().project(&mut snapshot["relay"]);
            }
        }
        Ok(snapshot)
    }

    fn handle(
        &mut self,
        profile: &Path,
        effective: &mut EffectiveSettings,
        request: ParsedRequest,
        direct: Option<&DirectStatus>,
    ) -> Result<Value, &'static str> {
        match request {
            ParsedRequest::Status => {
                check_hosting_paths(profile)?;
                self.plain_text_key = peek_plain_text_key(profile);
                self.load_web_preference(profile, effective);
                self.off_devices = peek_stored_devices(profile);
                Ok(self.commit_snapshot(profile, effective, direct))
            }
            ParsedRequest::Stop => Ok(self.commit_snapshot(profile, effective, direct)),
            ParsedRequest::Start => {
                check_hosting_paths(profile)?;
                assert_supported_devices_version(profile)?;
                Err(HOST_START_FAILED)
            }
            ParsedRequest::Configure { edit, revision } => {
                if let Some(expected) = revision
                    && expected != self.revision
                {
                    return Err(CONFLICT);
                }
                if let HostingEdit::DirectWeb(enabled) = edit {
                    check_hosting_paths(profile)?;
                    self.apply_direct_web(profile, effective, enabled)?;
                    return Ok(self.commit_snapshot(profile, effective, direct));
                }
                apply_hosting_edit(profile, &mut effective.remote, &edit)?;
                persist_remote_settings(profile, &effective.raw_map, &effective.remote)?;
                if let HostingEdit::Port(port) = edit {
                    self.last_port = Some(port);
                }
                Ok(self.commit_snapshot(profile, effective, direct))
            }
            ParsedRequest::DirectWeb { enabled, revision } => {
                if enabled && (self.web_root.is_none() || !effective.remote.direct.enabled) {
                    return Err(OPERATION_RESTRICTED);
                }
                check_hosting_paths(profile)?;
                if revision != self.revision {
                    return Err(CONFLICT);
                }
                self.apply_direct_web(profile, effective, enabled)?;
                Ok(self.commit_snapshot(profile, effective, direct))
            }
            ParsedRequest::Revoke {
                device_id,
                revision,
            } => {
                if self.revision == 0 || revision != self.revision {
                    return Err(CONFLICT);
                }
                if !self.shown_device_ids.contains(&device_id) {
                    return Err(NOT_FOUND);
                }
                check_hosting_paths(profile)?;
                assert_supported_devices_version(profile)?;
                let now = self.now_ms();
                self.off_devices = revoke_device_offline(profile, &device_id, now)?;
                Ok(self.commit_snapshot(profile, effective, direct))
            }
            ParsedRequest::RenameDevice {
                device_id,
                name,
                revision,
            } => {
                if self.revision == 0 || revision != self.revision {
                    return Err(CONFLICT);
                }
                if !self.shown_device_ids.contains(&device_id) {
                    return Err(NOT_FOUND);
                }
                check_hosting_paths(profile)?;
                assert_supported_devices_version(profile)?;
                let now = self.now_ms();
                self.off_devices = rename_device_offline(profile, &device_id, &name, now)?;
                Ok(self.commit_snapshot(profile, effective, direct))
            }
            ParsedRequest::DeviceActivity { device_id } => {
                if !self.shown_device_ids.contains(&device_id) {
                    return Err(NOT_FOUND);
                }
                check_hosting_paths(profile)?;
                Ok(read_device_activity_offline(
                    profile,
                    &device_id,
                    self.now_ms(),
                ))
            }
            ParsedRequest::ShortCode => {
                if !effective.cloud {
                    Err(OPERATION_RESTRICTED)
                } else {
                    Err(CONFLICT)
                }
            }
            ParsedRequest::Discovery => Err(CONFLICT),
            ParsedRequest::Invite
            | ParsedRequest::Cancel
            | ParsedRequest::Answer
            | ParsedRequest::CopyOrDisplay
            | ParsedRequest::AnswerInbox
            | ParsedRequest::RefreshPorts
            | ParsedRequest::DisconnectForwards
            | ParsedRequest::DisconnectDevice
            | ParsedRequest::RetryRelay
            | ParsedRequest::Measure
            | ParsedRequest::Reset => Err(SESSION_NOT_STARTED),
            ParsedRequest::Presence { .. } | ParsedRequest::ListenChoices => unreachable!(),
        }
    }

    fn load_web_preference(&mut self, profile: &Path, effective: &mut EffectiveSettings) {
        let migrate = self.web.load(
            profile,
            self.web_root.as_deref(),
            Some(effective.remote.direct.web),
        );
        if migrate {
            effective.remote.direct.web = true;
            // Keep legacy gpui-web.json opt-in active even if settings persistence fails.
            let _ = persist_remote_settings(profile, &effective.raw_map, &effective.remote);
        }
    }

    fn apply_direct_web(
        &mut self,
        profile: &Path,
        effective: &mut EffectiveSettings,
        enabled: bool,
    ) -> Result<(), &'static str> {
        if enabled && (self.web_root.is_none() || !effective.remote.direct.enabled) {
            return Err(OPERATION_RESTRICTED);
        }
        self.load_web_preference(profile, effective);
        let previous = self.web.snapshot().web_enabled;
        prepare_hosting_folder(profile)?;
        if self.web_root.is_some() {
            self.web.set(profile, enabled)?;
        }
        let prev_setting = effective.remote.direct.web;
        effective.remote.direct.web = enabled;
        if let Err(err) = persist_remote_settings(profile, &effective.raw_map, &effective.remote) {
            effective.remote.direct.web = prev_setting;
            if self.web_root.is_some() {
                let _ = self.web.set(profile, previous);
            }
            return Err(err);
        }
        Ok(())
    }

    fn commit_snapshot(
        &mut self,
        profile: &Path,
        effective: &EffectiveSettings,
        direct: Option<&DirectStatus>,
    ) -> Value {
        self.revision = self.revision.saturating_add(1);
        let computer_name = effective.remote.name.clone().unwrap_or_else(|| {
            let raw_host = self.hostname();
            normalize_device_name(&raw_host).unwrap_or_else(|| "Oinas".to_owned())
        });
        let current_account = if effective.cloud {
            peek_account_id(profile)
        } else {
            None
        };
        let snap = build_snapshot(SnapshotInputs {
            revision: self.revision,
            remote: &effective.remote,
            cloud: effective.cloud,
            computer_name: &computer_name,
            web: self.web.snapshot(),
            last_port: self.last_port,
            plain_text_key: self.plain_text_key,
            direct,
            off_devices: &self.off_devices,
            current_account: current_account.as_deref(),
        });
        self.shown_device_ids = snap["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        snap
    }

    fn now_ms(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.now_override {
            return now;
        }
        now_unix_ms()
    }

    fn hostname(&self) -> String {
        #[cfg(test)]
        if let Some(ref host) = self.hostname_override {
            return host.clone();
        }
        detect_hostname()
    }
}
