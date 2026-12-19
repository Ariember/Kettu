//! Live review cards state, host service responses, and interaction handlers
//! for GPUI `--live` mode (`review` service).
use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

mod genui;
mod genui_chart;
mod genui_table;
mod html;
mod html_window;
mod view;
pub(crate) use genui::GenUiCard;
use genui::{
    GenUiDraft, GenUiValue, collect_answer_summary, collect_preview_state_map, collect_state_map,
    is_scope_active, is_submit_action_disabled,
};
pub(crate) use view::{RenderOpts, render_card};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewKind {
    Genui,
    Decision,
    SettingsChange,
    Memory,
    RoutineChange,
    BotChange,
    ProjectMcp,
    McpChange,
    ExtensionChange,
    Artifact,
    ControlAsk,
    SurfaceAccess,
    DeviceAccess,
    ComputerApp,
    ComputerSetup,
    BrowserOrigin,
    FileAccess,
    ProblemReport,
    ProjectHooks,
    BotTargetAccess,
    BotSshAccess,
    SshAccess,
    SshExec,
    SshAlert,
    MarketPublish,
    BotChannelReply,
    BotDelivery,
    BotWorkRequest,
    Git,
    Takeover,
    TaskDelivery,
    BotHandoff,
    BotDispatch,
    BotEvent,
    RemoteDelegation,
    PluginDenial,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewStatus {
    Pending,
    Applied,
    Undone,
    Declined,
    Expired,
    Ended,
    Failed,
    Info,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewRisk {
    Info,
    Caution,
    High,
    #[serde(other)]
    Unknown,
}

fn default_risk() -> ReviewRisk {
    ReviewRisk::Info
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewDecision {
    Pick,
    Revise,
    None,
    Change,
    Keep,
    Remember,
    Skip,
    Confirm,
    Decline,
    Stop,
    Use,
    All,
    Undo,
    Open,
    Save,
    Submit,
    Dismiss,
}

impl ReviewDecision {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Revise => "revise",
            Self::None => "none",
            Self::Change => "change",
            Self::Keep => "keep",
            Self::Remember => "remember",
            Self::Skip => "skip",
            Self::Confirm => "confirm",
            Self::Decline => "decline",
            Self::Stop => "stop",
            Self::Use => "use",
            Self::All => "all",
            Self::Undo => "undo",
            Self::Open => "open",
            Self::Save => "save",
            Self::Submit => "submit",
            Self::Dismiss => "dismiss",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewActionStyle {
    Primary,
    Secondary,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewUnsupported {
    UnsupportedKind,
    IncompleteScope,
    LegacyClosed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewAction {
    pub id: ReviewDecision,
    pub style: ReviewActionStyle,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewRow {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub mono: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewOption {
    pub id: String,
    pub letter: String,
    pub label: String,
    pub summary: String,
    #[serde(default)]
    pub then: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub preview_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Review {
    pub kind: ReviewKind,
    pub status: ReviewStatus,
    pub digest: String,
    #[serde(default = "default_risk")]
    pub risk: ReviewRisk,
    #[serde(default)]
    pub op: Option<String>,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub rows: Vec<ReviewRow>,
    #[serde(default)]
    pub options: Vec<ReviewOption>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub actions: Vec<ReviewAction>,
    #[serde(default)]
    pub unsupported: Option<ReviewUnsupported>,
    #[serde(default)]
    pub genui: Option<GenUiCard>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CardError {
    pub digest: String,
    pub code: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ArmedConfirm {
    pub digest: String,
    pub decision: ReviewDecision,
    pub option_id: Option<String>,
    pub genui_answers: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AwaitingSync {
    pub digest: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SelectedOption {
    digest: String,
    option_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteMode {
    Optional,
    Revise,
}

pub(super) struct NoteDraft {
    pub digest: String,
    pub mode: NoteMode,
    pub input: Entity<InputState>,
    pub missing_note: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewDecisionRequest {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub anchor: String,
    pub digest: String,
    pub decision: ReviewDecision,
    pub confirmed: bool,
    pub option_id: Option<String>,
    pub note: Option<String>,
    pub action_id: Option<String>,
    pub state: Option<serde_json::Map<String, Value>>,
}

pub(crate) struct GenUiTextEdit {
    pub session_ix: usize,
    pub anchor: String,
    pub digest: String,
    pub key: String,
    pub initial: String,
    pub placeholder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    fallback_retry: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GenUiPreviewOverlay {
    digest: String,
    genui: GenUiCard,
}

#[derive(Debug, PartialEq, Eq)]
enum PreviewOutcome {
    Handled,
    RetryBase { anchor: String, digest: String },
}

#[derive(Default)]
pub(super) struct GenUiTableUiState {
    pub active_filter: Option<usize>,
    pub sort_key: Option<String>,
    pub sort_desc: bool,
    pub sort_initialized: bool,
    pub search_input: Option<Entity<InputState>>,
    pub _search_sub: Option<Subscription>,
}

#[derive(Default)]
pub(crate) struct State {
    remote_workspace: bool,
    in_flight: HashMap<u32, InFlight>,
    preview_in_flight: HashMap<u32, PreviewInFlight>,
    latest_preview_token: HashMap<(usize, String), u32>,
    armed: HashMap<(usize, String), ArmedConfirm>,
    errors: HashMap<(usize, String), CardError>,
    awaiting_sync: HashMap<(usize, String), AwaitingSync>,
    selected_options: HashMap<(usize, String), SelectedOption>,
    note_inputs: HashMap<(usize, String), NoteDraft>,
    genui_drafts: HashMap<(usize, String), GenUiDraft>,
    genui_previews: HashMap<(usize, String), GenUiPreviewOverlay>,
    active_tabs: HashMap<(usize, String, String), String>,
    table_views: HashMap<(usize, String, String), GenUiTableUiState>,
    chart_local_selected: HashMap<(usize, String, String), String>,
    expanded_previews: HashSet<(usize, String)>,
    collapsed_options: HashSet<(usize, String)>,
    html: html::HtmlState,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewResponse {
    ok: bool,
    anchor: String,
    decision: ReviewDecision,
    digest: String,
    #[serde(default)]
    open_artifact_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenUiPreviewResponse {
    ok: bool,
    #[serde(default)]
    preview: bool,
    anchor: String,
    digest: String,
    genui: GenUiCard,
}

fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl State {
    pub(crate) fn set_remote_workspace(&mut self, remote: bool) {
        self.remote_workspace = remote;
        if remote {
            self.html.clear_all();
        }
    }

    fn is_remote_workspace(&self) -> bool {
        self.remote_workspace
    }

    fn html_view_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<html::HtmlCardView<'_>> {
        self.html.view_for(row_id, anchor, digest)
    }

    fn has_other_active_html_op(&self, row_id: usize, anchor: Option<&str>, digest: &str) -> bool {
        self.html
            .has_other_active_blocking_op(row_id, anchor, digest)
    }

    fn apply_answer_html_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Option<ReviewDecision> {
        let (target, decision) = self.html.take_answering(token)?;
        if target.row_id != id {
            return None;
        }
        let key = (id, target.anchor.clone());
        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<html::AnswerHtmlResponse>(value) else {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: target.digest,
                            code: "request_failed".into(),
                            decision,
                        },
                    );
                    return None;
                };
                if !resp.ok
                    || resp.anchor != target.anchor
                    || resp.digest != target.digest
                    || resp.decision != decision
                {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: target.digest,
                            code: "conflict".into(),
                            decision,
                        },
                    );
                    return None;
                }
                self.errors.remove(&key);
                if decision != ReviewDecision::Save {
                    self.awaiting_sync.insert(
                        key,
                        AwaitingSync {
                            digest: target.digest,
                            decision,
                        },
                    );
                }
                Some(decision)
            }
            Err(code) => {
                self.awaiting_sync.remove(&key);
                self.errors.insert(
                    key,
                    CardError {
                        digest: target.digest,
                        code,
                        decision,
                    },
                );
                None
            }
        }
    }

    pub(super) fn is_in_flight(&self, row_id: usize, anchor: &str, digest: &str) -> bool {
        self.in_flight
            .values()
            .any(|item| item.row_id == row_id && item.anchor == anchor && item.digest == digest)
    }

    pub(super) fn armed_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&ArmedConfirm> {
        self.armed
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn error_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&CardError> {
        self.errors
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn awaiting_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<ReviewDecision> {
        self.awaiting_sync
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.decision)
    }

    pub(super) fn selected_option_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&str> {
        self.selected_options
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.option_id.as_str())
    }

    pub(super) fn note_for(&self, row_id: usize, anchor: &str, digest: &str) -> Option<&NoteDraft> {
        self.note_inputs
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn genui_draft_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&GenUiDraft> {
        self.genui_drafts
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn genui_preview_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&GenUiCard> {
        self.genui_previews
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| &item.genui)
    }

    pub(super) fn genui_active_tab_for(
        &self,
        row_id: usize,
        anchor: &str,
        group_id: &str,
    ) -> Option<&str> {
        self.active_tabs
            .get(&(row_id, anchor.to_owned(), group_id.to_owned()))
            .map(String::as_str)
    }

    fn is_preview_token(&self, token: u32) -> bool {
        token != 0 && self.preview_in_flight.contains_key(&token)
    }

    fn apply_preview_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> PreviewOutcome {
        let Some(pending) = self.preview_in_flight.remove(&token) else {
            return PreviewOutcome::Handled;
        };
        if pending.row_id != id {
            return PreviewOutcome::Handled;
        }
        let key = (id, pending.anchor.clone());
        if self.latest_preview_token.get(&key).copied() != Some(token) {
            return PreviewOutcome::Handled;
        }
        self.latest_preview_token.remove(&key);

        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<GenUiPreviewResponse>(value) else {
                    return PreviewOutcome::Handled;
                };
                if !resp.ok
                    || !resp.preview
                    || resp.anchor != pending.anchor
                    || resp.digest != pending.digest
                {
                    return PreviewOutcome::Handled;
                }
                self.errors.remove(&key);
                self.genui_previews.insert(
                    key,
                    GenUiPreviewOverlay {
                        digest: pending.digest,
                        genui: resp.genui,
                    },
                );
                PreviewOutcome::Handled
            }
            Err(code) => {
                if code == "unexpected_field" && !pending.fallback_retry {
                    return PreviewOutcome::RetryBase {
                        anchor: pending.anchor,
                        digest: pending.digest,
                    };
                }
                if matches!(
                    code.as_str(),
                    "conflict" | "operation_restricted" | "not_found"
                ) {
                    self.genui_previews.remove(&key);
                    self.armed.remove(&key);
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code,
                            decision: ReviewDecision::Save,
                        },
                    );
                }
                PreviewOutcome::Handled
            }
        }
    }

    pub(super) fn genui_table_view_for(
        &self,
        row_id: usize,
        anchor: &str,
        table_id: &str,
    ) -> Option<&GenUiTableUiState> {
        self.table_views
            .get(&(row_id, anchor.to_owned(), table_id.to_owned()))
    }

    pub(super) fn genui_chart_local_for(
        &self,
        row_id: usize,
        anchor: &str,
        chart_id: &str,
    ) -> Option<&str> {
        self.chart_local_selected
            .get(&(row_id, anchor.to_owned(), chart_id.to_owned()))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    pub(super) fn preview_expanded(&self, row_id: usize, anchor: &str) -> bool {
        self.expanded_previews
            .contains(&(row_id, anchor.to_owned()))
    }

    pub(super) fn options_expanded(&self, row_id: usize, anchor: &str, pending: bool) -> bool {
        let toggled = self
            .collapsed_options
            .contains(&(row_id, anchor.to_owned()));
        if pending { !toggled } else { toggled }
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Option<String> {
        if token == 0 {
            return None;
        }
        let pending = self.in_flight.remove(&token)?;
        if pending.row_id != id {
            return None;
        }
        let key = (id, pending.anchor.clone());
        self.armed.remove(&key);

        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<ReviewResponse>(value) else {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "request_failed".into(),
                            decision: pending.decision,
                        },
                    );
                    return None;
                };
                if !resp.ok
                    || resp.anchor != pending.anchor
                    || resp.digest != pending.digest
                    || resp.decision != pending.decision
                {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "conflict".into(),
                            decision: pending.decision,
                        },
                    );
                    return None;
                }
                self.errors.remove(&key);
                self.selected_options.remove(&key);
                self.note_inputs.remove(&key);
                self.genui_drafts.remove(&key);
                self.genui_previews.remove(&key);
                self.latest_preview_token.remove(&key);
                if resp.decision == ReviewDecision::Open {
                    return resp.open_artifact_id.filter(|s| !s.trim().is_empty());
                }
                self.awaiting_sync.insert(
                    key,
                    AwaitingSync {
                        digest: pending.digest,
                        decision: pending.decision,
                    },
                );
                None
            }
            Err(code) => {
                self.awaiting_sync.remove(&key);
                self.errors.insert(
                    key,
                    CardError {
                        digest: pending.digest,
                        code,
                        decision: pending.decision,
                    },
                );
                None
            }
        }
    }
}

impl Workbench {
    pub(crate) fn select_review_option(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        option_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || option_id.trim().is_empty()
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.armed.remove(&key);
        self.live_review.errors.remove(&key);
        self.live_review
            .selected_options
            .insert(key, SelectedOption { digest, option_id });
        cx.notify();
    }

    pub(crate) fn open_review_note(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        mode: NoteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.armed.remove(&key);
        self.live_review.errors.remove(&key);
        let placeholder = match mode {
            NoteMode::Revise => self
                .theme
                .tr("Describe what to revise…", "请填写需要修改的具体说明…"),
            NoteMode::Optional => self.theme.tr("Optional note…", "可选备注…"),
        };
        if let Some(draft) = self
            .live_review
            .note_inputs
            .get_mut(&key)
            .filter(|draft| draft.digest == digest)
        {
            draft.mode = mode;
            draft.missing_note = false;
            let input = draft.input.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |s, cx| s.focus(window, cx));
            self.live_review.note_inputs.insert(
                key,
                NoteDraft {
                    digest,
                    mode,
                    input,
                    missing_note: false,
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn close_review_note(
        &mut self,
        session_ix: usize,
        anchor: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_review
            .note_inputs
            .remove(&(session_ix, anchor.to_owned()))
            .is_some()
        {
            cx.notify();
        }
    }

    pub(crate) fn submit_review_revise(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.clone());
        let Some(draft) = self
            .live_review
            .note_inputs
            .get(&key)
            .filter(|d| d.digest == digest)
        else {
            return;
        };
        let input = draft.input.clone();
        let (composing, raw_note) = {
            let state = input.read(cx);
            (state.is_composing(), state.value().to_string())
        };
        if composing {
            self.notice(
                self.theme
                    .tr("Finish composing first.", "请先完成输入法组字。"),
                cx,
            );
            return;
        }
        let trimmed = raw_note.trim().to_owned();
        if trimmed.is_empty() {
            if let Some(draft) = self.live_review.note_inputs.get_mut(&key) {
                draft.missing_note = true;
            }
            input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Revise,
                confirmed: false,
                option_id: None,
                note: Some(trimmed),
                action_id: None,
                state: None,
            },
            cx,
        );
    }

    pub(crate) fn set_genui_value(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        key: String,
        value: GenUiValue,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || key.trim().is_empty()
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let map_key = (session_ix, anchor.clone());
        self.live_review.armed.remove(&map_key);
        self.live_review.errors.remove(&map_key);
        let entry = self
            .live_review
            .genui_drafts
            .entry(map_key)
            .or_insert_with(|| GenUiDraft {
                digest: digest.clone(),
                values: HashMap::new(),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: false,
            });
        if entry.digest != digest {
            entry.digest = digest.clone();
            entry.values.clear();
            entry.inputs.clear();
            entry.input_subs.clear();
        }
        entry.values.insert(key, value);
        entry.dirty = true;
        self.request_genui_preview(session_ix, anchor, digest, false, cx);
        cx.notify();
    }

    pub(crate) fn open_genui_text_input(
        &mut self,
        edit: GenUiTextEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || edit.session_ix != self.active
            || !is_valid_hex64(&edit.anchor)
            || !is_valid_hex64(&edit.digest)
            || edit.key.trim().is_empty()
        {
            return;
        }
        if self
            .live_review
            .is_in_flight(edit.session_ix, &edit.anchor, &edit.digest)
        {
            return;
        }
        let session_ix = edit.session_ix;
        let anchor_owned = edit.anchor;
        let digest_owned = edit.digest;
        let map_key = (session_ix, anchor_owned.clone());
        self.live_review.armed.remove(&map_key);
        self.live_review.errors.remove(&map_key);
        let existing_input = self
            .live_review
            .genui_drafts
            .get(&map_key)
            .filter(|d| d.digest == digest_owned)
            .and_then(|d| d.inputs.get(&edit.key))
            .cloned();
        if let Some(input) = existing_input {
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let placeholder = edit.placeholder;
            let initial = edit.initial;
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(initial)
            });
            let sub_anchor = anchor_owned.clone();
            let sub_digest = digest_owned.clone();
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) && !state.read(cx).is_composing() {
                        this.live_review
                            .armed
                            .remove(&(session_ix, sub_anchor.clone()));
                        this.request_genui_preview(
                            session_ix,
                            sub_anchor.clone(),
                            sub_digest.clone(),
                            false,
                            cx,
                        );
                    }
                },
            );
            input.update(cx, |s, cx| s.focus(window, cx));
            let draft = self
                .live_review
                .genui_drafts
                .entry(map_key)
                .or_insert_with(|| GenUiDraft {
                    digest: digest_owned.clone(),
                    values: HashMap::new(),
                    inputs: HashMap::new(),
                    input_subs: HashMap::new(),
                    dirty: false,
                });
            if draft.digest != digest_owned {
                draft.digest = digest_owned;
                draft.values.clear();
                draft.inputs.clear();
                draft.input_subs.clear();
            }
            draft.inputs.insert(edit.key.clone(), input);
            draft.input_subs.insert(edit.key, sub);
            draft.dirty = true;
        }
        cx.notify();
    }

    pub(super) fn select_genui_tab(
        &mut self,
        session_ix: usize,
        view_anchor: String,
        anchor_live: Option<String>,
        group_id: String,
        tab_id: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || group_id.is_empty() || tab_id.is_empty() {
            return;
        }
        self.live_review
            .active_tabs
            .insert((session_ix, view_anchor, group_id), tab_id);
        if let Some(a) = anchor_live {
            self.live_review.armed.remove(&(session_ix, a));
        }
        cx.notify();
    }

    fn request_genui_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        base_only: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_map = {
            let Some(base_genui) = self.sessions.get(session_ix).and_then(|s| {
                s.messages.iter().enumerate().find_map(|(msg_ix, msg)| {
                    if self
                        .host
                        .as_ref()
                        .and_then(|h| h.message_anchor(session_ix, msg_ix))
                        != Some(anchor.as_str())
                    {
                        return None;
                    }
                    match msg {
                        crate::Message::Tool {
                            info: Some(info), ..
                        } => info
                            .review
                            .as_ref()
                            .filter(|r| {
                                r.kind == ReviewKind::Genui
                                    && matches!(
                                        r.status,
                                        ReviewStatus::Pending | ReviewStatus::Info
                                    )
                                    && r.digest == digest
                            })
                            .and_then(|r| r.genui.as_ref()),
                        _ => None,
                    }
                })
            }) else {
                return;
            };
            if base_genui.mode != genui::GenUiMode::Spec || !base_genui.blocked_reasons.is_empty() {
                return;
            }
            let Some(draft) = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest)
            else {
                return;
            };
            let source_card = if base_only {
                base_genui
            } else {
                self.live_review
                    .genui_preview_for(session_ix, &anchor, &digest)
                    .unwrap_or(base_genui)
            };
            collect_preview_state_map(source_card, draft, cx)
        };

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("preview"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("digest".into(), json!(digest));
        payload.insert("state".into(), Value::Object(state_map));

        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            self.live_review
                .latest_preview_token
                .insert((session_ix, anchor.clone()), token);
            self.live_review.preview_in_flight.insert(
                token,
                PreviewInFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    fallback_retry: base_only,
                },
            );
        }
    }

    pub(super) fn set_genui_table_filter(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        filter_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let view = self
            .live_review
            .table_views
            .entry((session_ix, anchor, table_id))
            .or_default();
        view.active_filter = filter_idx;
        cx.notify();
    }

    pub(super) fn toggle_genui_table_sort(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        col_key: String,
        default_sort: Option<(String, bool)>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let view = self
            .live_review
            .table_views
            .entry((session_ix, anchor, table_id))
            .or_default();
        if !view.sort_initialized {
            if let Some((def_key, def_desc)) = default_sort {
                view.sort_key = Some(def_key);
                view.sort_desc = def_desc;
            }
            view.sort_initialized = true;
        }
        if view.sort_key.as_deref() == Some(col_key.as_str()) {
            view.sort_desc = !view.sort_desc;
        } else {
            view.sort_key = Some(col_key);
            view.sort_desc = false;
        }
        cx.notify();
    }

    pub(super) fn open_genui_table_search(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        placeholder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, table_id);
        let view = self.live_review.table_views.entry(key).or_default();
        if let Some(existing) = view.search_input.as_ref() {
            let input = existing.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            input.update(cx, |s, cx| s.focus(window, cx));
            view.search_input = Some(input);
            view._search_sub = Some(sub);
        }
        cx.notify();
    }

    pub(super) fn clear_genui_table_search(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, table_id);
        if let Some(input) = self
            .live_review
            .table_views
            .get(&key)
            .and_then(|v| v.search_input.clone())
        {
            input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn toggle_genui_chart_local(
        &mut self,
        session_ix: usize,
        anchor: String,
        chart_id: String,
        next_label: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, chart_id);
        if next_label.is_empty() {
            self.live_review.chart_local_selected.remove(&key);
        } else {
            self.live_review
                .chart_local_selected
                .insert(key, next_label);
        }
        cx.notify();
    }

    fn report_genui_input_error(&mut self, err: &str, cx: &mut Context<Self>) {
        let msg = match err {
            "composing" => self
                .theme
                .tr("Finish composing first.", "请先完成输入法组字。"),
            _ => self.theme.tr(
                "Input exceeds maximum length.",
                "输入内容超过最大长度限制。",
            ),
        };
        self.notice(msg, cx);
    }

    pub(crate) fn save_genui_draft(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_res = {
            let Some(base_genui) = self
                .sessions
                .get(session_ix)
                .and_then(|s| s.messages.get(msg_ix))
                .and_then(|msg| match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info
                        .review
                        .as_ref()
                        .filter(|r| r.digest == digest)
                        .and_then(|r| r.genui.as_ref()),
                    _ => None,
                })
            else {
                return;
            };
            let genui = self
                .live_review
                .genui_preview_for(session_ix, &anchor, &digest)
                .unwrap_or(base_genui);
            if !genui.can_save || !genui.blocked_reasons.is_empty() {
                return;
            }
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            collect_state_map(genui, draft, cx)
        };
        let state_map = match state_res {
            Ok(map) => map,
            Err(code) => {
                self.report_genui_input_error(code, cx);
                return;
            }
        };
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Save,
                confirmed: false,
                option_id: None,
                note: None,
                action_id: None,
                state: Some(state_map),
            },
            cx,
        );
    }

    pub(crate) fn arm_genui_submit(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        action_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || action_id.trim().is_empty()
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let answers_res = {
            let Some(base_genui) = self
                .sessions
                .get(session_ix)
                .and_then(|s| s.messages.get(msg_ix))
                .and_then(|msg| match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info
                        .review
                        .as_ref()
                        .filter(|r| r.digest == digest)
                        .and_then(|r| r.genui.as_ref()),
                    _ => None,
                })
            else {
                return;
            };
            let genui = self
                .live_review
                .genui_preview_for(session_ix, &anchor, &digest)
                .unwrap_or(base_genui);
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            if !genui.blocked_reasons.is_empty()
                || !genui.submit_actions.iter().any(|a| {
                    a.action_id == action_id
                        && is_scope_active(
                            genui,
                            &a.tab_scope,
                            &self.live_review,
                            session_ix,
                            &anchor,
                        )
                        && !is_submit_action_disabled(a, genui, draft, cx)
                })
            {
                return;
            }
            collect_answer_summary(genui, draft, self.theme.zh, cx)
        };
        let answers = match answers_res {
            Ok(list) => list,
            Err(code) => {
                self.report_genui_input_error(code, cx);
                return;
            }
        };
        let key = (session_ix, anchor);
        self.live_review.errors.remove(&key);
        self.live_review.armed.insert(
            key,
            ArmedConfirm {
                digest,
                decision: ReviewDecision::Submit,
                option_id: Some(action_id),
                genui_answers: answers,
            },
        );
        cx.notify();
    }

    pub(crate) fn confirm_genui_submit(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        action_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || action_id.trim().is_empty()
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_res = {
            let Some(base_genui) = self
                .sessions
                .get(session_ix)
                .and_then(|s| s.messages.get(msg_ix))
                .and_then(|msg| match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info
                        .review
                        .as_ref()
                        .filter(|r| r.digest == digest)
                        .and_then(|r| r.genui.as_ref()),
                    _ => None,
                })
            else {
                return;
            };
            let genui = self
                .live_review
                .genui_preview_for(session_ix, &anchor, &digest)
                .unwrap_or(base_genui);
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            if !genui.blocked_reasons.is_empty()
                || !genui.submit_actions.iter().any(|a| {
                    a.action_id == action_id
                        && is_scope_active(
                            genui,
                            &a.tab_scope,
                            &self.live_review,
                            session_ix,
                            &anchor,
                        )
                        && !is_submit_action_disabled(a, genui, draft, cx)
                })
            {
                return;
            }
            collect_state_map(genui, draft, cx)
        };
        let state_map = match state_res {
            Ok(map) => map,
            Err(code) => {
                self.report_genui_input_error(code, cx);
                return;
            }
        };
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Submit,
                confirmed: true,
                option_id: None,
                note: None,
                action_id: Some(action_id),
                state: Some(state_map),
            },
            cx,
        );
    }

    pub(crate) fn arm_review_confirm(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        decision: ReviewDecision,
        option_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if decision == ReviewDecision::Pick && option_id.as_deref().is_none_or(str::is_empty) {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.errors.remove(&key);
        self.live_review.armed.insert(
            key,
            ArmedConfirm {
                digest,
                decision,
                option_id,
                genui_answers: Vec::new(),
            },
        );
        cx.notify();
    }

    pub(crate) fn cancel_review_confirm(
        &mut self,
        session_ix: usize,
        anchor: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.to_owned());
        if self.live_review.armed.remove(&key).is_some() {
            cx.notify();
        }
    }

    pub(crate) fn toggle_review_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor);
        if !self.live_review.expanded_previews.remove(&key) {
            self.live_review.expanded_previews.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn toggle_review_options(
        &mut self,
        session_ix: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor);
        if !self.live_review.collapsed_options.remove(&key) {
            self.live_review.collapsed_options.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn read_optional_review_note(
        &mut self,
        session_ix: usize,
        anchor: &str,
        digest: &str,
        cx: &mut Context<Self>,
    ) -> Option<Option<String>> {
        let Some(draft) = self.live_review.note_for(session_ix, anchor, digest) else {
            return Some(None);
        };
        let state = draft.input.read(cx);
        if state.is_composing() {
            self.notice(
                self.theme
                    .tr("Finish composing first.", "请先完成输入法组字。"),
                cx,
            );
            return None;
        }
        let trimmed = state.value().trim().to_owned();
        Some((!trimmed.is_empty()).then_some(trimmed))
    }

    pub(crate) fn send_review_decision(
        &mut self,
        req: ReviewDecisionRequest,
        cx: &mut Context<Self>,
    ) {
        let ReviewDecisionRequest {
            session_ix,
            msg_ix,
            anchor,
            digest,
            decision,
            confirmed,
            option_id,
            note,
            action_id,
            state,
        } = req;
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || session_ix >= self.sessions.len()
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        // Re-verify the real anchor and current review digest at the clicked row before sending.
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let matches_action = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .is_some_and(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.as_ref().is_some_and(|review| {
                    let option_ok = decision != ReviewDecision::Pick
                        || option_id
                            .as_deref()
                            .is_some_and(|id| review.options.iter().any(|o| o.id == id));
                    let note_ok = decision != ReviewDecision::Revise
                        || note.as_deref().is_some_and(|n| !n.trim().is_empty());
                    let genui_ok = match decision {
                        ReviewDecision::Save => {
                            let active_genui = self
                                .live_review
                                .genui_preview_for(session_ix, &anchor, &digest)
                                .or(review.genui.as_ref());
                            active_genui.is_some_and(|g| g.can_save && g.blocked_reasons.is_empty())
                                && state.is_some()
                        }
                        ReviewDecision::Submit => {
                            let draft = self
                                .live_review
                                .genui_draft_for(session_ix, &anchor, &digest);
                            let active_genui = self
                                .live_review
                                .genui_preview_for(session_ix, &anchor, &digest)
                                .or(review.genui.as_ref());
                            confirmed
                                && state.is_some()
                                && active_genui.is_some_and(|g| {
                                    g.blocked_reasons.is_empty()
                                        && action_id.as_deref().is_some_and(|id| {
                                            g.submit_actions.iter().any(|a| {
                                                a.action_id == id
                                                    && is_scope_active(
                                                        g,
                                                        &a.tab_scope,
                                                        &self.live_review,
                                                        session_ix,
                                                        &anchor,
                                                    )
                                                    && !is_submit_action_disabled(a, g, draft, cx)
                                            })
                                        })
                                })
                        }
                        _ => true,
                    };
                    review.digest == digest
                        && option_ok
                        && note_ok
                        && genui_ok
                        && review
                            .actions
                            .iter()
                            .any(|a| a.id == decision && (!a.confirm || confirmed))
                }),
                _ => false,
            });
        if !matches_action {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("decide"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("decision".into(), json!(decision.as_str()));
        payload.insert("digest".into(), json!(digest));
        payload.insert("confirmed".into(), json!(confirmed));
        if decision == ReviewDecision::Pick
            && let Some(id) = option_id
        {
            payload.insert("optionId".into(), json!(id));
        }
        if matches!(
            decision,
            ReviewDecision::Pick | ReviewDecision::Revise | ReviewDecision::None
        ) && let Some(text) = note.filter(|s| !s.trim().is_empty())
        {
            payload.insert("note".into(), json!(text));
        }
        if decision == ReviewDecision::Submit
            && let Some(id) = action_id
        {
            payload.insert("actionId".into(), json!(id));
        }
        if matches!(decision, ReviewDecision::Save | ReviewDecision::Submit)
            && let Some(map) = state
        {
            payload.insert("state".into(), Value::Object(map));
        }

        if let Some(cancel) = self
            .live_review
            .html
            .cancel_active_for_card(session_ix, &anchor)
        {
            self.send_cancel_html(cancel, cx);
        }

        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            let key = (session_ix, anchor.clone());
            self.live_review.armed.remove(&key);
            self.live_review.errors.remove(&key);
            self.live_review.in_flight.insert(
                token,
                InFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    decision,
                },
            );
            cx.notify();
        }
    }

    fn find_openable_html_review(&self, session_ix: usize, anchor: &str, digest: &str) -> bool {
        if !html::supports_html_window_platform()
            || self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.page != crate::Page::Chat
            || self.overlay == Some(crate::actions::Overlay::Settings)
            || session_ix != self.active
            || !is_valid_hex64(anchor)
            || !is_valid_hex64(digest)
        {
            return false;
        }
        self.sessions.get(session_ix).is_some_and(|session| {
            session.messages.iter().enumerate().any(|(msg_ix, msg)| {
                if self
                    .host
                    .as_ref()
                    .and_then(|host| host.message_anchor(session_ix, msg_ix))
                    != Some(anchor)
                {
                    return false;
                }
                match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info.review.as_ref().is_some_and(|review| {
                        review.digest == digest
                            && review.genui.as_ref().is_some_and(|genui| {
                                html::is_html_card_openable_for(
                                    review, genui, true, true, false, true,
                                )
                            })
                    }),
                    _ => false,
                }
            })
        })
    }

    fn send_cancel_html(&mut self, target: html::HtmlCancelTarget, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || !is_valid_hex64(&target.anchor)
            || !is_valid_hex64(&target.digest)
            || !is_valid_hex64(&target.handle)
        {
            return;
        }
        let payload = json!({
            "action": "cancelHtml",
            "anchor": target.anchor,
            "digest": target.digest,
            "handle": target.handle,
        });
        if let Some(token) = self.send_service("review", target.row_id, payload, cx) {
            self.live_review.html.record_cancel_token(token);
        }
    }

    pub(crate) fn cancel_live_review_html(&mut self, cx: &mut Context<Self>) {
        let had_active = self.live_review.html.active_cancellable_target().is_some();
        if let Some(target) = self.live_review.html.cancel_active() {
            self.send_cancel_html(target, cx);
        }
        if had_active {
            cx.notify();
        }
    }

    pub(crate) fn cancel_live_review_html_for_row(
        &mut self,
        row_id: usize,
        cx: &mut Context<Self>,
    ) {
        let had_active = self
            .live_review
            .html
            .active_cancellable_target()
            .is_some_and(|t| t.row_id == row_id);
        if let Some(target) = self.live_review.html.cancel_active_for_row(row_id) {
            self.send_cancel_html(target, cx);
        }
        if had_active {
            cx.notify();
        }
    }

    pub(crate) fn reconcile_live_review_html(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.live_review.html.active_cancellable_target().cloned() else {
            return;
        };
        if !self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
            self.cancel_live_review_html(cx);
        }
    }

    pub(crate) fn open_html_genui(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            self.live_review.set_remote_workspace(true);
            cx.notify();
            return;
        }
        if !html::supports_html_window_platform()
            || self.live.is_none()
            || !self.services_ready()
            || self.page != crate::Page::Chat
            || self.overlay == Some(crate::actions::Overlay::Settings)
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest)
            || self.live_review.html.has_active_blocking_op()
        {
            return;
        }
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let card_openable = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .is_some_and(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.as_ref().is_some_and(|review| {
                    review.digest == digest
                        && review.genui.as_ref().is_some_and(|genui| {
                            html::is_html_card_openable_for(review, genui, true, true, false, true)
                        })
                }),
                _ => false,
            });
        if !card_openable {
            return;
        }

        if let Some(cancel) = self.live_review.html.cancel_active() {
            self.send_cancel_html(cancel, cx);
        }

        let key = (session_ix, anchor.clone());
        self.live_review.armed.remove(&key);
        self.live_review.errors.remove(&key);

        let payload = json!({
            "action": "openHtml",
            "anchor": anchor,
            "digest": digest,
            "theme": if self.theme.dark { "dark" } else { "light" },
            "locale": if self.theme.zh { "zh" } else { "en" },
        });
        if let Some(token) = self.send_service("review", session_ix, payload, cx) {
            self.live_review.html.begin_open(
                token,
                html::HtmlTarget {
                    row_id: session_ix,
                    anchor,
                    digest,
                },
            );
            cx.notify();
        }
    }

    fn handle_open_html_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(matched) = self.live_review.html.take_open_token(token) else {
            return;
        };
        match matched {
            html::HtmlOpenTokenMatch::Cancelled => {
                if let Ok(value) = result
                    && let Some(cancel) = html::extract_cancel_target(id, &value)
                {
                    self.send_cancel_html(cancel, cx);
                }
            }
            html::HtmlOpenTokenMatch::Active(target) => {
                if target.row_id != id {
                    if let Ok(value) = result
                        && let Some(cancel) = html::extract_cancel_target(id, &value)
                    {
                        self.send_cancel_html(cancel, cx);
                    }
                    return;
                }
                match result {
                    Err(code) => {
                        self.live_review.errors.insert(
                            (id, target.anchor),
                            CardError {
                                digest: target.digest,
                                code,
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                    Ok(value) => {
                        let cancel_hint = html::extract_cancel_target(id, &value);
                        let resp = match serde_json::from_value::<html::OpenHtmlResponse>(value) {
                            Ok(resp) => resp,
                            Err(_) => {
                                if let Some(cancel) = cancel_hint {
                                    self.send_cancel_html(cancel, cx);
                                }
                                self.live_review.errors.insert(
                                    (id, target.anchor),
                                    CardError {
                                        digest: target.digest,
                                        code: "request_failed".into(),
                                        decision: ReviewDecision::Open,
                                    },
                                );
                                return;
                            }
                        };
                        if let Err(code) = html::validate_open_html_response(&resp, &target) {
                            if is_valid_hex64(&resp.handle)
                                && is_valid_hex64(&resp.anchor)
                                && is_valid_hex64(&resp.digest)
                            {
                                self.send_cancel_html(
                                    html::HtmlCancelTarget {
                                        row_id: id,
                                        anchor: resp.anchor,
                                        digest: resp.digest,
                                        handle: resp.handle,
                                    },
                                    cx,
                                );
                            }
                            self.live_review.errors.insert(
                                (id, target.anchor),
                                CardError {
                                    digest: target.digest,
                                    code: code.into(),
                                    decision: ReviewDecision::Open,
                                },
                            );
                            return;
                        }
                        if !self.find_openable_html_review(
                            target.row_id,
                            &target.anchor,
                            &target.digest,
                        ) {
                            self.send_cancel_html(
                                html::HtmlCancelTarget {
                                    row_id: id,
                                    anchor: target.anchor,
                                    digest: target.digest,
                                    handle: resp.handle,
                                },
                                cx,
                            );
                            return;
                        }

                        let html::OpenHtmlResponse {
                            handle,
                            document,
                            bridge_token,
                            ..
                        } = resp;
                        match html_window::open(document, bridge_token, self.theme.zh) {
                            Ok((guard, rx)) => {
                                let generation = self
                                    .live_review
                                    .html
                                    .enter_window_open(target, handle, guard, None);
                                let task = cx.spawn(async move |this, cx| {
                                    let outcome = rx.recv().await;
                                    let _ = this.update(cx, |app, cx| {
                                        app.finish_html_window(generation, outcome, cx);
                                    });
                                });
                                self.live_review.html.attach_window_task(generation, task);
                            }
                            Err(code) => {
                                self.send_cancel_html(
                                    html::HtmlCancelTarget {
                                        row_id: id,
                                        anchor: target.anchor.clone(),
                                        digest: target.digest.clone(),
                                        handle,
                                    },
                                    cx,
                                );
                                self.live_review.errors.insert(
                                    (id, target.anchor),
                                    CardError {
                                        digest: target.digest,
                                        code: code.into(),
                                        decision: ReviewDecision::Open,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish_html_window(
        &mut self,
        generation: u64,
        outcome: Result<Result<String, &'static str>, async_channel::RecvError>,
        cx: &mut Context<Self>,
    ) {
        let Some((target, handle)) = self.live_review.html.take_window_open(generation) else {
            return;
        };
        let cancel = html::HtmlCancelTarget {
            row_id: target.row_id,
            anchor: target.anchor.clone(),
            digest: target.digest.clone(),
            handle: handle.clone(),
        };
        match outcome {
            Err(_) => {
                self.send_cancel_html(cancel, cx);
                if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
                    self.live_review.errors.insert(
                        (target.row_id, target.anchor),
                        CardError {
                            digest: target.digest,
                            code: "request_failed".into(),
                            decision: ReviewDecision::Open,
                        },
                    );
                }
            }
            Ok(Err(code)) => {
                self.send_cancel_html(cancel, cx);
                if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
                    self.live_review.errors.insert(
                        (target.row_id, target.anchor),
                        CardError {
                            digest: target.digest,
                            code: code.into(),
                            decision: ReviewDecision::Open,
                        },
                    );
                }
            }
            Ok(Ok(raw_json)) => match html::parse_window_result(&raw_json) {
                Ok(html::ParsedWindowResult::Cancel) => {
                    self.send_cancel_html(cancel, cx);
                }
                Err(parse_err) => {
                    self.send_cancel_html(cancel, cx);
                    if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest)
                    {
                        self.live_review.errors.insert(
                            (target.row_id, target.anchor),
                            CardError {
                                digest: target.digest,
                                code: parse_err.error_code().into(),
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                }
                Ok(html::ParsedWindowResult::Action(action)) => {
                    if !self.find_openable_html_review(
                        target.row_id,
                        &target.anchor,
                        &target.digest,
                    ) {
                        self.send_cancel_html(cancel, cx);
                    } else {
                        self.live_review
                            .errors
                            .remove(&(target.row_id, target.anchor.clone()));
                        self.live_review
                            .html
                            .enter_confirming(target, handle, action);
                    }
                }
            },
        }
        cx.notify();
    }

    pub(crate) fn confirm_html_genui(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        let Some((target, handle, action)) = self
            .live_review
            .html
            .take_confirming_matching(session_ix, &anchor, &digest)
        else {
            return;
        };
        let decision = action.decision();
        if !self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
            self.send_cancel_html(
                html::HtmlCancelTarget {
                    row_id: target.row_id,
                    anchor: target.anchor.clone(),
                    digest: target.digest.clone(),
                    handle,
                },
                cx,
            );
            self.live_review.errors.insert(
                (target.row_id, target.anchor),
                CardError {
                    digest: target.digest,
                    code: "conflict".into(),
                    decision,
                },
            );
            cx.notify();
            return;
        }

        let payload = json!({
            "action": "answerHtml",
            "anchor": target.anchor,
            "digest": target.digest,
            "handle": handle,
            "confirmed": true,
            "result": action.to_result_json(),
        });
        if let Some(token) = self.send_service("review", target.row_id, payload, cx) {
            self.live_review
                .errors
                .remove(&(target.row_id, target.anchor.clone()));
            self.live_review
                .html
                .begin_answering(token, target, decision);
        } else {
            self.live_review.errors.insert(
                (target.row_id, target.anchor),
                CardError {
                    digest: target.digest,
                    code: "request_failed".into(),
                    decision,
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn receive_review(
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
        if self.live_review.html.take_cancel_token(token) {
            return;
        }
        if self.live_review.html.is_open_or_cancelled_token(token) {
            self.handle_open_html_response(id, token, result, cx);
            cx.notify();
            return;
        }
        if self.live_review.html.is_answer_token(token) {
            if let Some(ReviewDecision::Save) = self
                .live_review
                .apply_answer_html_response(id, token, result)
            {
                self.notice(
                    self.theme
                        .tr("Interactive card draft saved.", "交互卡片草稿已保存。"),
                    cx,
                );
            }
            cx.notify();
            return;
        }
        if self.live_review.is_preview_token(token) {
            if let PreviewOutcome::RetryBase { anchor, digest } =
                self.live_review.apply_preview_response(id, token, result)
            {
                self.request_genui_preview(id, anchor, digest, true, cx);
            }
            cx.notify();
            return;
        }
        let open_artifact_id = self.live_review.apply_response(id, token, result);
        if let Some(artifact_id) = open_artifact_id
            && self.active == id
        {
            self.cancel_live_review_html(cx);
            self.page = crate::Page::Artifacts;
            self.open_live_artifact(artifact_id, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    #[test]
    fn review_deserializes_decision_blocking_and_unknown_variants_safely() {
        let digest = hex('a');
        let raw = json!({
            "kind": "decision",
            "status": "pending",
            "digest": digest,
            "risk": "caution",
            "op": "swipe",
            "version": 2,
            "summary": "v2 · 2 options",
            "rows": [{ "label": "Version", "value": "v2" }],
            "options": [
                {
                    "id": "opt-a",
                    "letter": "A",
                    "label": "Editorial split",
                    "summary": "Left copy, right visual",
                    "then": "Apply split tokens",
                    "recommended": true,
                    "previewNote": "Image preview (720×480) — visual media not rendered inline"
                },
                {
                    "id": "opt-b",
                    "letter": "B",
                    "label": "Centered card",
                    "summary": "Compact CTA",
                    "then": "Keep layout",
                    "current": true,
                    "previewNote": "Interactive HTML preview — visual media not rendered inline"
                }
            ],
            "warning": "Visual media not rendered inline",
            "actions": [
                { "id": "pick", "style": "primary", "confirm": true },
                { "id": "revise", "style": "secondary" },
                { "id": "none", "style": "secondary", "confirm": true }
            ]
        });
        let parsed: Review = serde_json::from_value(raw).expect("valid decision review");
        assert_eq!(parsed.kind, ReviewKind::Decision);
        assert_eq!(parsed.status, ReviewStatus::Pending);
        assert_eq!(parsed.version, Some(2));
        assert_eq!(parsed.options.len(), 2);
        assert!(parsed.options[0].recommended);
        assert!(parsed.options[1].current);
        assert_eq!(parsed.actions.len(), 3);
        assert!(parsed.actions[0].confirm);

        let blocking = json!({
            "kind": "ssh_exec",
            "status": "pending",
            "digest": hex('c'),
            "risk": "high",
            "actions": [{ "id": "stop", "style": "danger" }],
            "unsupported": "unsupported_kind"
        });
        let parsed_blocking: Review = serde_json::from_value(blocking).expect("valid blocking");
        assert_eq!(parsed_blocking.kind, ReviewKind::SshExec);
        assert_eq!(parsed_blocking.actions[0].id, ReviewDecision::Stop);

        let future = json!({
            "kind": "future_kind",
            "status": "future_status",
            "digest": hex('b'),
            "unsupported": "future_reason"
        });
        let parsed_future: Review = serde_json::from_value(future).expect("unknown variants");
        assert_eq!(parsed_future.kind, ReviewKind::Unknown);
        assert_eq!(parsed_future.status, ReviewStatus::Unknown);
        assert_eq!(parsed_future.unsupported, Some(ReviewUnsupported::Unknown));
    }

    #[test]
    fn state_verifies_token_row_digest_and_clears_selection_on_answer() {
        let anchor = hex('1');
        let digest = hex('2');
        let mut state = State::default();

        state.selected_options.insert(
            (0, anchor.clone()),
            SelectedOption {
                digest: digest.clone(),
                option_id: "opt-a".into(),
            },
        );
        assert_eq!(
            state.selected_option_for(0, &anchor, &digest),
            Some("opt-a")
        );
        assert_eq!(state.selected_option_for(0, &anchor, &hex('9')), None);

        state.in_flight.insert(
            7,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Pick,
            },
        );

        // Wrong row id must not apply or clear selection.
        assert_eq!(
            state.apply_response(
                1,
                7,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "pick",
                    "digest": digest,
                }))
            ),
            None
        );
        assert!(state.awaiting_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.selected_option_for(0, &anchor, &digest),
            Some("opt-a")
        );

        // Valid response marks awaiting_sync and clears selected option.
        state.in_flight.insert(
            8,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Pick,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                8,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "pick",
                    "digest": digest,
                }))
            ),
            None
        );
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Pick)
        );
        assert_eq!(state.selected_option_for(0, &anchor, &digest), None);

        // Host failure records error bound to digest and clears awaiting_sync.
        state.in_flight.insert(
            9,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Undo,
            },
        );
        assert_eq!(state.apply_response(0, 9, Err("conflict".into())), None);
        assert_eq!(state.awaiting_for(0, &anchor, &digest), None);
        let err = state
            .error_for(0, &anchor, &digest)
            .expect("recorded error");
        assert_eq!(err.code, "conflict");
        assert_eq!(err.decision, ReviewDecision::Undo);
        assert!(state.error_for(0, &anchor, &hex('3')).is_none());

        // Open artifact returns open_artifact_id only when ok and bound fields match.
        state.in_flight.insert(
            10,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Open,
            },
        );
        let opened = state.apply_response(
            0,
            10,
            Ok(json!({
                "ok": true,
                "anchor": anchor,
                "decision": "open",
                "digest": digest,
                "openArtifactId": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
            })),
        );
        assert_eq!(opened.as_deref(), Some("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3"));
    }

    #[test]
    fn genui_deserializes_and_helpers_enforce_bounds_and_draft_cleanup() {
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": hex('e'),
            "risk": "caution",
            "op": "spec",
            "summary": "Waiting for response",
            "rows": [{ "label": "Budget", "value": "$120" }],
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary", "confirm": true },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "canSave": true,
                "fields": [
                    {
                        "key": "env",
                        "kind": "select",
                        "label": "Environment",
                        "options": [
                            { "value": "staging", "label": "Staging", "description": "Safe test" },
                            { "value": "prod", "label": "Production" }
                        ],
                        "value": "staging"
                    },
                    {
                        "key": "replicas",
                        "kind": "slider",
                        "label": "Replicas",
                        "min": 1,
                        "max": 4,
                        "step": 1,
                        "unit": "pods",
                        "value": 2
                    },
                    {
                        "key": "flags",
                        "kind": "checkbox_group",
                        "label": "Checks",
                        "options": [
                            { "value": "lint", "label": "Lint" },
                            { "value": "test", "label": "Tests" }
                        ],
                        "value": ["lint"]
                    }
                ],
                "submitActions": [
                    { "actionId": "apply", "label": "Apply plan", "variant": "primary" }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid genui review");
        assert_eq!(parsed.kind, ReviewKind::Genui);
        let card = parsed.genui.as_ref().expect("genui payload");
        assert_eq!(card.mode, genui::GenUiMode::Spec);
        assert_eq!(card.interaction, genui::GenUiInteraction::Blocking);
        assert!(card.can_save);
        assert_eq!(card.fields.len(), 3);
        assert_eq!(card.submit_actions.len(), 1);

        let replicas = &card.fields[1];
        let bumped = genui::step_number(replicas, &replicas.value, 1).expect("bumped");
        assert_eq!(bumped.as_i64(), Some(3));
        let capped = genui::step_number(
            replicas,
            &GenUiValue::Number(serde_json::Number::from(4)),
            1,
        )
        .expect("capped");
        assert_eq!(capped.as_i64(), Some(4));
        assert_eq!(
            genui::format_field_answer(replicas, &GenUiValue::Number(bumped), false),
            "3 pods"
        );

        let toggled = genui::toggle_list_value(&card.fields[2].value, "test");
        assert_eq!(toggled, vec!["lint".to_owned(), "test".to_owned()]);
        let removed = genui::toggle_list_value(&GenUiValue::List(toggled), "lint");
        assert_eq!(removed, vec!["test".to_owned()]);

        let anchor = hex('a');
        let digest = hex('e');
        let mut state = State::default();
        state.genui_drafts.insert(
            (0, anchor.clone()),
            GenUiDraft {
                digest: digest.clone(),
                values: HashMap::from([("env".into(), GenUiValue::String("prod".into()))]),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: true,
            },
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());
        assert!(state.genui_draft_for(0, &anchor, &hex('f')).is_none());

        // Host error keeps draft intact so editable state is never lost.
        state.in_flight.insert(
            11,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Save,
            },
        );
        assert_eq!(
            state.apply_response(0, 11, Err("session_busy".into())),
            None
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());

        // Successful host reply clears local draft and awaits updated thread snapshot.
        state.in_flight.insert(
            12,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Submit,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                12,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "submit",
                    "digest": digest,
                }))
            ),
            None
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Submit)
        );
    }

    #[test]
    fn genui_table_and_chart_deserialize_filter_sort_select_and_scale() {
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": hex('d'),
            "risk": "caution",
            "op": "spec",
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary", "confirm": true },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "canSave": true,
                "fields": [],
                "tables": [
                    {
                        "id": "svc_tbl",
                        "title": "Services",
                        "columns": [
                            { "key": "name", "label": "Service", "sortable": true },
                            { "key": "ms", "label": "Latency", "numeric": true, "sortable": true }
                        ],
                        "rows": [
                            { "id": "r1", "cells": { "name": "Node 10", "ms": 42.5, "env": "eu" } },
                            { "id": "r2", "cells": { "name": "Node 2", "ms": 12.0, "env": "us" } },
                            { "id": "r3", "cells": { "name": "Node 1", "ms": 99.0, "env": "eu" } }
                        ],
                        "searchable": true,
                        "filters": [
                            { "label": "EU", "key": "env", "value": "eu" }
                        ],
                        "selectable": "multi",
                        "bindSelection": "picked",
                        "defaultSort": { "key": "ms", "desc": true },
                        "value": []
                    }
                ],
                "charts": [
                    {
                        "id": "lat_chart",
                        "title": "Delta",
                        "chartType": "bar",
                        "unit": "ms",
                        "data": [
                            { "label": "Mon", "value": -5, "tone": "ok", "note": "Faster" },
                            { "label": "Tue", "value": 18, "tone": "fox", "note": "Spike" }
                        ],
                        "bindSelected": "day",
                        "value": ""
                    }
                ],
                "submitActions": [
                    {
                        "actionId": "apply",
                        "label": "Apply",
                        "variant": "primary",
                        "disabled": true,
                        "disabledWhen": { "key": "picked", "truthy": false }
                    }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid table+chart genui");
        let card = parsed.genui.as_ref().expect("genui payload");
        assert_eq!(card.tables.len(), 1);
        assert_eq!(card.charts.len(), 1);
        let table = &card.tables[0];
        let chart = &card.charts[0];
        let submit = &card.submit_actions[0];

        // Initial submit is disabled because picked is empty.
        assert!(genui::is_submit_action_disabled_opt(
            submit, card, None, None
        ));

        // Filter + numeric sort + natural string sort.
        let eu_desc = genui_table::filter_and_sort_rows(table, Some(0), "", Some("ms"), true);
        let eu_ids: Vec<&str> = eu_desc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(eu_ids, vec!["r3", "r1"]);

        let natural_asc = genui_table::filter_and_sort_rows(table, None, "", Some("name"), false);
        let nat_ids: Vec<&str> = natural_asc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(nat_ids, vec!["r3", "r2", "r1"]);

        let searched = genui_table::filter_and_sort_rows(table, None, "node 2", None, false);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "r2");

        // Single & multi selection + select-all visible preserving hidden selections.
        assert_eq!(
            genui_table::toggle_table_row_value(genui::GenUiTableSelectable::Single, &[], "r1"),
            GenUiValue::String("r1".into())
        );
        assert_eq!(
            genui_table::toggle_table_row_value(
                genui::GenUiTableSelectable::Single,
                &["r1".into()],
                "r1"
            ),
            GenUiValue::String(String::new())
        );
        let added =
            genui_table::toggle_all_visible_rows(&["r2".into()], &["r3".into(), "r1".into()]);
        assert_eq!(added, vec!["r2", "r3", "r1"]);
        let removed_visible =
            genui_table::toggle_all_visible_rows(&added, &["r3".into(), "r1".into()]);
        assert_eq!(removed_visible, vec!["r2"]);

        // Chart scale (mixed negative + positive, all-zero) and selection toggle.
        let scale = genui_chart::compute_chart_scale(&[-5.0, 18.0]);
        assert!(scale.has_negative && scale.has_positive);
        assert_eq!(scale.domain_min, -5.0);
        assert_eq!(scale.domain_max, 18.0);
        assert_eq!(scale.span, 23.0);

        let zero_scale = genui_chart::compute_chart_scale(&[0.0, 0.0]);
        assert!(!zero_scale.has_negative && !zero_scale.has_positive);
        assert_eq!(zero_scale.domain_max, 1.0);

        assert_eq!(genui_chart::toggle_chart_label(None, "Tue"), "Tue");
        assert_eq!(genui_chart::toggle_chart_label(Some("Tue"), "Tue"), "");

        // Draft updates enable submit button and populate human-readable answer summaries.
        let draft = GenUiDraft {
            digest: hex('d'),
            values: HashMap::from([
                ("picked".into(), GenUiValue::List(vec!["r2".into()])),
                ("day".into(), GenUiValue::String("Tue".into())),
            ]),
            inputs: HashMap::new(),
            input_subs: HashMap::new(),
            dirty: true,
        };
        assert!(!genui::is_submit_action_disabled_opt(
            submit,
            card,
            Some(&draft),
            None
        ));
        assert_eq!(
            genui_table::format_table_answer(table, Some(&draft), false),
            "Node 2"
        );
        assert_eq!(
            genui_chart::format_chart_answer(chart, Some(&draft), false),
            "Tue (18ms)"
        );
    }

    #[test]
    fn genui_tabs_scope_and_preview_overlay_preserve_drafts_and_enforce_stale_guards() {
        let anchor = hex('b');
        let digest = hex('c');
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": digest,
            "risk": "caution",
            "op": "spec",
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary", "confirm": true },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "subtitle": "Total 2 pods",
                "canSave": true,
                "tabGroups": [
                    {
                        "id": "main_tabs",
                        "defaultTab": "targets",
                        "tabs": [
                            { "id": "general", "label": "General" },
                            { "id": "targets", "label": "Targets" }
                        ]
                    }
                ],
                "infoRows": [
                    {
                        "label": "Effective pods",
                        "value": "2 pods",
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    }
                ],
                "fields": [
                    {
                        "key": "ha",
                        "kind": "switch",
                        "label": "Failover",
                        "value": false,
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    }
                ],
                "submitActions": [
                    {
                        "actionId": "apply_general",
                        "label": "Apply general",
                        "variant": "primary",
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    },
                    {
                        "actionId": "submit_all",
                        "label": "Submit all",
                        "variant": "primary"
                    }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid tabbed genui");
        let card = parsed.genui.as_ref().expect("genui");
        let mut state = State::default();

        // Default tab follows spec defaultTab ("targets"), so general-scoped button is inactive
        // while footer button (empty tab_scope) remains active.
        assert_eq!(
            genui::active_tab_for(&card.tab_groups[0], &state, 0, &anchor),
            Some("targets")
        );
        assert!(!genui::is_scope_active(
            card,
            &card.submit_actions[0].tab_scope,
            &state,
            0,
            &anchor
        ));
        assert!(genui::is_scope_active(
            card,
            &card.submit_actions[1].tab_scope,
            &state,
            0,
            &anchor
        ));

        // Switching tab activates general scope while leaving local draft intact.
        state.genui_drafts.insert(
            (0, anchor.clone()),
            GenUiDraft {
                digest: digest.clone(),
                values: HashMap::from([("ha".into(), GenUiValue::Bool(true))]),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: true,
            },
        );
        state
            .active_tabs
            .insert((0, anchor.clone(), "main_tabs".into()), "general".into());
        assert!(genui::is_scope_active(
            card,
            &card.submit_actions[0].tab_scope,
            &state,
            0,
            &anchor
        ));
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());

        // Preview response updates overlay when latest token + digest match, ignores stale token.
        state.latest_preview_token.insert((0, anchor.clone()), 21);
        state.preview_in_flight.insert(
            20,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        state.preview_in_flight.insert(
            21,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        let stale = state.apply_preview_response(
            0,
            20,
            Ok(json!({
                "ok": true,
                "preview": true,
                "anchor": anchor,
                "digest": digest,
                "genui": { "mode": "spec", "interaction": "blocking", "subtitle": "Stale" }
            })),
        );
        assert_eq!(stale, PreviewOutcome::Handled);
        assert!(state.genui_preview_for(0, &anchor, &digest).is_none());

        let fresh = state.apply_preview_response(
            0,
            21,
            Ok(json!({
                "ok": true,
                "preview": true,
                "anchor": anchor,
                "digest": digest,
                "genui": {
                    "mode": "spec",
                    "interaction": "blocking",
                    "subtitle": "Total 4 pods",
                    "canSave": true,
                    "infoRows": [{ "label": "Effective pods", "value": "4 pods" }]
                }
            })),
        );
        assert_eq!(fresh, PreviewOutcome::Handled);
        let overlay = state
            .genui_preview_for(0, &anchor, &digest)
            .expect("preview overlay installed");
        assert_eq!(overlay.subtitle.as_deref(), Some("Total 4 pods"));
        assert_eq!(overlay.info_rows[0].value, "4 pods");
        assert!(state.genui_preview_for(0, &anchor, &hex('9')).is_none());

        // unexpected_field on first preview requests a single base-only retry.
        state.latest_preview_token.insert((0, anchor.clone()), 22);
        state.preview_in_flight.insert(
            22,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        assert_eq!(
            state.apply_preview_response(0, 22, Err("unexpected_field".into())),
            PreviewOutcome::RetryBase {
                anchor: anchor.clone(),
                digest: digest.clone(),
            }
        );

        // Conflict error clears stale preview overlay and records visible error.
        state.latest_preview_token.insert((0, anchor.clone()), 23);
        state.preview_in_flight.insert(
            23,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: true,
            },
        );
        assert_eq!(
            state.apply_preview_response(0, 23, Err("conflict".into())),
            PreviewOutcome::Handled
        );
        assert!(state.genui_preview_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state
                .error_for(0, &anchor, &digest)
                .map(|e| e.code.as_str()),
            Some("conflict")
        );
    }

    #[test]
    fn html_answer_state_enforces_token_digest_and_remote_workspace_reset() {
        let anchor = hex('4');
        let digest = hex('5');
        let target = html::HtmlTarget {
            row_id: 0,
            anchor: anchor.clone(),
            digest: digest.clone(),
        };
        let mut state = State::default();

        // Save response succeeds without permanently locking card into awaiting_sync.
        state
            .html
            .begin_answering(30, target.clone(), ReviewDecision::Save);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                30,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "save",
                }))
            ),
            Some(ReviewDecision::Save)
        );
        assert!(state.awaiting_for(0, &anchor, &digest).is_none());
        assert!(state.error_for(0, &anchor, &digest).is_none());

        // Submit response with mismatched decision records visible conflict error.
        state
            .html
            .begin_answering(31, target.clone(), ReviewDecision::Submit);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                31,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "dismiss",
                }))
            ),
            None
        );
        assert_eq!(
            state
                .error_for(0, &anchor, &digest)
                .map(|e| e.code.as_str()),
            Some("conflict")
        );

        // Valid submit response clears prior error and marks awaiting_sync.
        state
            .html
            .begin_answering(32, target.clone(), ReviewDecision::Submit);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                32,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "submit",
                }))
            ),
            Some(ReviewDecision::Submit)
        );
        assert!(state.error_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Submit)
        );

        // Switching to remote workspace clears any active HTML state immediately.
        state
            .html
            .enter_confirming(target, hex('6'), html::HtmlPendingAction::Dismiss);
        assert!(state.html_view_for(0, &anchor, &digest).is_some());
        state.set_remote_workspace(true);
        assert!(state.is_remote_workspace());
        assert!(state.html_view_for(0, &anchor, &digest).is_none());
    }
}
