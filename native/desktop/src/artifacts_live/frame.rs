//! Live interactive artifact frame controller bridging GPUI, `ArtifactsService`, and the
//! isolated bidirectional WebView window (`frame_window`).
use std::collections::HashMap;

use gpui::{Context, SharedString, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(windows)]
use crate::inline_surface::Surface;
use crate::{
    Workbench,
    artifacts_live::{
        ActionKind, ArtifactContent, ArtifactDetail, CommentTarget, CommentThread, PendingAction,
        artifact_error_label,
        frame_window::{self, ArtifactFrameEvent, WindowGuard, protocol::FramePosition},
    },
};

const MAX_PAGE_LOGS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InlineMode {
    #[default]
    View,
    Comment,
    Edit,
}

impl InlineMode {
    fn message(self) -> Value {
        let mode = match self {
            Self::View => None,
            Self::Comment => Some("comment"),
            Self::Edit => Some("select"),
        };
        json!({"t":"mode", "mode": mode})
    }
}

impl ArtifactDetail {
    fn allows_native_html(&self, mode: InlineMode, zoom: u16) -> bool {
        // Pins, source selection and zoom outside HtmlSession's range need the browser.
        mode == InlineMode::View
            && (50..=300).contains(&zoom)
            && matches!(&self.content, ArtifactContent::Web(web) if web.file_count == 1 && web.params.is_empty())
            && self.comments.as_ref().is_some_and(Vec::is_empty)
            && self.comments_error.is_none()
            && !self.comments_truncated
    }

    pub(crate) fn supports_inline_frame(&self) -> bool {
        cfg!(windows) && self.supports_frame()
    }

    pub(crate) fn supports_frame(&self) -> bool {
        frame_window::supports_native_frame_window()
            && self.summary.supported
            && matches!(
                self.content,
                ArtifactContent::Web(_)
                    | ArtifactContent::Canvas(_)
                    | ArtifactContent::Document { .. }
                    | ArtifactContent::Slides { .. }
                    | ArtifactContent::Sheet { .. }
            )
    }
}

fn selected_target(
    content: &ArtifactContent,
    path: &str,
    selection: &Value,
) -> Option<CommentTarget> {
    let tag = selection.get("tag")?.as_str()?.to_owned();
    let text: String = selection.get("text")?.as_str()?.chars().take(120).collect();
    let offset = selection.get("src").and_then(Value::as_u64);
    match content {
        ArtifactContent::Web(_) | ArtifactContent::Canvas(_) => Some(CommentTarget::HtmlElement {
            page_file: path.to_owned(),
            offset,
            tag,
            text,
        }),
        ArtifactContent::Document { .. } => Some(CommentTarget::DocumentSection {
            offset: offset?,
            tag,
            text,
        }),
        ArtifactContent::Slides { slides, .. } => {
            let number = usize::try_from(offset?).ok()?;
            let slide = slides.iter().find(|slide| slide.index == number)?;
            Some(CommentTarget::Page {
                number,
                name: slide.title.clone(),
                text,
                page_file: None,
            })
        }
        ArtifactContent::Sheet { sheets, .. } => {
            // The sheet renderer reserves 100,000 offsets per worksheet.
            let index = usize::try_from(offset? / 100_000).ok()?;
            Some(CommentTarget::Page {
                number: index + 1,
                name: Some(sheets.get(index)?.name.clone()),
                text,
                page_file: None,
            })
        }
        _ => None,
    }
}

fn anchor_source(content: &ArtifactContent, thread: &CommentThread) -> Option<u64> {
    if thread.anchor_missing {
        return None;
    }
    match content {
        ArtifactContent::Slides { .. } => thread.anchor_page_number.map(|n| n as u64),
        ArtifactContent::Sheet { .. } => thread
            .anchor_page_number?
            .checked_sub(1)?
            .checked_mul(100_000)
            .map(|n| n as u64),
        _ => thread.anchor_offset,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum FrameStatus {
    #[default]
    Idle,
    Opening,
    Native {
        html: SharedString,
        has_script: bool,
    },
    Live,
    Error(String),
}

#[derive(Clone, Debug)]
struct PendingFrameOpen {
    row_id: usize,
    token: u32,
    generation: u64,
    artifact_id: String,
    dark: bool,
    prefer_static: bool,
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
    #[cfg(windows)]
    surface: Option<Surface>,
    mode: InlineMode,
    zoom: u16,
    restore_native: bool,
    position: Option<FramePosition>,
    position_revision: u32,
    draft: bool,
    mutation: Option<(usize, u32)>,
    reveal_on_load: Option<String>,
    guard: Option<WindowGuard>,
    _task: Option<Task<()>>,
    open_pending: Option<PendingFrameOpen>,
    vfs_pending: HashMap<(usize, u32), PendingFrameBridge>,
    runtime_pending: HashMap<(usize, u32), PendingFrameBridge>,
}

impl FramePosition {
    fn message(self, revision: u32) -> Value {
        let (kind, index) = match self {
            Self::Slide(i) => ("slides", i),
            Self::Sheet(i) => ("sheet", i),
        };
        json!({"t":"position", "kind":kind, "index":index, "revision":revision})
    }

    fn place(self, content: &ArtifactContent) -> Option<Value> {
        match (self, content) {
            (Self::Slide(i), ArtifactContent::Slides { slides, .. }) if i < slides.len() => {
                Some(json!({"kind":"slide", "number":i + 1, "slug":null}))
            }
            (Self::Sheet(i), ArtifactContent::Sheet { sheets, .. }) => {
                Some(json!({"kind":"range", "sheet":sheets.get(i)?.name, "range":"A1"}))
            }
            _ => None,
        }
    }
}

impl super::State {
    fn inline_position(&self) -> Option<FramePosition> {
        let detail = self.detail.as_ref()?;
        if self.frame.status != FrameStatus::Live
            || !self.frame.is_inline()
            || self.selected_id != self.frame.artifact_id
            || !self.frame.matches_target(detail)
            || !self.viewer.inline(detail)
        {
            return None;
        }
        match &detail.content {
            ArtifactContent::Slides { slides, .. } if self.selected_slide < slides.len() => {
                Some(FramePosition::Slide(self.selected_slide))
            }
            ArtifactContent::Sheet { sheets, .. } if self.selected_sheet < sheets.len() => {
                Some(FramePosition::Sheet(self.selected_sheet))
            }
            _ => None,
        }
    }

    fn sync_frame_position(&mut self) {
        let Some(position) = self.inline_position() else {
            return;
        };
        if self.frame.position != Some(position) {
            let revision = self.frame.position_revision.wrapping_add(1).max(1);
            if self.frame.tell(&position.message(revision)) {
                self.frame.position_revision = revision;
                self.frame.position = Some(position);
            }
        }
    }

    fn apply_frame_position(&mut self, position: FramePosition, revision: u32) -> Option<Value> {
        // Reject delayed scroll events after a native jump or while the editor owns selection.
        let current = self.inline_position()?;
        if revision != self.frame.position_revision
            || self.frame.position != Some(current)
            || current == position
        {
            return None;
        }
        let place = position.place(&self.detail.as_ref()?.content)?;
        self.apply_saved_position(&json!({"place":place}));
        self.frame.position = Some(position);
        Some(place)
    }
}

impl ArtifactFrameState {
    fn is_inline(&self) -> bool {
        #[cfg(windows)]
        {
            self.surface.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    #[cfg(windows)]
    pub(crate) fn inline_surface(&self) -> Option<Surface> {
        self.surface
            .clone()
            .filter(|_| self.status == FrameStatus::Live)
    }

    pub(crate) fn is_detached(&self) -> bool {
        !self.is_inline() && matches!(self.status, FrameStatus::Opening | FrameStatus::Live)
    }

    pub(crate) fn has_unsaved_draft(&self) -> bool {
        self.draft || self.mutation.is_some()
    }

    pub(super) fn owns_mutation(&self, row: usize, token: u32) -> bool {
        self.mutation == Some((row, token))
    }

    fn matches_target(&self, detail: &ArtifactDetail) -> bool {
        self.artifact_id.as_deref() == Some(&detail.summary.id) && self.version == detail.version
    }

    fn update_controls(&mut self, mode: InlineMode, zoom: u16, force: bool) {
        let zoom = zoom.clamp(25, 500);
        if self.is_inline() && self.status == FrameStatus::Live {
            if (force || self.mode != mode) && !self.tell(&mode.message()) {
                return;
            }
            #[cfg(windows)]
            if (force || self.zoom != zoom)
                && !self
                    .guard
                    .as_ref()
                    .is_some_and(|guard| guard.set_zoom(zoom))
            {
                return;
            }
        }
        self.mode = mode;
        self.zoom = zoom;
    }

    pub(crate) fn is_open_for(&self, artifact_id: &str) -> bool {
        self.artifact_id.as_deref() == Some(artifact_id)
            && matches!(
                self.status,
                FrameStatus::Opening | FrameStatus::Native { .. } | FrameStatus::Live
            )
    }

    pub(crate) fn close(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Default::default()
        };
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
#[serde(untagged)]
enum FrameReply {
    Native {
        #[serde(rename = "artifactId")]
        artifact_id: String,
        version: u64,
        path: String,
        #[serde(rename = "staticHtml")]
        html: String,
        #[serde(default, rename = "hasScript")]
        has_script: bool,
    },
    Browser(WireFrameOpenPayload),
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

fn theme_tokens_json(dark: bool) -> &'static Value {
    static THEMES: std::sync::LazyLock<[Value; 2]> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/artifact-themes.json"
        )))
        .expect("invalid bundled artifact themes")
    });
    &THEMES[usize::from(dark)]
}

impl Workbench {
    /// May be called from every draw. A failed open stays failed until an explicit retry.
    pub(crate) fn ensure_inline_artifact_frame(
        &mut self,
        mode: InlineMode,
        zoom: u16,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = &self.live_artifacts.detail else {
            return;
        };
        if !detail.supports_inline_frame()
            || self.live_artifacts.selected_id.as_deref() != Some(&detail.summary.id)
        {
            return;
        }
        let frame = &mut self.live_artifacts.frame;
        if frame.is_detached() && frame.matches_target(detail) {
            return;
        }
        let same_page = frame.matches_target(detail);
        let can_render = detail.allows_native_html(mode, zoom);
        // Restore a native preview after using browser-only controls, but never
        // replace a browser that the user explicitly selected for this page.
        let needs_browser =
            same_page && matches!(frame.status, FrameStatus::Native { .. }) && !can_render;
        let open = !same_page
            || frame.status == FrameStatus::Idle
            || needs_browser
            || (frame.restore_native && can_render);
        if frame.has_unsaved_draft() && (open || frame.mode != mode) {
            return;
        }
        frame.update_controls(mode, zoom, false);
        if open {
            self.request_artifact_frame(None, true, cx);
            self.live_artifacts.frame.restore_native = needs_browser;
        } else {
            self.live_artifacts.sync_frame_position();
        }
    }

    pub(crate) fn retry_inline_artifact_frame(&mut self, cx: &mut Context<Self>) {
        let path = self.live_artifacts.frame.path.clone();
        self.request_artifact_frame((!path.is_empty()).then_some(path), true, cx);
    }

    pub(crate) fn reload_live_artifact_frame(&mut self, cx: &mut Context<Self>) {
        let frame = &self.live_artifacts.frame;
        let path = (!frame.path.is_empty()).then(|| frame.path.clone());
        self.request_artifact_frame(path, frame.is_inline(), cx);
    }

    /// Explicitly open a separate window.
    pub(crate) fn open_live_artifact_frame(
        &mut self,
        path_override: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.request_artifact_frame(path_override, false, cx);
    }

    fn request_artifact_frame(
        &mut self,
        path_override: Option<String>,
        inline: bool,
        cx: &mut Context<Self>,
    ) {
        let frame = &self.live_artifacts.frame;
        let prefer_native = cfg!(windows)
            && inline
            && self
                .live_artifacts
                .detail
                .as_ref()
                .is_some_and(|detail| detail.allows_native_html(frame.mode, frame.zoom));
        self.open_artifact_frame(path_override, inline, prefer_native, cx);
    }

    #[cfg(windows)]
    pub(crate) fn use_artifact_browser(&mut self, generation: u64, cx: &mut Context<Self>) {
        let frame = &self.live_artifacts.frame;
        if frame.generation == generation && matches!(frame.status, FrameStatus::Native { .. }) {
            self.open_artifact_frame(Some(frame.path.clone()), true, false, cx);
        }
    }

    fn open_artifact_frame(
        &mut self,
        path_override: Option<String>,
        inline: bool,
        prefer_static: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.frame.has_unsaved_draft() {
            self.notice(
                self.theme.tr(
                    "Save or discard your changes first.",
                    "请先保存或放弃当前更改。",
                ),
                cx,
            );
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let art_id = detail.summary.id.clone();
        let version = detail.version;

        let frame = &mut self.live_artifacts.frame;
        // A worker finishing teardown must never receive layout or keyboard focus
        // meant for the replacement view.
        let (mode, zoom) = (frame.mode, frame.zoom);
        frame.close();
        frame.artifact_id = Some(art_id.clone());
        frame.version = version;
        frame.path = path_override.clone().unwrap_or_default();
        #[cfg(windows)]
        {
            frame.surface = inline.then(Surface::default);
        }
        frame.mode = mode;
        frame.zoom = zoom;
        frame.status = FrameStatus::Opening;
        let generation = frame.generation;
        if !frame_window::supports_native_frame_window()
            || self.live.is_none()
            || !self.services_ready()
        {
            self.live_artifacts.frame.status = FrameStatus::Error(
                if !frame_window::supports_native_frame_window() {
                    "unsupported_op"
                } else {
                    "disconnected"
                }
                .into(),
            );
            cx.notify();
            return;
        }

        let theme = if self.theme.dark { "dark" } else { "light" };
        let locale = if self.theme.zh { "zh" } else { "en" };
        let mut req = serde_json::Map::new();
        req.insert("action".into(), json!("openFrame"));
        req.insert("id".into(), json!(art_id));
        req.insert("version".into(), json!(version));
        req.insert("theme".into(), json!(theme));
        req.insert("locale".into(), json!(locale));
        if cfg!(windows) && inline {
            req.insert("inline".into(), json!(true));
            if prefer_static {
                req.insert("preferStatic".into(), json!(true));
            }
        }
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
                dark: self.theme.dark,
                prefer_static,
            });
            cx.notify();
        } else {
            self.live_artifacts.frame.status = FrameStatus::Error("request_failed".into());
            cx.notify();
        }
    }

    pub(crate) fn close_live_artifact_frame(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.frame.has_unsaved_draft() {
            self.notice(
                self.theme.tr(
                    "Save or discard your changes first.",
                    "请先保存或放弃当前更改。",
                ),
                cx,
            );
            return;
        }
        self.live_artifacts.frame.close();
        cx.notify();
    }

    pub(crate) fn sync_live_artifact_frame_theme(&mut self) {
        if self.live_artifacts.frame.status != FrameStatus::Live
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
            if let Some(code) = &detail.comments_error {
                self.live_artifacts.frame.tell(&json!({
                    "t": "threads",
                    "error": artifact_error_label(code, self.theme),
                }));
            }
            return;
        };
        let wire: Vec<Value> = threads
            .iter()
            .enumerate()
            .map(|(i, th)| {
                if self.live_artifacts.frame.is_inline() {
                    return json!({
                        "n": i + 1,
                        "threadId": th.id,
                        "src": anchor_source(&detail.content, th),
                        "anchorPath": th.anchor_path,
                        "resolved": th.resolved,
                    });
                }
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
                    "src": anchor_source(&detail.content, th),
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

    pub(super) fn reveal_artifact_frame_thread(
        &mut self,
        thread: &CommentThread,
        cx: &mut Context<Self>,
    ) {
        let frame = &self.live_artifacts.frame;
        let Some(detail) = &self.live_artifacts.detail else {
            return;
        };
        if !frame.matches_target(detail)
            || !frame.is_open_for(&detail.summary.id)
            || thread.anchor_missing
            || frame.has_unsaved_draft()
        {
            return;
        }
        let page = match &detail.content {
            ArtifactContent::Canvas(ov) => {
                super::annotations::match_canvas_page_index(&ov.pages, thread)
                    .and_then(|idx| ov.pages.get(idx))
                    .map(|p| p.file.as_str())
            }
            ArtifactContent::Web(web)
                if web.entry_path == thread.anchor_path
                    || web.html_files.contains(&thread.anchor_path) =>
            {
                Some(thread.anchor_path.as_str())
            }
            ArtifactContent::Web(_) => return,
            _ => None,
        };
        if let Some(path) = page.filter(|path| !path.is_empty() && *path != frame.path) {
            let path = path.to_owned();
            let inline = frame.is_inline();
            if self.artifact_navigation_blocked(cx) {
                return;
            }
            self.request_artifact_frame(Some(path), inline, cx);
            self.live_artifacts.frame.reveal_on_load = Some(thread.id.clone());
        } else if frame.status == FrameStatus::Opening {
            self.live_artifacts.frame.reveal_on_load = Some(thread.id.clone());
        } else {
            frame.tell(&json!({"t":"reveal", "threadId":thread.id}));
        }
    }

    pub(crate) fn handle_live_artifact_frame_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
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
            if id != self.active
                || self.live_artifacts.selected_id.as_deref() != Some(&pending.artifact_id)
                || !self
                    .live_artifacts
                    .detail
                    .as_ref()
                    .is_some_and(|detail| self.live_artifacts.frame.matches_target(detail))
            {
                self.live_artifacts.frame.close();
                cx.notify();
                return true;
            }
            match result.and_then(|v| {
                serde_json::from_value::<FrameReply>(v)
                    .map_err(|_| "invalid_response".into())
            }) {
                Ok(FrameReply::Native { artifact_id, version, path, html, has_script })
                    if pending.prefer_static
                        && artifact_id == pending.artifact_id
                        && version == self.live_artifacts.frame.version
                        && html.len() <= gpui_html::MAX_HTML
                        && self.live_artifacts.detail.as_ref().is_some_and(|detail|
                            matches!(&detail.content, ArtifactContent::Web(web) if web.entry_path == path)
                        ) =>
                {
                    self.live_artifacts.frame.path = path;
                    self.live_artifacts.frame.status = FrameStatus::Native { html: html.into(), has_script };
                }
                Ok(FrameReply::Browser(payload))
                    if payload.artifact_id == pending.artifact_id
                        && payload.version == self.live_artifacts.frame.version =>
                {
                    self.live_artifacts.frame.path = payload.path.clone();
                    let win_title = format!("{} · v{}", payload.title, payload.version);
                    match frame_window::open(
                        win_title,
                        payload.document,
                        payload.bridge_token,
                        self.theme.zh,
                        #[cfg(windows)]
                        self.live_artifacts.frame.surface.clone(),
                    ) {
                        Ok((guard, rx)) => {
                            let generation = pending.generation;
                            let task = cx.spawn_in(window, async move |view, cx| {
                                while let Ok(event) = rx.recv().await {
                                    let is_terminal = matches!(
                                        event,
                                        ArtifactFrameEvent::Closed | ArtifactFrameEvent::Error(_)
                                    );
                                    let Some(view) = view.upgrade() else {
                                        break;
                                    };
                                    let updated = cx.update(|window, cx| {
                                        view.update(cx, |this, cx| {
                                            this.handle_artifact_frame_event(
                                                generation, event, window, cx,
                                            );
                                        });
                                    });
                                    if is_terminal || updated.is_err() {
                                        break;
                                    }
                                }
                            });
                            self.live_artifacts.frame.guard = Some(guard);
                            self.live_artifacts.frame._task = Some(task);
                            self.live_artifacts.frame.last_dark = pending.dark;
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

    pub(crate) fn finish_live_artifact_frame_action(
        &mut self,
        row: usize,
        token: u32,
        changed: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.live_artifacts.frame.owns_mutation(row, token) {
            return;
        }
        self.live_artifacts.frame.mutation = None;
        let error = if changed {
            self.live_artifacts.action_error.as_deref()
        } else {
            Some("invalid_response")
        };
        if error.is_none() {
            self.live_artifacts.frame.draft = false;
        }
        self.live_artifacts.frame.tell(&json!({
            "t": "result",
            "error": error.map(|code| artifact_error_label(code, self.theme)),
        }));
        cx.notify();
    }

    fn handle_artifact_frame_event(
        &mut self,
        generation: u64,
        event: ArtifactFrameEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.frame.generation != generation {
            return;
        }
        let mutation = matches!(
            event,
            ArtifactFrameEvent::EditElement { .. }
                | ArtifactFrameEvent::SetParams { .. }
                | ArtifactFrameEvent::Comment { .. }
                | ArtifactFrameEvent::Reply { .. }
                | ArtifactFrameEvent::Resolve { .. }
        );
        if mutation {
            let frame = &self.live_artifacts.frame;
            let error = if self.live_artifacts.is_action_busy() || !self.services_ready() {
                Some("request_failed")
            } else if !self.live_artifacts.detail.as_ref().is_some_and(|detail| {
                frame.matches_target(detail)
                    && self.live_artifacts.selected_id == frame.artifact_id
                    && detail.summary.deleted_at.is_none()
                    && match &event {
                        ArtifactFrameEvent::EditElement { path, .. }
                        | ArtifactFrameEvent::SetParams { path, .. } => {
                            path == &frame.path
                                && detail.latest_version == frame.version
                                && !detail.summary.editing
                        }
                        _ => true,
                    }
            }) {
                Some("conflict")
            } else {
                None
            };
            if let Some(code) = error {
                frame
                    .tell(&json!({"t": "result", "error": artifact_error_label(code, self.theme)}));
                return;
            }
        }
        match event {
            ArtifactFrameEvent::Live => {
                let frame = &mut self.live_artifacts.frame;
                frame.status = FrameStatus::Live;
                frame.update_controls(frame.mode, frame.zoom, true);
                self.live_artifacts.sync_frame_position();
                self.sync_live_artifact_frame_theme();
                self.sync_live_artifact_frame_threads();
                if let Some(thread_id) = self.live_artifacts.frame.reveal_on_load.take() {
                    self.live_artifacts
                        .frame
                        .tell(&json!({"t":"reveal", "threadId":thread_id}));
                }
                cx.notify();
            }
            ArtifactFrameEvent::Draft(dirty) => {
                self.live_artifacts.frame.draft = dirty;
                cx.notify();
            }
            ArtifactFrameEvent::Position { position, revision } => {
                if let Some(place) = self.live_artifacts.apply_frame_position(position, revision) {
                    self.keep_live_artifact_position(place, None, cx);
                    cx.notify();
                }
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
                let frame = &self.live_artifacts.frame;
                if frame.is_inline()
                    && frame.mode == InlineMode::Comment
                    && self.live_artifacts.viewer.mode == InlineMode::Comment
                    && let Some(detail) = self.live_artifacts.detail.as_ref()
                    && frame.matches_target(detail)
                    && detail.can_comment()
                    && let Some(target) = selected_target(&detail.content, &frame.path, &selection)
                {
                    if self.live_artifacts.repinning_thread_id.is_some() {
                        self.apply_live_comment_repin(target, cx);
                    } else {
                        self.start_live_artifact_comment(target, window, cx);
                    }
                }
                cx.notify();
            }
            ArtifactFrameEvent::Pin { thread_id } => {
                self.locate_live_artifact_thread(&thread_id, cx);
                if self.live_artifacts.frame.is_inline()
                    && self.live_artifacts.focused_thread_id.as_deref() == Some(&thread_id)
                {
                    let anchor = gpui::ScrollAnchor::for_handle(
                        self.live_artifacts.inspector_scroll.clone(),
                    );
                    anchor.scroll_to(window, cx);
                    self.live_artifacts.focused_comment_anchor = Some(anchor);
                }
            }
            ArtifactFrameEvent::EditElement {
                path,
                offset,
                style,
                text,
            } => {
                let Some(detail) = self.live_artifacts.detail.as_ref() else {
                    return;
                };
                let art_id = detail.summary.id.clone();
                let base_version = self.live_artifacts.frame.version;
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
                let Some(detail) = self.live_artifacts.detail.as_ref() else {
                    return;
                };
                let art_id = detail.summary.id.clone();
                let base_version = self.live_artifacts.frame.version;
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
                if self.artifact_navigation_blocked(cx) {
                    return;
                }
                self.request_artifact_frame(Some(path), self.live_artifacts.frame.is_inline(), cx);
            }
            ArtifactFrameEvent::Log { text } => {
                self.live_artifacts.frame.push_log(text);
                cx.notify();
            }
            ArtifactFrameEvent::Closed => {
                let frame = &mut self.live_artifacts.frame;
                if frame.is_inline() {
                    frame.guard = None;
                    frame.draft = false;
                    frame.status = FrameStatus::Error("request_failed".into());
                } else {
                    // The host can finish a detached submission after the user closes its window.
                    let pending = frame.mutation;
                    frame.close();
                    frame.mutation = pending;
                }
                cx.notify();
            }
            ArtifactFrameEvent::Error(code) => {
                let frame = &mut self.live_artifacts.frame;
                frame.guard = None;
                frame.status = FrameStatus::Error(code.into());
                frame.draft = false;
                cx.notify();
            }
        }
        if mutation {
            if let Some(action) = &self.live_artifacts.action_in_flight {
                self.live_artifacts.frame.mutation = Some((action.row_id, action.token));
                self.live_artifacts.action_error = None;
            } else {
                self.live_artifacts.frame.tell(&json!({
                    "t": "result", "error": artifact_error_label("request_failed", self.theme),
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts_live::State;

    fn detail(content: Value) -> ArtifactDetail {
        serde_json::from_value(json!({
            "summary":{
                "id":"artifact", "title":"Test", "kind":content["kind"], "version":1,
                "size":120, "updatedAt":123, "unseen":false, "editing":false, "supported":true,
            },
            "title":"Test", "version":1, "latestVersion":1, "content":content,
            "versions":[], "comments":[],
        }))
        .unwrap()
    }

    #[test]
    fn interactive_artifacts_embed_only_with_a_native_child_surface() {
        let web = detail(json!({
            "kind":"web", "entryPath":"index.html", "htmlFiles":["index.html"],
            "fileCount":1, "totalBytes":120,
        }));
        assert!(web.supports_frame());
        assert_eq!(web.supports_inline_frame(), cfg!(windows));
    }

    #[test]
    fn detached_reply_does_not_clear_the_native_reply_draft() {
        let mut state = State {
            detail: Some(detail(json!({
                "kind":"web", "entryPath":"index.html", "htmlFiles":["index.html"],
                "fileCount":1, "totalBytes":120,
            }))),
            selected_id: Some("artifact".into()),
            reply_thread_id: Some("native".into()),
            frame: ArtifactFrameState {
                mutation: Some((1, 2)),
                ..Default::default()
            },
            ..Default::default()
        };
        for token in [2, 3] {
            state.action_in_flight = Some(PendingAction {
                token,
                row_id: 1,
                kind: ActionKind::Reply {
                    id: "artifact".into(),
                    thread_id: "native".into(),
                },
            });
            assert!(state.apply_response(
                1,
                token,
                1,
                Ok(json!({
                    "id":"artifact",
                    "thread":{
                        "id":"native", "resolved":false, "anchorText":"Example",
                        "anchorPath":"index.html", "anchorVersion":1,
                        "comments":[{"byAgent":false,"createdAt":3000,"body":"Reply"}]
                    }
                }))
            ));
            assert_eq!(state.action_error, None);
            assert_eq!(
                state
                    .detail
                    .as_ref()
                    .unwrap()
                    .comments
                    .as_ref()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                state.reply_thread_id.as_deref(),
                (token == 2).then_some("native")
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn inline_pages_follow_restored_and_edited_selection_without_replaying_stale_scroll() {
        use FramePosition::{Sheet, Slide};
        let mut state = State {
            detail: Some(detail(json!({
                "kind":"slides", "totalSlides":2, "truncated":false,
                "slides":[{"index":1,"layout":"title"}, {"index":2,"layout":"blank"}],
            }))),
            selected_id: Some("artifact".into()),
            frame: ArtifactFrameState {
                artifact_id: Some("artifact".into()),
                version: 1,
                status: FrameStatus::Live,
                surface: Some(Surface::default()),
                position_revision: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        state.apply_saved_position(&json!({"place":{"kind":"slide", "number":2}}));
        assert_eq!(state.inline_position(), Some(Slide(1)));
        state.frame.position = state.inline_position();
        for bad in [Slide(2), Sheet(0), Slide(1)] {
            assert_eq!(state.apply_frame_position(bad, 2), None);
        }
        assert_eq!(state.apply_frame_position(Slide(0), 1), None);
        assert_eq!(state.selected_slide, 1);
        assert_eq!(
            state.apply_frame_position(Slide(0), 2),
            Some(json!({"kind":"slide","number":1,"slug":null}))
        );
        assert_eq!(state.selected_slide, 0);
        assert_eq!(state.inline_position(), state.frame.position);
        state.viewer.mode = InlineMode::Edit;
        assert_eq!(state.apply_frame_position(Slide(1), 2), None);
        state.selected_slide = 1;
        state.viewer.mode = InlineMode::View;
        assert_ne!(state.inline_position(), state.frame.position);
        assert_eq!(state.apply_frame_position(Slide(0), 2), None);
        assert_eq!(state.selected_slide, 1);
        state.detail = Some(detail(json!({
            "kind":"sheet","totalSheets":2,"truncated":false,"sheets":[
              {"name":"Data","totalRows":1,"totalCols":1,"truncated":false},
              {"name":"Summary","totalRows":1,"totalCols":1,"truncated":false},
            ]
        })));
        state.frame.position = state.inline_position();
        assert_eq!(state.apply_frame_position(Sheet(2), 2), None);
        assert_eq!(
            state.apply_frame_position(Sheet(1), 2),
            Some(json!({"kind":"range","sheet":"Summary","range":"A1"}))
        );
        assert_eq!(state.selected_sheet, 1);
        state.frame.version = 2;
        assert_eq!(state.apply_frame_position(Sheet(0), 2), None);
        assert_eq!(state.selected_sheet, 1);
    }

    #[test]
    fn inline_selection_keeps_active_page_and_source_offset() {
        let web = serde_json::from_value::<ArtifactContent>(json!({
            "kind":"web", "entryPath":"index.html", "htmlFiles":["index.html", "pages/detail.html"],
            "fileCount":2, "totalBytes":120,
        }))
        .unwrap();
        let target = selected_target(
            &web,
            "pages/detail.html",
            &json!({
                "path":"untrusted.html", "src":0, "tag":"h2", "text":"Page subtitle",
            }),
        )
        .unwrap();
        assert_eq!(
            target.to_wire_json(),
            Some(json!({
                "pageFile":"pages/detail.html", "offset":0, "tag":"h2", "text":"Page subtitle",
            }))
        );
        let sheet = serde_json::from_value::<ArtifactContent>(json!({
            "kind":"sheet", "totalSheets":2, "truncated":false,
            "sheets":[
                {"name":"One","totalRows":2,"totalCols":4,"truncated":false},
                {"name":"Two","totalRows":2,"totalCols":4,"truncated":false}
            ]
        }))
        .unwrap();
        let cell = |src| {
            selected_target(
                &sheet,
                "workbook.json",
                &json!({"src":src,"tag":"td","text":"42"}),
            )
        };
        assert_eq!(
            cell(100_103).unwrap().to_wire_json(),
            Some(json!({
                "pageNumber":2, "pageName":"Two", "text":"42",
            }))
        );
        assert!(cell(200_000).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn inline_controls_wait_for_ready_and_closing_invalidates_the_draft() {
        let mut frame = ArtifactFrameState {
            surface: Some(Surface::default()),
            status: FrameStatus::Opening,
            ..Default::default()
        };
        frame.update_controls(InlineMode::Edit, 125, false);
        assert!(frame.inline_surface().is_none());
        assert!(!frame.is_detached());
        assert_eq!(frame.zoom, 125);
        assert_eq!(frame.mode.message()["mode"], "select");
        assert_eq!(InlineMode::Comment.message()["mode"], "comment");
        assert!(InlineMode::View.message()["mode"].is_null());
        frame.status = FrameStatus::Live;
        assert!(frame.inline_surface().is_some());
        frame.draft = true;
        assert!(frame.has_unsaved_draft());
        frame.draft = false;
        frame.mutation = Some((0, 12));
        assert!(frame.has_unsaved_draft());
        frame.close();
        assert!(!frame.has_unsaved_draft());
        assert!(frame.inline_surface().is_none());
        assert_eq!(frame.mode, InlineMode::View);
        assert_eq!(frame.status, FrameStatus::Idle);
    }

    #[test]
    fn frame_theme_switch_updates_text_surfaces_and_interaction_states() {
        let light = theme_tokens_json(false);
        let dark = theme_tokens_json(true);
        assert_eq!(light["tokens"]["--text-primary"], "#383838");
        assert_eq!(dark["tokens"]["--text-primary"], "#d0d0d0");
        assert_eq!(light["tokens"]["--bg-sidebar"], "#f8f8f8");
        assert_eq!(dark["tokens"]["--bg-sidebar"], "#0e0e10");
        for key in [
            "--control-on",
            "--bg-hover",
            "--bg-selected",
            "--primary-hover-from",
        ] {
            assert!(light["tokens"][key].is_string());
            assert!(dark["tokens"][key].is_string());
            assert_ne!(light["tokens"][key], dark["tokens"][key]);
        }
    }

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
