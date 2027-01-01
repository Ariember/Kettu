//! Inspect the privacy marks and the Unicode text while holding a single
//! clipboard lock. A message-only owner is required for EmptyClipboard.
use super::*;
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::{GlobalFree, HWND},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        },
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
    },
    core::w,
};

const CF_UNICODETEXT: u32 = 13;

struct Owner(HWND);
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: created on this thread, owner outlives the clipboard guard.
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct Open<'a> {
    _owner: &'a Owner,
}
impl Drop for Open<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is created only on successful OpenClipboard.
        unsafe {
            CloseClipboard();
        }
    }
}

impl Owner {
    fn new() -> ResultOf<Self> {
        // SAFETY: STATIC is a registered system class. Windows copies the
        // class name before returning, and no creation parameter is supplied.
        let owner = unsafe {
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
        if owner.is_null() {
            Err("blocked")
        } else {
            Ok(Self(owner))
        }
    }

    fn open(&self, current: &impl Fn() -> bool) -> ResultOf<Open<'_>> {
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until && current() {
            // SAFETY: the message window belongs to this thread.
            if unsafe { OpenClipboard(self.0) } != 0 {
                return Ok(Open { _owner: self });
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err("blocked")
    }
}

impl Open<'_> {
    fn private(&self) -> bool {
        // SAFETY: these are static NUL-terminated names, as used by the
        // Windows clipboard history and password managers.
        unsafe {
            [
                w!("ExcludeClipboardContentFromMonitorProcessing"),
                w!("CanIncludeInClipboardHistory"),
                w!("CanUploadToCloudClipboard"),
            ]
            .iter()
            .any(|name| {
                let format = RegisterClipboardFormatW(*name);
                format == 0 || IsClipboardFormatAvailable(format) != 0
            })
        }
    }
}

pub(super) fn read(current: impl Fn() -> bool) -> ResultOf<Option<String>> {
    let owner = Owner::new()?;
    let opened = owner.open(&current)?;
    if opened.private() || !current() {
        return Err("private");
    }
    // SAFETY: the open clipboard retains this global memory. Only read the
    // locked UTF-16 range up to the first NUL, and copy it before unlocking.
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(None);
        }
        let memory = GetClipboardData(CF_UNICODETEXT);
        if memory.is_null() {
            return Err("blocked");
        }
        let len = (GlobalSize(memory) / 2).min(MAX_UNITS + 1);
        if len == 0 {
            return Err("blocked");
        }
        let ptr = GlobalLock(memory).cast::<u16>();
        if ptr.is_null() {
            return Err("blocked");
        }
        let data = std::slice::from_raw_parts(ptr, len);
        let result = match data.iter().position(|n| *n == 0) {
            Some(0) => Ok(None),
            Some(end) => String::from_utf16(&data[..end])
                .map(Some)
                .map_err(|_| "private"),
            None if len > MAX_UNITS => Err("long"),
            None => Err("private"),
        };
        GlobalUnlock(memory);
        if opened.private() || !current() {
            return Err("private");
        }
        result
    }
}

pub(super) fn write(text: &str, current: impl Fn() -> bool) -> ResultOf<()> {
    if text.is_empty() || text.contains('\0') {
        return Err("blocked");
    }
    let data = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    if data.len() > MAX_UNITS + 1 {
        return Err("long");
    }
    let owner = Owner::new()?;
    let _opened = owner.open(&current)?;
    // SAFETY: allocation includes the terminator. The OS owns the allocation
    // only on success, and the remaining paths free it exactly once.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        if memory.is_null() {
            return Err("blocked");
        }
        let ptr = GlobalLock(memory).cast::<u16>();
        if ptr.is_null() {
            GlobalFree(memory);
            return Err("blocked");
        }
        ptr.copy_from_nonoverlapping(data.as_ptr(), data.len());
        GlobalUnlock(memory);
        if !current() || EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT, memory).is_null()
        {
            GlobalFree(memory);
            return Err("blocked");
        }
        Ok(())
    }
}
