//! Taskbar overlay pixels come from the same rasterizer as the Electron build.
use crate::Workbench;
use gpui::Context;
use image::RgbaImage;
use std::ptr;
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::{
            Shell::{ITaskbarList3, TaskbarList},
            WindowsAndMessaging::HICON,
        },
    },
    core::PCWSTR,
};
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

const FRAME: usize = 32 * 32 * 4;
const BADGES: &[u8; FRAME * 10] = include_bytes!(concat!(env!("OUT_DIR"), "/taskbar.rgba"));

fn pixels(count: u32) -> Option<RgbaImage> {
    let start = count.min(10).checked_sub(1)? as usize * FRAME;
    RgbaImage::from_raw(32, 32, BADGES[start..start + FRAME].to_vec())
}

fn update(hwnd: usize, count: u32) -> Result<(), ()> {
    let icon = pixels(count)
        .as_ref()
        .map(super::windows_icon)
        .transpose()
        .map_err(|_| ())?
        .unwrap_or(ptr::null_mut());
    let description: Vec<_> = count.to_string().encode_utf16().chain([0]).collect();
    // A worker can run several requests over its lifetime. Match every successful
    // COM initialization on this thread and release the shell interface first.
    let result = unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .and_then(|_| {
                let call = (|| {
                    let taskbar: ITaskbarList3 =
                        CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
                    taskbar.HrInit()?;
                    taskbar.SetOverlayIcon(
                        HWND(hwnd as _),
                        HICON(icon),
                        PCWSTR(description.as_ptr()),
                    )
                })();
                CoUninitialize();
                call
            })
    };
    if !icon.is_null() {
        unsafe { DestroyIcon(icon) };
    }
    result.map_err(|_| ())
}

pub(super) struct State {
    requested: Option<u32>,
    busy: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            requested: Some(0),
            busy: false,
        }
    }
}

impl State {
    pub(super) fn invalidate(&mut self) {
        self.requested = None;
    }

    fn begin(&mut self, count: u32) -> bool {
        if self.busy || self.requested == Some(count) {
            return false;
        }
        self.requested = Some(count);
        self.busy = true;
        true
    }
}

impl Workbench {
    pub(super) fn sync_windows_badge(
        &mut self,
        hwnd: windows_sys::Win32::Foundation::HWND,
        cx: &mut Context<Self>,
    ) {
        let count = self.host_notification_badge();
        if !self.live_settings.desktop.tray.badge.begin(count) {
            return;
        }
        let raw = hwnd as usize;
        let work = cx
            .background_executor()
            .spawn(async move { update(raw, count) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.live_settings.desktop.tray.badge.busy = false;
                if result.is_err() {
                    this.notice(
                        this.theme.tr(
                            "Could not update the taskbar badge.",
                            "无法更新任务栏角标。",
                        ),
                        cx,
                    );
                }
                // An event may have arrived while the shell was processing this request.
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_clears_at_zero_and_caps_at_nine_plus() {
        assert!(pixels(0).is_none());
        assert_ne!(pixels(1), pixels(9));
        assert_ne!(pixels(9), pixels(10));
        assert_eq!(pixels(10), pixels(u32::MAX));
    }

    #[test]
    fn overlay_changes_serialize_and_reapply_after_explorer_restarts() {
        let mut badge = State::default();
        assert!(!badge.begin(0));
        assert!(badge.begin(2));
        assert!(!badge.begin(3));
        badge.busy = false;
        assert!(badge.begin(3));
        badge.busy = false;
        assert!(!badge.begin(3));
        badge.invalidate();
        assert!(badge.begin(3));
        badge.busy = false;
        assert!(badge.begin(0));
    }
}
