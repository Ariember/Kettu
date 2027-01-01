//! Provider requests hold the profile lock only for preparation and commit.
use super::*;
use kettu_host_core::desktop::providers::{Completed, State as LibraryState, Task};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

struct Worker {
    id: usize,
    token: u32,
    result: mpsc::Receiver<ResultOf<Completed>>,
    cancelled: Arc<AtomicBool>,
    join: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct State {
    library: LibraryState,
    running: Option<Worker>,
    error: Option<&'static str>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(worker) = self.running.take() {
            worker.cancelled.store(true, Ordering::Release);
            let _ = worker.join.join();
        }
    }
}

impl Local {
    pub(super) fn start_provider_request(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        if self.providers.busy()
            || !matches!(
                data["action"].as_str(),
                Some("probeProvider" | "syncModels" | "refreshBalance" | "refreshBalances")
            )
        {
            return false;
        }
        let started = Task::prepare(path, data).and_then(|task| {
            let wake = self.turns.wake.clone();
            let (sender, result) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let join = thread::Builder::new()
                .name("desktop-providers".into())
                .spawn(move || {
                    let outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.run(&stop)))
                            .unwrap_or(Err("request_failed"));
                    let _ = sender.send(outcome);
                    let _ = wake.try_send(Next::Tick);
                })
                .map_err(|_| "request_failed")?;
            Ok(Worker {
                id,
                token,
                result,
                cancelled,
                join,
            })
        });
        match started {
            Ok(worker) => {
                self.providers.running = Some(worker);
                true
            }
            Err(e) => {
                self.providers.error = Some(e);
                false
            }
        }
    }

    pub(super) fn poll_providers(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(worker) = self.providers.running.as_ref() else {
            return Ok(());
        };
        let result = match worker.result.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => Err("request_failed"),
        };
        let worker = self.providers.running.take().ok_or("request_failed")?;
        let settings = self.registered_agents();
        let result = worker
            .join
            .join()
            .map_err(|_| "request_failed")
            .and(result)
            .and_then(|done| done.commit(path, &settings, &mut self.providers.library));
        if result.is_ok() {
            self.provider_agents_changed(path, responses)?;
        }
        let frame =
            crate::host::services::Frame::local(worker.id, "providers", worker.token, || result)
                .ok_or("request_failed")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )
    }

    pub(super) fn provider_agents_changed(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let refreshed = agents::agents(path, &self.registered_agents());
        let next = match refreshed {
            Ok(v) => v,
            Err(reason) => {
                eprintln!("Could not refresh agent choices after a configuration edit ({reason})");
                self.agents = None;
                return Ok(());
            }
        };
        if self.agents.as_ref() != Some(&next) {
            let frame = serde_json::from_value(next.clone()).map_err(|_| "snapshot_failed")?;
            self.agents = Some(next);
            emit(responses, frame)?;
            self.sideagents.notify_agents_changed(responses)?;
        }
        Ok(())
    }

    pub(super) fn provider_service(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        _id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if let Some(e) = self.providers.error.take() {
            return Err(e);
        }
        let settings = self.registered_agents();
        let reply = self.providers.library.service(path, &settings, data)?;
        if !matches!(
            data["action"].as_str(),
            Some("list" | "refresh" | "getProvider" | "discover" | "discoverAgent")
        ) {
            self.provider_agents_changed(path, responses)?;
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_library_projects_the_native_wire_types() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = json!({"agents":{"codex":{"enabled":true,"configDir":tmp.path()}}});
        let mut state = LibraryState::default();
        let initial = state
            .service(tmp.path(), &raw, &json!({"action":"list","catalog":true}))
            .unwrap();
        let preset = &initial["catalog"]["presets"][0];
        let request = json!({"action":"createProvider","presetId":preset["id"],"name":preset["name"],
            "catalogSequence":initial["catalog"]["sequence"]});
        serde_json::from_value::<crate::providers_live::Snapshot>(initial).unwrap();
        let created = state.service(tmp.path(), &raw, &request).unwrap();
        let id = &created["providers"][0]["id"];
        let bound = state
            .service(
                tmp.path(),
                &raw,
                &json!({"action":"bind","agentId":"codex","providerId":id}),
            )
            .unwrap();
        let snapshot = serde_json::from_value::<crate::providers_live::Snapshot>(bound).unwrap();
        assert_eq!(
            snapshot.agents[0].bindings[0].provider_id,
            snapshot.providers[0].id
        );
        assert_eq!(snapshot.revision, 3);
    }
}
