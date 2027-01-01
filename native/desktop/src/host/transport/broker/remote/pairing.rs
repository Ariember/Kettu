//! Run SSH and WSL setup away from the broker. A cancelled or superseded
//! worker cannot install a local pin or replace another host's live channel.
use super::*;
use kettu_host_core::desktop::ssh::{binding::pair, channel::CancelToken};
use std::path::PathBuf;

struct Attempt {
    id: u64,
    wsl: bool,
    state: Value,
    cancel: Option<CancelToken>,
}

pub(super) struct Pairings {
    path: PathBuf,
    ports: Ports,
    next: u64,
    jobs: Vec<Attempt>,
}

impl Pairings {
    pub(super) fn new(path: &Path, ports: &Ports) -> Self {
        Self {
            path: path.to_owned(),
            ports: ports.clone(),
            next: 0,
            jobs: vec![],
        }
    }

    pub(super) fn active(&self) -> bool {
        self.jobs.iter().any(|job| job.cancel.is_some())
    }

    pub(super) fn ssh(&self) -> Option<&Value> {
        self.jobs.iter().find(|job| !job.wsl).map(|job| &job.state)
    }

    pub(super) fn wsl(&self) -> Vec<&Value> {
        self.jobs
            .iter()
            .filter(|job| job.wsl)
            .map(|job| &job.state)
            .collect()
    }

    pub(super) fn request(
        &mut self,
        action: &str,
        data: &Value,
        wake: &Sender<Message>,
    ) -> ResultOf<()> {
        let wsl = matches!(action, "addWsl" | "cancelWslAdd" | "dismissWslAdd");
        match action {
            "cancelPairing" | "cancelWslAdd" => {
                let id = data["pairId"].as_u64().ok_or("invalid_request")?;
                let job = self
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == id && j.wsl == wsl)
                    .ok_or("not_found")?;
                job.cancel.take().ok_or("conflict")?.cancel();
                job.state["phase"] = json!("cancelled");
                return Ok(());
            }
            "dismissPairing" | "dismissWslAdd" => {
                self.jobs
                    .retain(|job| job.wsl != wsl || job.cancel.is_some());
                return Ok(());
            }
            "addSsh" | "addWsl" => {}
            _ => return Err("invalid_request"),
        }
        let same =
            |job: &Attempt| job.wsl == wsl && (!wsl || job.state["distro"] == data["distro"]);
        if self.jobs.len() >= 100
            || self
                .jobs
                .iter()
                .any(|job| same(job) && job.cancel.is_some())
        {
            return Err("session_busy");
        }
        self.jobs.retain(|job| !same(job));
        let id = self
            .next
            .checked_add(1)
            .filter(|n| *n <= MAX_SAFE)
            .ok_or("conflict")?;
        let state = if wsl {
            let distro = data["distro"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or("invalid_request")?;
            if !matches!(
                data["startup"].as_str(),
                Some("manual" | "on_launch" | "on_demand")
            ) {
                return Err("invalid_request");
            }
            json!({"pairId":id,"distro":distro,"startup":data["startup"],"phase":"working","step":"connecting"})
        } else {
            json!({"pairId":id,"mode":"ssh","phase":"ssh","sshStep":"connecting"})
        };
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        let target = data.clone();
        let profile = self.path.clone();
        let wake = wake.clone();
        thread::Builder::new()
            .name("desktop-remote-pair".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pair::connect(&profile, &target, &stop)
                }))
                .unwrap_or(Err("request_failed"))
                .map(Box::new);
                let _ = wake.send_blocking(Message::Paired(id, result));
            })
            .map_err(|_| "request_failed")?;
        self.next = id;
        self.jobs.push(Attempt {
            id,
            wsl,
            state,
            cancel: Some(cancel),
        });
        Ok(())
    }
}

impl Drop for Pairings {
    fn drop(&mut self) {
        for job in &self.jobs {
            if let Some(cancel) = &job.cancel {
                cancel.cancel();
            }
        }
    }
}

impl Hosts {
    pub(super) fn finish_pairing(&mut self, id: u64, result: ResultOf<Box<pair::Pairing>>) {
        let Some(job) = self
            .pairing
            .jobs
            .iter_mut()
            .find(|job| job.id == id && job.cancel.is_some())
        else {
            return;
        };
        job.cancel = None;
        let result = result.and_then(|paired| {
            let (row, config) = paired.commit(&self.pairing.path)?;
            let mut link = Link::new(row, config, self.state.generation, &self.pairing.ports)?;
            let started = link.start(&self.wake);
            job.state["addedHostId"] = json!(link.row.id);
            self.links.push(link);
            started
        });
        match result {
            Ok(()) => job.state["phase"] = json!("added"),
            Err(code) => {
                job.state["phase"] = json!("failed");
                job.state["reason"] = json!(code);
            }
        }
    }
}
