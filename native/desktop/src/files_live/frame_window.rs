//! Isolated file preview windows use WebView2 on Windows and a private WebKit process on macOS
//! and Linux.

pub(super) mod protocol;
#[cfg(windows)]
mod win;

pub(crate) use protocol::PreviewWindowEvent;

#[cfg(windows)]
pub(crate) use win::{WindowGuard, open};

#[cfg(not(windows))]
pub(crate) use crate::web_surface::WindowGuard;

#[cfg(not(windows))]
pub(crate) fn open(
    title: String,
    document: String,
    bridge_token: String,
    _zh: bool,
) -> Result<(WindowGuard, async_channel::Receiver<PreviewWindowEvent>), &'static str> {
    crate::web_surface::open(
        title,
        document,
        bridge_token,
        crate::web_surface::Protocol {
            validate: protocol::validate_open_inputs,
            parse: protocol::parse_webkit_message,
            encode: Some(protocol::encode_host_tell),
            closed: || PreviewWindowEvent::Closed,
            error: PreviewWindowEvent::Error,
        },
    )
}
