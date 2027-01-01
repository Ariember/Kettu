//! Live MCP instance metadata. Stop handles are single use and bound to both
//! the profile and server. No tool arguments, replies or connection details.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};

use super::storage::{current_epoch_ms, random_hex_handle};
use super::text::sanitize_market_text;
use crate::desktop::runtime::builtin::CancelToken;

static LIVE: LazyLock<Mutex<BTreeMap<String, Entry>>> = LazyLock::new(Mutex::default);

struct Entry {
    profile: PathBuf,
    server: String,
    row: Value,
    cancel: Option<CancelToken>,
    disconnect: Box<dyn FnOnce() + Send>,
}

pub(crate) struct Instance(String);

impl Instance {
    pub(crate) fn register(
        profile: &Path,
        server: &str,
        folder: &Path,
        sharing: &str,
        disconnect: impl FnOnce() + Send + 'static,
    ) -> Result<Self, &'static str> {
        let handle = random_hex_handle("srvinst")?;
        let label = folder
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let entry = Entry {
            profile: profile.to_owned(),
            server: server.to_owned(),
            row: json!({
                "handle":handle, "sharing":sharing, "folderLabel":sanitize_market_text(label, 80),
                "running":true, "startedAt":current_epoch_ms(),
                "lastCallAt":null, "stopsAt":null,
            }),
            cancel: None,
            disconnect: Box::new(disconnect),
        };
        LIVE.lock()
            .map_err(|_| "request_failed")?
            .insert(handle.clone(), entry);
        Ok(Self(handle))
    }

    pub(crate) fn begin(&self, cancel: &CancelToken) -> Result<(), &'static str> {
        let mut live = LIVE.lock().map_err(|_| "request_failed")?;
        let entry = live.get_mut(&self.0).ok_or("mcp_cancelled")?;
        entry.row["stopsAt"] = Value::Null;
        entry.cancel = Some(cancel.clone());
        Ok(())
    }

    pub(crate) fn idle(&self, idle_seconds: u64, called: bool) {
        if let Ok(mut live) = LIVE.lock()
            && let Some(entry) = live.get_mut(&self.0)
        {
            let now = current_epoch_ms();
            entry.cancel = None;
            if called {
                entry.row["lastCallAt"] = json!(now);
            }
            entry.row["stopsAt"] = json!(now + (idle_seconds * 1000) as i64);
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.remove(&self.0);
        }
    }
}

pub(crate) fn list(profile: &Path, server: &str) -> Vec<Value> {
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|entry| entry.profile == profile && entry.server == server)
        .map(|entry| entry.row.clone())
        .collect()
}

pub(crate) fn stop(profile: &Path, server: &str, handle: &str) -> Result<(), &'static str> {
    let mut live = LIVE.lock().map_err(|_| "request_failed")?;
    if !live
        .get(handle)
        .is_some_and(|entry| entry.profile == profile && entry.server == server)
    {
        return Err("not_found");
    }
    let entry = live.remove(handle).ok_or("not_found")?;
    drop(live);
    if let Some(cancel) = entry.cancel {
        cancel.cancel();
    }
    (entry.disconnect)();
    Ok(())
}
