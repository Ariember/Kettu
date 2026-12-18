//! Live review cards state, host service responses, and interaction handlers
//! for GPUI `--live` mode (`review` service).
use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

mod genui;
mod view;
pub(crate) use genui::GenUiCard;
use genui::{GenUiDraft, GenUiValue, collect_answer_summary, collect_state_map};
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

#[derive(Default)]
pub(crate) struct State {
    in_flight: HashMap<u32, InFlight>,
    armed: HashMap<(usize, String), ArmedConfirm>,
    errors: HashMap<(usize, String), CardError>,
    awaiting_sync: HashMap<(usize, String), AwaitingSync>,
    selected_options: HashMap<(usize, String), SelectedOption>,
    note_inputs: HashMap<(usize, String), NoteDraft>,
    genui_drafts: HashMap<(usize, String), GenUiDraft>,
    expanded_previews: HashSet<(usize, String)>,
    collapsed_options: HashSet<(usize, String)>,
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

fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl State {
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
        let map_key = (session_ix, anchor);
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
                dirty: false,
            });
        if entry.digest != digest {
            entry.digest = digest;
            entry.values.clear();
            entry.inputs.clear();
        }
        entry.values.insert(key, value);
        entry.dirty = true;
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
        let map_key = (edit.session_ix, edit.anchor);
        self.live_review.armed.remove(&map_key);
        self.live_review.errors.remove(&map_key);
        let draft = self
            .live_review
            .genui_drafts
            .entry(map_key)
            .or_insert_with(|| GenUiDraft {
                digest: edit.digest.clone(),
                values: HashMap::new(),
                inputs: HashMap::new(),
                dirty: false,
            });
        if draft.digest != edit.digest {
            draft.digest = edit.digest;
            draft.values.clear();
            draft.inputs.clear();
        }
        if let Some(existing) = draft.inputs.get(&edit.key) {
            let input = existing.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let placeholder = edit.placeholder;
            let initial = edit.initial;
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(initial)
            });
            input.update(cx, |s, cx| s.focus(window, cx));
            draft.inputs.insert(edit.key, input);
        }
        draft.dirty = true;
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
            let Some(genui) = self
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
            if !genui.can_save || !genui.blocked_reasons.is_empty() {
                return;
            }
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            collect_state_map(&genui.fields, draft, cx)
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
            let Some(genui) = self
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
            if !genui.blocked_reasons.is_empty()
                || !genui
                    .submit_actions
                    .iter()
                    .any(|a| a.action_id == action_id && !a.disabled)
            {
                return;
            }
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            collect_answer_summary(&genui.fields, draft, self.theme.zh, cx)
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
            let Some(genui) = self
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
            if !genui.blocked_reasons.is_empty()
                || !genui
                    .submit_actions
                    .iter()
                    .any(|a| a.action_id == action_id && !a.disabled)
            {
                return;
            }
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            collect_state_map(&genui.fields, draft, cx)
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
                            review
                                .genui
                                .as_ref()
                                .is_some_and(|g| g.can_save && g.blocked_reasons.is_empty())
                                && state.is_some()
                        }
                        ReviewDecision::Submit => {
                            confirmed
                                && state.is_some()
                                && review.genui.as_ref().is_some_and(|g| {
                                    g.blocked_reasons.is_empty()
                                        && action_id.as_deref().is_some_and(|id| {
                                            g.submit_actions
                                                .iter()
                                                .any(|a| a.action_id == id && !a.disabled)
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
        let open_artifact_id = self.live_review.apply_response(id, token, result);
        if let Some(artifact_id) = open_artifact_id
            && self.active == id
        {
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
}
