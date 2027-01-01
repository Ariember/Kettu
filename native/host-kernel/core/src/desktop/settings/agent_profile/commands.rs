//! Settings > Agents user slash commands (`agentCommands`, `agentShowCommand`).
//!
//! Mirrors `native/desktop/preview/live-settings-commands.ts` using the local
//! `desktop::commands` parser and strict symlink checks on `<profile>/marketplace/commands`.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Map, Value, json};

use crate::desktop::commands as desktop_commands;
use crate::desktop::settings::persist::REQUEST_FAILED;
use crate::desktop::settings::{is_regular_single_link_file, is_symlink_or_reparse};

pub(super) fn handle(
    profile: &Path,
    raw: &Value,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    handle_with_revealer(profile, raw, action, data, reveal_local_path)
}

pub(super) fn handle_with_revealer<F>(
    profile: &Path,
    raw: &Value,
    action: &str,
    data: &Map<String, Value>,
    revealer: F,
) -> Result<(Value, Option<(Value, Value)>), &'static str>
where
    F: FnOnce(&Path, bool) -> Result<(), &'static str>,
{
    let reveal = action == "agentShowCommand";
    for key in data.keys() {
        if key != "action" && !(reveal && key == "name") {
            return Err("unexpected_field");
        }
    }

    let name = match data.get("name") {
        None => None,
        Some(val) => {
            let s = val.as_str().ok_or("invalid_request")?;
            if !is_command_item_name(s) {
                return Err("invalid_request");
            }
            Some(s)
        }
    };

    if !profile.is_absolute() {
        return Err("operation_restricted");
    }

    let list_res = desktop_commands::service(
        profile,
        raw,
        &json!({ "action": "list" }),
        None,
        &Value::Null,
        &[],
    )
    .map_err(|err| match err {
        "operation_restricted" => "operation_restricted",
        "invalid_path" => "operation_restricted",
        _ => REQUEST_FAILED,
    })?;

    let raw_items = list_res
        .get("commands")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;

    let mut commands = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let Some(obj) = item.as_object() else {
            return Err("operation_restricted");
        };
        if obj.get("sourceKind").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let cmd_name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or("operation_restricted")?;
        if !is_command_item_name(cmd_name) {
            return Err("operation_restricted");
        }
        let desc = obj
            .get("description")
            .and_then(Value::as_str)
            .ok_or("operation_restricted")?;
        let clipped: String = desc.chars().take(1000).collect();
        commands.push(json!({
            "name": cmd_name,
            "description": clipped,
        }));
    }

    if !reveal {
        return Ok((json!({ "commands": commands }), None));
    }

    if let Some(target_name) = name
        && !commands
            .iter()
            .any(|item| item.get("name").and_then(Value::as_str) == Some(target_name))
    {
        return Err("not_found");
    }

    let profile_meta = fs::symlink_metadata(profile).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err("operation_restricted");
    }
    let mut parent = fs::canonicalize(profile).map_err(|_| REQUEST_FAILED)?;
    for part in ["marketplace", "commands"] {
        let child = parent.join(part);
        if name.is_none() {
            match fs::create_dir(&child) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => return Err(REQUEST_FAILED),
            }
        }
        let meta = fs::symlink_metadata(&child).map_err(|_| REQUEST_FAILED)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err("operation_restricted");
        }
        parent = child;
    }

    let (target, is_dir) = match name {
        None => (parent, true),
        Some(item_name) => {
            let file = parent.join(format!("{item_name}.md"));
            let meta = fs::symlink_metadata(&file).map_err(|_| REQUEST_FAILED)?;
            if !is_regular_single_link_file(&meta) {
                return Err("operation_restricted");
            }
            (file, false)
        }
    };

    revealer(&target, is_dir)?;
    Ok((json!({ "commands": commands }), None))
}

pub(super) fn is_command_item_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.len() {
        0 => false,
        1 => bytes[0].is_ascii_alphanumeric(),
        2..=64 => {
            bytes[0].is_ascii_alphanumeric()
                && bytes[bytes.len() - 1].is_ascii_alphanumeric()
                && bytes[1..bytes.len() - 1]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
        }
        _ => false,
    }
}

fn reveal_local_path(target: &Path, is_dir: bool) -> Result<(), &'static str> {
    let meta = fs::symlink_metadata(target).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&meta) || (is_dir && !meta.is_dir()) || (!is_dir && !meta.is_file()) {
        return Err("operation_restricted");
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("explorer.exe");
        if is_dir {
            cmd.arg(target.as_os_str());
        } else {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(target.as_os_str());
            cmd.arg(arg);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("/usr/bin/open");
        if !is_dir {
            cmd.arg("-R");
        }
        cmd.arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let open_dir = if is_dir {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        Command::new("xdg-open")
            .arg(open_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| REQUEST_FAILED)?;
        Ok(())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (target, is_dir);
        Err("operation_restricted")
    }
}
