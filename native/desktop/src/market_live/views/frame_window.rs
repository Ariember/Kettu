//! Custom plugin HTML windows use WebView2 on Windows.

pub(super) mod protocol;
#[cfg(windows)]
mod win;

pub(crate) use protocol::FrameWindowEvent;

pub(super) const fn supports_native_frame_window() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
pub(crate) use win::{WindowGuard, open};
