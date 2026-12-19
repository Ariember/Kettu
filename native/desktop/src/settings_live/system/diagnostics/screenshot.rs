//! Explicit local-only report attachment. Capture the foreground GPUI client
//! area, never the display. Neither an IPC request nor a file can select HWND.
use crate::{
    Workbench,
    actions::Overlay,
    composer::ImagePreview,
    settings::{SectionId, SubPage},
    settings_live::native_hwnd,
};
use gpui::{Context, PromptButton, PromptLevel, Window};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use std::{
    mem::size_of,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GdiFlush, SelectObject,
    },
    Storage::Xps::{PW_CLIENTONLY, PrintWindow},
    UI::WindowsAndMessaging::{
        GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    },
};

// Leave space for the request's other fields in the 7 MiB host input frame.
const MAX_PNG: usize = 5 * 1024 * 1024 / 4 * 3;
const PW_RENDERFULLCONTENT: u32 = 2;

#[derive(Default)]
pub(crate) enum Choice {
    #[default]
    Off,
    Pending(Arc<AtomicBool>),
    Ready {
        image: ImagePreview,
        encoded: Arc<str>,
        accepted: bool,
    },
}

impl Drop for Choice {
    fn drop(&mut self) {
        if let Self::Pending(active) = self {
            active.store(false, Ordering::Release);
        }
    }
}

impl Choice {
    pub(crate) fn checked(&self) -> bool {
        !matches!(self, Self::Off)
    }

    pub(crate) fn confirmed(&self) -> Option<&Arc<str>> {
        match self {
            Self::Ready {
                encoded,
                accepted: true,
                ..
            } => Some(encoded),
            _ => None,
        }
    }

    pub(crate) fn ready_to_prepare(&self) -> bool {
        !self.checked() || self.confirmed().is_some()
    }

    pub(crate) fn preview(&self) -> Option<&ImagePreview> {
        match self {
            Self::Ready { image, .. } => Some(image),
            _ => None,
        }
    }

    pub(crate) fn accept(&mut self, seen: &Arc<[u8]>) {
        if let Self::Ready {
            image, accepted, ..
        } = self
            && Arc::ptr_eq(image.bytes(), seen)
        {
            *accepted = true;
        }
    }

    fn pending(&self, target: &Arc<AtomicBool>) -> bool {
        matches!(self, Self::Pending(active) if Arc::ptr_eq(active, target) && active.load(Ordering::Acquire))
    }
}

fn frame_len(width: i32, height: i32) -> Option<usize> {
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return None;
    }
    let pixels = width as usize * height as usize;
    (pixels <= 12_000_000).then_some(pixels * 4)
}

fn encode_frame(mut bgra: Vec<u8>, width: i32, height: i32) -> Option<Choice> {
    if frame_len(width, height)? != bgra.len() {
        return None;
    }
    // Some GPU or protected windows cannot be printed through GDI. A uniform
    // frame is a failed capture, never a reason to read the desktop instead.
    let first = [bgra[0], bgra[1], bgra[2]];
    let mut varied = false;
    for pixel in bgra.as_chunks_mut::<4>().0 {
        varied |= pixel[..3] != first;
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    if !varied {
        return None;
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&bgra, width as u32, height as u32, ExtendedColorType::Rgba8)
        .ok()?;
    if png.len() > MAX_PNG {
        return None;
    }
    let encoded = Arc::from(crate::base64::encode_base64(&png));
    let image = ImagePreview::from_bytes(Arc::from(png))?;
    Some(Choice::Ready {
        image,
        encoded,
        accepted: false,
    })
}

fn own_visible_client(hwnd: HWND, active: &AtomicBool) -> Option<(i32, i32)> {
    if !active.load(Ordering::Acquire) || hwnd.is_null() {
        return None;
    }
    let mut pid = 0;
    let mut rect = RECT::default();
    // SAFETY: the HWND was obtained from the current GPUI window. The API
    // validates the handle and writes to stack allocations of the stated type.
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut pid) == 0
            || pid != std::process::id()
            || GetForegroundWindow() != hwnd
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || GetClientRect(hwnd, &mut rect) == 0
        {
            return None;
        }
    }
    Some((
        rect.right.checked_sub(rect.left)?,
        rect.bottom.checked_sub(rect.top)?,
    ))
}

fn capture(hwnd: usize, active: &AtomicBool) -> Option<Choice> {
    let hwnd = hwnd as HWND;
    let (width, height) = own_visible_client(hwnd, active)?;
    let len = frame_len(width, height)?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = null_mut();
    // SAFETY: GDI owns the tightly packed top-down 32-bit DIB. It is selected
    // only in this private memory DC. Flush before reading initialized pixels,
    // then release both handles on every exit, including failed captures.
    let pixels = unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        let mut pixels = None;
        if !old.is_null() && old as isize != -1 {
            if !bits.is_null() && own_visible_client(hwnd, active) == Some((width, height)) {
                std::ptr::write_bytes(bits.cast::<u8>(), 0, len);
                if PrintWindow(hwnd, dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0
                    && GdiFlush() != 0
                    && own_visible_client(hwnd, active) == Some((width, height))
                {
                    pixels = Some(std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec());
                }
            }
            SelectObject(dc, old);
        }
        DeleteDC(dc);
        DeleteObject(bitmap);
        pixels
    }?;
    encode_frame(pixels, width, height)
}

impl Workbench {
    fn active_screenshot_form(&self) -> bool {
        let state = &self.live_settings.system.diagnostics;
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Advanced
            && self.settings.subpage == Some(SubPage::ProblemReport)
            && self.settings.host_scope.is_none()
            && self.live.is_some()
            && self.services_ready()
            && !self.is_remote_workspace()
            && state.pending.is_none()
            && state.editor.as_ref().is_some_and(|e| e.report.is_none())
    }

    fn capture_error(&mut self, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "Could not capture this window. Keep it in front, resize it and try again.",
                "无法截取当前窗口。请保持窗口在前台，缩小窗口后重试。",
            ),
            cx,
        );
    }

    pub(crate) fn toggle_report_screenshot(
        &mut self,
        checked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !checked {
            let state = &mut self.live_settings.system.diagnostics;
            if state.pending.is_none()
                && let Some(editor) = &mut state.editor
                && editor.report.is_none()
            {
                editor.screenshot = Choice::Off;
                editor.focus.focus(window, cx);
                cx.notify();
            }
            return;
        }
        if !self.active_screenshot_form() || cfg!(any(test, feature = "visual-tests")) {
            self.capture_error(cx);
            return;
        }
        let Some(hwnd) = native_hwnd(window).map(|h| h as usize) else {
            self.capture_error(cx);
            return;
        };
        let Some(editor) = &mut self.live_settings.system.diagnostics.editor else {
            return;
        };
        if editor.screenshot.checked() {
            return;
        }
        let active = Arc::new(AtomicBool::new(true));
        editor.screenshot = Choice::Pending(active.clone());
        let t = self.theme;
        let prompt = window.prompt(
            PromptLevel::Warning,
            t.tr("Capture this Kettu window?", "截取当前 Kettu 窗口？"),
            Some(t.tr(
                "The preview may show personal information. Review it before adding it to your local archive.",
                "预览可能显示个人信息。请检查后再加入本地压缩包。",
            )),
            &[PromptButton::cancel(t.tr("Cancel", "取消")), PromptButton::new(t.tr("Capture", "截图"))],
            cx,
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let allowed = matches!(prompt.await, Ok(1))
                && this
                    .update(cx, |this, _| this.active_screenshot_form())
                    .unwrap_or(false)
                && active.load(Ordering::Acquire);
            let result = if allowed {
                let token = active.clone();
                cx.background_executor()
                    .spawn(async move { capture(hwnd, &token) })
                    .await
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                let current = this.active_screenshot_form();
                let Some(editor) = &mut this.live_settings.system.diagnostics.editor else {
                    return;
                };
                if !editor.screenshot.pending(&active) {
                    return;
                }
                let failed = allowed && current && result.is_none();
                editor.screenshot = if current {
                    result.unwrap_or_default()
                } else {
                    Choice::Off
                };
                if failed {
                    this.capture_error(cx);
                }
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
    fn only_explicitly_reviewed_frames_can_be_included() {
        assert!(Choice::Off.ready_to_prepare());
        let pending = Arc::new(AtomicBool::new(true));
        let request = Choice::Pending(pending.clone());
        assert!(!request.ready_to_prepare());
        drop(request);
        assert!(!pending.load(Ordering::Acquire));

        let pixels = vec![10, 20, 30, 0, 40, 50, 60, 77];
        let mut choice = encode_frame(pixels.clone(), 2, 1).unwrap();
        let other = encode_frame(pixels, 2, 1).unwrap();
        assert!(!choice.ready_to_prepare());
        choice.accept(other.preview().unwrap().bytes());
        assert!(!choice.ready_to_prepare());
        let bytes = choice.preview().unwrap().bytes().clone();
        choice.accept(&bytes);
        assert!(choice.ready_to_prepare());
        let png = crate::base64::decode_base64(choice.confirmed().unwrap(), MAX_PNG).unwrap();
        assert_eq!(png.as_slice(), bytes.as_ref());
        let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(decoded.into_raw(), [30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn refuses_empty_uniform_wrong_length_or_oversized_frames() {
        assert_eq!(frame_len(8192, 1), Some(8192 * 4));
        assert_eq!(frame_len(8193, 1), None);
        assert_eq!(frame_len(4096, 3072), None);
        assert_eq!(frame_len(0, 0), None);
        assert_eq!(frame_len(-1, i32::MAX), None);
        assert!(encode_frame(vec![0; 8], 2, 1).is_none());
        assert!(encode_frame(vec![0; 4], 2, 1).is_none());
    }
}
