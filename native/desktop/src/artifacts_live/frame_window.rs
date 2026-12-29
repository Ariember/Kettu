//! Interactive artifact previews and one-shot document capture.
pub(super) mod protocol;
#[cfg(test)]
mod tests;

pub(super) use crate::servo_surface::WindowGuard;
use crate::{inline_surface::Surface, servo_protocol::Shell, servo_surface::Protocol};
pub(super) use protocol::ArtifactFrameEvent;
pub(crate) use protocol::CapturedPng;

type EventRx = async_channel::Receiver<ArtifactFrameEvent>;

pub(crate) const fn supports_native_frame_window() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
}

const ARTIFACT: Protocol<ArtifactFrameEvent> = Protocol {
    shell: Shell::Artifact,
    validate: protocol::validate_open_inputs,
    parse: protocol::parse_frame_web_message,
    encode: Some(protocol::encode_host_tell),
    closed: || ArtifactFrameEvent::Closed,
    error: ArtifactFrameEvent::Error,
    terminal: |event| {
        matches!(
            event,
            ArtifactFrameEvent::Closed | ArtifactFrameEvent::Error(_)
        )
    },
    capacity: 64,
};

pub(super) fn open(
    document: String,
    bridge_token: String,
    surface: Surface,
) -> Result<(WindowGuard, EventRx), &'static str> {
    WindowGuard::open(&ARTIFACT, document, bridge_token, surface)
}

pub(crate) fn capture_png(
    document: String,
    width: u32,
    height: u32,
    _zh: bool,
) -> Result<CapturedPng, &'static str> {
    protocol::validate_capture_document(&document)?;
    let size = protocol::clamp_capture_dimensions(width, height);
    let png = crate::servo_surface::capture(document, size)?;
    protocol::validate_capture_png(png, size)
}
