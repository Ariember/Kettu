//! Live artifacts state, host service responses, and strict token+row coordination for GPUI `--live`.
use gpui::{AppContext as _, Context, Entity, Hsla, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Pane, Workbench, ui::Theme};

pub(crate) const ARTIFACT_TITLE_MAX_CHARS: usize = 120;
pub(crate) const ARTIFACT_COMMENT_MAX_CHARS: usize = 4_000;
pub(crate) const ARTIFACT_KEEP_DELETED_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LiveKind {
    Document,
    Slides,
    Sheet,
    Canvas,
    Web,
}

impl LiveKind {
    pub(crate) const ALL: [Self; 5] = [
        Self::Document,
        Self::Slides,
        Self::Sheet,
        Self::Web,
        Self::Canvas,
    ];

    pub(crate) fn idx(self) -> usize {
        match self {
            Self::Document => 0,
            Self::Slides => 1,
            Self::Sheet => 2,
            Self::Web => 3,
            Self::Canvas => 4,
        }
    }

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Document => "File01Icon",
            Self::Slides => "Presentation01Icon",
            Self::Sheet => "GridTableIcon",
            Self::Web => "BrowserIcon",
            Self::Canvas => "PaintBoardIcon",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("Document", "文档"),
            Self::Slides => t.tr("Slides", "幻灯片"),
            Self::Sheet => t.tr("Sheet", "表格"),
            Self::Web => t.tr("Page", "页面"),
            Self::Canvas => t.tr("Canvas", "画布"),
        }
    }

    pub(crate) fn tab_label(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("Documents", "文档"),
            Self::Slides => t.tr("Slides", "幻灯片"),
            Self::Sheet => t.tr("Sheets", "表格"),
            Self::Web => t.tr("Pages", "页面"),
            Self::Canvas => t.tr("Canvases", "画布"),
        }
    }

    pub(crate) fn colors(self, t: Theme) -> (Hsla, Hsla) {
        match self {
            Self::Document => (t.c("kind-document"), t.c("kind-document-tint")),
            Self::Slides => (t.c("kind-slides"), t.c("kind-slides-tint")),
            Self::Sheet => (t.c("kind-sheet"), t.c("kind-sheet-tint")),
            Self::Web => (t.c("kind-web"), t.c("kind-web-tint")),
            Self::Canvas => (t.c("kind-canvas"), t.c("kind-canvas-tint")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveArrange {
    #[default]
    Recent,
    ByProject,
    Name,
}

impl LiveArrange {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Recent => Self::ByProject,
            Self::ByProject => Self::Name,
            Self::Name => Self::Recent,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Recent => t.tr("Recent", "最近更新"),
            Self::ByProject => t.tr("By project", "按项目"),
            Self::Name => t.tr("Name", "名称"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DetailTab {
    #[default]
    Versions,
    Comments,
    Files,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSummary {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: LiveKind,
    pub(crate) project: Option<String>,
    pub(crate) project_name: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) session_title: Option<String>,
    pub(crate) version: u64,
    pub(crate) size: u64,
    pub(crate) updated_at: i64,
    pub(crate) deleted_at: Option<i64>,
    pub(crate) unseen: bool,
    pub(crate) editing: bool,
    pub(crate) supported: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactFile {
    pub(crate) path: String,
    pub(crate) size: u64,
    #[serde(rename = "type")]
    pub(crate) mime_type: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionSummary {
    pub(crate) version: u64,
    pub(crate) created_at: i64,
    pub(crate) by_agent: bool,
    pub(crate) note: Option<String>,
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SlideStat {
    pub(crate) value: String,
    pub(crate) label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Slide {
    pub(crate) index: usize,
    pub(crate) layout: String,
    pub(crate) title: Option<String>,
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) bullets: Vec<String>,
    pub(crate) quote: Option<String>,
    pub(crate) attribution: Option<String>,
    #[serde(default)]
    pub(crate) stats: Vec<SlideStat>,
    #[serde(default)]
    pub(crate) columns: Vec<String>,
    #[serde(default)]
    pub(crate) rows: Vec<Vec<String>>,
    pub(crate) notes: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sheet {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) headers: Vec<String>,
    #[serde(default)]
    pub(crate) rows: Vec<Vec<String>>,
    pub(crate) total_rows: usize,
    pub(crate) total_cols: usize,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanvasPageSummary {
    pub(crate) name: String,
    pub(crate) canvas: String,
    pub(crate) width: u64,
    pub(crate) height: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum ArtifactContent {
    Document {
        markdown: String,
        truncated: bool,
        #[serde(rename = "imageCount")]
        image_count: usize,
    },
    Slides {
        #[serde(rename = "deckTitle")]
        deck_title: Option<String>,
        #[serde(rename = "totalSlides")]
        total_slides: usize,
        truncated: bool,
        slides: Vec<Slide>,
    },
    Sheet {
        #[serde(rename = "totalSheets")]
        total_sheets: usize,
        truncated: bool,
        sheets: Vec<Sheet>,
    },
    TooLarge {
        size: u64,
        #[serde(rename = "maxBytes")]
        max_bytes: u64,
    },
    Empty {},
    Unsupported {
        #[serde(rename = "artifactKind")]
        artifact_kind: String,
        #[serde(default)]
        pages: Vec<CanvasPageSummary>,
        #[serde(default, rename = "noteCount")]
        note_count: usize,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommentMessage {
    pub(crate) by_agent: bool,
    pub(crate) created_at: i64,
    pub(crate) body: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommentThread {
    pub(crate) id: String,
    pub(crate) resolved: bool,
    pub(crate) anchor_text: String,
    pub(crate) anchor_path: String,
    pub(crate) anchor_version: u64,
    #[serde(default)]
    pub(crate) comments: Vec<CommentMessage>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactDetail {
    pub(crate) summary: ArtifactSummary,
    pub(crate) version: u64,
    pub(crate) latest_version: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) files: Vec<ArtifactFile>,
    #[serde(default)]
    pub(crate) files_truncated: bool,
    pub(crate) content: ArtifactContent,
    #[serde(default)]
    pub(crate) versions: Vec<VersionSummary>,
    #[serde(default)]
    pub(crate) versions_truncated: bool,
    pub(crate) comments: Option<Vec<CommentThread>>,
    #[serde(default)]
    pub(crate) comments_truncated: bool,
    pub(crate) comments_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPayload {
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Deserialize)]
struct ReadPayload {
    detail: ArtifactDetail,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentsPayload {
    id: String,
    threads: Vec<CommentThread>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ThreadPayload {
    id: String,
    thread: CommentThread,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed,
    Version { id: String, version: u64 },
    Seen { id: String, version: u64 },
    Comments { id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingRequest {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRead {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionKind {
    Rename,
    Trash,
    Restore,
    Reply { id: String, thread_id: String },
    Resolve { id: String, thread_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingAction {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) kind: ActionKind,
}

#[derive(Clone, Debug)]
pub(crate) struct RenameDraft {
    pub(crate) id: String,
    pub(crate) original: String,
    pub(crate) input: Entity<InputState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmTrash {
    pub(crate) id: String,
    pub(crate) title: String,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) loaded: bool,
    pub(crate) dirty: bool,
    pub(crate) items: Vec<ArtifactSummary>,
    pub(crate) deleted: Vec<ArtifactSummary>,
    pub(crate) items_truncated: bool,
    pub(crate) deleted_truncated: bool,
    pub(crate) list_error: Option<String>,
    pub(crate) list_in_flight: Option<PendingRequest>,

    pub(crate) kind_filter: Option<LiveKind>,
    pub(crate) project_filter: Option<String>,
    pub(crate) arrange: LiveArrange,
    pub(crate) trash_open: bool,
    pub(crate) search_input: Option<Entity<InputState>>,

    pub(crate) selected_id: Option<String>,
    pub(crate) detail: Option<ArtifactDetail>,
    pub(crate) detail_error: Option<String>,
    pub(crate) requested_version: Option<u64>,
    pub(crate) read_in_flight: Option<PendingRead>,
    pub(crate) comments_in_flight: Option<PendingRequest>,
    pub(crate) selected_slide: usize,
    pub(crate) selected_sheet: usize,
    pub(crate) side_tab: DetailTab,

    pub(crate) renaming: Option<RenameDraft>,
    pub(crate) confirm_trash: Option<ConfirmTrash>,
    pub(crate) action_in_flight: Option<PendingAction>,
    pub(crate) action_error: Option<String>,
    pub(crate) reply_thread_id: Option<String>,
    pub(crate) reply_input: Option<Entity<InputState>>,
    pub(crate) subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn is_list_loading(&self) -> bool {
        self.list_in_flight.is_some()
    }

    pub(crate) fn is_detail_loading(&self) -> bool {
        self.read_in_flight.is_some()
    }

    pub(crate) fn is_action_busy(&self) -> bool {
        self.action_in_flight.is_some()
    }

    pub(crate) fn needs_list_load(&self) -> bool {
        self.list_in_flight.is_none() && ((!self.loaded && self.list_error.is_none()) || self.dirty)
    }

    fn apply_list_payload(&mut self, payload: ListPayload) {
        self.items = payload.items;
        self.deleted = payload.deleted;
        self.items_truncated = payload.items_truncated;
        self.deleted_truncated = payload.deleted_truncated;
        self.loaded = true;
        self.dirty = false;
        self.list_error = None;
        if let Some(ref pf) = self.project_filter
            && !self
                .items
                .iter()
                .any(|item| item.project.as_deref() == Some(pf.as_str()))
        {
            self.project_filter = None;
        }
        if let Some(detail) = &mut self.detail
            && let Some(updated) = self
                .items
                .iter()
                .chain(self.deleted.iter())
                .find(|item| item.id == detail.summary.id)
        {
            detail.summary = updated.clone();
            detail.title = updated.title.clone();
            detail.latest_version = detail.latest_version.max(updated.version);
        }
    }

    pub(crate) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            if id != 0 || (!self.loaded && self.list_in_flight.is_none()) {
                return false;
            }
            let Ok(value) = result else {
                return false;
            };
            return self.apply_push_event(value);
        }

        if let Some(pending) = self.list_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            self.list_in_flight = None;
            if id != active {
                self.dirty = true;
                return false;
            }
            match result {
                Ok(value) => match serde_json::from_value::<ListPayload>(value) {
                    Ok(payload) => self.apply_list_payload(payload),
                    Err(_) => self.list_error = Some("invalid_response".into()),
                },
                Err(code) => self.list_error = Some(code),
            }
            return true;
        }

        if let Some(pending) = &self.read_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            let pending = self.read_in_flight.take().unwrap();
            if id != active || self.selected_id.as_deref() != Some(pending.artifact_id.as_str()) {
                return false;
            }
            match result {
                Ok(value) => match serde_json::from_value::<ReadPayload>(value) {
                    Ok(payload) => {
                        if payload.detail.summary.id != pending.artifact_id {
                            self.detail_error = Some("invalid_response".into());
                            return true;
                        }
                        if let Some(item) = self
                            .items
                            .iter_mut()
                            .find(|item| item.id == payload.detail.summary.id)
                        {
                            *item = payload.detail.summary.clone();
                        }
                        self.detail = Some(payload.detail);
                        self.detail_error = None;
                        self.selected_slide = 0;
                        self.selected_sheet = 0;
                    }
                    Err(_) => self.detail_error = Some("invalid_response".into()),
                },
                Err(code) => self.detail_error = Some(code),
            }
            return true;
        }

        if let Some(pending) = self.comments_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            self.comments_in_flight = None;
            if id != active {
                return false;
            }
            if let Some(detail) = &mut self.detail {
                match result {
                    Ok(value) => match serde_json::from_value::<CommentsPayload>(value) {
                        Ok(payload) if payload.id == detail.summary.id => {
                            detail.comments = Some(payload.threads);
                            detail.comments_truncated = payload.truncated;
                            detail.comments_error = None;
                        }
                        Ok(_) => return false,
                        Err(_) => {
                            detail.comments = None;
                            detail.comments_error = Some("invalid_response".into());
                        }
                    },
                    Err(code) => {
                        detail.comments = None;
                        detail.comments_error = Some(code);
                    }
                }
                return true;
            }
            return false;
        }

        if let Some(pending) = &self.action_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            let pending = self.action_in_flight.take().unwrap();
            if id != active {
                self.dirty = true;
                return false;
            }
            let is_reply = matches!(pending.kind, ActionKind::Reply { .. });
            match pending.kind {
                ActionKind::Rename | ActionKind::Trash | ActionKind::Restore => match result {
                    Ok(value) => match serde_json::from_value::<ListPayload>(value) {
                        Ok(payload) => {
                            self.apply_list_payload(payload);
                            self.action_error = None;
                            if matches!(pending.kind, ActionKind::Rename) {
                                self.renaming = None;
                            }
                            if matches!(pending.kind, ActionKind::Trash) {
                                self.confirm_trash = None;
                            }
                        }
                        Err(_) => self.action_error = Some("invalid_response".into()),
                    },
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Reply {
                    id: art_id,
                    thread_id,
                }
                | ActionKind::Resolve {
                    id: art_id,
                    thread_id,
                } => match result {
                    Ok(value) => match serde_json::from_value::<ThreadPayload>(value) {
                        Ok(payload) if payload.id == art_id => {
                            self.action_error = None;
                            if let Some(detail) = &mut self.detail
                                && detail.summary.id == art_id
                                && let Some(threads) = &mut detail.comments
                            {
                                if let Some(slot) = threads.iter_mut().find(|t| t.id == thread_id) {
                                    *slot = payload.thread;
                                } else {
                                    threads.push(payload.thread);
                                }
                            }
                            if is_reply {
                                self.reply_thread_id = None;
                                self.reply_input = None;
                            }
                        }
                        Ok(_) => return false,
                        Err(_) => self.action_error = Some("invalid_response".into()),
                    },
                    Err(code) => self.action_error = Some(code),
                },
            }
            return true;
        }

        false
    }

    fn apply_push_event(&mut self, value: Value) -> bool {
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return false;
        };
        match event {
            PushEvent::Changed => {
                self.dirty = true;
                true
            }
            PushEvent::Version { id, version } => {
                self.dirty = true;
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.version = item.version.max(version);
                }
                if let Some(detail) = &mut self.detail
                    && detail.summary.id == id
                {
                    detail.latest_version = detail.latest_version.max(version);
                    detail.summary.version = detail.summary.version.max(version);
                }
                true
            }
            PushEvent::Seen { id, version } => {
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.unseen = version < item.version;
                    return true;
                }
                false
            }
            PushEvent::Comments { id } => self
                .detail
                .as_ref()
                .is_some_and(|detail| detail.summary.id == id),
        }
    }
}

pub(crate) fn artifact_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr(
            "This artifact or version could not be found.",
            "找不到这个产物或对应版本。",
        ),
        "conflict" => t.tr(
            "This artifact changed in the meantime. Refresh and try again.",
            "该产物状态已变化，请刷新后重试。",
        ),
        "invalid_request" | "unexpected_field" | "unsupported_op" => t.tr(
            "The request was rejected because its parameters are invalid.",
            "请求参数无效，已被拒绝。",
        ),
        "operation_restricted" => t.tr(
            "This action is not allowed in the current state.",
            "当前状态下不允许执行该操作。",
        ),
        "invalid_response" => t.tr(
            "Received an unexpected response from the local host.",
            "收到本机服务的异常响应。",
        ),
        _ => t.tr(
            "Could not complete the artifact request. Try again.",
            "产物请求失败，请稍后重试。",
        ),
    }
}

pub(crate) fn format_bytes_short(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    for unit in ["KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return format!("{:.1} {unit}", value);
        }
        value /= 1024.0;
    }
    format!("{bytes} B")
}

pub(crate) fn format_relative_time(at_ms: i64, now_ms: i64, t: Theme) -> String {
    let diff = (now_ms - at_ms).max(0) / 1000;
    if diff < 60 {
        return t.tr("just now", "刚刚").to_owned();
    }
    let mins = diff / 60;
    if mins < 60 {
        return if t.zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if t.zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if t.zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

pub(crate) fn days_left_in_trash(deleted_at: i64, now_ms: i64) -> i64 {
    let remain = ARTIFACT_KEEP_DELETED_MS - (now_ms - deleted_at).max(0);
    (remain / 86_400_000).max(1)
}

impl Workbench {
    pub(crate) fn ensure_live_artifacts_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_artifacts.needs_list_load() {
            return;
        }
        self.request_live_artifacts_list(cx);
    }

    pub(crate) fn request_live_artifacts_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("artifacts", id, json!({ "action": "list" }), cx) {
            self.live_artifacts.list_in_flight = Some(PendingRequest { token, row_id: id });
            self.live_artifacts.list_error = None;
            self.live_artifacts.dirty = false;
            cx.notify();
        }
    }

    pub(crate) fn open_live_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.live_artifacts.selected_id = Some(artifact_id.clone());
        self.live_artifacts.detail_error = None;
        self.live_artifacts.action_error = None;
        self.live_artifacts.renaming = None;
        self.live_artifacts.confirm_trash = None;
        self.live_artifacts.reply_thread_id = None;
        self.live_artifacts.reply_input = None;
        if self
            .live_artifacts
            .detail
            .as_ref()
            .is_some_and(|d| d.summary.id != artifact_id)
        {
            self.live_artifacts.detail = None;
        }
        self.request_live_artifact_read(artifact_id, None, true, cx);
    }

    pub(crate) fn request_live_artifact_read(
        &mut self,
        artifact_id: String,
        version: Option<u64>,
        mark_seen: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("read"));
        payload.insert("id".into(), json!(artifact_id));
        if let Some(ver) = version {
            payload.insert("version".into(), json!(ver));
        }
        if mark_seen {
            payload.insert("markSeen".into(), json!(true));
        }
        if let Some(token) = self.send_service("artifacts", id, Value::Object(payload), cx) {
            self.live_artifacts.requested_version = version;
            self.live_artifacts.read_in_flight = Some(PendingRead {
                token,
                row_id: id,
                artifact_id,
            });
            self.live_artifacts.detail_error = None;
            cx.notify();
        }
    }

    pub(crate) fn retry_live_artifact_comments(&mut self, cx: &mut Context<Self>) {
        let Some(artifact_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.comments_in_flight.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            id,
            json!({ "action": "comments", "id": artifact_id }),
            cx,
        ) {
            self.live_artifacts.comments_in_flight = Some(PendingRequest { token, row_id: id });
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_rename(
        &mut self,
        artifact_id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.theme.tr("Artifact title", "产物标题");
        let initial = current_title.clone();
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(ph);
            input.set_value(initial, window, cx);
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_rename(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.renaming = Some(RenameDraft {
            id: artifact_id,
            original: current_title,
            input: entity,
        });
        self.live_artifacts.action_error = None;
        self.live_artifacts.confirm_trash = None;
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_rename(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(draft) = self.live_artifacts.renaming.as_ref() else {
            return;
        };
        let next = draft.input.read(cx).value().trim().to_owned();
        if next.is_empty() || next.chars().count() > ARTIFACT_TITLE_MAX_CHARS {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        if next == draft.original {
            self.live_artifacts.renaming = None;
            self.live_artifacts.action_error = None;
            cx.notify();
            return;
        }
        let art_id = draft.id.clone();
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "rename", "id": art_id, "title": next }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Rename,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn ask_live_artifact_trash(
        &mut self,
        artifact_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.live_artifacts.renaming = None;
        self.live_artifacts.action_error = None;
        self.live_artifacts.confirm_trash = Some(ConfirmTrash {
            id: artifact_id,
            title,
        });
        cx.notify();
    }

    pub(crate) fn confirm_live_artifact_trash(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(confirm) = self.live_artifacts.confirm_trash.clone() else {
            return;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "trash", "id": confirm.id, "confirm": true }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Trash,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn restore_live_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "restore", "id": artifact_id }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Restore,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_reply(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.theme.tr("Write a reply…", "写下回复…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_reply(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.reply_thread_id = Some(thread_id);
        self.live_artifacts.reply_input = Some(entity);
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_reply(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let (Some(art_id), Some(thread_id), Some(input)) = (
            self.live_artifacts
                .detail
                .as_ref()
                .map(|d| d.summary.id.clone()),
            self.live_artifacts.reply_thread_id.clone(),
            self.live_artifacts.reply_input.clone(),
        ) else {
            return;
        };
        let body = input.read(cx).value().trim().to_owned();
        if body.is_empty() || body.chars().count() > ARTIFACT_COMMENT_MAX_CHARS {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "reply", "id": art_id, "threadId": thread_id, "body": body }),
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
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_artifact_resolve(
        &mut self,
        thread_id: String,
        resolved: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "resolve", "id": art_id, "threadId": thread_id, "resolved": resolved }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Resolve {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn receive_artifacts(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_comments_push = token == 0
            && result
                .as_ref()
                .ok()
                .and_then(|v| v.get("event"))
                .and_then(Value::as_str)
                == Some("comments");
        let changed = self
            .live_artifacts
            .apply_response(id, token, self.active, result);
        if !changed {
            return;
        }
        if is_comments_push && self.page == Page::Artifacts {
            self.retry_live_artifact_comments(cx);
        } else if self.live_artifacts.dirty
            && (self.page == Page::Artifacts || self.pane == Some(Pane::Artifacts))
        {
            self.ensure_live_artifacts_loaded(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary(id: &str, title: &str, deleted_at: Option<i64>) -> Value {
        json!({
            "id": id,
            "title": title,
            "kind": "document",
            "project": "/repo/kettu",
            "projectName": "kettu",
            "scratch": false,
            "sessionId": "sess-1",
            "sessionTitle": "Design",
            "agentId": "codex",
            "version": 2,
            "pages": 1,
            "canvas": false,
            "files": 1,
            "size": 512,
            "createdAt": 1000,
            "updatedAt": 2000,
            "deletedAt": deleted_at,
            "unseen": deleted_at.is_none(),
            "seen": 1,
            "editing": false,
            "supported": true,
        })
    }

    #[test]
    fn list_validates_token_and_row_and_preserves_truncation() {
        let mut state = State::default();
        state.list_in_flight = Some(PendingRequest {
            token: 7,
            row_id: 2,
        });
        let payload = json!({
            "items": [sample_summary("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3", "Spec", None)],
            "deleted": [],
            "itemsTruncated": true,
            "deletedTruncated": false,
        });

        // Wrong token is ignored.
        assert!(!state.apply_response(2, 8, 2, Ok(payload.clone())));
        assert!(state.list_in_flight.is_some());

        // Row switched before reply arrived: drop pending, mark dirty, do not apply stale data.
        assert!(!state.apply_response(2, 7, 3, Ok(payload.clone())));
        assert!(state.list_in_flight.is_none());
        assert!(state.dirty);
        assert!(state.items.is_empty());

        // Matching token and active row succeeds.
        state.list_in_flight = Some(PendingRequest {
            token: 9,
            row_id: 3,
        });
        assert!(state.apply_response(3, 9, 3, Ok(payload)));
        assert!(state.loaded);
        assert!(!state.dirty);
        assert!(state.items_truncated);
        assert_eq!(state.items.len(), 1);
    }

    #[test]
    fn detail_read_comments_failure_never_pretends_empty_and_recovers() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
        let mut state = State::default();
        state.selected_id = Some(id.into());
        state.read_in_flight = Some(PendingRead {
            token: 11,
            row_id: 0,
            artifact_id: id.into(),
        });
        let read_payload = json!({
            "detail": {
                "summary": sample_summary(id, "Spec", None),
                "version": 2,
                "latestVersion": 2,
                "title": "Spec",
                "files": [{ "path": "document.md", "size": 20, "type": "text/markdown" }],
                "filesTruncated": false,
                "content": { "kind": "document", "markdown": "# Spec", "truncated": false, "imageCount": 0 },
                "versions": [{ "version": 2, "createdAt": 2000, "byAgent": true, "note": "v2", "size": 20 }],
                "versionsTruncated": false,
                "comments": null,
                "commentsTruncated": false,
                "commentsError": "request_failed"
            }
        });
        assert!(state.apply_response(0, 11, 0, Ok(read_payload)));
        let detail = state.detail.as_ref().unwrap();
        assert!(detail.comments.is_none());
        assert_eq!(detail.comments_error.as_deref(), Some("request_failed"));

        // Retry comments recovers into real threads.
        state.comments_in_flight = Some(PendingRequest {
            token: 12,
            row_id: 0,
        });
        let comments_payload = json!({
            "id": id,
            "threads": [{
                "id": "thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
                "resolved": false,
                "resolvedAt": null,
                "anchorText": "Spec",
                "anchorPath": "document.md",
                "anchorVersion": 2,
                "anchorPage": null,
                "anchorMissing": false,
                "comments": [{
                    "n": 0,
                    "byAgent": false,
                    "byOwner": true,
                    "createdAt": 2100,
                    "body": "Check edge case"
                }]
            }],
            "truncated": false
        });
        assert!(state.apply_response(0, 12, 0, Ok(comments_payload)));
        let detail = state.detail.as_ref().unwrap();
        assert_eq!(detail.comments.as_ref().unwrap().len(), 1);
        assert!(detail.comments_error.is_none());
    }

    #[test]
    fn version_switch_failure_keeps_previous_detail_and_reports_error() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
        let mut state = State::default();
        state.selected_id = Some(id.into());
        state.read_in_flight = Some(PendingRead {
            token: 1,
            row_id: 0,
            artifact_id: id.into(),
        });
        let ok_read = json!({
            "detail": {
                "summary": sample_summary(id, "Spec", None),
                "version": 2,
                "latestVersion": 2,
                "title": "Spec",
                "files": [],
                "content": { "kind": "document", "markdown": "v2", "truncated": false, "imageCount": 0 },
                "versions": [],
                "comments": [],
                "commentsError": null
            }
        });
        assert!(state.apply_response(0, 1, 0, Ok(ok_read)));

        state.read_in_flight = Some(PendingRead {
            token: 2,
            row_id: 0,
            artifact_id: id.into(),
        });
        assert!(state.apply_response(0, 2, 0, Err("not_found".into())));
        assert_eq!(state.detail_error.as_deref(), Some("not_found"));
        assert_eq!(state.detail.as_ref().unwrap().version, 2);
    }

    #[test]
    fn push_events_ignored_before_load_and_mark_dirty_after() {
        let mut state = State::default();
        assert!(!state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" }))));
        state.loaded = true;
        assert!(state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" }))));
        assert!(state.dirty);
    }
}
