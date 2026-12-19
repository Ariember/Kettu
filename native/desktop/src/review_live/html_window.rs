//! Isolated native Tier-2 GenUI HTML/SVG/Canvas card window.
//!
//! Only available on Windows via an isolated InPrivate WebView2 window; other
//! platforms return `Err("unsupported_op")` so callers retain text fallback.

#[cfg_attr(not(windows), allow(dead_code))]
mod protocol;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub(super) use win::{WindowGuard, open};

#[cfg(not(windows))]
#[derive(Debug)]
pub(super) struct WindowGuard {
    _private: (),
}

#[cfg(not(windows))]
impl Drop for WindowGuard {
    fn drop(&mut self) {}
}

#[cfg(not(windows))]
type EventRx = async_channel::Receiver<Result<String, &'static str>>;

#[cfg(not(windows))]
pub(super) fn open(
    document: String,
    bridge_token: String,
    zh: bool,
) -> Result<(WindowGuard, EventRx), &'static str> {
    let _ = (document, bridge_token, zh);
    Err(protocol::ERR_UNSUPPORTED_OP)
}
