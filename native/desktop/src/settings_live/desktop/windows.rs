//! Keep the GPUI window and AgentHost alive while the user works from the tray.
mod badge;
mod hook;

use crate::{
    Page, Workbench,
    settings::{AppIcon, TrayStyle},
};
use gpui::{Context, Task, Window};
use image::RgbaImage;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    },
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
            Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            CreateIconIndirect, DestroyIcon, HICON, ICONINFO, IsIconic, IsWindowVisible, SW_HIDE,
            SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        },
    },
};

pub(crate) fn native_hwnd(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

pub(crate) fn show_native_window(window: &Window) {
    if let Some(hwnd) = native_hwnd(window) {
        unsafe {
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(hwnd);
        }
    }
}

pub(crate) fn hide_native_window(window: &Window) {
    if let Some(hwnd) = native_hwnd(window) {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

fn bgra([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let premultiply = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
    [premultiply(b), premultiply(g), premultiply(r), a]
}

/// The caller owns the returned HICON and must release it with DestroyIcon.
pub(crate) fn windows_icon(image: &RgbaImage) -> Result<HICON, String> {
    let (width, height) = image.dimensions();
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return Err("invalid_icon_size".into());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // Top-down 32-bit DIB scanlines have no extra padding. CreateIconIndirect
    // copies both bitmaps, so neither GDI object needs to outlive this call.
    unsafe {
        let mut data = ptr::null_mut();
        let color = CreateDIBSection(
            ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut data,
            ptr::null_mut(),
            0,
        );
        if color.is_null() {
            return Err("create_color_bitmap".into());
        }
        if data.is_null() {
            DeleteObject(color);
            return Err("allocate_color_bitmap".into());
        }
        let dest =
            std::slice::from_raw_parts_mut(data.cast::<[u8; 4]>(), (width * height) as usize);
        for (pixel, source) in dest.iter_mut().zip(image.pixels()) {
            *pixel = bgra(source.0);
        }
        let mask = CreateBitmap(width as i32, height as i32, 1, 1, ptr::null());
        if mask.is_null() {
            DeleteObject(color);
            return Err("create_mask_bitmap".into());
        }
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: 1,
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        DeleteObject(mask);
        DeleteObject(color);
        if icon.is_null() {
            Err("create_icon".into())
        } else {
            Ok(icon)
        }
    }
}

#[derive(Clone)]
struct IconSpec {
    style: Option<TrayStyle>,
    color: String,
    app: AppIcon,
    dark: bool,
    artwork: Option<std::sync::Arc<RgbaImage>>,
}

impl IconSpec {
    fn matches(&self, app: &Workbench) -> bool {
        self.dark == app.theme.dark
            && self.app == app.settings.app_icon_style
            && self.style == app.settings.tray_icon_style
            && self.color == app.settings.tray_icon_color
            && match (&self.artwork, app.settings.theme_tray(app.theme.dark)) {
                (None, None) => true,
                (Some(applied), Some(current)) => std::sync::Arc::ptr_eq(applied, &current),
                _ => false,
            }
    }
}

#[derive(Default)]
pub(in crate::settings_live) struct Tray {
    hook: Option<hook::Hook>,
    hook_failed: bool,
    events: Option<Task<()>>,
    requested: Option<IconSpec>,
    drawing: Option<Task<()>>,
    visible: bool,
    login_hidden: bool,
    badge: badge::State,
}

impl Tray {
    pub(super) fn new(login_hidden: bool) -> Self {
        Self {
            login_hidden,
            ..Self::default()
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.visible
    }

    fn remove(&mut self, hwnd: HWND) -> bool {
        self.drawing = None;
        self.requested = None;
        if self.visible {
            let ok = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd)) != 0 };
            self.visible = false;
            ok
        } else {
            true
        }
    }

    fn install(&mut self, hwnd: HWND, rgba: &RgbaImage) -> Result<(), String> {
        let icon = windows_icon(rgba)?;
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = hook::CALLBACK;
        data.hIcon = icon;
        data.szTip = {
            let mut tip = [0; 128];
            for (slot, ch) in tip.iter_mut().zip("Kettu".encode_utf16()) {
                *slot = ch;
            }
            tip
        };
        let action = if self.visible { NIM_MODIFY } else { NIM_ADD };
        let ok = unsafe { Shell_NotifyIconW(action, &data) != 0 };
        unsafe { DestroyIcon(icon) };
        if !ok {
            self.visible = false;
            return Err("tray_registration".into());
        }
        self.visible = true;
        Ok(())
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: hook::ICON_ID,
        ..Default::default()
    }
}

impl Workbench {
    fn handle_tray_action(
        &mut self,
        action: hook::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use hook::Action;
        match action {
            Action::Recreate => {
                let tray = &mut self.live_settings.desktop.tray;
                tray.drawing = None;
                tray.requested = None;
                tray.visible = false;
                tray.badge.invalidate();
            }
            Action::Sound => {
                self.settings.notify_sound = !self.settings.notify_sound;
                self.sync_live_settings(cx);
            }
            _ => {
                show_native_window(window);
                window.activate_window();
                match action {
                    Action::Quit => {
                        if self.can_quit_window(window, cx) {
                            window.remove_window();
                        }
                    }
                    Action::NewSession => {
                        self.new_session(self.new_session_shortcut_project(), window, cx)
                    }
                    Action::Settings => self.navigate(Page::Settings, window, cx),
                    Action::Usage => self.navigate(Page::Usage, window, cx),
                    Action::Routines => self.navigate(Page::Routines, window, cx),
                    Action::Artifacts => self.navigate(Page::Artifacts, window, cx),
                    Action::Marketplace => self.navigate(Page::Marketplace, window, cx),
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    fn attach_tray_hook(&mut self, hwnd: HWND, window: &mut Window, cx: &mut Context<Self>) {
        let tray = &mut self.live_settings.desktop.tray;
        let Some((hook, receive)) = hook::Hook::attach(hwnd) else {
            tray.hook_failed = true;
            self.notice(
                self.theme.tr(
                    "Could not add the notification area icon.",
                    "无法添加通知区域图标。",
                ),
                cx,
            );
            return;
        };
        tray.hook = Some(hook);
        tray.events = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(action) = receive.recv().await {
                if !matches!(
                    cx.update(|window, cx| this
                        .update(cx, |this, cx| this.handle_tray_action(action, window, cx))),
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        }));
    }

    fn finish_tray_icon(
        &mut self,
        image: Result<RgbaImage, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = native_hwnd(window) else {
            return;
        };
        let hide = self.background_on_close() && !window.is_window_active();
        let tray = &mut self.live_settings.desktop.tray;
        tray.drawing = None;
        if !self.settings.tray_icon_visible || tray.hook.is_none() {
            return;
        }
        let at_login = std::mem::take(&mut tray.login_hidden);
        if image
            .and_then(|pixels| tray.install(hwnd, &pixels))
            .is_err()
        {
            if unsafe { IsWindowVisible(hwnd) == 0 } {
                show_native_window(window);
            }
            self.notice(
                self.theme.tr(
                    "Could not update the notification area icon.",
                    "无法更新通知区域图标。",
                ),
                cx,
            );
        } else if at_login && hide {
            hide_native_window(window);
        }
    }

    pub(super) fn sync_windows_indicators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_settings.loaded() || !self.system_notifications_available() {
            return;
        }
        let Some(hwnd) = native_hwnd(window) else {
            return;
        };
        if self.live_settings.desktop.tray.hook.is_none()
            && !self.live_settings.desktop.tray.hook_failed
        {
            self.attach_tray_hook(hwnd, window, cx);
        }
        self.sync_windows_badge(hwnd, cx);
        let matches = self
            .live_settings
            .desktop
            .tray
            .requested
            .as_ref()
            .is_some_and(|spec| spec.matches(self));
        let tray = &mut self.live_settings.desktop.tray;
        let Some(hook) = &tray.hook else { return };
        hook.update(self.theme.zh, self.settings.notify_sound);
        if !self.settings.tray_icon_visible {
            tray.login_hidden = false;
            if tray.requested.is_some() || tray.visible {
                if unsafe { IsWindowVisible(hwnd) == 0 } {
                    show_native_window(window);
                }
                if !tray.remove(hwnd) {
                    self.notice(
                        self.theme.tr(
                            "Could not remove the notification area icon.",
                            "无法移除通知区域图标。",
                        ),
                        cx,
                    );
                }
            }
            return;
        }
        if matches {
            return;
        }
        let spec = IconSpec {
            style: self.settings.tray_icon_style,
            color: self.settings.tray_icon_color.clone(),
            app: self.settings.app_icon_style,
            dark: self.theme.dark,
            artwork: self.settings.theme_tray(self.theme.dark),
        };
        tray.requested = Some(spec.clone());
        let work = cx.background_executor().spawn(async move {
            if let Some(image) = spec.artwork {
                Ok((*image).clone())
            } else {
                TrayStyle::rgba(spec.style, &spec.color, spec.app, spec.dark)
            }
        });
        tray.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let image = work.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| this.finish_tray_icon(image, window, cx))
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_icon_converts_transparent_and_partial_pixels_to_premultiplied_bgra() {
        assert_eq!(bgra([255, 64, 32, 128]), [16, 32, 128, 128]);
        assert_eq!(bgra([255, 255, 255, 0]), [0; 4]);
        assert_eq!(bgra([9, 130, 255, 255]), [255, 130, 9, 255]);
        assert!(windows_icon(&RgbaImage::new(0, 0)).is_err());
        let icon = windows_icon(&RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([11, 22, 33, 255]),
        ))
        .unwrap();
        assert_ne!(unsafe { DestroyIcon(icon) }, 0);
    }
}
