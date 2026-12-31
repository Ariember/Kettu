//! The broker keeps sole ownership of admission and Bot work. The websocket
//! runtime only forwards a validated frame and waits for the durable receipt.
use super::*;
use kettu_host_core::desktop::bots::inbound::{
    self, Admission, InboundPreflight, InboundRequest,
    connector::{ConnectorError, WebhookConnector},
    route::{RouteDecision, RouteState},
    state::work::{self, Work},
    target::Grant,
};

pub(super) enum Call {
    Posted,
    Grant(ResultOf<Arc<Grant>>),
    Unauthorized(u64),
    Unavailable(u64),
    Delivery(u64, InboundRequest, Sender<String>),
}

fn connection_error(error: ConnectorError, generation: u64) -> Option<Call> {
    use ConnectorError::*;
    match error {
        HttpStatus(401) => Some(Call::Unauthorized(generation)),
        // The connector already retries temporary failures with backoff.
        HttpStatus(408 | 429 | 500..=599)
        | Transport
        | HandshakeTimeout
        | WelcomeTimeout
        | SendTimeout
        | IdleTimeout
        | Closed
        | Shutdown => None,
        _ => Some(Call::Unavailable(generation)),
    }
}

#[derive(Default)]
pub(super) struct Hooks {
    route: Option<RouteState>,
    connector: Option<WebhookConnector>,
    access: Option<Arc<Grant>>,
    refreshing: Option<thread::JoinHandle<()>>,
    posting: Option<thread::JoinHandle<(work::Callback, bool)>>,
    stop_post: Option<std::sync::mpsc::Sender<()>>,
    generation: u64,
    retried: bool,
    retry_at: Option<i64>,
    failures: usize,
    closing: bool,
    pending: bool,
    active: Option<Work>,
    timeout: Option<i64>,
    expired: bool,
}

impl Hooks {
    pub(super) fn settings_changed(&mut self, before: &Value, after: &Value) {
        if [
            "hosting",
            "remote",
            "cloud",
            "onboarding",
            "networkProxy",
            "proxy",
        ]
        .iter()
        .any(|key| before[*key] != after[*key])
        {
            // Invalidate the generation even while a grant is being acquired.
            // The next poll will reopen the route under the new permissions.
            self.disconnect();
            self.failures = 0;
        }
    }

    pub(super) fn active(&self) -> Option<&Work> {
        self.active.as_ref()
    }

    pub(super) fn deadline(&self) -> Option<i64> {
        let refresh = self
            .access
            .as_ref()
            .filter(|_| !self.closing && !self.busy())
            .map(|access| access.expires_at);
        let retry = self.retry_at.filter(|_| !self.closing && !self.busy());
        refresh.into_iter().chain(retry).chain(self.timeout).min()
    }

    fn defer(&mut self, reason: &'static str, now: i64) -> ResultOf<bool> {
        if cfg!(feature = "compat-host") {
            return Ok(false);
        }
        // A failed relay must never tear down unrelated sessions. Drop the
        // old grant and re-read both the route and the credentials on retry.
        self.disconnect();
        const RETRY_MS: [i64; 4] = [30_000, 60_000, 120_000, 300_000];
        let delay = RETRY_MS[self.failures.min(RETRY_MS.len() - 1)];
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now.saturating_add(delay));
        eprintln!(
            "Webhook connection unavailable ({reason}), retry in {}s",
            delay / 1000
        );
        Ok(true)
    }

    pub(super) fn busy(&self) -> bool {
        self.refreshing.is_some() || self.posting.is_some()
    }

    fn posted(&mut self, path: &Path) -> ResultOf<()> {
        self.stop_post = None;
        if let Some(worker) = self.posting.take() {
            let (post, sent) = worker.join().map_err(|_| "webhook_thread_failed")?;
            post.record(path, sent)?;
        }
        Ok(())
    }

    fn settle(
        &mut self,
        path: &Path,
        work: Work,
        outcome: ResultOf<&str>,
        wake: Sender<Next>,
    ) -> ResultOf<()> {
        let Some(post) = work.finish(path, outcome, now_ms())? else {
            return Ok(());
        };
        if self.closing {
            return post.record(path, false);
        }
        let profile = path.to_owned();
        let (cancel, stop) = std::sync::mpsc::channel();
        self.posting = Some(
            thread::Builder::new()
                .name("webhook-result".into())
                .spawn(move || {
                    let sent = post.deliver(&profile, &stop);
                    let _ = wake.try_send(Next::Webhook(Call::Posted));
                    (post, sent)
                })
                .map_err(|_| "webhook_thread_failed")?,
        );
        self.stop_post = Some(cancel);
        Ok(())
    }

    fn refresh(
        &mut self,
        path: &Path,
        raw: &Value,
        wake: Sender<Next>,
        rejected: bool,
    ) -> ResultOf<()> {
        let profile = path.to_owned();
        let settings = raw.clone();
        let refused = rejected.then(|| self.access.clone()).flatten();
        let worker = thread::Builder::new()
            .name("webhook-access".into())
            .spawn(move || {
                let access = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Grant::acquire(&profile, &settings, refused.as_deref(), now_ms()).map(Arc::new)
                }))
                .unwrap_or(Err("webhook_thread_failed"));
                let _ = wake.try_send(Next::Webhook(Call::Grant(access)));
            })
            .map_err(|_| "webhook_thread_failed")?;
        self.refreshing = Some(worker);
        Ok(())
    }

    fn join(&mut self) -> ResultOf<()> {
        if let Some(worker) = self.refreshing.take() {
            worker.join().map_err(|_| "webhook_thread_failed")?;
        }
        Ok(())
    }

    fn disconnect(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.retry_at = None;
        self.connector = None;
        self.route = None;
        self.access = None;
    }

    pub(super) fn shutdown(&mut self, path: &Path) -> ResultOf<()> {
        self.disconnect();
        self.join()?;
        self.posted(path)?;
        if let Some(work) = self.active.take()
            && let Some(post) = work.finish(path, Err("cancelled"), now_ms())?
        {
            post.record(path, false)?;
        }
        Ok(())
    }

    fn connect(
        &mut self,
        path: &Path,
        raw: &Value,
        access: Arc<Grant>,
        wake: Sender<Next>,
    ) -> ResultOf<()> {
        if access.is_expired_at(now_ms()) {
            return Err("webhook_access_expired");
        }
        let route = self.route.as_ref().ok_or("needs_host")?;
        let entries = route
            .enabled_entry_ids()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (config, target) = access.connector(path, raw, entries)?;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.connector = None;
        let deliveries = wake.clone();
        let connector = WebhookConnector::start_with_target(config, target, move |req| {
            let wake = deliveries.clone();
            async move {
                let (tx, rx) = bounded(1);
                if wake
                    .try_send(Next::Webhook(Call::Delivery(generation, req, tx)))
                    .is_err()
                {
                    return String::new();
                }
                // Closed or obsolete epochs never acknowledge a delivery.
                rx.recv().await.unwrap_or_default()
            }
        })
        .map_err(|_| "webhook_connector_failed")?;
        let mut changes = connector.status_watch();
        smol::spawn(async move {
            while changes.changed().await.is_ok() {
                if let Some(call) = changes
                    .borrow_and_update()
                    .last_error
                    .and_then(|e| connection_error(e, generation))
                {
                    let _ = wake.try_send(Next::Webhook(call));
                    break;
                }
            }
        })
        .detach();
        self.access = Some(access);
        self.connector = Some(connector);
        Ok(())
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        self.disconnect();
        let _ = self.join();
    }
}

fn job(work: &Work) -> turns::Job<'_> {
    turns::Job {
        agent: &work.agent,
        project: Some(&work.project),
        prompt: &work.prompt,
        session: work.session.as_deref(),
        model: work.model.as_deref(),
        effort: work.effort.as_deref(),
        bot: Some(&work.bot),
        mode: Some(work.mode),
        ..Default::default()
    }
}

impl Local {
    fn check_webhook_timeout(&mut self) -> ResultOf<()> {
        if let Some(at) = self.webhooks.timeout
            && at <= now_ms()
        {
            self.webhooks.timeout = None;
            self.webhooks.expired = true;
            if let Some(session) = self
                .webhooks
                .active
                .as_ref()
                .and_then(|w| w.session.clone())
            {
                self.cancel_job(&session)?;
            }
        }
        Ok(())
    }

    pub(super) fn stop_webhooks(&mut self, _path: &Path) -> ResultOf<()> {
        if !self.webhooks.closing {
            self.webhooks.closing = true;
            self.webhooks.stop_post = None;
            self.webhooks.disconnect();
        }
        self.check_webhook_timeout()
    }

    pub(super) fn poll_webhooks(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        self.check_webhook_timeout()?;
        if !self.wake.native_hooks {
            if self.webhooks.route.is_some() || self.webhooks.retry_at.is_some() {
                self.webhooks.disconnect();
                self.webhooks.failures = 0;
            }
            return Ok(true);
        }
        let now = now_ms();
        if self.webhooks.retry_at.is_some_and(|time| now < time) {
            return Ok(true);
        }
        if self.webhooks.route.is_none() && !self.webhooks.busy() {
            self.webhooks.retry_at = None;
            let Ok(InboundPreflight::Ready(gate)) = inbound::preflight(path, &self.raw) else {
                return self.webhooks.defer("webhook_preflight_failed", now);
            };
            let Ok(route) = RouteState::open_native(path, gate, now) else {
                return self.webhooks.defer("webhook_state_unavailable", now);
            };
            self.webhooks.route = Some(route);
            self.webhooks.pending = true;
        }
        if !self.webhooks.busy()
            && self
                .webhooks
                .access
                .as_ref()
                .is_none_or(|a| a.is_expired_at(now_ms()))
        {
            self.webhooks.retried = false;
            if let Err(error) =
                self.webhooks
                    .refresh(path, &self.raw, self.turns.wake.clone(), false)
            {
                return self.webhooks.defer(error, now);
            }
        }
        if !self.webhooks.pending
            || self.webhooks.active.is_some()
            || self.webhooks.posting.is_some()
        {
            return Ok(true);
        }
        let mut work = match work::next(path, now_ms()) {
            Ok(Some(work)) => work,
            Ok(None) => {
                self.webhooks.pending = false;
                return Ok(true);
            }
            Err(error) => return self.webhooks.defer(error, now),
        };
        if let Err(reason) = self.preflight_job(path, &job(&work)) {
            if cfg!(feature = "compat-host") {
                return Ok(false);
            }
            work.claim(path, now_ms())?;
            self.webhooks
                .settle(path, work, Err(reason), self.turns.wake.clone())?;
            let _ = self.turns.wake.try_send(Next::Tick);
            return Ok(true);
        }
        work.claim(path, now_ms())?;
        match self.start_job(path, resume, workspace, responses, &job(&work)) {
            Ok(session) => {
                work.bind(path, &session, now_ms())?;
                self.webhooks.timeout = work.timeout_ms.map(|ms| now_ms().saturating_add(ms));
                self.webhooks.expired = false;
                self.webhooks.active = Some(work);
            }
            Err(reason) => {
                self.webhooks
                    .settle(path, work, Err(reason), self.turns.wake.clone())?;
                let _ = self.turns.wake.try_send(Next::Tick);
            }
        }
        Ok(true)
    }

    pub(super) fn webhook_call(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        _workspace: &mut Workspace,
        _responses: &Sender<Event>,
        call: Call,
    ) -> ResultOf<bool> {
        let hooks = &mut self.webhooks;
        match call {
            Call::Posted => hooks.posted(path)?,
            Call::Grant(access) => {
                hooks.join()?;
                if hooks.closing || hooks.route.is_none() || !self.wake.native_hooks {
                    return Ok(true);
                }
                if let Err(error) = access.and_then(|grant| {
                    hooks.connect(path, &self.raw, grant, self.turns.wake.clone())
                }) {
                    return hooks.defer(error, now_ms());
                }
            }
            Call::Unavailable(generation) if generation == hooks.generation => {
                return hooks.defer("webhook_registration_failed", now_ms());
            }
            Call::Unauthorized(generation)
                if generation == hooks.generation && hooks.refreshing.is_none() =>
            {
                if hooks.retried {
                    return hooks.defer("webhook_unauthorized", now_ms());
                }
                hooks.retried = true;
                if let Err(error) = hooks.refresh(path, &self.raw, self.turns.wake.clone(), true) {
                    return hooks.defer(error, now_ms());
                }
            }
            Call::Delivery(generation, req, reply)
                if generation == hooks.generation && !reply.is_closed() =>
            {
                let Some(route) = hooks.route.as_mut() else {
                    return Ok(true);
                };
                if !hooks.access.as_ref().is_some_and(|access| {
                    !access.is_expired_at(now_ms()) && route.gate().current(path, &self.raw, access)
                }) {
                    let denied = Admission::Rejected {
                        cause: None,
                        reason: "The webhook registration changed.".into(),
                    };
                    let _ = reply.try_send(denied.ack_frame(req.delivery_id()));
                    return hooks.defer("webhook_registration_changed", now_ms());
                }
                hooks.failures = 0;
                let decision = match route.route(path, &req, now_ms()) {
                    Ok(decision) => decision,
                    Err(err) => {
                        // An ambiguous commit must never be replayed through
                        // another owner. Leave the connector and other jobs up.
                        eprintln!("Webhook admission failed ({})", err.code());
                        let denied = Admission::Rejected {
                            cause: None,
                            reason: "The webhook receipt could not be confirmed.".into(),
                        };
                        let _ = reply.try_send(denied.ack_frame(req.delivery_id()));
                        return Ok(true);
                    }
                };
                if let RouteDecision::NeedsHost(handoff) = decision {
                    route.cancel_handoff(handoff, now_ms());
                    let denied = Admission::Rejected {
                        cause: None,
                        reason: "The webhook is unavailable. Retry later.".into(),
                    };
                    let _ = reply.try_send(denied.ack_frame(req.delivery_id()));
                    return Ok(!cfg!(feature = "compat-host"));
                }
                hooks.pending |= decision.is_committed();
                if let Some(ack) = decision
                    .acks()
                    .iter()
                    .find(|ack| ack.delivery_id == req.delivery_id())
                {
                    let _ = reply.try_send(ack.frame.clone());
                }
            }
            _ => {}
        }
        Ok(true)
    }

    pub(super) fn webhook_finished(
        &mut self,
        path: &Path,
        _resume: &mut Resume,
        _workspace: &mut Workspace,
        _responses: &Sender<Event>,
        session: &str,
        result: ResultOf<&str>,
    ) -> ResultOf<()> {
        if self
            .webhooks
            .active
            .as_ref()
            .and_then(|w| w.session.as_deref())
            == Some(session)
        {
            self.webhooks.timeout = None;
            let outcome = if self.webhooks.expired {
                Err("timed_out")
            } else {
                result
            };
            if let Some(work) = self.webhooks.active.take() {
                self.webhooks
                    .settle(path, work, outcome, self.turns.wake.clone())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "compat-host"))]
    #[test]
    fn relay_failure_retries_independently_and_preserves_active_deadlines() {
        let mut hooks = Hooks::default();
        hooks.timeout = Some(15_000);
        assert!(hooks.defer("webhook_probe_failed", 5_000).unwrap());
        assert_eq!(hooks.deadline(), Some(15_000));
        hooks.timeout = None;
        assert_eq!(hooks.deadline(), Some(35_000));
        assert!(hooks.defer("webhook_unauthorized", 35_000).unwrap());
        assert_eq!(hooks.deadline(), Some(95_000));
        let generation = hooks.generation;
        hooks.settings_changed(&json!({}), &json!({"appearance":{"theme":"dark"}}));
        assert_eq!(hooks.generation, generation);
        assert_eq!(hooks.deadline(), Some(95_000));
        hooks.settings_changed(&json!({}), &json!({"hosting":{"webhookRelayId":"lab"}}));
        assert_ne!(hooks.generation, generation);
        assert_eq!(hooks.deadline(), None);
    }

    #[test]
    fn transient_outages_keep_the_broker_and_permanent_failures_wake_the_owner() {
        for error in [
            ConnectorError::Transport,
            ConnectorError::HttpStatus(429),
            ConnectorError::HttpStatus(503),
        ] {
            assert!(connection_error(error, 7).is_none());
        }
        assert!(matches!(
            connection_error(ConnectorError::HttpStatus(401), 7),
            Some(Call::Unauthorized(7))
        ));
        assert!(matches!(
            connection_error(ConnectorError::HttpStatus(403), 7),
            Some(Call::Unavailable(7))
        ));
    }
}
