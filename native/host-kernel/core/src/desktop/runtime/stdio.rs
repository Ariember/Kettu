//! Process launch and bounded NDJSON stdio transport for local agent turns.

mod process;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::protocol::AgentDecoder;

use super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use process::ChildGuard;
pub(super) use process::validate_turn;

const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_BUFFERED_MESSAGES: usize = 256;
const STDOUT_READ_CHUNK_BYTES: usize = 8 * 1024;
const CLOSE_GRACE: Duration = Duration::from_millis(250);
const CONTROL_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Spawns `turn.program` directly (never through a shell), connects bounded NDJSON
/// stdin/stdout framing and control delivery to `run`, and guarantees race-free
/// process-tree cleanup on completion, cancellation, error, or unwind.
pub(super) fn drive(
    turn: &Turn,
    controls: Receiver<Input>,
    events: &mut dyn FnMut(Event) -> DriverResult<()>,
    run: impl FnOnce(&Turn, &mut dyn Channel) -> DriverResult<Outcome>,
) -> DriverResult<Outcome> {
    drive_with_config(
        turn,
        controls,
        events,
        run,
        DEFAULT_MAX_LINE_BYTES,
        CLOSE_GRACE,
    )
}

fn drive_with_config(
    turn: &Turn,
    controls: Receiver<Input>,
    events: &mut (dyn FnMut(Event) -> DriverResult<()> + '_),
    run: impl FnOnce(&Turn, &mut dyn Channel) -> DriverResult<Outcome>,
    max_line_bytes: usize,
    close_grace: Duration,
) -> DriverResult<Outcome> {
    if max_line_bytes == 0 {
        return Err("invalid_request");
    }
    validate_turn(turn)?;

    let mut session = StdioSession::spawn(turn, controls, max_line_bytes, close_grace)?;
    let outcome = {
        let mut channel = StdioChannel {
            session: &mut session,
            events,
        };
        run(turn, &mut channel)
    };
    let graceful = matches!(outcome, Ok(Outcome::Completed));
    session.shutdown(graceful);
    outcome
}

enum StdoutEvent {
    Message(Value),
    Error(&'static str),
}

struct Inbox {
    controls: VecDeque<Input>,
    messages: VecDeque<StdoutEvent>,
    stdout_closed: bool,
    stdout_eof: bool,
    shutdown: bool,
}

struct SharedInbox {
    state: Mutex<Inbox>,
    notify_recv: Condvar,
    notify_stdout_space: Condvar,
}

impl SharedInbox {
    fn new() -> Self {
        Self {
            state: Mutex::new(Inbox {
                controls: VecDeque::new(),
                messages: VecDeque::new(),
                stdout_closed: false,
                stdout_eof: false,
                shutdown: false,
            }),
            notify_recv: Condvar::new(),
            notify_stdout_space: Condvar::new(),
        }
    }

    fn lock_inbox(&self) -> MutexGuard<'_, Inbox> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn push_control(&self, input: Input) {
        let mut inbox = self.lock_inbox();
        if inbox.shutdown {
            return;
        }
        inbox.controls.push_back(input);
        self.notify_recv.notify_one();
    }

    fn push_stdout(&self, event: StdoutEvent) -> bool {
        let mut inbox = self.lock_inbox();
        while !inbox.shutdown && inbox.messages.len() >= MAX_BUFFERED_MESSAGES {
            inbox = self
                .notify_stdout_space
                .wait(inbox)
                .unwrap_or_else(|err| err.into_inner());
        }
        if inbox.shutdown {
            return false;
        }
        inbox.messages.push_back(event);
        self.notify_recv.notify_one();
        true
    }

    fn mark_stdout_closed(&self, reached_eof: bool) {
        let mut inbox = self.lock_inbox();
        inbox.stdout_closed = true;
        if reached_eof {
            inbox.stdout_eof = true;
        }
        self.notify_recv.notify_all();
    }

    fn begin_shutdown(&self) {
        let mut inbox = self.lock_inbox();
        inbox.shutdown = true;
        inbox.controls.clear();
        inbox.messages.clear();
        self.notify_stdout_space.notify_all();
        self.notify_recv.notify_all();
    }

    fn wait_stdout_eof_until(&self, deadline: Instant) -> bool {
        let mut inbox = self.lock_inbox();
        loop {
            if inbox.stdout_closed {
                return inbox.stdout_eof;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return inbox.stdout_eof;
            };
            if remaining.is_zero() {
                return inbox.stdout_eof;
            }
            let (guard, result) = self
                .notify_recv
                .wait_timeout(inbox, remaining)
                .unwrap_or_else(|err| err.into_inner());
            inbox = guard;
            if inbox.stdout_closed {
                return inbox.stdout_eof;
            }
            if result.timed_out() {
                return inbox.stdout_eof;
            }
        }
    }

    fn pop_ready(&self, inbox: &mut Inbox) -> Option<DriverResult<Input>> {
        // Prioritize Cancel ahead of queued choices and buffered stdout frames.
        if let Some(pos) = inbox
            .controls
            .iter()
            .position(|input| matches!(input, Input::Cancel))
        {
            return inbox.controls.remove(pos).map(Ok);
        }
        if let Some(control) = inbox.controls.pop_front() {
            return Some(Ok(control));
        }
        if let Some(event) = inbox.messages.pop_front() {
            self.notify_stdout_space.notify_one();
            return Some(match event {
                StdoutEvent::Message(value) => Ok(Input::Message(value)),
                StdoutEvent::Error(err) => Err(err),
            });
        }
        if inbox.stdout_closed {
            return Some(Ok(Input::Closed));
        }
        None
    }

    fn recv(&self, timeout: Duration) -> DriverResult<Input> {
        let mut inbox = self.lock_inbox();
        if let Some(ready) = self.pop_ready(&mut inbox) {
            return ready;
        }
        if timeout.is_zero() {
            return Ok(Input::Timeout);
        }
        let deadline = Instant::now().checked_add(timeout);
        loop {
            if let Some(ready) = self.pop_ready(&mut inbox) {
                return ready;
            }
            match deadline {
                Some(limit) => {
                    let Some(remaining) = limit.checked_duration_since(Instant::now()) else {
                        return Ok(Input::Timeout);
                    };
                    if remaining.is_zero() {
                        return Ok(Input::Timeout);
                    }
                    let (guard, result) = self
                        .notify_recv
                        .wait_timeout(inbox, remaining)
                        .unwrap_or_else(|err| err.into_inner());
                    inbox = guard;
                    if let Some(ready) = self.pop_ready(&mut inbox) {
                        return ready;
                    }
                    if result.timed_out() {
                        return Ok(Input::Timeout);
                    }
                }
                None => {
                    inbox = self
                        .notify_recv
                        .wait(inbox)
                        .unwrap_or_else(|err| err.into_inner());
                }
            }
        }
    }
}

struct StdioSession {
    child: ChildGuard,
    stdin: Option<ChildStdin>,
    shared: Arc<SharedInbox>,
    stop_controls: Arc<AtomicBool>,
    stdout_reader: Option<JoinHandle<()>>,
    control_forwarder: Option<JoinHandle<()>>,
    max_line_bytes: usize,
    close_grace: Duration,
    cleaned_up: bool,
}

impl StdioSession {
    fn spawn(
        turn: &Turn,
        controls: Receiver<Input>,
        max_line_bytes: usize,
        close_grace: Duration,
    ) -> DriverResult<Self> {
        let mut child = ChildGuard::spawn(turn)?;
        let stdin = child.take_stdin().ok_or("spawn_failed")?;
        let stdout = child.take_stdout().ok_or("spawn_failed")?;

        let shared = Arc::new(SharedInbox::new());
        let stop_controls = Arc::new(AtomicBool::new(false));

        let mut session = Self {
            child,
            stdin: Some(stdin),
            shared: Arc::clone(&shared),
            stop_controls: Arc::clone(&stop_controls),
            stdout_reader: None,
            control_forwarder: None,
            max_line_bytes,
            close_grace,
            cleaned_up: false,
        };

        let reader_shared = Arc::clone(&shared);
        let stdout_reader = thread::Builder::new()
            .name("kettu-runtime-stdout".to_string())
            .spawn(move || read_ndjson_stream(stdout, reader_shared, max_line_bytes))
            .map_err(|_| "spawn_failed")?;
        session.stdout_reader = Some(stdout_reader);

        let control_shared = Arc::clone(&shared);
        let control_stop = Arc::clone(&stop_controls);
        let control_forwarder = thread::Builder::new()
            .name("kettu-runtime-controls".to_string())
            .spawn(move || forward_controls_loop(controls, control_shared, control_stop))
            .map_err(|_| "spawn_failed")?;
        session.control_forwarder = Some(control_forwarder);

        Ok(session)
    }

    fn send(&mut self, frame: Value) -> DriverResult<()> {
        let mut bytes = serde_json::to_vec(&frame).map_err(|_| "io_error")?;
        if bytes.len() > self.max_line_bytes {
            return Err("frame_too_large");
        }
        bytes.push(b'\n');

        let Some(stdin) = self.stdin.as_mut() else {
            return Err("stdin_closed");
        };
        if stdin.write_all(&bytes).is_err() || flush_retry(stdin).is_err() {
            self.stdin = None;
            return Err("stdin_closed");
        }
        Ok(())
    }

    fn recv(&self, timeout: Duration) -> DriverResult<Input> {
        self.shared.recv(timeout)
    }

    fn shutdown(&mut self, graceful: bool) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;

        self.stop_controls.store(true, Ordering::Release);
        self.shared.begin_shutdown();

        // Close stdin first so cooperative children observe EOF and exit cleanly.
        drop(self.stdin.take());

        if graceful && !self.close_grace.is_zero() {
            let deadline = Instant::now() + self.close_grace;
            if self.shared.wait_stdout_eof_until(deadline) {
                if self.child.wait_until(deadline).is_none() {
                    self.child.terminate_and_reap();
                } else {
                    #[cfg(windows)]
                    self.child.terminate_job_only();
                }
            } else {
                // Stdout stayed open or stopped early; terminate the whole tree before reaping
                // the direct child so Unix PGID cannot be recycled while descendants live.
                self.child.terminate_and_reap();
            }
        } else {
            self.child.terminate_and_reap();
        }

        if let Some(handle) = self.stdout_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.control_forwarder.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        self.shutdown(false);
    }
}

struct StdioChannel<'a, 'b> {
    session: &'a mut StdioSession,
    events: &'a mut (dyn FnMut(Event) -> DriverResult<()> + 'b),
}

impl Channel for StdioChannel<'_, '_> {
    fn send(&mut self, frame: Value) -> DriverResult<()> {
        self.session.send(frame)
    }

    fn recv(&mut self, timeout: Duration) -> DriverResult<Input> {
        self.session.recv(timeout)
    }

    fn emit(&mut self, event: Event) -> DriverResult<()> {
        (self.events)(event)
    }
}

fn flush_retry(writer: &mut ChildStdin) -> std::io::Result<()> {
    loop {
        match writer.flush() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn read_ndjson_stream<R: Read>(mut reader: R, shared: Arc<SharedInbox>, max_line_bytes: usize) {
    let Ok(mut decoder) = AgentDecoder::new("acp", max_line_bytes) else {
        let _ = shared.push_stdout(StdoutEvent::Error("invalid_request"));
        shared.mark_stdout_closed(false);
        return;
    };

    let mut buf = [0u8; STDOUT_READ_CHUNK_BYTES];
    let mut reached_eof = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                reached_eof = true;
                for record in decoder.finish() {
                    if !deliver_record(&shared, record) {
                        break;
                    }
                }
                break;
            }
            Ok(n) => {
                let mut keep_going = true;
                for record in decoder.push(&buf[..n]) {
                    if !deliver_record(&shared, record) {
                        keep_going = false;
                        break;
                    }
                }
                if !keep_going {
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = shared.push_stdout(StdoutEvent::Error("io_error"));
                break;
            }
        }
    }

    shared.mark_stdout_closed(reached_eof);
}

fn deliver_record(shared: &SharedInbox, record: Option<String>) -> bool {
    let Some(line) = record else {
        let _ = shared.push_stdout(StdoutEvent::Error("frame_too_large"));
        return false;
    };
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
        // Skip non-JSON diagnostic lines without logging or leaking child output.
        return true;
    };
    shared.push_stdout(StdoutEvent::Message(value))
}

fn forward_controls_loop(
    controls: Receiver<Input>,
    shared: Arc<SharedInbox>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match controls.recv_timeout(CONTROL_POLL_INTERVAL) {
            Ok(input) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                shared.push_control(input);
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}
