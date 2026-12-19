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

#[cfg(target_os = "linux")]
fn autostart(exe: &str) -> String {
    let quoted = exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('\u{0060}', "\\\u{0060}")
        .replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName=Kettu\nExec=\"{quoted}\" {}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        ARGS.join(" "),
    )
}

#[cfg(target_os = "macos")]
fn launch_agent(exe: &str) -> String {
    let binary = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let [live, login] = ARGS;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
        <key>Label</key><string>sh.kettu.gpui</string>\
        <key>ProgramArguments</key><array><string>{binary}</string>\
        <string>{live}</string><string>{login}</string></array>\
        <key>RunAtLoad</key><true/></dict></plist>\n"
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn entry_path() -> io::Result<std::path::PathBuf> {
    use std::path::PathBuf;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?;
    #[cfg(target_os = "linux")]
    let entry = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("autostart/kettu-gpui.desktop");
    #[cfg(target_os = "macos")]
    let entry = home.join("Library/LaunchAgents/sh.kettu.gpui.plist");
    Ok(entry)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn entry_content() -> io::Result<String> {
    #[cfg(target_os = "linux")]
    let exe = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .map_or_else(std::env::current_exe, Ok)?;
    #[cfg(target_os = "macos")]
    let exe = std::env::current_exe()?;
    let path = exe
        .to_str()
        .filter(|s| !s.contains(['\n', '\r', '\0']))
        .ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(target_os = "linux")]
    let data = autostart(path);
    #[cfg(target_os = "macos")]
    let data = launch_agent(path);
    Ok(data)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn registered() -> io::Result<bool> {
    match std::fs::read_to_string(entry_path()?) {
        Ok(stored) => Ok(stored == entry_content()?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn apply(enabled: bool) -> io::Result<()> {
    use std::{fs, io::Write as _};
    let entry = entry_path()?;
    if !enabled {
        return match fs::remove_file(entry) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let data = entry_content()?;
    let dir = entry.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data.as_bytes())?;
    file.persist(entry).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn registered() -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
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
        let exe = std::path::Path::new(r"C:\Program Files\Kettu\Kettu.exe");
        let command = login_command(exe).unwrap();
        assert_eq!(
            String::from_utf16(&command).unwrap(),
            "\"C:\\Program Files\\Kettu\\Kettu.exe\" --live --opened-at-login\0"
        );
        assert!(login_command(std::path::Path::new("Kettu.exe")).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_exec_escapes_reserved_desktop_entry_characters() {
        let data = autostart("/opt/Space $100%/Kettu");
        assert!(data.contains("Exec=\"/opt/Space \\$100%%/Kettu\" --live --opened-at-login\n"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn login_arguments_are_distinct_escaped_plist_strings() {
        let data = launch_agent("/Applications/Kettu & tools/Kettu");
        assert!(data.contains("Kettu &amp; tools"));
        assert!(data.contains("<string>--live</string><string>--opened-at-login</string>"));
    }
}
