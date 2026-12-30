//! Live Remote Desktop state, protocol handling, off-UI-thread JPEG validation/decoding,
//! and input/focus safety for GPUI `--live` mode.
use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, Bounds, ClipboardItem, Context, Entity, EntityInputHandler, FocusHandle,
    Image, ImageFormat, KeyDownEvent, Keystroke, Modifiers, MouseButton, Pixels, Point,
    Subscription, Task, UTF16Selection, WeakEntity, Window,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Workbench, keys::is_ime_preedit, pages::kit::px_val, ui::Theme};

pub(super) const MAX_JPEG_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_FRAME_DIM: u32 = 8_192;
pub(super) const MAX_FRAME_PIXELS: u64 = 16_777_216;
pub(super) const IDLE_SUSPEND_DURATION: Duration = Duration::from_secs(300);
const MAX_RECENT_ACTIVITY: usize = 12;
const MAX_INITIAL_DECODE_FAILURES: u8 = 5;
const MAX_TEXT_BYTES: usize = 4_096;
const MOUSE_MOVE_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RdPhase {
    #[default]
    Connecting,
    P2p,
    Live,
    Paused,
    Closed,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RdActivityStatus {
    Live,
    Paused,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RdActivityEntry {
    pub id: u64,
    pub host_id: String,
    pub host_name: String,
    pub route_kind: Option<String>,
    pub started_at: Instant,
    pub ended_at: Option<Instant>,
    pub status: RdActivityStatus,
    pub close_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RdMode {
    #[default]
    View,
    Control,
}

impl RdMode {
    pub(super) fn as_wire(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
        }
    }

    fn from_wire(value: &str) -> Self {
        match value {
            "control" => Self::Control,
            _ => Self::View,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RdQuality {
    Smooth,
    #[default]
    Auto,
    Crisp,
    Native,
}

impl RdQuality {
    pub(super) const ALL: [Self; 4] = [Self::Smooth, Self::Auto, Self::Crisp, Self::Native];

    pub(super) fn as_wire(self) -> &'static str {
        match self {
            Self::Smooth => "smooth",
            Self::Auto => "auto",
            Self::Crisp => "crisp",
            Self::Native => "native",
        }
    }

    fn from_wire(value: &str) -> Self {
        match value {
            "smooth" => Self::Smooth,
            "crisp" => Self::Crisp,
            "native" => Self::Native,
            _ => Self::Auto,
        }
    }

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Smooth => t.tr("Smooth", "流畅"),
            Self::Auto => t.tr("Auto", "自动"),
            Self::Crisp => t.tr("Crisp", "高清"),
            Self::Native => t.tr("Native", "原画"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct RdHost {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
    pub state: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub via: Option<String>,
    #[serde(default)]
    pub supports_data_lane: bool,
    #[serde(default)]
    pub supports_p2p: bool,
    #[serde(default)]
    pub on_blocked_rd_relay: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct RdDisplay {
    pub index: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct RdController {
    pub viewer_id: String,
    pub device_name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct RdAgentOperator {
    pub agent_name: String,
    #[serde(default)]
    pub source_host_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct RdViewerError {
    pub code: String,
    #[serde(default)]
    pub official_relay_restricted: bool,
    #[serde(default)]
    pub p2p_reason: Option<String>,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RdStats {
    pub fps: u32,
    pub rtt_ms: Option<u32>,
    pub decode_ms: Option<u32>,
    pub bitrate_kbps: u32,
    pub width: u32,
    pub height: u32,
    pub dropped_frames: u64,
    pub hardware: bool,
    pub encode_ms: Option<f64>,
    pub estimated_bandwidth_kbps: Option<u32>,
    pub keyframes_last_minute: Option<u32>,
}

#[derive(Clone, Debug)]
pub(super) struct RdCursor {
    pub x: f32,
    pub y: f32,
    pub visible: bool,
    pub shape: String,
}

impl Default for RdCursor {
    fn default() -> Self {
        Self {
            x: 0.5,
            y: 0.5,
            visible: false,
            shape: "arrow".to_owned(),
        }
    }
}

#[derive(Clone)]
pub(super) struct DecodedFrame {
    pub seq: u32,
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
    pub cursor_included: bool,
}

struct PendingFrameDecode {
    session_seq: u32,
    seq: u32,
    cursor_included: bool,
    jpeg_bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
struct RdBinaryFrameMeta {
    session_seq: u32,
    host_id: String,
    seq: u32,
    cursor_included: bool,
}

fn parse_rd_binary_frame_meta(value: &Value) -> Option<RdBinaryFrameMeta> {
    if value.get("event").and_then(Value::as_str) != Some("frame") {
        return None;
    }
    let session_seq = value
        .get("sessionSeq")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)?;
    let host_id = value
        .get("hostId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))?;
    let seq = value
        .get("seq")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())?;
    let cursor_included = value
        .get("cursorIncluded")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Some(RdBinaryFrameMeta {
        session_seq,
        host_id: host_id.to_owned(),
        seq,
        cursor_included,
    })
}

/// Hidden IME and paste input sink attached to the viewer stage focus handle.
pub(super) struct RdImeInput {
    pub focus: FocusHandle,
    pub workbench: WeakEntity<Workbench>,
    pub marked: String,
}

impl RdImeInput {
    pub(super) fn has_marked(&self) -> bool {
        !self.marked.is_empty()
    }

    fn changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        if let Some(view) = self.workbench.upgrade() {
            view.update(cx, |_, cx| cx.notify());
        }
    }
}

impl EntityInputHandler for RdImeInput {
    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window)
            && let Some(view) = self.workbench.upgrade()
        {
            view.update(cx, |this, cx| {
                if !this.rd_paste_own_clipboard(window, cx)
                    && let Some(text) = item.text()
                {
                    this.rd_send_text(&text, window, cx);
                }
            });
        }
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.marked.encode_utf16().collect();
        let text = String::from_utf16(units.get(range.clone())?).ok()?;
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked.clear();
        if self.focus.is_focused(window)
            && !text.is_empty()
            && let Some(view) = self.workbench.upgrade()
        {
            view.update(cx, |this, cx| {
                this.rd_send_text(text, window, cx);
            });
        }
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = text.to_owned();
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.marked.encode_utf16().count())
    }
}

pub(super) struct RdViewerState {
    pub session_seq: u32,
    pub host_id: String,
    pub host_name: String,
    pub phase: RdPhase,
    pub mode: RdMode,
    pub mode_switching: bool,
    shares_clipboard: bool,
    pub quality: RdQuality,
    pub route_kind: Option<String>,
    pub viewer_id: Option<String>,
    pub displays: Vec<RdDisplay>,
    pub active_display_index: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub active_controller: Option<RdController>,
    pub agent_operator: Option<RdAgentOperator>,
    pub notice_code: Option<String>,
    pub closed_reason: Option<String>,
    pub viewer_error: Option<RdViewerError>,
    pub stats: RdStats,
    pub cursor: RdCursor,
    pub frame: Option<DecodedFrame>,
    pub hud_open: bool,
    pub capture_shortcuts: bool,
    pub last_pointer_norm: Option<(f32, f32)>,
    pub viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub connected_at: Option<Instant>,
    pub pause_expires_at: Option<Instant>,
    pub activity_id: Option<u64>,
    last_received_frame_seq: Option<u32>,
    consecutive_decode_failures: u8,
    last_move_sent: Option<Instant>,
    pending_decode: Option<PendingFrameDecode>,
    decode_task: Option<Task<()>>,
}

impl RdViewerState {
    fn new(session_seq: u32, host_id: String, host_name: String, quality: RdQuality) -> Self {
        Self {
            session_seq,
            host_id,
            host_name,
            phase: RdPhase::Connecting,
            mode: RdMode::View,
            mode_switching: false,
            shares_clipboard: false,
            quality,
            route_kind: None,
            viewer_id: None,
            displays: Vec::new(),
            active_display_index: 0,
            width: None,
            height: None,
            active_controller: None,
            agent_operator: None,
            notice_code: None,
            closed_reason: None,
            viewer_error: None,
            stats: RdStats::default(),
            cursor: RdCursor::default(),
            frame: None,
            hud_open: false,
            capture_shortcuts: false,
            last_pointer_norm: None,
            viewport_bounds: Rc::new(Cell::new(None)),
            connected_at: None,
            pause_expires_at: None,
            activity_id: None,
            last_received_frame_seq: None,
            consecutive_decode_failures: 0,
            last_move_sent: None,
            pending_decode: None,
            decode_task: None,
        }
    }

    pub(super) fn is_controlling(&self) -> bool {
        self.phase == RdPhase::Live && self.mode == RdMode::Control
    }

    pub(super) fn resolution(&self) -> Option<(u32, u32)> {
        if let Some(frame) = &self.frame {
            return Some((frame.width, frame.height));
        }
        match (self.width, self.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ if self.stats.width > 0 && self.stats.height > 0 => {
                Some((self.stats.width, self.stats.height))
            }
            _ => None,
        }
    }

    fn cancel_decode(&mut self) {
        self.decode_task = None;
        self.pending_decode = None;
    }

    fn matches_frame(&self, session_seq: u32, host_id: &str) -> bool {
        self.session_seq != 0 && self.session_seq == session_seq && self.host_id == host_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectedHostResolution<'a> {
    Loading,
    KnownOnline(&'a RdHost),
    KnownOffline(&'a RdHost),
    Unknown,
}

/// Resolves a preselected host intent against the currently loaded host list.
/// Remembers intent while loading, reports offline status if the target drops offline,
/// and never substitutes another host when the target is unknown.
pub(super) fn resolve_selected_host<'a>(
    selected: Option<&str>,
    loaded: bool,
    hosts: &'a [RdHost],
) -> Option<SelectedHostResolution<'a>> {
    let target = selected.filter(|id| !id.is_empty())?;
    if !loaded {
        return Some(SelectedHostResolution::Loading);
    }
    match hosts.iter().find(|h| h.id == target) {
        Some(host) if host.online => Some(SelectedHostResolution::KnownOnline(host)),
        Some(host) => Some(SelectedHostResolution::KnownOffline(host)),
        None => Some(SelectedHostResolution::Unknown),
    }
}

#[derive(Default)]
pub(super) struct LiveRdState {
    pub loaded: bool,
    pub loading: bool,
    pub list_error: Option<String>,
    pub hosts: Vec<RdHost>,
    pub selected_host_id: Option<String>,
    pub viewer: Option<RdViewerState>,
    pub paused_sessions: Vec<RdViewerState>,
    pub recent_activity: Vec<RdActivityEntry>,
    next_activity_id: u64,
    list_token: Option<u32>,
    open_token: Option<(u32, String, String, RdQuality)>,
    mode_token: Option<(u32, u32)>,
    pause_tokens: Vec<(u32, String, u32, bool)>,
    pause_tick_task: Option<Task<()>>,
    pub stage_focus: Option<FocusHandle>,
    pub ime_input: Option<Entity<RdImeInput>>,
    pub focus_blur_sub: Option<Subscription>,
    window_was_active: bool,
    clipboard_session: Option<u32>,
}

impl LiveRdState {
    pub(super) fn reset_all(&mut self) {
        if let Some(viewer) = self.viewer.as_mut() {
            viewer.cancel_decode();
        }
        for paused in &mut self.paused_sessions {
            paused.cancel_decode();
        }
        self.loaded = false;
        self.loading = false;
        self.list_error = None;
        self.hosts.clear();
        self.selected_host_id = None;
        self.viewer = None;
        self.paused_sessions.clear();
        self.recent_activity.clear();
        self.list_token = None;
        self.open_token = None;
        self.mode_token = None;
        self.pause_tokens.clear();
        self.pause_tick_task = None;
        self.window_was_active = false;
        self.clipboard_session = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn upsert_activity(
        &mut self,
        activity_id: &mut Option<u64>,
        host_id: &str,
        host_name: &str,
        route_kind: Option<&str>,
        started_at: Instant,
        status: RdActivityStatus,
        close_reason: Option<&str>,
        now: Instant,
    ) {
        let id = match *activity_id {
            Some(id) => id,
            None => {
                self.next_activity_id = self.next_activity_id.saturating_add(1).max(1);
                let id = self.next_activity_id;
                *activity_id = Some(id);
                id
            }
        };
        let existing_pos = self.recent_activity.iter().position(|e| e.id == id);
        let next_entry = if let Some(pos) = existing_pos {
            let prev = self.recent_activity.remove(pos);
            RdActivityEntry {
                id,
                host_id: prev.host_id,
                host_name: host_name.to_owned(),
                route_kind: route_kind.map(ToOwned::to_owned).or(prev.route_kind),
                started_at: prev.started_at,
                ended_at: if status == RdActivityStatus::Closed {
                    prev.ended_at.or(Some(now))
                } else {
                    None
                },
                status,
                close_reason: close_reason.map(ToOwned::to_owned).or(prev.close_reason),
            }
        } else {
            RdActivityEntry {
                id,
                host_id: host_id.to_owned(),
                host_name: host_name.to_owned(),
                route_kind: route_kind.map(ToOwned::to_owned),
                started_at,
                ended_at: (status == RdActivityStatus::Closed).then_some(now),
                status,
                close_reason: close_reason.map(ToOwned::to_owned),
            }
        };
        self.recent_activity.insert(0, next_entry);
        self.recent_activity.truncate(MAX_RECENT_ACTIVITY);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn close_activity_for(
        &mut self,
        activity_id: Option<u64>,
        host_id: &str,
        host_name: &str,
        route_kind: Option<&str>,
        connected_at: Option<Instant>,
        reason: &str,
        now: Instant,
    ) {
        let Some(started_at) = connected_at else {
            return;
        };
        let mut id = activity_id;
        if let Some(existing_id) = id
            && self
                .recent_activity
                .iter()
                .any(|e| e.id == existing_id && e.status == RdActivityStatus::Closed)
        {
            return;
        }
        self.upsert_activity(
            &mut id,
            host_id,
            host_name,
            route_kind,
            started_at,
            RdActivityStatus::Closed,
            Some(reason),
            now,
        );
    }

    pub(super) fn pause_active_viewer(&mut self, now: Instant) -> Option<(String, u32)> {
        let mut viewer = self.viewer.take()?;
        if viewer.phase != RdPhase::Live || viewer.session_seq == 0 {
            self.viewer = Some(viewer);
            return None;
        }
        viewer.cancel_decode();
        viewer.phase = RdPhase::Paused;
        viewer.mode_switching = false;
        viewer.hud_open = false;
        viewer.stats.fps = 0;
        viewer.stats.bitrate_kbps = 0;
        viewer.pause_expires_at = Some(now + IDLE_SUSPEND_DURATION);
        let started_at = viewer.connected_at.unwrap_or(now);
        self.upsert_activity(
            &mut viewer.activity_id,
            &viewer.host_id,
            &viewer.host_name,
            viewer.route_kind.as_deref(),
            started_at,
            RdActivityStatus::Paused,
            None,
            now,
        );
        let host_id = viewer.host_id.clone();
        let seq = viewer.session_seq;
        self.paused_sessions.retain(|s| s.host_id != host_id);
        self.paused_sessions.insert(0, viewer);
        Some((host_id, seq))
    }

    pub(super) fn resume_paused_host(&mut self, host_id: &str, now: Instant) -> Option<u32> {
        let pos = self.paused_sessions.iter().position(|s| {
            s.host_id == host_id && s.phase == RdPhase::Paused && s.session_seq > 0
        })?;
        let mut session = self.paused_sessions.remove(pos);
        session.phase = RdPhase::Live;
        session.pause_expires_at = None;
        session.mode_switching = false;
        let started_at = session.connected_at.unwrap_or(now);
        self.upsert_activity(
            &mut session.activity_id,
            &session.host_id,
            &session.host_name,
            session.route_kind.as_deref(),
            started_at,
            RdActivityStatus::Live,
            None,
            now,
        );
        let seq = session.session_seq;
        self.viewer = Some(session);
        Some(seq)
    }

    pub(super) fn take_expired_paused(&mut self, now: Instant) -> Vec<u32> {
        let mut expired_seqs = Vec::new();
        let mut remaining = Vec::with_capacity(self.paused_sessions.len());
        let drained = std::mem::take(&mut self.paused_sessions);
        for mut session in drained {
            if session.pause_expires_at.is_some_and(|exp| now >= exp) {
                session.cancel_decode();
                if session.session_seq > 0 {
                    expired_seqs.push(session.session_seq);
                }
                self.close_activity_for(
                    session.activity_id,
                    &session.host_id,
                    &session.host_name,
                    session.route_kind.as_deref(),
                    session.connected_at,
                    "idle_timeout",
                    now,
                );
            } else {
                remaining.push(session);
            }
        }
        self.paused_sessions = remaining;
        expired_seqs
    }
}

pub(super) fn format_remaining(expires_at: Option<Instant>, now: Instant) -> String {
    let Some(expires_at) = expires_at else {
        return "00:00".to_owned();
    };
    let max_sec = IDLE_SUSPEND_DURATION.as_secs();
    let rem_ms = expires_at.saturating_duration_since(now).as_millis();
    let sec = rem_ms.div_ceil(1_000).min(u128::from(max_sec)) as u64;
    let m = sec / 60;
    let s = sec % 60;
    format!("{m:02}:{s:02}")
}

pub(super) fn format_duration(
    started_at: Instant,
    ended_at: Option<Instant>,
    now: Instant,
) -> String {
    let end = ended_at.unwrap_or(now);
    let sec = end.saturating_duration_since(started_at).as_secs().max(1);
    if sec < 60 {
        return format!("{sec}s");
    }
    let min = sec / 60;
    let rem = sec % 60;
    if rem > 0 {
        format!("{min}m {rem}s")
    } else {
        format!("{min}m")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSessionSummary {
    #[serde(default)]
    clipboard: bool,
    session_seq: u32,
    host_id: String,
    host_name: String,
    phase: String,
    mode: String,
    quality: String,
    #[serde(default)]
    route_kind: Option<String>,
    #[serde(default)]
    viewer_id: Option<String>,
    #[serde(default)]
    displays: Vec<RdDisplay>,
    #[serde(default)]
    active_display_index: usize,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    active_controller: Option<RdController>,
    #[serde(default)]
    agent_operator: Option<RdAgentOperator>,
    #[serde(default)]
    idle_remaining_ms: Option<u64>,
}

fn parse_phase(value: &str) -> RdPhase {
    match value {
        "p2p" => RdPhase::P2p,
        "live" => RdPhase::Live,
        "paused" => RdPhase::Paused,
        "closed" => RdPhase::Closed,
        "error" => RdPhase::Error,
        _ => RdPhase::Connecting,
    }
}

fn apply_summary(viewer: &mut RdViewerState, summary: WireSessionSummary) {
    viewer.session_seq = summary.session_seq;
    viewer.host_id = summary.host_id;
    viewer.host_name = summary.host_name;
    viewer.phase = parse_phase(&summary.phase);
    viewer.mode = RdMode::from_wire(&summary.mode);
    viewer.shares_clipboard = summary.clipboard;
    viewer.quality = RdQuality::from_wire(&summary.quality);
    viewer.route_kind = summary.route_kind;
    viewer.viewer_id = summary.viewer_id;
    viewer.displays = summary.displays;
    viewer.active_display_index = summary.active_display_index;
    viewer.width = summary.width;
    viewer.height = summary.height;
    viewer.active_controller = summary.active_controller;
    viewer.agent_operator = summary.agent_operator;
}

/// Validates JPEG magic bytes and parses SOF dimensions with strict dimension & pixel caps.
pub(super) fn validate_jpeg_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4
        || bytes.len() > MAX_JPEG_BYTES
        || bytes[0] != 0xFF
        || bytes[1] != 0xD8
        || bytes[2] != 0xFF
    {
        return None;
    }
    let mut i = 2;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            if w == 0
                || h == 0
                || w > MAX_FRAME_DIM
                || h > MAX_FRAME_DIM
                || u64::from(w) * u64::from(h) > MAX_FRAME_PIXELS
            {
                return None;
            }
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

/// Aspect-ratio-preserving (`contain`) viewport fit matching `@shared/remote-desktop`.
pub(super) fn fit_viewport(
    stage_w: f32,
    stage_h: f32,
    frame_w: u32,
    frame_h: u32,
) -> Option<(f32, f32)> {
    if !stage_w.is_finite()
        || !stage_h.is_finite()
        || stage_w <= 0.0
        || stage_h <= 0.0
        || frame_w == 0
        || frame_h == 0
    {
        return None;
    }
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    if stage_w * fh <= stage_h * fw {
        Some((stage_w, (stage_w * fh / fw).min(stage_h)))
    } else {
        Some(((stage_h * fw / fh).min(stage_w), stage_h))
    }
}

/// Normalizes a window-space pointer position against the rendered viewport bounds into `[0, 1]`.
pub(super) fn normalize_pointer(
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
) -> Option<(f32, f32)> {
    let bw = px_val(bounds.size.width);
    let bh = px_val(bounds.size.height);
    if !bw.is_finite() || !bh.is_finite() || bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    let x = ((px_val(position.x) - px_val(bounds.origin.x)) / bw).clamp(0.0, 1.0);
    let y = ((px_val(position.y) - px_val(bounds.origin.y)) / bh).clamp(0.0, 1.0);
    if x.is_finite() && y.is_finite() {
        Some((x, y))
    } else {
        None
    }
}

/// Maps a GPUI key name to a DOM `KeyboardEvent.code` accepted by `sanitizeRemoteDesktopInputEvent`.
pub(super) fn gpui_key_to_dom_code(key: &str) -> Option<String> {
    if key.len() == 1 {
        let ch = key.as_bytes()[0];
        if ch.is_ascii_alphabetic() {
            return Some(format!("Key{}", (ch as char).to_ascii_uppercase()));
        }
        if ch.is_ascii_digit() {
            return Some(format!("Digit{}", ch as char));
        }
    }
    let code = match key {
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "escape" => "Escape",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "space" | " " => "Space",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        "-" | "_" => "Minus",
        "=" | "+" => "Equal",
        "[" | "{" => "BracketLeft",
        "]" | "}" => "BracketRight",
        "\\" | "|" => "Backslash",
        ";" | ":" => "Semicolon",
        "'" | "\"" => "Quote",
        "`" | "~" => "Backquote",
        "," | "<" => "Comma",
        "." | ">" => "Period",
        "/" | "?" => "Slash",
        _ => return None,
    };
    Some(code.to_owned())
}

fn modifiers_wire(mods: Modifiers) -> Vec<&'static str> {
    let mut out = Vec::with_capacity(4);
    if mods.platform {
        out.push("meta");
    }
    if mods.control {
        out.push("ctrl");
    }
    if mods.alt {
        out.push("alt");
    }
    if mods.shift {
        out.push("shift");
    }
    out
}

/// Decides whether a keystroke should be forwarded via `kind: "key"` (rather than handled as
/// committed IME/text or reserved for local window/OS shortcuts).
pub(super) fn plan_key_forward(
    stroke: &Keystroke,
    capture_shortcuts: bool,
) -> Option<(String, Vec<&'static str>)> {
    if is_ime_preedit(stroke) {
        return None;
    }
    let mods = stroke.modifiers;
    let has_system_mod = mods.platform || mods.control || mods.alt;
    let code = gpui_key_to_dom_code(stroke.key.as_str())?;

    // Never forward local app/OS quit/close/paste/palette/settings/app-switch combos when
    // shortcut capture is disabled, so local shortcuts never misfire or strand modifiers.
    if !capture_shortcuts {
        let primary_mod = if cfg!(target_os = "macos") {
            mods.platform
        } else {
            mods.control
        };
        if (has_system_mod && matches!(code.as_str(), "KeyW" | "KeyQ"))
            || (primary_mod && matches!(code.as_str(), "KeyV" | "KeyK" | "Comma"))
            || ((mods.platform || mods.alt) && code == "Tab")
        {
            return None;
        }
    }

    // Plain printable text without system modifiers flows through `RdImeInput` (`EntityInputHandler`)
    // so ASCII typing and CJK IME composition never double-send.
    if !has_system_mod
        && stroke
            .key_char
            .as_deref()
            .is_some_and(|s| !s.is_empty() && !s.chars().any(|c| c.is_control()))
        && !matches!(
            code.as_str(),
            "Enter" | "Tab" | "Escape" | "Backspace" | "Delete" | "Insert"
        )
    {
        return None;
    }

    Some((code, modifiers_wire(mods)))
}

fn mouse_button_wire(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Left => Some("left"),
        MouseButton::Right => Some("right"),
        MouseButton::Middle => Some("middle"),
        _ => None,
    }
}

pub(super) fn route_label(route: &str, t: Theme) -> &'static str {
    match route {
        "lan-direct" | "lan" => t.tr("LAN Direct", "局域网直连"),
        "direct" => t.tr("Direct", "直连"),
        "p2p" => t.tr("P2P Direct", "P2P 直连"),
        "own-relay" | "own_relay" => t.tr("Self-Hosted Relay", "自建中继"),
        "ssh" => "SSH",
        "local" => t.tr("Local", "本机"),
        _ => t.tr("Relay", "中继"),
    }
}

pub(super) fn p2p_reason_label(reason: Option<&str>, t: Theme) -> &'static str {
    match reason {
        Some("symmetric_nat") => t.tr(
            "Symmetric NAT detected on this network (external port mappings vary across STUN servers), preventing direct P2P hole-punching.",
            "检测到对称型 NAT（多个 STUN 返回不同外网端口映射），当前网络环境无法完成 P2P UDP 打洞。",
        ),
        Some("udp_blocked") => t.tr(
            "UDP traffic appears to be blocked by a firewall or network policy (no STUN responses were received).",
            "检测到当前网络可能封锁了 UDP 出站流量（未收到任何 STUN 响应）。",
        ),
        Some("timeout") => t.tr(
            "Direct P2P connection timed out before both sides could reach each other.",
            "P2P 直连协商超时，两端未能建立直接通道。",
        ),
        Some("rate_limited") => t.tr(
            "Too many P2P attempts in a short period. Wait a moment and try again.",
            "短时间内 P2P 重试次数过多，请稍后再试。",
        ),
        Some("unsupported") => t.tr(
            "Direct P2P is unavailable on this host or client. Update Oinas on both sides or use another direct path.",
            "主机或客户端暂不支持 WebRTC P2P，请升级两端 Oinas 或切换其他直连方式。",
        ),
        Some("ice_failed") => t.tr(
            "Could not establish a direct P2P path between this device and the host.",
            "无法在当前设备与目标主机之间建立 P2P 直连。",
        ),
        _ => t.tr(
            "The Sponsor Relay Pool and main fallback relay do not carry Remote Desktop video traffic. Use Direct/LAN, P2P, the Quality Relay Pool, or a self-hosted relay.",
            "赞助中继池与主中继不承载远程桌面视频流；请使用直连、P2P、优质中继池或自建中继。",
        ),
    }
}

pub(super) fn viewer_error_label(err: &RdViewerError, t: Theme) -> &'static str {
    if err.official_relay_restricted || err.code == "restricted" {
        return p2p_reason_label(err.p2p_reason.as_deref(), t);
    }
    match err.code.as_str() {
        "host_offline" => t.tr(
            "This computer is currently offline.",
            "该电脑当前处于离线状态。",
        ),
        "not_found" => t.tr("Paired computer not found.", "未找到对应的已配对电脑。"),
        "permission_denied" => t.tr(
            "Screen Recording or Accessibility permission is required on the host computer.",
            "需先在远端电脑授予屏幕录制与辅助功能权限。",
        ),
        "busy" => t.tr(
            "The remote computer is busy and cannot accept another viewer right now.",
            "远端电脑当前繁忙，暂时无法接受新的远程桌面连接。",
        ),
        "timeout" => t.tr(
            "Timed out waiting for the remote computer to respond.",
            "等待远端电脑响应超时。",
        ),
        "binary_unsupported" => t.tr(
            "This host does not support the binary Remote Desktop Data Lane. Update Oinas on the host computer.",
            "该主机不支持远程桌面二进制数据通道，请升级远端电脑上的 Oinas。",
        ),
        "unsupported_codec" => t.tr(
            "The host did not negotiate a JPEG stream supported by the native viewer.",
            "远端主机未能协商原生查看器所需的 JPEG 帧流。",
        ),
        "frame_too_large" => t.tr(
            "The remote screen frame exceeds the native viewer size limit. Try switching quality to Smooth and reconnecting.",
            "远端画面帧超出原生查看器尺寸上限，建议切换到「流畅」画质后重新连接。",
        ),
        "invalid_frame" => t.tr(
            "Received malformed JPEG video frames from the remote computer.",
            "收到远端电脑发来的异常 JPEG 视频帧，已停止等待。",
        ),
        "unavailable" => t.tr(
            "Remote Desktop is unavailable on this computer. Verify the plugin is installed and enabled on the host.",
            "该电脑暂不可用：请确认远端电脑已安装并开启远程桌面插件。",
        ),
        _ => t.tr(
            "Could not establish a Remote Desktop connection.",
            "无法建立远程桌面连接。",
        ),
    }
}

pub(super) fn closed_reason_label(reason: Option<&str>, t: Theme) -> &'static str {
    match reason {
        Some("host_disconnected") => t.tr(
            "The remote desktop session was disconnected from the host computer.",
            "宿主机已断开远程桌面连接。",
        ),
        Some("kicked_by_owner") => t.tr(
            "Disconnected by the computer owner.",
            "宿主机所有者已终止本次连接。",
        ),
        Some("plugin_stopped") => t.tr(
            "The Remote Desktop helper stopped on the host computer.",
            "宿主机上的远程桌面辅助进程已停止。",
        ),
        Some("disabled") => t.tr(
            "Remote Desktop was turned off on the host computer.",
            "宿主机已关闭远程桌面开关。",
        ),
        Some("idle_timeout") => t.tr(
            "Disconnected after 5 minutes of background inactivity.",
            "后台挂起超过 5 分钟无操作，已自动断开连接。",
        ),
        Some("transport_dropped") => t.tr(
            "The direct connection dropped unexpectedly.",
            "远程桌面传输通道意外中断。",
        ),
        _ => t.tr("Disconnected", "已断开连接"),
    }
}

pub(super) fn safe_service_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr("Paired computer not found.", "未找到对应的已配对电脑。"),
        "operation_restricted" => t.tr(
            "Action unavailable while offline or in read-only mode.",
            "当前离线或处于只读模式，无法执行此操作。",
        ),
        "session_closed" | "session_not_started" => t.tr(
            "Remote Desktop session is no longer active.",
            "远程桌面会话已结束。",
        ),
        _ => t.tr(
            "Remote Desktop service request failed.",
            "远程桌面服务请求失败。",
        ),
    }
}

impl Workbench {
    pub(super) fn ensure_rd_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let rd = &self.pages.remote_desktop.live;
        if rd.loaded || rd.loading {
            return;
        }
        self.rd_request_list(false, cx);
    }

    pub(super) fn rd_request_list(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if let Some(token) =
            self.send_service("rd", 0, json!({ "action": "list", "refresh": refresh }), cx)
        {
            let rd = &mut self.pages.remote_desktop.live;
            rd.loading = true;
            rd.list_error = None;
            rd.list_token = Some(token);
            cx.notify();
        }
    }

    pub(super) fn rd_resume_or_open_host(
        &mut self,
        host_id: String,
        host_name: String,
        quality: RdQuality,
        bypass_p2p_backoff: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.pages.remote_desktop.live.viewer.is_some() {
            self.rd_detach_viewer(cx);
        }
        let now = Instant::now();
        if let Some(seq) = self
            .pages
            .remote_desktop
            .live
            .resume_paused_host(&host_id, now)
        {
            if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut()
                && !host_name.is_empty()
            {
                viewer.host_name = host_name;
            }
            self.pages.remote_desktop.live.selected_host_id = Some(host_id.clone());
            if let Some(token) = self.send_service(
                "rd",
                0,
                json!({ "action": "pause", "sessionSeq": seq, "paused": false }),
                cx,
            ) {
                self.pages
                    .remote_desktop
                    .live
                    .pause_tokens
                    .push((token, host_id, seq, false));
            }
            let _ = self.send_service(
                "rd",
                0,
                json!({ "action": "requestKeyframe", "sessionSeq": seq }),
                cx,
            );
            self.rd_sync_pause_tick(cx);
            cx.notify();
            return;
        }
        self.rd_open_host(host_id, host_name, quality, bypass_p2p_backoff, cx);
    }

    pub(super) fn rd_open_host(
        &mut self,
        host_id: String,
        host_name: String,
        quality: RdQuality,
        bypass_p2p_backoff: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        // Drop any stale paused session for the same host before opening a fresh one.
        let stale_seq = {
            let rd = &mut self.pages.remote_desktop.live;
            rd.paused_sessions
                .iter()
                .position(|s| s.host_id == host_id)
                .map(|idx| {
                    let mut old = rd.paused_sessions.remove(idx);
                    old.cancel_decode();
                    old.session_seq
                })
                .filter(|&seq| seq > 0)
        };
        if let Some(seq) = stale_seq {
            let _ = self.send_service("rd", 0, json!({ "action": "close", "sessionSeq": seq }), cx);
        }
        // Release any active viewer before opening a new host and close its activity entry.
        if let Some(prev) = self.pages.remote_desktop.live.viewer.as_mut() {
            prev.cancel_decode();
            let act_id = prev.activity_id;
            let prev_host_id = prev.host_id.clone();
            let prev_host_name = prev.host_name.clone();
            let prev_route = prev.route_kind.clone();
            let prev_connected = prev.connected_at;
            self.pages.remote_desktop.live.close_activity_for(
                act_id,
                &prev_host_id,
                &prev_host_name,
                prev_route.as_deref(),
                prev_connected,
                "host_disconnected",
                Instant::now(),
            );
        }
        let payload = json!({
            "action": "open",
            "hostId": host_id,
            "quality": quality.as_wire(),
            "bypassP2pBackoff": bypass_p2p_backoff,
        });
        if let Some(token) = self.send_service("rd", 0, payload, cx) {
            let rd = &mut self.pages.remote_desktop.live;
            rd.selected_host_id = Some(host_id.clone());
            rd.open_token = Some((token, host_id.clone(), host_name.clone(), quality));
            // Reserve session_seq = 0 until the open response confirms the real sessionSeq.
            rd.viewer = Some(RdViewerState::new(0, host_id, host_name, quality));
            self.rd_sync_pause_tick(cx);
            cx.notify();
        }
    }

    /// Detaches the viewer and returns to the Hub. Live sessions enter zero-bandwidth 5-minute
    /// background keep-alive (`video.pause: true`), preserving their last frame as thumbnail;
    /// half-open connections are cancelled cleanly.
    pub(super) fn rd_detach_viewer(&mut self, cx: &mut Context<Self>) {
        let phase = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .map(|v| (v.phase, v.session_seq));
        let Some((phase, seq)) = phase else {
            return;
        };
        if phase == RdPhase::Live && seq > 0 {
            self.rd_release_all(cx);
            let now = Instant::now();
            if let Some((host_id, paused_seq)) =
                self.pages.remote_desktop.live.pause_active_viewer(now)
            {
                self.pages.remote_desktop.live.mode_token = None;
                if let Some(token) = self.send_service(
                    "rd",
                    0,
                    json!({ "action": "pause", "sessionSeq": paused_seq, "paused": true }),
                    cx,
                ) {
                    self.pages
                        .remote_desktop
                        .live
                        .pause_tokens
                        .push((token, host_id, paused_seq, true));
                }
                self.rd_sync_pause_tick(cx);
                cx.notify();
                return;
            }
        }
        if matches!(phase, RdPhase::Connecting | RdPhase::P2p) {
            self.rd_close_viewer(true, cx);
            return;
        }
        self.pages.remote_desktop.live.viewer = None;
        self.pages.remote_desktop.live.open_token = None;
        self.pages.remote_desktop.live.mode_token = None;
        cx.notify();
    }

    pub(super) fn rd_disconnect_paused_host(
        &mut self,
        host_id: &str,
        reason: &str,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let removed = {
            let rd = &mut self.pages.remote_desktop.live;
            rd.paused_sessions
                .iter()
                .position(|s| s.host_id == host_id)
                .map(|idx| rd.paused_sessions.remove(idx))
        };
        let Some(mut session) = removed else {
            return;
        };
        session.cancel_decode();
        let seq = session.session_seq;
        self.pages.remote_desktop.live.close_activity_for(
            session.activity_id,
            &session.host_id,
            &session.host_name,
            session.route_kind.as_deref(),
            session.connected_at,
            reason,
            now,
        );
        if seq > 0 && self.services_ready() {
            let _ = self.send_service("rd", 0, json!({ "action": "close", "sessionSeq": seq }), cx);
        }
        self.rd_sync_pause_tick(cx);
        cx.notify();
    }

    fn rd_sync_pause_tick(&mut self, cx: &mut Context<Self>) {
        if self.pages.remote_desktop.live.paused_sessions.is_empty() {
            self.pages.remote_desktop.live.pause_tick_task = None;
            return;
        }
        if self.pages.remote_desktop.live.pause_tick_task.is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let now = Instant::now();
                        let expired = this.pages.remote_desktop.live.take_expired_paused(now);
                        for seq in expired {
                            if this.services_ready() {
                                let _ = this.send_service(
                                    "rd",
                                    0,
                                    json!({ "action": "close", "sessionSeq": seq }),
                                    cx,
                                );
                            }
                        }
                        let still_paused =
                            !this.pages.remote_desktop.live.paused_sessions.is_empty();
                        if !still_paused {
                            this.pages.remote_desktop.live.pause_tick_task = None;
                        }
                        cx.notify();
                        still_paused
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self.pages.remote_desktop.live.pause_tick_task = Some(task);
    }

    pub(super) fn rd_close_viewer(&mut self, return_to_hub: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let meta = self.pages.remote_desktop.live.viewer.as_ref().map(|v| {
            (
                v.session_seq,
                v.activity_id,
                v.host_id.clone(),
                v.host_name.clone(),
                v.route_kind.clone(),
                v.connected_at,
            )
        });
        let session_seq = meta.as_ref().map(|m| m.0).filter(|&seq| seq > 0);
        if let Some((_, activity_id, host_id, host_name, route_kind, connected_at)) = meta {
            self.pages.remote_desktop.live.close_activity_for(
                activity_id,
                &host_id,
                &host_name,
                route_kind.as_deref(),
                connected_at,
                "host_disconnected",
                now,
            );
        }
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.cancel_decode();
            viewer.frame = None;
            viewer.mode = RdMode::View;
            viewer.mode_switching = false;
            viewer.hud_open = false;
            viewer.pause_expires_at = None;
            if !return_to_hub {
                viewer.phase = RdPhase::Closed;
                viewer.closed_reason = Some("user".to_owned());
            }
        }
        self.pages.remote_desktop.live.open_token = None;
        self.pages.remote_desktop.live.mode_token = None;
        if return_to_hub {
            self.pages.remote_desktop.live.viewer = None;
        }
        if let Some(seq) = session_seq {
            let _ = self.send_service("rd", 0, json!({ "action": "close", "sessionSeq": seq }), cx);
        } else if self.services_ready() {
            let _ = self.send_service("rd", 0, json!({ "action": "close" }), cx);
        }
        cx.notify();
    }

    pub(super) fn rd_toggle_mode(&mut self, cx: &mut Context<Self>) {
        let Some((session_seq, next_mode)) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| v.session_seq > 0 && v.phase == RdPhase::Live && !v.mode_switching)
            .map(|v| {
                (
                    v.session_seq,
                    match v.mode {
                        RdMode::View => RdMode::Control,
                        RdMode::Control => RdMode::View,
                    },
                )
            })
        else {
            return;
        };
        if let Some(token) = self.send_service(
            "rd",
            0,
            json!({
                "action": "setMode",
                "sessionSeq": session_seq,
                "mode": next_mode.as_wire(),
            }),
            cx,
        ) {
            let rd = &mut self.pages.remote_desktop.live;
            rd.mode_token = Some((token, session_seq));
            if let Some(viewer) = rd.viewer.as_mut() {
                if next_mode == RdMode::View {
                    viewer.mode = RdMode::View;
                }
                viewer.mode_switching = true;
            }
            cx.notify();
        }
    }

    pub(super) fn rd_take_over(&mut self, cx: &mut Context<Self>) {
        let Some(session_seq) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| v.session_seq > 0 && v.phase == RdPhase::Live && !v.mode_switching)
            .map(|v| v.session_seq)
        else {
            return;
        };
        if let Some(token) = self.send_service(
            "rd",
            0,
            json!({ "action": "takeOver", "sessionSeq": session_seq }),
            cx,
        ) {
            let rd = &mut self.pages.remote_desktop.live;
            rd.mode_token = Some((token, session_seq));
            if let Some(viewer) = rd.viewer.as_mut() {
                viewer.mode_switching = true;
            }
            cx.notify();
        }
    }

    pub(super) fn rd_set_quality(&mut self, quality: RdQuality, cx: &mut Context<Self>) {
        let Some(session_seq) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| v.session_seq > 0 && v.phase == RdPhase::Live && v.quality != quality)
            .map(|v| v.session_seq)
        else {
            return;
        };
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.quality = quality;
        }
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "setQuality",
                "sessionSeq": session_seq,
                "quality": quality.as_wire(),
            }),
            cx,
        );
        cx.notify();
    }

    pub(super) fn rd_select_display(&mut self, display_index: usize, cx: &mut Context<Self>) {
        let Some(session_seq) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| {
                v.session_seq > 0
                    && v.phase == RdPhase::Live
                    && v.active_display_index != display_index
                    && v.displays.iter().any(|d| d.index == display_index)
            })
            .map(|v| v.session_seq)
        else {
            return;
        };
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.active_display_index = display_index;
        }
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "selectDisplay",
                "sessionSeq": session_seq,
                "displayIndex": display_index,
            }),
            cx,
        );
        cx.notify();
    }

    pub(super) fn rd_release_all(&mut self, cx: &mut Context<Self>) {
        self.pages.remote_desktop.live.clipboard_session = None;
        let Some(session_seq) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| v.session_seq > 0 && v.phase == RdPhase::Live)
            .map(|v| v.session_seq)
        else {
            return;
        };
        let _ = self.send_service(
            "rd",
            0,
            json!({ "action": "releaseAll", "sessionSeq": session_seq }),
            cx,
        );
    }

    fn rd_can_send_input(&self, window: &Window) -> Option<u32> {
        if self.page != Page::RemoteDesktop || !window.is_window_active() {
            return None;
        }
        self.pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .filter(|v| v.session_seq > 0 && v.is_controlling())
            .map(|v| v.session_seq)
    }

    fn rd_focused_clipboard_session(&self, window: &Window) -> Option<u32> {
        let rd = &self.pages.remote_desktop.live;
        if !window.is_visible()
            || self.overlay.is_some()
            || !self.settings.remote_desktop.share_clipboard
            || !rd.viewer.as_ref()?.shares_clipboard
            || !rd.stage_focus.as_ref()?.is_focused(window)
        {
            return None;
        }
        self.rd_can_send_input(window)
    }

    fn rd_paste_own_clipboard(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(seq) = self.rd_focused_clipboard_session(window) else {
            return false;
        };
        self.rd_sync_window_active(window, cx);
        let _ = self.send_service(
            "rd",
            0,
            json!({ "action": "clipboardPaste", "sessionSeq": seq }),
            cx,
        );
        true
    }

    pub(super) fn rd_sync_window_active(&mut self, window: &Window, cx: &mut Context<Self>) {
        let active = window.is_window_active();
        let was_active = self.pages.remote_desktop.live.window_was_active;
        self.pages.remote_desktop.live.window_was_active = active;
        let previous = self.pages.remote_desktop.live.clipboard_session;
        let focused = self.rd_focused_clipboard_session(window);
        if (was_active && !active) || (previous.is_some() && previous != focused) {
            self.rd_release_all(cx);
        }
        if let Some(seq) = focused
            && previous != focused
            && self
                .send_service(
                    "rd",
                    0,
                    json!({ "action": "clipboardFocus", "sessionSeq": seq }),
                    cx,
                )
                .is_some()
        {
            self.pages.remote_desktop.live.clipboard_session = Some(seq);
        }
    }

    pub(super) fn rd_ensure_stage_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (FocusHandle, Entity<RdImeInput>) {
        let handle = if let Some(existing) = self.pages.remote_desktop.live.stage_focus.clone() {
            existing
        } else {
            let created = cx.focus_handle().tab_stop(true);
            let blur_sub = cx.on_blur(&created, window, |this, _, cx| {
                this.rd_release_all(cx);
            });
            // A minimized window need not paint another frame before the host replies.
            cx.observe_window_activation(window, |this, window, cx| {
                if this.page == Page::RemoteDesktop {
                    this.rd_sync_window_active(window, cx);
                }
            })
            .detach();
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                if !visibility.is_visible() && this.page == Page::RemoteDesktop {
                    this.rd_release_all(cx);
                }
            })
            .detach();
            let rd = &mut self.pages.remote_desktop.live;
            rd.stage_focus = Some(created.clone());
            rd.focus_blur_sub = Some(blur_sub);
            created
        };

        let ime = if let Some(existing) = self.pages.remote_desktop.live.ime_input.clone() {
            existing
        } else {
            let weak = cx.weak_entity();
            let focus = handle.clone();
            let entity = cx.new(|_| RdImeInput {
                focus,
                workbench: weak,
                marked: String::new(),
            });
            self.pages.remote_desktop.live.ime_input = Some(entity.clone());
            entity
        };

        (handle, ime)
    }

    pub(super) fn rd_handle_mouse_move(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_seq) = self.rd_can_send_input(window) else {
            return;
        };
        let Some(bounds) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .and_then(|v| v.viewport_bounds.get())
        else {
            return;
        };
        let Some((x, y)) = normalize_pointer(bounds, position) else {
            return;
        };
        let now = Instant::now();
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.last_pointer_norm = Some((x, y));
            if viewer
                .last_move_sent
                .is_some_and(|prev| now.duration_since(prev) < MOUSE_MOVE_INTERVAL)
            {
                return;
            }
            viewer.last_move_sent = Some(now);
        }
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "input",
                "sessionSeq": session_seq,
                "event": { "kind": "mouseMove", "x": x, "y": y },
            }),
            cx,
        );
    }

    pub(super) fn rd_handle_mouse_button(
        &mut self,
        button: MouseButton,
        action: &'static str,
        position: Point<Pixels>,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_seq) = self.rd_can_send_input(window) else {
            return;
        };
        let Some(button_wire) = mouse_button_wire(button) else {
            return;
        };
        let Some(bounds) = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .and_then(|v| v.viewport_bounds.get())
        else {
            return;
        };
        let Some((x, y)) = normalize_pointer(bounds, position) else {
            return;
        };
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.last_pointer_norm = Some((x, y));
            viewer.last_move_sent = Some(Instant::now());
        }
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "input",
                "sessionSeq": session_seq,
                "event": {
                    "kind": "mouseButton",
                    "button": button_wire,
                    "action": action,
                    "x": x,
                    "y": y,
                    "modifiers": modifiers_wire(modifiers),
                },
            }),
            cx,
        );
    }

    pub(super) fn rd_handle_wheel(
        &mut self,
        delta_x: f32,
        delta_y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_seq) = self.rd_can_send_input(window) else {
            return;
        };
        if !delta_x.is_finite() || !delta_y.is_finite() || (delta_x == 0.0 && delta_y == 0.0) {
            return;
        }
        let dx = (-delta_x).clamp(-10_000.0, 10_000.0);
        let dy = (-delta_y).clamp(-10_000.0, 10_000.0);
        let pos = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .and_then(|v| v.last_pointer_norm);
        let event = match pos {
            Some((x, y)) => json!({ "kind": "wheel", "deltaX": dx, "deltaY": dy, "x": x, "y": y }),
            None => json!({ "kind": "wheel", "deltaX": dx, "deltaY": dy }),
        };
        let _ = self.send_service(
            "rd",
            0,
            json!({ "action": "input", "sessionSeq": session_seq, "event": event }),
            cx,
        );
    }

    pub(super) fn rd_handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_seq) = self.rd_can_send_input(window) else {
            return;
        };
        if self
            .pages
            .remote_desktop
            .live
            .ime_input
            .as_ref()
            .is_some_and(|ime| ime.read(cx).has_marked())
        {
            return;
        }
        let mods = event.keystroke.modifiers;
        if mods.control
            && !mods.shift
            && !mods.alt
            && !mods.platform
            && event.keystroke.key.eq_ignore_ascii_case("v")
            && self.rd_paste_own_clipboard(window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let capture = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .is_some_and(|v| v.capture_shortcuts);
        let Some((code, modifiers)) = plan_key_forward(&event.keystroke, capture) else {
            return;
        };
        window.prevent_default();
        cx.stop_propagation();
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "input",
                "sessionSeq": session_seq,
                "event": {
                    "kind": "key",
                    "code": code,
                    "action": "press",
                    "modifiers": modifiers,
                },
            }),
            cx,
        );
    }

    pub(super) fn rd_send_text(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        let Some(session_seq) = self.rd_can_send_input(window) else {
            return;
        };
        if text.is_empty() || text.len() > MAX_TEXT_BYTES {
            return;
        }
        let _ = self.send_service(
            "rd",
            0,
            json!({
                "action": "input",
                "sessionSeq": session_seq,
                "event": { "kind": "text", "text": text },
            }),
            cx,
        );
    }

    fn rd_schedule_frame_decode(&mut self, frame: PendingFrameDecode, cx: &mut Context<Self>) {
        let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() else {
            return;
        };
        if viewer.session_seq != frame.session_seq || viewer.phase != RdPhase::Live {
            return;
        }
        if viewer
            .last_received_frame_seq
            .is_some_and(|prev| frame.seq <= prev)
        {
            return;
        }
        viewer.last_received_frame_seq = Some(frame.seq);
        if viewer.decode_task.is_some() {
            // Single-slot coalescing: keep only the newest JPEG while a decode is running.
            viewer.pending_decode = Some(frame);
            return;
        }
        self.rd_spawn_frame_decode(frame, cx);
    }

    fn rd_spawn_frame_decode(&mut self, frame: PendingFrameDecode, cx: &mut Context<Self>) {
        let started = Instant::now();
        let task = cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let (w, h) = validate_jpeg_bytes(&frame.jpeg_bytes)?;
                    let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, frame.jpeg_bytes));
                    Some(DecodedFrame {
                        seq: frame.seq,
                        image,
                        width: w,
                        height: h,
                        cursor_included: frame.cursor_included,
                    })
                })
                .await;
            let decode_ms = started.elapsed().as_millis().min(60_000) as u32;
            let _ = this.update(cx, |this, cx| {
                let mut next_frame = None;
                let mut ack_seq = None;
                let mut fail_session = false;
                if let Some(viewer) = this.pages.remote_desktop.live.viewer.as_mut()
                    && viewer.session_seq == frame.session_seq
                {
                    viewer.decode_task = None;
                    if viewer.phase == RdPhase::Live {
                        if let Some(img) = decoded {
                            viewer.consecutive_decode_failures = 0;
                            viewer.width = Some(img.width);
                            viewer.height = Some(img.height);
                            ack_seq = Some(img.seq);
                            viewer.frame = Some(img);
                        } else {
                            ack_seq = Some(frame.seq);
                            viewer.consecutive_decode_failures =
                                viewer.consecutive_decode_failures.saturating_add(1);
                            if viewer.frame.is_none()
                                && viewer.consecutive_decode_failures >= MAX_INITIAL_DECODE_FAILURES
                            {
                                viewer.cancel_decode();
                                viewer.phase = RdPhase::Error;
                                viewer.mode = RdMode::View;
                                viewer.mode_switching = false;
                                viewer.hud_open = false;
                                viewer.viewer_error = Some(RdViewerError {
                                    code: "invalid_frame".to_owned(),
                                    official_relay_restricted: false,
                                    p2p_reason: None,
                                    retry_after_ms: None,
                                });
                                fail_session = true;
                            }
                        }
                        if !fail_session {
                            next_frame = viewer.pending_decode.take();
                        }
                    } else {
                        viewer.pending_decode = None;
                    }
                }
                if fail_session {
                    let _ = this.send_service(
                        "rd",
                        0,
                        json!({ "action": "close", "sessionSeq": frame.session_seq }),
                        cx,
                    );
                } else if let Some(seq) = ack_seq {
                    let _ = this.send_service(
                        "rd",
                        0,
                        json!({
                            "action": "ack",
                            "sessionSeq": frame.session_seq,
                            "seq": seq,
                            "decodeMs": decode_ms.max(1),
                        }),
                        cx,
                    );
                }
                if let Some(pending) = next_frame {
                    this.rd_spawn_frame_decode(pending, cx);
                }
                cx.notify();
            });
        });
        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
            viewer.decode_task = Some(task);
        }
    }

    pub(crate) fn receive_rd_binary(
        &mut self,
        value: Value,
        payload: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let Some(meta) = parse_rd_binary_frame_meta(&value) else {
            return;
        };
        let Some(viewer) = self.pages.remote_desktop.live.viewer.as_ref() else {
            return;
        };
        if !viewer.matches_frame(meta.session_seq, &meta.host_id) {
            return;
        }
        if payload.is_empty() || payload.len() > MAX_JPEG_BYTES {
            let _ = self.send_service(
                "rd",
                0,
                json!({ "action": "ack", "sessionSeq": meta.session_seq, "seq": meta.seq }),
                cx,
            );
            return;
        }
        let frame = PendingFrameDecode {
            session_seq: meta.session_seq,
            seq: meta.seq,
            cursor_included: meta.cursor_included,
            jpeg_bytes: payload,
        };
        self.rd_schedule_frame_decode(frame, cx);
    }

    pub(crate) fn receive_rd(
        &mut self,
        _id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            if let Ok(value) = result {
                self.handle_rd_event(value, cx);
            }
            return;
        }

        let t = self.theme;
        if self.pages.remote_desktop.live.list_token == Some(token) {
            self.pages.remote_desktop.live.list_token = None;
            self.pages.remote_desktop.live.loading = false;
            match result {
                Ok(val) => {
                    self.pages.remote_desktop.live.loaded = true;
                    self.pages.remote_desktop.live.list_error = None;
                    if let Some(hosts_val) = val.get("hosts")
                        && let Ok(hosts) = serde_json::from_value::<Vec<RdHost>>(hosts_val.clone())
                    {
                        self.pages.remote_desktop.live.hosts = hosts;
                    }
                    let mut summaries = Vec::new();
                    if let Some(list_val) = val.get("sessions").and_then(Value::as_array) {
                        for item in list_val {
                            if let Ok(summary) =
                                serde_json::from_value::<WireSessionSummary>(item.clone())
                            {
                                summaries.push(summary);
                            }
                        }
                    } else if let Some(sess_val) = val.get("session")
                        && !sess_val.is_null()
                        && let Ok(summary) =
                            serde_json::from_value::<WireSessionSummary>(sess_val.clone())
                    {
                        summaries.push(summary);
                    }
                    let now = Instant::now();
                    for summary in summaries {
                        let idle_remaining = summary.idle_remaining_ms.map(|ms| {
                            let capped = ms.min(IDLE_SUSPEND_DURATION.as_millis() as u64);
                            now + Duration::from_millis(capped)
                        });
                        if let Some(paused) = self
                            .pages
                            .remote_desktop
                            .live
                            .paused_sessions
                            .iter_mut()
                            .find(|s| s.session_seq == summary.session_seq)
                        {
                            let keep_expiry = idle_remaining.or(paused.pause_expires_at);
                            apply_summary(paused, summary);
                            paused.phase = RdPhase::Paused;
                            paused.pause_expires_at = keep_expiry;
                            continue;
                        }
                        if parse_phase(&summary.phase) == RdPhase::Paused {
                            let mut paused = RdViewerState::new(
                                summary.session_seq,
                                summary.host_id.clone(),
                                summary.host_name.clone(),
                                RdQuality::from_wire(&summary.quality),
                            );
                            apply_summary(&mut paused, summary);
                            paused.phase = RdPhase::Paused;
                            paused.connected_at = Some(now);
                            paused.pause_expires_at =
                                Some(idle_remaining.unwrap_or(now + IDLE_SUSPEND_DURATION));
                            self.pages
                                .remote_desktop
                                .live
                                .paused_sessions
                                .retain(|s| s.host_id != paused.host_id);
                            self.pages.remote_desktop.live.paused_sessions.push(paused);
                            continue;
                        }
                        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
                            if viewer.session_seq == summary.session_seq || viewer.session_seq == 0
                            {
                                apply_summary(viewer, summary);
                            }
                        } else {
                            let mut viewer = RdViewerState::new(
                                summary.session_seq,
                                summary.host_id.clone(),
                                summary.host_name.clone(),
                                RdQuality::from_wire(&summary.quality),
                            );
                            apply_summary(&mut viewer, summary);
                            self.pages.remote_desktop.live.viewer = Some(viewer);
                        }
                    }
                    self.rd_sync_pause_tick(cx);
                }
                Err(code) => {
                    self.pages.remote_desktop.live.list_error = Some(code);
                }
            }
            cx.notify();
            return;
        }

        if let Some((open_tok, host_id, host_name, quality)) =
            self.pages.remote_desktop.live.open_token.clone()
            && open_tok == token
        {
            self.pages.remote_desktop.live.open_token = None;
            match result {
                Ok(val) => {
                    if let Some(sess_val) = val.get("session")
                        && let Ok(summary) =
                            serde_json::from_value::<WireSessionSummary>(sess_val.clone())
                    {
                        if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
                            apply_summary(viewer, summary);
                        } else {
                            let mut viewer = RdViewerState::new(
                                summary.session_seq,
                                host_id,
                                host_name,
                                quality,
                            );
                            apply_summary(&mut viewer, summary);
                            self.pages.remote_desktop.live.viewer = Some(viewer);
                        }
                    }
                }
                Err(code) => {
                    if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() {
                        viewer.phase = RdPhase::Error;
                        viewer.viewer_error = Some(RdViewerError {
                            code: if code == "operation_restricted" {
                                "host_offline".to_owned()
                            } else {
                                code
                            },
                            official_relay_restricted: false,
                            p2p_reason: None,
                            retry_after_ms: None,
                        });
                    }
                }
            }
            cx.notify();
            return;
        }

        if let Some((mode_tok, mode_seq)) = self.pages.remote_desktop.live.mode_token
            && mode_tok == token
        {
            self.pages.remote_desktop.live.mode_token = None;
            if let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut()
                && viewer.session_seq == mode_seq
            {
                viewer.mode_switching = false;
                if let Err(code) = result {
                    self.notice(safe_service_error_label(&code, t), cx);
                }
            }
            cx.notify();
            return;
        }

        if let Some(pos) = self
            .pages
            .remote_desktop
            .live
            .pause_tokens
            .iter()
            .position(|(tok, _, _, _)| *tok == token)
        {
            let (_, host_id, seq, paused) = self.pages.remote_desktop.live.pause_tokens.remove(pos);
            if let Err(code) = result {
                if paused {
                    // Backend does not support keep-alive pause or session already closed:
                    // tear down cleanly so we never show a fake paused session card.
                    let now = Instant::now();
                    let removed = {
                        let rd = &mut self.pages.remote_desktop.live;
                        rd.paused_sessions
                            .iter()
                            .position(|s| s.host_id == host_id && s.session_seq == seq)
                            .map(|idx| rd.paused_sessions.remove(idx))
                    };
                    if let Some(mut session) = removed {
                        session.cancel_decode();
                        self.pages.remote_desktop.live.close_activity_for(
                            session.activity_id,
                            &session.host_id,
                            &session.host_name,
                            session.route_kind.as_deref(),
                            session.connected_at,
                            "host_disconnected",
                            now,
                        );
                        if code != "session_closed" && self.services_ready() {
                            let _ = self.send_service(
                                "rd",
                                0,
                                json!({ "action": "close", "sessionSeq": seq }),
                                cx,
                            );
                        }
                    }
                    self.rd_sync_pause_tick(cx);
                } else if code == "session_closed" {
                    // Resumed session expired on host side: cleanly reconnect.
                    let retry = self
                        .pages
                        .remote_desktop
                        .live
                        .viewer
                        .as_ref()
                        .filter(|v| v.session_seq == seq && v.host_id == host_id)
                        .map(|v| (v.host_name.clone(), v.quality));
                    if let Some((host_name, quality)) = retry {
                        self.rd_open_host(host_id, host_name, quality, false, cx);
                    }
                } else {
                    self.notice(safe_service_error_label(&code, t), cx);
                }
            }
            cx.notify();
            return;
        }

        if let Err(code) = result
            && code != "session_closed"
            && code != "operation_restricted"
        {
            self.notice(safe_service_error_label(&code, t), cx);
        }
    }

    fn handle_rd_event(&mut self, value: Value, cx: &mut Context<Self>) {
        let Some(event) = value.get("event").and_then(Value::as_str) else {
            return;
        };
        // A video frame never establishes a session, even on a same-host reconnect.
        if event == "frame" {
            return;
        }
        if event == "hosts" {
            if let Some(hosts_val) = value.get("hosts")
                && let Ok(hosts) = serde_json::from_value::<Vec<RdHost>>(hosts_val.clone())
            {
                let now = Instant::now();
                let rd = &mut self.pages.remote_desktop.live;
                let mut dropped = Vec::new();
                let mut kept = Vec::with_capacity(rd.paused_sessions.len());
                for mut session in std::mem::take(&mut rd.paused_sessions) {
                    if let Some(host) = hosts.iter().find(|h| h.id == session.host_id) {
                        session.host_name = host.name.clone();
                        if host.online {
                            kept.push(session);
                        } else {
                            session.cancel_decode();
                            dropped.push(session);
                        }
                    } else {
                        session.cancel_decode();
                        dropped.push(session);
                    }
                }
                rd.paused_sessions = kept;
                for session in dropped {
                    rd.close_activity_for(
                        session.activity_id,
                        &session.host_id,
                        &session.host_name,
                        session.route_kind.as_deref(),
                        session.connected_at,
                        "host_disconnected",
                        now,
                    );
                }
                rd.hosts = hosts;
                rd.list_error = None;
                self.rd_sync_pause_tick(cx);
                cx.notify();
            }
            return;
        }
        if event == "hostsError" {
            let code = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("request_failed")
                .to_owned();
            self.pages.remote_desktop.live.list_error = Some(code);
            cx.notify();
            return;
        }

        let Some(session_seq) = value
            .get("sessionSeq")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
        else {
            return;
        };

        // Handle background lifecycle events for paused keep-alive sessions (including
        // control revocation, display changes, notices, and closed/error termination).
        if let Some(paused_idx) = self
            .pages
            .remote_desktop
            .live
            .paused_sessions
            .iter()
            .position(|s| s.session_seq == session_seq)
        {
            match event {
                "closed" | "error" => {
                    let reason = value
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("host_disconnected");
                    let mut session = self
                        .pages
                        .remote_desktop
                        .live
                        .paused_sessions
                        .remove(paused_idx);
                    session.cancel_decode();
                    self.pages.remote_desktop.live.close_activity_for(
                        session.activity_id,
                        &session.host_id,
                        &session.host_name,
                        session.route_kind.as_deref(),
                        session.connected_at,
                        reason,
                        Instant::now(),
                    );
                    self.rd_sync_pause_tick(cx);
                    cx.notify();
                }
                "mode" => {
                    if let Some(session) = self
                        .pages
                        .remote_desktop
                        .live
                        .paused_sessions
                        .get_mut(paused_idx)
                    {
                        if let Some(mode_str) = value.get("mode").and_then(Value::as_str) {
                            session.mode = RdMode::from_wire(mode_str);
                        }
                        session.active_controller = value
                            .get("activeController")
                            .and_then(|v| serde_json::from_value::<RdController>(v.clone()).ok());
                        session.mode_switching = false;
                        cx.notify();
                    }
                }
                "displays" => {
                    if let Some(session) = self
                        .pages
                        .remote_desktop
                        .live
                        .paused_sessions
                        .get_mut(paused_idx)
                    {
                        if let Some(displays_val) = value.get("displays")
                            && let Ok(displays) =
                                serde_json::from_value::<Vec<RdDisplay>>(displays_val.clone())
                        {
                            session.displays = displays;
                        }
                        if let Some(idx) = value.get("activeDisplayIndex").and_then(Value::as_u64) {
                            session.active_display_index = idx as usize;
                        }
                        cx.notify();
                    }
                }
                "notice" => {
                    if let Some(session) = self
                        .pages
                        .remote_desktop
                        .live
                        .paused_sessions
                        .get_mut(paused_idx)
                    {
                        session.notice_code = value
                            .get("code")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        cx.notify();
                    }
                }
                _ => {}
            }
            return;
        }

        let Some(viewer) = self.pages.remote_desktop.live.viewer.as_mut() else {
            return;
        };
        // Accept early events arriving between `open` request and `open` response only when
        // hostId matches the pending viewer (session_seq == 0).
        if viewer.session_seq == 0 {
            let matches_host = value
                .get("hostId")
                .and_then(Value::as_str)
                .is_some_and(|hid| hid == viewer.host_id);
            if !matches_host {
                return;
            }
            viewer.session_seq = session_seq;
        } else if viewer.session_seq != session_seq {
            return;
        }

        match event {
            "phase" => {
                if let Some(phase_str) = value.get("phase").and_then(Value::as_str) {
                    viewer.phase = parse_phase(phase_str);
                }
                if let Some(route) = value.get("routeKind").and_then(Value::as_str) {
                    viewer.route_kind = Some(route.to_owned());
                }
                if viewer.phase == RdPhase::Live {
                    let now = Instant::now();
                    viewer.pause_expires_at = None;
                    let started_at = *viewer.connected_at.get_or_insert(now);
                    let mut act_id = viewer.activity_id;
                    let host_id = viewer.host_id.clone();
                    let host_name = viewer.host_name.clone();
                    let route_kind = viewer.route_kind.clone();
                    self.pages.remote_desktop.live.upsert_activity(
                        &mut act_id,
                        &host_id,
                        &host_name,
                        route_kind.as_deref(),
                        started_at,
                        RdActivityStatus::Live,
                        None,
                        now,
                    );
                    if let Some(v) = self.pages.remote_desktop.live.viewer.as_mut() {
                        v.activity_id = act_id;
                    }
                }
                cx.notify();
            }
            "ready" => {
                let now = Instant::now();
                viewer.phase = RdPhase::Live;
                viewer.shares_clipboard =
                    value.get("clipboard").and_then(Value::as_bool) == Some(true);
                viewer.pause_expires_at = None;
                let started_at = *viewer.connected_at.get_or_insert(now);
                if let Some(vid) = value.get("viewerId").and_then(Value::as_str)
                    && !vid.is_empty()
                {
                    viewer.viewer_id = Some(vid.to_owned());
                }
                if let Some(mode_str) = value.get("mode").and_then(Value::as_str) {
                    viewer.mode = RdMode::from_wire(mode_str);
                }
                if let Some(displays_val) = value.get("displays")
                    && let Ok(displays) =
                        serde_json::from_value::<Vec<RdDisplay>>(displays_val.clone())
                {
                    viewer.displays = displays;
                }
                if let Some(idx) = value.get("activeDisplayIndex").and_then(Value::as_u64) {
                    viewer.active_display_index = idx as usize;
                }
                if let Some(w) = value.get("width").and_then(Value::as_u64)
                    && w > 0
                {
                    viewer.width = u32::try_from(w).ok();
                }
                if let Some(h) = value.get("height").and_then(Value::as_u64)
                    && h > 0
                {
                    viewer.height = u32::try_from(h).ok();
                }
                viewer.active_controller = value
                    .get("activeController")
                    .and_then(|v| serde_json::from_value::<RdController>(v.clone()).ok());
                viewer.agent_operator = value
                    .get("agentOperator")
                    .and_then(|v| serde_json::from_value::<RdAgentOperator>(v.clone()).ok());
                viewer.mode_switching = false;
                let mut act_id = viewer.activity_id;
                let host_id = viewer.host_id.clone();
                let host_name = viewer.host_name.clone();
                let route_kind = viewer.route_kind.clone();
                self.pages.remote_desktop.live.upsert_activity(
                    &mut act_id,
                    &host_id,
                    &host_name,
                    route_kind.as_deref(),
                    started_at,
                    RdActivityStatus::Live,
                    None,
                    now,
                );
                if let Some(v) = self.pages.remote_desktop.live.viewer.as_mut() {
                    v.activity_id = act_id;
                }
                cx.notify();
            }
            "displays" => {
                if let Some(displays_val) = value.get("displays")
                    && let Ok(displays) =
                        serde_json::from_value::<Vec<RdDisplay>>(displays_val.clone())
                {
                    viewer.displays = displays;
                }
                if let Some(idx) = value.get("activeDisplayIndex").and_then(Value::as_u64) {
                    viewer.active_display_index = idx as usize;
                }
                cx.notify();
            }
            "mode" => {
                if let Some(mode_str) = value.get("mode").and_then(Value::as_str) {
                    viewer.mode = RdMode::from_wire(mode_str);
                }
                viewer.active_controller = value
                    .get("activeController")
                    .and_then(|v| serde_json::from_value::<RdController>(v.clone()).ok());
                viewer.mode_switching = false;
                cx.notify();
            }
            "cursor" => {
                if let Some(x) = value.get("x").and_then(Value::as_f64) {
                    viewer.cursor.x = (x as f32).clamp(0.0, 1.0);
                }
                if let Some(y) = value.get("y").and_then(Value::as_f64) {
                    viewer.cursor.y = (y as f32).clamp(0.0, 1.0);
                }
                if let Some(vis) = value.get("visible").and_then(Value::as_bool) {
                    viewer.cursor.visible = vis;
                }
                if let Some(shape) = value.get("shape").and_then(Value::as_str) {
                    viewer.cursor.shape = shape.to_owned();
                }
                cx.notify();
            }
            "clipboardNotice" => {
                if viewer
                    .notice_code
                    .as_deref()
                    .is_none_or(|code| code.starts_with("clipboard_"))
                {
                    viewer.notice_code = match value.get("code").and_then(Value::as_str) {
                        Some("long") => Some("clipboard_long".into()),
                        Some("blocked") => Some("clipboard_blocked".into()),
                        Some("private") => Some("clipboard_private".into()),
                        _ => None,
                    };
                    cx.notify();
                }
            }
            "notice" => {
                viewer.notice_code = value
                    .get("code")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                if viewer.notice_code.as_deref() == Some("permission_lost") {
                    viewer.shares_clipboard = false;
                }
                cx.notify();
            }
            "stats" => {
                viewer.stats = RdStats {
                    fps: value.get("fps").and_then(Value::as_u64).unwrap_or(0) as u32,
                    rtt_ms: value
                        .get("rttMs")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    decode_ms: value
                        .get("decodeMs")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    bitrate_kbps: value
                        .get("bitrateKbps")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    width: value.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                    height: value.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                    dropped_frames: value
                        .get("droppedFrames")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    hardware: value
                        .get("hardware")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    encode_ms: value.get("encodeMs").and_then(Value::as_f64),
                    estimated_bandwidth_kbps: value
                        .get("estimatedBandwidthKbps")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    keyframes_last_minute: value
                        .get("keyframesLastMinute")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                };
                cx.notify();
            }
            "error" => {
                viewer.cancel_decode();
                viewer.phase = RdPhase::Error;
                viewer.mode = RdMode::View;
                viewer.mode_switching = false;
                viewer.hud_open = false;
                viewer.pause_expires_at = None;
                viewer.viewer_error = value
                    .get("error")
                    .and_then(|v| serde_json::from_value::<RdViewerError>(v.clone()).ok())
                    .or_else(|| {
                        Some(RdViewerError {
                            code: "connection_failed".to_owned(),
                            official_relay_restricted: false,
                            p2p_reason: None,
                            retry_after_ms: None,
                        })
                    });
                let act_id = viewer.activity_id;
                let host_id = viewer.host_id.clone();
                let host_name = viewer.host_name.clone();
                let route_kind = viewer.route_kind.clone();
                let connected_at = viewer.connected_at;
                self.pages.remote_desktop.live.close_activity_for(
                    act_id,
                    &host_id,
                    &host_name,
                    route_kind.as_deref(),
                    connected_at,
                    "host_disconnected",
                    Instant::now(),
                );
                cx.notify();
            }
            "closed" => {
                viewer.cancel_decode();
                viewer.phase = RdPhase::Closed;
                viewer.mode = RdMode::View;
                viewer.mode_switching = false;
                viewer.hud_open = false;
                viewer.pause_expires_at = None;
                let reason = value
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                viewer.closed_reason = reason.clone();
                let act_id = viewer.activity_id;
                let host_id = viewer.host_id.clone();
                let host_name = viewer.host_name.clone();
                let route_kind = viewer.route_kind.clone();
                let connected_at = viewer.connected_at;
                self.pages.remote_desktop.live.close_activity_for(
                    act_id,
                    &host_id,
                    &host_name,
                    route_kind.as_deref(),
                    connected_at,
                    reason.as_deref().unwrap_or("host_disconnected"),
                    Instant::now(),
                );
                cx.notify();
            }
            _ => {}
        }
    }

    /// Preselects a paired host after navigating to `Page::RemoteDesktop` from host settings.
    /// Remembers the intent while loading, highlights only the matching host (or reports it
    /// offline), and never auto-connects, enables control, or falls back to another host.
    pub(crate) fn select_rd_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        let trimmed = host_id.trim();
        if trimmed.is_empty() || trimmed.len() > 256 || trimmed.chars().any(char::is_control) {
            self.pages.remote_desktop.live.selected_host_id = None;
            cx.notify();
            return;
        }
        let target = trimmed.to_owned();
        // If a viewer is open for a different host, detach (pause if live) and return to the
        // hub so the preselected target is shown without connecting to it automatically.
        let switching_away_from_viewer = self
            .pages
            .remote_desktop
            .live
            .viewer
            .as_ref()
            .is_some_and(|v| v.host_id != target);
        if switching_away_from_viewer {
            self.rd_detach_viewer(cx);
        }
        self.pages.remote_desktop.live.selected_host_id = Some(target);
        if self.services_ready()
            && !self.pages.remote_desktop.live.loaded
            && !self.pages.remote_desktop.live.loading
        {
            self.rd_request_list(false, cx);
        } else {
            cx.notify();
        }
    }

    /// Called by the host transport when the live service pipe disconnects.
    pub(crate) fn disconnect_rd(&mut self) {
        self.pages.remote_desktop.live.reset_all();
    }

    /// Called when navigating away from `Page::RemoteDesktop`; releases held inputs and suspends
    /// a live viewer into 5-minute background keep-alive (`video.pause: true`), or cancels an
    /// in-flight connection cleanly.
    pub(crate) fn leave_rd(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        if self.pages.remote_desktop.live.viewer.is_none() {
            return;
        }
        self.rd_detach_viewer(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn validates_jpeg_bounds_and_rejects_oversized_or_corrupt_payloads() {
        let valid = [
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01, 0x68, 0x02, 0x80, 0x01, 0x01, 0x11,
            0x00, // 640x360
            0xFF, 0xD9,
        ];
        assert_eq!(validate_jpeg_bytes(&valid), Some((640, 360)));

        // Non-JPEG magic rejected.
        assert_eq!(validate_jpeg_bytes(b"\x89PNG\r\n\x1a\n12345678"), None);

        // Oversized dimensions (>8192) rejected.
        let bomb = [
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x27, 0x10, 0x27, 0x10, 0x01, 0x01, 0x11,
            0x00, // 10000x10000
            0xFF, 0xD9,
        ];
        assert_eq!(validate_jpeg_bytes(&bomb), None);

        // Oversized pixel count (>16,777,216 pixels, even when each dim <= 8192) rejected.
        let over_pixels = [
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x0C, 0xD0, 0x14, 0x00, 0x01, 0x01, 0x11,
            0x00, // 5120x3280
            0xFF, 0xD9,
        ];
        assert_eq!(validate_jpeg_bytes(&over_pixels), None);

        // Oversized byte length (>4 MiB) rejected.
        let mut oversized = valid.to_vec();
        oversized.resize(MAX_JPEG_BYTES + 1, 0);
        assert_eq!(validate_jpeg_bytes(&oversized), None);
    }

    #[test]
    fn binary_frame_metadata_enforces_session_host_and_seq_bounds() {
        let ok = parse_rd_binary_frame_meta(&json!({
            "event": "frame",
            "sessionSeq": 2,
            "hostId": "host_mac_1",
            "seq": 42,
            "cursorIncluded": false,
        }));
        assert_eq!(
            ok,
            Some(RdBinaryFrameMeta {
                session_seq: 2,
                host_id: "host_mac_1".to_owned(),
                seq: 42,
                cursor_included: false,
            })
        );

        for invalid in [
            json!({"event": "stats", "sessionSeq": 1, "hostId": "h", "seq": 0}),
            json!({"event": "frame", "sessionSeq": 0, "hostId": "h", "seq": 0}),
            json!({
                "event": "frame",
                "sessionSeq": u64::from(u32::MAX) + 1,
                "hostId": "h",
                "seq": 0,
            }),
            json!({"event": "frame", "sessionSeq": 1, "hostId": "", "seq": 0}),
            json!({"event": "frame", "sessionSeq": 1, "hostId": "bad\nid", "seq": 0}),
            json!({
                "event": "frame",
                "sessionSeq": 1,
                "hostId": "h",
                "seq": u64::from(u32::MAX) + 1,
            }),
        ] {
            assert_eq!(parse_rd_binary_frame_meta(&invalid), None);
        }

        let mut viewer =
            RdViewerState::new(0, "host_a".to_owned(), "A".to_owned(), RdQuality::Auto);
        assert!(!viewer.matches_frame(3, "host_b"));
        assert_eq!(viewer.session_seq, 0);
        assert!(!viewer.matches_frame(3, "host_a"));
        assert_eq!(viewer.session_seq, 0);
        viewer.session_seq = 3;
        assert!(!viewer.matches_frame(4, "host_a"));
        assert!(!viewer.matches_frame(3, "host_b"));
        assert!(viewer.matches_frame(3, "host_a"));
    }

    #[test]
    fn fits_viewport_and_normalizes_pointer_within_unit_bounds() {
        assert_eq!(
            fit_viewport(1000.0, 500.0, 1920, 1080),
            Some((888.8889, 500.0))
        );
        assert_eq!(
            fit_viewport(500.0, 1000.0, 1920, 1080),
            Some((500.0, 281.25))
        );
        assert_eq!(fit_viewport(0.0, 500.0, 1920, 1080), None);

        let bounds = Bounds {
            origin: point(px(100.0), px(50.0)),
            size: size(px(400.0), px(200.0)),
        };
        assert_eq!(
            normalize_pointer(bounds, point(px(300.0), px(150.0))),
            Some((0.5, 0.5))
        );
        assert_eq!(
            normalize_pointer(bounds, point(px(0.0), px(999.0))),
            Some((0.0, 1.0))
        );
    }

    #[test]
    fn key_forwarding_preserves_local_shortcuts_and_routes_plain_text_to_ime() {
        let plain_a = Keystroke {
            modifiers: Modifiers::default(),
            key: "a".to_owned(),
            key_char: Some("a".to_owned()),
        };
        assert_eq!(plan_key_forward(&plain_a, false), None);

        let enter = Keystroke {
            modifiers: Modifiers::default(),
            key: "enter".to_owned(),
            key_char: (!cfg!(windows)).then(|| "\r".to_owned()),
        };
        assert_eq!(
            plan_key_forward(&enter, false),
            Some(("Enter".to_owned(), vec![]))
        );

        let mod_w = Keystroke {
            modifiers: Modifiers {
                control: !cfg!(target_os = "macos"),
                platform: cfg!(target_os = "macos"),
                ..Modifiers::default()
            },
            key: "w".to_owned(),
            key_char: None,
        };
        assert_eq!(plan_key_forward(&mod_w, false), None);
        assert!(plan_key_forward(&mod_w, true).is_some());
    }

    #[test]
    fn select_rd_host_resolves_loading_online_offline_and_never_picks_another_host() {
        let hosts = vec![
            RdHost {
                id: "host_a".to_owned(),
                name: "Studio Mac".to_owned(),
                platform: "darwin".to_owned(),
                online: true,
                state: "online".to_owned(),
                version: "1.8.0".to_owned(),
                via: Some("lan-direct".to_owned()),
                supports_data_lane: true,
                supports_p2p: true,
                on_blocked_rd_relay: false,
            },
            RdHost {
                id: "host_b".to_owned(),
                name: "Office PC".to_owned(),
                platform: "win32".to_owned(),
                online: false,
                state: "offline".to_owned(),
                version: "1.8.0".to_owned(),
                via: None,
                supports_data_lane: false,
                supports_p2p: false,
                on_blocked_rd_relay: false,
            },
        ];

        // While loading, intent is preserved without mis-selecting.
        assert_eq!(
            resolve_selected_host(Some("host_b"), false, &[]),
            Some(SelectedHostResolution::Loading)
        );
        // Once loaded, online target matches only itself.
        assert_eq!(
            resolve_selected_host(Some("host_a"), true, &hosts),
            Some(SelectedHostResolution::KnownOnline(&hosts[0]))
        );
        // Offline target explicitly resolves as KnownOffline.
        assert_eq!(
            resolve_selected_host(Some("host_b"), true, &hosts),
            Some(SelectedHostResolution::KnownOffline(&hosts[1]))
        );
        // Unknown target resolves as Unknown and never falls back to host_a.
        assert_eq!(
            resolve_selected_host(Some("host_missing"), true, &hosts),
            Some(SelectedHostResolution::Unknown)
        );
        assert_eq!(resolve_selected_host(None, true, &hosts), None);
    }

    #[test]
    fn keep_alive_pause_resume_expiry_and_recent_activity_lifecycle() {
        let mut state = LiveRdState::default();
        let t0 = Instant::now();

        let mut viewer = RdViewerState::new(
            7,
            "host_a".to_owned(),
            "Studio Mac".to_owned(),
            RdQuality::Auto,
        );
        viewer.phase = RdPhase::Live;
        viewer.route_kind = Some("lan-direct".to_owned());
        viewer.connected_at = Some(t0);
        viewer.stats.fps = 30;
        viewer.stats.bitrate_kbps = 2_400;
        state.upsert_activity(
            &mut viewer.activity_id,
            &viewer.host_id,
            &viewer.host_name,
            viewer.route_kind.as_deref(),
            t0,
            RdActivityStatus::Live,
            None,
            t0,
        );
        state.viewer = Some(viewer);

        // Detaching a live viewer pauses it into the keep-alive pool with a 5-min expiry.
        let t1 = t0 + Duration::from_secs(20);
        assert_eq!(
            state.pause_active_viewer(t1),
            Some(("host_a".to_owned(), 7))
        );
        assert!(state.viewer.is_none());
        assert_eq!(state.paused_sessions.len(), 1);
        let paused = &state.paused_sessions[0];
        assert_eq!(paused.phase, RdPhase::Paused);
        assert_eq!(paused.stats.fps, 0);
        assert_eq!(paused.stats.bitrate_kbps, 0);
        assert_eq!(
            format_remaining(paused.pause_expires_at, t1 + Duration::from_secs(65)),
            "03:55"
        );
        assert_eq!(state.recent_activity.len(), 1);
        assert_eq!(state.recent_activity[0].status, RdActivityStatus::Paused);

        // Resuming moves the session back to active viewer and restores Live activity.
        let t2 = t1 + Duration::from_secs(70);
        assert_eq!(state.resume_paused_host("host_a", t2), Some(7));
        assert!(state.paused_sessions.is_empty());
        assert_eq!(state.viewer.as_ref().map(|v| v.phase), Some(RdPhase::Live));
        assert_eq!(state.recent_activity[0].status, RdActivityStatus::Live);

        // Pausing again and letting 5 minutes pass expires the session with idle_timeout.
        assert_eq!(
            state.pause_active_viewer(t2),
            Some(("host_a".to_owned(), 7))
        );
        let expired = state.take_expired_paused(t2 + IDLE_SUSPEND_DURATION);
        assert_eq!(expired, vec![7]);
        assert!(state.paused_sessions.is_empty());
        assert_eq!(state.recent_activity[0].status, RdActivityStatus::Closed);
        assert_eq!(
            state.recent_activity[0].close_reason.as_deref(),
            Some("idle_timeout")
        );

        // Formatting helpers match upstream.
        assert_eq!(format_remaining(None, t0), "00:00");
        assert_eq!(
            format_remaining(Some(t0 + Duration::from_secs(600)), t0),
            "05:00"
        );
        assert_eq!(
            format_duration(t0, Some(t0 + Duration::from_secs(42)), t0),
            "42s"
        );
        assert_eq!(
            format_duration(t0, Some(t0 + Duration::from_secs(120)), t0),
            "2m"
        );
        assert_eq!(
            format_duration(t0, Some(t0 + Duration::from_secs(135)), t0),
            "2m 15s"
        );
    }

    #[test]
    fn wire_session_summary_parses_paused_phase_and_idle_remaining_ms() {
        let summary: WireSessionSummary = serde_json::from_value(json!({
            "sessionSeq": 9,
            "hostId": "host_b",
            "hostName": "Office PC",
            "phase": "paused",
            "mode": "control",
            "quality": "crisp",
            "routeKind": "p2p",
            "viewerId": "v_9",
            "displays": [],
            "activeDisplayIndex": 0,
            "width": 1920,
            "height": 1080,
            "activeController": null,
            "agentOperator": null,
            "idleRemainingMs": 120000
        }))
        .unwrap();
        assert_eq!(parse_phase(&summary.phase), RdPhase::Paused);
        assert_eq!(summary.idle_remaining_ms, Some(120_000));
        assert_eq!(RdMode::from_wire(&summary.mode), RdMode::Control);
    }
}
