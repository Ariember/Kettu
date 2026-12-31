//! Keep the broker available to handle interactive sign-in replies and cancellation.
use super::*;
use kettu_host_core::desktop::ssh::Dialogue;

pub(in super::super) struct Check {
    dialogue: Arc<Dialogue>,
    token: u32,
    worker: Option<thread::JoinHandle<ResultOf<(Value, u64)>>>,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.dialogue.cancel();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("SSH worker failed during shutdown");
        }
    }
}

fn reply(id: usize, token: u32, result: ResultOf<Value>) -> Response {
    let frame = crate::host::services::Frame::local(id, "ssh", token, || result.map_err(committed))
        .expect("known SSH service");
    Response {
        v: VERSION,
        update: Update::Service(frame),
    }
}

impl Local {
    pub(in super::super) fn ssh_command(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
    ) -> Option<Vec<Response>> {
        let respond = |result| Some(vec![reply(id, token, result)]);
        if id != 0 {
            return respond(Err("invalid_session_id"));
        }
        let action = data["action"].as_str()?;
        if matches!(action, "claimSignIn" | "answerSignIn" | "cancelDraftProbe") {
            return respond(
                self.ssh_check
                    .as_ref()
                    .ok_or("not_found")
                    .and_then(|job| job.dialogue.control(data)),
            );
        }
        if self.ssh_check.is_some()
            && !matches!(
                action,
                "get" | "refresh" | "listKeyFiles" | "inspectKeyFile"
            )
        {
            return respond(Err("session_busy"));
        }
        if !matches!(action, "probeServers" | "probeDraft" | "listAgentKeys") {
            return None;
        }
        let notify = self.turns.wake.clone();
        let dialogue = Arc::new(Dialogue::new(data, move |event| {
            let _ = notify.try_send(Next::Ssh(Some(event)));
        }));
        let mut ssh = Ssh::probe_worker(dialogue.clone());
        let path = path.to_owned();
        let data = data.clone();
        let wake = self.turns.wake.clone();
        let revision = resume.ssh_revision.unwrap_or(1);
        let worker = thread::Builder::new()
            .name("desktop-ssh-check".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ssh.service(&path, "ssh", &data, revision)
                }))
                .unwrap_or(Err("request_failed"));
                let _ = wake.try_send(Next::Ssh(None));
                result
            });
        let Ok(worker) = worker else {
            return respond(Err("request_failed"));
        };
        self.ssh_check = Some(Check {
            dialogue,
            token,
            worker: Some(worker),
        });
        Some(Vec::new())
    }

    pub(in super::super) fn ssh_event(
        &mut self,
        resume: &mut Resume,
        responses: &Sender<Event>,
        event: Option<Value>,
    ) -> ResultOf<()> {
        if let Some(event) = event {
            return services::notify(responses, "ssh", vec![event]);
        }
        let mut check = self.ssh_check.take().ok_or("request_failed")?;
        let result = check
            .worker
            .take()
            .ok_or("request_failed")?
            .join()
            .unwrap_or(Err("request_failed"))
            .map(|(data, next)| {
                if next != resume.ssh_revision.unwrap_or(1) {
                    self.ssh.clear_import_batch();
                    resume.ssh_revision = Some(next);
                }
                data
            });
        emit(responses, reply(0, check.token, result))
    }
}
