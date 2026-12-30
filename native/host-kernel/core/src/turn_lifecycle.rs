//! Agent-independent prompt and cancellation transitions. The host keeps
//! the scalar state alongside the live turn so streaming reads need no FFI.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Turn {
    pub dispatched: bool,
    pub cancelling: bool,
    pub ended: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Prepare,
    Dispatch,
    Cancel { connected: bool },
    CancelFailed,
    CancelTimeout,
    Finish,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Ignore,
    Prepare,
    Send,
    Settle,
    Interrupt,
    Pending,
    Resume,
    Expire,
    Finish,
}

impl Turn {
    pub fn advance(&mut self, event: Event) -> Effect {
        if self.ended {
            return Effect::Ignore;
        }
        match event {
            Event::Finish => {
                self.ended = true;
                Effect::Finish
            }
            Event::Cancel { .. } if self.cancelling => Effect::Pending,
            Event::Cancel { connected } => {
                self.cancelling = true;
                if connected && self.dispatched {
                    Effect::Interrupt
                } else {
                    Effect::Settle
                }
            }
            Event::CancelFailed if self.cancelling && self.dispatched => {
                self.cancelling = false;
                Effect::Resume
            }
            Event::CancelTimeout if self.cancelling && self.dispatched => Effect::Expire,
            Event::CancelFailed | Event::CancelTimeout => Effect::Ignore,
            Event::Prepare | Event::Dispatch if self.cancelling => Effect::Settle,
            Event::Prepare => {
                self.dispatched = false;
                Effect::Prepare
            }
            Event::Dispatch if self.dispatched => Effect::Ignore,
            Event::Dispatch => {
                self.dispatched = true;
                Effect::Send
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Handoff<'a> {
    pub reason: &'a str,
    pub chosen: bool,
    pub chosen_inter_session: bool,
}

pub fn handoff(
    reason: &str,
    suppress_report: bool,
    ended_from_wait: bool,
    send_next: bool,
    send_next_inter_session: bool,
) -> Handoff<'_> {
    // Explicit stop_session wins the race with a successful prompt response.
    // A wait interruption, in contrast, completed the requested work.
    let reason = if suppress_report {
        "cancelled"
    } else if ended_from_wait && reason == "cancelled" {
        "end_turn"
    } else {
        reason
    };
    let ready = matches!(reason, "cancelled" | "end_turn");
    Handoff {
        reason,
        chosen: ready && send_next,
        chosen_inter_session: ready && send_next_inter_session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opening() -> Turn {
        Turn {
            dispatched: false,
            cancelling: false,
            ended: false,
        }
    }

    #[test]
    fn stop_during_attach_never_dispatches_a_late_prompt() {
        let mut turn = opening();
        assert_eq!(
            turn.advance(Event::Cancel { connected: true }),
            Effect::Settle
        );
        assert_eq!(turn.advance(Event::Dispatch), Effect::Settle);
        assert!(!turn.dispatched);
        assert_eq!(turn.advance(Event::Finish), Effect::Finish);
        assert_eq!(turn.advance(Event::Prepare), Effect::Ignore);
        assert_eq!(turn.advance(Event::Dispatch), Effect::Ignore);
    }

    #[test]
    fn failed_interrupt_allows_retry_but_late_failure_cannot_revive_a_turn() {
        let mut turn = opening();
        let stop = Event::Cancel { connected: true };
        assert_eq!(turn.advance(Event::Dispatch), Effect::Send);
        assert_eq!(turn.advance(Event::Dispatch), Effect::Ignore);
        assert_eq!(turn.advance(stop), Effect::Interrupt);
        assert_eq!(turn.advance(stop), Effect::Pending);
        assert_eq!(turn.advance(Event::CancelFailed), Effect::Resume);
        assert_eq!(turn.advance(Event::CancelTimeout), Effect::Ignore);
        assert_eq!(turn.advance(stop), Effect::Interrupt);
        assert_eq!(turn.advance(Event::CancelTimeout), Effect::Expire);
        assert_eq!(turn.advance(Event::Finish), Effect::Finish);
        for event in [
            Event::CancelFailed,
            Event::CancelTimeout,
            Event::Finish,
            stop,
        ] {
            assert_eq!(turn.advance(event), Effect::Ignore);
        }
    }

    #[test]
    fn retries_reopen_dispatch_and_disconnected_stop_settles_locally() {
        let mut turn = opening();
        assert_eq!(turn.advance(Event::Dispatch), Effect::Send);
        assert_eq!(turn.advance(Event::Prepare), Effect::Prepare);
        assert_eq!(turn.advance(Event::Dispatch), Effect::Send);
        assert_eq!(
            turn.advance(Event::Cancel { connected: false }),
            Effect::Settle
        );
    }

    #[test]
    fn explicit_stop_wins_wait_and_only_normal_or_cancelled_turns_handoff() {
        assert_eq!(
            handoff("end_turn", true, true, true, false).reason,
            "cancelled"
        );
        let wait = handoff("cancelled", false, true, false, true);
        assert_eq!(wait.reason, "end_turn");
        assert!(wait.chosen_inter_session && !wait.chosen);
        for reason in ["refusal", "max_tokens", "max_turn_requests"] {
            let next = handoff(reason, false, false, true, true);
            assert_eq!(next.reason, reason);
            assert!(!next.chosen && !next.chosen_inter_session);
        }
    }
}
