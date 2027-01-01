//! Native local desktop sharing service (`service = "sharing"`) for GPUI `--live` mode.
//!
//! Ports `native/desktop/preview/live-sharing.ts` and the local desktop sharing lifecycle of
//! `native/desktop/preview/live-native.ts`:
//! - Zero constructor I/O and read-only `status` (no network, no helper launch, no dir creation).
//! - Explicit revision-bound user confirmation for `install` and `start`.
//! - Immediate confirmation-free `stop` and `disconnectAll`.
//! - Strict official Ed25519 manifest + SHA-256 + optional entry signature verification on every
//!   install and cold read; never trusts mutable `registry.json` alone; never persists
//!   `enabled: true`; never honors dev/env binary overrides.
//! - Immediate cutoff on `stop`, listening drop, macOS permission revocation, helper crash,
//!   or shutdown.

mod fs_safe;
mod helper;
mod install;
mod lane;
mod manifest;
mod parse;
mod viewer;

pub(crate) use lane::{ControlLock, InboundLane, LaneHub};

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use helper::{
    DataLaneAttachment, HelperBridge, HelperError, HelperFailureReason, HelperRunState,
    LocalHelperBridge,
};
use install::{
    DiskInspection, Fetcher, InstallContext, InstallFailure, ReqwestFetcher,
    VerifiedInstalledComponent, inspect_installed_remote_desktop, install_remote_desktop,
};
use manifest::{REMOTE_DESKTOP_IPC_PROTOCOL_VERSION, default_release_keys};
use parse::{
    CONFLICT, ComponentFailureReason, INVALID_SESSION_ID, MAX_CONTROLLER_CHARS,
    OPERATION_RESTRICTED, ParsedRequest, SESSION_BUSY, SnapshotBody, WireSharingSnapshot,
    current_arch, current_platform, is_remote_desktop_platform_supported, parse_request,
    sanitize_label,
};
pub use parse::{DownloadRoute, DownloadSource, SharingMode, SharingPhase, SharingReason};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The broker authorizes each operation. Disk verification and helper startup
/// complete on the worker and must match the same listener generation.
pub enum Dispatch {
    Reply(Value),
    Install(InstallTask),
    Start(StartTask),
}

pub struct StartTask {
    lane_available: bool,
    profile: PathBuf,
    platform: String,
    arch: String,
    app_version: String,
    host_protocol_version: Option<u32>,
    keys: Vec<String>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    helper: Box<dyn HelperBridge>,
}

pub struct Started {
    helper: Box<dyn HelperBridge>,
    inspection: DiskInspection,
    live_state: Result<helper::HelperState, HelperError>,
}

impl StartTask {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn run(mut self) -> Started {
        let inspection = inspect_installed_remote_desktop(
            &self.profile,
            &self.platform,
            &self.arch,
            &self.app_version,
            self.host_protocol_version,
            &self.keys,
        );
        let live_state = match &inspection {
            DiskInspection::Ok(verified)
                if self.lane_available && !self.cancel.load(Ordering::Acquire) =>
            {
                self.helper
                    .ensure_started(&verified.binary_path)
                    .and_then(|_| {
                        if self.cancel.load(Ordering::Acquire) {
                            Err(HelperError::Unavailable)
                        } else {
                            self.helper.probe()
                        }
                    })
            }
            _ => Err(HelperError::Unavailable),
        };
        if self.cancel.load(Ordering::Acquire) {
            self.helper.stop();
        }
        Started {
            helper: self.helper,
            inspection,
            live_state,
        }
    }
}

pub struct InstallTask {
    profile: PathBuf,
    platform: String,
    arch: String,
    app_version: String,
    host_protocol_version: Option<u32>,
    keys: Vec<String>,
    route: DownloadRoute,
    fetcher: Arc<dyn Fetcher>,
    cancel: Arc<AtomicBool>,
    generation: u64,
}

pub struct Installed(Result<DiskInspection, InstallFailure>);

impl InstallTask {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn run(self, progress: &mut dyn FnMut(u8)) -> Installed {
        let ctx = InstallContext {
            profile: &self.profile,
            platform: &self.platform,
            arch: &self.arch,
            app_version: &self.app_version,
            host_protocol_version: self.host_protocol_version,
            keys: &self.keys,
            route: &self.route,
        };
        Installed(
            install_remote_desktop(&ctx, self.fetcher.as_ref(), &self.cancel, progress).map(|_| {
                inspect_installed_remote_desktop(
                    ctx.profile,
                    ctx.platform,
                    ctx.arch,
                    ctx.app_version,
                    ctx.host_protocol_version,
                    ctx.keys,
                )
            }),
        )
    }
}

/// Stateful local desktop sharing coordinator owned by the desktop broker (one per profile).
///
/// Construction via `Default::default()` performs strictly zero filesystem, network, or
/// subprocess I/O. Sharing is strictly session-only and always begins `off`.
pub struct Sharing {
    platform: String,
    arch: String,
    app_version: String,
    supported: bool,
    host_protocol_version: Option<u32>,
    keys: Vec<String>,
    fetcher: Arc<dyn Fetcher>,
    helper: Box<dyn HelperBridge>,
    data_lane: Option<Box<dyn DataLaneAttachment>>,
    native_lane: Option<LaneHub>,
    lane_registered: bool,
    listening: bool,
    closed: bool,
    sharing_enabled: bool,
    phase: SharingPhase,
    install_progress: Option<u8>,
    failure_reason: Option<SharingReason>,
    verified: Option<VerifiedInstalledComponent>,
    disk_reason: Option<ComponentFailureReason>,
    op_gen: u64,
    cancel: Arc<AtomicBool>,
    busy: bool,
    revision: u64,
    last_body: Option<SnapshotBody>,
}

impl Default for Sharing {
    fn default() -> Self {
        let platform = current_platform().to_owned();
        let arch = current_arch().to_owned();
        let supported = is_remote_desktop_platform_supported(&platform, &arch);
        let helper = Box::new(LocalHelperBridge::new(platform.clone()));
        Self {
            platform,
            arch,
            app_version: APP_VERSION.to_owned(),
            supported,
            host_protocol_version: Some(REMOTE_DESKTOP_IPC_PROTOCOL_VERSION),
            keys: default_release_keys(),
            fetcher: Arc::new(ReqwestFetcher),
            helper,
            data_lane: None,
            native_lane: None,
            lane_registered: false,
            listening: false,
            closed: false,
            sharing_enabled: false,
            phase: SharingPhase::Off,
            install_progress: None,
            failure_reason: None,
            verified: None,
            disk_reason: None,
            op_gen: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            busy: false,
            revision: 0,
            last_body: None,
        }
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        self.close();
    }
}

impl Sharing {
    /// Returns the latest committed snapshot revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn active(&self) -> bool {
        self.sharing_enabled || self.phase == SharingPhase::Starting
    }

    /// Replacing the listener invalidates the previous session's authorization.
    pub fn attach_listener(
        &mut self,
        listener: Option<&super::hosting::direct::Server>,
        emit: &mut dyn FnMut(Value),
    ) {
        let next = listener.and_then(|s| s.lane());
        if self
            .native_lane
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(a, b)| a.same_host(b))
        {
            return;
        }
        if self.native_lane.is_some() {
            self.sync_listening(false, emit);
            self.data_lane = None;
        }
        self.native_lane = next;
        self.sync_listening(self.native_lane.is_some(), emit);
    }

    /// Synchronizes whether an active local hosting route is listening.
    /// Dropping from listening to not-listening immediately cuts off active sharing,
    /// revokes the Data Lane, and stops the helper.
    pub fn sync_listening(&mut self, listening: bool, emit: &mut dyn FnMut(Value)) {
        if self.closed {
            return;
        }
        let next = listening;
        if self.listening == next {
            return;
        }
        self.listening = next;
        if next {
            if self.phase == SharingPhase::Failed
                && self.failure_reason == Some(SharingReason::NotListening)
            {
                self.phase = SharingPhase::Off;
                self.failure_reason = None;
            }
            self.emit_if_changed(emit);
        } else {
            let was_active = self.sharing_enabled
                || self.lane_registered
                || self.phase == SharingPhase::Starting;
            self.revoke_data_lane_sync();
            if was_active {
                self.op_gen = self.op_gen.saturating_add(1);
                self.cancel.store(true, Ordering::Release);
                self.busy = false;
                self.sharing_enabled = false;
                if matches!(
                    self.phase,
                    SharingPhase::Starting | SharingPhase::Ready | SharingPhase::Sharing
                ) {
                    self.phase = SharingPhase::Off;
                    self.failure_reason = None;
                }
                self.teardown_helper();
            }
            self.emit_if_changed(emit);
        }
    }

    /// Polls runtime state of an active helper/Data Lane and enforces immediate cutoff on
    /// macOS permission revocation or helper crash/exit.
    pub fn handle_runtime_update(&mut self, emit: &mut dyn FnMut(Value)) {
        if self.closed {
            return;
        }
        self.helper.poll_state();
        if self.sharing_enabled {
            let run_state = self.helper.run_state();
            if matches!(run_state, HelperRunState::Failed(_) | HelperRunState::Off) {
                self.op_gen = self.op_gen.saturating_add(1);
                self.revoke_data_lane_sync();
                self.sharing_enabled = false;
                self.phase = SharingPhase::Failed;
                self.failure_reason =
                    Some(map_run_state_failure(run_state).unwrap_or(SharingReason::InstallFailed));
                self.teardown_helper();
                self.emit_if_changed(emit);
                return;
            }
            if self.platform == "darwin" && !self.helper.state().permissions.ready(&self.platform) {
                self.op_gen = self.op_gen.saturating_add(1);
                self.revoke_data_lane_sync();
                self.sharing_enabled = false;
                self.phase = SharingPhase::Failed;
                self.failure_reason = Some(SharingReason::PermissionsRequired);
                self.teardown_helper();
            }
        }
        self.emit_if_changed(emit);
    }

    /// Dispatches one `service = "sharing"` wire request.
    ///
    /// Push updates (`token = 0`) are delivered to `emit` as serialized `WireSharingSnapshot`
    /// values matching `live-sharing.ts`.
    pub fn service(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        id: usize,
        listening: bool,
        data: &Value,
        emit: &mut dyn FnMut(Value),
    ) -> Result<Value, &'static str> {
        match self.dispatch(profile, raw_settings, id, listening, data, emit)? {
            Dispatch::Reply(reply) => Ok(reply),
            Dispatch::Start(task) => self.finish_start(task.generation(), Some(task.run())),
            Dispatch::Install(task) => {
                let generation = task.generation();
                let result =
                    task.run(&mut |percent| self.install_progress(generation, percent, emit));
                self.finish_install(generation, Some(result))
            }
        }
    }

    /// Authorizes an install before handing any work to the download thread.
    pub fn dispatch(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        id: usize,
        listening: bool,
        data: &Value,
        emit: &mut dyn FnMut(Value),
    ) -> Result<Dispatch, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if id != 0 {
            return Err(INVALID_SESSION_ID);
        }
        let request = parse_request(data)?;
        self.sync_listening(listening, emit);
        if self.sharing_enabled {
            self.handle_runtime_update(emit);
        }

        match request {
            ParsedRequest::Status => self.handle_status(profile),
            ParsedRequest::Install { revision } => {
                let route = DownloadRoute::from_raw_settings(raw_settings);
                return self.handle_install(profile, route, revision, emit);
            }
            ParsedRequest::Start { revision } => return self.handle_start(profile, revision, emit),
            ParsedRequest::Stop => self.handle_stop(),
            ParsedRequest::DisconnectAll => self.handle_disconnect_all(emit),
        }
        .map(Dispatch::Reply)
    }

    /// Idempotently closes the sharing coordinator, cancels any active install, revokes
    /// the Data Lane, and stops the helper process.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.op_gen = self.op_gen.saturating_add(1);
        self.cancel.store(true, Ordering::Release);
        self.listening = false;
        self.revoke_data_lane_sync();
        self.sharing_enabled = false;
        self.phase = SharingPhase::Off;
        self.install_progress = None;
        self.failure_reason = None;
        self.busy = false;
        self.teardown_helper();
    }

    fn handle_status(&mut self, profile: &Path) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if self.phase != SharingPhase::Installing
            && self.phase != SharingPhase::Starting
            && !self.sharing_enabled
        {
            self.refresh_installed_state_from_disk(profile);
        }
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        self.commit_snapshot(true)
            .expect("forced commit always produces a snapshot")
            .to_value()
    }

    fn handle_install(
        &mut self,
        profile: &Path,
        route: DownloadRoute,
        revision: u64,
        emit: &mut dyn FnMut(Value),
    ) -> Result<Dispatch, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if self.revision == 0 || revision != self.revision {
            return Err(CONFLICT);
        }
        if self.busy
            || matches!(
                self.phase,
                SharingPhase::Installing | SharingPhase::Starting
            )
        {
            return Err(SESSION_BUSY);
        }
        if self.sharing_enabled {
            return Err(CONFLICT);
        }

        if !self.supported {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::Unsupported);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value()
                .map(Dispatch::Reply);
        }

        self.refresh_installed_state_from_disk(profile);
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if self.sharing_enabled || revision != self.revision || self.verified.is_some() {
            return Err(CONFLICT);
        }

        self.op_gen = self.op_gen.saturating_add(1);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.busy = true;
        self.phase = SharingPhase::Installing;
        self.install_progress = Some(0);
        self.failure_reason = None;
        self.disk_reason = None;
        self.emit_if_changed(emit);

        Ok(Dispatch::Install(InstallTask {
            profile: profile.to_path_buf(),
            generation: self.op_gen,
            cancel: self.cancel.clone(),
            fetcher: self.fetcher.clone(),
            platform: self.platform.clone(),
            arch: self.arch.clone(),
            app_version: self.app_version.clone(),
            host_protocol_version: self.host_protocol_version,
            keys: self.keys.clone(),
            route,
        }))
    }

    pub fn install_progress(&mut self, generation: u64, pct: u8, emit: &mut dyn FnMut(Value)) {
        let clamped = pct.min(100);
        if !self.closed
            && self.phase == SharingPhase::Installing
            && self.op_gen == generation
            && self.install_progress != Some(clamped)
        {
            self.install_progress = Some(clamped);
            self.emit_if_changed(emit);
        }
    }

    /// A closed worker channel is an installation failure. A stopped download
    /// cannot override a later snapshot, including another confirmed operation.
    pub fn finish_install(
        &mut self,
        generation: u64,
        result: Option<Installed>,
    ) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if self.op_gen != generation
            || self.phase != SharingPhase::Installing
            || self.cancel.load(Ordering::Acquire)
        {
            return WireSharingSnapshot {
                revision: self.revision,
                body: self.build_body(),
            }
            .to_value();
        }

        self.busy = false;
        let Installed(install_res) = result.unwrap_or(Installed(Err(InstallFailure::Reason(
            SharingReason::InstallFailed,
        ))));
        match install_res {
            Ok(inspected) => {
                self.apply_inspection(inspected);
                if self.verified.is_none() {
                    self.phase = SharingPhase::Failed;
                    self.install_progress = None;
                    self.failure_reason = Some(
                        self.disk_reason
                            .map(SharingReason::from)
                            .unwrap_or(SharingReason::VerificationFailed),
                    );
                } else {
                    self.phase = SharingPhase::Off;
                    self.install_progress = None;
                    self.failure_reason = None;
                }
            }
            Err(InstallFailure::Aborted) => {
                self.phase = SharingPhase::Off;
                self.install_progress = None;
                self.failure_reason = None;
            }
            Err(InstallFailure::OperationRestricted) => {
                self.phase = SharingPhase::Failed;
                self.install_progress = None;
                self.failure_reason = Some(SharingReason::InstallFailed);
                return Err(OPERATION_RESTRICTED);
            }
            Err(InstallFailure::Reason(reason)) => {
                self.phase = SharingPhase::Failed;
                self.install_progress = None;
                self.failure_reason = Some(reason);
            }
        }

        self.commit_snapshot(true)
            .expect("forced commit")
            .to_value()
    }

    fn handle_start(
        &mut self,
        profile: &Path,
        revision: u64,
        emit: &mut dyn FnMut(Value),
    ) -> Result<Dispatch, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if self.revision == 0 || revision != self.revision {
            return Err(CONFLICT);
        }
        if self.busy
            || matches!(
                self.phase,
                SharingPhase::Installing | SharingPhase::Starting
            )
        {
            return Err(SESSION_BUSY);
        }
        if self.sharing_enabled && self.lane_registered {
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value()
                .map(Dispatch::Reply);
        }

        if !self.supported {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::Unsupported);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value()
                .map(Dispatch::Reply);
        }

        if !self.listening {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::NotListening);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value()
                .map(Dispatch::Reply);
        }

        self.op_gen = self.op_gen.saturating_add(1);
        self.busy = true;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.phase = SharingPhase::Starting;
        self.failure_reason = None;
        self.emit_if_changed(emit);

        let replacement = Box::new(LocalHelperBridge::new(self.platform.clone()));
        Ok(Dispatch::Start(StartTask {
            lane_available: self.data_lane.is_some() || self.native_lane.is_some(),
            profile: profile.to_path_buf(),
            platform: self.platform.clone(),
            arch: self.arch.clone(),
            app_version: self.app_version.clone(),
            host_protocol_version: self.host_protocol_version,
            keys: self.keys.clone(),
            generation: self.op_gen,
            cancel: self.cancel.clone(),
            helper: std::mem::replace(&mut self.helper, replacement),
        }))
    }

    pub fn finish_start(
        &mut self,
        generation: u64,
        mut result: Option<Started>,
    ) -> Result<Value, &'static str> {
        if self.closed
            || self.op_gen != generation
            || self.phase != SharingPhase::Starting
            || !self.listening
            || self.cancel.load(Ordering::Acquire)
        {
            if let Some(result) = result.as_mut() {
                result.helper.stop();
            }
            if self.closed {
                return Err(OPERATION_RESTRICTED);
            }
            return WireSharingSnapshot {
                revision: self.revision,
                body: self.build_body(),
            }
            .to_value();
        }
        self.busy = false;
        let Some(result) = result else {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::InstallFailed);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        };
        self.helper = result.helper;
        self.apply_inspection(result.inspection);
        let Some(installed) = self.verified.clone() else {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(
                self.disk_reason
                    .map(SharingReason::from)
                    .unwrap_or(SharingReason::NotInstalled),
            );
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        };

        if self.data_lane.is_none() && self.native_lane.is_none() {
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::NotListening);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        }
        let live_state = match result.live_state {
            Ok(state) => state,
            Err(err) => {
                let run_state = self.helper.run_state();
                self.teardown_helper();
                let reason = map_start_error(err, run_state);
                if matches!(
                    reason,
                    SharingReason::VersionMismatch | SharingReason::SignatureInvalid
                ) {
                    self.verified = None;
                    self.disk_reason = Some(if reason == SharingReason::VersionMismatch {
                        ComponentFailureReason::VersionMismatch
                    } else {
                        ComponentFailureReason::SignatureInvalid
                    });
                }
                self.phase = SharingPhase::Failed;
                self.failure_reason = Some(reason);
                return self
                    .commit_snapshot(true)
                    .expect("forced commit")
                    .to_value();
            }
        };

        if let Some(helper_ver) = live_state.version.as_deref()
            && helper_ver != installed.version
        {
            self.teardown_helper();
            self.verified = None;
            self.disk_reason = Some(ComponentFailureReason::VersionMismatch);
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::VersionMismatch);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        }

        if !live_state.permissions.ready(&self.platform) {
            self.teardown_helper();
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::PermissionsRequired);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        }

        if let Some(hub) = &self.native_lane {
            self.data_lane = self.helper.bus().map(|bus| hub.attachment(bus));
        }
        let reg_ok = self
            .data_lane
            .as_mut()
            .is_some_and(|lane| lane.register().is_ok());
        if !reg_ok {
            self.teardown_helper();
            self.phase = SharingPhase::Failed;
            self.failure_reason = Some(SharingReason::InstallFailed);
            return self
                .commit_snapshot(true)
                .expect("forced commit")
                .to_value();
        }

        self.sharing_enabled = true;
        self.lane_registered = true;
        self.phase = SharingPhase::Ready;
        self.failure_reason = None;
        self.commit_snapshot(true)
            .expect("forced commit")
            .to_value()
    }

    fn handle_disconnect_all(
        &mut self,
        emit: &mut dyn FnMut(Value),
    ) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        if let Some(lane) = self.data_lane.as_mut() {
            lane.disconnect_all_viewers()?;
        }
        self.helper.disconnect_all();
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        self.emit_if_changed(emit);
        self.commit_snapshot(true)
            .expect("forced commit")
            .to_value()
    }

    fn handle_stop(&mut self) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        self.op_gen = self.op_gen.saturating_add(1);
        self.cancel.store(true, Ordering::Release);
        self.revoke_data_lane_sync();
        self.sharing_enabled = false;
        self.phase = SharingPhase::Off;
        self.install_progress = None;
        self.failure_reason = None;
        self.busy = false;
        self.teardown_helper();
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        self.commit_snapshot(true)
            .expect("forced commit")
            .to_value()
    }

    fn revoke_data_lane_sync(&mut self) {
        if !self.lane_registered {
            return;
        }
        self.lane_registered = false;
        if let Some(lane) = self.data_lane.as_mut() {
            lane.revoke();
        }
    }

    fn teardown_helper(&mut self) {
        if let Some(lane) = self.data_lane.as_mut() {
            let _ = lane.disconnect_all_viewers();
        }
        self.helper.disconnect_all();
        self.helper.stop();
        if self.native_lane.is_some() {
            self.data_lane = None;
        }
    }

    fn refresh_installed_state_from_disk(&mut self, profile: &Path) {
        if !self.supported {
            self.verified = None;
            self.disk_reason = None;
            return;
        }
        let inspected = inspect_installed_remote_desktop(
            profile,
            &self.platform,
            &self.arch,
            &self.app_version,
            self.host_protocol_version,
            &self.keys,
        );
        self.apply_inspection(inspected);
    }

    fn apply_inspection(&mut self, inspected: DiskInspection) {
        let is_disk_failure = self.phase == SharingPhase::Failed
            && matches!(
                self.failure_reason,
                Some(
                    SharingReason::NotInstalled
                        | SharingReason::SignatureInvalid
                        | SharingReason::VerificationFailed
                        | SharingReason::VersionMismatch
                )
            );

        match inspected {
            DiskInspection::Ok(component) => {
                self.verified = Some(component);
                self.disk_reason = None;
                if is_disk_failure {
                    self.phase = SharingPhase::Off;
                    self.failure_reason = None;
                }
            }
            DiskInspection::Missing => {
                self.verified = None;
                self.disk_reason = None;
                if is_disk_failure && self.failure_reason != Some(SharingReason::NotInstalled) {
                    self.phase = SharingPhase::Off;
                    self.failure_reason = None;
                }
            }
            DiskInspection::Corrupt(reason) => {
                self.verified = None;
                self.disk_reason = Some(reason);
                if is_disk_failure {
                    self.failure_reason = Some(reason.into());
                }
            }
        }
    }

    fn build_body(&self) -> SnapshotBody {
        let listening = !self.closed && self.listening;
        let installed = self.supported && self.verified.is_some();
        let active = self.supported
            && listening
            && installed
            && self.sharing_enabled
            && self.lane_registered;

        let permissions_ready = if installed {
            if self.platform == "win32" {
                true
            } else {
                self.helper.state().permissions.ready(&self.platform)
            }
        } else {
            false
        };

        let mut viewer_count = 0usize;
        let mut controller = None;
        let mut mode = None;
        if active && let Some(lane) = self.data_lane.as_ref() {
            let summary = lane.viewers();
            viewer_count = summary.viewer_count;
            if viewer_count > 0 {
                controller = summary
                    .controller
                    .as_deref()
                    .and_then(|raw| sanitize_label(raw, MAX_CONTROLLER_CHARS));
                mode = summary.mode.or(Some(SharingMode::View));
            }
        }

        let state = if self.phase == SharingPhase::Installing {
            SharingPhase::Installing
        } else if self.phase == SharingPhase::Starting {
            SharingPhase::Starting
        } else if active {
            if viewer_count > 0 {
                SharingPhase::Sharing
            } else {
                SharingPhase::Ready
            }
        } else if self.phase == SharingPhase::Failed {
            SharingPhase::Failed
        } else {
            SharingPhase::Off
        };

        let reason = match state {
            SharingPhase::Failed => {
                Some(self.failure_reason.unwrap_or(SharingReason::InstallFailed))
            }
            SharingPhase::Off => {
                if !self.supported {
                    Some(SharingReason::Unsupported)
                } else {
                    self.disk_reason.map(SharingReason::from)
                }
            }
            _ => None,
        };

        let progress = if state == SharingPhase::Installing {
            self.install_progress.map(|p| p.min(100))
        } else {
            None
        };

        SnapshotBody {
            supported: self.supported,
            listening,
            installed,
            enabled: active,
            permissions_ready,
            viewer_count,
            controller,
            mode,
            state,
            progress,
            reason,
        }
    }

    fn commit_snapshot(&mut self, always_increment: bool) -> Option<WireSharingSnapshot> {
        let body = self.build_body();
        if let Some(hub) = &self.native_lane {
            hub.publish_status(self.helper.state(), body.installed, body.permissions_ready);
        }
        if !always_increment && self.last_body.as_ref() == Some(&body) {
            return None;
        }
        self.last_body = Some(body.clone());
        self.revision = self.revision.saturating_add(1);
        Some(WireSharingSnapshot {
            revision: self.revision,
            body,
        })
    }

    fn emit_if_changed(&mut self, emit: &mut dyn FnMut(Value)) {
        if self.closed {
            return;
        }
        if let Some(snapshot) = self.commit_snapshot(false)
            && let Ok(val) = snapshot.to_value()
        {
            emit(val);
        }
    }
}

fn map_run_state_failure(run_state: HelperRunState) -> Option<SharingReason> {
    match run_state {
        HelperRunState::Failed(HelperFailureReason::Missing) => Some(SharingReason::NotInstalled),
        HelperRunState::Failed(HelperFailureReason::Crashed) => Some(SharingReason::InstallFailed),
        _ => None,
    }
}

fn map_start_error(err: HelperError, run_state: HelperRunState) -> SharingReason {
    if let Some(reason) = map_run_state_failure(run_state)
        && reason != SharingReason::InstallFailed
    {
        return reason;
    }
    match err {
        HelperError::Unavailable | HelperError::Timeout => {
            map_run_state_failure(run_state).unwrap_or(SharingReason::InstallFailed)
        }
    }
}
