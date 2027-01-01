//! Advanced local desktop `files` actions:
//! - `reveal`, `open`, `revealOutside`, `openOutside` (OS file manager & default app actions)
//! - `attachmentMeta` with `outside: true`
//! - `fileHistory` (read-only per-file Git commit history with rename tracking)
//! - Stateful `DeleteConfirmations` for legacy `prepareDelete` + nonce `delete`
//!
//! Mirrors `native/desktop/preview/live-files.ts` and `native/desktop/preview/live-file-actions.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Map, Value, json};

use super::git_read;
use super::mutate;
use super::outside::{safe_display_text, safe_outside_path, stat_outside_path};
use super::platform::validate_local_action_path;
use super::roots;
use super::trash::{
    SystemTrashExecutor, TrashCommandRequest, TrashExecutor, TrashPlatform,
    canonical_to_local_action_path, resolve_windows_powershell_path,
    validate_local_action_path_for,
};
use super::{
    ATTACHMENT_BYTES, attachment_embed_mode, check_optional_fields, guess_attachment_mime,
    is_bidi_control, is_gone_error, is_model_image_type, is_safe_path, is_sensitive_file,
    is_symlink_or_reparse, redact_log_text, require_safe_path, resolve_strict, validate_root,
};

const DEFAULT_REVEAL_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const REVEAL_OK_SENTINEL: &str = "KETTU_REVEAL_OK";
const OPEN_OK_SENTINEL: &str = "KETTU_OPEN_OK";
const DARWIN_OSASCRIPT_PATH: &str = "/usr/bin/osascript";
const LINUX_GDBUS_CANDIDATES: &[&str] = &["/usr/bin/gdbus", "/bin/gdbus"];
const LINUX_GIO_CANDIDATES: &[&str] = &["/usr/bin/gio", "/bin/gio"];
const LINUX_XDG_OPEN_CANDIDATES: &[&str] = &["/usr/bin/xdg-open", "/bin/xdg-open"];

const DELETE_CONFIRMATION_TTL: Duration = Duration::from_secs(60);

const MAX_FILE_HISTORY_LIMIT: usize = 30;
const DEFAULT_FILE_HISTORY_LIMIT: usize = 15;
const MAX_FILE_HISTORY_SKIP: usize = 500;

/// Executable, script, shortcut, and binary-loader extensions never launched via default app.
/// Exact parity with `BLOCKED_OPEN_EXTENSIONS` in `native/desktop/preview/live-file-actions.ts`.
const BLOCKED_OPEN_EXTENSIONS: &[&str] = &[
    ".app",
    ".appimage",
    ".applescript",
    ".bat",
    ".bash",
    ".bin",
    ".cmd",
    ".com",
    ".command",
    ".cpl",
    ".csh",
    ".desktop",
    ".dll",
    ".dmg",
    ".dylib",
    ".exe",
    ".hta",
    ".inf",
    ".ins",
    ".isp",
    ".jar",
    ".jse",
    ".js",
    ".ksh",
    ".lnk",
    ".mjs",
    ".msc",
    ".msi",
    ".msp",
    ".mst",
    ".pkg",
    ".pif",
    ".ps1",
    ".psm1",
    ".reg",
    ".run",
    ".scr",
    ".scpt",
    ".sh",
    ".so",
    ".url",
    ".vb",
    ".vbe",
    ".vbs",
    ".ws",
    ".wsf",
    ".wsh",
    ".zsh",
];

const WINDOWS_REVEAL_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'
$raw = [Console]::In.ReadToEnd().Trim()
if (-not $raw) { exit 2 }
$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))
$payload = $json | ConvertFrom-Json
$target = [string]$payload.path
$isDir = [bool]$payload.isDirectory
if (-not $target) { exit 2 }
$code = @'
using System;
using System.Runtime.InteropServices;

public static class KettuWinReveal {
    private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
    private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
    private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;

    [DllImport(\"kernel32.dll\", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFileAttributesW(string lpFileName);

    [DllImport(\"shell32.dll\", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr ILCreateFromPathW(string pszPath);

    [DllImport(\"shell32.dll\", ExactSpelling = true)]
    private static extern void ILFree(IntPtr pidl);

    [DllImport(\"shell32.dll\", ExactSpelling = true)]
    private static extern int SHOpenFolderAndSelectItems(IntPtr pidlFolder, uint cidl, IntPtr apidl, uint dwFlags);

    public static int Inspect(string target) {
        uint attrs = GetFileAttributesW(target);
        if (attrs == INVALID_FILE_ATTRIBUTES) return -1;
        bool isRealDir = ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) && ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0);
        return isRealDir ? 1 : 0;
    }

    public static bool SelectItem(string target) {
        IntPtr pidl = ILCreateFromPathW(target);
        if (pidl == IntPtr.Zero) return false;
        try {
            return SHOpenFolderAndSelectItems(pidl, 0, IntPtr.Zero, 0) >= 0;
        } finally {
            ILFree(pidl);
        }
    }
}
'@
Add-Type -TypeDefinition $code -Language CSharp
$kind = [KettuWinReveal]::Inspect($target)
if ($kind -lt 0) { exit 3 }
if ($isDir) {
    if ($kind -ne 1) { exit 4 }
    $shell = New-Object -ComObject Shell.Application
    $shell.Open($target)
    [Console]::Out.Write(\"KETTU_REVEAL_OK\")
    exit 0
}
if (-not [KettuWinReveal]::SelectItem($target)) { exit 5 }
[Console]::Out.Write(\"KETTU_REVEAL_OK\")";

const DARWIN_REVEAL_SCRIPT: &str = "\
ObjC.import('AppKit');
ObjC.import('Foundation');
const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));
const payload = JSON.parse(raw);
const target = typeof payload.path === \"string\" ? payload.path : \"\";
const isDir = payload.isDirectory === true;
if (!target) { throw new Error(\"INVALID\"); }
const fm = $.NSFileManager.defaultManager;
const dirFlag = Ref();
if (!fm.fileExistsAtPathIsDirectory(target, dirFlag)) { throw new Error(\"MISSING\"); }
const ws = $.NSWorkspace.sharedWorkspace;
if (isDir) {
  if (!dirFlag[0]) { throw new Error(\"NOT_DIR\"); }
  if (!ws.selectFileInFileViewerRootedAtPath(\"\", target)) { throw new Error(\"REVEAL_FAILED\"); }
} else {
  const url = $.NSURL.fileURLWithPath(target);
  ws.activateFileViewerSelectingURLs($.NSArray.arrayWithObject(url));
}
\"KETTU_REVEAL_OK\";";

const WINDOWS_OPEN_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'
$raw = [Console]::In.ReadToEnd().Trim()
if (-not $raw) { exit 2 }
$json = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($raw))
$payload = $json | ConvertFrom-Json
$target = [string]$payload.path
if (-not $target) { exit 2 }
$code = @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

public static class KettuWinOpen {
    private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
    private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
    private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;

    [DllImport(\"kernel32.dll\", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFileAttributesW(string lpFileName);

    public static bool IsRegularFile(string target) {
        uint attrs = GetFileAttributesW(target);
        if (attrs == INVALID_FILE_ATTRIBUTES) return false;
        if ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) return false;
        if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) return false;
        return true;
    }

    public static bool OpenFile(string target) {
        if (!IsRegularFile(target)) return false;
        ProcessStartInfo psi = new ProcessStartInfo(target);
        psi.UseShellExecute = true;
        psi.Verb = \"open\";
        psi.ErrorDialog = false;
        Process.Start(psi);
        return true;
    }
}
'@
Add-Type -TypeDefinition $code -Language CSharp
if (-not [KettuWinOpen]::OpenFile($target)) { exit 3 }
[Console]::Out.Write(\"KETTU_OPEN_OK\")";

const DARWIN_OPEN_SCRIPT: &str = "\
ObjC.import('AppKit');
ObjC.import('Foundation');
const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
const raw = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding));
const payload = JSON.parse(raw);
const target = typeof payload.path === \"string\" ? payload.path : \"\";
if (!target) { throw new Error(\"INVALID\"); }
const fm = $.NSFileManager.defaultManager;
const dirFlag = Ref();
if (!fm.fileExistsAtPathIsDirectory(target, dirFlag) || dirFlag[0]) { throw new Error(\"NOT_FILE\"); }
const url = $.NSURL.fileURLWithPath(target);
if (!$.NSWorkspace.sharedWorkspace.openURL(url)) { throw new Error(\"OPEN_FAILED\"); }
\"KETTU_OPEN_OK\";";

// ---------------------------------------------------------------------------
// Local OS file action execution (`reveal`, `open`, `revealOutside`, `openOutside`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct LocalActionOptions {
    pub platform: TrashPlatform,
    pub system_root: Option<String>,
    pub windir: Option<String>,
    pub linux_dbus: Option<String>,
    pub linux_display: Option<String>,
    pub linux_wayland: Option<String>,
    pub reveal_timeout: Duration,
    pub open_timeout: Duration,
}

impl LocalActionOptions {
    pub(super) fn current() -> Self {
        Self {
            platform: TrashPlatform::current(),
            system_root: std::env::var("SystemRoot").ok(),
            windir: std::env::var("WINDIR").ok(),
            linux_dbus: std::env::var("DBUS_SESSION_BUS_ADDRESS").ok(),
            linux_display: std::env::var("DISPLAY").ok(),
            linux_wayland: std::env::var("WAYLAND_DISPLAY").ok(),
            reveal_timeout: DEFAULT_REVEAL_TIMEOUT,
            open_timeout: DEFAULT_OPEN_TIMEOUT,
        }
    }

    fn has_linux_desktop_session(&self) -> bool {
        let valid = |val: Option<&str>| -> bool {
            let Some(s) = val else { return false };
            let trimmed = s.trim();
            !trimmed.is_empty()
                && !trimmed
                    .chars()
                    .any(|c| c.is_control() || is_bidi_control(c))
        };
        valid(self.linux_dbus.as_deref())
            || valid(self.linux_display.as_deref())
            || valid(self.linux_wayland.as_deref())
    }
}

pub(super) fn is_safe_openable_file_path(validated_path: &str) -> bool {
    let base = match validated_path.rfind(['/', '\\']) {
        Some(idx) => &validated_path[idx + 1..],
        None => validated_path,
    };
    if base.is_empty() {
        return false;
    }
    let Some(dot) = base.rfind('.') else {
        return true;
    };
    if dot == 0 {
        return true;
    }
    let ext = base[dot..].to_ascii_lowercase();
    !BLOCKED_OPEN_EXTENSIONS.contains(&ext.as_str())
}

fn to_safe_linux_file_uri(abs_posix_path: &str) -> Option<String> {
    if !abs_posix_path.starts_with('/') {
        return None;
    }
    let mut encoded = String::from("file://");
    for (idx, seg) in abs_posix_path.split('/').enumerate() {
        if idx == 0 {
            continue;
        }
        encoded.push('/');
        for b in seg.as_bytes() {
            let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
            if unreserved {
                encoded.push(*b as char);
            } else {
                use std::fmt::Write as _;
                let _ = write!(&mut encoded, "%{b:02X}");
            }
        }
    }
    if !encoded.starts_with("file:///") {
        return None;
    }
    let tail = &encoded["file:///".len()..];
    if tail.is_empty()
        || !tail.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'_' | b'~' | b':' | b'/' | b'%' | b'+' | b'-')
        })
    {
        return None;
    }
    Some(encoded)
}

pub(super) fn reveal_local_path_with_executor<E: TrashExecutor + ?Sized>(
    target: &str,
    is_directory: bool,
    options: &LocalActionOptions,
    executor: &E,
) -> bool {
    let Some(valid_path) = validate_local_action_path_for(target, options.platform) else {
        return false;
    };
    match options.platform {
        TrashPlatform::Windows => {
            let Some(ps_exe) = resolve_windows_powershell_path(
                options.system_root.as_deref(),
                options.windir.as_deref(),
            ) else {
                return false;
            };
            if !executor.file_exists(&ps_exe) {
                return false;
            }
            let Ok(payload) =
                serde_json::to_vec(&json!({ "path": valid_path, "isDirectory": is_directory }))
            else {
                return false;
            };
            let request = TrashCommandRequest {
                command: ps_exe,
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-STA".to_owned(),
                    "-Command".to_owned(),
                    WINDOWS_REVEAL_SCRIPT.to_owned(),
                ],
                stdin: Some(BASE64_STANDARD.encode(&payload).into_bytes()),
                timeout: options.reveal_timeout,
            };
            executor
                .run(request)
                .is_ok_and(|out| out.success && out.stdout.trim() == REVEAL_OK_SENTINEL)
        }
        TrashPlatform::MacOs => {
            if !executor.file_exists(DARWIN_OSASCRIPT_PATH) {
                return false;
            }
            let Ok(stdin) =
                serde_json::to_vec(&json!({ "path": valid_path, "isDirectory": is_directory }))
            else {
                return false;
            };
            let request = TrashCommandRequest {
                command: DARWIN_OSASCRIPT_PATH.to_owned(),
                args: vec![
                    "-l".to_owned(),
                    "JavaScript".to_owned(),
                    "-e".to_owned(),
                    DARWIN_REVEAL_SCRIPT.to_owned(),
                ],
                stdin: Some(stdin),
                timeout: options.reveal_timeout,
            };
            executor
                .run(request)
                .is_ok_and(|out| out.success && out.stdout.trim() == REVEAL_OK_SENTINEL)
        }
        TrashPlatform::Linux => {
            if !options.has_linux_desktop_session() {
                return false;
            }
            let Some(&gdbus) = LINUX_GDBUS_CANDIDATES
                .iter()
                .find(|c| executor.file_exists(c))
            else {
                return false;
            };
            let Some(uri) = to_safe_linux_file_uri(&valid_path) else {
                return false;
            };
            let method = if is_directory {
                "org.freedesktop.FileManager1.ShowFolders"
            } else {
                "org.freedesktop.FileManager1.ShowItems"
            };
            let request = TrashCommandRequest {
                command: gdbus.to_owned(),
                args: vec![
                    "call".to_owned(),
                    "--session".to_owned(),
                    "--dest".to_owned(),
                    "org.freedesktop.FileManager1".to_owned(),
                    "--object-path".to_owned(),
                    "/org/freedesktop/FileManager1".to_owned(),
                    "--method".to_owned(),
                    method.to_owned(),
                    format!("['{uri}']"),
                    String::new(),
                ],
                stdin: None,
                timeout: options.reveal_timeout,
            };
            executor.run(request).is_ok_and(|out| out.success)
        }
        TrashPlatform::Unsupported => false,
    }
}

pub(super) fn open_local_path_with_executor<E: TrashExecutor + ?Sized>(
    target: &str,
    options: &LocalActionOptions,
    executor: &E,
) -> bool {
    let Some(valid_path) = validate_local_action_path_for(target, options.platform) else {
        return false;
    };
    if !is_safe_openable_file_path(&valid_path) {
        return false;
    }
    match options.platform {
        TrashPlatform::Windows => {
            let Some(ps_exe) = resolve_windows_powershell_path(
                options.system_root.as_deref(),
                options.windir.as_deref(),
            ) else {
                return false;
            };
            if !executor.file_exists(&ps_exe) {
                return false;
            }
            let Ok(payload) = serde_json::to_vec(&json!({ "path": valid_path })) else {
                return false;
            };
            let request = TrashCommandRequest {
                command: ps_exe,
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-STA".to_owned(),
                    "-Command".to_owned(),
                    WINDOWS_OPEN_SCRIPT.to_owned(),
                ],
                stdin: Some(BASE64_STANDARD.encode(&payload).into_bytes()),
                timeout: options.open_timeout,
            };
            executor
                .run(request)
                .is_ok_and(|out| out.success && out.stdout.trim() == OPEN_OK_SENTINEL)
        }
        TrashPlatform::MacOs => {
            if !executor.file_exists(DARWIN_OSASCRIPT_PATH) {
                return false;
            }
            let Ok(stdin) = serde_json::to_vec(&json!({ "path": valid_path })) else {
                return false;
            };
            let request = TrashCommandRequest {
                command: DARWIN_OSASCRIPT_PATH.to_owned(),
                args: vec![
                    "-l".to_owned(),
                    "JavaScript".to_owned(),
                    "-e".to_owned(),
                    DARWIN_OPEN_SCRIPT.to_owned(),
                ],
                stdin: Some(stdin),
                timeout: options.open_timeout,
            };
            executor
                .run(request)
                .is_ok_and(|out| out.success && out.stdout.trim() == OPEN_OK_SENTINEL)
        }
        TrashPlatform::Linux => {
            if !options.has_linux_desktop_session() {
                return false;
            }
            if let Some(&gio) = LINUX_GIO_CANDIDATES
                .iter()
                .find(|c| executor.file_exists(c))
            {
                let request = TrashCommandRequest {
                    command: gio.to_owned(),
                    args: vec!["open".to_owned(), "--".to_owned(), valid_path],
                    stdin: None,
                    timeout: options.open_timeout,
                };
                return executor.run(request).is_ok_and(|out| out.success);
            }
            let Some(&xdg) = LINUX_XDG_OPEN_CANDIDATES
                .iter()
                .find(|c| executor.file_exists(c))
            else {
                return false;
            };
            let request = TrashCommandRequest {
                command: xdg.to_owned(),
                args: vec![valid_path],
                stdin: None,
                timeout: options.open_timeout,
            };
            executor.run(request).is_ok_and(|out| out.success)
        }
        TrashPlatform::Unsupported => false,
    }
}

pub(super) fn handle_reveal(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_reveal_with_executor(
        profile,
        base,
        workspace_root,
        project,
        body,
        allow_local,
        &LocalActionOptions::current(),
        &SystemTrashExecutor::current(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_reveal_with_executor<E: TrashExecutor + ?Sized>(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
    options: &LocalActionOptions,
    executor: &E,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let canonical_root = validate_root(&target_root)?;
    let resolved = resolve_strict(&canonical_root, rel, true, false)?;
    let local =
        canonical_to_local_action_path(&resolved.canonical).ok_or("operation_restricted")?;
    if !reveal_local_path_with_executor(&local, resolved.is_dir, options, executor) {
        return Err("request_failed");
    }
    Ok(Value::Null)
}

pub(super) fn handle_open(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_open_with_executor(
        profile,
        base,
        workspace_root,
        project,
        body,
        allow_local,
        &LocalActionOptions::current(),
        &SystemTrashExecutor::current(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_open_with_executor<E: TrashExecutor + ?Sized>(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
    allow_local: bool,
    options: &LocalActionOptions,
    executor: &E,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let canonical_root = validate_root(&target_root)?;
    let resolved = resolve_strict(&canonical_root, rel, false, true)?;
    let local =
        canonical_to_local_action_path(&resolved.canonical).ok_or("operation_restricted")?;
    if !open_local_path_with_executor(&local, options, executor) {
        return Err("request_failed");
    }
    Ok(Value::Null)
}

pub(super) fn handle_reveal_outside(
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_reveal_outside_with_executor(
        body,
        allow_local,
        None,
        &LocalActionOptions::current(),
        &SystemTrashExecutor::current(),
    )
}

pub(super) fn handle_reveal_outside_with_executor<E: TrashExecutor + ?Sized>(
    body: &Map<String, Value>,
    allow_local: bool,
    home_override: Option<&str>,
    options: &LocalActionOptions,
    executor: &E,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &[])?;
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| safe_outside_path(p))
        .ok_or("invalid_path")?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let stat = stat_outside_path(raw, home_override)?.ok_or("not_found")?;
    let valid = validate_local_action_path(&stat.path).ok_or("operation_restricted")?;
    let meta = fs::symlink_metadata(Path::new(&valid)).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    let is_dir = stat.kind == "folder";
    if is_dir && (!meta.is_dir() || is_symlink_or_reparse(&meta)) {
        return Err("request_failed");
    }
    if !reveal_local_path_with_executor(&valid, is_dir, options, executor) {
        return Err("request_failed");
    }
    Ok(Value::Null)
}

pub(super) fn handle_open_outside(
    body: &Map<String, Value>,
    allow_local: bool,
) -> Result<Value, &'static str> {
    handle_open_outside_with_executor(
        body,
        allow_local,
        None,
        &LocalActionOptions::current(),
        &SystemTrashExecutor::current(),
    )
}

pub(super) fn handle_open_outside_with_executor<E: TrashExecutor + ?Sized>(
    body: &Map<String, Value>,
    allow_local: bool,
    home_override: Option<&str>,
    options: &LocalActionOptions,
    executor: &E,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &[])?;
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| safe_outside_path(p))
        .ok_or("invalid_path")?;
    if !allow_local {
        return Err("operation_restricted");
    }
    let stat = stat_outside_path(raw, home_override)?.ok_or("not_found")?;
    if stat.kind != "file" {
        return Err("operation_restricted");
    }
    let normalized = stat.path.replace('\\', "/");
    if is_sensitive_file(&normalized) {
        return Err("operation_restricted");
    }
    let valid = validate_local_action_path(&stat.path).ok_or("operation_restricted")?;
    let meta = fs::symlink_metadata(Path::new(&valid)).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) {
        return Err("request_failed");
    }
    if !open_local_path_with_executor(&valid, options, executor) {
        return Err("request_failed");
    }
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Action: `attachmentMeta` (`outside: true`)
// ---------------------------------------------------------------------------

pub(super) fn handle_attachment_meta_outside(
    body: &Map<String, Value>,
    home_override: Option<&str>,
) -> Result<Value, &'static str> {
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| safe_outside_path(p))
        .ok_or("invalid_path")?;
    let stat = stat_outside_path(raw, home_override)?.ok_or("not_found")?;
    let normalized = stat.path.replace('\\', "/");
    if stat.kind == "file" && is_sensitive_file(&normalized) {
        return Err("operation_restricted");
    }
    let valid = validate_local_action_path(&stat.path).ok_or("operation_restricted")?;
    let info = fs::symlink_metadata(Path::new(&valid)).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&info) {
        return Err("operation_restricted");
    }
    let is_directory = info.is_dir();
    let size = if is_directory { 0 } else { info.len() };
    let mime_type = if is_directory {
        None
    } else {
        guess_attachment_mime(&stat.path)
    };
    let name = Path::new(&stat.path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&stat.path);
    let within_limit = match mime_type {
        Some(m) if is_model_image_type(m) => size <= ATTACHMENT_BYTES,
        _ => true,
    };
    Ok(json!({
        "path": stat.path,
        "absolutePath": stat.path,
        "name": name,
        "size": size,
        "isDirectory": is_directory,
        "mimeType": mime_type,
        "embedMode": attachment_embed_mode(is_directory, mime_type, size),
        "withinLimit": within_limit,
        "localOpenable": true,
    }))
}

// ---------------------------------------------------------------------------
// Action: `fileHistory` (read-only per-file Git history with rename tracking)
// ---------------------------------------------------------------------------

struct GraphCommit {
    oid: String,
    author_name: String,
    authored_at: i64,
    subject: String,
}

struct CommitFileEntry {
    path: String,
    old_path: Option<String>,
    status: &'static str,
    insertions: Option<u64>,
    deletions: Option<u64>,
}

fn is_valid_git_ref(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_graph_log(raw: &str) -> Vec<GraphCommit> {
    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let trimmed = record.trim_start_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let mut fields = trimmed.splitn(4, '\0');
        let (Some(oid), Some(author), Some(ts), Some(subject)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !is_valid_git_ref(oid) {
            continue;
        }
        let authored_at = ts.trim().parse::<i64>().unwrap_or(0).saturating_mul(1_000);
        commits.push(GraphCommit {
            oid: oid.to_owned(),
            author_name: author.to_owned(),
            authored_at,
            subject: subject.trim_end_matches(['\r', '\n']).to_owned(),
        });
    }
    commits
}

fn map_name_status(code: &str) -> &'static str {
    let first = code.as_bytes().first().copied().unwrap_or(b'M');
    match first {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'U' => "conflicted",
        _ => "modified",
    }
}

fn parse_numstat_z(raw: &str) -> HashMap<String, (Option<u64>, Option<u64>)> {
    let mut map = HashMap::new();
    let parts: Vec<&str> = raw.split('\0').collect();
    let mut i = 0usize;
    while i < parts.len() {
        let entry = parts[i];
        if entry.is_empty() {
            i += 1;
            continue;
        }
        let mut tab_split = entry.splitn(3, '\t');
        let (Some(ins_str), Some(del_str), Some(path_part)) =
            (tab_split.next(), tab_split.next(), tab_split.next())
        else {
            i += 1;
            continue;
        };
        let insertions = ins_str.trim().parse::<u64>().ok();
        let deletions = del_str.trim().parse::<u64>().ok();
        if path_part.is_empty() {
            // Rename/copy in `-z --numstat` emits `\t\0old\0new\0`.
            if i + 2 < parts.len() {
                let new_path = parts[i + 2];
                map.insert(new_path.to_owned(), (insertions, deletions));
                i += 3;
                continue;
            }
            break;
        }
        map.insert(path_part.to_owned(), (insertions, deletions));
        i += 1;
    }
    map
}

fn parse_commit_files_z(names_raw: &str, numstat_raw: &str) -> Vec<CommitFileEntry> {
    let stats = parse_numstat_z(numstat_raw);
    let parts: Vec<&str> = names_raw.split('\0').collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < parts.len() {
        let code = parts[i].trim_start_matches(['\r', '\n']);
        if code.is_empty() {
            i += 1;
            continue;
        }
        let first = code.as_bytes().first().copied().unwrap_or(b'M');
        if matches!(first, b'R' | b'C') {
            if i + 2 >= parts.len() {
                break;
            }
            let old_p = parts[i + 1];
            let new_p = parts[i + 2];
            let (insertions, deletions) = stats.get(new_p).copied().unwrap_or((None, None));
            out.push(CommitFileEntry {
                path: new_p.to_owned(),
                old_path: Some(old_p.to_owned()),
                status: map_name_status(code),
                insertions,
                deletions,
            });
            i += 3;
        } else {
            if i + 1 >= parts.len() {
                break;
            }
            let p = parts[i + 1];
            let (insertions, deletions) = stats.get(p).copied().unwrap_or((None, None));
            out.push(CommitFileEntry {
                path: p.to_owned(),
                old_path: None,
                status: map_name_status(code),
                insertions,
                deletions,
            });
            i += 2;
        }
    }
    out
}

pub(super) fn handle_file_history(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["limit", "skip", "root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel_path = require_safe_path(body, "path")?;
    if is_sensitive_file(rel_path) {
        return Err("operation_restricted");
    }

    let limit = match body.get("limit") {
        None => DEFAULT_FILE_HISTORY_LIMIT,
        Some(v) => {
            let n = v.as_u64().ok_or("invalid_request")?;
            if n < 1 || n > MAX_FILE_HISTORY_LIMIT as u64 {
                return Err("invalid_request");
            }
            n as usize
        }
    };
    let skip = match body.get("skip") {
        None => 0usize,
        Some(v) => {
            let n = v.as_u64().ok_or("invalid_request")?;
            if n > MAX_FILE_HISTORY_SKIP as u64 {
                return Err("invalid_request");
            }
            n as usize
        }
    };

    let canonical_root = validate_root(&target_root)?;
    let Some(repo) = git_read::resolve_git_toplevel(&canonical_root)? else {
        return Ok(json!({
            "commits": [],
            "nextSkip": skip,
            "hasMore": false,
            "isRepo": false,
        }));
    };
    let git_cwd = &repo.canon_repo;
    let prefix_slash = repo.workspace_prefix.as_deref().map(|p| format!("{p}/"));

    let has_head = git_read::run_git_ro_status(git_cwd, &["rev-parse", "--verify", "HEAD"], false)?
        .code
        == Some(0);

    let scan_limit = (limit * 3).max(20).min(40);
    let max_count_arg = format!("-n{}", scan_limit + 1);
    let skip_arg = format!("--skip={skip}");
    let log_args: Vec<&str> = vec![
        "log",
        "--branches",
        "--remotes",
        "--tags",
        "--date-order",
        "--no-show-signature",
        "--encoding=UTF-8",
        "--format=%x1e%H%x00%an%x00%at%x00%s",
        &max_count_arg,
        &skip_arg,
        "--",
    ];
    let log_args_with_head: Vec<&str> = vec![
        "log",
        "--branches",
        "--remotes",
        "--tags",
        "HEAD",
        "--date-order",
        "--no-show-signature",
        "--encoding=UTF-8",
        "--format=%x1e%H%x00%an%x00%at%x00%s",
        &max_count_arg,
        &skip_arg,
        "--",
    ];
    let log_out = git_read::run_git_ro_status(
        git_cwd,
        if has_head {
            &log_args_with_head
        } else {
            &log_args
        },
        false,
    )?;

    if log_out.code != Some(0) {
        if !has_head {
            return Ok(json!({
                "commits": [],
                "nextSkip": skip,
                "hasMore": false,
                "isRepo": true,
            }));
        }
        return Err("request_failed");
    }

    let mut graph_commits = parse_graph_log(&log_out.stdout);
    let page_has_more = graph_commits.len() > scan_limit;
    if page_has_more {
        graph_commits.truncate(scan_limit);
    }

    let mut commits: Vec<Value> = Vec::new();
    let mut tracked_path = match &prefix_slash {
        Some(prefix) => format!("{prefix}{rel_path}"),
        None => rel_path.to_owned(),
    };
    let mut consumed = 0usize;

    for entry in &graph_commits {
        if commits.len() >= limit {
            break;
        }
        consumed += 1;

        let names_out = git_read::run_git_ro_status(
            git_cwd,
            &[
                "show",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--format=",
                "-z",
                "-M",
                "--diff-merges=first-parent",
                "--name-status",
                &entry.oid,
                "--",
            ],
            false,
        )?;
        if names_out.code != Some(0) {
            continue;
        }
        let numstat_out = git_read::run_git_ro_status(
            git_cwd,
            &[
                "show",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--format=",
                "-z",
                "-M",
                "--diff-merges=first-parent",
                "--numstat",
                &entry.oid,
                "--",
            ],
            false,
        )?;
        let numstat_text = if numstat_out.code == Some(0) {
            numstat_out.stdout.as_str()
        } else {
            ""
        };

        let files = parse_commit_files_z(&names_out.stdout, numstat_text);
        let Some(matched) = files.into_iter().find(|f| {
            f.path == tracked_path || f.old_path.as_deref() == Some(tracked_path.as_str())
        }) else {
            continue;
        };
        if !is_safe_path(&matched.path) {
            continue;
        }
        let raw_old_path = matched.old_path.filter(|p| is_safe_path(p));
        let subject =
            redact_log_text(safe_display_text(&entry.subject, 512).unwrap_or("(no subject)"));
        let author_name =
            redact_log_text(safe_display_text(&entry.author_name, 160).unwrap_or("Unknown"));
        let short_oid = &entry.oid[..entry.oid.len().min(7)];

        if let Some(ref old) = raw_old_path
            && matched.path == tracked_path
        {
            tracked_path = old.clone();
        }

        let display_path = match &prefix_slash {
            Some(prefix) => matched
                .path
                .strip_prefix(prefix)
                .filter(|p| is_safe_path(p))
                .map(str::to_owned)
                .unwrap_or_else(|| matched.path.clone()),
            None => matched.path.clone(),
        };
        let display_old_path = raw_old_path.map(|old| match &prefix_slash {
            Some(prefix) => old
                .strip_prefix(prefix)
                .filter(|p| is_safe_path(p))
                .map(str::to_owned)
                .unwrap_or(old),
            None => old,
        });

        commits.push(json!({
            "oid": entry.oid,
            "shortOid": short_oid,
            "subject": subject,
            "authorName": author_name,
            "authoredAt": entry.authored_at,
            "status": matched.status,
            "path": display_path,
            "oldPath": display_old_path,
            "insertions": matched.insertions,
            "deletions": matched.deletions,
        }));
    }

    let next_skip = skip + consumed;
    let has_more = consumed < graph_commits.len() || page_has_more;
    Ok(json!({
        "commits": commits,
        "nextSkip": next_skip,
        "hasMore": has_more,
        "isRepo": true,
    }))
}

// ---------------------------------------------------------------------------
// Stateful `prepareDelete` + legacy nonce `delete` store (for `Files`)
// ---------------------------------------------------------------------------

struct DeleteConfirmation {
    project_key: String,
    path: String,
    permanently: bool,
    nonce: String,
    expires_at: Instant,
}

#[derive(Default)]
pub(super) struct DeleteConfirmationStore {
    by_row: HashMap<usize, DeleteConfirmation>,
}

impl DeleteConfirmationStore {
    pub(super) fn detach(&mut self, row_id: usize) {
        self.by_row.remove(&row_id);
    }

    pub(super) fn clear(&mut self) {
        self.by_row.clear();
    }

    pub(super) fn prepare(
        &mut self,
        row_id: usize,
        project: &str,
        body: &Map<String, Value>,
        now: Instant,
    ) -> Result<Value, &'static str> {
        let permanently = if body.contains_key("permanently") {
            check_optional_fields(body, &["path", "permanently"], &[])?;
            body.get("permanently")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?
        } else {
            check_optional_fields(body, &["path"], &[])?;
            true
        };
        let rel_path = require_safe_path(body, "path")?;
        let nonce = generate_uuid_v4()?;
        self.by_row.insert(
            row_id,
            DeleteConfirmation {
                project_key: roots::normalize_root_for_compare(project),
                path: rel_path.to_owned(),
                permanently,
                nonce: nonce.clone(),
                expires_at: now + DELETE_CONFIRMATION_TTL,
            },
        );
        Ok(json!({ "nonce": nonce }))
    }

    pub(super) fn consume_and_delete(
        &mut self,
        row_id: usize,
        profile: Option<&Path>,
        base: &Path,
        workspace_root: &Path,
        project: &str,
        body: &Map<String, Value>,
        now: Instant,
    ) -> Result<Value, &'static str> {
        check_optional_fields(body, &["path", "nonce", "permanently"], &[])?;
        let rel_path = require_safe_path(body, "path")?;
        let permanently = body
            .get("permanently")
            .and_then(Value::as_bool)
            .ok_or("invalid_request")?;
        let nonce = body.get("nonce").and_then(Value::as_str);

        let prompt = self.by_row.remove(&row_id);
        let project_key = roots::normalize_root_for_compare(project);
        let valid = prompt.is_some_and(|p| {
            nonce == Some(p.nonce.as_str())
                && p.project_key == project_key
                && p.path == rel_path
                && p.permanently == permanently
                && p.expires_at > now
        });
        if !valid {
            return Err("operation_restricted");
        }

        let mut batch = Map::new();
        batch.insert("action".to_owned(), json!("delete"));
        batch.insert("project".to_owned(), json!(project));
        batch.insert("paths".to_owned(), json!([rel_path]));
        batch.insert("permanently".to_owned(), Value::Bool(permanently));
        batch.insert("confirmed".to_owned(), Value::Bool(true));

        let result =
            mutate::handle_local_delete(profile, base, workspace_root, project, &batch, true)?;
        if !permanently && result.get("status").and_then(Value::as_str) == Some("no-trash") {
            return Err("operation_restricted");
        }
        Ok(Value::Null)
    }
}

fn generate_uuid_v4() -> Result<String, &'static str> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}
