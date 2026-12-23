//! Interactive artifact windows use WebView2 on Windows and a private WebKit process on macOS and Linux.

pub(super) mod protocol;
#[cfg(windows)]
mod win;

pub(super) use protocol::ArtifactFrameEvent;
pub(crate) use protocol::CapturedPng;

pub(crate) const fn supports_native_frame_window() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
}

#[cfg(windows)]
pub(crate) use win::capture_png;
#[cfg(windows)]
pub(super) use win::{WindowGuard, open};

#[cfg(not(windows))]
pub(super) use crate::web_surface::WindowGuard;

#[cfg(not(windows))]
pub(super) fn open(
    title: String,
    document: String,
    bridge_token: String,
    _zh: bool,
) -> Result<(WindowGuard, async_channel::Receiver<ArtifactFrameEvent>), &'static str> {
    crate::web_surface::open(
        title,
        document,
        bridge_token,
        crate::web_surface::Protocol {
            validate: protocol::validate_open_inputs,
            parse: protocol::parse_frame_web_message,
            encode: Some(protocol::encode_host_tell),
            closed: || ArtifactFrameEvent::Closed,
            error: ArtifactFrameEvent::Error,
        },
    )
}

#[cfg(not(windows))]
pub(crate) fn capture_png(
    document: String,
    width: u32,
    height: u32,
    _zh: bool,
) -> Result<CapturedPng, &'static str> {
    protocol::validate_capture_document(&document)?;
    let size = protocol::clamp_capture_dimensions(width, height);
    let png_bytes = crate::web_surface::capture(document, size)?;
    if png_bytes.len() > protocol::MAX_CAPTURE_PNG_BYTES
        || protocol::parse_png_dimensions(&png_bytes) != Some(size)
    {
        return Err(protocol::ERR_REQUEST_FAILED);
    }
    Ok(CapturedPng {
        png_bytes,
        width: size.0,
        height: size.1,
    })
}
