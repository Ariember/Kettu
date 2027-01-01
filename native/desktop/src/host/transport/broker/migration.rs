//! Native Rust broker service for `migration.*` actions.
//!
//! Delegates core detection, on-demand signed migrator caching/scanning,
//! offline package inspection, Session Import 2.0 discovery/preview/import/batch,
//! config-dir registration, and idempotent plan apply to
//! `kettu_host_core::desktop::migration`, while forwarding live
//! `migration.progress` events and refreshing broker state after mutations.

use super::*;
use kettu_host_core::desktop::migration::MigrationState;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

struct Scan {
    id: String,
    cancel: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct State {
    inner: Arc<Mutex<MigrationState>>,
    running: Option<Scan>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.close();
    }
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn close(&mut self) {
        if let Some(scan) = self.running.take() {
            scan.cancel.store(true, Ordering::Release);
            let _ = scan.worker.join();
        }
        if let Ok(mut state) = self.inner.lock() {
            state.close();
        }
    }
}

impl Local {
    pub(super) fn start_scan(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.migration.busy() {
            return Err("session_busy");
        }
        let mut request = data.clone();
        let state = self.migration.inner.clone();
        let (scan_id, cancel) = state
            .lock()
            .map_err(|_| "request_failed")?
            .arm_scan(&mut request)?;
        let registered = self.registered_agents();
        let locale = self.locale();
        let path = path.to_owned();
        let wake = self.turns.wake.clone();
        let responses = responses.clone();
        let worker = thread::Builder::new()
            .name("desktop-migration".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut state = state.lock().map_err(|_| "request_failed")?;
                    let outcome = state.service(&path, &registered, locale, &request, |event| {
                        let _ = services::notify(&responses, "migration", vec![event]);
                    });
                    state.disarm_scan(&request);
                    outcome.map(|r| r.reply)
                }))
                .unwrap_or(Err("request_failed"));
                let _ = wake.try_send(Next::Scan(id, token, result));
            })
            .map_err(|_| "request_failed")?;
        self.migration.running = Some(Scan {
            id: scan_id,
            cancel,
            worker,
        });
        Ok(())
    }

    pub(super) fn finish_scan(
        &mut self,
        id: usize,
        token: u32,
        result: ResultOf<Value>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let scan = self.migration.running.take().ok_or("request_failed")?;
        scan.worker.join().map_err(|_| "request_failed")?;
        let frame = crate::host::services::Frame::local(id, "migration", token, || {
            if scan.cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            result
        })
        .ok_or("request_failed")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )
    }

    pub(super) fn migration_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        _id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let locale = self.locale();
        let registered = self.registered_agents();
        if let Some(scan) = &self.migration.running {
            if data["action"] != "migration.cancelScan" {
                return Err("session_busy");
            }
            let mut reply = MigrationState::default()
                .service(path, &registered, locale, data, |_| {})?
                .reply;
            reply["cancelled"] =
                json!(reply["scanId"] == scan.id && !scan.cancel.swap(true, Ordering::AcqRel));
            return Ok(reply);
        }
        let outcome = self
            .migration
            .inner
            .lock()
            .map_err(|_| "request_failed")?
            .service(path, &registered, locale, data, |progress_event| {
                let _ = services::notify(responses, "migration", vec![progress_event]);
            })?;
        if outcome.reload_settings {
            self.reload_settings(path);
        }
        if outcome.refresh_directory {
            self.refresh_directory(path, resume, workspace, false);
        }
        Ok(outcome.reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_channel::unbounded;
    use tempfile::tempdir;

    fn test_local(
        profile: &Path,
    ) -> (
        Local,
        Resume,
        Workspace,
        Sender<Event>,
        async_channel::Receiver<Event>,
    ) {
        let local = Local::load(Target::Live { zh: false }, profile).expect("load local");
        let resume = Resume::new(None);
        let (tx, rx) = unbounded();
        let workspace = Workspace::new(&tx, Workspace::terminals(&tx));
        (local, resume, workspace, tx, rx)
    }

    #[test]
    fn migration_service_validates_envelopes_and_actions() {
        let dir = tempdir().expect("tempdir");
        let (mut local, mut resume, mut workspace, tx, _rx) = test_local(dir.path());

        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.unknown" }),
                &mut workspace,
                &tx,
            ),
            Err("unsupported_op")
        );
        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.detect", "extra": true }),
                &mut workspace,
                &tx,
            ),
            Err("unexpected_field")
        );
        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.scan", "source": "vscode" }),
                &mut workspace,
                &tx,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.inspectOffline", "targetPath": "relative/path.zip" }),
                &mut workspace,
                &tx,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "codex",
                    "acpSessionId": "missing-session",
                    "projectPath": dir.path().to_string_lossy(),
                }),
                &mut workspace,
                &tx,
            ),
            Err("not_found")
        );
    }

    #[test]
    fn migration_service_detect_cache_and_offline_apply_roundtrip() {
        let dir = tempdir().expect("tempdir");
        let pkg = tempdir().expect("offline bot pkg");
        std::fs::write(pkg.path().join("ROLE.md"), "# Helper Bot\nStay helpful.\n").unwrap();
        std::fs::create_dir_all(pkg.path().join("space")).unwrap();
        std::fs::write(pkg.path().join("space").join("guide.md"), "Hello space").unwrap();

        let (mut local, mut resume, mut workspace, tx, rx) = test_local(dir.path());

        let detected = local
            .migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.detect" }),
                &mut workspace,
                &tx,
            )
            .expect("detect");
        assert_eq!(detected["action"], "migration.detect");
        assert_eq!(detected["locale"], "en");
        assert_eq!(detected["sources"].as_array().map(Vec::len), Some(3));
        assert!(detected["sources"][0].get("foundPaths").is_none());

        let cache = local
            .migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "migration.cacheStatus" }),
                &mut workspace,
                &tx,
            )
            .expect("cacheStatus");
        assert_eq!(cache["cache"]["cached"], false);

        let inspected = local
            .migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({
                    "action": "migration.inspectOffline",
                    "scanId": "scan-offline-1",
                    "targetPath": pkg.path().to_string_lossy().to_string(),
                }),
                &mut workspace,
                &tx,
            )
            .expect("inspectOffline");
        assert_eq!(inspected["action"], "migration.inspectOffline");
        assert_eq!(inspected["isBotOnly"], true);
        assert!(inspected.get("plan").is_none());
        assert!(inspected.get("offlineHandle").is_none());
        let preview_id = inspected["previewId"].as_str().unwrap().to_owned();

        // At least two migration.progress events emitted (scanning + done).
        assert!(rx.try_recv().is_ok());

        let applied = local
            .migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({
                    "action": "migration.apply",
                    "previewId": preview_id,
                    "importProjects": false,
                    "importSessions": false,
                    "importBots": true,
                    "importRepoInitScripts": false,
                }),
                &mut workspace,
                &tx,
            )
            .expect("apply");
        assert_eq!(applied["receipt"]["botsCreated"], 1);

        // Single-use previewId must be consumed after apply.
        assert_eq!(
            local.migration_service(
                dir.path(),
                &mut resume,
                0,
                &json!({
                    "action": "migration.apply",
                    "previewId": preview_id,
                    "importProjects": false,
                    "importSessions": false,
                    "importBots": true,
                    "importRepoInitScripts": false,
                }),
                &mut workspace,
                &tx,
            ),
            Err("not_found")
        );
    }
}
