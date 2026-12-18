//! Live turn-undo state, wire protocol decoding, and host service orchestration
//! for GPUI `--live` mode (`turnundo` service).
//!
//! Real file digests and tool entry IDs stay inside Node (`preview/live-turnundo.ts`).
//! The desktop UI only holds an opaque, expiring, single-use preview handle and
//! re-verifies session identity, message anchor, and readiness before confirming.
use std::collections::HashSet;

use gpui::{Context, FocusHandle, KeyDownEvent, Modifiers, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Session, Workbench,
    host::live::{self, Status as LiveStatus},
    ui::Theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UndoAction {
    Revert,
    Delete,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UndoFileStatus {
    Ready,
    Conflict,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UndoReason {
    ContentMismatch,
    AmbiguousMatch,
    ModifiedAfterTurn,
    FileMissing,
    FileAlreadyExists,
    MissingBeforeSnapshot,
    ReplaceAllUnsupported,
    BinaryOrUnreadable,
    OutsideWorkspace,
    SymlinkNotAllowed,
    DirectoryInWay,
    TooLarge,
    UnsupportedOperation,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UndoCounts {
    #[serde(default)]
    pub(crate) total: usize,
    #[serde(default)]
    pub(crate) revert: usize,
    #[serde(default)]
    pub(crate) delete: usize,
    #[serde(default)]
    pub(crate) restore: usize,
    #[serde(default)]
    pub(crate) conflict: usize,
    #[serde(default)]
    pub(crate) unsupported: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UndoFilePreview {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) root_key: Option<String>,
    #[serde(default)]
    pub(crate) root_name: Option<String>,
    pub(crate) action: UndoAction,
    pub(crate) status: UndoFileStatus,
    #[serde(default)]
    pub(crate) reason: Option<UndoReason>,
    #[serde(default)]
    pub(crate) edit_count: usize,
    #[serde(default)]
    pub(crate) additions: usize,
    #[serde(default)]
    pub(crate) deletions: usize,
    #[serde(default)]
    pub(crate) preview: String,
}

impl UndoFilePreview {
    pub(crate) fn key(&self) -> String {
        match self.root_key.as_deref() {
            Some(root) => format!("{root}\0{}", self.path),
            None => self.path.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UndoConflict {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) root_name: Option<String>,
    pub(crate) reason: UndoReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UndoPreview {
    pub(crate) anchor: String,
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) can_apply: bool,
    #[serde(default)]
    pub(crate) already_undone: bool,
    #[serde(default)]
    pub(crate) incomplete: bool,
    #[serde(default)]
    pub(crate) counts: UndoCounts,
    #[serde(default)]
    pub(crate) files: Vec<UndoFilePreview>,
    #[serde(default)]
    pub(crate) conflicts: Vec<UndoConflict>,
    #[serde(default)]
    pub(crate) roots: Vec<Value>,
}

impl UndoPreview {
    fn sanitize(mut self) -> Self {
        let valid_handle = self.handle.as_deref().is_some_and(is_valid_hex48);
        let all_ready = !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|file| file.status == UndoFileStatus::Ready);
        let verified = self.can_apply
            && !self.already_undone
            && !self.incomplete
            && self.conflicts.is_empty()
            && all_ready
            && valid_handle;
        if !verified {
            self.can_apply = false;
            self.handle = None;
        }
        self
    }

    pub(crate) fn can_confirm(&self) -> bool {
        self.can_apply
            && !self.already_undone
            && !self.incomplete
            && self.conflicts.is_empty()
            && !self.files.is_empty()
            && self.handle.as_deref().is_some_and(is_valid_hex48)
    }

    pub(crate) fn invalidate_handle(&mut self) {
        self.handle = None;
        self.can_apply = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingOp {
    Preview,
    Apply,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TurnUndoPhase {
    Loading,
    Preview(UndoPreview),
    Applying(UndoPreview),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TurnUndoDialogState {
    pub(crate) session_ix: usize,
    pub(crate) session_key: String,
    pub(crate) anchor: String,
    pub(crate) pending_token: Option<u32>,
    pub(crate) pending_op: Option<PendingOp>,
    pub(crate) phase: TurnUndoPhase,
    pub(crate) stale_paths: Vec<String>,
    pub(crate) apply_error: Option<String>,
    pub(crate) expanded: HashSet<String>,
}

impl TurnUndoDialogState {
    #[cfg(test)]
    pub(crate) fn preview(&self) -> Option<&UndoPreview> {
        match &self.phase {
            TurnUndoPhase::Preview(preview) | TurnUndoPhase::Applying(preview) => Some(preview),
            TurnUndoPhase::Loading | TurnUndoPhase::Failed(_) => None,
        }
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.pending_op == Some(PendingOp::Preview)
    }

    pub(crate) fn is_applying(&self) -> bool {
        matches!(self.phase, TurnUndoPhase::Applying(_))
            || self.pending_op == Some(PendingOp::Apply)
    }

    pub(crate) fn can_confirm(&self) -> bool {
        !self.is_loading()
            && !self.is_applying()
            && self.pending_token.is_none()
            && matches!(&self.phase, TurnUndoPhase::Preview(preview) if preview.can_confirm())
    }

    fn take_handle(&mut self) -> Option<String> {
        match &mut self.phase {
            TurnUndoPhase::Preview(preview) | TurnUndoPhase::Applying(preview) => {
                preview.can_apply = false;
                preview.handle.take()
            }
            TurnUndoPhase::Loading | TurnUndoPhase::Failed(_) => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireResponse {
    Preview(UndoPreview),
    #[serde(rename_all = "camelCase")]
    Applied {
        anchor: String,
        #[serde(default)]
        total_count: usize,
    },
    #[serde(rename_all = "camelCase")]
    Stale {
        anchor: String,
        #[serde(default)]
        changed_paths: Vec<String>,
        preview: UndoPreview,
    },
    Conflict {
        anchor: String,
        preview: UndoPreview,
    },
    Discarded,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnUndoViewStage {
    Loading,
    Preview,
    Applying,
    Failed,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnUndoSnapshot {
    session_ix: usize,
    visible: bool,
    stage: TurnUndoViewStage,
    can_confirm: bool,
    has_handle: bool,
    conflict_count: usize,
    stale_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyAction {
    Close,
    Block,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated {
        background_feedback: Option<BackgroundFeedback>,
        discard_handle: Option<String>,
    },
    Applied {
        session_ix: usize,
        total_count: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BackgroundFeedback {
    Stale { session_ix: usize },
    Conflict { session_ix: usize },
    Error { session_ix: usize, code: String },
}

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<TurnUndoDialogState>,
    focus: Option<FocusHandle>,
    previous_focus: Option<FocusHandle>,
    needs_focus: bool,
    restore_focus: bool,
}

fn is_valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_hex64(value: &str) -> bool {
    is_valid_hex(value, 64)
}

fn is_valid_hex48(value: &str) -> bool {
    is_valid_hex(value, 48)
}

fn default_expanded_keys(preview: &UndoPreview) -> HashSet<String> {
    if let Some(first_blocked) = preview
        .files
        .iter()
        .find(|file| file.status != UndoFileStatus::Ready)
    {
        return HashSet::from([first_blocked.key()]);
    }
    if let Some(first_ready) = preview
        .files
        .iter()
        .find(|file| file.status == UndoFileStatus::Ready)
    {
        return HashSet::from([first_ready.key()]);
    }
    HashSet::new()
}

pub(crate) fn session_idle_for_undo(session: &Session) -> bool {
    !session.archived
        && !session.running
        && session.live.current()
        && !session.live.changing()
        && session.live.session_key().is_some()
        && !matches!(
            session.host_info.status,
            Some(LiveStatus::Starting | LiveStatus::Running | LiveStatus::AwaitingPermission)
        )
}

pub(crate) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "session_busy" => t.tr(
            "Wait for the current turn or undo operation to finish, then re-check.",
            "请等待当前回复或撤销操作完成后，再重新核对。",
        ),
        "conflict" => t.tr(
            "The preview expired or the session changed. Re-check before undoing.",
            "预览已过期或会话状态发生变化，请重新核对后再撤销。",
        ),
        "not_found" => t.tr(
            "This turn's recorded file changes could not be found in the current workspace.",
            "当前工作区中找不到该轮可撤销的文件改动记录。",
        ),
        "operation_restricted" => t.tr(
            "Undo is currently unavailable for this session.",
            "当前会话暂不可执行撤销更改。",
        ),
        "disconnected" => t.tr(
            "Local services are disconnected. Reconnect before retrying.",
            "本机服务已断开，请重新连接后再试。",
        ),
        other => live::label(other, t),
    }
}

pub(crate) fn applied_toast(total_count: usize, t: Theme) -> String {
    match (t.zh, total_count) {
        (true, n) => format!("已撤销 {n} 个文件的改动"),
        (false, 1) => "Undid changes in 1 file".to_owned(),
        (false, n) => format!("Undid changes in {n} files"),
    }
}

fn scoped_toast(title: Option<&str>, message: String, t: Theme) -> String {
    match title.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) if t.zh => format!("{name}：{message}"),
        Some(name) => format!("{name}: {message}"),
        None => message,
    }
}

fn classify_dialog_key(event: &KeyDownEvent, applying: bool) -> KeyAction {
    let stroke = &event.keystroke;
    if !event.is_held
        && !crate::keys::is_ime_preedit(stroke)
        && stroke.key == "escape"
        && stroke.modifiers == Modifiers::default()
        && !applying
    {
        return KeyAction::Close;
    }
    KeyAction::Block
}

impl State {
    pub(crate) fn focus_handle(&self) -> Option<&FocusHandle> {
        self.focus.as_ref()
    }

    pub(crate) fn active_dialog_for(
        &self,
        session_ix: usize,
        session_key: &str,
    ) -> Option<&TurnUndoDialogState> {
        self.dialog
            .as_ref()
            .filter(|dialog| dialog.session_ix == session_ix && dialog.session_key == session_key)
    }

    #[cfg(test)]
    fn snapshot(
        &self,
        active_session_ix: usize,
        on_chat: bool,
        active_session_key: Option<&str>,
    ) -> Option<TurnUndoSnapshot> {
        let dialog = self.dialog.as_ref()?;
        let visible = on_chat
            && dialog.session_ix == active_session_ix
            && active_session_key == Some(dialog.session_key.as_str());
        let (stage, has_handle, conflict_count) = match &dialog.phase {
            TurnUndoPhase::Loading => (TurnUndoViewStage::Loading, false, 0),
            TurnUndoPhase::Preview(preview) => (
                TurnUndoViewStage::Preview,
                preview.handle.is_some(),
                preview.conflicts.len(),
            ),
            TurnUndoPhase::Applying(preview) => (
                TurnUndoViewStage::Applying,
                preview.handle.is_some(),
                preview.conflicts.len(),
            ),
            TurnUndoPhase::Failed(_) => (TurnUndoViewStage::Failed, false, 0),
        };
        Some(TurnUndoSnapshot {
            session_ix: dialog.session_ix,
            visible,
            stage,
            can_confirm: visible && dialog.can_confirm(),
            has_handle,
            conflict_count,
            stale_count: dialog.stale_paths.len(),
        })
    }

    /// Closes any preview/loading/failed dialog and returns `(session_ix, handle)` if an
    /// unused preview handle should be discarded on Node. Never drops an in-flight `apply`.
    fn dismiss_unapplied(
        &mut self,
        only_session: Option<usize>,
    ) -> Option<(usize, Option<String>)> {
        let dialog = self.dialog.as_ref()?;
        if dialog.is_applying() {
            return None;
        }
        if only_session.is_some_and(|target| dialog.session_ix != target) {
            return None;
        }
        let mut closed = self.dialog.take()?;
        self.needs_focus = false;
        let handle = closed.take_handle();
        Some((closed.session_ix, handle))
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        bound_session_key: Option<&str>,
        anchor_msg_ix: Option<usize>,
        target_visible: bool,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        if token == 0 {
            return ApplyOutcome::Ignored;
        }
        let Some(dialog) = self.dialog.as_mut() else {
            return ApplyOutcome::Ignored;
        };
        if dialog.session_ix != id || dialog.pending_token != Some(token) {
            return ApplyOutcome::Ignored;
        }
        let op = dialog.pending_op.take();
        dialog.pending_token = None;

        if bound_session_key != Some(dialog.session_key.as_str()) {
            self.dialog = None;
            self.needs_focus = false;
            return ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            };
        }
        if op == Some(PendingOp::Preview) && (anchor_msg_ix.is_none() || !target_visible) {
            let discard_handle = result.ok().and_then(|value| {
                serde_json::from_value::<WireResponse>(value)
                    .ok()
                    .and_then(|resp| match resp {
                        WireResponse::Preview(preview) => preview.sanitize().handle,
                        _ => None,
                    })
            });
            self.dialog = None;
            self.needs_focus = false;
            return ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle,
            };
        }

        match result {
            Ok(value) => match serde_json::from_value::<WireResponse>(value) {
                Ok(WireResponse::Preview(raw))
                    if op == Some(PendingOp::Preview) && raw.anchor == dialog.anchor =>
                {
                    let preview = raw.sanitize();
                    let next_keys: HashSet<String> =
                        preview.files.iter().map(UndoFilePreview::key).collect();
                    dialog.expanded.retain(|key| next_keys.contains(key));
                    if dialog.expanded.is_empty() {
                        dialog.expanded = default_expanded_keys(&preview);
                    }
                    dialog.stale_paths.clear();
                    dialog.apply_error = None;
                    dialog.phase = TurnUndoPhase::Preview(preview);
                    ApplyOutcome::Updated {
                        background_feedback: None,
                        discard_handle: None,
                    }
                }
                Ok(WireResponse::Applied {
                    anchor,
                    total_count,
                }) if op == Some(PendingOp::Apply) && anchor == dialog.anchor => {
                    self.dialog = None;
                    self.needs_focus = false;
                    self.restore_focus = target_visible;
                    ApplyOutcome::Applied {
                        session_ix: id,
                        total_count,
                    }
                }
                Ok(WireResponse::Stale {
                    anchor,
                    changed_paths,
                    preview,
                }) if op == Some(PendingOp::Apply) && anchor == dialog.anchor => {
                    let mut sanitized = preview.sanitize();
                    if !target_visible || anchor_msg_ix.is_none() {
                        let discard_handle = sanitized.handle.take();
                        self.dialog = None;
                        self.needs_focus = false;
                        return ApplyOutcome::Updated {
                            background_feedback: Some(BackgroundFeedback::Stale { session_ix: id }),
                            discard_handle,
                        };
                    }
                    dialog.expanded = default_expanded_keys(&sanitized);
                    dialog.stale_paths = changed_paths;
                    dialog.apply_error = None;
                    dialog.phase = TurnUndoPhase::Preview(sanitized);
                    ApplyOutcome::Updated {
                        background_feedback: None,
                        discard_handle: None,
                    }
                }
                Ok(WireResponse::Conflict { anchor, preview })
                    if op == Some(PendingOp::Apply) && anchor == dialog.anchor =>
                {
                    let mut sanitized = preview.sanitize();
                    sanitized.invalidate_handle();
                    if !target_visible || anchor_msg_ix.is_none() {
                        self.dialog = None;
                        self.needs_focus = false;
                        return ApplyOutcome::Updated {
                            background_feedback: Some(BackgroundFeedback::Conflict {
                                session_ix: id,
                            }),
                            discard_handle: None,
                        };
                    }
                    dialog.expanded = default_expanded_keys(&sanitized);
                    dialog.stale_paths.clear();
                    dialog.apply_error = None;
                    dialog.phase = TurnUndoPhase::Preview(sanitized);
                    ApplyOutcome::Updated {
                        background_feedback: None,
                        discard_handle: None,
                    }
                }
                Ok(WireResponse::Discarded) => ApplyOutcome::Ignored,
                _ => {
                    if op == Some(PendingOp::Apply) && (!target_visible || anchor_msg_ix.is_none())
                    {
                        self.dialog = None;
                        self.needs_focus = false;
                        return ApplyOutcome::Updated {
                            background_feedback: Some(BackgroundFeedback::Error {
                                session_ix: id,
                                code: "request_failed".to_owned(),
                            }),
                            discard_handle: None,
                        };
                    }
                    self.record_failure(op, "request_failed".to_owned());
                    ApplyOutcome::Updated {
                        background_feedback: None,
                        discard_handle: None,
                    }
                }
            },
            Err(code) => {
                let safe = if code.trim().is_empty() {
                    "request_failed".to_owned()
                } else {
                    code
                };
                if op == Some(PendingOp::Apply) && (!target_visible || anchor_msg_ix.is_none()) {
                    self.dialog = None;
                    self.needs_focus = false;
                    return ApplyOutcome::Updated {
                        background_feedback: Some(BackgroundFeedback::Error {
                            session_ix: id,
                            code: safe,
                        }),
                        discard_handle: None,
                    };
                }
                self.record_failure(op, safe);
                ApplyOutcome::Updated {
                    background_feedback: None,
                    discard_handle: None,
                }
            }
        }
    }

    fn record_failure(&mut self, op: Option<PendingOp>, code: String) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        match std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading) {
            TurnUndoPhase::Applying(mut preview) | TurnUndoPhase::Preview(mut preview) => {
                // Any failed apply or re-check invalidates the single-use handle so the
                // user must explicitly re-check before writing.
                if op == Some(PendingOp::Apply) || op == Some(PendingOp::Preview) {
                    preview.invalidate_handle();
                }
                dialog.apply_error = Some(code);
                dialog.phase = TurnUndoPhase::Preview(preview);
            }
            TurnUndoPhase::Loading | TurnUndoPhase::Failed(_) => {
                dialog.apply_error = None;
                dialog.phase = TurnUndoPhase::Failed(code);
            }
        }
    }
}

impl Workbench {
    pub(crate) fn turn_undo_blocking_chat(&self) -> bool {
        if self.live.is_none()
            || self.onboarding.is_some()
            || self.overlay.is_some()
            || self.page != Page::Chat
        {
            return false;
        }
        let Some(session_key) = self
            .sessions
            .get(self.active)
            .and_then(|session| session.live.session_key())
        else {
            return false;
        };
        self.live_turnundo
            .active_dialog_for(self.active, session_key)
            .is_some()
    }

    pub(crate) fn sync_turn_undo_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        let out_of_context = self.live_turnundo.dialog.as_ref().is_some_and(|dialog| {
            self.onboarding.is_some()
                || self.overlay.is_some()
                || self.page != Page::Chat
                || self.active != dialog.session_ix
                || self
                    .sessions
                    .get(dialog.session_ix)
                    .and_then(|session| session.live.session_key())
                    != Some(dialog.session_key.as_str())
        });
        if out_of_context {
            self.dismiss_unapplied_turn_undo(cx);
        }

        if self.turn_undo_blocking_chat() {
            if self.live_turnundo.needs_focus || self.composer.editor_focused(window, cx) {
                if self.live_turnundo.needs_focus && self.live_turnundo.previous_focus.is_none() {
                    self.live_turnundo.previous_focus = window.focused(cx);
                }
                let focus = self
                    .live_turnundo
                    .focus
                    .get_or_insert_with(|| cx.focus_handle())
                    .clone();
                window.focus(&focus, cx);
                self.live_turnundo.needs_focus = false;
            }
        } else if self.live_turnundo.restore_focus {
            self.live_turnundo.restore_focus = false;
            let previous = self.live_turnundo.previous_focus.take();
            if self.overlay.is_none()
                && self.onboarding.is_none()
                && !self.links.showing()
                && self.page == Page::Chat
                && let Some(handle) = previous
            {
                window.focus(&handle, cx);
            }
        }
    }

    pub(crate) fn turn_undo_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.links.showing() || !self.turn_undo_blocking_chat() {
            return false;
        }
        let applying = self
            .live_turnundo
            .dialog
            .as_ref()
            .is_some_and(TurnUndoDialogState::is_applying);
        window.prevent_default();
        cx.stop_propagation();
        if classify_dialog_key(event, applying) == KeyAction::Close {
            self.close_live_turn_undo(cx);
        }
        true
    }

    pub(crate) fn dismiss_unapplied_turn_undo(&mut self, cx: &mut Context<Self>) {
        if let Some((session_ix, handle)) = self.live_turnundo.dismiss_unapplied(None) {
            self.live_turnundo.previous_focus = None;
            self.live_turnundo.restore_focus = false;
            if let Some(handle) = handle {
                self.discard_turn_undo_handle(session_ix, handle, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn dismiss_unapplied_turn_undo_for(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some((session_ix, handle)) = self.live_turnundo.dismiss_unapplied(Some(id)) {
            self.live_turnundo.previous_focus = None;
            self.live_turnundo.restore_focus = false;
            if let Some(handle) = handle {
                self.discard_turn_undo_handle(session_ix, handle, cx);
            }
            cx.notify();
        }
    }

    fn discard_turn_undo_handle(
        &mut self,
        session_ix: usize,
        handle: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_some() && self.services_ready() && is_valid_hex48(&handle) {
            let _ = self.send_service(
                "turnundo",
                session_ix,
                json!({
                    "action": "discard",
                    "handle": handle,
                }),
                cx,
            );
        }
    }

    pub(crate) fn open_live_turn_undo(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.page != Page::Chat || session_ix != self.active {
            return;
        }
        if self
            .live_turnundo
            .dialog
            .as_ref()
            .is_some_and(TurnUndoDialogState::is_applying)
        {
            self.notice(
                self.theme.tr(
                    "An undo operation is still finishing. Wait for it to complete first.",
                    "上一项撤销操作正在完成，请稍候再试。",
                ),
                cx,
            );
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        if !session_idle_for_undo(session) {
            self.notice(
                self.theme.tr(
                    "Wait for the current turn to finish before undoing.",
                    "请等待当前回复完成后再撤销。",
                ),
                cx,
            );
            return;
        }
        let Some(session_key) = session.live.session_key().map(str::to_owned) else {
            return;
        };
        let Some(anchor) = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix))
            .filter(|anchor| is_valid_hex64(anchor))
            .map(str::to_owned)
        else {
            self.notice(
                self.theme.tr(
                    "This turn cannot be verified for undo right now.",
                    "当前无法核验该轮改动，暂不可撤销。",
                ),
                cx,
            );
            return;
        };

        if let Some((prev_session_ix, Some(old_handle))) =
            self.live_turnundo.dismiss_unapplied(None)
        {
            self.discard_turn_undo_handle(prev_session_ix, old_handle, cx);
        }

        self.live_turnundo.needs_focus = true;
        self.live_turnundo.restore_focus = false;

        if !self.services_ready() {
            self.live_turnundo.dialog = Some(TurnUndoDialogState {
                session_ix,
                session_key,
                anchor,
                pending_token: None,
                pending_op: None,
                phase: TurnUndoPhase::Failed("disconnected".to_owned()),
                stale_paths: Vec::new(),
                apply_error: None,
                expanded: HashSet::new(),
            });
            cx.notify();
            return;
        }

        let payload = json!({
            "action": "preview",
            "anchor": anchor,
        });
        let Some(token) = self.send_service("turnundo", session_ix, payload, cx) else {
            self.live_turnundo.dialog = Some(TurnUndoDialogState {
                session_ix,
                session_key,
                anchor,
                pending_token: None,
                pending_op: None,
                phase: TurnUndoPhase::Failed("disconnected".to_owned()),
                stale_paths: Vec::new(),
                apply_error: None,
                expanded: HashSet::new(),
            });
            cx.notify();
            return;
        };

        self.live_turnundo.dialog = Some(TurnUndoDialogState {
            session_ix,
            session_key,
            anchor,
            pending_token: Some(token),
            pending_op: Some(PendingOp::Preview),
            phase: TurnUndoPhase::Loading,
            stale_paths: Vec::new(),
            apply_error: None,
            expanded: HashSet::new(),
        });
        cx.notify();
    }

    pub(crate) fn recheck_live_turn_undo(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.page != Page::Chat {
            return;
        }
        let Some((session_ix, session_key, anchor)) =
            self.live_turnundo.dialog.as_ref().and_then(|dialog| {
                if dialog.pending_token.is_some() || dialog.is_applying() {
                    return None;
                }
                Some((
                    dialog.session_ix,
                    dialog.session_key.clone(),
                    dialog.anchor.clone(),
                ))
            })
        else {
            return;
        };
        if session_ix != self.active {
            self.close_live_turn_undo(cx);
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            self.close_live_turn_undo(cx);
            return;
        };
        if session.live.session_key() != Some(session_key.as_str()) {
            self.close_live_turn_undo(cx);
            return;
        }
        if !session_idle_for_undo(session) {
            self.live_turnundo
                .record_failure(Some(PendingOp::Preview), "session_busy".to_owned());
            cx.notify();
            return;
        }
        if self
            .host
            .as_ref()
            .and_then(|host| host.message_index(session_ix, &anchor))
            .is_none()
        {
            self.live_turnundo
                .record_failure(Some(PendingOp::Preview), "not_found".to_owned());
            cx.notify();
            return;
        }
        if !self.services_ready() {
            self.live_turnundo
                .record_failure(Some(PendingOp::Preview), "disconnected".to_owned());
            cx.notify();
            return;
        }

        let Some(token) = self.send_service(
            "turnundo",
            session_ix,
            json!({
                "action": "preview",
                "anchor": anchor,
            }),
            cx,
        ) else {
            self.live_turnundo
                .record_failure(Some(PendingOp::Preview), "disconnected".to_owned());
            cx.notify();
            return;
        };

        if let Some(dialog) = self.live_turnundo.dialog.as_mut() {
            dialog.pending_token = Some(token);
            dialog.pending_op = Some(PendingOp::Preview);
            dialog.apply_error = None;
            if matches!(dialog.phase, TurnUndoPhase::Failed(_)) {
                dialog.phase = TurnUndoPhase::Loading;
            } else if let TurnUndoPhase::Preview(preview) = &mut dialog.phase {
                preview.invalidate_handle();
            }
        }
        cx.notify();
    }

    pub(crate) fn confirm_live_turn_undo(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.page != Page::Chat {
            return;
        }
        let Some((session_ix, session_key, anchor)) =
            self.live_turnundo.dialog.as_ref().and_then(|dialog| {
                if !dialog.can_confirm() {
                    return None;
                }
                Some((
                    dialog.session_ix,
                    dialog.session_key.clone(),
                    dialog.anchor.clone(),
                ))
            })
        else {
            return;
        };
        if session_ix != self.active {
            self.close_live_turn_undo(cx);
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            self.close_live_turn_undo(cx);
            return;
        };
        if session.live.session_key() != Some(session_key.as_str()) {
            self.close_live_turn_undo(cx);
            return;
        }
        if !session_idle_for_undo(session) {
            self.live_turnundo
                .record_failure(Some(PendingOp::Apply), "session_busy".to_owned());
            cx.notify();
            return;
        }
        if self
            .host
            .as_ref()
            .and_then(|host| host.message_index(session_ix, &anchor))
            .is_none()
        {
            self.live_turnundo
                .record_failure(Some(PendingOp::Apply), "not_found".to_owned());
            cx.notify();
            return;
        }
        if !self.services_ready() {
            self.live_turnundo
                .record_failure(Some(PendingOp::Apply), "disconnected".to_owned());
            cx.notify();
            return;
        }

        // Consume the handle from UI state before sending so concurrent clicks
        // or retries can never replay a single-use handle.
        let Some(handle) = self
            .live_turnundo
            .dialog
            .as_mut()
            .and_then(TurnUndoDialogState::take_handle)
            .filter(|handle| is_valid_hex48(handle))
        else {
            return;
        };

        let Some(token) = self.send_service(
            "turnundo",
            session_ix,
            json!({
                "action": "apply",
                "anchor": anchor,
                "handle": handle,
                "confirmed": true,
            }),
            cx,
        ) else {
            self.live_turnundo
                .record_failure(Some(PendingOp::Apply), "disconnected".to_owned());
            cx.notify();
            return;
        };

        if let Some(dialog) = self.live_turnundo.dialog.as_mut() {
            dialog.pending_token = Some(token);
            dialog.pending_op = Some(PendingOp::Apply);
            dialog.apply_error = None;
            if let TurnUndoPhase::Preview(preview) =
                std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading)
            {
                dialog.phase = TurnUndoPhase::Applying(preview);
            }
        }
        cx.notify();
    }

    pub(crate) fn close_live_turn_undo(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_turnundo.dialog.as_ref() else {
            return;
        };
        if dialog.is_applying() {
            return;
        }
        let was_visible = dialog.session_ix == self.active && self.page == Page::Chat;
        let Some(mut closed) = self.live_turnundo.dialog.take() else {
            return;
        };
        self.live_turnundo.needs_focus = false;
        self.live_turnundo.restore_focus = was_visible;
        if let Some(handle) = closed.take_handle() {
            self.discard_turn_undo_handle(closed.session_ix, handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_live_turn_undo_file(&mut self, file_key: String, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_turnundo.dialog.as_mut() else {
            return;
        };
        if dialog.session_ix != self.active {
            return;
        }
        if !dialog.expanded.remove(&file_key) {
            dialog.expanded.insert(file_key);
        }
        cx.notify();
    }

    pub(crate) fn receive_turnundo(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id >= self.sessions.len() {
            return;
        }
        let bound_session_key = self
            .sessions
            .get(id)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned);
        let target_visible = self.page == Page::Chat && self.active == id && self.overlay.is_none();
        let anchor_msg_ix = self
            .live_turnundo
            .dialog
            .as_ref()
            .filter(|dialog| dialog.session_ix == id)
            .and_then(|dialog| {
                self.host
                    .as_ref()
                    .and_then(|host| host.message_index(id, &dialog.anchor))
            });
        match self.live_turnundo.apply_response(
            id,
            token,
            bound_session_key.as_deref(),
            anchor_msg_ix,
            target_visible,
            result,
        ) {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated {
                background_feedback,
                discard_handle,
            } => {
                if let Some(handle) = discard_handle {
                    self.discard_turn_undo_handle(id, handle, cx);
                }
                if let Some(feedback) = background_feedback {
                    let t = self.theme;
                    let target_title = |session_ix: usize| {
                        self.sessions
                            .get(session_ix)
                            .map(|session| session.title.as_str())
                    };
                    let message = match feedback {
                        BackgroundFeedback::Stale { session_ix } => scoped_toast(
                            target_title(session_ix),
                            t.tr(
                                "Undo stopped — files changed after preview. Nothing was written.",
                                "预览后文件有变化，未写入任何文件。",
                            )
                            .to_owned(),
                            t,
                        ),
                        BackgroundFeedback::Conflict { session_ix } => scoped_toast(
                            target_title(session_ix),
                            t.tr(
                                "Could not undo — conflicting file changes. Nothing was written.",
                                "存在文件冲突，未写入任何文件。",
                            )
                            .to_owned(),
                            t,
                        ),
                        BackgroundFeedback::Error { session_ix, code } => scoped_toast(
                            target_title(session_ix),
                            error_label(&code, t).to_owned(),
                            t,
                        ),
                    };
                    self.notice(message, cx);
                }
                cx.notify();
            }
            ApplyOutcome::Applied {
                session_ix,
                total_count,
            } => {
                let t = self.theme;
                let base = applied_toast(total_count, t);
                let message = if self.page == Page::Chat && self.active == session_ix {
                    base
                } else {
                    let title = self
                        .sessions
                        .get(session_ix)
                        .map(|session| session.title.as_str());
                    scoped_toast(title, base, t)
                };
                self.notice(message, cx);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn hex48(ch: char) -> String {
        std::iter::repeat_n(ch, 48).collect()
    }

    fn ready_preview_json(anchor: &str, handle: &str) -> Value {
        json!({
            "kind": "preview",
            "anchor": anchor,
            "handle": handle,
            "canApply": true,
            "alreadyUndone": false,
            "incomplete": false,
            "counts": {
                "total": 2,
                "revert": 1,
                "delete": 1,
                "restore": 0,
                "conflict": 0,
                "unsupported": 0
            },
            "files": [
                {
                    "path": "src/app.ts",
                    "action": "revert",
                    "status": "ready",
                    "editCount": 1,
                    "additions": 1,
                    "deletions": 1,
                    "preview": "@@ -1,1 +1,1 @@\n- new\n+ old"
                },
                {
                    "path": "src/new.ts",
                    "action": "delete",
                    "status": "ready",
                    "editCount": 1,
                    "additions": 0,
                    "deletions": 2,
                    "preview": "@@ -1,2 +0,0 @@\n- a\n- b"
                }
            ],
            "conflicts": [],
            "roots": []
        })
    }

    fn loading_state(session_ix: usize, session_key: &str, anchor: &str, token: u32) -> State {
        State {
            dialog: Some(TurnUndoDialogState {
                session_ix,
                session_key: session_key.to_owned(),
                anchor: anchor.to_owned(),
                pending_token: Some(token),
                pending_op: Some(PendingOp::Preview),
                phase: TurnUndoPhase::Loading,
                stale_paths: Vec::new(),
                apply_error: None,
                expanded: HashSet::new(),
            }),
            ..Default::default()
        }
    }

    fn key_event(spec: &'static str, is_held: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke::parse(spec).expect("valid keystroke"),
            is_held,
            prefer_character_input: false,
        }
    }

    #[test]
    fn preview_response_validates_token_row_session_and_anchor() {
        let anchor = hex64('a');
        let handle = hex48('b');
        let mut state = loading_state(0, "sess-1", &anchor, 11);

        // Wrong token and wrong row must be ignored without altering state.
        assert_eq!(
            state.apply_response(
                0,
                12,
                Some("sess-1"),
                Some(4),
                true,
                Ok(ready_preview_json(&anchor, &handle))
            ),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.apply_response(
                1,
                11,
                Some("sess-1"),
                Some(4),
                true,
                Ok(ready_preview_json(&anchor, &handle))
            ),
            ApplyOutcome::Ignored
        );
        assert!(matches!(
            state.dialog.as_ref().unwrap().phase,
            TurnUndoPhase::Loading
        ));

        // Matching row/token/session/anchor populates preview and defaults expanded row.
        assert_eq!(
            state.apply_response(
                0,
                11,
                Some("sess-1"),
                Some(6),
                true,
                Ok(ready_preview_json(&anchor, &handle))
            ),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            }
        );
        let dialog = state.dialog.as_ref().unwrap();
        assert!(dialog.can_confirm());
        assert!(dialog.expanded.contains("src/app.ts"));
        assert_eq!(
            state.snapshot(0, true, Some("sess-1")),
            Some(TurnUndoSnapshot {
                session_ix: 0,
                visible: true,
                stage: TurnUndoViewStage::Preview,
                can_confirm: true,
                has_handle: true,
                conflict_count: 0,
                stale_count: 0,
            })
        );
        // Switching away to another row or page immediately hides reachability.
        let other_row = state.snapshot(1, true, Some("sess-2")).unwrap();
        assert!(!other_row.visible);
        assert!(!other_row.can_confirm);
        let other_page = state.snapshot(0, false, Some("sess-1")).unwrap();
        assert!(!other_page.visible);
        assert!(!other_page.can_confirm);
    }

    #[test]
    fn incomplete_or_conflicting_preview_forbids_confirm() {
        let anchor = hex64('c');
        let handle = hex48('d');
        let mut state = loading_state(0, "sess-1", &anchor, 21);

        let mut bad = ready_preview_json(&anchor, &handle);
        bad["incomplete"] = json!(true);
        assert_eq!(
            state.apply_response(0, 21, Some("sess-1"), Some(4), true, Ok(bad)),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            }
        );
        let dialog = state.dialog.as_ref().unwrap();
        assert!(!dialog.can_confirm());
        assert_eq!(dialog.preview().unwrap().handle, None);
    }

    #[test]
    fn stale_conflict_and_applied_transitions_enforce_single_use_and_recheck() {
        let anchor = hex64('e');
        let handle1 = hex48('1');
        let handle2 = hex48('2');
        let mut state = loading_state(0, "sess-1", &anchor, 30);

        state.apply_response(
            0,
            30,
            Some("sess-1"),
            Some(4),
            true,
            Ok(ready_preview_json(&anchor, &handle1)),
        );

        // Simulate consuming the handle to start apply.
        let dialog = state.dialog.as_mut().unwrap();
        assert_eq!(dialog.take_handle().as_deref(), Some(handle1.as_str()));
        assert!(!dialog.can_confirm());
        if let TurnUndoPhase::Preview(preview) =
            std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading)
        {
            dialog.phase = TurnUndoPhase::Applying(preview);
        }
        dialog.pending_token = Some(31);
        dialog.pending_op = Some(PendingOp::Apply);

        // Stale response keeps dialog open with changed paths and fresh handle.
        let stale_payload = json!({
            "kind": "stale",
            "anchor": anchor,
            "changedPaths": ["src/app.ts"],
            "preview": ready_preview_json(&anchor, &handle2),
        });
        assert_eq!(
            state.apply_response(0, 31, Some("sess-1"), Some(4), true, Ok(stale_payload)),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            }
        );
        let dialog = state.dialog.as_mut().unwrap();
        assert_eq!(dialog.stale_paths, vec!["src/app.ts".to_owned()]);
        assert!(dialog.can_confirm());
        assert_eq!(dialog.take_handle().as_deref(), Some(handle2.as_str()));

        // Apply error invalidates handle and records error.
        if let TurnUndoPhase::Preview(preview) =
            std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading)
        {
            dialog.phase = TurnUndoPhase::Applying(preview);
        }
        dialog.pending_token = Some(32);
        dialog.pending_op = Some(PendingOp::Apply);
        assert_eq!(
            state.apply_response(
                0,
                32,
                Some("sess-1"),
                Some(4),
                true,
                Err("session_busy".into())
            ),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            }
        );
        let dialog = state.dialog.as_mut().unwrap();
        assert_eq!(dialog.apply_error.as_deref(), Some("session_busy"));
        assert!(!dialog.can_confirm());

        // Applied response clears dialog and reports total count.
        dialog.pending_token = Some(33);
        dialog.pending_op = Some(PendingOp::Apply);
        assert_eq!(
            state.apply_response(
                0,
                33,
                Some("sess-1"),
                Some(4),
                true,
                Ok(json!({
                    "kind": "applied",
                    "anchor": anchor,
                    "totalCount": 2
                }))
            ),
            ApplyOutcome::Applied {
                session_ix: 0,
                total_count: 2,
            }
        );
        assert!(state.dialog.is_none());
        assert!(state.restore_focus);
    }

    #[test]
    fn switching_session_or_page_dismisses_unapplied_preview_and_releases_handle() {
        let anchor = hex64('f');
        let handle = hex48('3');
        let mut state = loading_state(0, "sess-1", &anchor, 40);
        assert_eq!(
            state.apply_response(
                0,
                40,
                Some("sess-1"),
                Some(4),
                true,
                Ok(ready_preview_json(&anchor, &handle))
            ),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: None,
            }
        );
        // Dismissing an unapplied preview closes the dialog and returns the handle to discard.
        assert_eq!(state.dismiss_unapplied(Some(1)), None);
        assert_eq!(
            state.dismiss_unapplied(None),
            Some((0, Some(handle.clone())))
        );
        assert!(state.dialog.is_none());

        // Late preview arriving after switching away clears dialog and returns handle to discard.
        let mut state = loading_state(0, "sess-1", &anchor, 41);
        assert_eq!(
            state.apply_response(
                0,
                41,
                Some("sess-1"),
                None,
                false,
                Ok(ready_preview_json(&anchor, &handle))
            ),
            ApplyOutcome::Updated {
                background_feedback: None,
                discard_handle: Some(handle),
            }
        );
        assert!(state.dialog.is_none());
    }

    #[test]
    fn in_flight_apply_survives_navigation_and_preserves_target_feedback() {
        let anchor = hex64('9');
        let handle1 = hex48('7');
        let handle2 = hex48('8');
        let mut state = loading_state(0, "sess-1", &anchor, 50);
        state.apply_response(
            0,
            50,
            Some("sess-1"),
            Some(4),
            true,
            Ok(ready_preview_json(&anchor, &handle1)),
        );
        let dialog = state.dialog.as_mut().unwrap();
        let _ = dialog.take_handle();
        if let TurnUndoPhase::Preview(preview) =
            std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading)
        {
            dialog.phase = TurnUndoPhase::Applying(preview);
        }
        dialog.pending_token = Some(51);
        dialog.pending_op = Some(PendingOp::Apply);

        // Switching page/session must NOT drop an in-flight apply.
        assert_eq!(state.dismiss_unapplied(None), None);
        let away = state.snapshot(1, true, Some("sess-2")).unwrap();
        assert_eq!(away.session_ix, 0);
        assert!(!away.visible);
        assert_eq!(away.stage, TurnUndoViewStage::Applying);
        assert!(!away.can_confirm);

        // Stale response while user is on another row surfaces background feedback
        // and discards the newly minted handle instead of keeping a hidden dialog alive.
        assert_eq!(
            state.apply_response(
                0,
                51,
                Some("sess-1"),
                None,
                false,
                Ok(json!({
                    "kind": "stale",
                    "anchor": anchor,
                    "changedPaths": ["src/app.ts"],
                    "preview": ready_preview_json(&anchor, &handle2),
                }))
            ),
            ApplyOutcome::Updated {
                background_feedback: Some(BackgroundFeedback::Stale { session_ix: 0 }),
                discard_handle: Some(handle2),
            }
        );
        assert!(state.dialog.is_none());

        // Applied response while user is away still delivers target session feedback.
        let mut state = loading_state(0, "sess-1", &anchor, 52);
        state.apply_response(
            0,
            52,
            Some("sess-1"),
            Some(4),
            true,
            Ok(ready_preview_json(&anchor, &handle1)),
        );
        let dialog = state.dialog.as_mut().unwrap();
        let _ = dialog.take_handle();
        if let TurnUndoPhase::Preview(preview) =
            std::mem::replace(&mut dialog.phase, TurnUndoPhase::Loading)
        {
            dialog.phase = TurnUndoPhase::Applying(preview);
        }
        dialog.pending_token = Some(53);
        dialog.pending_op = Some(PendingOp::Apply);
        assert_eq!(
            state.apply_response(
                0,
                53,
                Some("sess-1"),
                None,
                false,
                Ok(json!({
                    "kind": "applied",
                    "anchor": anchor,
                    "totalCount": 1
                }))
            ),
            ApplyOutcome::Applied {
                session_ix: 0,
                total_count: 1,
            }
        );
        assert!(state.dialog.is_none());
        assert!(!state.restore_focus);
    }

    #[test]
    fn dialog_key_guard_blocks_enter_and_closes_on_escape_only_when_idle() {
        assert_eq!(
            classify_dialog_key(&key_event("escape", false), false),
            KeyAction::Close
        );
        assert_eq!(
            classify_dialog_key(&key_event("escape", false), true),
            KeyAction::Block
        );
        assert_eq!(
            classify_dialog_key(&key_event("escape", true), false),
            KeyAction::Block
        );
        for spec in ["enter", "ctrl-enter", "space", "tab", "ctrl-w"] {
            assert_eq!(
                classify_dialog_key(&key_event(spec, false), false),
                KeyAction::Block,
                "key {spec} must never penetrate or auto-confirm"
            );
        }
    }

    #[test]
    fn unknown_undo_reason_deserializes_without_failing() {
        let parsed: UndoConflict = serde_json::from_value(json!({
            "path": "src/file.rs",
            "reason": "future_reason_variant"
        }))
        .expect("future reason");
        assert_eq!(parsed.reason, UndoReason::Unknown);
    }
}
