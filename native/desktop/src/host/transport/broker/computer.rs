//! Live Computer Use control service for the native Rust broker.
//! Coordinates UI hold status, take-over/hand-back synchronization, stop cancellation,
//! local window focusing, and paired remote control with `tools/hardware/computer.rs`.
use super::*;
use kettu_host_core::desktop::runtime::builtin::CancelToken;
use kettu_host_core::desktop::ssh::hub::HubError;
use std::sync::{Condvar, Mutex};

pub(super) const HOLD_IDLE_MS: u64 = 2 * 60_000;
pub(super) const CONTROL_WAIT_MS: u64 = 120_000;
const MAX_SESSION_ID_CHARS: usize = 256;
const MAX_WINDOW_TITLE_CHARS: usize = 400;
const REMOTE_CONTROL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Agent,
    You,
}

impl Control {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::You => "you",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteAction {
    TakeOver,
    HandBack,
    Stop,
    Release,
}

impl RemoteAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "take-over" => Some(Self::TakeOver),
            "hand-back" => Some(Self::HandBack),
            "stop" => Some(Self::Stop),
            "release" => Some(Self::Release),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::TakeOver => "take-over",
            Self::HandBack => "hand-back",
            Self::Stop => "stop",
            Self::Release => "release",
        }
    }
}

enum Action {
    Status,
    Stop,
    TakeOver,
    HandBack,
    Show,
    RemoteControl(RemoteAction),
}

struct ParsedRequest {
    action: Action,
    session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WindowRef {
    pub(super) pid: u32,
    pub(super) id: u64,
    pub(super) title: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Hold {
    pub(super) session_id: String,
    pub(super) agent_id: Option<String>,
    pub(super) agent_name: Option<String>,
    pub(super) app_id: Option<String>,
    pub(super) app: Option<String>,
    // Internal-only full executable path used for policy verification; never sent on the wire.
    pub(super) app_path: Option<String>,
    pub(super) window: Option<WindowRef>,
    pub(super) control: Control,
    pub(super) source_host_name: Option<String>,
    pub(super) source_session_id: Option<String>,
    pub(super) target_host_name: Option<String>,
    pub(super) target_host_id: Option<String>,
    pub(super) local_turn: bool,
    pub(super) observed_running_turn: bool,
    pub(super) in_flight: bool,
    pub(super) last_activity: Instant,
}

#[derive(Default)]
struct RuntimeInner {
    hold: Option<Hold>,
    epoch: u64,
    stopped_sessions: HashMap<String, Instant>,
    active_cancel: Option<Box<dyn Fn() + Send>>,
    remote_control: bool,
    responses: Option<Sender<Event>>,
}

pub(super) struct Runtime {
    inner: Mutex<RuntimeInner>,
    wake: Condvar,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            inner: Mutex::new(RuntimeInner::default()),
            wake: Condvar::new(),
        }
    }
}

#[cfg(test)]
pub(super) struct RemoteControl(Arc<Runtime>);

#[cfg(test)]
impl Drop for RemoteControl {
    fn drop(&mut self) {
        let mut inner = self.0.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.remote_control = false;
        self.0.wake.notify_all();
    }
}

pub(super) struct ExecutionGuard {
    runtime: Arc<Runtime>,
    epoch: u64,
}

impl ExecutionGuard {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
}

impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        let mut inner = self.runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        // A cancelled execution may unwind after a new owner has started.
        if inner.epoch != self.epoch {
            return;
        }
        inner.active_cancel = None;
        if let Some(hold) = inner.hold.as_mut() {
            hold.in_flight = false;
            hold.last_activity = Instant::now();
        }
        self.runtime.wake.notify_all();
    }
}

pub(super) struct Owner {
    pub(super) runtime: Arc<Runtime>,
    pub(super) session: String,
    pub(super) agent: String,
    epoch: u64,
}

impl Owner {
    pub(super) fn current(&self) -> bool {
        !self.runtime.was_interrupted(self.epoch)
    }
}

impl Runtime {
    #[cfg(test)]
    pub(super) fn remote_control(self: &Arc<Self>) -> ResultOf<RemoteControl> {
        let responses = {
            let mut inner = self.inner.lock().map_err(|_| "request_failed")?;
            if inner.remote_control {
                return Err("conflict");
            }
            // Block new calls before revoking the current execution. Cancellation
            // must run outside the mutex because the driver can wake a waiter.
            inner.remote_control = true;
            inner.responses.clone()
        };
        let lease = RemoteControl(Arc::clone(self));
        if self.stop_any()
            && let Some(tx) = responses
        {
            try_notify_computer(&tx, project_hold_event(None));
        }
        Ok(lease)
    }

    fn set_responses(&self, responses: &Sender<Event>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.responses = Some(responses.clone());
    }

    pub(super) fn begin_execution(
        self: &Arc<Self>,
        cancel: &CancelToken,
        wait_if_paused: bool,
    ) -> ResultOf<ExecutionGuard> {
        let token = cancel.clone();
        self.begin_execution_with(
            wait_if_paused,
            || cancel.is_cancelled(),
            Box::new(move || token.cancel()),
        )
    }

    fn begin_execution_with(
        self: &Arc<Self>,
        wait_if_paused: bool,
        is_cancelled: impl Fn() -> bool,
        cancel_hook: Box<dyn Fn() + Send>,
    ) -> ResultOf<ExecutionGuard> {
        if is_cancelled() {
            return Err("cancelled");
        }
        let deadline = Instant::now() + Duration::from_millis(CONTROL_WAIT_MS);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.remote_control {
            return Err("operation_restricted");
        }
        if inner.active_cancel.is_some() {
            return Err("session_busy");
        }
        let start_epoch = inner.epoch;
        inner.active_cancel = Some(cancel_hook);
        if let Some(hold) = inner.hold.as_mut() {
            hold.in_flight = true;
            hold.last_activity = Instant::now();
        }
        if wait_if_paused {
            while inner
                .hold
                .as_ref()
                .is_some_and(|hold| hold.control == Control::You)
            {
                if inner.epoch != start_epoch {
                    return Err("cancelled");
                }
                if is_cancelled() {
                    inner.active_cancel = None;
                    if let Some(hold) = inner.hold.as_mut() {
                        hold.in_flight = false;
                        hold.last_activity = Instant::now();
                    }
                    return Err("cancelled");
                }
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    inner.active_cancel = None;
                    if let Some(hold) = inner.hold.as_mut() {
                        hold.in_flight = false;
                        hold.last_activity = Instant::now();
                    }
                    return Err("operation_restricted");
                };
                let step = remaining.min(Duration::from_millis(50));
                let (guard, _) = self
                    .wake
                    .wait_timeout(inner, step)
                    .unwrap_or_else(|e| e.into_inner());
                inner = guard;
            }
        }
        if inner.epoch != start_epoch {
            return Err("cancelled");
        }
        if is_cancelled() {
            inner.active_cancel = None;
            if let Some(hold) = inner.hold.as_mut() {
                hold.in_flight = false;
                hold.last_activity = Instant::now();
            }
            return Err("cancelled");
        }
        Ok(ExecutionGuard {
            runtime: Arc::clone(self),
            epoch: start_epoch,
        })
    }

    pub(super) fn was_interrupted(&self, start_epoch: u64) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.epoch != start_epoch
    }

    pub(super) fn record_hardware_hold(
        &self,
        start_epoch: u64,
        session: &str,
        agent: &str,
        app_name: String,
        app_id: String,
        app_path: String,
        window: Option<WindowRef>,
    ) -> ResultOf<()> {
        let (tx, event) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.epoch != start_epoch {
                return Err("cancelled");
            }
            if inner.hold.as_ref().is_some_and(|h| {
                h.session_id != session || !h.local_turn || h.control != Control::Agent
            }) {
                return Err("operation_restricted");
            }
            let clean_name = clean_optional_text(Some(app_name.as_str()));
            let clean_id = clean_optional_text(Some(app_id.as_str())).map(|s| s.to_lowercase());
            let clean_path = clean_optional_text(Some(app_path.as_str()));
            let now = Instant::now();
            let hold = match inner.hold.as_mut() {
                Some(existing) if existing.target_host_name.is_none() => {
                    existing.app = clean_name;
                    existing.app_id = clean_id;
                    existing.app_path = clean_path;
                    if let Some(next_window) = window {
                        existing.window = Some(next_window);
                    } else if existing
                        .window
                        .as_ref()
                        .is_some_and(|w| !window_matches_pid(w.id, w.pid))
                    {
                        existing.window = None;
                    }
                    existing.in_flight = true;
                    existing.last_activity = now;
                    existing.clone()
                }
                _ => {
                    let created = Hold {
                        session_id: session.to_owned(),
                        agent_id: Some(agent.to_owned()),
                        agent_name: Some(agent.to_owned()),
                        app_id: clean_id,
                        app: clean_name,
                        app_path: clean_path,
                        window,
                        control: Control::Agent,
                        source_host_name: None,
                        source_session_id: None,
                        target_host_name: None,
                        target_host_id: None,
                        local_turn: true,
                        observed_running_turn: true,
                        in_flight: true,
                        last_activity: now,
                    };
                    inner.hold = Some(created.clone());
                    created
                }
            };
            (
                inner.responses.clone(),
                (!hold.session_id.is_empty()).then(|| project_hold_event(Some(&hold))),
            )
        };
        if let (Some(tx), Some(event)) = (tx, event) {
            try_notify_computer(&tx, event);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Option<Hold> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hold
            .clone()
    }

    pub(super) fn set_control(&self, session_id: &str, control: Control) -> ResultOf<Hold> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(hold) = inner.hold.as_mut() else {
            return Err("not_found");
        };
        if hold.session_id != session_id {
            return Err("conflict");
        }
        hold.control = control;
        hold.last_activity = Instant::now();
        let updated = hold.clone();
        self.wake.notify_all();
        Ok(updated)
    }

    pub(super) fn stop_session(&self, session_id: &str) -> ResultOf<()> {
        let cancel = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(hold) = inner.hold.as_ref() else {
                return Err("not_found");
            };
            if hold.session_id != session_id {
                return Err("conflict");
            }
            inner.epoch = inner.epoch.wrapping_add(1);
            inner
                .stopped_sessions
                .insert(session_id.to_owned(), Instant::now());
            inner.hold = None;
            let cancel = inner.active_cancel.take();
            self.wake.notify_all();
            cancel
        };
        if let Some(cancel_fn) = cancel {
            cancel_fn();
        }
        Ok(())
    }

    pub(super) fn stop_any(&self) -> bool {
        let (had_hold, cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.epoch = inner.epoch.wrapping_add(1);
            let had = if let Some(hold) = inner.hold.take() {
                if !hold.session_id.is_empty() {
                    inner
                        .stopped_sessions
                        .insert(hold.session_id, Instant::now());
                }
                true
            } else {
                false
            };
            let cancel = inner.active_cancel.take();
            self.wake.notify_all();
            (had, cancel)
        };
        if let Some(cancel_fn) = cancel {
            cancel_fn();
        }
        had_hold
    }

    fn release_current(&self) -> bool {
        let (released, cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.epoch = inner.epoch.wrapping_add(1);
            let had = inner.hold.take().is_some();
            let cancel = inner.active_cancel.take();
            self.wake.notify_all();
            (had, cancel)
        };
        if let Some(cancel_fn) = cancel {
            cancel_fn();
        }
        released
    }
}

pub(super) struct State {
    runtime: Arc<Runtime>,
    #[cfg(test)]
    focus_override: Option<Box<dyn Fn(u32, u64) -> ResultOf<()> + Send>>,
    #[cfg(test)]
    verify_window_override: Option<Box<dyn Fn(u32, u64) -> ResultOf<String> + Send>>,
    #[cfg(test)]
    remote_override: Option<Box<dyn Fn(&str, &str, &str) -> ResultOf<Value> + Send>>,
}

impl Default for State {
    fn default() -> Self {
        let runtime = Arc::new(Runtime::default());
        Self {
            runtime,
            #[cfg(test)]
            focus_override: None,
            #[cfg(test)]
            verify_window_override: None,
            #[cfg(test)]
            remote_override: None,
        }
    }
}

impl State {
    pub(super) fn owner(
        &self,
        session: &str,
        agent: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Owner> {
        let mut inner = self.runtime.inner.lock().map_err(|_| "request_failed")?;
        if inner.remote_control
            || inner.stopped_sessions.contains_key(session)
            || inner
                .hold
                .as_ref()
                .is_some_and(|h| !h.local_turn || h.session_id != session)
        {
            return Err("operation_restricted");
        }
        inner.responses = Some(responses.clone());
        Ok(Owner {
            runtime: self.runtime.clone(),
            session: session.to_owned(),
            agent: agent.to_owned(),
            epoch: inner.epoch,
        })
    }

    pub(super) fn settle(&self, turns: &turns::Turns, responses: &Sender<Event>) -> ResultOf<()> {
        let ended = {
            let mut inner = self.runtime.inner.lock().map_err(|_| "request_failed")?;
            inner
                .stopped_sessions
                .retain(|session, _| turns.owns(session));
            inner
                .hold
                .as_ref()
                .is_some_and(|h| h.local_turn && !turns.owns(&h.session_id))
        };
        if ended && self.runtime.release_current() {
            services::notify(responses, "computer", vec![project_hold_event(None)])?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn isolated() -> Self {
        Self {
            runtime: Arc::new(Runtime::default()),
            focus_override: None,
            verify_window_override: None,
            remote_override: None,
        }
    }

    #[cfg(test)]
    pub(super) fn set_hold_for_test(&self, hold: Option<Hold>) {
        let mut inner = self.runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.hold = hold;
        self.runtime.wake.notify_all();
    }

    #[cfg(test)]
    pub(super) fn runtime(&self) -> Arc<Runtime> {
        Arc::clone(&self.runtime)
    }
}

fn try_notify_computer(responses: &Sender<Event>, data: Value) {
    let value = json!({
        "v": VERSION,
        "op": "service",
        "id": 0,
        "service": "computer",
        "token": 0,
        "data": data,
    });
    if let Ok(response) = serde_json::from_value::<Response>(value) {
        let _ = responses.try_send(Ok(response));
    }
}

fn node_platform() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "win32"
    }
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        std::env::consts::OS
    }
}

fn clean_optional_text(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn sanitize_window_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_WINDOW_TITLE_CHARS)
        .collect();
    clean_optional_text(Some(cleaned.as_str()))
}

fn parse_optional_session_id(raw: Option<&Value>) -> ResultOf<Option<String>> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let Some(text) = value.as_str() else {
        return Err("invalid_request");
    };
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > MAX_SESSION_ID_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err("invalid_request");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_request(data: &Value) -> ResultOf<ParsedRequest> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    let action_str = obj.get("action").and_then(Value::as_str);
    if action_str == Some("remoteControl") {
        for key in obj.keys() {
            if !matches!(key.as_str(), "action" | "remoteAction" | "sessionId") {
                return Err("unexpected_field");
            }
        }
        let remote_action = obj
            .get("remoteAction")
            .and_then(Value::as_str)
            .and_then(RemoteAction::parse)
            .ok_or("invalid_request")?;
        return Ok(ParsedRequest {
            action: Action::RemoteControl(remote_action),
            session_id: parse_optional_session_id(obj.get("sessionId"))?,
        });
    }
    let action = match action_str {
        Some("status") => Action::Status,
        Some("stop") => Action::Stop,
        Some("takeOver") => Action::TakeOver,
        Some("handBack") => Action::HandBack,
        Some("show") => Action::Show,
        _ => return Err("unsupported_op"),
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "action" | "sessionId") {
            return Err("unexpected_field");
        }
    }
    Ok(ParsedRequest {
        action,
        session_id: parse_optional_session_id(obj.get("sessionId"))?,
    })
}

pub(super) fn project_hold_fields(hold: Option<&Hold>) -> Value {
    let Some(hold) = hold else {
        return json!({
            "held": false,
            "sessionId": null,
            "agentId": null,
            "agentName": null,
            "app": null,
            "windowTitle": null,
            "hasWindow": false,
            "control": null,
            "paused": false,
            "sourceHostName": null,
            "sourceSessionId": null,
            "targetHostName": null,
        });
    };
    let window_title = hold
        .window
        .as_ref()
        .and_then(|w| w.title.as_deref())
        .and_then(sanitize_window_title);
    json!({
        "held": true,
        "sessionId": clean_optional_text(Some(hold.session_id.as_str())),
        "agentId": clean_optional_text(hold.agent_id.as_deref()),
        "agentName": clean_optional_text(hold.agent_name.as_deref()),
        "app": clean_optional_text(hold.app.as_deref()),
        "windowTitle": window_title,
        "hasWindow": hold.window.is_some(),
        "control": hold.control.as_str(),
        "paused": hold.control == Control::You,
        "sourceHostName": clean_optional_text(hold.source_host_name.as_deref()),
        "sourceSessionId": clean_optional_text(hold.source_session_id.as_deref()),
        "targetHostName": clean_optional_text(hold.target_host_name.as_deref()),
    })
}

pub(super) fn project_hold_event(hold: Option<&Hold>) -> Value {
    let mut payload = project_hold_fields(hold);
    if let Some(map) = payload.as_object_mut() {
        map.insert("event".to_owned(), json!("computerHold"));
    }
    payload
}

pub(super) fn app_allowed(name: &str, id: &str, settings: &Value) -> bool {
    // Mirrors the executable and app-name exclusions in computer/policy.ts.
    const BLOCKED: &[&str] = &[
        "oinas",
        "kettu",
        "kettu-desktop",
        "cua-driver",
        "sh.kettu.app",
        "sh.kettu.gpui",
        "1password",
        "1password 7",
        "bitwarden",
        "dashlane",
        "lastpass",
        "nordpass",
        "proton pass",
        "keepassxc",
        "keepass",
        "keychain access",
        "passwords",
        "enpass",
        "roboform",
        "keeper password manager",
        "system settings",
        "system preferences",
        "settings",
        "control panel",
        "systemsettings",
        "control",
        "consent",
        "mmc",
        "regedit",
        "taskmgr",
        "terminal",
        "iterm",
        "iterm2",
        "ghostty",
        "warp",
        "kitty",
        "wezterm",
        "alacritty",
        "hyper",
        "tabby",
        "windows terminal",
        "command prompt",
        "windows powershell",
        "powershell",
        "konsole",
        "xterm",
        "tilix",
        "terminator",
        "ptyxis",
        "windowsterminal",
        "wt",
        "cmd",
        "pwsh",
        "conhost",
        "openconsole",
        "wezterm-gui",
        "mintty",
        "google chrome",
        "chrome",
        "safari",
        "safari technology preview",
        "microsoft edge",
        "firefox",
        "arc",
        "brave browser",
        "opera",
        "vivaldi",
        "chromium",
        "orion",
        "msedge",
        "brave",
        "iexplore",
    ];
    if id.trim().is_empty()
        || [name, id].iter().any(|v| {
            let clean = v.trim().to_lowercase();
            BLOCKED.contains(&clean.trim_end_matches(".exe"))
        })
    {
        return false;
    }
    settings.get("blockedApps").is_none_or(|blocked| {
        blocked.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|item| item.trim().to_lowercase() != id.trim().to_lowercase())
            })
        })
    })
}

#[cfg(windows)]
pub(super) fn process_image(pid: u32) -> ResultOf<String> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    };
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    unsafe {
        let process =
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|_| "not_found")?;
        let probe = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        probe.map_err(|_| "not_found")?;
    }
    String::from_utf16(&buf[..len as usize]).map_err(|_| "invalid_result")
}

#[cfg(not(windows))]
pub(super) fn process_image(_: u32) -> ResultOf<String> {
    Err("driver_unavailable")
}

#[cfg(windows)]
pub(super) fn window_matches_pid(window_id: u64, pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow},
    };
    let Ok(raw) = usize::try_from(window_id) else {
        return false;
    };
    if raw == 0 {
        return false;
    }
    let hwnd = raw as HWND;
    let mut owner = 0u32;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        GetWindowThreadProcessId(hwnd, &mut owner);
    }
    owner == pid
}

#[cfg(not(windows))]
pub(super) fn window_matches_pid(_window_id: u64, _pid: u32) -> bool {
    false
}

#[cfg(windows)]
pub(super) fn window_title(window_id: u64) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{GetWindowTextW, IsWindow},
    };
    let raw = usize::try_from(window_id).ok()?;
    if raw == 0 {
        return None;
    }
    let hwnd = raw as HWND;
    let mut buf = [0u16; 512];
    let len = unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32)
    };
    if len <= 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    sanitize_window_title(&text)
}

#[cfg(not(windows))]
pub(super) fn window_title(_window_id: u64) -> Option<String> {
    None
}

#[cfg(windows)]
fn focus_local_window(pid: u32, window_id: u64) -> ResultOf<()> {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            BringWindowToTop, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE, SW_SHOW,
            SetForegroundWindow, ShowWindow,
        },
    };
    let raw = usize::try_from(window_id).map_err(|_| "invalid_request")?;
    if raw == 0 {
        return Err("operation_restricted");
    }
    let hwnd = raw as HWND;
    let mut owner = 0u32;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return Err("not_found");
        }
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner != pid {
            return Err("not_found");
        }
        let cmd = if IsIconic(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, cmd);
        let _ = BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd) == 0 && IsWindow(hwnd) == 0 {
            return Err("not_found");
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn focus_local_window(_pid: u32, _window_id: u64) -> ResultOf<()> {
    Err("operation_restricted")
}

fn computer_use_settings(raw: &Value) -> &Value {
    raw.get("computerUse")
        .or_else(|| raw.pointer("/desktopPreferences/computerUse"))
        .unwrap_or(&Value::Null)
}

fn classify_hub_error(err: &HubError) -> &'static str {
    if let HubError::Rpc(rpc) = err
        && rpc.code.as_str() == "conflict"
    {
        return "conflict";
    }
    err.code()
}

fn resolve_target_session(
    resume: &Resume,
    id: usize,
    explicit_session_id: Option<&str>,
    hold: Option<&Hold>,
) -> ResultOf<String> {
    if let Some(explicit) = explicit_session_id {
        let Some(active) = hold else {
            return Err("not_found");
        };
        if active.session_id != explicit {
            return Err("conflict");
        }
        return Ok(explicit.to_owned());
    }
    let row_session_id = resume.bound(id).ok_or("invalid_session_id")?;
    let Some(active) = hold else {
        return Err("not_found");
    };
    if active.session_id != row_session_id {
        // Never silently redirect or operate on a different session when a background
        // session holds the computer; callers must pass the explicit holding sessionId.
        return Err("conflict");
    }
    Ok(row_session_id.to_owned())
}

impl Local {
    fn reconcile_computer_hold(
        &mut self,
        _path: &Path,
        _resume: &Resume,
        _id: usize,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<Hold>> {
        self.computer.runtime.set_responses(responses);
        let settings = computer_use_settings(&self.raw).clone();
        let mut released_event = false;
        let hold = {
            let mut inner = self
                .computer
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());

            // Prune stale stopped session records whose turns are no longer running.
            let idle_limit = Duration::from_millis(HOLD_IDLE_MS);
            inner
                .stopped_sessions
                .retain(|sid, at| self.turns.owns(sid) || at.elapsed() < idle_limit);

            let mut should_release = false;
            if let Some(hold) = inner.hold.as_mut() {
                if hold.local_turn && !hold.session_id.is_empty() {
                    if self.turns.owns(&hold.session_id) {
                        hold.observed_running_turn = true;
                    } else if hold.observed_running_turn && !hold.in_flight {
                        should_release = true;
                    }
                }
                if !should_release && hold.target_host_name.is_none() {
                    if settings["enabled"] != true {
                        should_release = true;
                    } else if hold.source_host_name.is_some()
                        && settings["allowRemoteAgentAutomation"] != true
                    {
                        should_release = true;
                    } else if let Some(app_id) = hold.app_id.as_deref()
                        && !app_allowed(hold.app.as_deref().unwrap_or(""), app_id, &settings)
                    {
                        should_release = true;
                    }
                }
                if !should_release
                    && !hold.in_flight
                    && hold.control == Control::Agent
                    && hold.last_activity.elapsed() >= idle_limit
                {
                    should_release = true;
                }
            }

            if should_release {
                let sid = inner.hold.as_ref().map(|h| h.session_id.clone());
                if let Some(sid) = sid {
                    inner.stopped_sessions.remove(&sid);
                }
                inner.epoch = inner.epoch.wrapping_add(1);
                inner.hold = None;
                let cancel = inner.active_cancel.take();
                self.computer.runtime.wake.notify_all();
                drop(inner);
                if let Some(cancel_fn) = cancel {
                    cancel_fn();
                }
                released_event = true;
                None
            } else {
                inner.hold.clone()
            }
        };

        if released_event {
            services::notify(responses, "computer", vec![project_hold_event(None)])?;
        }
        Ok(hold)
    }

    fn verify_and_focus_hold_window(
        &mut self,
        hold: &Hold,
        settings: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if settings["enabled"] != true {
            if self.computer.runtime.release_current() {
                let _ = services::notify(responses, "computer", vec![project_hold_event(None)]);
            }
            return Err("operation_restricted");
        }
        let Some(window) = hold.window.as_ref() else {
            return Err("operation_restricted");
        };
        if window.pid == 0 || window.pid == std::process::id() {
            if self.computer.runtime.release_current() {
                let _ = services::notify(responses, "computer", vec![project_hold_event(None)]);
            }
            return Err("operation_restricted");
        }
        if let Some(app_id) = hold.app_id.as_deref()
            && !app_allowed(hold.app.as_deref().unwrap_or(""), app_id, settings)
        {
            if self.computer.runtime.release_current() {
                let _ = services::notify(responses, "computer", vec![project_hold_event(None)]);
            }
            return Err("operation_restricted");
        }

        let image_path = {
            #[cfg(test)]
            {
                if let Some(verifier) = self.computer.verify_window_override.as_ref() {
                    verifier(window.pid, window.id)?
                } else {
                    if !window_matches_pid(window.id, window.pid) {
                        self.clear_hold_window(&hold.session_id, responses)?;
                        return Err("not_found");
                    }
                    process_image(window.pid)?
                }
            }
            #[cfg(not(test))]
            {
                if !window_matches_pid(window.id, window.pid) {
                    self.clear_hold_window(&hold.session_id, responses)?;
                    return Err("not_found");
                }
                process_image(window.pid)?
            }
        };

        if let Some(expected_path) = hold.app_path.as_deref()
            && !image_path.eq_ignore_ascii_case(expected_path)
        {
            if self.computer.runtime.release_current() {
                let _ = services::notify(responses, "computer", vec![project_hold_event(None)]);
            }
            return Err("operation_restricted");
        }
        let exe_id = Path::new(&image_path)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid_result")?;
        if !app_allowed(hold.app.as_deref().unwrap_or(""), exe_id, settings) {
            if self.computer.runtime.release_current() {
                let _ = services::notify(responses, "computer", vec![project_hold_event(None)]);
            }
            return Err("operation_restricted");
        }

        #[cfg(test)]
        if let Some(focus) = self.computer.focus_override.as_ref() {
            return focus(window.pid, window.id);
        }
        focus_local_window(window.pid, window.id)
    }

    fn clear_hold_window(&self, session_id: &str, responses: &Sender<Event>) -> ResultOf<()> {
        let updated = {
            let mut inner = self
                .computer
                .runtime
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(hold) = inner.hold.as_mut()
                && hold.session_id == session_id
                && hold.window.is_some()
            {
                hold.window = None;
                Some(hold.clone())
            } else {
                None
            }
        };
        if let Some(hold) = updated {
            services::notify(responses, "computer", vec![project_hold_event(Some(&hold))])?;
        }
        Ok(())
    }

    fn dispatch_remote_control(
        &mut self,
        hold: &Hold,
        session_id: &str,
        remote_action: RemoteAction,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let Some(target_name) = clean_optional_text(hold.target_host_name.as_deref()) else {
            return Err("operation_restricted");
        };
        let host_id = match clean_optional_text(hold.target_host_id.as_deref()) {
            Some(id) => id,
            None => {
                #[cfg(test)]
                if self.computer.remote_override.is_some() {
                    target_name.clone()
                } else {
                    let hosts = self.hosts.as_ref().ok_or("not_found")?;
                    hosts
                        .tool_targets()?
                        .into_iter()
                        .find_map(|row| {
                            (row["name"].as_str() == Some(target_name.as_str())
                                || row["host_id"].as_str() == Some(target_name.as_str()))
                            .then(|| row["host_id"].as_str().map(str::to_owned))
                            .flatten()
                        })
                        .ok_or("not_found")?
                }
                #[cfg(not(test))]
                {
                    let hosts = self.hosts.as_ref().ok_or("not_found")?;
                    hosts
                        .tool_targets()?
                        .into_iter()
                        .find_map(|row| {
                            (row["name"].as_str() == Some(target_name.as_str())
                                || row["host_id"].as_str() == Some(target_name.as_str()))
                            .then(|| row["host_id"].as_str().map(str::to_owned))
                            .flatten()
                        })
                        .ok_or("not_found")?
                }
            }
        };

        let response = {
            #[cfg(test)]
            {
                if let Some(remote_fn) = self.computer.remote_override.as_ref() {
                    remote_fn(&host_id, session_id, remote_action.as_str())?
                } else {
                    let destination = self
                        .hosts
                        .as_mut()
                        .ok_or("not_found")?
                        .destination(&host_id)?;
                    destination
                        .channel
                        .request_json(
                            "computer.remoteControl",
                            json!({
                                "sourceSessionId": session_id,
                                "action": remote_action.as_str(),
                            }),
                            Some(REMOTE_CONTROL_TIMEOUT),
                        )
                        .map_err(|err| classify_hub_error(&err))?
                }
            }
            #[cfg(not(test))]
            {
                let destination = self
                    .hosts
                    .as_mut()
                    .ok_or("not_found")?
                    .destination(&host_id)?;
                destination
                    .channel
                    .request_json(
                        "computer.remoteControl",
                        json!({
                            "sourceSessionId": session_id,
                            "action": remote_action.as_str(),
                        }),
                        Some(REMOTE_CONTROL_TIMEOUT),
                    )
                    .map_err(|err| classify_hub_error(&err))?
            }
        };

        let next_hold = if let Some(remote_hold) = response.get("hold").and_then(Value::as_object) {
            let app = clean_optional_text(remote_hold.get("app").and_then(Value::as_str));
            let control = if remote_hold.get("control").and_then(Value::as_str) == Some("you") {
                Control::You
            } else {
                Control::Agent
            };
            let updated = {
                let mut inner = self
                    .computer
                    .runtime
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(active) = inner.hold.as_mut()
                    && active.session_id == session_id
                {
                    active.app = app.clone();
                    active.control = control;
                    active.last_activity = Instant::now();
                    Some(active.clone())
                } else {
                    None
                }
            };
            if let Some(active) = updated {
                services::notify(
                    responses,
                    "computer",
                    vec![project_hold_event(Some(&active))],
                )?;
            }
            json!({
                "app": app,
                "paused": control == Control::You,
            })
        } else {
            let _ = self.computer.runtime.stop_session(session_id);
            services::notify(responses, "computer", vec![project_hold_event(None)])?;
            Value::Null
        };

        Ok(json!({
            "ok": true,
            "action": "remoteControl",
            "sessionId": session_id,
            "hold": next_hold,
        }))
    }

    pub(super) fn stop_active_computer(&mut self, responses: &Sender<Event>) -> ResultOf<Value> {
        if self.computer.runtime.stop_any() {
            services::notify(responses, "computer", vec![project_hold_event(None)])?;
        }
        Ok(json!({ "stopped": true }))
    }

    pub(super) fn computer_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let req = parse_request(data)?;
        let hold = self.reconcile_computer_hold(path, resume, id, responses)?;

        if matches!(req.action, Action::Status) {
            let row_session_id = req.session_id.as_deref().or_else(|| resume.bound(id));
            let mut fields = project_hold_fields(hold.as_ref());
            let held = fields["held"].as_bool().unwrap_or(false);
            let matches_session =
                held && row_session_id.is_some() && fields["sessionId"].as_str() == row_session_id;
            let supports_local_show = fields["hasWindow"].as_bool().unwrap_or(false)
                && fields["targetHostName"].is_null();
            if let Some(map) = fields.as_object_mut() {
                map.insert("ok".to_owned(), json!(true));
                map.insert("matchesSession".to_owned(), json!(matches_session));
                map.insert("platform".to_owned(), json!(node_platform()));
                map.insert("supportsLocalShow".to_owned(), json!(supports_local_show));
                map.insert("remoteWorkspace".to_owned(), json!(false));
            }
            return Ok(fields);
        }

        let session_id =
            resolve_target_session(resume, id, req.session_id.as_deref(), hold.as_ref())?;
        let active = hold.ok_or("not_found")?;

        match req.action {
            Action::Status => unreachable!(),
            Action::Show => {
                if active.target_host_name.is_some() {
                    return Err("operation_restricted");
                }
                let settings = computer_use_settings(&self.raw).clone();
                self.verify_and_focus_hold_window(&active, &settings, responses)?;
                Ok(json!({
                    "ok": true,
                    "action": "show",
                    "sessionId": session_id,
                }))
            }
            Action::Stop => {
                if active.target_host_name.is_some() {
                    let _ = self.dispatch_remote_control(
                        &active,
                        &session_id,
                        RemoteAction::Stop,
                        responses,
                    )?;
                    return Ok(json!({
                        "ok": true,
                        "action": "stop",
                        "sessionId": session_id,
                        "hold": null,
                    }));
                }
                self.computer.runtime.stop_session(&session_id)?;
                services::notify(responses, "computer", vec![project_hold_event(None)])?;
                Ok(json!({
                    "ok": true,
                    "action": "stop",
                    "sessionId": session_id,
                    "hold": null,
                }))
            }
            Action::TakeOver => {
                if active.target_host_name.is_some() {
                    let res = self.dispatch_remote_control(
                        &active,
                        &session_id,
                        RemoteAction::TakeOver,
                        responses,
                    )?;
                    return Ok(json!({
                        "ok": true,
                        "action": "takeOver",
                        "sessionId": session_id,
                        "hold": res["hold"].clone(),
                    }));
                }
                let updated = self
                    .computer
                    .runtime
                    .set_control(&session_id, Control::You)?;
                services::notify(
                    responses,
                    "computer",
                    vec![project_hold_event(Some(&updated))],
                )?;
                Ok(json!({
                    "ok": true,
                    "action": "takeOver",
                    "sessionId": session_id,
                    "hold": {
                        "app": clean_optional_text(updated.app.as_deref()),
                        "paused": true,
                    },
                }))
            }
            Action::HandBack => {
                if active.target_host_name.is_some() {
                    let res = self.dispatch_remote_control(
                        &active,
                        &session_id,
                        RemoteAction::HandBack,
                        responses,
                    )?;
                    return Ok(json!({
                        "ok": true,
                        "action": "handBack",
                        "sessionId": session_id,
                        "hold": res["hold"].clone(),
                    }));
                }
                let updated = self
                    .computer
                    .runtime
                    .set_control(&session_id, Control::Agent)?;
                services::notify(
                    responses,
                    "computer",
                    vec![project_hold_event(Some(&updated))],
                )?;
                Ok(json!({
                    "ok": true,
                    "action": "handBack",
                    "sessionId": session_id,
                    "hold": {
                        "app": clean_optional_text(updated.app.as_deref()),
                        "paused": false,
                    },
                }))
            }
            Action::RemoteControl(remote_action) => {
                self.dispatch_remote_control(&active, &session_id, remote_action, responses)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_local() -> (
        tempfile::TempDir,
        PathBuf,
        Local,
        Workspace,
        Sender<Event>,
        Receiver<Event>,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(tmp.path()), false).unwrap();
        fs::create_dir_all(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        local.computer = State::isolated();
        local.raw["computerUse"] = json!({
            "enabled": true,
            "allowRemoteAgentAutomation": true,
            "blockedApps": [{"id": "forbidden.exe", "name": "Forbidden"}],
        });
        let (tx, rx) = bounded(32);
        let ws = Workspace::new(&tx, Workspace::terminals(&tx));
        (tmp, path, local, ws, tx, rx)
    }

    fn bind_rows(resume: &mut Resume, rows: &[(usize, &str)]) {
        for (id, sid) in rows {
            resume
                .sessions
                .push(((*sid).to_owned(), format!("h-{sid}")));
            resume
                .rows
                .insert(id.to_string(), json!({"op": "open", "session": sid}));
        }
    }

    fn sample_hold(session_id: &str) -> Hold {
        Hold {
            session_id: session_id.to_owned(),
            agent_id: Some("claude-code".to_owned()),
            agent_name: Some("Claude Code".to_owned()),
            app_id: Some("notepad.exe".to_owned()),
            app: Some("Notepad".to_owned()),
            app_path: Some(r"C:\Windows\System32\notepad.exe".to_owned()),
            window: Some(WindowRef {
                pid: 4242,
                id: 9001,
                title: Some("Notes.txt".to_owned()),
            }),
            control: Control::Agent,
            source_host_name: None,
            source_session_id: None,
            target_host_name: None,
            target_host_id: None,
            local_turn: false,
            observed_running_turn: false,
            in_flight: false,
            last_activity: Instant::now(),
        }
    }

    #[test]
    fn hold_projection_matches_wire_and_strips_app_path() {
        let hold = sample_hold("sess-bg-2");
        let event = project_hold_event(Some(&hold));
        assert_eq!(
            event,
            json!({
                "event": "computerHold",
                "held": true,
                "sessionId": "sess-bg-2",
                "agentId": "claude-code",
                "agentName": "Claude Code",
                "app": "Notepad",
                "windowTitle": "Notes.txt",
                "hasWindow": true,
                "control": "agent",
                "paused": false,
                "sourceHostName": null,
                "sourceSessionId": null,
                "targetHostName": null,
            })
        );
        assert!(!event.to_string().contains("System32"));
        assert!(!event.to_string().contains("appPath"));

        let empty = project_hold_event(None);
        assert_eq!(empty["event"], "computerHold");
        assert_eq!(empty["held"], false);
        assert_eq!(empty["sessionId"], Value::Null);
        assert_eq!(empty["paused"], false);
    }

    #[test]
    fn status_and_control_actions_enforce_session_targeting_and_emit_events() {
        let (_tmp, path, mut local, mut ws, tx, rx) = test_local();
        let mut resume = Resume::new(None);
        bind_rows(&mut resume, &[(0, "sess-active-0"), (2, "sess-bg-2")]);

        // Status with no active hold.
        let idle = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "status"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(idle["ok"], true);
        assert_eq!(idle["held"], false);
        assert_eq!(idle["matchesSession"], false);
        assert_eq!(idle["supportsLocalShow"], false);
        assert_eq!(idle["remoteWorkspace"], false);
        assert_eq!(idle["platform"], node_platform());

        // Explicit sessionId fails closed with not_found when no hold is active.
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "stop", "sessionId": "sess-bg-2"}),
                &mut ws,
                &tx,
            ),
            Err("not_found")
        );

        // Background session holds the computer: active row 0 must not silently target row 0.
        let mut bg = sample_hold("sess-bg-2");
        bg.control = Control::You;
        local.computer.set_hold_for_test(Some(bg));

        let status = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "status"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(status["held"], true);
        assert_eq!(status["matchesSession"], false);
        assert_eq!(status["sessionId"], "sess-bg-2");
        assert_eq!(status["paused"], true);
        assert_eq!(status["control"], "you");
        assert_eq!(status["supportsLocalShow"], true);

        // Unscoped or stale sessionId rejects with conflict.
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "handBack"}),
                &mut ws,
                &tx,
            ),
            Err("conflict")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "handBack", "sessionId": "sess-active-0"}),
                &mut ws,
                &tx,
            ),
            Err("conflict")
        );

        // Explicit holding sessionId succeeds and emits computerHold event.
        let handed = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "handBack", "sessionId": "sess-bg-2"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            handed,
            json!({
                "ok": true,
                "action": "handBack",
                "sessionId": "sess-bg-2",
                "hold": { "app": "Notepad", "paused": false },
            })
        );
        assert!(rx.try_recv().is_ok());

        let taken = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "takeOver", "sessionId": "sess-bg-2"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            taken,
            json!({
                "ok": true,
                "action": "takeOver",
                "sessionId": "sess-bg-2",
                "hold": { "app": "Notepad", "paused": true },
            })
        );
        assert!(rx.try_recv().is_ok());

        let stopped = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "stop", "sessionId": "sess-bg-2"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            stopped,
            json!({
                "ok": true,
                "action": "stop",
                "sessionId": "sess-bg-2",
                "hold": null,
            })
        );
        assert!(rx.try_recv().is_ok());
        assert!(local.computer.runtime().snapshot().is_none());
    }

    #[test]
    fn show_enforces_local_policy_and_blocked_apps() {
        let (_tmp, path, mut local, mut ws, tx, _rx) = test_local();
        let mut resume = Resume::new(None);
        bind_rows(&mut resume, &[(0, "sess-0")]);

        let focus_calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&focus_calls);
        local.computer.focus_override = Some(Box::new(move |pid, wid| {
            assert_eq!(pid, 4242);
            assert_eq!(wid, 9001);
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));
        local.computer.verify_window_override = Some(Box::new(|_, _| {
            Ok(r"C:\Windows\System32\notepad.exe".to_owned())
        }));

        local
            .computer
            .set_hold_for_test(Some(sample_hold("sess-0")));
        let shown = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "show", "sessionId": "sess-0"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            shown,
            json!({"ok": true, "action": "show", "sessionId": "sess-0"})
        );
        assert_eq!(focus_calls.load(Ordering::SeqCst), 1);

        // User-blocked executable (or mismatched process image) is refused and releases the hold.
        let mut blocked_hold = sample_hold("sess-0");
        blocked_hold.app_path = Some(r"C:\Apps\forbidden.exe".to_owned());
        local.computer.set_hold_for_test(Some(blocked_hold));
        local.computer.verify_window_override =
            Some(Box::new(|_, _| Ok(r"C:\Apps\forbidden.exe".to_owned())));
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "show", "sessionId": "sess-0"}),
                &mut ws,
                &tx,
            ),
            Err("operation_restricted")
        );
        assert!(local.computer.runtime().snapshot().is_none());
        assert_eq!(focus_calls.load(Ordering::SeqCst), 1);

        // Turning off computerUse.enabled refuses show and clears hold.
        local
            .computer
            .set_hold_for_test(Some(sample_hold("sess-0")));
        local.raw["computerUse"]["enabled"] = json!(false);
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "show", "sessionId": "sess-0"}),
                &mut ws,
                &tx,
            ),
            Err("not_found")
        );
    }

    #[test]
    fn remote_control_dispatches_and_blocks_local_show() {
        let (_tmp, path, mut local, mut ws, tx, _rx) = test_local();
        let mut resume = Resume::new(None);
        bind_rows(&mut resume, &[(0, "sess-active"), (2, "sess-bg")]);

        let mut remote_hold = sample_hold("sess-bg");
        remote_hold.target_host_name = Some("Lab Linux".to_owned());
        remote_hold.target_host_id = Some("host-lab-1".to_owned());
        remote_hold.window = None;
        local.computer.set_hold_for_test(Some(remote_hold));

        // Local show is restricted when driving a paired remote computer.
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "show", "sessionId": "sess-bg"}),
                &mut ws,
                &tx,
            ),
            Err("operation_restricted")
        );

        local.computer.remote_override = Some(Box::new(|host, sid, action| {
            assert_eq!(host, "host-lab-1");
            assert_eq!(sid, "sess-bg");
            match action {
                "take-over" => Ok(json!({"hold": {"app": "Finder", "control": "you"}})),
                "hand-back" => Ok(json!({"hold": {"app": "Finder", "control": "agent"}})),
                "release" | "stop" => Ok(json!({"hold": null})),
                _ => Err("invalid_request"),
            }
        }));

        let taken = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({
                    "action": "remoteControl",
                    "remoteAction": "take-over",
                    "sessionId": "sess-bg",
                }),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            taken,
            json!({
                "ok": true,
                "action": "remoteControl",
                "sessionId": "sess-bg",
                "hold": { "app": "Finder", "paused": true },
            })
        );

        let handed = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({
                    "action": "remoteControl",
                    "remoteAction": "hand-back",
                    "sessionId": "sess-bg",
                }),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            handed,
            json!({
                "ok": true,
                "action": "remoteControl",
                "sessionId": "sess-bg",
                "hold": { "app": "Finder", "paused": false },
            })
        );

        let released = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({
                    "action": "remoteControl",
                    "remoteAction": "release",
                    "sessionId": "sess-bg",
                }),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(
            released,
            json!({
                "ok": true,
                "action": "remoteControl",
                "sessionId": "sess-bg",
                "hold": null,
            })
        );
        assert!(local.computer.runtime().snapshot().is_none());
    }

    #[test]
    fn incoming_remote_hold_allows_local_controls_and_respects_remote_gate() {
        let (_tmp, path, mut local, mut ws, tx, _rx) = test_local();
        let mut resume = Resume::new(None);
        bind_rows(&mut resume, &[(0, "sess-active")]);

        let mut incoming = sample_hold("remote-host-1:sess-42");
        incoming.source_host_name = Some("Studio Mac".to_owned());
        incoming.source_session_id = Some("sess-42".to_owned());
        local.computer.set_hold_for_test(Some(incoming));

        let taken = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "takeOver", "sessionId": "remote-host-1:sess-42"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(taken["hold"]["paused"], true);

        // Disabling allowRemoteAgentAutomation clears the incoming remote hold.
        local.raw["computerUse"]["allowRemoteAgentAutomation"] = json!(false);
        let status = local
            .computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "status"}),
                &mut ws,
                &tx,
            )
            .unwrap();
        assert_eq!(status["held"], false);
    }

    #[test]
    fn request_validation_rejects_unexpected_fields_invalid_ids_and_unknown_actions() {
        let (_tmp, path, mut local, mut ws, tx, _rx) = test_local();
        let mut resume = Resume::new(None);
        bind_rows(&mut resume, &[(0, "sess-0")]);

        assert_eq!(
            local.computer_service(&path, &mut resume, 0, &json!("bad"), &mut ws, &tx),
            Err("invalid_request")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "stop", "extra": 1}),
                &mut ws,
                &tx,
            ),
            Err("unexpected_field")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "unknown"}),
                &mut ws,
                &tx,
            ),
            Err("unsupported_op")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "stop", "sessionId": "bad\nid"}),
                &mut ws,
                &tx,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                0,
                &json!({"action": "remoteControl", "remoteAction": "reboot"}),
                &mut ws,
                &tx,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            local.computer_service(
                &path,
                &mut resume,
                99,
                &json!({"action": "stop"}),
                &mut ws,
                &tx,
            ),
            Err("invalid_session_id")
        );
    }

    #[test]
    fn remote_control_revokes_inflight_input_and_blocks_reacquisition_until_drop() {
        let state = State::isolated();
        let runtime = state.runtime();
        let cancelled = CancelToken::default();
        let execution = runtime.begin_execution(&cancelled, false).unwrap();
        let lease = runtime.remote_control().unwrap();
        assert!(cancelled.is_cancelled());
        assert!(matches!(runtime.remote_control(), Err("conflict")));
        let next = CancelToken::default();
        assert!(matches!(
            runtime.begin_execution(&next, false),
            Err("operation_restricted")
        ));
        let (tx, _rx) = bounded(2);
        assert!(matches!(
            state.owner("s", "codex", &tx),
            Err("operation_restricted")
        ));
        drop(lease);
        let next_execution = runtime.begin_execution(&next, false).unwrap();
        drop(execution);
        runtime.stop_any();
        assert!(next.is_cancelled());
        drop(next_execution);
    }

    #[test]
    fn hardware_runtime_pauses_on_take_over_and_unblocks_on_hand_back_or_stop() {
        use std::sync::atomic::AtomicBool;

        let state = State::isolated();
        let rt = state.runtime();
        let mut hold = sample_hold("sess-1");
        hold.control = Control::You;
        state.set_hold_for_test(Some(hold));

        let rt_bg = Arc::clone(&rt);
        let flag = Arc::new(AtomicBool::new(false));
        let flag_check = Arc::clone(&flag);
        let flag_cancel = Arc::clone(&flag);
        let waiter = thread::spawn(move || {
            let guard = rt_bg.begin_execution_with(
                true,
                move || flag_check.load(Ordering::Acquire),
                Box::new(move || flag_cancel.store(true, Ordering::Release)),
            )?;
            Ok::<u64, &'static str>(guard.epoch())
        });
        thread::sleep(Duration::from_millis(40));
        assert!(!waiter.is_finished());
        rt.set_control("sess-1", Control::Agent).unwrap();
        assert!(waiter.join().unwrap().is_ok());

        // Stop while paused immediately aborts wait and fires cancel hook.
        rt.set_control("sess-1", Control::You).unwrap();
        let rt_stop = Arc::clone(&rt);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_check = Arc::clone(&stop_flag);
        let stop_cancel = Arc::clone(&stop_flag);
        let waiter_stop = thread::spawn(move || {
            rt_stop
                .begin_execution_with(
                    true,
                    move || stop_check.load(Ordering::Acquire),
                    Box::new(move || stop_cancel.store(true, Ordering::Release)),
                )
                .map(|_| ())
        });
        thread::sleep(Duration::from_millis(40));
        rt.stop_session("sess-1").unwrap();
        assert_eq!(waiter_stop.join().unwrap(), Err("cancelled"));
        assert!(stop_flag.load(Ordering::Acquire));

        // Recording a hardware hold populates wire fields without leaking app_path.
        let rt_rec = state.runtime();
        let rec_flag = Arc::new(AtomicBool::new(false));
        let rec_check = Arc::clone(&rec_flag);
        let rec_cancel = Arc::clone(&rec_flag);
        let guard = rt_rec
            .begin_execution_with(
                false,
                move || rec_check.load(Ordering::Acquire),
                Box::new(move || rec_cancel.store(true, Ordering::Release)),
            )
            .unwrap();
        rt_rec
            .record_hardware_hold(
                guard.epoch(),
                "session-1",
                "codex",
                "Notes".to_owned(),
                "notes.exe".to_owned(),
                r"C:\SecretPath\notes.exe".to_owned(),
                Some(WindowRef {
                    pid: 77,
                    id: 88,
                    title: Some("Draft\u{0007}".to_owned()),
                }),
            )
            .unwrap();
        let snap = rt_rec.snapshot().unwrap();
        assert_eq!(snap.app.as_deref(), Some("Notes"));
        assert_eq!(snap.app_id.as_deref(), Some("notes.exe"));
        assert_eq!(snap.app_path.as_deref(), Some(r"C:\SecretPath\notes.exe"));
        let projected = project_hold_fields(Some(&snap));
        assert_eq!(projected["app"], "Notes");
        assert_eq!(projected["windowTitle"], "Draft");
        assert_eq!(projected["hasWindow"], true);
        assert!(!projected.to_string().contains("SecretPath"));
        drop(guard);
        assert!(!rt_rec.snapshot().unwrap().in_flight);
    }
}
