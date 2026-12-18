//! Read the OS label and icon for HTTPS. Never request the command line or pass a URL.
use std::sync::Arc;

use gpui::RenderImage;

#[derive(Clone)]
pub(super) struct Browser {
    pub(super) name: String,
    pub(super) icon: Option<Arc<RenderImage>>,
}

#[cfg(not(windows))]
pub(super) fn read() -> Option<Browser> {
    None
}

#[cfg(windows)]
pub(super) fn read() -> Option<Browser> {
    use windows_sys::Win32::UI::Shell::{ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME};

    let path = win::association(ASSOCSTR_EXECUTABLE)?;
    win::check_local_executable(&path)?;
    let name = browser_name(&win::association(ASSOCSTR_FRIENDLYAPPNAME)?)?;
    Some(Browser {
        name,
        icon: win::icon(&path),
    })
}

#[cfg(any(windows, test))]
fn browser_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let name = match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("app") => {
            stem.trim()
        }
        _ => name,
    };
    if name.is_empty() || name.contains(['\\', '/', ':', '"']) || name.chars().any(char::is_control)
    {
        return None;
    }
    Some(name.to_owned())
}

// Check the spelling before passing any part of an association to the filesystem.
#[cfg(any(windows, test))]
fn drive_root(path: &str) -> Option<&str> {
    let [letter, b':', b'\\', ..] = path.as_bytes() else {
        return None;
    };
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let (root, rest) = path.split_at(3);
    if !rest.rsplit_once('.')?.1.eq_ignore_ascii_case("exe")
        || rest.contains(['/', ':', '"', '%', '*', '?', '<', '>', '|'])
        || rest.chars().any(char::is_control)
        || rest
            .split('\\')
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']))
    {
        return None;
    }
    Some(root)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::{os::windows::fs::MetadataExt, path::PathBuf, ptr::null_mut};
    use windows_sys::{
        Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ,
                SelectObject,
            },
            Storage::FileSystem::{
                FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW,
            },
            System::WindowsProgramming::DRIVE_FIXED,
            UI::{
                Shell::{
                    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_IS_PROTOCOL, ASSOCF_NOTRUNCATE, ASSOCSTR,
                    AssocQueryStringW,
                },
                WindowsAndMessaging::{
                    DI_NORMAL, DestroyIcon, DrawIconEx, HICON, PrivateExtractIconsW,
                },
            },
        },
        core::w,
    };

    pub(super) fn association(field: ASSOCSTR) -> Option<String> {
        let mut result = [0u16; 1024];
        let mut len = result.len() as u32;
        // SAFETY: Both input strings are static and terminated. len counts writable UTF-16 units.
        let status = unsafe {
            AssocQueryStringW(
                ASSOCF_IS_PROTOCOL | ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOTRUNCATE,
                field,
                w!("https"),
                w!("open"),
                result.as_mut_ptr(),
                &mut len,
            )
        };
        if status != 0 {
            return None;
        }
        let end = result.iter().position(|&unit| unit == 0)?;
        String::from_utf16(&result[..end]).ok()
    }

    pub(super) fn check_local_executable(path: &str) -> Option<()> {
        let root = drive_root(path)?;
        let drive: Vec<_> = root.encode_utf16().chain([0]).collect();
        // SAFETY: drive is a terminated drive root and lives through this call.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED {
            return None;
        }
        // A fixed drive may itself contain junctions to shares or cloud placeholders.
        let mut prefix = PathBuf::from(root);
        let mut parts = path[root.len()..].split('\\').peekable();
        while let Some(part) = parts.next() {
            prefix.push(part);
            let metadata = prefix.symlink_metadata().ok()?;
            if metadata.file_attributes()
                & (FILE_ATTRIBUTE_REPARSE_POINT
                    | FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0
                || (parts.peek().is_none() && !metadata.is_file())
            {
                return None;
            }
        }
        Some(())
    }

    #[derive(Default)]
    struct IconSurface {
        icon: HICON,
        dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
    }

    impl Drop for IconSurface {
        fn drop(&mut self) {
            // SAFETY: These handles belong to this call. Restore the borrowed bitmap before
            // freeing ours, including on partial construction or failed drawing.
            unsafe {
                if !self.previous.is_null() {
                    SelectObject(self.dc, self.previous);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                if !self.dc.is_null() {
                    DeleteDC(self.dc);
                }
                if !self.icon.is_null() {
                    DestroyIcon(self.icon);
                }
            }
        }
    }

    pub(super) fn icon(path: &str) -> Option<Arc<RenderImage>> {
        // The link dialog draws at 16 logical pixels. Keep a 2x raster for HiDPI clarity.
        const SIDE: i32 = 32;
        const BYTES: usize = (SIDE * SIDE * 4) as usize;
        let path: Vec<_> = path.encode_utf16().chain([0]).collect();
        let mut surface = IconSurface::default();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIDE,
                biHeight: -SIDE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        // SAFETY: path is terminated, the output holds one icon, and each handle is checked
        // before use. The memory DC and top-down DIB live on this worker only.
        unsafe {
            if PrivateExtractIconsW(
                path.as_ptr(),
                0,
                SIDE,
                SIDE,
                &mut surface.icon,
                null_mut(),
                1,
                0,
            ) != 1
                || surface.icon.is_null()
            {
                return None;
            }
            surface.dc = CreateCompatibleDC(null_mut());
            if surface.dc.is_null() {
                return None;
            }
            surface.bitmap =
                CreateDIBSection(surface.dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if surface.bitmap.is_null() || bits.is_null() {
                return None;
            }
            surface.previous = SelectObject(surface.dc, surface.bitmap);
            if surface.previous.is_null() {
                return None;
            }
        }
        let draw = |background: u8| {
            // SAFETY: 32-bit rows are DWORD aligned without padding. Flush GDI before
            // copying the DIB and never keep a slice across draws or after dropping surface.
            unsafe {
                bits.cast::<u8>().write_bytes(background, BYTES);
                if DrawIconEx(
                    surface.dc,
                    0,
                    0,
                    surface.icon,
                    SIDE,
                    SIDE,
                    0,
                    null_mut(),
                    DI_NORMAL,
                ) == 0
                    || GdiFlush() == 0
                {
                    return None;
                }
                Some(std::slice::from_raw_parts(bits.cast::<u8>(), BYTES).to_vec())
            }
        };
        let mut pixels = draw(0)?;
        straight_bgra(&mut pixels, &draw(255)?)?;
        let buffer = image::RgbaImage::from_raw(SIDE as u32, SIDE as u32, pixels)?;
        Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
    }
}

// Drawing against black and white recovers coverage for both alpha icons and old mask
// icons. Their difference is 255 - alpha. GPUI expects straight BGRA.
#[cfg(any(windows, test))]
fn straight_bgra(black: &mut [u8], white: &[u8]) -> Option<()> {
    if black.len() != white.len() || !black.len().is_multiple_of(4) {
        return None;
    }
    let mut visible = false;
    for (pixel, light) in black
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(white.as_chunks::<4>().0)
    {
        let alpha = 255 - light[0].saturating_sub(pixel[0]);
        pixel[3] = alpha;
        if alpha != 0 {
            visible = true;
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) * 255. / f32::from(alpha)).round() as u8;
            }
        }
    }
    visible.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_uses_a_readable_name_only() {
        assert_eq!(
            browser_name("  瀏覽器 Beta.ExE ").as_deref(),
            Some("瀏覽器 Beta")
        );
        assert_eq!(browser_name("Example.app").as_deref(), Some("Example"));
        assert_eq!(browser_name(".exe"), None);
        assert_eq!(browser_name(r"C:\Example\Browser.exe"), None);
        assert_eq!(browser_name("Example\nOpen"), None);
    }

    #[test]
    fn reject_shares_devices_and_command_lines_before_any_filesystem_query() {
        assert_eq!(drive_root(r"C:\Program Files\浏览器\App.EXE"), Some("C:\\"));
        for bad in [
            r"\\share\App.exe",
            r"\\?\C:\App.exe",
            r"\\.\C:\App.exe",
            r"C:App.exe",
            r"C:\..\App.exe",
            r"C:\app:evil.exe",
            r"C:\App.exe --open",
            r#""C:\App.exe" "other.exe""#,
            "é:\\App.exe",
            "C:\\a\0b.exe",
        ] {
            assert_eq!(drive_root(bad), None);
        }
    }

    #[test]
    fn icon_preserves_transparency_and_color_without_a_dark_halo() {
        let mut pixels = [0, 0, 0, 0, 32, 64, 128, 0, 10, 20, 30, 0];
        let white = [255, 255, 255, 255, 159, 191, 255, 255, 10, 20, 30, 255];
        assert_eq!(straight_bgra(&mut pixels, &white), Some(()));
        assert_eq!(pixels, [0, 0, 0, 0, 64, 128, 255, 128, 10, 20, 30, 255]);
        assert_eq!(straight_bgra(&mut [0; 4], &[255; 4]), None);
        assert_eq!(straight_bgra(&mut [0; 5], &[0; 5]), None);
        assert_eq!(straight_bgra(&mut [0; 8], &[0; 4]), None);
    }
}
