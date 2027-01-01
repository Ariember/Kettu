//! Local SDK/tool discovery, safe process execution, device listing parsers
//! (Android adb/emulator, macOS Xcode simctl/devicectl), boot/shutdown,
//! appearance, screenshot capture, and closed-vocabulary ADB input fallback.

use super::protocol::{
    DeviceAppearance, DeviceKind, DeviceOrientation, DevicePlatform, DeviceScreen, DeviceState,
    KeyPhase, WireDeviceButton, WireDeviceEnvironment, WireDeviceInput,
};
use super::scrcpy::{keycode_for_button, keycode_for_web_code};
use super::*;
use std::collections::{HashMap, HashSet};
use std::path::Component;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

const LIST_TIMEOUT: Duration = Duration::from_secs(15);
const PROP_TIMEOUT: Duration = Duration::from_secs(5);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(15);
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const BOOT_TIMEOUT: Duration = Duration::from_secs(240);
const BOOT_POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_CMD_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub(super) struct Tools {
    pub(super) xcrun: Option<PathBuf>,
    pub(super) adb: Option<PathBuf>,
    pub(super) emulator: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FoundDevice {
    pub(super) id: String,
    pub(super) platform: DevicePlatform,
    pub(super) kind: DeviceKind,
    pub(super) name: String,
    pub(super) os_version: Option<String>,
    pub(super) model: Option<String>,
    pub(super) state: DeviceState,
    pub(super) connection: Option<&'static str>,
    pub(super) problems: Vec<String>,
    pub(super) target: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedAndroidProps {
    pub(super) model: Option<String>,
    pub(super) os_version: Option<String>,
    pub(super) avd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AdbDeviceRow {
    pub(super) serial: String,
    pub(super) state: String,
    pub(super) model: Option<String>,
}

pub(super) fn regular_entry(path: &Path, directory: bool) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        if metadata.is_symlink() {
            return false;
        }
        if directory {
            metadata.is_dir()
        } else {
            metadata.is_file() && metadata.len() > 0
        }
    })
}

/// Validates every path component is local and free of symlinks/reparse points/UNC shares.
pub(super) fn local_directory(dir: &Path) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(
            dir.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) {
            return false;
        }
    }
    let mut current = PathBuf::new();
    for component in dir.components() {
        match component {
            Component::ParentDir => return false,
            Component::Normal(name) => {
                if name
                    .to_str()
                    .is_none_or(|s| s.contains(':') || s.ends_with(['.', ' ']))
                {
                    return false;
                }
                current.push(name);
                if !regular_entry(&current, true) {
                    return false;
                }
            }
            _ => current.push(component),
        }
    }
    true
}

pub(super) fn is_safe_serial(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 240
        && raw.as_bytes()[0].is_ascii_alphanumeric()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:@".contains(&b))
}

pub(super) fn is_safe_avd_name(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 200
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub(super) fn is_safe_udid(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

pub(super) fn build_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    if let Some(parent) = exe.parent()
        && parent.is_dir()
    {
        cmd.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

pub(super) fn run_command_bytes(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
) -> ResultOf<Vec<u8>> {
    let mut cmd = build_command(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| "agent_unavailable")?;
    collect_child_stdout(&mut child, timeout, max_bytes)
}

fn collect_child_stdout(
    child: &mut Child,
    timeout: Duration,
    max_bytes: usize,
) -> ResultOf<Vec<u8>> {
    let stdout = child.stdout.take().ok_or("request_failed")?;
    let (tx, rx) = mpsc::sync_channel(1);
    let limit = max_bytes.saturating_add(1) as u64;
    let spawned = thread::Builder::new()
        .name("desktop-device-cmd".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let res = stdout
                .take(limit)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
                .map_err(|_| "request_failed");
            let _ = tx.send(res);
        });
    if spawned.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("request_failed");
    }
    let start = Instant::now();
    let result = loop {
        if start.elapsed() >= timeout {
            break Err("request_failed");
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(bytes)) => {
                if bytes.len() > max_bytes {
                    break Err("request_failed");
                }
                break Ok(bytes);
            }
            Ok(Err(err)) => break Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("request_failed"),
        }
    };
    if result.is_ok() {
        while start.elapsed() < timeout {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return result,
                Ok(Some(_)) => return Err("request_failed"),
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(_) => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("request_failed")
}

pub(super) fn run_command_text(exe: &Path, args: &[&str], timeout: Duration) -> ResultOf<String> {
    let bytes = run_command_bytes(exe, args, timeout, MAX_CMD_OUTPUT_BYTES)?;
    String::from_utf8(bytes).map_err(|_| "request_failed")
}

fn sdk_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(val) = std::env::var_os(var)
            && !val.is_empty()
        {
            dirs.push(PathBuf::from(val));
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            dirs.push(PathBuf::from(local).join("Android").join("Sdk"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            dirs.push(PathBuf::from(home).join("Library/Android/sdk"));
        }
        dirs.push(PathBuf::from(
            "/opt/homebrew/share/android-commandlinetools",
        ));
        dirs.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            let h = PathBuf::from(home);
            dirs.push(h.join("Android/Sdk"));
            dirs.push(h.join("Android/sdk"));
        }
    }
    dirs
}

fn resolve_executable_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    if !local_directory(dir) {
        return None;
    }
    #[cfg(windows)]
    let file_name = format!("{name}.exe");
    #[cfg(not(windows))]
    let file_name = name.to_owned();
    let candidate = dir.join(&file_name);
    if !regular_entry(&candidate, false) {
        return None;
    }
    #[cfg(windows)]
    if name == "adb"
        && dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("platform-tools"))
    {
        let dlls_ok = ["AdbWinApi.dll", "AdbWinUsbApi.dll"]
            .iter()
            .all(|dll| regular_entry(&dir.join(dll), false));
        if !dlls_ok {
            return None;
        }
    }
    Some(candidate)
}

fn find_android_tool(subdir: &str, binary: &str) -> Option<PathBuf> {
    for root in sdk_candidates() {
        let dir = root.join(subdir);
        if let Some(exe) = resolve_executable_in_dir(&dir, binary) {
            return Some(exe);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if let Some(exe) = resolve_executable_in_dir(&dir, binary) {
                return Some(exe);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn find_xcode() -> Option<PathBuf> {
    let selected = match std::env::var_os("DEVELOPER_DIR") {
        Some(dir) if !dir.is_empty() => {
            let p = PathBuf::from(dir);
            if p.extension().is_some_and(|ext| ext == "app") {
                p.join("Contents/Developer")
            } else {
                p
            }
        }
        _ => std::fs::read_link("/var/db/xcode_select_link")
            .unwrap_or_else(|_| PathBuf::from("/Applications/Xcode.app/Contents/Developer")),
    };
    if !selected.join("usr/bin/simctl").is_file() {
        return None;
    }
    let xcrun = PathBuf::from("/usr/bin/xcrun");
    let xcodebuild = PathBuf::from("/usr/bin/xcodebuild");
    if !xcrun.is_file() || !xcodebuild.is_file() {
        return None;
    }
    // Non-prompting readiness check: avoids Xcode first-launch dialogs.
    run_command_bytes(
        &xcodebuild,
        &["-checkFirstLaunchStatus"],
        Duration::from_secs(10),
        1024 * 1024,
    )
    .ok()?;
    run_command_bytes(
        &xcrun,
        &["simctl", "help"],
        Duration::from_secs(10),
        1024 * 1024,
    )
    .ok()?;
    Some(xcrun)
}

#[cfg(not(target_os = "macos"))]
fn find_xcode() -> Option<PathBuf> {
    None
}

pub(super) fn find_tools() -> Tools {
    Tools {
        xcrun: find_xcode(),
        adb: find_android_tool("platform-tools", "adb"),
        emulator: find_android_tool("emulator", "emulator"),
    }
}

pub(super) fn helper_path(name: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.join("runtime").join("helpers"));
        dirs.push(parent.join("resources").join("helpers"));
        dirs.push(parent.join("helpers"));
        if parent.file_name().and_then(|n| n.to_str()) == Some("MacOS")
            && let Some(contents) = parent.parent()
        {
            dirs.push(contents.join("Resources").join("runtime").join("helpers"));
            dirs.push(contents.join("Resources").join("helpers"));
        }
    }
    if !cfg!(feature = "bundled-host") {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out");
        dirs.push(out.join("helpers"));
        dirs.push(out.join("daemon").join("helpers"));
    }
    for dir in dirs {
        if !local_directory(&dir) {
            continue;
        }
        let candidate = dir.join(name);
        if regular_entry(&candidate, false) {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn environment_for_tools(tools: &Tools) -> WireDeviceEnvironment {
    let mut problems = Vec::new();
    let mac = cfg!(target_os = "macos");
    let arm64 = cfg!(target_arch = "aarch64");
    if mac && tools.xcrun.is_none() {
        problems.push("xcode-missing".to_owned());
    }
    if mac && tools.xcrun.is_some() && !arm64 {
        problems.push("apple-silicon-required".to_owned());
    }
    if tools.adb.is_none() {
        problems.push("android-sdk-missing".to_owned());
    }
    WireDeviceEnvironment {
        android: tools.adb.is_some(),
        ios: tools.xcrun.is_some(),
        ios_stream: tools.xcrun.is_some() && arm64,
        problems,
    }
}

pub(super) fn parse_adb_devices(text: &str) -> Vec<AdbDeviceRow> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("List of devices") || trimmed.starts_with('*')
        {
            continue;
        }
        let mut parts = trimmed.split_ascii_whitespace();
        let Some(serial) = parts.next().filter(|s| is_safe_serial(s)) else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        if !matches!(
            state,
            "device" | "unauthorized" | "offline" | "authorizing" | "connecting"
        ) {
            continue;
        }
        let model = parts
            .find_map(|token| token.strip_prefix("model:"))
            .filter(|m| !m.is_empty())
            .map(|m| m.replace('_', " "));
        rows.push(AdbDeviceRow {
            serial: serial.to_owned(),
            state: state.to_owned(),
            model,
        });
    }
    rows
}

fn parse_ios_runtime_version(runtime: &str) -> Option<String> {
    let rest = runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")?;
    let parts: Vec<&str> = rest.split('-').collect();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(parts.join("."))
}

pub(super) fn parse_simctl(json_str: &str) -> ResultOf<Vec<FoundDevice>> {
    let parsed: Value = serde_json::from_str(json_str).map_err(|_| "request_failed")?;
    let Some(devices_map) = parsed.get("devices").and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for (runtime, list) in devices_map {
        let Some(os_version) = parse_ios_runtime_version(runtime) else {
            continue;
        };
        let Some(entries) = list.as_array() else {
            continue;
        };
        for item in entries {
            if item.get("isAvailable").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let Some(udid) = item
                .get("udid")
                .and_then(Value::as_str)
                .filter(|s| is_safe_udid(s))
            else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("iOS simulator")
                .to_owned();
            let state = match item.get("state").and_then(Value::as_str) {
                Some("Booted") => DeviceState::Booted,
                Some("Booting") => DeviceState::Booting,
                _ => DeviceState::Shutdown,
            };
            let model = item
                .get("deviceTypeIdentifier")
                .and_then(Value::as_str)
                .and_then(|id| id.rsplit('.').next())
                .map(|tail| tail.replace('-', " "));
            found.push(FoundDevice {
                id: format!("ios-sim:{udid}"),
                platform: DevicePlatform::Ios,
                kind: DeviceKind::Simulator,
                name,
                os_version: Some(os_version.clone()),
                model,
                state,
                connection: None,
                problems: Vec::new(),
                target: udid.to_owned(),
            });
        }
    }
    Ok(found)
}

pub(super) fn parse_devicectl(json_str: &str) -> ResultOf<Vec<FoundDevice>> {
    let parsed: Value = serde_json::from_str(json_str).map_err(|_| "request_failed")?;
    let Some(entries) = parsed.pointer("/result/devices").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for item in entries {
        let hw = item.get("hardwareProperties");
        let reality = hw.and_then(|h| h.get("reality")).and_then(Value::as_str);
        let platform = hw.and_then(|h| h.get("platform")).and_then(Value::as_str);
        let Some(udid) = hw
            .and_then(|h| h.get("udid"))
            .and_then(Value::as_str)
            .filter(|s| is_safe_udid(s))
        else {
            continue;
        };
        if reality != Some("physical") || !matches!(platform, Some("iOS" | "iPadOS")) {
            continue;
        }
        let conn = item.get("connectionProperties");
        let props = item.get("deviceProperties");
        let mut problems = Vec::new();
        if let Some(pairing) = conn
            .and_then(|c| c.get("pairingState"))
            .and_then(Value::as_str)
            && pairing != "paired"
        {
            problems.push("not-paired".to_owned());
        }
        if props
            .and_then(|p| p.get("developerModeStatus"))
            .and_then(Value::as_str)
            == Some("disabled")
        {
            problems.push("developer-mode-off".to_owned());
        }
        if props
            .and_then(|p| p.get("ddiServicesAvailable"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            problems.push("ddi-not-mounted".to_owned());
        }
        let transport = conn
            .and_then(|c| c.get("transportType"))
            .and_then(Value::as_str);
        let usb = transport == Some("wired");
        if !usb {
            problems.push("usb-required".to_owned());
        }
        let name = props
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .or_else(|| {
                hw.and_then(|h| h.get("marketingName"))
                    .and_then(Value::as_str)
            })
            .unwrap_or(udid)
            .to_owned();
        let os_version = props
            .and_then(|p| p.get("osVersionNumber"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let model = hw
            .and_then(|h| h.get("marketingName").or_else(|| h.get("productType")))
            .and_then(Value::as_str)
            .map(str::to_owned);
        found.push(FoundDevice {
            id: format!("ios:{udid}"),
            platform: DevicePlatform::Ios,
            kind: DeviceKind::Physical,
            name,
            os_version,
            model,
            state: if transport.is_some() {
                DeviceState::Connected
            } else {
                DeviceState::Unavailable
            },
            connection: if usb {
                Some("usb")
            } else if transport.is_some() {
                Some("network")
            } else {
                None
            },
            problems,
            target: udid.to_owned(),
        });
    }
    Ok(found)
}

pub(super) fn list_android(
    tools: &Tools,
    props_cache: &mut HashMap<String, CachedAndroidProps>,
) -> ResultOf<Vec<FoundDevice>> {
    let mut found = Vec::new();
    let mut running_avds = HashSet::new();
    if let Some(adb) = &tools.adb {
        let out = run_command_text(adb, &["devices", "-l"], LIST_TIMEOUT).unwrap_or_default();
        let rows = parse_adb_devices(&out);
        let online_serials: HashSet<&str> = rows
            .iter()
            .filter(|r| r.state == "device")
            .map(|r| r.serial.as_str())
            .collect();
        props_cache.retain(|serial, _| online_serials.contains(serial.as_str()));

        for row in &rows {
            if row.state != "device" {
                continue;
            }
            let needs_probe = props_cache
                .get(&row.serial)
                .is_none_or(|cached| cached.model != row.model);
            if !needs_probe {
                continue;
            }
            let emulator = row.serial.starts_with("emulator-");
            let props_out = run_command_text(
                adb,
                &[
                    "-s",
                    &row.serial,
                    "shell",
                    "getprop ro.build.version.release; getprop ro.boot.qemu.avd_name",
                ],
                PROP_TIMEOUT,
            )
            .unwrap_or_default();
            let mut lines = props_out.lines().map(str::trim);
            let release = lines.next().filter(|s| !s.is_empty()).map(str::to_owned);
            let avd = if emulator {
                lines
                    .next()
                    .filter(|s| !s.is_empty() && is_safe_avd_name(s))
                    .map(str::to_owned)
            } else {
                None
            };
            if release.is_some() || avd.is_some() {
                props_cache.insert(
                    row.serial.clone(),
                    CachedAndroidProps {
                        model: row.model.clone(),
                        os_version: release,
                        avd,
                    },
                );
            }
        }

        for row in rows {
            let emulator = row.serial.starts_with("emulator-");
            let mut name = row.model.clone().unwrap_or_else(|| row.serial.clone());
            let mut os_version = None;
            if row.state == "device"
                && let Some(cached) = props_cache.get(&row.serial)
            {
                os_version = cached.os_version.clone();
                if emulator && let Some(avd) = &cached.avd {
                    running_avds.insert(avd.clone());
                    name = avd.replace('_', " ");
                }
            }
            let mut problems = Vec::new();
            if row.state == "unauthorized" {
                problems.push("usb-debugging-unauthorized".to_owned());
            } else if row.state == "offline" {
                problems.push("offline".to_owned());
            }
            found.push(FoundDevice {
                id: format!("android:{}", row.serial),
                platform: DevicePlatform::Android,
                kind: if emulator {
                    DeviceKind::Emulator
                } else {
                    DeviceKind::Physical
                },
                name,
                os_version,
                model: row.model,
                state: if row.state == "device" {
                    if emulator {
                        DeviceState::Booted
                    } else {
                        DeviceState::Connected
                    }
                } else {
                    DeviceState::Unavailable
                },
                connection: if emulator {
                    None
                } else if row.serial.contains(':') {
                    Some("network")
                } else {
                    Some("usb")
                },
                problems,
                target: row.serial,
            });
        }
    } else {
        props_cache.clear();
    }

    if let Some(emulator) = &tools.emulator {
        let out = run_command_text(emulator, &["-list-avds"], LIST_TIMEOUT).unwrap_or_default();
        for line in out.lines().map(str::trim) {
            if !is_safe_avd_name(line) || running_avds.contains(line) {
                continue;
            }
            found.push(FoundDevice {
                id: format!("avd:{line}"),
                platform: DevicePlatform::Android,
                kind: DeviceKind::Emulator,
                name: line.replace('_', " "),
                os_version: None,
                model: None,
                state: DeviceState::Shutdown,
                connection: None,
                problems: Vec::new(),
                target: line.to_owned(),
            });
        }
    }
    Ok(found)
}

pub(super) fn list_simulators(xcrun: &Path) -> ResultOf<Vec<FoundDevice>> {
    let out = run_command_text(
        xcrun,
        &["simctl", "list", "-j", "devices", "available"],
        LIST_TIMEOUT,
    )?;
    parse_simctl(&out)
}

pub(super) fn list_physical_ios(xcrun: &Path) -> ResultOf<Vec<FoundDevice>> {
    let out = run_command_text(
        xcrun,
        &[
            "devicectl",
            "list",
            "devices",
            "--quiet",
            "--json-output",
            "-",
        ],
        LIST_TIMEOUT,
    )?;
    parse_devicectl(&out)
}

pub(super) fn boot_emulator(emulator: &Path, adb: &Path, avd: &str) -> ResultOf<String> {
    if !is_safe_avd_name(avd) {
        return Err("invalid_request");
    }
    let before_text = run_command_text(adb, &["devices"], LIST_TIMEOUT).unwrap_or_default();
    let before: HashSet<String> = parse_adb_devices(&before_text)
        .into_iter()
        .map(|r| r.serial)
        .collect();

    let mut cmd = build_command(emulator);
    cmd.args([
        "-avd",
        avd,
        "-no-window",
        "-no-audio",
        "-no-boot-anim",
        "-gpu",
        "host",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| "agent_unavailable")?;
    let mut appeared: Vec<String> = Vec::new();
    let deadline = Instant::now() + BOOT_TIMEOUT;

    while Instant::now() < deadline {
        thread::sleep(BOOT_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        if let Ok(Some(_)) = child.try_wait() {
            return Err("request_failed");
        }
        let current = run_command_text(adb, &["devices"], PROP_TIMEOUT).unwrap_or_default();
        for row in parse_adb_devices(&current) {
            if before.contains(&row.serial) || !row.serial.starts_with("emulator-") {
                continue;
            }
            if !appeared.contains(&row.serial) {
                appeared.push(row.serial.clone());
            }
            if row.state != "device" {
                continue;
            }
            let booted = run_command_text(
                adb,
                &["-s", &row.serial, "shell", "getprop", "sys.boot_completed"],
                PROP_TIMEOUT,
            )
            .unwrap_or_default();
            if booted.trim() == "1" {
                return Ok(row.serial);
            }
        }
    }

    // Boot timed out: stop the emulator we launched.
    for serial in &appeared {
        let name = run_command_text(adb, &["-s", serial, "emu", "avd", "name"], PROP_TIMEOUT)
            .unwrap_or_default();
        if name.lines().next().map(str::trim) == Some(avd) {
            let _ = run_command_bytes(adb, &["-s", serial, "emu", "kill"], PROP_TIMEOUT, 1024);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("request_failed")
}

pub(super) fn kill_emulator(adb: &Path, serial: &str) -> ResultOf<()> {
    if !is_safe_serial(serial) {
        return Err("invalid_request");
    }
    run_command_bytes(adb, &["-s", serial, "emu", "kill"], PROP_TIMEOUT, 4096)?;
    Ok(())
}

pub(super) fn boot_simulator(xcrun: &Path, udid: &str) -> ResultOf<bool> {
    if !is_safe_udid(udid) {
        return Err("invalid_request");
    }
    let mut cmd = build_command(xcrun);
    cmd.args(["simctl", "boot", udid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = cmd.output().map_err(|_| "agent_unavailable")?;
    if output.status.success() {
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr
        .to_ascii_lowercase()
        .contains("current state: booted")
    {
        return Ok(false);
    }
    Err("request_failed")
}

pub(super) fn wait_simulator_booted(xcrun: &Path, udid: &str) -> ResultOf<()> {
    if !is_safe_udid(udid) {
        return Err("invalid_request");
    }
    let _ = run_command_bytes(
        xcrun,
        &["simctl", "bootstatus", udid, "-b"],
        Duration::from_secs(180),
        1024 * 1024,
    )?;
    Ok(())
}

pub(super) fn shutdown_simulator(xcrun: &Path, udid: &str) -> ResultOf<()> {
    if !is_safe_udid(udid) {
        return Err("invalid_request");
    }
    run_command_bytes(
        xcrun,
        &["simctl", "shutdown", udid],
        Duration::from_secs(60),
        64 * 1024,
    )?;
    Ok(())
}

pub(super) fn capture_screenshot(tools: &Tools, found: &FoundDevice) -> ResultOf<Vec<u8>> {
    match (found.platform, found.kind) {
        (DevicePlatform::Ios, DeviceKind::Emulator)
        | (DevicePlatform::Android, DeviceKind::Simulator) => Err("unsupported_op"),
        (DevicePlatform::Android, DeviceKind::Emulator | DeviceKind::Physical) => {
            let adb = tools.adb.as_deref().ok_or("agent_unavailable")?;
            if !is_safe_serial(&found.target) {
                return Err("invalid_request");
            }
            run_command_bytes(
                adb,
                &["-s", &found.target, "exec-out", "screencap", "-p"],
                SCREENSHOT_TIMEOUT,
                16 * 1024 * 1024,
            )
        }
        (DevicePlatform::Ios, DeviceKind::Simulator) => {
            let xcrun = tools.xcrun.as_deref().ok_or("agent_unavailable")?;
            if !is_safe_udid(&found.target) {
                return Err("invalid_request");
            }
            run_command_bytes(
                xcrun,
                &[
                    "simctl",
                    "io",
                    &found.target,
                    "screenshot",
                    "--type=png",
                    "-",
                ],
                SCREENSHOT_TIMEOUT,
                16 * 1024 * 1024,
            )
        }
        (DevicePlatform::Ios, DeviceKind::Physical) => {
            let xcrun = tools.xcrun.as_deref().ok_or("agent_unavailable")?;
            if !is_safe_udid(&found.target) {
                return Err("invalid_request");
            }
            let dir = tempfile::tempdir().map_err(|_| "request_failed")?;
            let dest = dir.path().join("screen.png");
            let dest_str = dest.to_str().ok_or("request_failed")?;
            let _ = run_command_bytes(
                xcrun,
                &[
                    "devicectl",
                    "device",
                    "capture",
                    "screenshot",
                    "--device",
                    &found.target,
                    "--destination",
                    dest_str,
                ],
                Duration::from_secs(30),
                64 * 1024,
            )?;
            std::fs::read(&dest).map_err(|_| "request_failed")
        }
    }
}

pub(super) fn query_appearance(
    tools: &Tools,
    found: &FoundDevice,
) -> ResultOf<Option<DeviceAppearance>> {
    if !matches!(found.state, DeviceState::Booted | DeviceState::Connected) {
        return Ok(None);
    }
    match (found.platform, found.kind) {
        (DevicePlatform::Ios, DeviceKind::Simulator) => {
            let Some(xcrun) = tools.xcrun.as_deref() else {
                return Ok(None);
            };
            let out = run_command_text(
                xcrun,
                &["simctl", "ui", &found.target, "appearance"],
                ACTION_TIMEOUT,
            )?;
            Ok(match out.trim() {
                "light" => Some(DeviceAppearance::Light),
                "dark" => Some(DeviceAppearance::Dark),
                _ => None,
            })
        }
        (DevicePlatform::Android, _) => {
            let Some(adb) = tools.adb.as_deref() else {
                return Ok(None);
            };
            let out = run_command_text(
                adb,
                &["-s", &found.target, "shell", "cmd", "uimode", "night"],
                ACTION_TIMEOUT,
            )?;
            if out.contains("Night mode: yes") {
                Ok(Some(DeviceAppearance::Dark))
            } else if out.contains("Night mode: no") {
                Ok(Some(DeviceAppearance::Light))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

pub(super) fn set_appearance(
    tools: &Tools,
    found: &FoundDevice,
    appearance: DeviceAppearance,
) -> ResultOf<()> {
    match (found.platform, found.kind) {
        (DevicePlatform::Ios, DeviceKind::Simulator) => {
            let xcrun = tools.xcrun.as_deref().ok_or("agent_unavailable")?;
            let _ = run_command_bytes(
                xcrun,
                &[
                    "simctl",
                    "ui",
                    &found.target,
                    "appearance",
                    appearance.as_str(),
                ],
                ACTION_TIMEOUT,
                64 * 1024,
            )?;
            Ok(())
        }
        (DevicePlatform::Android, _) => {
            let adb = tools.adb.as_deref().ok_or("agent_unavailable")?;
            let mode = match appearance {
                DeviceAppearance::Dark => "yes",
                DeviceAppearance::Light => "no",
            };
            let _ = run_command_bytes(
                adb,
                &["-s", &found.target, "shell", "cmd", "uimode", "night", mode],
                ACTION_TIMEOUT,
                64 * 1024,
            )?;
            Ok(())
        }
        _ => Err("agent_unavailable"),
    }
}

pub(super) fn query_android_screen(adb: &Path, serial: &str) -> Option<DeviceScreen> {
    if !is_safe_serial(serial) {
        return None;
    }
    let text = run_command_text(adb, &["-s", serial, "shell", "wm", "size"], PROP_TIMEOUT).ok()?;
    let (w, h) = parse_wm_size(&text)?;
    let orientation = if w > h {
        DeviceOrientation::LandscapeLeft
    } else {
        DeviceOrientation::Portrait
    };
    Some(DeviceScreen {
        width: w,
        height: h,
        orientation,
        codec: "avc1.42e01e".to_owned(),
    })
}

pub(super) fn parse_wm_size(text: &str) -> Option<(u32, u32)> {
    // Prefer "Override size: WxH" if present, else "Physical size: WxH".
    let mut found = None;
    for line in text.lines() {
        let Some(pair) = line.split_ascii_whitespace().last() else {
            continue;
        };
        if let Some((w_s, h_s)) = pair.split_once('x')
            && let (Ok(w), Ok(h)) = (w_s.parse::<u32>(), h_s.parse::<u32>())
            && w > 0
            && h > 0
        {
            found = Some((w, h));
        }
    }
    found
}

/// Closed-vocabulary ADB fallback input when `scrcpy-server` is not installed.
/// Never passes unvalidated shell metacharacters to `adb shell`.
pub(super) fn adb_direct_input(
    adb: &Path,
    serial: &str,
    screen: (u32, u32),
    input: &WireDeviceInput,
    rotation_step: &mut u8,
) -> ResultOf<()> {
    if !is_safe_serial(serial) {
        return Err("invalid_request");
    }
    let (w, h) = (screen.0.max(1), screen.1.max(1));
    let px = |x: f64| -> String { ((x.clamp(0.0, 1.0) * f64::from(w)).round() as u32).to_string() };
    let py = |y: f64| -> String { ((y.clamp(0.0, 1.0) * f64::from(h)).round() as u32).to_string() };
    let args: Vec<String> = match input {
        WireDeviceInput::Tap { x, y } => {
            vec!["shell".into(), "input".into(), "tap".into(), px(*x), py(*y)]
        }
        WireDeviceInput::Scroll { x, y, dx, dy } => {
            let x2 = (*x - *dx * 0.002).clamp(0.0, 1.0);
            let y2 = (*y - *dy * 0.002).clamp(0.0, 1.0);
            vec![
                "shell".into(),
                "input".into(),
                "swipe".into(),
                px(*x),
                py(*y),
                px(x2),
                py(y2),
                "200".into(),
            ]
        }
        WireDeviceInput::Button(WireDeviceButton::Rotate) => {
            *rotation_step = (*rotation_step + 1) % 4;
            vec![
                "shell".into(),
                "wm".into(),
                "user-rotation".into(),
                "lock".into(),
                rotation_step.to_string(),
            ]
        }
        WireDeviceInput::Button(button) => {
            let code = keycode_for_button(*button).ok_or("invalid_request")?;
            vec![
                "shell".into(),
                "input".into(),
                "keyevent".into(),
                code.to_string(),
            ]
        }
        WireDeviceInput::Key { phase, code } => {
            if *phase != KeyPhase::Down {
                return Ok(());
            }
            let keycode = keycode_for_web_code(code).ok_or("invalid_request")?;
            vec![
                "shell".into(),
                "input".into(),
                "keyevent".into(),
                keycode.to_string(),
            ]
        }
        WireDeviceInput::Text(text) => {
            // `adb shell input text` is parsed by the device shell; restrict strictly
            // to safe ASCII characters when scrcpy's binary clipboard/text socket is absent.
            if !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._:@-".contains(&b))
            {
                return Err("unsupported_op");
            }
            vec![
                "shell".into(),
                "input".into(),
                "text".into(),
                text.replace(' ', "%s"),
            ]
        }
        WireDeviceInput::Touch { .. } => return Ok(()),
    };
    let mut full = vec!["-s", serial];
    for a in &args {
        full.push(a.as_str());
    }
    let _ = run_command_bytes(adb, &full, ACTION_TIMEOUT, 64 * 1024)?;
    Ok(())
}

pub(super) fn adb_direct_swipe(
    adb: &Path,
    serial: &str,
    screen: (u32, u32),
    from: (f64, f64),
    to: (f64, f64),
) -> ResultOf<()> {
    if !is_safe_serial(serial) {
        return Err("invalid_request");
    }
    let (w, h) = (screen.0.max(1), screen.1.max(1));
    let x1 = ((from.0.clamp(0.0, 1.0) * f64::from(w)).round() as u32).to_string();
    let y1 = ((from.1.clamp(0.0, 1.0) * f64::from(h)).round() as u32).to_string();
    let x2 = ((to.0.clamp(0.0, 1.0) * f64::from(w)).round() as u32).to_string();
    let y2 = ((to.1.clamp(0.0, 1.0) * f64::from(h)).round() as u32).to_string();
    let dist_sq = (to.0 - from.0).powi(2) + (to.1 - from.1).powi(2);
    if dist_sq < 0.0004 {
        let _ = run_command_bytes(
            adb,
            &["-s", serial, "shell", "input", "tap", &x1, &y1],
            ACTION_TIMEOUT,
            64 * 1024,
        )?;
    } else {
        let _ = run_command_bytes(
            adb,
            &[
                "-s", serial, "shell", "input", "swipe", &x1, &y1, &x2, &y2, "250",
            ],
            ACTION_TIMEOUT,
            64 * 1024,
        )?;
    }
    Ok(())
}
