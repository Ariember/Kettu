//! Deterministic keepalive and message-acknowledgement state machines mirroring
//! `src/shared/remote/keepalive.ts` and `src/shared/remote/acks.ts`.
//!
//! All timing is driven by caller-supplied monotonic millisecond timestamps so
//! the broker can schedule exact wakeups with zero background threads.

use super::protocol::BYTES_PER_FRAME;

/// Idle direct/SSH keepalive: 10s quiet -> ping -> 5s answer;
/// waiting on request: 2s quiet -> ping -> 3s answer.
pub const DIRECT_WAITING_QUIET_MS: u64 = 2_000;
pub const DIRECT_WAITING_ANSWER_MS: u64 = 3_000;

/// Relay waiting-for-request keepalive: 3s quiet -> ping -> +2s early compare -> 6s answer.
pub const RELAY_WAITING_QUIET_MS: u64 = 3_000;
pub const RELAY_WAITING_EARLY_COMPARE_MS: u64 = 2_000;
pub const RELAY_WAITING_ANSWER_MS: u64 = 6_000;

/// Number of received messages that triggers an immediate `ack`.
pub const ACK_EVERY: u64 = 32;
/// Number of received stream bytes that triggers an immediate `ack` (4 Noise frames).
pub const ACK_BYTES: usize = 4 * BYTES_PER_FRAME;
/// Maximum delay (ms) before flushing a pending `ack`.
pub const ACK_MS: u64 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepaliveTimings {
    pub quiet_ms: u64,
    pub answer_ms: u64,
    pub waiting_quiet_ms: Option<u64>,
    pub waiting_answer_ms: Option<u64>,
    pub waiting_early_compare_ms: Option<u64>,
}

impl KeepaliveTimings {
    pub const DEVICE_DIRECT: Self = Self {
        quiet_ms: 10_000,
        answer_ms: 5_000,
        waiting_quiet_ms: Some(DIRECT_WAITING_QUIET_MS),
        waiting_answer_ms: Some(DIRECT_WAITING_ANSWER_MS),
        waiting_early_compare_ms: None,
    };

    pub const DEVICE_RELAY: Self = Self {
        quiet_ms: 10_000,
        answer_ms: 5_000,
        waiting_quiet_ms: Some(RELAY_WAITING_QUIET_MS),
        waiting_answer_ms: Some(RELAY_WAITING_ANSWER_MS),
        waiting_early_compare_ms: Some(RELAY_WAITING_EARLY_COMPARE_MS),
    };

    pub const HOST: Self = Self {
        quiet_ms: 15_000,
        answer_ms: 5_000,
        waiting_quiet_ms: None,
        waiting_answer_ms: None,
        waiting_early_compare_ms: None,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepaliveAction {
    None,
    SendPing,
    EarlyCompare,
    Silent,
}

#[derive(Debug, Clone)]
pub struct KeepaliveState {
    timings: KeepaliveTimings,
    heard_at_ms: u64,
    pinged_at_ms: Option<u64>,
    ping_answer_ms: u64,
    ping_early_compare_ms: Option<u64>,
    early_compared: bool,
    waiting: bool,
    waiting_since_ms: Option<u64>,
    stopped: bool,
}

impl KeepaliveState {
    pub fn new(timings: KeepaliveTimings, now_ms: u64) -> Self {
        Self {
            timings,
            heard_at_ms: now_ms,
            pinged_at_ms: None,
            ping_answer_ms: 0,
            ping_early_compare_ms: None,
            early_compared: false,
            waiting: false,
            waiting_since_ms: None,
            stopped: false,
        }
    }

    pub fn ping_pending(&self) -> bool {
        self.pinged_at_ms.is_some()
    }

    /// Records any inbound traffic from the peer; returns measured RTT if a ping was pending.
    pub fn heard(&mut self, now_ms: u64) -> Option<u64> {
        self.heard_at_ms = now_ms;
        let pinged = self.pinged_at_ms.take()?;
        self.ping_early_compare_ms = None;
        self.early_compared = false;
        Some(now_ms.saturating_sub(pinged))
    }

    /// Switches between idle timings and shorter waiting-for-request timings.
    pub fn set_waiting(&mut self, waiting: bool, now_ms: u64) {
        if self.waiting == waiting {
            return;
        }
        self.waiting = waiting;
        self.waiting_since_ms = waiting.then_some(now_ms);
    }

    /// Requests an immediate ping if one is not already outstanding.
    pub fn ping_now(&mut self, now_ms: u64) -> bool {
        if self.stopped || self.ping_pending() {
            return false;
        }
        self.arm_ping(now_ms);
        true
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Advances keepalive timers against `now_ms`, returning the next action to perform.
    pub fn poll(&mut self, now_ms: u64) -> KeepaliveAction {
        if self.stopped {
            return KeepaliveAction::None;
        }
        if let Some(pinged_at) = self.pinged_at_ms {
            let elapsed = now_ms.saturating_sub(pinged_at);
            if elapsed >= self.ping_answer_ms {
                self.stopped = true;
                return KeepaliveAction::Silent;
            }
            if let Some(early_ms) = self.ping_early_compare_ms
                && !self.early_compared
                && elapsed >= early_ms
            {
                self.early_compared = true;
                return KeepaliveAction::EarlyCompare;
            }
            return KeepaliveAction::None;
        }
        if now_ms >= self.next_ping_at_ms() {
            self.arm_ping(now_ms);
            return KeepaliveAction::SendPing;
        }
        KeepaliveAction::None
    }

    /// Returns the next monotonic timestamp (ms) when `poll` has work to do.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        if self.stopped {
            return None;
        }
        if let Some(pinged_at) = self.pinged_at_ms {
            if let Some(early_ms) = self.ping_early_compare_ms
                && !self.early_compared
            {
                return Some(pinged_at.saturating_add(early_ms));
            }
            return Some(pinged_at.saturating_add(self.ping_answer_ms));
        }
        Some(self.next_ping_at_ms())
    }

    fn next_ping_at_ms(&self) -> u64 {
        let idle_at = self.heard_at_ms.saturating_add(self.timings.quiet_ms);
        if !self.waiting {
            return idle_at;
        }
        let Some(waiting_quiet) = self.timings.waiting_quiet_ms else {
            return idle_at;
        };
        let base = self
            .heard_at_ms
            .max(self.waiting_since_ms.unwrap_or(self.heard_at_ms));
        idle_at.min(base.saturating_add(waiting_quiet))
    }

    fn arm_ping(&mut self, now_ms: u64) {
        let answer_ms = if self.waiting {
            self.timings
                .waiting_answer_ms
                .unwrap_or(self.timings.answer_ms)
        } else {
            self.timings.answer_ms
        };
        let early_ms = if self.waiting {
            self.timings
                .waiting_early_compare_ms
                .filter(|&ms| ms > 0 && ms < answer_ms)
        } else {
            None
        };
        self.pinged_at_ms = Some(now_ms);
        self.ping_answer_ms = answer_ms;
        self.ping_early_compare_ms = early_ms;
        self.early_compared = false;
    }
}

/// Counts received session messages and schedules batched `{ type: "ack", received }` frames.
#[derive(Debug, Default, Clone)]
pub struct Acknowledger {
    count: u64,
    unacked: u64,
    unacked_bytes: usize,
    flush_at_ms: Option<u64>,
}

impl Acknowledger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn received(&self) -> u64 {
        self.count
    }

    /// Records one applied session message; returns `Some(count)` when an immediate ack is due.
    pub fn counted(&mut self, bytes: usize, now_ms: u64) -> Option<u64> {
        self.count = self.count.saturating_add(1);
        self.unacked = self.unacked.saturating_add(1);
        self.unacked_bytes = self.unacked_bytes.saturating_add(bytes);
        if self.unacked >= ACK_EVERY || self.unacked_bytes >= ACK_BYTES {
            return self.flush();
        }
        if self.flush_at_ms.is_none() {
            self.flush_at_ms = Some(now_ms.saturating_add(ACK_MS));
        }
        None
    }

    /// Flushes a deferred ack once `now_ms` reaches `flush_at_ms`.
    pub fn poll(&mut self, now_ms: u64) -> Option<u64> {
        let due = self.flush_at_ms?;
        if now_ms >= due { self.flush() } else { None }
    }

    /// Immediately flushes any unacknowledged count.
    pub fn flush(&mut self) -> Option<u64> {
        self.flush_at_ms = None;
        if self.unacked == 0 {
            return None;
        }
        self.unacked = 0;
        self.unacked_bytes = 0;
        Some(self.count)
    }

    /// Pauses pending ack timers across a transport drop while preserving `received()`.
    pub fn pause(&mut self) {
        self.flush_at_ms = None;
        self.unacked = 0;
        self.unacked_bytes = 0;
    }

    /// Resets the counter for a brand-new session.
    pub fn reset(&mut self) {
        self.pause();
        self.count = 0;
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.flush_at_ms
    }
}
