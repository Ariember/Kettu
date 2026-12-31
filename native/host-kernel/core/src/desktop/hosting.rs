//! Local desktop `hosting` service handler.
//!
//! Handles precise read-only `hosting.status` (both disabled and active direct-only
//! native listener states controlled by main), window `presence`, and safe offline
//! admin, directory, device, and revision operations when no listeners are active.
//!
//! Mirrors `native/desktop/preview/live-hosting.ts`, `live-hosting-status.ts`,
//! `live-hosting-web.ts`, and `live-hosting-settings.ts`.
//!
//! Invariants:
//! - Read-only `status` and `deviceActivity` never create `remote/` or mutate files
//!   (except the explicit one-time legacy `gpui-web.json` opt-in migration when a
//!   `web_root` is configured and `gpui-web.json` already opts in).
//! - Active cases needing unobserved device or relay state delegate `Err("needs_host")`
//!   strictly before any side effect.
//! - Never returns `Err("needs_host")` after any disk mutation.
//! - Never leaks keys, tokens, push endpoints, or account IDs in wire responses.

pub mod direct;
mod fs_safe;
mod parse;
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
    CONFLICT, NEEDS_HOST, NOT_FOUND, OPERATION_RESTRICTED, SESSION_NOT_STARTED,
    check_hosting_paths, detect_hostname, now_unix_ms, prepare_hosting_folder,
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
    StoredOffDevice, assert_supported_devices_version, has_persisted_devices_for_active_check,
    peek_account_id, peek_plain_text_key, peek_stored_devices, read_device_activity_offline,
    rename_device_offline, revoke_device_offline,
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

    /// Dispatches one `hosting` service request for `profile` using raw `settings.json`
    /// and optional active direct-only listener status controlled by main.
    ///
    /// - `direct == None`: hosting is disabled (unless persisted settings require an active
    ///   host, in which case `Err("needs_host")` is returned before any side effect).
    /// - `direct == Some(val)`: TS `DirectStatus` object for an actual active direct native
    ///   listener (no relay). Active `status` is served locally only when no relays are turned
    ///   on and no paired devices exist on disk; otherwise delegates `Err("needs_host")`.
    pub fn service(
        &mut self,
        profile: &Path,
        raw: &Value,
        data: &Value,
        direct: Option<&Value>,
    ) -> Result<Value, &'static str> {
        let request = parse_request(data)?;

        if let ParsedRequest::Presence { present } = request {
            self.present = Some(present);
            return Ok(json!({ "ok": true, "present": present }));
        }

        let parsed_direct = match direct {
            None => None,
            Some(val) => Some(parse_direct_status(val).ok_or(NEEDS_HOST)?),
        };

        if matches!(request, ParsedRequest::ListenChoices) {
            return Err(NEEDS_HOST);
        }

        validate_profile_root(profile)?;
        let mut effective = load_effective_settings(profile, raw)?;

        if let Some(ref active_direct) = parsed_direct {
            return self.handle_active_direct(profile, &effective, request, active_direct);
        }

        // Persisted settings indicate hosting should be running, but no native direct
        // status was supplied: never fabricate a disabled snapshot or mutate offline.
        if effective.remote.enabled {
            return Err(NEEDS_HOST);
        }

        self.handle_disabled(profile, &mut effective, request)
    }

    fn handle_active_direct(
        &mut self,
        profile: &Path,
        effective: &EffectiveSettings,
        request: ParsedRequest,
        direct: &DirectStatus,
    ) -> Result<Value, &'static str> {
        match request {
            ParsedRequest::Status => {
                check_hosting_paths(profile)?;
                if effective.remote.has_any_relay_enabled(effective.cloud) {
                    return Err(NEEDS_HOST);
                }
                match has_persisted_devices_for_active_check(profile) {
                    Ok(false) => {}
                    Ok(true) | Err(()) => return Err(NEEDS_HOST),
                }
                let mut next_web = HostingWeb::default();
                let needs_migrate = next_web.load(
                    profile,
                    self.web_root.as_deref(),
                    Some(effective.remote.direct.web),
                );
                if needs_migrate {
                    return Err(NEEDS_HOST);
                }
                self.plain_text_key = peek_plain_text_key(profile);
                self.web = next_web;
                self.off_devices.clear();
                Ok(self.commit_snapshot(profile, effective, Some(direct)))
            }
            // All mutations and live session/pairing/admin actions while active delegate
            // before side effects so live listeners, devices, and relays stay consistent.
            _ => Err(NEEDS_HOST),
        }
    }

    fn handle_disabled(
        &mut self,
        profile: &Path,
        effective: &mut EffectiveSettings,
        request: ParsedRequest,
    ) -> Result<Value, &'static str> {
        match request {
            ParsedRequest::Status => {
                check_hosting_paths(profile)?;
                self.plain_text_key = peek_plain_text_key(profile);
                self.load_web_preference(profile, effective);
                self.off_devices = peek_stored_devices(profile);
                Ok(self.commit_snapshot(profile, effective, None))
            }
            ParsedRequest::Stop => Ok(self.commit_snapshot(profile, effective, None)),
            ParsedRequest::Start => {
                check_hosting_paths(profile)?;
                assert_supported_devices_version(profile)?;
                Err(NEEDS_HOST)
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
                    return Ok(self.commit_snapshot(profile, effective, None));
                }
                apply_hosting_edit(profile, &mut effective.remote, &edit)?;
                persist_remote_settings(profile, &effective.raw_map, &effective.remote)?;
                if let HostingEdit::Port(port) = edit {
                    self.last_port = Some(port);
                }
                Ok(self.commit_snapshot(profile, effective, None))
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
                Ok(self.commit_snapshot(profile, effective, None))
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
                Ok(self.commit_snapshot(profile, effective, None))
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
                Ok(self.commit_snapshot(profile, effective, None))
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
        let current_account = if effective.cloud && direct.is_none() {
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
