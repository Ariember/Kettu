//! Local `settings.diagnostics` (`command: "status"` and `"details"`) handler
//! matching `native/desktop/preview/live-diagnostics.ts`.
//!
//! All stateful recording, report preparation/submission, log deletion, and
//! debug-inspector commands (`start`, `stop`, `delete`, `prepareDebug`,
//! `prepare`, `submit`, `preview`, `archive`, `drop`) delegate to the Node
//! host (`Err("needs_host")`).

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::persist::{REQUEST_FAILED, write_file_atomic};
use super::{NEEDS_HOST, is_regular_single_link_file, is_symlink_or_reparse};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_MARKER_BYTES: u64 = 64;
const DETAILED_UNTIL_FILE: &str = "detailed-until.json";
const NEXT_DEBUG_FILE: &str = "debug-once.json";
const DEBUG_PORTS_FILE: &str = "debug-ports.json";

pub(super) fn handle_diagnostics(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let command = data.get("command").and_then(Value::as_str);
    let is_details = match command {
        Some("status") => {
            if data.len() != 2 {
                return Err("unexpected_field");
            }
            false
        }
        Some("details") => {
            if data
                .keys()
                .any(|k| !matches!(k.as_str(), "action" | "command" | "enabled"))
            {
                return Err("unexpected_field");
            }
            if !data.get("enabled").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            true
        }
        _ => return Err(NEEDS_HOST),
    };
    if !profile.is_absolute() {
        return Err(NEEDS_HOST);
    }

    let profile_meta = fs::symlink_metadata(profile).map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let folder = profile.join("logs");
    ensure_safe_logs_dir(&folder)?;

    // Pending debug restart or active inspector state belongs to the Node host.
    for marker in [NEXT_DEBUG_FILE, DEBUG_PORTS_FILE] {
        match fs::symlink_metadata(folder.join(marker)) {
            Ok(_) => return Err(NEEDS_HOST),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(NEEDS_HOST),
        }
    }

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| NEEDS_HOST)?
        .as_millis() as u64;
    let folder_str = folder.to_str().ok_or(NEEDS_HOST)?;
    let marker_path = folder.join(DETAILED_UNTIL_FILE);

    let verbose_until = if is_details {
        let enabled = data
            .get("enabled")
            .and_then(Value::as_bool)
            .expect("validated boolean");
        // Verify existing marker is a regular single-link file before modifying.
        match fs::symlink_metadata(&marker_path) {
            Ok(meta) => {
                if !is_regular_single_link_file(&meta) {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
        if enabled {
            let until = now_ms.saturating_add(DAY_MS);
            write_file_atomic(&marker_path, until.to_string().as_bytes())?;
            until
        } else {
            if let Err(err) = fs::remove_file(&marker_path)
                && err.kind() != io::ErrorKind::NotFound
            {
                return Err(REQUEST_FAILED);
            }
            0
        }
    } else {
        read_verbose_until(&marker_path, now_ms)?
    };

    Ok((
        json!({
            "failed": false,
            "folder": folder_str,
            "verboseUntil": verbose_until,
            "recordingUntil": 0,
            "recorded": false,
            "inspectorPort": null,
            "debugFailed": false,
        }),
        None,
    ))
}

fn ensure_safe_logs_dir(folder: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(folder) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(folder).map_err(|_| NEEDS_HOST)?;
            let meta = fs::symlink_metadata(folder).map_err(|_| NEEDS_HOST)?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(())
        }
        Err(_) => Err(NEEDS_HOST),
    }
}

fn read_verbose_until(path: &Path, now_ms: u64) -> Result<u64, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err(NEEDS_HOST),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_MARKER_BYTES {
        return Err(NEEDS_HOST);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err(NEEDS_HOST),
    };
    let fmeta = file.metadata().map_err(|_| NEEDS_HOST)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_MARKER_BYTES {
        return Err(NEEDS_HOST);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_MARKER_BYTES) as usize);
    file.take(MAX_MARKER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NEEDS_HOST)?;
    if bytes.len() as u64 > MAX_MARKER_BYTES {
        return Err(NEEDS_HOST);
    }
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.trim();
    let until = trimmed.parse::<u64>().map_err(|_| NEEDS_HOST)?;
    if until > now_ms && until <= now_ms.saturating_add(DAY_MS) {
        Ok(until)
    } else {
        Ok(0)
    }
}
