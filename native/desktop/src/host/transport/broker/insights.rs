//! Broker-side adapter for the native `insights` desktop service channel.
//!
//! Routes fast thread-insight actions (`pageWindow`, `entry`,
//! `modelRequestsOverview`, `outputs`, `outline`, `usages`, `contextEstimates`)
//! directly to `kettu_host_core::desktop::insights::InsightsState`, and
//! dispatches slow lightweight-model actions (`outlineTitles`,
//! `translateThought`) onto bounded non-blocking background workers with
//! permission re-verification on completion so detached, rebound, or revoked
//! sessions never commit or emit stale results.

use super::*;
use kettu_host_core::desktop::insights::{
    InsightsContext, InsightsState, PreparedSlowInsight, SlowInsightMeta, SlowInsightMetaKind,
    SlowInsightOutput,
};
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const MAX_IN_FLIGHT_WORKERS: usize = 8;

struct Waiter {
    id: usize,
    token: u32,
    requested_handle: Option<String>,
    resolved_handle: String,
    row_binding: Option<Value>,
    auto: bool,
    detached: bool,
}

struct InFlightWorker {
    session_gen: u64,
    meta: SlowInsightMeta,
    waiters: Vec<Waiter>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<SlowInsightOutput>,
    join: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct State {
    core: InsightsState,
    workers: Vec<InFlightWorker>,
    session_generations: HashMap<String, u64>,
    deferred: Option<(usize, ResultOf<Value>)>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        !self.workers.is_empty()
    }

    fn session_generation(&self, session_id: &str) -> u64 {
        self.session_generations
            .get(session_id)
            .copied()
            .unwrap_or(0)
    }

    fn active_in_flight(&self) -> (HashSet<String>, HashSet<String>) {
        let mut outline_sessions = HashSet::new();
        let mut thought_keys = HashSet::new();
        for worker in &self.workers {
            if worker.session_gen != self.session_generation(&worker.meta.session_id)
                || worker.cancel.load(Ordering::Acquire)
            {
                continue;
            }
            match &worker.meta.kind {
                SlowInsightMetaKind::OutlineTitles { .. } => {
                    outline_sessions.insert(worker.meta.session_id.clone());
                }
                SlowInsightMetaKind::TranslateThought { cache_key, .. } => {
                    thought_keys.insert(cache_key.clone());
                }
            }
        }
        (outline_sessions, thought_keys)
    }

    #[allow(dead_code)]
    pub(super) fn detach_row(&mut self, row_id: usize) {
        for worker in &mut self.workers {
            let mut any_remaining = false;
            for waiter in &mut worker.waiters {
                if waiter.id == row_id && waiter.row_binding.is_some() {
                    waiter.detached = true;
                } else if !waiter.detached {
                    any_remaining = true;
                }
            }
            if !any_remaining {
                worker.cancel.store(true, Ordering::Release);
            }
        }
    }

    #[allow(dead_code)]
    pub(super) fn notify_stale(
        &mut self,
        session_id: &str,
        entries_changed: bool,
        status_changed: bool,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if let Some(event) = self
            .core
            .mark_stale(session_id, entries_changed, status_changed)
        {
            services::notify(responses, "insights", vec![event])?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn clear_session(
        &mut self,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let next_gen = self.session_generation(session_id).wrapping_add(1);
        self.session_generations
            .insert(session_id.to_owned(), next_gen);
        for worker in &self.workers {
            if worker.meta.session_id == session_id {
                worker.cancel.store(true, Ordering::Release);
            }
        }
        if let Some(event) = self.core.clear_session(session_id) {
            services::notify(responses, "insights", vec![event])?;
        }
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for worker in self.workers.drain(..) {
            worker.cancel.store(true, Ordering::Release);
            let _ = worker.join.join();
        }
    }
}

fn open_row_session(resume: &Resume, id: usize) -> Option<&str> {
    let row = resume.rows.get(&id.to_string())?;
    if row["op"] != "open" {
        return None;
    }
    row["session"].as_str()
}

fn emit_insight_reply(
    responses: &Sender<Event>,
    id: usize,
    token: u32,
    result: ResultOf<Value>,
) -> ResultOf<()> {
    let frame = crate::host::services::Frame::local(id, "insights", token, || result)
        .ok_or("request_failed")?;
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Service(frame),
        },
    )
}

fn verify_waiter(
    resume: &Resume,
    waiter: &Waiter,
    session_id: &str,
    expected_gen: u64,
    current_gen: u64,
    catalog_status: Result<(), &'static str>,
) -> Result<(), &'static str> {
    if waiter.detached || current_gen != expected_gen {
        return Err("conflict");
    }
    if let Some(req_handle) = waiter.requested_handle.as_deref() {
        if waiter.row_binding.is_some()
            && resume.rows.get(&waiter.id.to_string()) != waiter.row_binding.as_ref()
        {
            return Err("conflict");
        }
        match resume
            .sessions
            .iter()
            .find(|(_, handle)| handle == req_handle)
        {
            Some((sid, _)) if sid == session_id => {}
            Some(_) => return Err("conflict"),
            None => {
                if resume.archives.archived_session(req_handle) == Some(session_id) {
                    return Err("session_closed");
                }
                return Err("conflict");
            }
        }
    } else {
        if waiter.row_binding.is_none()
            || resume.rows.get(&waiter.id.to_string()) != waiter.row_binding.as_ref()
        {
            return Err("conflict");
        }
        if !resume.sessions.iter().any(|(sid, _)| sid == session_id) {
            return Err("session_closed");
        }
    }
    catalog_status
}

impl Local {
    fn spawn_insight_worker<F>(
        &mut self,
        meta: SlowInsightMeta,
        waiter: Waiter,
        run: F,
    ) -> ResultOf<()>
    where
        F: FnOnce(&Arc<AtomicBool>) -> SlowInsightOutput + Send + 'static,
    {
        let session_gen = self.insights.session_generation(&meta.session_id);
        let wake = self.turns.wake.clone();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let join = thread::Builder::new()
            .name("desktop-insights".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&stop)));
                if let Ok(output) = outcome {
                    let _ = sender.send(output);
                } else {
                    drop(sender);
                }
                let _ = wake.try_send(Next::Tick);
            })
            .map_err(|_| "request_failed")?;
        self.insights.workers.push(InFlightWorker {
            session_gen,
            meta,
            waiters: vec![waiter],
            cancel,
            receiver,
            join,
        });
        Ok(())
    }

    pub(super) fn start_insight(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        self.insights.deferred = None;
        if !InsightsState::is_slow_action(data) {
            return false;
        }

        let registered = self.registered_agents();
        let locale = self.locale();
        let bound_session = open_row_session(resume, id);
        let archived_lookup = |handle: &str| resume.archives.archived_session(handle);
        let turns = &self.turns;
        let is_live_session = |session_id: &str| turns.owns(session_id);
        let row_binding = resume.rows.get(&id.to_string()).cloned();

        let ctx = InsightsContext {
            profile: path,
            raw_settings: &self.raw,
            registered_settings: &registered,
            locale,
            row_id: id,
            bound_session,
            active_sessions: &resume.sessions,
            archived_lookup: &archived_lookup,
            is_live_session: &is_live_session,
            now_ms: now_ms(),
        };

        let (outline_sessions, thought_keys) = self.insights.active_in_flight();
        let is_outline = |sid: &str| outline_sessions.contains(sid);
        let is_thought = |key: &str| thought_keys.contains(key);

        match self
            .insights
            .core
            .prepare_slow(&ctx, data, &is_outline, &is_thought)
        {
            Ok(PreparedSlowInsight::Immediate(reply)) => {
                self.insights.deferred = Some((id, Ok(reply)));
                false
            }
            Ok(PreparedSlowInsight::JoinThought {
                session_id,
                handle,
                requested_handle,
                cache_key,
                auto,
            }) => {
                let expected_gen = self.insights.session_generation(&session_id);
                if let Some(worker) = self.insights.workers.iter_mut().find(|w| {
                    matches!(
                        &w.meta.kind,
                        SlowInsightMetaKind::TranslateThought { cache_key: key, .. } if key == &cache_key
                    ) && w.meta.session_id == session_id
                        && w.session_gen == expected_gen
                        && !w.cancel.load(Ordering::Acquire)
                }) {
                    worker.waiters.push(Waiter {
                        id,
                        token,
                        requested_handle,
                        resolved_handle: handle,
                        row_binding,
                        auto,
                        detached: false,
                    });
                    true
                } else {
                    self.insights.deferred = Some((id, Err("request_failed")));
                    false
                }
            }
            Ok(PreparedSlowInsight::Run { meta, work }) => {
                if self.insights.workers.len() >= MAX_IN_FLIGHT_WORKERS {
                    self.insights.deferred = Some((id, Err("session_busy")));
                    return false;
                }
                let auto = matches!(
                    meta.kind,
                    SlowInsightMetaKind::TranslateThought { auto: true, .. }
                );
                let waiter = Waiter {
                    id,
                    token,
                    requested_handle: meta.requested_handle.clone(),
                    resolved_handle: meta.handle.clone(),
                    row_binding,
                    auto,
                    detached: false,
                };
                match self.spawn_insight_worker(meta, waiter, move |cancel| work.run(cancel)) {
                    Ok(()) => true,
                    Err(reason) => {
                        self.insights.deferred = Some((id, Err(reason)));
                        false
                    }
                }
            }
            Err(reason) => {
                self.insights.deferred = Some((id, Err(reason)));
                false
            }
        }
    }

    pub(super) fn poll_insights(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.insights.workers.is_empty() {
            return Ok(());
        }
        let mut ready = Vec::new();
        let mut still_running = Vec::with_capacity(self.insights.workers.len());
        for worker in std::mem::take(&mut self.insights.workers) {
            match worker.receiver.try_recv() {
                Ok(output) => ready.push((worker, Ok(output))),
                Err(mpsc::TryRecvError::Disconnected) => {
                    ready.push((worker, Err("request_failed")))
                }
                Err(mpsc::TryRecvError::Empty) => still_running.push(worker),
            }
        }
        self.insights.workers = still_running;

        let now = now_ms();
        for (worker, received) in ready {
            let joined = worker.join.join().is_ok();
            let output = if joined {
                received
            } else {
                Err("request_failed")
            };
            let current_gen = self.insights.session_generation(&worker.meta.session_id);
            let catalog_status = if current_gen == worker.session_gen {
                InsightsState::verify_session_catalog(
                    path,
                    &worker.meta.session_id,
                    worker.meta.had_catalog_record,
                )
            } else {
                Err("conflict")
            };

            let waiter_checks: Vec<Result<(), &'static str>> = worker
                .waiters
                .iter()
                .map(|waiter| {
                    verify_waiter(
                        resume,
                        waiter,
                        &worker.meta.session_id,
                        worker.session_gen,
                        current_gen,
                        catalog_status,
                    )
                })
                .collect();

            let any_valid = waiter_checks.iter().any(Result::is_ok);
            let any_valid_auto = worker
                .waiters
                .iter()
                .zip(waiter_checks.iter())
                .any(|(w, check)| check.is_ok() && w.auto);

            match &worker.meta.kind {
                SlowInsightMetaKind::OutlineTitles { pos_anchors } => {
                    if any_valid {
                        let titles_res = match output {
                            Ok(SlowInsightOutput::OutlineTitles(res)) => res,
                            _ => Err("request_failed"),
                        };
                        let reply = self.insights.core.commit_outline_titles(
                            path,
                            &worker.meta.session_id,
                            &worker.meta.handle,
                            pos_anchors,
                            titles_res,
                            now,
                        );
                        for (waiter, check) in worker.waiters.into_iter().zip(waiter_checks) {
                            let res = match check {
                                Ok(()) => Ok(reply.clone()),
                                Err(err) => Err(err),
                            };
                            emit_insight_reply(responses, waiter.id, waiter.token, res)?;
                        }
                    } else {
                        for (waiter, check) in worker.waiters.into_iter().zip(waiter_checks) {
                            let err = check.err().unwrap_or("conflict");
                            emit_insight_reply(responses, waiter.id, waiter.token, Err(err))?;
                        }
                    }
                }
                SlowInsightMetaKind::TranslateThought {
                    cache_key,
                    entry_id,
                    anchor,
                    language,
                    ..
                } => {
                    if any_valid {
                        let translate_res = match output {
                            Ok(SlowInsightOutput::TranslateThought(res)) => res,
                            _ => Err("request_failed"),
                        };
                        let committed = self.insights.core.commit_translate_thought(
                            cache_key,
                            any_valid_auto,
                            translate_res,
                        );
                        for (waiter, check) in worker.waiters.into_iter().zip(waiter_checks) {
                            let res = match (check, &committed) {
                                (Err(err), _) => Err(err),
                                (Ok(()), Ok(outcome)) => {
                                    Ok(InsightsState::format_translate_thought_reply(
                                        &waiter.resolved_handle,
                                        entry_id,
                                        anchor,
                                        language,
                                        outcome,
                                        false,
                                    ))
                                }
                                (Ok(()), Err(err)) => Err(*err),
                            };
                            emit_insight_reply(responses, waiter.id, waiter.token, res)?;
                        }
                    } else {
                        for (waiter, check) in worker.waiters.into_iter().zip(waiter_checks) {
                            let err = check.err().unwrap_or("conflict");
                            emit_insight_reply(responses, waiter.id, waiter.token, Err(err))?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn insights_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        _responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if let Some((deferred_id, outcome)) = self.insights.deferred.take()
            && deferred_id == id
        {
            return outcome;
        }
        let registered = self.registered_agents();
        let locale = self.locale();
        let bound_session = open_row_session(resume, id);
        let archived_lookup = |handle: &str| resume.archives.archived_session(handle);
        let turns = &self.turns;
        let is_live_session = |session_id: &str| turns.owns(session_id);

        let ctx = InsightsContext {
            profile: path,
            raw_settings: &self.raw,
            registered_settings: &registered,
            locale,
            row_id: id,
            bound_session,
            active_sessions: &resume.sessions,
            archived_lookup: &archived_lookup,
            is_live_session: &is_live_session,
            now_ms: now_ms(),
        };
        self.insights.core.handle(&ctx, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_local(profile: &Path) -> (Local, Resume, Workspace, Sender<Event>, Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let terminals = Workspace::terminals(&tx);
        let workspace = Workspace::new(&tx, terminals);
        let local = Local::load(Target::Live { zh: false }, profile).unwrap();
        let resume = Resume::new(None);
        (local, resume, workspace, tx, rx)
    }

    #[test]
    fn broker_insights_rejects_unstarted_and_unknown_handles() {
        let dir = tempfile::tempdir().unwrap();
        let (mut local, mut resume, mut workspace, tx, _rx) = test_local(dir.path());

        assert_eq!(
            local.insights_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "outline" }),
                &mut workspace,
                &tx,
            ),
            Err("session_not_started")
        );
        assert_eq!(
            local.insights_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "outline", "handle": "missing-handle" }),
                &mut workspace,
                &tx,
            ),
            Err("not_found")
        );
        assert_eq!(
            local.insights_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "unknownAction" }),
                &mut workspace,
                &tx,
            ),
            Err("invalid_request")
        );
    }

    #[test]
    fn broker_insights_handles_bound_session_and_stale_notifications() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(
            state_dir.join("sessions.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "sessions": [{
                    "id": "s-live",
                    "agentId": "codex",
                    "acpSessionId": "01960000-0000-7000-8000-000000000099",
                    "projectPath": dir.path().to_string_lossy(),
                    "origin": "user"
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let (mut local, mut resume, mut workspace, tx, rx) = test_local(dir.path());
        resume
            .sessions
            .push(("s-live".to_owned(), "h-live".to_owned()));
        resume
            .rows
            .insert("0".to_owned(), json!({ "op": "open", "session": "s-live" }));

        let out = local
            .insights_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "outputs" }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(out["action"], "outputs");
        assert_eq!(out["handle"], "h-live");
        assert_eq!(out["outputs"]["artifacts"], json!([]));

        let est = local
            .insights_service(
                dir.path(),
                &mut resume,
                0,
                &json!({ "action": "contextEstimates" }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(est["action"], "contextEstimates");
        assert_eq!(est["estimates"], Value::Null);

        let stale_payload = local
            .insights
            .core
            .mark_stale("s-live", true, false)
            .unwrap();
        assert_eq!(stale_payload["event"], "stale");
        assert_eq!(stale_payload["handle"], "h-live");
        assert_eq!(
            stale_payload["kinds"],
            json!(["outputs", "entries", "outline"])
        );

        local
            .insights
            .notify_stale("s-live", true, false, &tx)
            .unwrap();
        let frame = rx.try_recv().unwrap().unwrap();
        assert!(matches!(frame.update, Update::Service(_)));

        local.insights.clear_session("s-live", &tx).unwrap();
        let cleared_frame = rx.try_recv().unwrap().unwrap();
        assert!(matches!(cleared_frame.update, Update::Service(_)));
    }

    struct WorkerFixture {
        _parent: tempfile::TempDir,
        path: PathBuf,
        session_id: String,
        handle: String,
        local: Local,
        resume: Resume,
        workspace: Workspace,
        tx: Sender<Event>,
        rx: Receiver<Event>,
    }

    impl WorkerFixture {
        fn new() -> Self {
            let parent = tempfile::tempdir().unwrap();
            let repo = parent.path().join("repo");
            integration::fixture(parent.path(), &repo);
            let path = resolve_profile(Some(parent.path()), false).unwrap();
            let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
            let catalog = catalog::catalog(&path).unwrap();
            let mut resume = Resume::new(Some(&catalog));
            let (tx, rx) = async_channel::unbounded();
            let mut workspace = Workspace::new(&tx, Workspace::terminals(&tx));
            workspace.directory = Directory::from_catalog(&catalog, &resume);

            let created = resume
                .archives
                .sessions_with_state(
                    &path,
                    &json!({
                        "action": "createLocal",
                        "agentId": "codex",
                        "options": {},
                        "projectPath": repo,
                    }),
                    &resume.projects,
                    &resume.sessions,
                    Some(&mut local.prepared),
                    now_ms() as u64,
                )
                .unwrap();
            resume.update_directory("sessions", &created).unwrap();
            let session_id = created["session"]["id"].as_str().unwrap().to_owned();
            let handle = created["session"]["handle"].as_str().unwrap().to_owned();

            let mut writer =
                kettu_host_core::desktop::management::turn::Writer::open(&path, &session_id)
                    .unwrap();
            writer
                .start("Inspect nonblocking insight worker", 1_000)
                .unwrap();
            writer
                .apply(
                    &kettu_host_core::desktop::runtime::Event::Reasoning(
                        "Checking worker lifecycle carefully".into(),
                    ),
                    1_100,
                )
                .unwrap();
            writer
                .finish(
                    Ok(kettu_host_core::desktop::runtime::Outcome::Completed),
                    1_200,
                )
                .unwrap();

            Self {
                _parent: parent,
                path,
                session_id,
                handle,
                local,
                resume,
                workspace,
                tx,
                rx,
            }
        }

        fn mark_archived_on_disk(&self) {
            let sessions_path = self.path.join("state").join("sessions.json");
            let mut raw: Value =
                serde_json::from_slice(&std::fs::read(&sessions_path).unwrap()).unwrap();
            if let Some(arr) = raw.get_mut("sessions").and_then(Value::as_array_mut) {
                for item in arr {
                    if item["id"] == self.session_id {
                        item["archivedAt"] = json!(1_700_000_000_000u64);
                    }
                }
            }
            std::fs::write(&sessions_path, serde_json::to_vec(&raw).unwrap()).unwrap();
        }
    }

    fn recv_service_reply(rx: &Receiver<Event>) -> (u32, Result<Value, String>) {
        let frame = rx.try_recv().unwrap().unwrap();
        match frame.update {
            Update::Service(service_frame) => service_frame.service_reply(),
            _ => panic!("expected Update::Service frame"),
        }
    }

    #[test]
    fn start_insight_dispatches_only_slow_actions_and_enforces_scope() {
        let mut fx = WorkerFixture::new();
        fx.resume.rows.insert(
            "0".to_owned(),
            json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id }),
        );

        // Fast actions are never dispatched to workers.
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            1,
            &json!({ "action": "outline" })
        ));
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            2,
            &json!({ "action": "outputs" })
        ));
        assert!(!fx.local.insights.busy());

        // Unknown handle on slow action fails synchronously via deferred error.
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            3,
            &json!({ "action": "outlineTitles", "handle": "h-missing" })
        ));
        assert_eq!(
            fx.local.insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({ "action": "outlineTitles", "handle": "h-missing" }),
                &mut fx.workspace,
                &fx.tx,
            ),
            Err("not_found")
        );
        assert!(!fx.local.insights.busy());
    }

    #[test]
    fn nonblocking_outline_titles_wakes_broker_and_persists_when_valid() {
        let mut fx = WorkerFixture::new();
        let binding = json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id });
        fx.resume.rows.insert("0".to_owned(), binding.clone());

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut pos_anchors = HashMap::new();
        pos_anchors.insert(0, "a".repeat(64));
        fx.local
            .spawn_insight_worker(
                SlowInsightMeta {
                    session_id: fx.session_id.clone(),
                    handle: fx.handle.clone(),
                    requested_handle: None,
                    had_catalog_record: true,
                    kind: SlowInsightMetaKind::OutlineTitles { pos_anchors },
                },
                Waiter {
                    id: 0,
                    token: 11,
                    requested_handle: None,
                    resolved_handle: fx.handle.clone(),
                    row_binding: Some(binding),
                    auto: false,
                    detached: false,
                },
                move |_| {
                    let _ = release_rx.recv();
                    SlowInsightOutput::OutlineTitles(Ok(vec![(
                        0,
                        "Worker outline title".to_owned(),
                    )]))
                },
            )
            .unwrap();

        assert!(fx.local.insights.busy());

        // Duplicate outlineTitles while titling returns immediate empty titles (TS contract).
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            12,
            &json!({ "action": "outlineTitles" })
        ));
        let dup = fx
            .local
            .insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({ "action": "outlineTitles" }),
                &mut fx.workspace,
                &fx.tx,
            )
            .unwrap();
        assert_eq!(dup["titles"], json!([]));

        // Poll before worker finishes emits nothing and stays busy.
        fx.local
            .poll_insights(&fx.path, &fx.resume, &fx.tx)
            .unwrap();
        assert!(fx.rx.try_recv().is_err());
        assert!(fx.local.insights.busy());

        // Unblock worker -> broker receives Next::Tick -> poll_insights delivers & persists.
        release_tx.send(()).unwrap();
        assert!(matches!(
            fx.local.turns.pending.recv_blocking(),
            Ok(Next::Tick)
        ));
        fx.local
            .poll_insights(&fx.path, &fx.resume, &fx.tx)
            .unwrap();
        assert!(!fx.local.insights.busy());

        let (token, reply) = recv_service_reply(&fx.rx);
        assert_eq!(token, 11);
        let reply = reply.unwrap();
        assert_eq!(reply["action"], "outlineTitles");
        assert_eq!(reply["handle"], fx.handle);
        assert_eq!(reply["titles"][0]["title"], "Worker outline title");

        // Verify title was persisted to threads.db.
        let outline = fx
            .local
            .insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({ "action": "outline" }),
                &mut fx.workspace,
                &fx.tx,
            )
            .unwrap();
        assert_eq!(outline["entries"][0]["title"], "Worker outline title");
    }

    #[test]
    fn outline_titles_rejects_stale_result_after_detach_rebind_or_revoke() {
        for mode in ["detach", "rebind", "epoch", "revoke", "archive"] {
            let mut fx = WorkerFixture::new();
            let binding = json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id });
            fx.resume.rows.insert("0".to_owned(), binding.clone());

            let (release_tx, release_rx) = mpsc::channel::<()>();
            let req_handle = (mode == "archive").then(|| fx.handle.clone());
            fx.local
                .spawn_insight_worker(
                    SlowInsightMeta {
                        session_id: fx.session_id.clone(),
                        handle: fx.handle.clone(),
                        requested_handle: req_handle.clone(),
                        had_catalog_record: true,
                        kind: SlowInsightMetaKind::OutlineTitles {
                            pos_anchors: HashMap::new(),
                        },
                    },
                    Waiter {
                        id: 0,
                        token: 21,
                        requested_handle: req_handle,
                        resolved_handle: fx.handle.clone(),
                        row_binding: Some(binding.clone()),
                        auto: false,
                        detached: false,
                    },
                    move |_| {
                        let _ = release_rx.recv();
                        SlowInsightOutput::OutlineTitles(Ok(vec![(0, "Stale title".to_owned())]))
                    },
                )
                .unwrap();

            match mode {
                "detach" => {
                    fx.resume.rows.remove("0");
                }
                "rebind" => {
                    fx.resume.rows.insert(
                        "0".to_owned(),
                        json!({ "op": "open", "id": 0, "epoch": 2, "session": "s-other" }),
                    );
                }
                "epoch" => {
                    fx.resume.rows.insert(
                        "0".to_owned(),
                        json!({ "op": "open", "id": 0, "epoch": 2, "session": fx.session_id }),
                    );
                }
                "revoke" => {
                    fx.local
                        .insights
                        .clear_session(&fx.session_id, &fx.tx)
                        .unwrap();
                    fx.resume.sessions.retain(|(id, _)| id != &fx.session_id);
                }
                "archive" => {
                    fx.mark_archived_on_disk();
                }
                _ => unreachable!(),
            }

            release_tx.send(()).unwrap();
            assert!(matches!(
                fx.local.turns.pending.recv_blocking(),
                Ok(Next::Tick)
            ));
            fx.local
                .poll_insights(&fx.path, &fx.resume, &fx.tx)
                .unwrap();
            assert!(!fx.local.insights.busy());

            let (token, reply) = recv_service_reply(&fx.rx);
            assert_eq!(token, 21);
            let expected_err = if mode == "archive" {
                "session_closed"
            } else {
                "conflict"
            };
            assert_eq!(reply, Err(expected_err.to_owned()), "mode={mode}");

            // Stale title must NOT have been persisted to threads.db.
            fx.resume.rows.insert("0".to_owned(), binding);
            if !fx
                .resume
                .sessions
                .iter()
                .any(|(id, _)| id == &fx.session_id)
            {
                fx.resume
                    .sessions
                    .push((fx.session_id.clone(), fx.handle.clone()));
            }
            let outline = fx
                .local
                .insights_service(
                    &fx.path,
                    &mut fx.resume,
                    0,
                    &json!({ "action": "outline" }),
                    &mut fx.workspace,
                    &fx.tx,
                )
                .unwrap();
            assert_eq!(outline["entries"][0]["title"], Value::Null, "mode={mode}");
        }
    }

    #[test]
    fn translate_thought_joins_in_flight_worker_and_isolates_detached_waiter() {
        let mut fx = WorkerFixture::new();
        let row0 = json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id });
        let row1 = json!({ "op": "open", "id": 1, "epoch": 1, "session": fx.session_id });
        fx.resume.rows.insert("0".to_owned(), row0.clone());
        fx.resume.rows.insert("1".to_owned(), row1);

        let text = "Checking worker lifecycle carefully";
        let cache_key = format!("{}\0th-1\0zh-CN\0{text}", fx.session_id);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        fx.local
            .spawn_insight_worker(
                SlowInsightMeta {
                    session_id: fx.session_id.clone(),
                    handle: fx.handle.clone(),
                    requested_handle: None,
                    had_catalog_record: true,
                    kind: SlowInsightMetaKind::TranslateThought {
                        cache_key,
                        entry_id: "th-1".to_owned(),
                        anchor: "b".repeat(64),
                        language: "zh-CN".to_owned(),
                        auto: true,
                    },
                },
                Waiter {
                    id: 0,
                    token: 31,
                    requested_handle: None,
                    resolved_handle: fx.handle.clone(),
                    row_binding: Some(row0),
                    auto: true,
                    detached: false,
                },
                move |_| {
                    let _ = release_rx.recv();
                    SlowInsightOutput::TranslateThought(Ok(
                        kettu_host_core::desktop::insights::ThoughtTranslationOutcome {
                            translation: "仔细检查工作线程生命周期".to_owned(),
                            agent: "Codex".to_owned(),
                            model: Some("gpt-5-mini".to_owned()),
                            fallback_from: None,
                        },
                    ))
                },
            )
            .unwrap();

        // Second identical request on row 1 joins the same in-flight worker.
        assert!(fx.local.start_insight(
            &fx.path,
            &fx.resume,
            1,
            32,
            &json!({
                "action": "translateThought",
                "entryId": "th-1",
                "text": text,
                "language": "zh-CN"
            })
        ));
        assert_eq!(fx.local.insights.workers.len(), 1);

        // Detach row 0 while row 1 stays bound.
        fx.resume.rows.remove("0");
        fx.local.insights.detach_row(0);

        release_tx.send(()).unwrap();
        assert!(matches!(
            fx.local.turns.pending.recv_blocking(),
            Ok(Next::Tick)
        ));
        fx.local
            .poll_insights(&fx.path, &fx.resume, &fx.tx)
            .unwrap();
        assert!(!fx.local.insights.busy());

        let first = recv_service_reply(&fx.rx);
        let second = recv_service_reply(&fx.rx);
        assert_eq!(first, (31, Err("conflict".to_owned())));
        assert_eq!(second.0, 32);
        let reply = second.1.unwrap();
        assert_eq!(reply["action"], "translateThought");
        assert_eq!(reply["cached"], false);
        assert_eq!(reply["translation"], "仔细检查工作线程生命周期");

        // Subsequent identical request hits thought_cache synchronously with cached=true.
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            1,
            33,
            &json!({
                "action": "translateThought",
                "entryId": "th-1",
                "text": text,
                "language": "zh-CN"
            })
        ));
        let cached = fx
            .local
            .insights_service(
                &fx.path,
                &mut fx.resume,
                1,
                &json!({
                    "action": "translateThought",
                    "entryId": "th-1",
                    "text": text,
                    "language": "zh-CN"
                }),
                &mut fx.workspace,
                &fx.tx,
            )
            .unwrap();
        assert_eq!(cached["cached"], true);
        assert_eq!(cached["translation"], "仔细检查工作线程生命周期");
    }

    #[test]
    fn translate_thought_drops_stale_result_and_skips_cache_after_revoke() {
        let mut fx = WorkerFixture::new();
        let row0 = json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id });
        fx.resume.rows.insert("0".to_owned(), row0.clone());

        let text = "Should not be cached after revoke";
        let cache_key = format!("{}\0th-2\0zh-CN\0{text}", fx.session_id);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        fx.local
            .spawn_insight_worker(
                SlowInsightMeta {
                    session_id: fx.session_id.clone(),
                    handle: fx.handle.clone(),
                    requested_handle: Some(fx.handle.clone()),
                    had_catalog_record: true,
                    kind: SlowInsightMetaKind::TranslateThought {
                        cache_key,
                        entry_id: "th-2".to_owned(),
                        anchor: "c".repeat(64),
                        language: "zh-CN".to_owned(),
                        auto: false,
                    },
                },
                Waiter {
                    id: 0,
                    token: 41,
                    requested_handle: Some(fx.handle.clone()),
                    resolved_handle: fx.handle.clone(),
                    row_binding: Some(row0),
                    auto: false,
                    detached: false,
                },
                move |_| {
                    let _ = release_rx.recv();
                    SlowInsightOutput::TranslateThought(Ok(
                        kettu_host_core::desktop::insights::ThoughtTranslationOutcome {
                            translation: "不应缓存".to_owned(),
                            agent: "Codex".to_owned(),
                            model: None,
                            fallback_from: None,
                        },
                    ))
                },
            )
            .unwrap();

        // Revoke handle before completion.
        fx.resume.sessions.retain(|(id, _)| id != &fx.session_id);
        release_tx.send(()).unwrap();
        assert!(matches!(
            fx.local.turns.pending.recv_blocking(),
            Ok(Next::Tick)
        ));
        fx.local
            .poll_insights(&fx.path, &fx.resume, &fx.tx)
            .unwrap();
        assert!(!fx.local.insights.busy());
        assert_eq!(recv_service_reply(&fx.rx), (41, Err("conflict".to_owned())));

        // Verify the dropped translation was NOT inserted into thought_cache.
        fx.resume
            .sessions
            .push((fx.session_id.clone(), fx.handle.clone()));
        let registered = fx.local.registered_agents();
        let archived_lookup = |h: &str| fx.resume.archives.archived_session(h);
        let is_live = |_: &str| false;
        let ctx = InsightsContext {
            profile: &fx.path,
            raw_settings: &fx.local.raw,
            registered_settings: &registered,
            locale: "en",
            row_id: 0,
            bound_session: Some(&fx.session_id),
            active_sessions: &fx.resume.sessions,
            archived_lookup: &archived_lookup,
            is_live_session: &is_live,
            now_ms: now_ms(),
        };
        let check = fx.local.insights.core.prepare_slow(
            &ctx,
            &json!({
                "action": "translateThought",
                "handle": fx.handle,
                "entryId": "th-2",
                "text": text,
                "language": "zh-CN"
            }),
            &|_| false,
            &|_| false,
        );
        assert!(!matches!(check, Ok(PreparedSlowInsight::Immediate(_))));
    }

    #[test]
    fn broker_insights_surfaces_explicit_domain_errors_without_fallback_sentinel() {
        let mut fx = WorkerFixture::new();
        fx.resume.rows.insert(
            "0".to_owned(),
            json!({ "op": "open", "id": 0, "epoch": 1, "session": fx.session_id }),
        );
        // Disable default harnesses so no local agent can run regardless of host PATH.
        fx.local.raw["disabledAgents"] = json!(["codex", "antigravity"]);

        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            51,
            &json!({
                "action": "translateThought",
                "entryId": "th-1",
                "text": "Checking worker lifecycle carefully",
                "language": "zh-CN"
            })
        ));
        assert_eq!(
            fx.local.insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({
                    "action": "translateThought",
                    "entryId": "th-1",
                    "text": "Checking worker lifecycle carefully",
                    "language": "zh-CN"
                }),
                &mut fx.workspace,
                &fx.tx,
            ),
            Err("agent_unavailable")
        );

        // Outline titles with no available agent returns immediate empty titles with cooldown.
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            52,
            &json!({ "action": "outlineTitles" })
        ));
        let titles = fx
            .local
            .insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({ "action": "outlineTitles" }),
                &mut fx.workspace,
                &fx.tx,
            )
            .unwrap();
        assert_eq!(titles["action"], "outlineTitles");
        assert_eq!(titles["titles"], json!([]));

        // Explicit domain errors propagate verbatim through emit_insight_reply.
        for (token, code) in [
            (53u32, "agent_unavailable"),
            (54u32, "auth_required"),
            (55u32, "request_failed"),
        ] {
            emit_insight_reply(&fx.tx, 0, token, Err(code)).unwrap();
            assert_eq!(recv_service_reply(&fx.rx), (token, Err(code.to_owned())));
        }

        // Corrupt provider assignment store fails closed with request_failed.
        std::fs::write(
            fx.path.join("state").join("agent-providers.json"),
            b"{corrupt",
        )
        .unwrap();
        assert!(!fx.local.start_insight(
            &fx.path,
            &fx.resume,
            0,
            56,
            &json!({
                "action": "translateThought",
                "entryId": "th-1",
                "text": "Checking worker lifecycle carefully",
                "language": "zh-CN"
            })
        ));
        assert_eq!(
            fx.local.insights_service(
                &fx.path,
                &mut fx.resume,
                0,
                &json!({
                    "action": "translateThought",
                    "entryId": "th-1",
                    "text": "Checking worker lifecycle carefully",
                    "language": "zh-CN"
                }),
                &mut fx.workspace,
                &fx.tx,
            ),
            Err("request_failed")
        );
    }
}
