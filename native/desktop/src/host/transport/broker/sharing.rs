//! Native broker bridge for `service = "sharing"` (local desktop sharing).
//!
//! Delegates request validation, cryptographic manifest/binary verification, safe
//! official installation, and helper lifecycle to `kettu_host_core::desktop::sharing`.
use super::*;
use kettu_host_core::desktop::sharing::{Dispatch, Installed, Sharing};
use std::sync::mpsc;

enum InstallUpdate {
    Progress(u8),
    Done(Option<Installed>),
}

struct Download {
    token: u32,
    generation: u64,
    updates: mpsc::Receiver<InstallUpdate>,
    thread: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct State {
    core: Sharing,
    download: Option<Download>,
    pending: Option<(usize, u32, ResultOf<Value>)>,
    pushes: Vec<Value>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.download.is_some() || self.pending.is_some()
    }

    pub(super) fn close(&mut self) {
        self.core.close();
        if let Some(download) = self.download.take() {
            let _ = download.thread.join();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.close();
    }
}

impl Local {
    fn sharing_listening(&self) -> bool {
        // The cold listener has no authenticated peers or Data Lane router.
        // Only a compatible worker can take it over and attach that router.
        cfg!(feature = "compat-host")
            && self
                .direct
                .as_ref()
                .and_then(|direct| direct.status.as_ref())
                .is_some_and(|status| status["state"] == "listening")
    }

    pub(super) fn start_sharing_install(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        if data["action"] != "install" {
            return false;
        }
        let listening = self.sharing_listening();
        let state = &mut self.sharing;
        if state.busy() {
            state.pending = Some((id, token, Err("session_busy")));
            return true;
        }
        let result = state
            .core
            .dispatch(path, &self.raw, id, listening, data, &mut |v| {
                state.pushes.push(v)
            });
        let task = match result {
            Ok(Dispatch::Install(task)) => task,
            Ok(Dispatch::Reply(reply)) => {
                state.pending = Some((id, token, Ok(reply)));
                return true;
            }
            Err(error) => {
                state.pending = Some((id, token, Err(error)));
                return true;
            }
        };
        let generation = task.generation();
        let wake = self.turns.wake.clone();
        let (sender, updates) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("desktop-sharing-install".into())
            .spawn(move || {
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    task.run(&mut |pct| {
                        let _ = sender.send(InstallUpdate::Progress(pct));
                        let _ = wake.try_send(Next::Tick);
                    })
                }))
                .ok();
                let _ = sender.send(InstallUpdate::Done(done));
                let _ = wake.try_send(Next::Tick);
            });
        match thread {
            Ok(thread) => {
                state.download = Some(Download {
                    token,
                    generation,
                    updates,
                    thread,
                })
            }
            Err(_) => {
                state.pending = Some((id, token, state.core.finish_install(generation, None)))
            }
        }
        true
    }

    pub(super) fn poll_sharing(&mut self, _path: &Path, responses: &Sender<Event>) -> ResultOf<()> {
        let state = &mut self.sharing;
        services::notify(responses, "sharing", std::mem::take(&mut state.pushes))?;
        if let Some((id, token, result)) = state.pending.take() {
            sharing_reply(responses, id, token, result)?;
        }
        let Some(download) = state.download.as_ref() else {
            return Ok(());
        };
        let result = loop {
            match download.updates.try_recv() {
                Ok(InstallUpdate::Progress(pct)) => {
                    state
                        .core
                        .install_progress(download.generation, pct, &mut |v| state.pushes.push(v));
                    services::notify(responses, "sharing", std::mem::take(&mut state.pushes))?;
                }
                Ok(InstallUpdate::Done(done)) => break done,
                Err(mpsc::TryRecvError::Disconnected) => break None,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
            }
        };
        let download = state.download.take().ok_or("request_failed")?;
        let result = download.thread.join().ok().and(result);
        let reply = state.core.finish_install(download.generation, result);
        sharing_reply(responses, 0, download.token, reply)
    }

    pub(super) fn sharing_service(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let listening = self.sharing_listening();
        let mut emit_error: Option<&'static str> = None;
        let result =
            self.sharing
                .core
                .service(path, &self.raw, id, listening, data, &mut |event| {
                    if emit_error.is_none()
                        && let Err(err) = services::notify(responses, "sharing", vec![event])
                    {
                        emit_error = Some(err);
                    }
                });
        if let Some(direct) = self.direct.as_mut() {
            let validated_start =
                if matches!(result, Err("needs_host")) && data["action"] == "start" {
                    Some(
                        self.sharing
                            .core
                            .verified_sha256()
                            .ok_or("operation_restricted")?,
                    )
                } else {
                    None
                };
            direct.sharing_revision(self.sharing.core.revision(), validated_start);
        }
        if let Some(err) = emit_error {
            return Err(err);
        }
        result
    }
}

fn sharing_reply(
    responses: &Sender<Event>,
    id: usize,
    token: u32,
    result: ResultOf<Value>,
) -> ResultOf<()> {
    let frame = crate::host::services::Frame::local(id, "sharing", token, || result)
        .ok_or("request_failed")?;
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Service(frame),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing_live::{SharingPhase, Snapshot};

    #[test]
    fn broker_sharing_state_round_trips_gpui_snapshot_and_validates_wire() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mut state = State::default();
        let raw = json!({});

        // Zero I/O on Default construction.
        assert!(!profile.join("native-plugins").exists());

        // Read-only status matches GPUI `sharing_live::Snapshot` schema.
        let snap_val = state
            .core
            .service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "status"}),
                &mut |_| {},
            )
            .unwrap();
        let parsed: Snapshot = serde_json::from_value(snap_val).expect("GPUI snapshot schema");
        assert_eq!(parsed.revision, 1);
        assert_eq!(parsed.state, SharingPhase::Off);
        assert!(!parsed.enabled);
        assert!(!parsed.installed);
        assert!(!parsed.listening);
        assert_eq!(parsed.viewer_count, 0);
        assert!(!profile.join("native-plugins").exists());

        // Non-zero session id, extra fields, and unconfirmed start/install are rejected.
        assert_eq!(
            state.core.service(
                profile,
                &raw,
                1,
                false,
                &json!({"action": "status"}),
                &mut |_| {}
            ),
            Err("invalid_session_id")
        );
        assert_eq!(
            state.core.service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "status", "extra": 1}),
                &mut |_| {}
            ),
            Err("unexpected_field")
        );
        assert_eq!(
            state.core.service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "install", "confirmed": false, "revision": 1}),
                &mut |_| {}
            ),
            Err("invalid_request")
        );
        assert_eq!(
            state.core.service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "start", "confirmed": true, "revision": 99}),
                &mut |_| {}
            ),
            Err("conflict")
        );

        // Confirmation-free disconnectAll and stop succeed cleanly and deserialize to GPUI Snapshot.
        let disc_val = state
            .core
            .service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "disconnectAll"}),
                &mut |_| {},
            )
            .unwrap();
        let disc: Snapshot = serde_json::from_value(disc_val).unwrap();
        assert_eq!(disc.revision, 2);
        assert_eq!(disc.state, SharingPhase::Off);

        let stop_val = state
            .core
            .service(
                profile,
                &raw,
                0,
                false,
                &json!({"action": "stop"}),
                &mut |_| {},
            )
            .unwrap();
        let stopped: Snapshot = serde_json::from_value(stop_val).unwrap();
        assert_eq!(stopped.revision, 3);
        assert_eq!(stopped.state, SharingPhase::Off);
        assert!(!stopped.enabled);
    }

    #[test]
    fn broker_sharing_start_without_listening_returns_not_listening_on_supported_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mut state = State::default();
        let raw = json!({});

        let initial: Snapshot = serde_json::from_value(
            state
                .core
                .service(
                    profile,
                    &raw,
                    0,
                    false,
                    &json!({"action": "status"}),
                    &mut |_| {},
                )
                .unwrap(),
        )
        .unwrap();

        let started: Snapshot = serde_json::from_value(
            state
                .core
                .service(
                    profile,
                    &raw,
                    0,
                    false,
                    &json!({"action": "start", "confirmed": true, "revision": initial.revision}),
                    &mut |_| {},
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(started.state, SharingPhase::Failed);
        if initial.supported {
            assert_eq!(started.reason.as_deref(), Some("not_listening"));
        } else {
            assert_eq!(started.reason.as_deref(), Some("unsupported"));
        }
    }

    #[test]
    fn broker_sharing_notify_emits_valid_service_frames() {
        let (tx, rx) = bounded(4);
        services::notify(
            &tx,
            "sharing",
            vec![json!({
                "revision": 2,
                "supported": true,
                "listening": false,
                "installed": false,
                "enabled": false,
                "permissionsReady": false,
                "viewerCount": 0,
                "state": "installing",
                "progress": 42
            })],
        )
        .unwrap();
        let event = rx.recv_blocking().unwrap().unwrap();
        let Update::Service(frame) = event.update else {
            panic!("expected service frame");
        };
        let (token, reply) = frame.service_reply();
        assert_eq!(token, 0);
        let snap: Snapshot = serde_json::from_value(reply.unwrap()).unwrap();
        assert_eq!(snap.revision, 2);
        assert_eq!(snap.state, SharingPhase::Installing);
        assert_eq!(snap.progress, Some(42.0));
    }
}
