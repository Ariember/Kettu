//! Native Rust broker service for `service = "providerBridge"` (protocol-bridge
//! component status, direct ensure/install, cancellation, and progress events).
//! Matches `native/desktop/preview/live-provider-bridge.ts`, `live-native.ts`,
//! and GPUI `providers_live/bridge.rs` wire semantics without blocking the broker thread.

use super::*;
use kettu_host_core::desktop::bridge_install::{
    self as core_bridge, BridgeFetcher, BridgePhase, BridgeReason, BridgeSnapshot,
    BridgeSnapshotBody, DiskInspection, InstallConfig, InstallError, ReqwestBridgeFetcher,
    VerifiedBridgeComponent,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const APP_VERSION: &str = env!("KETTU_APP_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BridgeRequest {
    Status,
    Ensure,
    Install { revision: Option<u64> },
    Cancel,
}

fn check_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> ResultOf<()> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_request(id: usize, data: &Value) -> ResultOf<BridgeRequest> {
    if id != 0 {
        return Err("invalid_session_id");
    }
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match action {
        "status" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(BridgeRequest::Status)
        }
        "ensure" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(BridgeRequest::Ensure)
        }
        "cancel" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(BridgeRequest::Cancel)
        }
        "install" => {
            check_allowed_keys(obj, &["action", "confirmed", "revision"])?;
            if let Some(confirmed) = obj.get("confirmed")
                && confirmed != &Value::Bool(true)
            {
                return Err("invalid_request");
            }
            let revision = if let Some(rev_val) = obj.get("revision") {
                let rev = rev_val
                    .as_u64()
                    .filter(|&n| (1..=MAX_SAFE_INTEGER).contains(&n))
                    .ok_or("invalid_request")?;
                Some(rev)
            } else {
                None
            };
            Ok(BridgeRequest::Install { revision })
        }
        _ => Err("invalid_request"),
    }
}

struct BridgeCoordinator {
    supported: bool,
    version: String,
    phase: BridgePhase,
    progress: Option<f64>,
    failure_reason: Option<BridgeReason>,
    disk_reason: Option<BridgeReason>,
    verified: Option<VerifiedBridgeComponent>,
    revision: u64,
    last_body: Option<BridgeSnapshotBody>,
    operation_gen: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    commit_lock: Arc<Mutex<()>>,
}

impl Default for BridgeCoordinator {
    fn default() -> Self {
        let supported = core_bridge::is_bridge_platform_supported(
            core_bridge::current_platform(),
            core_bridge::current_arch(),
        );
        Self {
            supported,
            version: core_bridge::pinned_bridge_version().to_owned(),
            phase: BridgePhase::Idle,
            progress: None,
            failure_reason: None,
            disk_reason: None,
            verified: None,
            revision: 0,
            last_body: None,
            operation_gen: 0,
            active_cancel: None,
            commit_lock: Arc::new(Mutex::new(())),
        }
    }
}

impl BridgeCoordinator {
    fn sync_config(&mut self, config: &InstallConfig) {
        self.supported = config.supported();
        self.version = config.pinned_bridge_version.clone();
    }

    fn refresh_from_disk(&mut self, config: &InstallConfig) {
        self.sync_config(config);
        if !self.supported {
            self.verified = None;
            self.disk_reason = None;
            return;
        }
        let inspected = core_bridge::inspect_installed_bridge(config);
        let is_disk_failure = self.phase == BridgePhase::Failed
            && self
                .failure_reason
                .is_some_and(BridgeReason::is_disk_failure);
        match inspected {
            DiskInspection::Ok(component) => {
                self.verified = Some(component);
                self.disk_reason = None;
                if self.phase != BridgePhase::Installing {
                    self.phase = BridgePhase::Ready;
                    self.failure_reason = None;
                }
            }
            DiskInspection::Missing => {
                self.verified = None;
                self.disk_reason = None;
                if self.phase == BridgePhase::Ready
                    || (is_disk_failure && self.failure_reason != Some(BridgeReason::NotInstalled))
                {
                    self.phase = BridgePhase::Idle;
                    self.failure_reason = None;
                }
            }
            DiskInspection::Corrupt(reason) => {
                self.verified = None;
                self.disk_reason = Some(reason);
                if self.phase == BridgePhase::Ready {
                    self.phase = BridgePhase::Idle;
                } else if is_disk_failure {
                    self.failure_reason = Some(reason);
                }
            }
        }
    }

    fn build_body(&self) -> BridgeSnapshotBody {
        let installed = self.supported && self.verified.is_some();
        let state = if self.phase == BridgePhase::Installing {
            BridgePhase::Installing
        } else if installed {
            BridgePhase::Ready
        } else if self.phase == BridgePhase::Failed {
            BridgePhase::Failed
        } else {
            BridgePhase::Idle
        };

        let reason = match state {
            BridgePhase::Failed => Some(self.failure_reason.unwrap_or(BridgeReason::InstallFailed)),
            BridgePhase::Idle => {
                if !self.supported {
                    Some(BridgeReason::Unsupported)
                } else {
                    self.disk_reason
                }
            }
            BridgePhase::Ready | BridgePhase::Installing => None,
        };

        let progress = if state == BridgePhase::Installing {
            self.progress
                .filter(|p| p.is_finite())
                .map(|p| (p * 100.0).round().clamp(0.0, 100.0) / 100.0)
        } else {
            None
        };

        BridgeSnapshotBody {
            supported: self.supported,
            installed,
            version: self.version.clone(),
            state,
            progress,
            reason,
        }
    }

    fn commit_snapshot(&mut self, always_increment: bool) -> Option<BridgeSnapshot> {
        let body = self.build_body();
        if !always_increment && self.last_body.as_ref() == Some(&body) {
            return None;
        }
        self.last_body = Some(body.clone());
        self.revision = self.revision.saturating_add(1);
        Some(BridgeSnapshot {
            revision: self.revision,
            body,
        })
    }

    fn cancel_active_locked(&mut self) {
        self.operation_gen = self.operation_gen.saturating_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.phase = BridgePhase::Idle;
        self.progress = None;
        self.failure_reason = None;
    }
}

pub(super) struct State {
    inner: Arc<Mutex<BridgeCoordinator>>,
    fetcher: Arc<dyn BridgeFetcher>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(BridgeCoordinator::default())),
            fetcher: Arc::new(ReqwestBridgeFetcher),
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.cancel_active_locked();
    }
}

fn snapshot_to_value(snapshot: &BridgeSnapshot) -> ResultOf<Value> {
    serde_json::to_value(snapshot).map_err(|_| "request_failed")
}

fn emit_snapshot(responses: &Sender<Event>, snapshot: &BridgeSnapshot) {
    if let Ok(val) = snapshot_to_value(snapshot) {
        let _ = services::notify(responses, "providerBridge", vec![val]);
    }
}

impl State {
    fn handle_with_config(
        &mut self,
        config: InstallConfig,
        id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let request = parse_request(id, data)?;
        match request {
            BridgeRequest::Status => self.handle_status(&config),
            BridgeRequest::Ensure => self.handle_ensure(config, responses),
            BridgeRequest::Install { revision: None } => self.handle_ensure(config, responses),
            BridgeRequest::Install {
                revision: Some(rev),
            } => self.handle_install_with_revision(config, rev, responses),
            BridgeRequest::Cancel => self.handle_cancel(&config),
        }
    }

    fn handle_status(&mut self, config: &InstallConfig) -> ResultOf<Value> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.phase != BridgePhase::Installing {
            guard.refresh_from_disk(config);
        }
        let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
        snapshot_to_value(&snapshot)
    }

    fn handle_ensure(
        &mut self,
        config: InstallConfig,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.sync_config(&config);
        if !guard.supported {
            guard.phase = BridgePhase::Failed;
            guard.progress = None;
            guard.failure_reason = Some(BridgeReason::Unsupported);
            let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
            return snapshot_to_value(&snapshot);
        }
        if guard.phase == BridgePhase::Installing {
            // Deduplicate concurrent ensure/install requests against the active install.
            let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
            return snapshot_to_value(&snapshot);
        }

        guard.refresh_from_disk(&config);
        if guard.verified.is_some() {
            guard.phase = BridgePhase::Ready;
            guard.progress = None;
            guard.failure_reason = None;
            let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
            return snapshot_to_value(&snapshot);
        }

        self.spawn_install_locked(&mut guard, config, responses)
    }

    fn handle_install_with_revision(
        &mut self,
        config: InstallConfig,
        revision: u64,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.sync_config(&config);
        if guard.revision == 0 || revision != guard.revision {
            return Err("conflict");
        }
        if guard.phase == BridgePhase::Installing {
            return Err("session_busy");
        }
        if !guard.supported {
            guard.phase = BridgePhase::Failed;
            guard.progress = None;
            guard.failure_reason = Some(BridgeReason::Unsupported);
            let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
            return snapshot_to_value(&snapshot);
        }

        guard.refresh_from_disk(&config);
        if guard.verified.is_some() {
            return Err("conflict");
        }

        self.spawn_install_locked(&mut guard, config, responses)
    }

    fn handle_cancel(&mut self, config: &InstallConfig) -> ResultOf<Value> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.cancel_active_locked();
        guard.refresh_from_disk(config);
        let snapshot = guard.commit_snapshot(true).ok_or("request_failed")?;
        snapshot_to_value(&snapshot)
    }

    fn spawn_install_locked(
        &self,
        guard: &mut BridgeCoordinator,
        config: InstallConfig,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        guard.operation_gen = guard.operation_gen.saturating_add(1);
        let op_gen = guard.operation_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        guard.active_cancel = Some(cancel.clone());
        guard.phase = BridgePhase::Installing;
        guard.progress = Some(0.0);
        guard.failure_reason = None;
        guard.disk_reason = None;
        let initial = guard.commit_snapshot(true).ok_or("request_failed")?;
        let commit_lock = guard.commit_lock.clone();

        let inner = self.inner.clone();
        let fetcher = self.fetcher.clone();
        let tx = responses.clone();

        let spawned = thread::Builder::new()
            .name("desktop-bridge-install".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut on_progress = |pct: u8| {
                        if cancel.load(Ordering::Acquire) {
                            return;
                        }
                        let normalized = f64::from(pct.min(100)) / 100.0;
                        let push = {
                            let mut state = inner
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if state.operation_gen != op_gen
                                || state.phase != BridgePhase::Installing
                                || cancel.load(Ordering::Acquire)
                            {
                                None
                            } else {
                                state.progress = Some(normalized);
                                state.commit_snapshot(false)
                            }
                        };
                        if let Some(snap) = push {
                            emit_snapshot(&tx, &snap);
                        }
                    };
                    core_bridge::install_protocol_bridge(
                        &config,
                        fetcher.as_ref(),
                        &cancel,
                        &commit_lock,
                        &mut on_progress,
                    )
                }));

                let push = {
                    let mut state = inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if state.operation_gen != op_gen || cancel.load(Ordering::Acquire) {
                        return;
                    }
                    state.active_cancel = None;
                    match outcome {
                        Ok(Ok(component)) => {
                            state.verified = Some(component);
                            state.disk_reason = None;
                            state.phase = BridgePhase::Ready;
                            state.progress = None;
                            state.failure_reason = None;
                            state.commit_snapshot(false)
                        }
                        Ok(Err(InstallError::Cancelled)) => return,
                        Ok(Err(InstallError::Failed(reason))) => {
                            state.verified = None;
                            state.phase = BridgePhase::Failed;
                            state.progress = None;
                            state.failure_reason = Some(reason);
                            state.commit_snapshot(false)
                        }
                        Err(_) => {
                            state.verified = None;
                            state.phase = BridgePhase::Failed;
                            state.progress = None;
                            state.failure_reason = Some(BridgeReason::InstallFailed);
                            state.commit_snapshot(false)
                        }
                    }
                };
                if let Some(snap) = push {
                    emit_snapshot(&tx, &snap);
                }
            });

        if spawned.is_err() {
            guard.active_cancel = None;
            guard.phase = BridgePhase::Failed;
            guard.progress = None;
            guard.failure_reason = Some(BridgeReason::InstallFailed);
            let failed = guard.commit_snapshot(true).ok_or("request_failed")?;
            return snapshot_to_value(&failed);
        }

        snapshot_to_value(&initial)
    }
}

impl Local {
    pub(super) fn bridge_install_service(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let config = InstallConfig::for_local(path, APP_VERSION, &self.raw, &self.settings);
        self.bridge_install
            .handle_with_config(config, id, data, responses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettu_host_core::desktop::bridge_install::{DownloadRoute, FetchError};
    use std::sync::mpsc;

    fn test_config(profile: &Path, supported: bool) -> InstallConfig {
        InstallConfig {
            profile: profile.to_path_buf(),
            app_version: "1.0.0".to_owned(),
            pinned_bridge_version: "0.2.0".to_owned(),
            platform: if supported { "win32" } else { "freebsd" }.to_owned(),
            arch: "x64".to_owned(),
            route: DownloadRoute {
                download_source: "github".to_owned(),
                cloud_enabled: false,
                proxy_url: None,
                no_proxy: None,
            },
            keys: vec!["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned()],
        }
    }

    struct StubFetcher {
        manifest_result: Mutex<Option<Result<String, FetchError>>>,
        started: Option<mpsc::Sender<()>>,
        wait_cancel: bool,
    }

    impl BridgeFetcher for StubFetcher {
        fn fetch_manifest_text(
            &self,
            _url: &str,
            _user_agent: &str,
            _max_bytes: usize,
            _route: &DownloadRoute,
            cancel: &AtomicBool,
        ) -> Result<String, FetchError> {
            if let Some(tx) = &self.started {
                let _ = tx.send(());
            }
            if self.wait_cancel {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                return Err(FetchError::Cancelled);
            }
            let guard = self.manifest_result.lock().unwrap();
            match guard.as_ref() {
                Some(Ok(text)) => Ok(text.clone()),
                Some(Err(FetchError::HttpStatus(code))) => Err(FetchError::HttpStatus(*code)),
                Some(Err(FetchError::TooLarge)) => Err(FetchError::TooLarge),
                Some(Err(FetchError::Cancelled)) => Err(FetchError::Cancelled),
                Some(Err(FetchError::Io)) => Err(FetchError::Io),
                Some(Err(FetchError::Network)) | None => Err(FetchError::Network),
            }
        }

        fn download_to_file(
            &self,
            _url: &str,
            _user_agent: &str,
            _dest: &Path,
            _expected_size_bytes: u64,
            _route: &DownloadRoute,
            _cancel: &AtomicBool,
            _on_progress: &mut dyn FnMut(u8),
        ) -> Result<(String, u64), FetchError> {
            Err(FetchError::Network)
        }
    }

    fn state_with_fetcher(fetcher: Arc<dyn BridgeFetcher>) -> State {
        State {
            inner: Arc::new(Mutex::new(BridgeCoordinator::default())),
            fetcher,
        }
    }

    fn recv_service_data(events: &Receiver<Event>, timeout: Duration) -> Value {
        let event = smol::block_on(smol::future::race(
            async { events.recv().await.expect("event").expect("ok") },
            async {
                smol::Timer::after(timeout).await;
                panic!("timed out waiting for providerBridge event");
            },
        ));
        let Update::Service(frame) = event.update else {
            panic!("expected service update");
        };
        let (token, reply) = frame.service_reply();
        assert_eq!(token, 0);
        reply.expect("ok service data")
    }

    #[test]
    fn validates_session_id_actions_and_allowed_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = bounded(8);
        let mut state = state_with_fetcher(Arc::new(StubFetcher {
            manifest_result: Mutex::new(None),
            started: None,
            wait_cancel: false,
        }));
        let cfg = test_config(dir.path(), true);

        assert_eq!(
            state.handle_with_config(cfg.clone(), 1, &json!({"action": "status"}), &tx),
            Err("invalid_session_id")
        );
        assert_eq!(
            state.handle_with_config(cfg.clone(), 0, &json!({"action": "unknown"}), &tx),
            Err("invalid_request")
        );
        assert_eq!(
            state.handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "ensure", "extra": 1}),
                &tx
            ),
            Err("unexpected_field")
        );
        assert_eq!(
            state.handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "install", "confirmed": false}),
                &tx
            ),
            Err("invalid_request")
        );
        assert_eq!(
            state.handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "install", "revision": 0}),
                &tx
            ),
            Err("invalid_request")
        );
        assert_eq!(
            state.handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "install", "confirmed": true, "revision": 99}),
                &tx
            ),
            Err("conflict")
        );
    }

    #[test]
    fn status_and_forged_manifest_emit_safe_wire_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(8);
        let forged_manifest = json!({
            "kettuVersion": "1.0.0",
            "releasedAt": "2026-12-01T00:00:00Z",
            "plugins": [],
            "signature": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
        })
        .to_string();
        let mut state = state_with_fetcher(Arc::new(StubFetcher {
            manifest_result: Mutex::new(Some(Ok(forged_manifest))),
            started: None,
            wait_cancel: false,
        }));
        let cfg = test_config(dir.path(), true);

        let initial = state
            .handle_with_config(cfg.clone(), 0, &json!({"action": "status"}), &tx)
            .unwrap();
        assert_eq!(initial["revision"], 1);
        assert_eq!(initial["supported"], true);
        assert_eq!(initial["installed"], false);
        assert_eq!(initial["version"], "0.2.0");
        assert_eq!(initial["state"], "idle");
        assert!(initial.get("reason").is_none());

        let starting = state
            .handle_with_config(cfg.clone(), 0, &json!({"action": "ensure"}), &tx)
            .unwrap();
        assert_eq!(starting["state"], "installing");
        assert_eq!(starting["progress"], 0.0);
        let start_rev = starting["revision"].as_u64().unwrap();
        assert!(start_rev > 1);

        let failed_push = recv_service_data(&rx, Duration::from_secs(3));
        assert_eq!(failed_push["state"], "failed");
        assert_eq!(failed_push["installed"], false);
        assert_eq!(failed_push["reason"], "signature_invalid");
        assert!(failed_push["revision"].as_u64().unwrap() > start_rev);
    }

    #[test]
    fn cancel_aborts_inflight_install_and_install_enforces_session_busy() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = bounded(8);
        let (started_tx, started_rx) = mpsc::channel();
        let mut state = state_with_fetcher(Arc::new(StubFetcher {
            manifest_result: Mutex::new(None),
            started: Some(started_tx),
            wait_cancel: true,
        }));
        let cfg = test_config(dir.path(), true);

        let status = state
            .handle_with_config(cfg.clone(), 0, &json!({"action": "status"}), &tx)
            .unwrap();
        let rev = status["revision"].as_u64().unwrap();

        let installing = state
            .handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "install", "confirmed": true, "revision": rev}),
                &tx,
            )
            .unwrap();
        assert_eq!(installing["state"], "installing");
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker started");

        let busy_rev = installing["revision"].as_u64().unwrap();
        assert_eq!(
            state.handle_with_config(
                cfg.clone(),
                0,
                &json!({"action": "install", "confirmed": true, "revision": busy_rev}),
                &tx,
            ),
            Err("session_busy")
        );

        // Concurrent ensure deduplicates without erroring.
        let dedup = state
            .handle_with_config(cfg.clone(), 0, &json!({"action": "ensure"}), &tx)
            .unwrap();
        assert_eq!(dedup["state"], "installing");

        // Cancel transitions immediately back to idle and suppresses stale worker pushes.
        let cancelled = state
            .handle_with_config(cfg, 0, &json!({"action": "cancel"}), &tx)
            .unwrap();
        assert_eq!(cancelled["state"], "idle");
        assert_eq!(cancelled["installed"], false);
        assert!(rx.is_empty());
    }

    #[test]
    fn unsupported_platform_returns_unsupported_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = bounded(4);
        let mut state = state_with_fetcher(Arc::new(StubFetcher {
            manifest_result: Mutex::new(None),
            started: None,
            wait_cancel: false,
        }));
        let cfg = test_config(dir.path(), false);

        let status = state
            .handle_with_config(cfg.clone(), 0, &json!({"action": "status"}), &tx)
            .unwrap();
        assert_eq!(status["supported"], false);
        assert_eq!(status["state"], "idle");
        assert_eq!(status["reason"], "unsupported");

        let ensure = state
            .handle_with_config(cfg, 0, &json!({"action": "ensure"}), &tx)
            .unwrap();
        assert_eq!(ensure["supported"], false);
        assert_eq!(ensure["state"], "failed");
        assert_eq!(ensure["reason"], "unsupported");
    }

    #[test]
    fn dropping_state_cancels_active_install_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = bounded(4);
        let (started_tx, started_rx) = mpsc::channel();
        let mut state = state_with_fetcher(Arc::new(StubFetcher {
            manifest_result: Mutex::new(None),
            started: Some(started_tx),
            wait_cancel: true,
        }));
        let cfg = test_config(dir.path(), true);

        let reply = state
            .handle_with_config(cfg, 0, &json!({"action": "ensure"}), &tx)
            .unwrap();
        assert_eq!(reply["state"], "installing");
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker started");

        let cancel_flag = state
            .inner
            .lock()
            .unwrap()
            .active_cancel
            .clone()
            .expect("active cancel flag");
        assert!(!cancel_flag.load(Ordering::Acquire));

        drop(state);
        assert!(cancel_flag.load(Ordering::Acquire));
    }
}
