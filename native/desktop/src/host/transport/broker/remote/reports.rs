use super::*;
use workspace::dispatch::{Pending, Target};

pub(in super::super) struct Report {
    checked: Vec<(Pending, u64, &'static str)>,
}

impl Local {
    /// Poll only when there is unsettled work. A temporarily disconnected
    /// target is checked again after reconnection without repeating its RPC.
    pub(in super::super) fn poll_reports(&mut self) -> ResultOf<Option<i64>> {
        let Some(hosts) = self.hosts.as_mut() else {
            return Ok(None);
        };
        if hosts.checking || !hosts.ledger.active() {
            return Ok(None);
        }
        let now = now_ms();
        if hosts.check_at > now {
            return Ok(Some(hosts.check_at));
        }
        let jobs: Vec<_> = hosts
            .ledger
            .pending()
            .into_iter()
            .filter_map(|job| {
                let target = hosts.destination(&job.host).ok()?;
                Some((job, target))
            })
            .collect();
        if jobs.is_empty() {
            return Ok(None);
        }
        let wake = self.turns.wake.clone();
        thread::Builder::new()
            .name("remote-report".into())
            .spawn(move || {
                let mut checked = Vec::new();
                for (job, destination) in jobs {
                    let target = Target {
                        host: &destination.host,
                        generation: destination.generation,
                        platform: destination.platform,
                        channel: &destination.channel,
                    };
                    match job.check(&target) {
                        Ok(Some(status)) => checked.push((job, target.generation, status)),
                        Ok(None) => {}
                        Err("session_closed" | "agent_unavailable" | "timeout") => {}
                        Err(reason) => eprintln!("Remote dispatch check failed ({reason})"),
                    }
                }
                let _ = wake.try_send(Next::RemoteReport(Report { checked }));
            })
            .map_err(|_| "request_failed")?;
        hosts.checking = true;
        Ok(None)
    }

    pub(in super::super) fn remote_report(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
        report: Report,
        handoff: bool,
    ) -> ResultOf<()> {
        let Some(hosts) = self.hosts.as_mut() else {
            return Ok(());
        };
        hosts.checking = false;
        hosts.check_at = now_ms() + 5000;
        if handoff {
            return Ok(());
        }
        let ledger = hosts.ledger.clone();
        for (job, generation, status) in report.checked {
            if !self
                .hosts
                .as_mut()
                .and_then(|h| h.destination(&job.host).ok())
                .is_some_and(|d| d.generation == generation)
            {
                continue;
            }
            if !job.report || !resume.has_session(&job.origin) {
                ledger.settle(&job)?;
                continue;
            }
            if self.turns.owns(&job.origin) {
                continue;
            }
            if let Err(error) = self.start_report(
                path,
                resume,
                responses,
                &job.origin,
                &job.message(status)?,
                || ledger.settle(&job),
            ) {
                eprintln!("Remote status delivery failed ({error})");
            }
        }
        Ok(())
    }
}
