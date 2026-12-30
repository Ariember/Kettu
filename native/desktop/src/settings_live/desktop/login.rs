//! OS login registration for the packaged application. Called on a background
//! executor only. Registration changes require a saved, explicit user request.
use std::io;

const ARGS: [&str; 2] = ["--live", "--opened-at-login"];

pub(super) fn apply_and_verify(enabled: bool) -> io::Result<()> {
    apply(enabled)?;
    verify(enabled, registered()?)
}

fn verify(enabled: bool, registered: bool) -> io::Result<()> {
    if enabled == registered {
        Ok(())
    } else {
        Err(io::Error::other("Login registration mismatch"))
    }
}

#[cfg(windows)]
const RUN_KEY: windows_sys::core::PCWSTR =
    windows_sys::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
// Windows tracks the user's startup approval by value name across upgrades.
#[cfg(windows)]
const VALUE_NAME: windows_sys::core::PCWSTR = windows_sys::core::w!("Kettu GPUI");

#[cfg(windows)]
pub(super) fn registered() -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    };
    let mut stored = [0_u16; 260];
    let mut bytes = size_of_val(&stored) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            stored.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match status {
        ERROR_FILE_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => {
            let expected = login_command(&std::env::current_exe()?)?;
            Ok(bytes as usize == size_of_val(expected.as_slice()) && stored.starts_with(&expected))
        }
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

#[cfg(windows)]
fn login_command(exe: &std::path::Path) -> io::Result<Vec<u16>> {
    use std::{ffi::OsString, os::windows::ffi::OsStrExt};
    if !exe.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\" ");
    command.push(ARGS.join(" "));
    let command: Vec<u16> = command.encode_wide().chain([0]).collect();
    if command.len() > 260 || command[..command.len() - 1].contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(command)
}

#[cfg(windows)]
pub(super) fn apply(enabled: bool) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
    };
    // Keep the native package's startup entry separate from the Electron version.
    let code = if enabled {
        let command = login_command(&std::env::current_exe()?)?;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE_NAME,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) }
    };
    if code == ERROR_SUCCESS || (!enabled && code == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

#[cfg(not(windows))]
pub(super) fn registered() -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(windows))]
fn apply(_: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_both_registration_and_removal_before_reporting_success() {
        for requested in [false, true] {
            assert!(verify(requested, requested).is_ok());
            assert!(verify(requested, !requested).is_err());
        }
    }

    #[test]
    #[cfg(windows)]
    fn login_uses_quoted_package_executable_without_profile_or_agent_arguments() {
        let exe = std::path::Path::new(r"C:\Program Files\Oinas\Oinas.exe");
        let command = login_command(exe).unwrap();
        assert_eq!(
            String::from_utf16(&command).unwrap(),
            "\"C:\\Program Files\\Oinas\\Oinas.exe\" --live --opened-at-login\0"
        );
        assert!(login_command(std::path::Path::new("Oinas.exe")).is_err());
    }
}
