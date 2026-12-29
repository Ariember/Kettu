//! Windows Remote Desktop text exchange. Read the privacy marks and the text
//! under one clipboard lock, on the native worker that owns the lock.
use napi::bindgen_prelude::{AbortSignal, AsyncTask, Env, Error, Result, Task};
use napi_derive::napi;
use std::{
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
    },
    core::w,
};

const TEXT: u32 = CF_UNICODETEXT as u32;
// Matches REMOTE_DESKTOP_CLIPBOARD_CHARS after CRLF normalization.
const MAX_UNITS: usize = 1_000_000;
const PRIVATE: [*const u16; 3] = [
    w!("ExcludeClipboardContentFromMonitorProcessing"),
    w!("CanIncludeInClipboardHistory"),
    w!("CanUploadToCloudClipboard"),
];

struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

struct Owner(HWND);
impl Drop for Owner {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct Allocation(HGLOBAL);
impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe {
            GlobalFree(self.0);
        }
    }
}

#[napi(object)]
pub struct ClipboardResult {
    pub kind: String,
    pub text: Option<String>,
}

fn state(kind: &str) -> ClipboardResult {
    ClipboardResult {
        kind: kind.into(),
        text: None,
    }
}

fn decode(units: &[u16]) -> Result<ClipboardResult> {
    let Some(end) = units.iter().position(|&u| u == 0) else {
        return if units.len() > 2 * MAX_UNITS {
            Ok(state("long"))
        } else {
            Err(Error::from_reason("Incomplete clipboard text"))
        };
    };
    if end == 0 {
        return Ok(state("none"));
    }
    let text = String::from_utf16(&units[..end])
        .map_err(|_| Error::from_reason("Invalid clipboard text"))?
        .replace("\r\n", "\n");
    if text.encode_utf16().count() > MAX_UNITS {
        return Ok(state("long"));
    }
    Ok(ClipboardResult {
        kind: "text".into(),
        text: Some(text),
    })
}

fn read() -> Result<ClipboardResult> {
    if unsafe { OpenClipboard(null_mut()) } == 0 {
        return Ok(state("busy"));
    }
    let _open = Open;
    for name in PRIVATE {
        let id = unsafe { RegisterClipboardFormatW(name) };
        // Treat an unknown privacy status as private, including registration failure.
        if id == 0 || unsafe { IsClipboardFormatAvailable(id) } != 0 {
            return Ok(state("private"));
        }
    }
    if unsafe { IsClipboardFormatAvailable(TEXT) } == 0 {
        return Ok(state("none"));
    }
    let data = unsafe { GetClipboardData(TEXT) };
    if data.is_null() {
        return Err(Error::from_reason("Clipboard text unavailable"));
    }
    let size = unsafe { GlobalSize(data) } / size_of::<u16>();
    let ptr = unsafe { GlobalLock(data) }.cast::<u16>();
    if ptr.is_null() {
        return Err(Error::from_reason("Could not lock clipboard text"));
    }
    // CF_UNICODETEXT is a globally allocated, NUL-terminated UTF-16 buffer.
    // Never scan an unbounded allocation or retain its address after unlocking.
    let result = decode(unsafe { std::slice::from_raw_parts(ptr, size.min(2 * MAX_UNITS + 1)) });
    unsafe {
        GlobalUnlock(data);
    }
    result
}

fn encode(text: &str) -> Result<Vec<u16>> {
    if text.is_empty() || text.contains('\0') || text.encode_utf16().count() > MAX_UNITS {
        return Err(Error::from_reason("Invalid remote clipboard text"));
    }
    Ok(text
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain([0])
        .collect())
}

fn write(text: &str, cancelled: &AtomicBool) -> Result<ClipboardResult> {
    let units = encode(text)?;
    // EmptyClipboard needs a real owner before SetClipboardData. Use a
    // message-only window on this worker, never the foreground application.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(Error::from_reason("Could not create clipboard owner"));
    }
    let _owner = Owner(hwnd);
    if unsafe { OpenClipboard(hwnd) } == 0 {
        return Ok(state("busy"));
    }
    let _open = Open;
    let data = unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(units.as_slice())) };
    if data.is_null() {
        return Err(Error::from_reason("Clipboard allocation failed"));
    }
    let allocation = Allocation(data);
    let ptr = unsafe { GlobalLock(data) }.cast::<u16>();
    if ptr.is_null() {
        return Err(Error::from_reason("Could not lock clipboard memory"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        GlobalUnlock(data);
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(Error::from_reason("Clipboard write cancelled"));
    }
    if unsafe { EmptyClipboard() } == 0 || unsafe { SetClipboardData(TEXT, data) }.is_null() {
        return Err(Error::from_reason("Could not write clipboard text"));
    }
    // Windows owns the allocation after a successful SetClipboardData.
    std::mem::forget(allocation);
    Ok(state("written"))
}

pub struct ClipboardTask {
    text: Option<String>,
    cancelled: Arc<AtomicBool>,
}

#[napi]
pub fn remote_desktop_clipboard(
    text: Option<String>,
    signal: Option<AbortSignal>,
) -> AsyncTask<ClipboardTask> {
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(signal) = &signal {
        let flag = cancelled.clone();
        signal.on_abort(move || flag.store(true, Ordering::Release));
    }
    AsyncTask::with_optional_signal(ClipboardTask { text, cancelled }, signal)
}

impl Task for ClipboardTask {
    type Output = ClipboardResult;
    type JsValue = ClipboardResult;
    fn compute(&mut self) -> Result<ClipboardResult> {
        match &self.text {
            Some(text) => write(text, &self.cancelled),
            None => read(),
        }
    }
    fn resolve(&mut self, _env: Env, output: ClipboardResult) -> Result<ClipboardResult> {
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_crosses_windows_line_boundaries_once() {
        let units = encode("A\r\nB\n\u{1f98a}").unwrap();
        assert_eq!(String::from_utf16(&units).unwrap(), "A\r\nB\r\n\u{1f98a}\0");
        assert_eq!(
            decode(&units).unwrap().text.as_deref(),
            Some("A\nB\n\u{1f98a}")
        );
        assert!(encode("hidden\0tail").is_err());
        assert_eq!(decode(&[0, 65, 0]).unwrap().kind, "none");
        assert!(decode(&[65]).is_err());
        assert!(decode(&[0xd800, 0]).is_err());
    }

    #[test]
    fn bounds_count_normalized_utf16_units_and_never_return_a_partial_text() {
        let limit = "\n".repeat(MAX_UNITS);
        let units = encode(&limit).unwrap();
        assert_eq!(decode(&units).unwrap().text, Some(limit));
        let mut too_long = vec![65; MAX_UNITS + 1];
        too_long.push(0);
        let result = decode(&too_long).unwrap();
        assert_eq!(result.kind, "long");
        assert!(result.text.is_none());
        assert!(encode(&"\u{1f98a}".repeat(MAX_UNITS / 2 + 1)).is_err());
    }
}
