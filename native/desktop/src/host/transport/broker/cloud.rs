//! Single-flight account work. Only the broker commits settings and publishes
//! revisions. A worker performs bounded HTTPS off the broker and UI threads.
use super::*;
use account::cloud::{self, Completed, Session, Task};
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
}

struct Running {
    cancel: Arc<AtomicBool>,
    receive: mpsc::Receiver<(Session, Completed)>,
    join: std::thread::JoinHandle<()>,
    request: Option<(usize, u32)>,
    sync: bool,
}

#[derive(Default)]
pub(super) struct Cloud {
    schedule: Option<Schedule>,
    running: Option<Running>,
    session: Session,
    error: Option<&'static str>,
}

impl Cloud {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn deadline(&self) -> Option<i64> {
        if self.busy() {
            None
        } else {
            self.schedule.as_ref()?.next()
        }
    }

    pub(super) fn close(&mut self) -> ResultOf<()> {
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
        if self.busy()
            && !matches!(
                data["action"].as_str(),
                Some("status" | "profile" | "syncStatus" | "cancel")
            )
        {
            return Err("session_busy");
        }
        cloud::service(path, raw, data)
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
    pub(super) fn start_cloud_request(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        if !matches!(data["action"].as_str(), Some("syncNow" | "refresh")) || self.cloud.busy() {
            return false;
        }
        let result = Task::prepare(path, &self.raw, &self.settings, Some(data)).and_then(|task| {
            self.cloud.start(
                task,
                Some((id, token)),
                data["action"] == "syncNow",
                self.turns.wake.clone(),
            )
        });
        match result {
            Ok(()) => true,
            Err("needs_host") => false,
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
        if let Some(worker) = &self.cloud.running {
            if handoff && worker.request.is_none() {
                worker.cancel.store(true, Ordering::Release);
            }
            let result = match worker.receive.try_recv() {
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
            worker.join.join().map_err(|_| "request_failed")?;
            let mut keep = true;
            let mut changed = false;
            if worker.sync {
                match &result {
                    Ok(outcome) => {
                        keep = !outcome.handoff;
                        changed = outcome.settings_changed;
                        schedule.ended(now, outcome.retry, outcome.blocked);
                        if changed {
                            schedule.revision = self.settings["revision"].as_u64();
                        }
                    }
                    Err(_) => keep = false,
                }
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
            } else if let Ok(outcome) = result
                && !handoff
            {
                services::notify(responses, "account", vec![outcome.response])?;
            }
            return Ok(keep);
        }
        if self
            .cloud
            .deadline()
            .is_some_and(|deadline| deadline <= now)
        {
            let Ok(task) = Task::prepare(path, &self.raw, &self.settings, None) else {
                return Ok(false);
            };
            if self
                .cloud
                .start(task, None, true, self.turns.wake.clone())
                .is_err()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
