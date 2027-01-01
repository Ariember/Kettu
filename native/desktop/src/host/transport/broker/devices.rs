//! Native Rust GPUI broker `devices` service (`service = "devices"`).
//! Provides session-isolated opaque device handles, Android ADB / scrcpy and
//! supported iOS pathways, live streaming (`watch`/`unwatch`/`ack`), auto-discovery
//! (`watchList`/`unwatchList`), ownership/lease persistence (`open`/`move`/`close`/
//! `shutdown`/`takeOver`/`handBack`), appearance control, screenshot capture,
//! ISO BMFF MP4 recording, and clean lifecycle teardown.

mod discovery;
mod manager;
mod mp4;
mod protocol;
mod scrcpy;
mod stream;
#[cfg(test)]
mod tests;

use super::*;
use kettu_host_core::desktop::runtime::builtin::CancelToken;
pub(super) use manager::AgentControl;
use manager::{DeviceManager, SessionMeta};
use protocol::{is_valid_session_id, parse_request};
use std::collections::{HashMap, HashSet};
use std::fs;

const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct State {
    manager: DeviceManager,
}

impl State {
    pub(super) fn owner(
        &self,
        session_id: &str,
        agent_name: &str,
        raw_id: &str,
        cancel: &CancelToken,
        responses: &Sender<Event>,
    ) -> ResultOf<AgentControl> {
        self.manager
            .owner(session_id, agent_name, raw_id, cancel, responses)
    }

    #[cfg(test)]
    pub(super) fn with_test_android_devices(downloads_dir: PathBuf, serials: &[&str]) -> Self {
        use discovery::FoundDevice;
        use manager::{DeviceBackend, ManagerConfig};
        use protocol::{
            DeviceAppearance, DeviceKind, DevicePlatform, DeviceScreen, DeviceState,
            WireDeviceEnvironment, WireDeviceInput,
        };
        use stream::{EventSink, LiveDriver};

        struct TestAndroidBackend(Vec<FoundDevice>);

        impl DeviceBackend for TestAndroidBackend {
            fn environment(&self) -> WireDeviceEnvironment {
                WireDeviceEnvironment {
                    android: true,
                    ios: false,
                    ios_stream: false,
                    problems: Vec::new(),
                }
            }

            fn list_devices(&self, _from_poll: bool, _now: i64) -> ResultOf<Vec<FoundDevice>> {
                Ok(self.0.clone())
            }

            fn boot_device(&self, found: &FoundDevice) -> ResultOf<(String, bool)> {
                Ok((found.id.clone(), false))
            }

            fn shutdown_device(&self, _found: &FoundDevice) -> ResultOf<()> {
                Ok(())
            }

            fn screenshot(&self, _found: &FoundDevice) -> ResultOf<Vec<u8>> {
                Err("unsupported_op")
            }

            fn appearance(&self, _found: &FoundDevice) -> ResultOf<Option<DeviceAppearance>> {
                Ok(None)
            }

            fn set_appearance(
                &self,
                _found: &FoundDevice,
                _appearance: DeviceAppearance,
            ) -> ResultOf<()> {
                Ok(())
            }

            fn start_stream(
                &self,
                _found: &FoundDevice,
                _sink: EventSink,
            ) -> ResultOf<(LiveDriver, Option<DeviceScreen>, bool)> {
                Err("unsupported_op")
            }

            fn send_direct_input(
                &self,
                _found: &FoundDevice,
                _input: &WireDeviceInput,
            ) -> ResultOf<()> {
                Ok(())
            }
        }

        let devices = serials
            .iter()
            .map(|serial| FoundDevice {
                id: format!("android:{serial}"),
                platform: DevicePlatform::Android,
                kind: DeviceKind::Emulator,
                name: format!("Pixel {serial}"),
                os_version: Some("15".into()),
                model: Some("Pixel".into()),
                state: DeviceState::Booted,
                connection: None,
                problems: vec![],
                target: (*serial).to_owned(),
            })
            .collect();
        Self {
            manager: DeviceManager::with_backend(
                Arc::new(TestAndroidBackend(devices)),
                ManagerConfig {
                    downloads_dir,
                    frame_interval_ms: 40,
                    list_poll_interval_ms: 5_000,
                },
            ),
        }
    }

    #[cfg(test)]
    pub(super) fn sync_test_sessions(
        &self,
        profile: &Path,
        sessions: &[(&str, &str, &str)],
        bound_rows: &[(usize, &str)],
        responses: &Sender<Event>,
    ) {
        let map: HashMap<String, SessionMeta> = sessions
            .iter()
            .map(|(id, title, status)| {
                (
                    (*id).to_owned(),
                    SessionMeta {
                        title: Some((*title).to_owned()),
                        status: (*status).to_owned(),
                        archived: *status == "archived",
                    },
                )
            })
            .collect();
        let bound: HashMap<usize, String> = bound_rows
            .iter()
            .map(|(row, sid)| (*row, (*sid).to_owned()))
            .collect();
        self.manager.sync_context(profile, map, &bound, responses);
    }

    #[cfg(test)]
    pub(super) fn watch_list_for_test(
        &self,
        row_id: usize,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        self.manager.handle(
            row_id,
            session_id,
            protocol::ParsedRequest::WatchList,
            responses,
        )
    }

    #[cfg(test)]
    pub(super) fn owner_with_flag_for_test(
        &self,
        session_id: &str,
        agent_name: &str,
        raw_id: &str,
        flag: Arc<std::sync::atomic::AtomicBool>,
        responses: &Sender<Event>,
    ) -> ResultOf<AgentControl> {
        self.manager
            .owner_with_flag(session_id, agent_name, raw_id, flag, responses)
    }

    #[cfg(test)]
    pub(super) fn revoke_device_leases_for_test(
        &self,
        profile: &Path,
        session_id: Option<&str>,
        device_id: &str,
        responses: &Sender<Event>,
    ) -> Vec<String> {
        self.manager
            .revoke_device_leases(profile, session_id, device_id, responses)
    }

    #[cfg(test)]
    pub(super) fn lease_holder_for_test(&self, raw_id: &str) -> Option<String> {
        self.manager.lease_holder(raw_id)
    }

    #[cfg(test)]
    pub(super) fn is_idle_for_test(&self, raw_id: &str) -> bool {
        self.manager.control_kind(raw_id) == protocol::DeviceControlKind::Idle
    }

    #[cfg(test)]
    pub(super) fn shutdown_for_test(&self) {
        self.manager.shutdown();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.manager.shutdown();
    }
}

/// Reads session title, status, and archive markers from `<profile>/state/sessions.json`
/// without ever exposing credentials or following symlinks/reparse points.
fn read_session_metas(
    profile: &Path,
    resume: &Resume,
    turns: &turns::Turns,
) -> HashMap<String, SessionMeta> {
    let mut out = HashMap::new();
    let sessions_file = profile.join("state").join("sessions.json");
    if let Ok(meta) = fs::symlink_metadata(&sessions_file) {
        let mut valid =
            !meta.is_symlink() && meta.is_file() && meta.len() <= MAX_SESSIONS_JSON_BYTES;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                valid = false;
            }
        }
        if valid
            && let Ok(raw) = fs::read_to_string(&sessions_file)
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && let Some(list) = parsed.get("sessions").and_then(Value::as_array)
        {
            for item in list {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if !is_valid_session_id(id) {
                    continue;
                }
                let archived = item.get("archivedAt").is_some_and(|v| !v.is_null());
                let title = item
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| item.get("title").and_then(Value::as_str))
                    .map(str::to_owned);
                let status = if archived {
                    "archived".to_owned()
                } else if turns.owns(id) {
                    "running".to_owned()
                } else {
                    "ready".to_owned()
                };
                out.insert(
                    id.to_owned(),
                    SessionMeta {
                        title,
                        status,
                        archived,
                    },
                );
            }
        }
    }
    for (id, _) in &resume.sessions {
        if !is_valid_session_id(id) {
            continue;
        }
        out.entry(id.clone()).or_insert_with(|| SessionMeta {
            title: None,
            status: if turns.owns(id) { "running" } else { "ready" }.to_owned(),
            archived: false,
        });
    }
    out
}

fn collect_bound_rows(resume: &Resume) -> HashMap<usize, String> {
    let mut bound = HashMap::new();
    for (row_key, row) in &resume.rows {
        if row["op"] == "open"
            && let (Ok(row_id), Some(sid)) = (row_key.parse::<usize>(), row["session"].as_str())
            && resume.has_session(sid)
        {
            bound.insert(row_id, sid.to_owned());
        }
    }
    bound
}

fn resolve_bound_session(
    resume: &Resume,
    row_id: usize,
    sessions: &HashMap<String, SessionMeta>,
) -> ResultOf<String> {
    let row = resume
        .rows
        .get(&row_id.to_string())
        .ok_or("session_not_started")?;
    if row["op"] != "open" {
        return Err("session_not_started");
    }
    let sid = row["session"]
        .as_str()
        .filter(|s| is_valid_session_id(s))
        .ok_or("session_not_started")?;
    if sessions.get(sid).is_some_and(|m| m.archived) {
        return Err("session_closed");
    }
    if !resume.has_session(sid) {
        return Err("session_not_started");
    }
    Ok(sid.to_owned())
}

impl Local {
    pub(super) fn sync_device_rows(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
    ) {
        let sessions = read_session_metas(path, resume, &self.turns);
        let live_sessions: HashSet<String> =
            resume.sessions.iter().map(|(sid, _)| sid.clone()).collect();
        let ended_sessions: HashSet<String> = sessions
            .iter()
            .filter_map(|(sid, meta)| {
                (meta.archived || !live_sessions.contains(sid)).then_some(sid.clone())
            })
            .collect();
        let bound_rows = collect_bound_rows(resume);
        self.devices.manager.sync_context_with_live(
            path,
            sessions,
            Some(&live_sessions),
            &bound_rows,
            responses,
        );
        self.tool_state
            .sync_device_rows(&bound_rows, &live_sessions, &ended_sessions);
    }

    pub(super) fn stop_device_leases(
        &mut self,
        path: &Path,
        resume: &Resume,
        session_id: Option<&str>,
        device_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        self.sync_device_rows(path, resume, responses);
        let revoked_ids = self
            .devices
            .manager
            .revoke_device_leases(path, session_id, device_id, responses);
        for raw_id in revoked_ids {
            if let Some(serial) = raw_id.strip_prefix("android:") {
                self.tool_state.revoke_device_lease(session_id, serial);
            }
        }
        self.devices.manager.lease_write_result()
    }

    pub(super) fn devices_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let request = parse_request(data)?;
        let sessions = read_session_metas(path, resume, &self.turns);
        let live_sessions: HashSet<String> =
            resume.sessions.iter().map(|(sid, _)| sid.clone()).collect();
        let ended_sessions: HashSet<String> = sessions
            .iter()
            .filter_map(|(sid, meta)| {
                (meta.archived || !live_sessions.contains(sid)).then_some(sid.clone())
            })
            .collect();
        let bound_rows = collect_bound_rows(resume);
        self.devices.manager.sync_context_with_live(
            path,
            sessions.clone(),
            Some(&live_sessions),
            &bound_rows,
            responses,
        );
        self.tool_state
            .sync_device_rows(&bound_rows, &live_sessions, &ended_sessions);
        let session_id = resolve_bound_session(resume, id, &sessions)?;
        let writes_lease = matches!(
            &request,
            protocol::ParsedRequest::Open { .. }
                | protocol::ParsedRequest::Move { .. }
                | protocol::ParsedRequest::Close { .. }
                | protocol::ParsedRequest::Shutdown { .. }
        );
        let sync_target = match &request {
            protocol::ParsedRequest::Close { device_id, .. }
            | protocol::ParsedRequest::Shutdown { device_id, .. } => self
                .devices
                .manager
                .raw_id_for_handle(id, device_id)
                .map(|raw| (false, raw)),
            protocol::ParsedRequest::Move { device_id, .. } => self
                .devices
                .manager
                .raw_id_for_handle(id, device_id)
                .map(|raw| (true, raw)),
            _ => None,
        };
        let sync_target = sync_target.map(|(moved, raw_id)| {
            let previous = self.devices.manager.lease_holder(&raw_id);
            (moved, raw_id, previous)
        });
        let reply = self
            .devices
            .manager
            .handle(id, &session_id, request, responses);
        // A snapshot refresh can fail after the manager has committed ownership.
        if let Some((moved, raw_id, previous)) = sync_target
            && let Some(serial) = raw_id.strip_prefix("android:")
        {
            let current = self.devices.manager.lease_holder(&raw_id);
            if moved
                && current.as_ref() == Some(&session_id)
                && (reply.is_ok() || previous != current)
            {
                self.tool_state
                    .revoke_other_device_leases(&session_id, serial);
            } else if !moved && previous.as_ref() == Some(&session_id) && current != previous {
                self.tool_state
                    .revoke_device_lease(Some(&session_id), serial);
            }
        }
        if writes_lease && reply.is_ok() {
            self.devices.manager.lease_write_result()?;
        }
        reply
    }
}
