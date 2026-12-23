//! Live interactive artifact frame controller bridging GPUI, `ArtifactsService`, and the
//! isolated bidirectional WebView window (`frame_window`).
use std::collections::HashMap;

use gpui::{Context, Task};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{
        ActionKind, DetailTab, PendingAction,
        frame_window::{self, ArtifactFrameEvent, WindowGuard},
    },
};

const MAX_PAGE_LOGS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum FrameStatus {
    #[default]
    Idle,
    Opening,
    Live,
    Error(String),
}

#[derive(Clone, Debug)]
struct PendingFrameOpen {
    row_id: usize,
    token: u32,
    generation: u64,
    artifact_id: String,
    reload_existing: bool,
}

#[derive(Clone, Debug)]
struct PendingFrameBridge {
    generation: u64,
    req_id: String,
}

#[derive(Default)]
pub(crate) struct ArtifactFrameState {
    pub(crate) generation: u64,
    pub(crate) artifact_id: Option<String>,
    pub(crate) version: u64,
    pub(crate) path: String,
    pub(crate) status: FrameStatus,
    pub(crate) selected_summary: Option<String>,
    pub(crate) logs: Vec<String>,
    pub(crate) last_dark: bool,
    guard: Option<WindowGuard>,
    _task: Option<Task<()>>,
    open_pending: Option<PendingFrameOpen>,
    vfs_pending: HashMap<(usize, u32), PendingFrameBridge>,
    runtime_pending: HashMap<(usize, u32), PendingFrameBridge>,
}

impl ArtifactFrameState {
    pub(crate) fn is_open_for(&self, artifact_id: &str) -> bool {
        self.artifact_id.as_deref() == Some(artifact_id)
            && matches!(self.status, FrameStatus::Opening | FrameStatus::Live)
    }

    pub(crate) fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.guard = None;
        self._task = None;
        self.open_pending = None;
        self.vfs_pending.clear();
        self.runtime_pending.clear();
        self.selected_summary = None;
        self.logs.clear();
        self.status = FrameStatus::Idle;
    }

    pub(crate) fn tell(&self, payload: &Value) -> bool {
        self.guard.as_ref().is_some_and(|g| g.tell(payload))
    }

    pub(crate) fn push_log(&mut self, text: String) {
        if self.logs.len() >= MAX_PAGE_LOGS {
            self.logs.remove(0);
        }
        self.logs.push(text);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireFrameOpenPayload {
    artifact_id: String,
    title: String,
    version: u64,
    path: String,
    bridge_token: String,
    document: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireReadFilePayload {
    #[serde(rename = "type")]
    mime_type: String,
    base64: String,
}

fn theme_tokens_json(dark: bool) -> Value {
    if dark {
        json!({
            "mode": "dark",
            "tokens": {
                "--bg-app": "#141416",
                "--bg-sidebar": "#18181b",
                "--bg-surface": "#212124",
                "--bg-subtle": "#2a2a2d",
                "--border-default": "rgb(255 255 255 / 12%)",
                "--border-subtle": "rgb(255 255 255 / 8%)",
                "--text-primary": "#e4e4e7",
                "--text-secondary": "#ababad",
                "--text-tertiary": "#8f8f94",
                "--control-on": "#5b9aff",
                "--primary-from": "rgb(91 154 255 / 16%)",
                "--primary-foreground": "#a3c6ff"
            }
        })
    } else {
        json!({
            "mode": "light",
            "tokens": {
                "--bg-app": "#ffffff",
                "--bg-sidebar": "#f8f8f8",
                "--bg-surface": "#ffffff",
                "--bg-subtle": "#f4f4f5",
                "--border-default": "rgb(0 0 0 / 10%)",
                "--border-subtle": "rgb(0 0 0 / 6%)",
                "--text-primary": "#262626",
                "--text-secondary": "#5c5c5c",
                "--text-tertiary": "#737373",
                "--control-on": "#0060e2",
                "--primary-from": "rgb(0 96 226 / 9%)",
                "--primary-foreground": "#0a59cc"
            }
        })
    }
}

impl Workbench {
    /// Opens or reloads the current interactive artifact.
    pub(crate) fn open_live_artifact_frame(
        &mut self,
        path_override: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let art_id = detail.summary.id.clone();
        let version = detail.version;

        if !frame_window::supports_native_frame_window() {
            self.live_artifacts.frame.artifact_id = Some(art_id);
            self.live_artifacts.frame.status = FrameStatus::Error("unsupported_op".into());
            cx.notify();
            return;
        }

        let reload_existing = self.live_artifacts.frame.guard.is_some()
            && self.live_artifacts.frame.artifact_id.as_deref() == Some(art_id.as_str());

        if !reload_existing {
            self.live_artifacts.frame.close();
        }
        let generation = self.live_artifacts.frame.generation.wrapping_add(1);
        self.live_artifacts.frame.generation = generation;
        self.live_artifacts.frame.artifact_id = Some(art_id.clone());
        self.live_artifacts.frame.version = version;
        if let Some(ref p) = path_override {
            self.live_artifacts.frame.path = p.clone();
        }
        if !reload_existing {
            self.live_artifacts.frame.status = FrameStatus::Opening;
        }

        let theme = if self.theme.dark { "dark" } else { "light" };
        let locale = if self.theme.zh { "zh" } else { "en" };
        let mut req = serde_json::Map::new();
        req.insert("action".into(), json!("openFrame"));
        req.insert("id".into(), json!(art_id));
        req.insert("version".into(), json!(version));
        req.insert("theme".into(), json!(theme));
        req.insert("locale".into(), json!(locale));
        if let Some(p) = path_override.filter(|s| !s.is_empty()) {
            req.insert("path".into(), json!(p));
        }

        let row_id = self.active;
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(req), cx) {
            self.live_artifacts.frame.open_pending = Some(PendingFrameOpen {
                row_id,
                token,
                generation,
                artifact_id: art_id,
                reload_existing,
            });
            cx.notify();
        } else {
            self.live_artifacts.frame.status = FrameStatus::Error("request_failed".into());
            cx.notify();
        }
    }

    pub(crate) fn close_live_artifact_frame(&mut self, cx: &mut Context<Self>) {
        self.live_artifacts.frame.close();
        cx.notify();
    }

    pub(crate) fn sync_live_artifact_frame_theme(&mut self) {
        if self.live_artifacts.frame.guard.is_none()
            || self.live_artifacts.frame.last_dark == self.theme.dark
        {
            return;
        }
        self.live_artifacts.frame.last_dark = self.theme.dark;
        let payload = theme_tokens_json(self.theme.dark);
        self.live_artifacts.frame.tell(&json!({
            "t": "theme",
            "mode": payload["mode"],
            "tokens": payload["tokens"],
        }));
    }

    pub(crate) fn sync_live_artifact_frame_threads(&self) {
        if self.live_artifacts.frame.guard.is_none() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if self.live_artifacts.frame.artifact_id.as_deref() != Some(detail.summary.id.as_str()) {
            return;
        }
        let Some(threads) = detail.comments.as_ref() else {
            return;
        };
        let wire: Vec<Value> = threads
            .iter()
            .enumerate()
            .map(|(i, th)| {
                let msgs: Vec<Value> = th
                    .comments
                    .iter()
                    .map(|m| {
                        json!({
                            "n": m.n,
                            "byAgent": m.by_agent,
                            "byOwner": m.by_owner,
                            "body": m.body,
                            "createdAt": m.created_at,
                            "sentAt": m.sent_at,
                        })
                    })
                    .collect();
                json!({
                    "n": i + 1,
                    "threadId": th.id,
                    "src": th.anchor_offset,
                    "anchorText": th.anchor_text,
                    "anchorPath": th.anchor_path,
                    "resolved": th.resolved,
                    "answered": th.comments.iter().any(|c| c.by_agent),
                    "messages": msgs,
                })
            })
            .collect();
        self.live_artifacts.frame.tell(&json!({
            "t": "threads",
            "threads": wire,
        }));
    }

    pub(crate) fn handle_live_artifact_frame_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self
            .live_artifacts
            .frame
            .open_pending
            .take_if(|p| p.row_id == id && p.token == token)
        {
            if pending.generation != self.live_artifacts.frame.generation {
                return true;
            }
            match result.and_then(|v| {
                serde_json::from_value::<WireFrameOpenPayload>(v)
                    .map_err(|_| "invalid_response".into())
            }) {
                Ok(payload) if payload.artifact_id == pending.artifact_id => {
                    self.live_artifacts.frame.version = payload.version;
                    self.live_artifacts.frame.path = payload.path.clone();
                    if pending.reload_existing && self.live_artifacts.frame.guard.is_some() {
                        // Extract innerDoc cleanly by opening a fresh window so bridge tokens stay
                        // independent and fresh.
                        self.live_artifacts.frame.guard = None;
                        self.live_artifacts.frame._task = None;
                    }
                    let win_title = format!("{} · v{}", payload.title, payload.version);
                    match frame_window::open(
                        win_title,
                        payload.document,
                        payload.bridge_token,
                        self.theme.zh,
                    ) {
                        Ok((guard, rx)) => {
                            let generation = pending.generation;
                            let task = cx.spawn(async move |view, cx| {
                                while let Ok(event) = rx.recv().await {
                                    let is_terminal = matches!(
                                        event,
                                        ArtifactFrameEvent::Closed | ArtifactFrameEvent::Error(_)
                                    );
                                    let Some(view) = view.upgrade() else {
                                        break;
                                    };
                                    view.update(cx, |this, cx| {
                                        this.handle_artifact_frame_event(generation, event, cx);
                                    });
                                    if is_terminal {
                                        break;
                                    }
                                }
                            });
                            self.live_artifacts.frame.guard = Some(guard);
                            self.live_artifacts.frame._task = Some(task);
                            self.live_artifacts.frame.last_dark = self.theme.dark;
                            self.live_artifacts.frame.status = FrameStatus::Live;
                        }
                        Err(code) => {
                            self.live_artifacts.frame.status = FrameStatus::Error(code.into());
                        }
                    }
                }
                Ok(_) => {
                    self.live_artifacts.frame.status =
                        FrameStatus::Error("invalid_response".into());
                }
                Err(code) => {
                    self.live_artifacts.frame.status = FrameStatus::Error(code);
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self.live_artifacts.frame.vfs_pending.remove(&(id, token)) {
            if pending.generation == self.live_artifacts.frame.generation {
                let answer = match result.and_then(|v| {
                    serde_json::from_value::<WireReadFilePayload>(v)
                        .map_err(|_| "invalid_response".into())
                }) {
                    Ok(file) => json!({
                        "ok": true,
                        "type": file.mime_type,
                        "base64": file.base64,
                    }),
                    Err(_) => json!({ "ok": false }),
                };
                self.live_artifacts.frame.tell(&json!({
                    "t": "answer",
                    "id": pending.req_id,
                    "answer": answer,
                }));
            }
            return true;
        }

        if let Some(pending) = self
            .live_artifacts
            .frame
            .runtime_pending
            .remove(&(id, token))
        {
            if pending.generation == self.live_artifacts.frame.generation {
                let answer = match result {
                    Ok(v) => v.get("answer").cloned().unwrap_or(v),
                    Err(code) => json!({
                        "ok": false,
                        "error": { "code": code, "message": code }
                    }),
                };
                self.live_artifacts.frame.tell(&json!({
                    "t": "answer",
                    "id": pending.req_id,
                    "answer": answer,
                }));
            }
            return true;
        }

        false
    }

    fn handle_artifact_frame_event(
        &mut self,
        generation: u64,
        event: ArtifactFrameEvent,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.frame.generation != generation {
            return;
        }
        match event {
            ArtifactFrameEvent::Live => {
                self.live_artifacts.frame.status = FrameStatus::Live;
                self.sync_live_artifact_frame_threads();
                cx.notify();
            }
            ArtifactFrameEvent::Select { selection } => {
                let tag = selection
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or("element");
                let text = selection.get("text").and_then(Value::as_str).unwrap_or("");
                let summary = if text.is_empty() {
                    format!("<{tag}>")
                } else {
                    let short: String = text.chars().take(48).collect();
                    format!("<{tag}> “{short}”")
                };
                self.live_artifacts.frame.selected_summary = Some(summary);
                cx.notify();
            }
            ArtifactFrameEvent::Pin { thread_id } => {
                self.live_artifacts.focused_thread_id = Some(thread_id);
                self.live_artifacts.side_tab = DetailTab::Comments;
                cx.notify();
            }
            ArtifactFrameEvent::EditElement {
                path,
                offset,
                style,
                text,
            } => {
                if self.live_artifacts.is_action_busy() || !self.services_ready() {
                    return;
                }
                let Some(detail) = self.live_artifacts.detail.as_ref() else {
                    return;
                };
                let art_id = detail.summary.id.clone();
                let base_version = detail.latest_version;
                let row_id = self.active;
                if let Some(token) = self.send_service(
                    "artifacts",
                    row_id,
                    json!({
                        "action": "editElement",
                        "id": art_id,
                        "baseVersion": base_version,
                        "path": path,
                        "offset": offset,
                        "style": style,
                        "text": text,
                    }),
                    cx,
                ) {
                    self.live_artifacts.action_in_flight = Some(PendingAction {
                        token,
                        row_id,
                        kind: ActionKind::EditElement { id: art_id },
                    });
                    self.live_artifacts.frame.tell(&json!({
                        "t": "status",
                        "text": if self.theme.zh { "正在保存…" } else { "Saving…" },
                        "error": false,
                    }));
                    cx.notify();
                }
            }
            ArtifactFrameEvent::SetParams { path, values } => {
                if self.live_artifacts.is_action_busy() || !self.services_ready() {
                    return;
                }
                let Some(detail) = self.live_artifacts.detail.as_ref() else {
                    return;
                };
                let art_id = detail.summary.id.clone();
                let base_version = detail.latest_version;
                let row_id = self.active;
                if let Some(token) = self.send_service(
                    "artifacts",
                    row_id,
                    json!({
                        "action": "setParams",
                        "id": art_id,
                        "baseVersion": base_version,
                        "path": path,
                        "values": values,
                    }),
                    cx,
                ) {
                    self.live_artifacts.action_in_flight = Some(PendingAction {
                        token,
                        row_id,
                        kind: ActionKind::SetParams { id: art_id },
                    });
                    self.live_artifacts.frame.tell(&json!({
                        "t": "status",
                        "text": if self.theme.zh { "正在保存参数…" } else { "Saving tweaks…" },
                        "error": false,
                    }));
                    cx.notify();
                }
            }
            ArtifactFrameEvent::Comment { body, anchor } => {
                if self.live_artifacts.is_action_busy() || !self.services_ready() {
                    return;
                }
                let Some(art_id) = self.live_artifacts.frame.artifact_id.clone() else {
                    return;
                };
                let row_id = self.active;
                let mut payload = serde_json::Map::new();
                payload.insert("action".into(), json!("comment"));
                payload.insert("id".into(), json!(art_id));
                payload.insert("body".into(), json!(body));
                if !anchor.is_null() {
                    payload.insert("anchor".into(), anchor);
                }
                if let Some(token) =
                    self.send_service("artifacts", row_id, Value::Object(payload), cx)
                {
                    self.live_artifacts.action_in_flight = Some(PendingAction {
                        token,
                        row_id,
                        kind: ActionKind::Comment { id: art_id },
                    });
                    cx.notify();
                }
            }
            ArtifactFrameEvent::Reply { thread_id, body } => {
                if self.live_artifacts.is_action_busy() || !self.services_ready() {
                    return;
                }
                let Some(art_id) = self.live_artifacts.frame.artifact_id.clone() else {
                    return;
                };
                let row_id = self.active;
                if let Some(token) = self.send_service(
                    "artifacts",
                    row_id,
                    json!({
                        "action": "reply",
                        "id": art_id,
                        "threadId": thread_id,
                        "body": body,
                    }),
                    cx,
                ) {
                    self.live_artifacts.action_in_flight = Some(PendingAction {
                        token,
                        row_id,
                        kind: ActionKind::Reply {
                            id: art_id,
                            thread_id,
                        },
                    });
                    cx.notify();
                }
            }
            ArtifactFrameEvent::Resolve {
                thread_id,
                resolved,
            } => {
                self.toggle_live_artifact_resolve(thread_id, resolved, cx);
            }
            ArtifactFrameEvent::RuntimeCall { req_id, message } => {
                let Some(art_id) = self.live_artifacts.frame.artifact_id.clone() else {
                    return;
                };
                let row_id = self.active;
                if let Some(token) = self.send_service(
                    "artifacts",
                    row_id,
                    json!({
                        "action": "runtime",
                        "artifactId": art_id,
                        "message": message,
                    }),
                    cx,
                ) {
                    self.live_artifacts
                        .frame
                        .runtime_pending
                        .insert((row_id, token), PendingFrameBridge { generation, req_id });
                }
            }
            ArtifactFrameEvent::VfsRead { req_id, path } => {
                let Some(art_id) = self.live_artifacts.frame.artifact_id.clone() else {
                    return;
                };
                let version = self.live_artifacts.frame.version;
                let row_id = self.active;
                if let Some(token) = self.send_service(
                    "artifacts",
                    row_id,
                    json!({
                        "action": "readFile",
                        "id": art_id,
                        "version": version,
                        "path": path,
                    }),
                    cx,
                ) {
                    self.live_artifacts
                        .frame
                        .vfs_pending
                        .insert((row_id, token), PendingFrameBridge { generation, req_id });
                }
            }
            ArtifactFrameEvent::Navigate { path } => {
                self.open_live_artifact_frame(Some(path), cx);
            }
            ArtifactFrameEvent::Log { text } => {
                self.live_artifacts.frame.push_log(text);
                cx.notify();
            }
            ArtifactFrameEvent::Closed => {
                self.live_artifacts.frame.close();
                cx.notify();
            }
            ArtifactFrameEvent::Error(code) => {
                self.live_artifacts.frame.close();
                self.live_artifacts.frame.status = FrameStatus::Error(code.into());
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_state_tracks_open_logs_and_resets_on_close() {
        let mut st = ArtifactFrameState {
            generation: 1,
            artifact_id: Some("art_1".into()),
            version: 2,
            path: "index.html".into(),
            status: FrameStatus::Live,
            ..Default::default()
        };
        assert!(st.is_open_for("art_1"));
        assert!(!st.is_open_for("art_2"));
        for i in 0..12 {
            st.push_log(format!("err {i}"));
        }
        assert_eq!(st.logs.len(), MAX_PAGE_LOGS);
        assert_eq!(st.logs[0], "err 4");
        st.close();
        assert_eq!(st.status, FrameStatus::Idle);
        assert_eq!(st.generation, 2);
        assert!(st.logs.is_empty());
        assert!(!st.is_open_for("art_1"));
    }
}
