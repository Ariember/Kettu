//! Native remote desktop viewer over the same authenticated binary Data Lane
//! as the host connection. No JSON or clipboard fallback for frame transfer.
use super::*;
use kettu_host_core::desktop::ssh::{
    hub::SshHostHub,
    tunnels::{
        CancelToken, LaneTarget, MuxStreamHandle, OpenStreamOptions, RemoteTunnelsHub, StreamEvent,
    },
};
use std::sync::{Mutex, mpsc};

mod clipboard;
mod stream;
mod wire;

#[derive(Default)]
pub(super) struct State {
    next: u32,
    active: Option<u32>,
    sessions: HashMap<u32, Session>,
}

struct Session {
    host: String,
    cancel: CancelToken,
    tx: mpsc::SyncSender<Value>,
    view: Arc<Mutex<View>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel("viewer_closed");
    }
}

struct View {
    summary: Value,
    wants_control: bool,
    confirmed: bool,
    paused: Option<Instant>,
    keyframe: Option<Instant>,
    sent: VecDeque<u32>,
    decode_ms: Option<f64>,
    clipboard_enabled: bool,
    clipboard_epoch: u64,
    focused: bool,
}

impl View {
    fn new(seq: u32, host: &Value, quality: &Value, display: &Value) -> Self {
        Self {
            summary: json!({"sessionSeq":seq,"hostId":host["id"],"hostName":host["name"],
                "phase":"connecting","mode":"view","quality":quality,"routeKind":null,"viewerId":null,
                "displays":[],"activeDisplayIndex":display.as_u64().unwrap_or(0),
                "width":null,"height":null,"activeController":null,"agentOperator":null}),
            wants_control: false,
            confirmed: false,
            paused: None,
            keyframe: None,
            sent: VecDeque::new(),
            decode_ms: None,
            clipboard_enabled: false,
            clipboard_epoch: 0,
            focused: false,
        }
    }

    fn controlling(&self) -> bool {
        self.wants_control && self.confirmed && self.summary["phase"] == "live"
    }

    fn allows_clipboard(&self) -> bool {
        self.clipboard_enabled
            && self.controlling()
            && self.summary["clipboard"] == true
            && self.summary["viewerId"].is_string()
            && (self.summary["activeController"].is_null()
                || self.summary["activeController"]["viewerId"] == self.summary["viewerId"])
    }

    fn blur(&mut self) {
        self.focused = false;
        self.clipboard_epoch = self.clipboard_epoch.wrapping_add(1);
    }

    fn revoke(&mut self) {
        self.blur();
        self.wants_control = false;
        self.confirmed = false;
        self.summary["mode"] = json!("view");
    }
}

impl State {
    pub(super) fn active(&self) -> bool {
        self.sessions.values().any(|s| !s.cancel.is_cancelled())
    }
}

impl Local {
    pub(super) fn sync_rd_settings(&self) {
        let enabled = clipboard::enabled(&self.raw);
        for session in self.rd.sessions.values() {
            if let Ok(mut view) = session.view.lock()
                && view.clipboard_enabled != enabled
            {
                view.clipboard_enabled = enabled;
                if !enabled {
                    view.blur();
                }
            }
        }
    }

    pub(super) fn rd_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        if id != 0 {
            return Err("invalid_session_id");
        }
        let action = wire::validate(data)?;
        self.rd.sessions.retain(|_, s| !s.cancel.is_cancelled());
        if action == "list" || action == "open" {
            let hosts = self.rd_directory(path, resume)?;
            let rows = hosts.rd_hosts()?;
            if action == "list" {
                let mut snapshots = Vec::new();
                let mut active = Value::Null;
                for (seq, session) in &self.rd.sessions {
                    let view = session.view.lock().map_err(|_| "request_failed")?;
                    let mut summary = view.summary.clone();
                    if let Some(at) = view.paused {
                        summary["idleRemainingMs"] =
                            json!(300_000u64.saturating_sub(at.elapsed().as_millis() as u64));
                    } else if Some(*seq) == self.rd.active {
                        active = summary.clone();
                    }
                    snapshots.push(summary);
                }
                return Ok(
                    json!({"action":"list","hosts":rows,"sessions":snapshots,"session":active}),
                );
            }
            let host = data["hostId"].as_str().ok_or("invalid_request")?;
            let row = rows.iter().find(|r| r["id"] == host).ok_or("not_found")?;
            let (hub, generation) = hosts.desktop_link(host)?;
            let seq = self.rd.next.checked_add(1).ok_or("conflict")?;
            let mut viewer = [0; 8];
            getrandom::fill(&mut viewer).map_err(|_| "request_failed")?;
            let viewer = format!("rd_{:016x}", u64::from_be_bytes(viewer));
            let quality = data.get("quality").cloned().unwrap_or(json!("auto"));
            let mut view = View::new(seq, row, &quality, &data["displayIndex"]);
            view.clipboard_enabled = clipboard::enabled(&self.raw);
            let summary = view.summary.clone();
            let mut meta = json!({"viewerId":viewer,"mode":"view","codec":"jpeg","quality":quality,"localCursor":false});
            if view.clipboard_enabled {
                meta["clipboard"] = json!(true);
            }
            if let Some(index) = data.get("displayIndex") {
                meta["displayIndex"] = index.clone();
            }
            let (tx, rx) = mpsc::sync_channel(64);
            let session = Session {
                host: host.to_owned(),
                cancel: CancelToken::new(),
                tx,
                view: Arc::new(Mutex::new(view)),
            };
            let worker = stream::Viewer {
                host: session.host.clone(),
                seq,
                generation,
                hub,
                view: session.view.clone(),
                cancel: session.cancel.clone(),
                responses: responses.clone(),
                viewer,
                offered_clipboard: meta["clipboard"] == true,
                route: if row["via"] == "ssh" { "ssh" } else { "direct" },
            };
            let active = self.rd.active;
            self.rd
                .sessions
                .retain(|key, s| Some(*key) != active && s.host != host);
            thread::Builder::new()
                .name("desktop-rd".into())
                .spawn(move || worker.run(meta, rx))
                .map_err(|_| "request_failed")?;
            self.rd.sessions.insert(seq, session);
            self.rd.next = seq;
            self.rd.active = Some(seq);
            return Ok(json!({"action":"open","session":summary}));
        }
        let requested = data["sessionSeq"].as_u64().map(|n| n as u32);
        if action == "close" {
            let target = requested.or(self.rd.active);
            let closed = target.and_then(|n| self.rd.sessions.remove(&n)).is_some();
            if target == self.rd.active {
                self.rd.active = None;
            }
            let mut reply = json!({"action":"close","closed":closed});
            if !closed
                && requested.is_some_and(|n| n <= self.rd.next || !self.rd.sessions.is_empty())
            {
                reply["stale"] = json!(true);
            }
            return Ok(reply);
        }
        let seq = requested.ok_or("invalid_request")?;
        let Some(session) = self.rd.sessions.get(&seq) else {
            return if matches!(action, "ack" | "releaseAll") {
                Ok(json!({"action":action,"ok":true,"stale":true}))
            } else {
                Err("session_closed")
            };
        };
        let mut v = session.view.lock().map_err(|_| "request_failed")?;
        let send = |message: Value| {
            session.tx.try_send(message).map_err(|e| match e {
                mpsc::TrySendError::Disconnected(_) => "session_closed",
                mpsc::TrySendError::Full(_) => "session_busy",
            })
        };
        if action == "ack" {
            let n = data["seq"].as_u64().ok_or("invalid_request")? as u32;
            if let Some(pos) = v.sent.iter().position(|s| *s == n) {
                v.sent.drain(..=pos);
            }
            if data.get("decodeMs").is_some() {
                v.decode_ms = data["decodeMs"].as_f64();
            }
            return Ok(json!({"action":"ack","ok":true}));
        }
        if action == "releaseAll" {
            v.blur();
            if v.summary["phase"] == "live" {
                send(json!({"type":"input.releaseAll"}))?;
            }
            return Ok(json!({"action":action,"ok":true}));
        }
        if action == "pause" && matches!(v.summary["phase"].as_str(), Some("live" | "paused")) {
            let paused = data["paused"] == true;
            if !paused
                && self
                    .rd
                    .active
                    .is_some_and(|n| n != seq && self.rd.sessions.contains_key(&n))
            {
                return Err("session_busy");
            }
            if paused && v.paused.is_none() {
                v.blur();
                send(json!({"type":"input.releaseAll"}))?;
                send(json!({"type":"video.pause","paused":true}))?;
                v.paused = Some(Instant::now());
                v.summary["phase"] = json!("paused");
                self.rd.active = None;
            } else if !paused && v.paused.is_some() {
                send(json!({"type":"video.pause","paused":false}))?;
                v.paused = None;
                v.summary["phase"] = json!("live");
                self.rd.active = Some(seq);
                send(json!({"type":"video.requestKeyframe"}))?;
            }
            return Ok(json!({"action":"pause","sessionSeq":seq,"paused":paused,
                "phase":v.summary["phase"],"idleSuspendMs":300000}));
        }
        if v.summary["phase"] != "live" || self.rd.active != Some(seq) {
            return Err("session_not_started");
        }
        match action {
            "input" => {
                if !v.controlling() {
                    return Err("operation_restricted");
                }
                send(json!({"type":"input","event":data["event"]}))?;
            }
            "clipboardFocus" | "clipboardPaste" => {
                if !v.allows_clipboard() || (action == "clipboardPaste" && !v.focused) {
                    return Err("operation_restricted");
                }
                send(
                    json!({"type":"local.clipboard","paste":action=="clipboardPaste","epoch":v.clipboard_epoch}),
                )?;
                v.focused = true;
            }
            "setMode" => {
                if data["mode"] == "view" {
                    v.revoke();
                    send(json!({"type":"input.releaseAll"}))?;
                }
                send(json!({"type":"session.setMode","mode":data["mode"]}))?;
                v.wants_control = data["mode"] == "control";
                return Ok(json!({"action":action,"mode":v.summary["mode"],"sessionSeq":seq}));
            }
            "takeOver" => {
                send(json!({"type":"session.takeOver"}))?;
                v.wants_control = true;
            }
            "setQuality" => {
                send(json!({"type":"session.setQuality","quality":data["quality"]}))?;
                v.summary["quality"] = data["quality"].clone();
                return Ok(data.clone());
            }
            "selectDisplay" => {
                if !v.summary["displays"]
                    .as_array()
                    .is_some_and(|ds| ds.iter().any(|d| d["index"] == data["displayIndex"]))
                {
                    return Err("invalid_request");
                }
                send(json!({"type":"input.releaseAll"}))?;
                send(json!({"type":"session.selectDisplay","displayIndex":data["displayIndex"]}))?;
                v.summary["activeDisplayIndex"] = data["displayIndex"].clone();
                return Ok(data.clone());
            }
            "requestKeyframe" => {
                if v.keyframe
                    .is_none_or(|at| at.elapsed() >= Duration::from_millis(300))
                {
                    send(json!({"type":"video.requestKeyframe"}))?;
                    v.keyframe = Some(Instant::now());
                }
            }
            _ => return Err("unsupported_op"),
        }
        Ok(json!({"action":action,"sessionSeq":seq,"ok":true}))
    }
}
