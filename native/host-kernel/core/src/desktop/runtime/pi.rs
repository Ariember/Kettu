//! Native protocol driver for Pi's JSONL RPC mode (`pi --mode rpc`).
//!
//! Owns only the JSONL RPC protocol over `Channel`; process spawning,
//! supervision, and credential storage remain the caller's responsibility.

mod dialogs;
mod mapper;
mod mcp;
mod preflight;
mod protocol;
#[cfg(test)]
mod tests;

pub(super) use self::mcp::{PiMcpLaunch, prepare_mcp_launch};

use self::{
    dialogs::DialogTracker,
    mapper::EventMapper,
    preflight::{build_prompt_payload, parse_model_value},
    protocol::{
        ABORT_TIMEOUT, DIALOG_IDLE_TIMEOUT, IdGen, MAX_FRAMES_PER_TURN, PiState, START_TIMEOUT,
        STATS_TIMEOUT, STREAM_IDLE_TIMEOUT, abort_frame, clear_queue_frame,
        get_available_models_frame, get_session_stats_frame, get_state_frame, needs_sign_in,
        parse_available_models, parse_prompt_disposition, parse_response, parse_session_stats,
        parse_state, prompt_frame, set_model_frame, set_thinking_level_frame,
    },
};
use super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(super) fn prompt_with_media(turn: &Turn) -> DriverResult<(String, Vec<Value>)> {
    if turn.images.len() > preflight::MAX_IMAGES || turn.files.len() > preflight::MAX_FILES {
        return Err("attachment_too_large");
    }
    let payload = build_prompt_payload(turn)?;
    Ok((payload.message, payload.images))
}

pub(super) fn supports(turn: &Turn) -> bool {
    preflight::supports(turn)
}

pub(super) fn validate(turn: &Turn) -> DriverResult<()> {
    if !preflight::is_supported_mode(turn.mode.as_deref()) {
        return Err("unsupported_mode");
    }
    if preflight::is_host_slash_command(&turn.text) {
        return Err("unsupported_command");
    }
    mcp::validate_mcp_servers(&turn.mcp_servers)?;
    supports(turn).then_some(()).ok_or("invalid_turn")
}

pub(super) fn run(turn: &Turn, channel: &mut dyn Channel) -> DriverResult<Outcome> {
    // Strict preflight before any RPC frame is sent or side effect occurs.
    validate(turn)?;
    let prompt = build_prompt_payload(turn)?;

    let mut driver = PiDriver::new();

    // 1. Handshake: read session state, verify resume identity and provider auth.
    let state = match driver.request_state(channel)? {
        Step::Value(state) => state,
        Step::Cancelled => return Ok(Outcome::Cancelled),
    };
    if let Some(expected_id) = turn.resume.as_deref()
        && state.session_id != expected_id
    {
        return Err("pi_session_mismatch");
    }
    if state.is_streaming {
        return Err("pi_busy");
    }

    let models = match driver.request_available_models(channel)? {
        Step::Value(models) => models,
        Step::Cancelled => return Ok(Outcome::Cancelled),
    };
    if models.is_empty() && state.model.is_none() {
        return Err("auth_required");
    }

    if turn.model.is_none()
        && state
            .model
            .as_ref()
            .is_some_and(|m| m.provider.starts_with("kettu_"))
    {
        return Err("provider_mismatch");
    }
    let mut active_state = state;
    driver
        .mapper
        .set_context_window(active_state.model.as_ref().and_then(|m| m.context_window));

    // Announce the verified Pi session id so callers can persist resume state.
    channel.emit(Event::Session(active_state.session_id.clone()))?;

    // 2. Apply requested model and thinking level before prompting.
    if let Some(raw_model) = turn.model.as_deref() {
        let wanted = if let Some(provider) = &turn.provider {
            let key = provider.pi_key()?;
            if !models
                .iter()
                .any(|m| m.provider == key && m.id == raw_model)
            {
                return Err("provider_unavailable");
            }
            preflight::ModelSpec {
                provider: key,
                model_id: raw_model,
            }
        } else {
            parse_model_value(raw_model).ok_or("pi_invalid_model")?
        };
        let already_active = active_state
            .model
            .as_ref()
            .is_some_and(|m| m.provider == wanted.provider && m.id == wanted.model_id);
        if !already_active {
            match driver.request_set_model(channel, wanted.provider, wanted.model_id)? {
                Step::Value(()) => {}
                Step::Cancelled => return Ok(Outcome::Cancelled),
            }
            active_state = match driver.request_state(channel)? {
                Step::Value(refreshed) => refreshed,
                Step::Cancelled => return Ok(Outcome::Cancelled),
            };
            let actual = active_state.model.as_ref().ok_or("auth_required")?;
            if actual.provider != wanted.provider || actual.id != wanted.model_id {
                return Err("model_change_rejected");
            }
            driver
                .mapper
                .set_context_window(active_state.model.as_ref().and_then(|m| m.context_window));
        }
    }

    if let Some(effort) = turn.effort.as_deref()
        && active_state.thinking_level != effort
    {
        match driver.request_set_thinking_level(channel, effort)? {
            Step::Value(()) => {}
            Step::Cancelled => return Ok(Outcome::Cancelled),
        }
    }

    // 3. Submit prompt (point of side effects: never delegate or retry after this).
    let prompt_id = driver.ids.next_id();
    channel.send(prompt_frame(&prompt_id, &prompt.message, &prompt.images))?;

    let prompt_reply = match driver.await_rpc_after_prompt(channel, &prompt_id, START_TIMEOUT)? {
        PromptAck::Accepted(data) => data,
        PromptAck::Cancelled => return Ok(Outcome::Cancelled),
    };

    if driver.mapper.settled.is_none() {
        match parse_prompt_disposition(prompt_reply.as_ref()) {
            Some("handled") => return Ok(Outcome::Completed),
            Some("started") | Some("queued") => {}
            _ => {
                // Pi < 0.99.0 omits `disposition`; check `isStreaming` if no run event arrived yet.
                if !driver.mapper.run_started {
                    let streaming = match driver.check_streaming_after_prompt(channel)? {
                        PromptAck::Accepted(val) => val,
                        PromptAck::Cancelled => return Ok(Outcome::Cancelled),
                    };
                    if driver.mapper.settled.is_none() && !driver.mapper.run_started && !streaming {
                        return Ok(Outcome::Completed);
                    }
                }
            }
        }
    }

    // 4. Stream events until `agent_settled` (or cancellation completion).
    driver.stream_until_settled(channel)
}

enum Step<T> {
    Value(T),
    Cancelled,
}

enum PromptAck<T> {
    Accepted(T),
    Cancelled,
}

struct PiDriver {
    ids: IdGen,
    dialogs: DialogTracker,
    mapper: EventMapper,
    cancelling: bool,
    abort_deadline: Option<Instant>,
    frames_seen: usize,
}

impl PiDriver {
    fn new() -> Self {
        Self {
            ids: IdGen::new(),
            dialogs: DialogTracker::new(),
            mapper: EventMapper::new(None),
            cancelling: false,
            abort_deadline: None,
            frames_seen: 0,
        }
    }

    fn request_state(&mut self, channel: &mut dyn Channel) -> DriverResult<Step<PiState>> {
        let id = self.ids.next_id();
        channel.send(get_state_frame(&id))?;
        match self.await_pre_prompt_response(channel, &id, START_TIMEOUT, "pi_state_failed")? {
            Step::Cancelled => Ok(Step::Cancelled),
            Step::Value(data) => {
                let state = data
                    .as_ref()
                    .and_then(parse_state)
                    .ok_or("pi_invalid_state")?;
                Ok(Step::Value(state))
            }
        }
    }

    fn request_available_models(
        &mut self,
        channel: &mut dyn Channel,
    ) -> DriverResult<Step<Vec<protocol::PiModel>>> {
        let id = self.ids.next_id();
        channel.send(get_available_models_frame(&id))?;
        match self.await_pre_prompt_response(channel, &id, START_TIMEOUT, "pi_models_failed")? {
            Step::Cancelled => Ok(Step::Cancelled),
            Step::Value(data) => {
                let models = data
                    .as_ref()
                    .map(parse_available_models)
                    .unwrap_or_default();
                Ok(Step::Value(models))
            }
        }
    }

    fn request_set_model(
        &mut self,
        channel: &mut dyn Channel,
        provider: &str,
        model_id: &str,
    ) -> DriverResult<Step<()>> {
        let id = self.ids.next_id();
        channel.send(set_model_frame(&id, provider, model_id))?;
        match self.await_pre_prompt_response(channel, &id, START_TIMEOUT, "pi_set_model_failed")? {
            Step::Cancelled => Ok(Step::Cancelled),
            Step::Value(_) => Ok(Step::Value(())),
        }
    }

    fn request_set_thinking_level(
        &mut self,
        channel: &mut dyn Channel,
        level: &str,
    ) -> DriverResult<Step<()>> {
        let id = self.ids.next_id();
        channel.send(set_thinking_level_frame(&id, level))?;
        match self.await_pre_prompt_response(channel, &id, START_TIMEOUT, "pi_set_effort_failed")? {
            Step::Cancelled => Ok(Step::Cancelled),
            Step::Value(_) => Ok(Step::Value(())),
        }
    }

    fn await_pre_prompt_response(
        &mut self,
        channel: &mut dyn Channel,
        expected_id: &str,
        timeout: Duration,
        error_code: &'static str,
    ) -> DriverResult<Step<Option<Value>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let remaining = deadline.saturating_duration_since(now);
            let wait = self.effective_wait(now, remaining);
            match channel.recv(wait)? {
                Input::Message(frame) => {
                    self.count_frame()?;
                    if let Some(resp) = parse_response(&frame) {
                        if resp.id == expected_id {
                            if resp.success {
                                return Ok(Step::Value(resp.data.cloned()));
                            }
                            if resp.error.is_some_and(needs_sign_in) {
                                return Err("auth_required");
                            }
                            return Err(error_code);
                        }
                        continue;
                    }
                    if frame.get("type").and_then(Value::as_str) == Some("extension_ui_request") {
                        self.dialogs
                            .handle_request(&frame, channel, Instant::now())?;
                    }
                }
                Input::Steer(_) | Input::SteerMedia { .. } => return Err("operation_restricted"),
                Input::Choice { request, option } => {
                    self.dialogs.handle_choice(&request, &option, channel)?;
                }
                Input::Cancel => {
                    self.dialogs.cancel_all(channel)?;
                    return Ok(Step::Cancelled);
                }
                Input::Timeout => {
                    let now = Instant::now();
                    if self.dialogs.expire_timed_out(now, false, channel)? {
                        continue;
                    }
                    return Err("pi_start_timeout");
                }
                Input::Closed => return Err("pi_closed"),
            }
        }
    }

    fn await_rpc_after_prompt(
        &mut self,
        channel: &mut dyn Channel,
        expected_id: &str,
        timeout: Duration,
    ) -> DriverResult<PromptAck<Option<Value>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let remaining = if self.cancelling {
                self.abort_deadline
                    .map(|d| d.saturating_duration_since(now))
                    .unwrap_or(ABORT_TIMEOUT)
            } else {
                deadline.saturating_duration_since(now)
            };
            let wait = self.effective_wait(now, remaining);
            match channel.recv(wait)? {
                Input::Message(frame) => {
                    self.count_frame()?;
                    if let Some(resp) = parse_response(&frame) {
                        if resp.id == expected_id {
                            if self.cancelling {
                                return self.finish_cancellation_stream(channel);
                            }
                            if resp.success {
                                return Ok(PromptAck::Accepted(resp.data.cloned()));
                            }
                            if resp.error.is_some_and(needs_sign_in) {
                                return Err("auth_required");
                            }
                            return Err("pi_prompt_failed");
                        }
                        continue;
                    }
                    self.handle_runtime_frame(&frame, channel)?;
                    if self.cancelling && self.mapper.settled.is_some() {
                        self.dialogs.cancel_all(channel)?;
                        return Ok(PromptAck::Cancelled);
                    }
                }
                Input::Steer(_) | Input::SteerMedia { .. } => return Err("operation_restricted"),
                Input::Choice { request, option } => {
                    self.dialogs.handle_choice(&request, &option, channel)?;
                }
                Input::Cancel => {
                    self.begin_cancel(channel)?;
                }
                Input::Timeout => {
                    if self.cancelling {
                        self.dialogs.cancel_all(channel)?;
                        return Ok(PromptAck::Cancelled);
                    }
                    let now = Instant::now();
                    if self.dialogs.expire_timed_out(now, false, channel)? {
                        continue;
                    }
                    return Err("pi_timeout");
                }
                Input::Closed => {
                    if self.cancelling {
                        return Ok(PromptAck::Cancelled);
                    }
                    return Err("pi_closed");
                }
            }
        }
    }

    fn check_streaming_after_prompt(
        &mut self,
        channel: &mut dyn Channel,
    ) -> DriverResult<PromptAck<bool>> {
        let id = self.ids.next_id();
        channel.send(get_state_frame(&id))?;
        let deadline = Instant::now() + STATS_TIMEOUT;
        loop {
            let now = Instant::now();
            let remaining = if self.cancelling {
                self.abort_deadline
                    .map(|d| d.saturating_duration_since(now))
                    .unwrap_or(ABORT_TIMEOUT)
            } else {
                deadline.saturating_duration_since(now)
            };
            let wait = self.effective_wait(now, remaining);
            match channel.recv(wait)? {
                Input::Message(frame) => {
                    self.count_frame()?;
                    if let Some(resp) = parse_response(&frame) {
                        if resp.id == id {
                            if self.cancelling {
                                return self.finish_cancellation_stream(channel);
                            }
                            let streaming = resp
                                .success
                                .then(|| resp.data.and_then(parse_state).map(|s| s.is_streaming))
                                .flatten()
                                .unwrap_or(false);
                            return Ok(PromptAck::Accepted(streaming));
                        }
                        continue;
                    }
                    self.handle_runtime_frame(&frame, channel)?;
                    if self.cancelling && self.mapper.settled.is_some() {
                        self.dialogs.cancel_all(channel)?;
                        return Ok(PromptAck::Cancelled);
                    }
                }
                Input::Steer(_) | Input::SteerMedia { .. } => return Err("operation_restricted"),
                Input::Choice { request, option } => {
                    self.dialogs.handle_choice(&request, &option, channel)?;
                }
                Input::Cancel => {
                    self.begin_cancel(channel)?;
                }
                Input::Timeout => {
                    if self.cancelling {
                        self.dialogs.cancel_all(channel)?;
                        return Ok(PromptAck::Cancelled);
                    }
                    return Ok(PromptAck::Accepted(false));
                }
                Input::Closed => {
                    if self.cancelling {
                        return Ok(PromptAck::Cancelled);
                    }
                    return Err("pi_closed");
                }
            }
        }
    }

    fn finish_cancellation_stream<T>(
        &mut self,
        channel: &mut dyn Channel,
    ) -> DriverResult<PromptAck<T>> {
        let _ = self.stream_until_settled(channel)?;
        Ok(PromptAck::Cancelled)
    }

    fn stream_until_settled(&mut self, channel: &mut dyn Channel) -> DriverResult<Outcome> {
        while self.mapper.settled.is_none() {
            let now = Instant::now();
            let base_wait = if self.cancelling {
                self.abort_deadline
                    .map(|d| d.saturating_duration_since(now))
                    .unwrap_or(ABORT_TIMEOUT)
            } else if self.dialogs.has_pending() {
                DIALOG_IDLE_TIMEOUT
            } else {
                STREAM_IDLE_TIMEOUT
            };
            let wait = self.effective_wait(now, base_wait);
            match channel.recv(wait)? {
                Input::Message(frame) => {
                    self.count_frame()?;
                    if parse_response(&frame).is_some() {
                        continue;
                    }
                    self.handle_runtime_frame(&frame, channel)?;
                }
                Input::Steer(_) | Input::SteerMedia { .. } => return Err("operation_restricted"),
                Input::Choice { request, option } => {
                    self.dialogs.handle_choice(&request, &option, channel)?;
                }
                Input::Cancel => {
                    self.begin_cancel(channel)?;
                }
                Input::Timeout => {
                    if self.cancelling {
                        self.dialogs.cancel_all(channel)?;
                        return Ok(Outcome::Cancelled);
                    }
                    let now = Instant::now();
                    if self.dialogs.expire_timed_out(now, false, channel)? {
                        continue;
                    }
                    if self.dialogs.has_pending() {
                        // Fail closed on stalled untimed dialogs rather than hanging forever.
                        self.dialogs.expire_timed_out(now, true, channel)?;
                        continue;
                    }
                    return Err("pi_timeout");
                }
                Input::Closed => {
                    if self.cancelling {
                        return Ok(Outcome::Cancelled);
                    }
                    return Err("pi_closed");
                }
            }
        }

        self.dialogs.cancel_all(channel)?;
        let aborted = self.mapper.settled.unwrap_or(false);
        let cancelled = aborted || self.cancelling || self.mapper.last_aborted;
        if cancelled {
            return Ok(Outcome::Cancelled);
        }
        if let Some(err) = self.mapper.turn_error {
            return Err(if err.auth_required {
                "auth_required"
            } else {
                "pi_turn_failed"
            });
        }

        self.fetch_session_stats_best_effort(channel);
        Ok(Outcome::Completed)
    }

    fn handle_runtime_frame(
        &mut self,
        frame: &Value,
        channel: &mut dyn Channel,
    ) -> DriverResult<()> {
        if frame.get("type").and_then(Value::as_str) == Some("extension_ui_request") {
            return self.dialogs.handle_request(frame, channel, Instant::now());
        }
        self.mapper.handle_event(frame, channel)
    }

    fn begin_cancel(&mut self, channel: &mut dyn Channel) -> DriverResult<()> {
        if self.cancelling {
            return Ok(());
        }
        self.cancelling = true;
        self.abort_deadline = Some(Instant::now() + ABORT_TIMEOUT);
        // Wire ordering: settle blocked extension UI dialogs before `clear_queue` and `abort`.
        self.dialogs.cancel_all(channel)?;
        let clear_id = self.ids.next_id();
        let _ = channel.send(clear_queue_frame(&clear_id));
        let abort_id = self.ids.next_id();
        let _ = channel.send(abort_frame(&abort_id));
        Ok(())
    }

    fn fetch_session_stats_best_effort(&mut self, channel: &mut dyn Channel) {
        let id = self.ids.next_id();
        if channel.send(get_session_stats_frame(&id)).is_err() {
            return;
        }
        let deadline = Instant::now() + STATS_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match channel.recv(remaining) {
                Ok(Input::Message(frame)) => {
                    if self.count_frame().is_err() {
                        return;
                    }
                    if let Some(resp) = parse_response(&frame) {
                        if resp.id == id {
                            if resp.success
                                && let Some(usage) = resp.data.and_then(parse_session_stats)
                            {
                                let _ = channel.emit(Event::Usage(usage));
                            }
                            return;
                        }
                        continue;
                    }
                }
                Ok(Input::Choice { .. } | Input::Steer(_) | Input::SteerMedia { .. }) => continue,
                Ok(Input::Cancel | Input::Timeout | Input::Closed) | Err(_) => return,
            }
        }
    }

    fn effective_wait(&self, now: Instant, base: Duration) -> Duration {
        let wait = match self.dialogs.next_timeout(now) {
            Some(dialog_wait) => base.min(dialog_wait),
            None => base,
        };
        wait.max(Duration::from_millis(1))
    }

    fn count_frame(&mut self) -> DriverResult<()> {
        self.frames_seen += 1;
        if self.frames_seen > MAX_FRAMES_PER_TURN {
            return Err("pi_frame_limit");
        }
        Ok(())
    }
}
