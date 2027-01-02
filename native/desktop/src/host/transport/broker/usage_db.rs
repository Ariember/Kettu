//! Keep imports and committed turn records in order, independently of network quota probes.
use super::*;
use crate::host::services::Frame;

enum Job {
    Query {
        id: usize,
        token: u32,
        service: &'static str,
        raw: Value,
        data: Value,
    },
    Record(usage::UsageRecord),
}

impl Job {
    fn run(self, path: &Path) -> Frame {
        let (id, token, service) = match &self {
            Self::Query {
                id, token, service, ..
            } => (*id, *token, *service),
            Self::Record(..) => (0, 0, "usage"),
        };
        Frame::local(id, service, token, || {
            std::panic::catch_unwind(|| match self {
                Self::Query { raw, data, .. } if service == "settings" => {
                    usage::settings_action(path, &raw, &data)
                }
                Self::Query { raw, data, .. } => usage::service(path, &raw, &data),
                Self::Record(record) => {
                    record.write(path)?;
                    Ok(json!({"event":"changed","agentId":record.agent()}))
                }
            })
            .unwrap_or(Err("request_failed"))
        })
        .expect("known usage or settings service")
    }
}

#[derive(Default)]
pub(super) struct Queue {
    worker: Option<(Sender<Job>, thread::JoinHandle<()>)>,
}

impl Drop for Queue {
    fn drop(&mut self) {
        // Finish accepted writes before releasing the profile lock.
        if let Some((sender, worker)) = self.worker.take() {
            sender.close();
            if worker.join().is_err() {
                eprintln!("The usage database worker stopped unexpectedly.");
            }
        }
    }
}

impl Local {
    fn queue_usage(&mut self, path: &Path, job: Job) -> ResultOf<()> {
        if self.usage_db.worker.is_none() {
            let (sender, jobs) = async_channel::unbounded::<Job>();
            let wake = self.turns.wake.clone();
            let profile = path.to_owned();
            let worker = thread::Builder::new()
                .name("usage-db".into())
                .spawn(move || {
                    while let Ok(job) = jobs.recv_blocking() {
                        if jobs.is_closed()
                            && matches!(&job, Job::Query { data, .. } if data["action"] == "load")
                        {
                            continue;
                        }
                        let frame = job.run(&profile);
                        // The UI may have closed while the final writes were draining.
                        let _ = wake.try_send(Next::UsageData(frame));
                    }
                })
                .map_err(|_| "request_failed")?;
            self.usage_db.worker = Some((sender, worker));
        }
        let (sender, _) = self.usage_db.worker.as_ref().ok_or("request_failed")?;
        // Bound interactive requests without discarding committed turns.
        if sender.len() >= 8 && matches!(job, Job::Query { .. }) {
            return Err("session_busy");
        }
        sender.try_send(job).map_err(|_| "request_failed")?;
        self.usage_pending += 1;
        Ok(())
    }

    pub(super) fn start_usage_query(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        service: &'static str,
        data: &Value,
    ) -> ResultOf<()> {
        self.queue_usage(
            path,
            Job::Query {
                id,
                token,
                service,
                raw: self.raw.clone(),
                data: data.clone(),
            },
        )
    }

    pub(super) fn record_usage(
        &mut self,
        path: &Path,
        record: usage::UsageRecord,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if let Err(error) = self.queue_usage(path, Job::Record(record)) {
            let frame = Frame::local(0, "usage", 0, || Err(error)).ok_or("invalid_request")?;
            emit(
                responses,
                Response {
                    v: VERSION,
                    update: Update::Service(frame),
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettu_host_core::desktop::{management::turn::Writer, runtime};

    #[test]
    fn native_usage_publishes_committed_records_and_serializes_clear_with_queries() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("project");
        integration::fixture(root.path(), &repo);
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let _lock = ProfileLock::acquire(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let mut resume = Resume::new(Some(&catalog::catalog(&path).unwrap()));
        let created = resume
            .archives
            .sessions_with_state(
                &path,
                &json!({"action":"createLocal","agentId":"codex","options":{},"projectPath":repo}),
                &resume.projects,
                &resume.sessions,
                None,
                now_ms() as u64,
            )
            .unwrap();
        let mut writer = Writer::open(&path, created["session"]["id"].as_str().unwrap()).unwrap();
        let now = now_ms() as u64;
        writer.start("test", now).unwrap();
        writer
            .apply(
                &runtime::Event::Usage(json!({"model":"gpt-5", "input":25, "output":3})),
                now,
            )
            .unwrap();
        writer.finish(Ok(runtime::Outcome::Completed), now).unwrap();
        let (responses, _events) = async_channel::unbounded();
        local
            .record_usage(&path, writer.take_usage_record().unwrap(), &responses)
            .unwrap();
        let query = json!({"action":"load", "range":"7", "scope":"kettu"});
        local
            .start_usage_query(&path, 1, 1, "usage", &query)
            .unwrap();
        local
            .start_usage_query(
                &path,
                1,
                2,
                "settings",
                &json!({"action":"clearRecord","confirm":true}),
            )
            .unwrap();
        local
            .start_usage_query(&path, 1, 3, "usage", &query)
            .unwrap();
        let (_tx, requests) = bounded(1);
        let reply = |expected| {
            let Next::UsageData(frame) = next_command(
                &requests,
                &local.turns.pending,
                None,
                Some(now_ms() + 10_000),
                None,
                None,
            )
            .unwrap() else {
                panic!("expected usage response")
            };
            let (token, data) = frame.service_reply();
            assert_eq!(token, expected);
            data.unwrap()
        };
        assert_eq!(reply(0), json!({"event":"changed","agentId":"codex"}));
        assert_eq!(reply(1)["summary"]["days"][0]["input"], 25);
        assert_eq!(reply(2)["cleared"], true);
        assert_eq!(reply(3)["summary"]["days"], json!([]));
    }
}
