//! Interactive artifact windows use WebView2 on Windows.

pub(super) mod protocol;
#[cfg(windows)]
mod win;

pub(super) use protocol::ArtifactFrameEvent;
pub(crate) use protocol::CapturedPng;

pub(crate) const fn supports_native_frame_window() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
pub(crate) use win::capture_png;
#[cfg(windows)]
pub(super) use win::{WindowGuard, open};
