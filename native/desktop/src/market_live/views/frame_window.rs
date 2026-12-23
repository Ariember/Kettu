//! Custom plugin HTML windows use WebView2 on Windows and a private WebKit process on macOS and Linux.

pub(super) mod protocol;
#[cfg(windows)]
mod win;

pub(super) use protocol::FrameWindowEvent;

pub(super) const fn supports_native_frame_window() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "macos"))
}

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
) -> Result<(WindowGuard, async_channel::Receiver<FrameWindowEvent>), &'static str> {
    crate::web_surface::open(
        title,
        document,
        bridge_token,
        crate::web_surface::Protocol {
            validate: protocol::validate_open_inputs,
            parse: protocol::parse_frame_web_message,
            encode: Some(protocol::encode_host_tell),
            closed: || FrameWindowEvent::Closed,
            error: FrameWindowEvent::Error,
        },
    )
}
