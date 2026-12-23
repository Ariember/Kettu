//! Native X11 window unmap/map helpers for Linux close-to-tray support.
//!
//! Wayland compositors do not permit unmapped client surfaces to unilaterally
//! self-raise without tearing down compositor state; `hide_native_window`
//! returns `false` on Wayland so the caller falls back to `minimize_window()`.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::{connection::Connection as _, protocol::xproto::ConnectionExt as _};

fn x11_window_id(window: &Window) -> Option<u32> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok().filter(|&id| id != 0),
        _ => None,
    }
}

pub(super) fn is_wayland_window(window: &Window) -> bool {
    matches!(
        HasWindowHandle::window_handle(window).map(|h| h.as_raw()),
        Ok(RawWindowHandle::Wayland(_))
    )
}

/// Unmaps the X11 window so it disappears from the pager/taskbar while GPUI and
/// the local agent host continue running. Returns `false` on Wayland or error.
pub(super) fn hide_native_window(window: &Window) -> bool {
    let Some(win_id) = x11_window_id(window) else {
        return false;
    };
    let Ok((conn, _)) = x11rb::connect(None) else {
        return false;
    };
    conn.unmap_window(win_id).is_ok() && conn.flush().is_ok()
}

/// Re-maps an X11 window hidden to the tray before GPUI activates it.
pub(super) fn show_native_window(window: &Window) {
    let Some(win_id) = x11_window_id(window) else {
        return;
    };
    if let Ok((conn, _)) = x11rb::connect(None) {
        let _ = conn.map_window(win_id);
        let _ = conn.flush();
    }
}
