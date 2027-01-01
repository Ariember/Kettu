//! Local `settings.diagnostics` handler matching
//! `native/desktop/preview/live-diagnostics.ts`.
//!
//! Handles `status`, `details`, `start`, `stop`, `delete`, `prepareDebug`, and
//! `drop` natively inside `<profile>/logs`. Report bundling and submission
//! (`prepare`, `submit`, `preview`, `archive`) validate parameters and return
//! `Err("unsupported_op")` when live report sources are unavailable.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::persist::{REQUEST_FAILED, write_file_atomic};
use super::{is_regular_single_link_file, is_symlink_or_reparse};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const RECORDING_MAX_MS: u64 = 5 * 60 * 1000;
const DEBUG_WINDOW_MS: u64 = 60 * 1000;
const MAX_MARKER_BYTES: u64 = 64;
const MAX_PORTS_BYTES: u64 = 4096;
const DETAILED_UNTIL_FILE: &str = "detailed-until.json";
const NEXT_DEBUG_FILE: &str = "debug-once.json";
const DEBUG_PORTS_FILE: &str = "debug-ports.json";

#[derive(Default)]
struct DiagSession {
    recording: Option<(u64, u64)>,
    recorded: Option<(u64, u64)>,
}

fn sessions() -> &'static Mutex<HashMap<PathBuf, DiagSession>> {
    static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, DiagSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn check_only_keys(data: &Map<String, Value>, extra: &[&str]) -> Result<(), &'static str> {
    if data
        .keys()
        .any(|k| k != "action" && k != "command" && !extra.contains(&k.as_str()))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

pub(super) fn handle_diagnostics(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let command = data
        .get("command")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match command {
        "status" | "start" | "stop" | "delete" | "prepareDebug" | "drop" => {
            check_only_keys(data, &[])?;
        }
        "details" => {
            check_only_keys(data, &["enabled"])?;
            if !data.get("enabled").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
        }
        "prepare" => {
            check_only_keys(
                data,
                &[
                    "range",
                    "verbose",
                    "description",
                    "titles",
                    "messages",
                    "screenshot",
                    "confirmed",
                ],
            )?;
            return Err("unsupported_op");
        }
        "submit" => {
            check_only_keys(data, &["id", "confirmed"])?;
            return Err("unsupported_op");
        }
        "preview" => {
            check_only_keys(data, &["id", "name"])?;
            return Err("unsupported_op");
        }
        "archive" => {
            check_only_keys(data, &["id", "confirmed"])?;
            return Err("unsupported_op");
        }
        _ => return Err("invalid_request"),
    }

    if !profile.is_absolute() {
        return Err("invalid_request");
    }

    let profile_meta = fs::symlink_metadata(profile).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err("operation_restricted");
    }

    let folder = profile.join("logs");
    ensure_safe_logs_dir(&folder)?;

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| REQUEST_FAILED)?
        .as_millis() as u64;
    let folder_str = folder.to_str().ok_or(REQUEST_FAILED)?;
    let marker_path = folder.join(DETAILED_UNTIL_FILE);
    let inspector_port = read_inspector_port(&folder.join(DEBUG_PORTS_FILE))?;

    let mut guard = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let session = guard.entry(profile.to_path_buf()).or_default();
    if let Some((from, to)) = session.recording
        && now_ms >= to
    {
        session.recorded = Some((from, to));
        session.recording = None;
    }

    let verbose_until = match command {
        "status" | "drop" => read_verbose_until(&marker_path, now_ms)?,
        "start" => {
            if session.recording.is_some() {
                return Err("invalid_request");
            }
            session.recording = Some((now_ms, now_ms.saturating_add(RECORDING_MAX_MS)));
            session.recorded = None;
            read_verbose_until(&marker_path, now_ms)?
        }
        "stop" => {
            let Some((from, _)) = session.recording.take() else {
                return Err("invalid_request");
            };
            session.recorded = Some((from, now_ms));
            read_verbose_until(&marker_path, now_ms)?
        }
        "details" => {
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .expect("validated boolean");
            check_existing_regular(&marker_path)?;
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
        }
        "delete" => {
            if session.recording.is_some() {
                return Err("operation_restricted");
            }
            delete_journal_logs(&folder)?;
            session.recorded = None;
            read_verbose_until(&marker_path, now_ms)?
        }
        "prepareDebug" => {
            if inspector_port.is_some() || session.recording.is_some() {
                return Err("operation_restricted");
            }
            let next_debug = folder.join(NEXT_DEBUG_FILE);
            check_existing_regular(&next_debug)?;
            let until = now_ms.saturating_add(DEBUG_WINDOW_MS);
            write_file_atomic(&next_debug, until.to_string().as_bytes())?;
            read_verbose_until(&marker_path, now_ms)?
        }
        _ => return Err("invalid_request"),
    };

    let recording_until = session.recording.map_or(0, |(_, to)| to);
    let recorded = session.recorded.is_some();

    Ok((
        json!({
            "failed": false,
            "folder": folder_str,
            "verboseUntil": verbose_until,
            "recordingUntil": recording_until,
            "recorded": recorded,
            "inspectorPort": inspector_port,
            "debugFailed": false,
        }),
        None,
    ))
}

fn check_existing_regular(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err("operation_restricted");
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn is_journal_log_name(name: &str) -> bool {
    let rest = name.strip_prefix("verbose-").unwrap_or(name);
    let Some(rest) = rest.strip_prefix("gpui-") else {
        return false;
    };
    let rest = rest
        .strip_suffix(".1.log")
        .or_else(|| rest.strip_suffix(".log"));
    let Some(date) = rest else {
        return false;
    };
    let b = date.as_bytes();
    b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn delete_journal_logs(folder: &Path) -> Result<(), &'static str> {
    let entries = fs::read_dir(folder).map_err(|_| REQUEST_FAILED)?;
    for entry in entries {
        let entry = entry.map_err(|_| REQUEST_FAILED)?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if !is_journal_log_name(name) {
            continue;
        }
        let path = entry.path();
        check_existing_regular(&path)?;
        if let Err(err) = fs::remove_file(&path)
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(REQUEST_FAILED);
        }
    }
    Ok(())
}

fn ensure_safe_logs_dir(folder: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(folder) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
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
            builder.create(folder).map_err(|_| REQUEST_FAILED)?;
            let meta = fs::symlink_metadata(folder).map_err(|_| REQUEST_FAILED)?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(())
        }
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn read_inspector_port(path: &Path) -> Result<Option<u64>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err("operation_restricted");
    }
    if lmeta.len() > MAX_PORTS_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err("operation_restricted");
    }
    if fmeta.len() > MAX_PORTS_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_PORTS_BYTES) as usize);
    file.take(MAX_PORTS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_PORTS_BYTES {
        return Err(REQUEST_FAILED);
    }
    let doc: Value = serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)?;
    let port = doc
        .get("inspectorPort")
        .or_else(|| doc.get("port"))
        .and_then(Value::as_u64)
        .filter(|&p| p > 0 && p <= 65_535);
    Ok(port)
}

fn read_verbose_until(path: &Path, now_ms: u64) -> Result<u64, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err("operation_restricted");
    }
    if lmeta.len() > MAX_MARKER_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err("operation_restricted");
    }
    if fmeta.len() > MAX_MARKER_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_MARKER_BYTES) as usize);
    file.take(MAX_MARKER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_MARKER_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.trim();
    let until = trimmed.parse::<u64>().map_err(|_| REQUEST_FAILED)?;
    if until > now_ms && until <= now_ms.saturating_add(DAY_MS) {
        Ok(until)
    } else {
        Ok(0)
    }
}
