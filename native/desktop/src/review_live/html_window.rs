//! Isolated interactive cards and read-only decision previews.
mod protocol;
#[cfg(test)]
mod tests;

pub(super) use crate::servo_surface::WindowGuard;
use crate::{inline_surface::Surface, servo_protocol::Shell, servo_surface::Protocol};

type Event = Result<String, &'static str>;
type EventRx = async_channel::Receiver<Event>;

pub(super) fn resize_height(message: &str) -> Option<u16> {
    if message.len() > 64 {
        return None;
    }
    let data: serde_json::Value = serde_json::from_str(message).ok()?;
    if data.as_object()?.len() != 2 || data.get("kind")? != "resize" {
        return None;
    }
    let height = data.get("height")?.as_u64()?;
    (160..=808).contains(&height).then_some(height as u16)
}

const CARD: Protocol<Event> = Protocol {
    shell: Shell::Card,
    validate: protocol::validate_open_inputs,
    parse: |source, current, wire, token| {
        protocol::parse_web_message(source, current, wire, token).map(Ok)
    },
    encode: None,
    closed: || Ok(protocol::CANCEL_JSON.to_owned()),
    error: Err,
    terminal: |event| !matches!(event, Ok(message) if resize_height(message).is_some()),
    capacity: 32,
};

pub(super) fn open(
    document: String,
    bridge_token: String,
) -> Result<(WindowGuard, EventRx), &'static str> {
    WindowGuard::open(&CARD, document, bridge_token, Surface::default())
}

pub(crate) fn render_decision_html_png(
    document: String,
    width: u32,
    height: u32,
    zh: bool,
) -> Result<crate::artifacts_live::frame_window::CapturedPng, &'static str> {
    crate::artifacts_live::frame_window::capture_png(document, width, height, zh)
}
