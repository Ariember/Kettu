use kettu_host_core::turn_lifecycle::{Effect, Event, Turn, handoff};
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[napi(object, object_from_js = false)]
pub struct NativeTurnTransition {
    pub effect: String,
    pub dispatched: bool,
    pub cancelling: bool,
    pub ended: bool,
}

#[napi]
pub fn advance_turn(
    event: String,
    dispatched: bool,
    cancelling: bool,
    ended: bool,
    connected: bool,
) -> Result<NativeTurnTransition> {
    let event = match event.as_str() {
        "prepare" => Event::Prepare,
        "dispatch" => Event::Dispatch,
        "cancel" => Event::Cancel { connected },
        "cancelFailed" => Event::CancelFailed,
        "cancelTimeout" => Event::CancelTimeout,
        "finish" => Event::Finish,
        _ => return Err(Error::new(napi::Status::InvalidArg, "Unknown turn event")),
    };
    let mut turn = Turn {
        dispatched,
        cancelling,
        ended,
    };
    let effect = match turn.advance(event) {
        Effect::Ignore => "ignore",
        Effect::Prepare => "prepare",
        Effect::Send => "send",
        Effect::Settle => "settle",
        Effect::Interrupt => "interrupt",
        Effect::Pending => "pending",
        Effect::Resume => "resume",
        Effect::Expire => "expire",
        Effect::Finish => "finish",
    };
    Ok(NativeTurnTransition {
        effect: effect.into(),
        dispatched: turn.dispatched,
        cancelling: turn.cancelling,
        ended: turn.ended,
    })
}

#[napi(object, object_from_js = false)]
pub struct NativeTurnHandoff {
    pub reason: String,
    pub chosen: bool,
    pub chosen_inter_session: bool,
}

#[napi]
pub fn turn_handoff(
    reason: String,
    suppress_report: bool,
    ended_from_wait: bool,
    send_next: bool,
    send_next_inter_session: bool,
) -> NativeTurnHandoff {
    let next = handoff(
        &reason,
        suppress_report,
        ended_from_wait,
        send_next,
        send_next_inter_session,
    );
    NativeTurnHandoff {
        reason: next.reason.to_owned(),
        chosen: next.chosen,
        chosen_inter_session: next.chosen_inter_session,
    }
}
