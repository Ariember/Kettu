//! Custom plugin views and file previews share the isolated plugin shell.
pub(super) mod protocol;
#[cfg(test)]
mod tests;

pub(crate) use crate::servo_surface::WindowGuard;
use crate::{inline_surface::Surface, servo_protocol::Shell, servo_surface::Protocol};
pub(crate) use protocol::FrameWindowEvent;

type EventRx = async_channel::Receiver<FrameWindowEvent>;

pub(super) const fn supports_native_frame_window() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
}

const PLUGIN: Protocol<FrameWindowEvent> = Protocol {
    shell: Shell::Plugin,
    validate: protocol::validate_open_inputs,
    parse: protocol::parse_frame_web_message,
    encode: Some(protocol::encode_host_tell),
    closed: || FrameWindowEvent::Closed,
    error: FrameWindowEvent::Error,
    terminal: |event| matches!(event, FrameWindowEvent::Closed | FrameWindowEvent::Error(_)),
    capacity: 512,
};

pub(crate) fn open(
    document: String,
    bridge_token: String,
    surface: Surface,
) -> Result<(WindowGuard, EventRx), &'static str> {
    WindowGuard::open(&PLUGIN, document, bridge_token, surface)
}
