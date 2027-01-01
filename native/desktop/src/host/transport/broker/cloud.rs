//! Single-flight account work. Only the broker commits settings and publishes
//! revisions. A worker performs bounded HTTPS off the broker and UI threads.
use super::*;
use account::cloud::{self, Completed, Session, SignIn, Task};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const GATHER: i64 = 3_000;
const SETTLE: i64 = 30_000;
const PULL: i64 = 30 * 60_000;
const RETRY: [i64; 5] = [60_000, 120_000, 300_000, 600_000, PULL];

#[derive(Default)]
struct Schedule {
    enabled: bool,
    blocked: bool,
    failures: usize,
    pull: Option<i64>,
    changed: Option<i64>,
    revision: Option<u64>,
}

impl Schedule {
    fn update(&mut self, now: i64, revision: Option<u64>) {
        if self.enabled && !self.blocked && self.revision != revision {
            self.changed = Some(now + SETTLE);
        }
        self.revision = revision;
    }

    fn next(&self) -> Option<i64> {
        if !self.enabled || self.blocked {
            return None;
        }
        if self.failures > 0 {
            return self.pull;
        }
        self.pull.into_iter().chain(self.changed).min()
    }

    fn ended(&mut self, now: i64, retry: bool, blocked: bool) {
        self.blocked = blocked;
        if retry {
            self.pull = Some(now + RETRY[self.failures.min(RETRY.len() - 1)]);
            self.failures = self.failures.saturating_add(1);
        } else {
            self.failures = 0;
            self.pull = Some(now + PULL);
        }
    }

    fn failed(&mut self, now: i64, reason: &'static str) {
        let retry = matches!(
            reason,
            "request_failed" | "network" | "conflict" | "session_busy"
        );
        self.ended(now, retry, !retry);
    }
}

fn report_sync_failure(
    path: &Path,
    raw: &Value,
    reason: &'static str,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    eprintln!("Automatic account sync unavailable ({reason})");
    if let Ok(snapshot) = cloud::failure_snapshot(path, raw, reason) {
        services::notify(responses, "account", vec![snapshot])?;
    }
    Ok(())
}

struct Running {
    cancel: Arc<AtomicBool>,
    receive: mpsc::Receiver<(Session, Completed)>,
    join: std::thread::JoinHandle<()>,
    request: Option<(usize, u32)>,
    sync: bool,
}

struct SignInRunning {
    cancel: Arc<AtomicBool>,
    init: mpsc::Receiver<ResultOf<Value>>,
    done: mpsc::Receiver<ResultOf<Value>>,
    join: std::thread::JoinHandle<()>,
    request: Option<(usize, u32)>,
}

#[derive(Default)]
pub(super) struct Cloud {
    pub(super) signing_out: bool,
    schedule: Option<Schedule>,
    running: Option<Running>,
    sign_in: Option<SignInRunning>,
    session: Session,
    error: Option<&'static str>,
}

impl Cloud {
    pub(super) fn settings_changed(&mut self, before: &Value, after: &Value) {
        if before["cloud"] != after["cloud"]
            && let Some(sign_in) = &self.sign_in
        {
            sign_in.cancel.store(true, Ordering::Release);
        }
        if [
            "cloud",
            "onboarding",
            "remote",
            "hosting",
            "networkProxy",
            "proxy",
        ]
        .iter()
        .any(|key| before[*key] != after[*key])
        {
            // Keep the old worker in the single-flight slot until its reply
            // has drained. A revoked grant cannot commit into a new schedule.
            if let Some(worker) = &self.running {
                worker.cancel.store(true, Ordering::Release);
            }
            self.schedule = None;
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some() || self.sign_in.is_some()
    }

    pub(super) fn deadline(&self) -> Option<i64> {
        if self.busy() {
            None
        } else {
            self.schedule.as_ref()?.next()
        }
    }

    pub(super) fn close(&mut self) -> ResultOf<()> {
        if let Some(sign_in) = self.sign_in.take() {
            sign_in.cancel.store(true, Ordering::Release);
            sign_in.join.join().map_err(|_| "request_failed")?;
        }
        if let Some(worker) = self.running.take() {
            worker.cancel.store(true, Ordering::Release);
            worker.join.join().map_err(|_| "request_failed")?;
        }
        self.schedule = None;
        self.session = Session::default();
        Ok(())
    }

    pub(super) fn service(&mut self, path: &Path, raw: &Value, data: &Value) -> ResultOf<Value> {
        if let Some(reason) = self.error.take() {
            return Err(reason);
        }
        let action = data["action"].as_str();
        if action == Some("cancel")
            && let Some(sign_in) = &self.sign_in
        {
            sign_in.cancel.store(true, Ordering::Release);
            SignIn::cancel(path);
        }
        if action == Some("sign-out")
            && let Some(sign_in) = &self.sign_in
        {
            sign_in.cancel.store(true, Ordering::Release);
            return cloud::service(path, raw, data);
        }
        if self.busy() && !matches!(action, Some("status" | "profile" | "syncStatus" | "cancel")) {
            return Err("session_busy");
        }
        cloud::service(path, raw, data)
    }

    fn start_sign_in(
        &mut self,
        sign_in: SignIn,
        request: (usize, u32),
        wake: Sender<Next>,
    ) -> ResultOf<()> {
        let (init_tx, init) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let join = std::thread::Builder::new()
            .name("desktop-account-signin".into())
            .spawn(move || {
                let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sign_in.open_browser()
                }));
                let ok = match opened {
                    Ok(Ok(snap)) => {
                        let _ = init_tx.send(Ok(snap));
                        true
                    }
                    Ok(Err(err)) => {
                        let _ = init_tx.send(Err(err));
                        false
                    }
                    Err(_) => {
                        drop(init_tx);
                        false
                    }
                };
                let _ = wake.try_send(Next::Tick);
                if ok {
                    let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        sign_in.wait_and_finish(cancelled)
                    }));
                    match finished {
                        Ok(result) => {
                            let _ = done_tx.send(result);
                        }
                        Err(_) => drop(done_tx),
                    }
                    let _ = wake.try_send(Next::Tick);
                } else {
                    drop(done_tx);
                }
            })
            .map_err(|_| "request_failed")?;
        self.sign_in = Some(SignInRunning {
            cancel,
            init,
            done,
            join,
            request: Some(request),
        });
        Ok(())
    }

    fn start(
        &mut self,
        task: Task,
        request: Option<(usize, u32)>,
        sync: bool,
        wake: Sender<Next>,
    ) -> ResultOf<()> {
        let (done, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let mut session = std::mem::take(&mut self.session);
        let join = std::thread::Builder::new()
            .name("desktop-account".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    task.run(&mut session, cancelled)
                }));
                match result {
                    Ok(result) => {
                        let _ = done.send((session, result));
                    }
                    Err(_) => drop(done),
                }
                let _ = wake.try_send(Next::Tick);
            })
            .map_err(|_| "request_failed")?;
        self.running = Some(Running {
            cancel,
            receive,
            join,
            request,
            sync,
        });
        if sync && let Some(schedule) = self.schedule.as_mut() {
            schedule.changed = None;
        }
        Ok(())
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl Local {
    fn cloud_locale_zh(&self) -> bool {
        match self.settings["general"]["language"].as_str() {
            Some("zh-CN") => true,
            Some("en") => false,
            _ => self.launch_zh.unwrap_or(self.system_zh),
        }
    }

    pub(super) fn start_cloud_request(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        let Some(action) = data["action"].as_str() else {
            return false;
        };
        if action == "sign-in" {
            if self.cloud.busy() {
                return false;
            }
            let result =
                SignIn::prepare(path, &self.raw, self.cloud_locale_zh()).and_then(|sign_in| {
                    self.cloud
                        .start_sign_in(sign_in, (id, token), self.turns.wake.clone())
                });
            return match result {
                Ok(()) => true,
                Err(reason) => {
                    self.cloud.error = Some(reason);
                    false
                }
            };
        }
        if action == "sign-out" && self.cloud.sign_in.is_some() {
            return false;
        }
        if !matches!(
            action,
            "sign-out"
                | "manage"
                | "devices"
                | "points"
                | "refresh"
                | "syncNow"
                | "syncConfigure"
                | "syncCreate"
                | "syncEnableFresh"
                | "syncRestore"
                | "syncCopy"
                | "syncRollback"
                | "syncResetReview"
                | "syncResetVault"
        ) || self.cloud.busy()
        {
            return false;
        }
        let zh = self.cloud_locale_zh();
        let is_sync = !matches!(
            action,
            "refresh" | "syncCopy" | "sign-out" | "manage" | "devices" | "points"
        );
        let result = Task::prepare_with_locale(path, &self.raw, &self.settings, Some(data), zh)
            .and_then(|task| {
                self.cloud
                    .start(task, Some((id, token)), is_sync, self.turns.wake.clone())
            });
        match result {
            Ok(()) => {
                if action == "sign-out" {
                    // Retire sockets before waiting for the remote revoke response.
                    self.cloud.signing_out = true;
                    self.refresh_relays(path);
                }
                true
            }
            Err(reason) => {
                self.cloud.error = Some(reason);
                false
            }
        }
    }

    pub(super) fn poll_cloud(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
        handoff: bool,
    ) -> ResultOf<bool> {
        let now = now_ms();
        let schedule = self.cloud.schedule.get_or_insert_with(|| Schedule {
            enabled: cloud::active(path, &self.raw),
            revision: self.settings["revision"].as_u64(),
            pull: Some(now + GATHER),
            ..Default::default()
        });
        schedule.update(now, self.settings["revision"].as_u64());
        if handoff {
            schedule.enabled = false;
        }
        let sign_in_done = if let Some(sign_in) = self.cloud.sign_in.as_mut() {
            if handoff {
                sign_in.cancel.store(true, Ordering::Release);
            }
            if let Some((id, token)) = sign_in.request {
                match sign_in.init.try_recv() {
                    Ok(init_result) => {
                        sign_in.request = None;
                        let frame =
                            crate::host::services::Frame::local(id, "account", token, || {
                                init_result
                            })
                            .ok_or("request_failed")?;
                        emit(
                            responses,
                            Response {
                                v: VERSION,
                                update: Update::Service(frame),
                            },
                        )?;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        sign_in.request = None;
                        let frame =
                            crate::host::services::Frame::local(id, "account", token, || {
                                Err("request_failed")
                            })
                            .ok_or("request_failed")?;
                        emit(
                            responses,
                            Response {
                                v: VERSION,
                                update: Update::Service(frame),
                            },
                        )?;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            let cancelled = sign_in.cancel.load(Ordering::Acquire);
            match sign_in.done.try_recv() {
                Ok(final_result) => Some((cancelled, Some(final_result))),
                Err(mpsc::TryRecvError::Disconnected) => Some((cancelled, None)),
                Err(mpsc::TryRecvError::Empty) => return Ok(true),
            }
        } else {
            None
        };
        if let Some((cancelled, final_result)) = sign_in_done {
            let finished = self.cloud.sign_in.take().ok_or("request_failed")?;
            let _ = finished.join.join();
            if !cancelled && !handoff {
                self.cloud.schedule = None;
                self.refresh_relays(path);
                self.publishing_account_changed(path, responses)?;
                if let Some(Ok(snapshot)) = final_result {
                    services::notify(responses, "account", vec![snapshot])?;
                }
            }
        }
        if let Some(worker) = &self.cloud.running {
            if handoff && worker.request.is_none() {
                worker.cancel.store(true, Ordering::Release);
            }
            let cancelled = worker.cancel.load(Ordering::Acquire);
            let mut result = match worker.receive.try_recv() {
                Ok(_) if cancelled => Err("operation_restricted"),
                Ok((session, completed)) => {
                    self.cloud.session = session;
                    completed.commit(
                        &mut self.raw,
                        &mut self.settings,
                        self.system_zh,
                        self.launch_zh,
                    )
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(true),
                Err(mpsc::TryRecvError::Disconnected) => Err("request_failed"),
            };
            let worker = self.cloud.running.take().ok_or("request_failed")?;
            if worker.join.join().is_err() {
                result = Err("request_failed");
            }
            self.cloud.signing_out = false;
            self.refresh_relays(path);
            let mut changed = false;
            let mut signed_out = false;
            if let Ok(outcome) = &result {
                signed_out = outcome.signed_out;
            }
            if worker.sync && !cancelled {
                match &result {
                    Ok(outcome) => {
                        changed = outcome.settings_changed;
                        if let Some(schedule) = self.cloud.schedule.as_mut() {
                            schedule.enabled = !handoff && cloud::active(path, &self.raw);
                            schedule.ended(now, outcome.retry, outcome.blocked);
                            if changed {
                                schedule.revision = self.settings["revision"].as_u64();
                                if outcome.response["rolledBack"] == true {
                                    schedule.changed = Some(now + SETTLE);
                                }
                            }
                        }
                    }
                    Err(reason) => {
                        if let Some(schedule) = self.cloud.schedule.as_mut() {
                            schedule.failed(now, reason);
                        }
                    }
                }
            }
            if signed_out {
                self.cloud.schedule = None;
            }
            if result.is_ok() && !cancelled {
                self.publishing_account_changed(path, responses)?;
            }
            if changed {
                self.reschedule(path);
                services::notify(
                    responses,
                    "settings",
                    vec![json!({
                        "event":"updated","revision":self.settings["revision"],"settings":self.settings
                    })],
                )?;
            }
            if let Some((id, token)) = worker.request {
                let frame = crate::host::services::Frame::local(id, "account", token, || {
                    result.map(|o| o.response)
                })
                .ok_or("request_failed")?;
                emit(
                    responses,
                    Response {
                        v: VERSION,
                        update: Update::Service(frame),
                    },
                )?;
            } else if !handoff && !cancelled {
                match result {
                    Ok(outcome) => services::notify(responses, "account", vec![outcome.response])?,
                    Err(reason) => report_sync_failure(path, &self.raw, reason, responses)?,
                }
            }
            return Ok(true);
        }
        if self
            .cloud
            .deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            let zh = self.cloud_locale_zh();
            let started = Task::prepare_with_locale(path, &self.raw, &self.settings, None, zh)
                .and_then(|task| self.cloud.start(task, None, true, self.turns.wake.clone()));
            if let Err(reason) = started {
                if let Some(schedule) = &mut self.cloud.schedule {
                    schedule.failed(now, reason);
                }
                report_sync_failure(path, &self.raw, reason, responses)?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revoked_grant_stays_cancelled_until_the_old_worker_drains() {
        let mut cloud = Cloud::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (_done, receive) = mpsc::channel();
        cloud.running = Some(Running {
            cancel: cancel.clone(),
            receive,
            join: std::thread::spawn(|| {}),
            request: None,
            sync: true,
        });
        cloud.schedule = Some(Schedule {
            enabled: true,
            pull: Some(1),
            ..Default::default()
        });
        let on = json!({"cloud":{"enabled":true}});
        let off = json!({"cloud":{"enabled":false}});
        cloud.settings_changed(
            &on,
            &json!({"cloud":{"enabled":true},"appearance":{"theme":"dark"}}),
        );
        assert!(!cancel.load(Ordering::Acquire));
        assert!(cloud.schedule.is_some());
        cloud.settings_changed(&on, &off);
        cloud.settings_changed(&off, &on);
        assert!(cancel.load(Ordering::Acquire));
        assert!(cloud.schedule.is_none());
        assert!(cloud.busy());
        assert_eq!(cloud.deadline(), None);
        cloud.close().unwrap();
        assert!(!cloud.busy());
    }

    #[test]
    fn background_startup_failures_leave_manual_account_requests_available() {
        let mut cloud = Cloud::default();
        cloud.schedule = Some(Schedule {
            enabled: true,
            ..Default::default()
        });
        cloud
            .schedule
            .as_mut()
            .unwrap()
            .failed(100, "request_failed");
        assert_eq!(cloud.deadline(), Some(60_100));
        cloud
            .schedule
            .as_mut()
            .unwrap()
            .failed(60_100, "operation_restricted");
        assert_eq!(cloud.deadline(), None);
        let profile = tempfile::tempdir().unwrap();
        let response = cloud
            .service(profile.path(), &json!({}), &json!({"action":"syncStatus"}))
            .unwrap();
        assert_eq!(response["state"], "signed-out");
    }

    #[test]
    fn cancelling_or_disabling_cloud_cancels_in_flight_sign_in() {
        let mut cloud = Cloud::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (_init_tx, init) = mpsc::channel();
        let (_done_tx, done) = mpsc::channel();
        cloud.sign_in = Some(SignInRunning {
            cancel: cancel.clone(),
            init,
            done,
            join: std::thread::spawn(|| {}),
            request: None,
        });
        assert!(cloud.busy());
        assert_eq!(cloud.deadline(), None);
        cloud.settings_changed(
            &json!({"cloud":{"enabled":true}}),
            &json!({"cloud":{"enabled":false}}),
        );
        assert!(cancel.load(Ordering::Acquire));
        cloud.close().unwrap();
        assert!(!cloud.busy());
    }

    #[test]
    fn coalesces_sync_changes_and_blocks_until_intervention() {
        let mut schedule = Schedule {
            enabled: true,
            pull: Some(GATHER),
            ..Default::default()
        };
        assert_eq!(schedule.next(), Some(GATHER));
        schedule.ended(5000, false, false);
        schedule.update(10000, Some(1));
        schedule.update(20000, Some(2));
        assert_eq!(schedule.next(), Some(50000));
        schedule.ended(50000, true, false);
        schedule.update(50001, Some(3));
        assert_eq!(schedule.next(), Some(110000));
        schedule.ended(110000, true, false);
        assert_eq!(schedule.next(), Some(230000));
        schedule.ended(230000, false, true);
        schedule.update(230001, Some(4));
        assert_eq!(schedule.next(), None);
    }
}
