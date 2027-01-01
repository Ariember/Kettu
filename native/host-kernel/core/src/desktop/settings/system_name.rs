//! Local `settings.systemName` handler matching `src/host-services/system-name.ts`.

use std::sync::OnceLock;

use serde_json::{Map, Value, json};

const WINDOWS_11_MIN_BUILD: u64 = 22_000;
const MAX_SYSTEM_NAME_BYTES: usize = 256;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const MAX_OS_METADATA_BYTES: u64 = 64 * 1024;

pub(super) fn handle_system_name(
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let name = cached_system_name().ok_or("request_failed")?;
    Ok((json!({ "system": name }), None))
}

fn cached_system_name() -> Option<&'static str> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED.get_or_init(detect_system_name).as_deref()
}

fn detect_system_name() -> Option<String> {
    let arch = node_arch(std::env::consts::ARCH);
    let formatted = detect_platform_name(arch)?;
    if formatted.is_empty()
        || formatted.len() > MAX_SYSTEM_NAME_BYTES
        || formatted.chars().any(char::is_control)
    {
        return None;
    }
    Some(formatted)
}

fn node_arch(rust_arch: &str) -> &str {
    match rust_arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        "powerpc64" => "ppc64",
        other => other,
    }
}

#[cfg(windows)]
fn detect_platform_name(arch: &str) -> Option<String> {
    let version = windows_rtl_version().unwrap_or_default();
    let product = windows_product_name();
    Some(format_system_name(
        "win32",
        &version,
        arch,
        product.as_deref(),
    ))
}

#[cfg(target_os = "macos")]
fn detect_platform_name(arch: &str) -> Option<String> {
    let plist = read_bounded_utf8("/System/Library/CoreServices/SystemVersion.plist");
    let version = plist
        .as_deref()
        .and_then(parse_macos_product_version)
        .or_else(unix_uname_release)
        .unwrap_or_default();
    Some(format_system_name("darwin", &version, arch, None))
}

#[cfg(target_os = "linux")]
fn detect_platform_name(arch: &str) -> Option<String> {
    let product =
        read_bounded_utf8("/etc/os-release").or_else(|| read_bounded_utf8("/usr/lib/os-release"));
    let version = unix_uname_release().unwrap_or_default();
    Some(format_system_name(
        "linux",
        &version,
        arch,
        product.as_deref(),
    ))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn detect_platform_name(arch: &str) -> Option<String> {
    let version = unix_uname_release().unwrap_or_default();
    Some(format_system_name(
        std::env::consts::OS,
        &version,
        arch,
        None,
    ))
}

#[cfg(windows)]
fn windows_rtl_version() -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    #[repr(C)]
    struct OsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoW) -> i32;

    let module_name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    // SAFETY: `ntdll.dll` is permanently loaded in every Win32 process; the
    // returned handle is not owned and must not be freed.
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    // SAFETY: `RtlGetVersion` is a documented ntdll export with the exact ABI above.
    let proc = unsafe { GetProcAddress(module, c"RtlGetVersion".as_ptr().cast()) }?;
    let rtl_get_version: RtlGetVersionFn = unsafe { core::mem::transmute(proc) };

    let mut info = OsVersionInfoW {
        dw_os_version_info_size: core::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    let status = unsafe { rtl_get_version(&mut info) };
    if status != 0 || info.dw_major_version == 0 {
        return None;
    }
    Some(format!(
        "{}.{}.{}",
        info.dw_major_version, info.dw_minor_version, info.dw_build_number
    ))
}

#[cfg(windows)]
fn windows_product_name() -> Option<String> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    // Standard predefined HKEY_LOCAL_MACHINE handle value on Win32/Win64.
    const HKEY_LOCAL_MACHINE: isize = -2_147_483_646_i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;

    type RegGetValueWFn = unsafe extern "system" fn(
        hkey: isize,
        lp_sub_key: *const u16,
        lp_value: *const u16,
        dw_flags: u32,
        pdw_type: *mut u32,
        pv_data: *mut core::ffi::c_void,
        pcb_data: *mut u32,
    ) -> i32;

    let dll: Vec<u16> = "advapi32.dll\0".encode_utf16().collect();
    // SAFETY: Loading a system DLL by name with a NUL-terminated UTF-16 buffer.
    let module = unsafe { LoadLibraryW(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let result = (|| {
        // SAFETY: `RegGetValueW` is a documented advapi32 export with the exact ABI above.
        let proc = unsafe { GetProcAddress(module, c"RegGetValueW".as_ptr().cast()) }?;
        let reg_get_value: RegGetValueWFn = unsafe { core::mem::transmute(proc) };

        let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0"
            .encode_utf16()
            .collect();
        let value_name: Vec<u16> = "ProductName\0".encode_utf16().collect();
        let mut buf = [0u16; 256];
        let mut byte_len = (buf.len() * 2) as u32;
        let status = unsafe {
            reg_get_value(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value_name.as_ptr(),
                RRF_RT_REG_SZ,
                core::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut byte_len,
            )
        };
        if status != 0 || byte_len < 2 {
            return None;
        }
        let u16_len = ((byte_len as usize) / 2).min(buf.len());
        let slice = &buf[..u16_len];
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..end]).trim().to_owned();
        (!text.is_empty()).then_some(text)
    })();
    // SAFETY: `module` was returned by `LoadLibraryW` above and is non-null.
    unsafe {
        FreeLibrary(module);
    }
    result
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn read_bounded_utf8(path: &str) -> Option<String> {
    use std::fs::File;
    use std::io::Read;
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_OS_METADATA_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len().min(4096) as usize);
    file.take(MAX_OS_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_OS_METADATA_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(unix)]
fn unix_uname_release() -> Option<String> {
    use std::ffi::CStr;
    let mut uts: libc::utsname = unsafe { core::mem::zeroed() };
    // SAFETY: `uts` is a valid mutable `libc::utsname` buffer.
    if unsafe { libc::uname(&mut uts) } != 0 {
        return None;
    }
    // SAFETY: `uname` NUL-terminates `release` on success.
    let rel = unsafe { CStr::from_ptr(uts.release.as_ptr()) }
        .to_str()
        .ok()?
        .trim()
        .to_owned();
    (!rel.is_empty()).then_some(rel)
}

pub(super) fn parse_pretty_name(text: &str) -> Option<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("PRETTY_NAME=") else {
            continue;
        };
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return None;
        }
        let unquoted = if trimmed.len() >= 2
            && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
                || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
        {
            &trimmed[1..trimmed.len() - 1]
        } else {
            trimmed
        };
        return (!unquoted.is_empty()).then(|| unquoted.to_owned());
    }
    None
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn parse_macos_product_version(plist: &str) -> Option<String> {
    let key = "<key>ProductVersion</key>";
    let after_key = plist.split_once(key)?.1;
    let after_ws = after_key.trim_start();
    let after_open = after_ws.strip_prefix("<string>")?;
    let val = after_open.split_once("</string>")?.0.trim();
    if val.is_empty() || val.contains('<') {
        return None;
    }
    Some(val.to_owned())
}

fn parse_windows_build(version: &str) -> u64 {
    let mut parts = version.split('.');
    let Some(major) = parts.next() else {
        return 0;
    };
    let Some(minor) = parts.next() else {
        return 0;
    };
    let Some(build) = parts.next() else {
        return 0;
    };
    if major.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || minor.is_empty()
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return 0;
    }
    let digits_end = build
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(build.len());
    if digits_end == 0 {
        return 0;
    }
    build[..digits_end].parse::<u64>().unwrap_or(0)
}

fn parse_windows_product_label(product: &str) -> Option<String> {
    let trimmed = product.trim();
    let bytes = trimmed.as_bytes();
    let mut rest = trimmed;
    if bytes.len() >= 10 && bytes[..10].eq_ignore_ascii_case(b"Microsoft ") {
        rest = &trimmed[10..];
    }
    let rest_bytes = rest.as_bytes();
    if rest_bytes.len() < 8 || !rest_bytes[..8].eq_ignore_ascii_case(b"Windows ") {
        return None;
    }
    let after = &rest[8..];
    let after_bytes = after.as_bytes();
    let len = if after_bytes.len() >= 6 && after_bytes[..6].eq_ignore_ascii_case(b"Server") {
        let mut idx = 6;
        if after_bytes.len() >= idx + 5
            && after_bytes[idx] == b' '
            && after_bytes[idx + 1..idx + 5].iter().all(u8::is_ascii_digit)
        {
            idx += 5;
        }
        if after_bytes.len() >= idx + 3 && after_bytes[idx..idx + 3].eq_ignore_ascii_case(b" R2") {
            idx += 3;
        }
        idx
    } else if after_bytes.first().is_some_and(u8::is_ascii_digit) {
        let mut idx = 0;
        while idx < after_bytes.len() && after_bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx + 1 < after_bytes.len()
            && after_bytes[idx] == b'.'
            && after_bytes[idx + 1].is_ascii_digit()
        {
            idx += 1;
            while idx < after_bytes.len() && after_bytes[idx].is_ascii_digit() {
                idx += 1;
            }
        }
        idx
    } else {
        return None;
    };

    if let Some(&next) = after_bytes.get(len)
        && (next.is_ascii_alphanumeric() || next == b'_' || next == b'.')
    {
        return None;
    }
    Some(after[..len].to_owned())
}

pub(super) fn format_windows_release(version: &str, product: Option<&str>) -> String {
    let build = parse_windows_build(version);
    let mut name = product
        .and_then(parse_windows_product_label)
        .unwrap_or_default();
    if name == "10" && build >= WINDOWS_11_MIN_BUILD {
        name = "11".to_owned();
    }
    let mut parts: Vec<String> = vec!["Windows".to_owned()];
    if !name.is_empty() {
        parts.push(name);
    }
    if build > 0 {
        parts.push(format!("({build})"));
    }
    parts.join(" ")
}

pub(super) fn format_system_release(
    platform: &str,
    version: &str,
    product: Option<&str>,
) -> String {
    let trimmed = version.trim();
    if platform == "darwin" {
        return if trimmed.is_empty() {
            "macOS".to_owned()
        } else {
            format!("macOS {trimmed}")
        };
    }
    if platform == "win32" {
        return format_windows_release(trimmed, product);
    }
    if platform == "linux"
        && let Some(pretty) = product.and_then(parse_pretty_name)
    {
        return pretty;
    }
    let name = if platform == "linux" {
        "Linux"
    } else {
        platform
    };
    if trimmed.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {trimmed}")
    }
}

pub(super) fn format_system_name(
    platform: &str,
    version: &str,
    arch: &str,
    product: Option<&str>,
) -> String {
    let release = format_system_release(platform, version, product);
    let trimmed_arch = arch.trim();
    if trimmed_arch.is_empty() {
        return release;
    }
    if platform == "win32"
        && let Some(open) = release.rfind('(')
        && release.ends_with(')')
        && !release[open + 1..release.len() - 1].is_empty()
        && !release[open + 1..release.len() - 1].contains(['(', ')'])
    {
        return format!("{}, {trimmed_arch})", &release[..release.len() - 1]);
    }
    format!("{release} ({trimmed_arch})")
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn parse_windows_product_label_handles_multibyte_utf8() {
        assert_eq!(parse_windows_product_label("微软视窗系统 11"), None);
        assert_eq!(parse_windows_product_label("Microsoft 视窗系统 11"), None);
        assert_eq!(
            parse_windows_product_label("Windows Server 2022 中文"),
            Some("Server 2022".to_owned())
        );
    }
}
