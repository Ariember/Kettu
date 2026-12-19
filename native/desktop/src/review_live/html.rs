//! Tier-2 HTML/SVG/Canvas GenUI card gating, strict untrusted result validation,
//! and single-operation lifecycle state for isolated Windows WebView2 cards.
use std::collections::{BTreeMap, HashSet};

use gpui::Task;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Review, ReviewDecision, ReviewKind, ReviewStatus, ReviewUnsupported,
    genui::{GenUiCard, GenUiMode},
    is_valid_hex64,
};

pub(super) const MAX_WINDOW_RESULT_BYTES: usize = 128 * 1024;
pub(super) const MAX_OPEN_DOCUMENT_BYTES: usize = 1024 * 1024;
pub(super) const MAX_STATE_KEYS: usize = 64;
pub(super) const MAX_STATE_JSON_BYTES: usize = 32 * 1024;
pub(super) const MAX_ACTION_CHARS: usize = 64;
pub(super) const MAX_LABEL_CHARS: usize = 160;
pub(super) const MAX_SUMMARY_CHARS: usize = 300;
pub(super) const MAX_TEXT_VALUE_CHARS: usize = 4000;
pub(super) const MAX_LIST_ITEMS: usize = 64;
pub(super) const MAX_LIST_ITEM_CHARS: usize = 256;

/// Upper bound for complete, untruncated review in the native GPUI confirmation box.
/// Results exceeding this budget are rejected rather than silently truncated.
pub(super) const MAX_REVIEW_DISPLAY_CHARS: usize = 8192;
pub(super) const MAX_REVIEW_DISPLAY_ROWS: usize = 128;

pub(super) fn supports_html_window_platform() -> bool {
    cfg!(target_os = "windows")
}

pub(super) fn is_html_card_openable_for(
    review: &Review,
    genui: &GenUiCard,
    platform_supported: bool,
    live_ready: bool,
    remote_workspace: bool,
    has_anchor: bool,
) -> bool {
    if !platform_supported || !live_ready || remote_workspace || !has_anchor {
        return false;
    }
    if review.kind != ReviewKind::Genui || genui.mode != GenUiMode::Html {
        return false;
    }
    if !matches!(review.status, ReviewStatus::Pending | ReviewStatus::Info) {
        return false;
    }
    if !matches!(
        review.unsupported,
        None | Some(ReviewUnsupported::UnsupportedKind)
    ) {
        return false;
    }
    genui
        .blocked_reasons
        .iter()
        .all(|reason| reason == "html_mode_not_executed")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HtmlParseError {
    Invalid,
    TooLargeToReview,
}

impl HtmlParseError {
    pub(super) fn error_code(self) -> &'static str {
        match self {
            Self::Invalid => "html_result_invalid",
            Self::TooLargeToReview => "html_result_too_large",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HtmlSubmitAction {
    pub action: String,
    pub label: Option<String>,
    pub summary: Option<String>,
    pub state: Map<String, Value>,
    pub state_rows: Vec<(String, String)>,
    pub payload: Option<Map<String, Value>>,
    pub payload_rows: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HtmlPendingAction {
    Dismiss,
    Save {
        state: Map<String, Value>,
        state_rows: Vec<(String, String)>,
    },
    Submit(Box<HtmlSubmitAction>),
}

impl HtmlPendingAction {
    pub(super) fn decision(&self) -> ReviewDecision {
        match self {
            Self::Dismiss => ReviewDecision::Dismiss,
            Self::Save { .. } => ReviewDecision::Save,
            Self::Submit(_) => ReviewDecision::Submit,
        }
    }

    pub(super) fn to_result_json(&self) -> Value {
        match self {
            Self::Dismiss => json!({ "kind": "dismiss" }),
            Self::Save { state, .. } => json!({
                "kind": "save",
                "state": Value::Object(state.clone()),
            }),
            Self::Submit(submit) => {
                let mut obj = Map::new();
                obj.insert("kind".into(), json!("submit"));
                obj.insert("action".into(), json!(submit.action));
                if let Some(lbl) = &submit.label {
                    obj.insert("label".into(), json!(lbl));
                }
                if let Some(sum) = &submit.summary {
                    obj.insert("summary".into(), json!(sum));
                }
                obj.insert("state".into(), Value::Object(submit.state.clone()));
                if let Some(pay) = &submit.payload {
                    obj.insert("payload".into(), Value::Object(pay.clone()));
                }
                Value::Object(obj)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedWindowResult {
    Cancel,
    Action(HtmlPendingAction),
}

fn is_valid_genui_key(key: &str) -> bool {
    if key.is_empty() || key.len() > MAX_ACTION_CHARS {
        return false;
    }
    if matches!(key, "__proto__" | "constructor" | "prototype") {
        return false;
    }
    let bytes = key.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn contains_unsafe_display_char(s: &str, allow_newlines: bool) -> bool {
    s.chars().any(|c| {
        if matches!(
            c,
            '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
        ) {
            return true;
        }
        if c.is_control() {
            return !(allow_newlines && matches!(c, '\n' | '\r' | '\t'));
        }
        false
    })
}

struct ValidatedGenUiState {
    state: Map<String, Value>,
    rows: Vec<(String, String)>,
    display_chars: usize,
}

fn validate_genui_state(value: &Value) -> Result<ValidatedGenUiState, HtmlParseError> {
    let Some(obj) = value.as_object() else {
        return Err(HtmlParseError::Invalid);
    };
    if obj.len() > MAX_STATE_KEYS {
        return Err(HtmlParseError::TooLargeToReview);
    }
    let serialized_bytes = serde_json::to_vec(value)
        .map(|b| b.len())
        .map_err(|_| HtmlParseError::Invalid)?;
    if serialized_bytes > MAX_STATE_JSON_BYTES {
        return Err(HtmlParseError::TooLargeToReview);
    }

    let mut clean = Map::with_capacity(obj.len());
    let mut ordered = BTreeMap::new();
    let mut display_chars = 0usize;

    for (key, raw_val) in obj {
        if !is_valid_genui_key(key) {
            return Err(HtmlParseError::Invalid);
        }
        let formatted = match raw_val {
            Value::Null => "null".to_owned(),
            Value::Bool(b) => {
                if *b {
                    "true".to_owned()
                } else {
                    "false".to_owned()
                }
            }
            Value::Number(n) => {
                if !n.as_f64().is_some_and(f64::is_finite) {
                    return Err(HtmlParseError::Invalid);
                }
                n.to_string()
            }
            Value::String(s) => {
                if s.chars().count() > MAX_TEXT_VALUE_CHARS {
                    return Err(HtmlParseError::TooLargeToReview);
                }
                if contains_unsafe_display_char(s, true) {
                    return Err(HtmlParseError::Invalid);
                }
                s.clone()
            }
            Value::Array(items) => {
                if items.len() > MAX_LIST_ITEMS {
                    return Err(HtmlParseError::TooLargeToReview);
                }
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(HtmlParseError::Invalid);
                    };
                    if text.chars().count() > MAX_LIST_ITEM_CHARS {
                        return Err(HtmlParseError::TooLargeToReview);
                    }
                    if contains_unsafe_display_char(text, false) {
                        return Err(HtmlParseError::Invalid);
                    }
                }
                serde_json::to_string(items).map_err(|_| HtmlParseError::Invalid)?
            }
            Value::Object(_) => return Err(HtmlParseError::Invalid),
        };
        display_chars = display_chars
            .saturating_add(key.chars().count())
            .saturating_add(formatted.chars().count());
        clean.insert(key.clone(), raw_val.clone());
        ordered.insert(key.clone(), formatted);
    }

    let rows: Vec<(String, String)> = ordered.into_iter().collect();
    Ok(ValidatedGenUiState {
        state: clean,
        rows,
        display_chars,
    })
}

fn parse_optional_text(
    obj: &Map<String, Value>,
    field: &str,
    max_chars: usize,
) -> Result<Option<String>, HtmlParseError> {
    let Some(val) = obj.get(field) else {
        return Ok(None);
    };
    let Some(s) = val.as_str() else {
        return Err(HtmlParseError::Invalid);
    };
    if s.chars().count() > max_chars {
        return Err(HtmlParseError::TooLargeToReview);
    }
    if contains_unsafe_display_char(s, false) {
        return Err(HtmlParseError::Invalid);
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(super) fn parse_window_result(raw: &str) -> Result<ParsedWindowResult, HtmlParseError> {
    if raw.len() > MAX_WINDOW_RESULT_BYTES {
        return Err(HtmlParseError::TooLargeToReview);
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| HtmlParseError::Invalid)?;
    let Some(obj) = value.as_object() else {
        return Err(HtmlParseError::Invalid);
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return Err(HtmlParseError::Invalid);
    };

    match kind {
        "cancel" => {
            if obj.len() != 1 {
                return Err(HtmlParseError::Invalid);
            }
            Ok(ParsedWindowResult::Cancel)
        }
        "dismiss" => {
            if obj.len() != 1 {
                return Err(HtmlParseError::Invalid);
            }
            Ok(ParsedWindowResult::Action(HtmlPendingAction::Dismiss))
        }
        "save" => {
            if obj.keys().any(|k| !matches!(k.as_str(), "kind" | "state")) {
                return Err(HtmlParseError::Invalid);
            }
            let raw_state = obj.get("state").ok_or(HtmlParseError::Invalid)?;
            let validated = validate_genui_state(raw_state)?;
            if validated.rows.len() > MAX_REVIEW_DISPLAY_ROWS
                || validated.display_chars > MAX_REVIEW_DISPLAY_CHARS
            {
                return Err(HtmlParseError::TooLargeToReview);
            }
            Ok(ParsedWindowResult::Action(HtmlPendingAction::Save {
                state: validated.state,
                state_rows: validated.rows,
            }))
        }
        "submit" => {
            if obj.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "kind" | "action" | "label" | "summary" | "state" | "payload"
                )
            }) {
                return Err(HtmlParseError::Invalid);
            }
            let Some(action_raw) = obj.get("action").and_then(Value::as_str) else {
                return Err(HtmlParseError::Invalid);
            };
            if !is_valid_genui_key(action_raw) {
                return Err(HtmlParseError::Invalid);
            }
            let label = parse_optional_text(obj, "label", MAX_LABEL_CHARS)?;
            let summary = parse_optional_text(obj, "summary", MAX_SUMMARY_CHARS)?;
            let raw_state = obj.get("state").ok_or(HtmlParseError::Invalid)?;
            let validated_state = validate_genui_state(raw_state)?;
            let (payload, payload_rows, payload_chars) = if let Some(raw_pay) = obj.get("payload") {
                let validated_pay = validate_genui_state(raw_pay)?;
                (
                    Some(validated_pay.state),
                    validated_pay.rows,
                    validated_pay.display_chars,
                )
            } else {
                (None, Vec::new(), 0)
            };

            let total_rows = validated_state
                .rows
                .len()
                .saturating_add(payload_rows.len());
            let total_chars = action_raw
                .chars()
                .count()
                .saturating_add(label.as_ref().map_or(0, |s| s.chars().count()))
                .saturating_add(summary.as_ref().map_or(0, |s| s.chars().count()))
                .saturating_add(validated_state.display_chars)
                .saturating_add(payload_chars);
            if total_rows > MAX_REVIEW_DISPLAY_ROWS || total_chars > MAX_REVIEW_DISPLAY_CHARS {
                return Err(HtmlParseError::TooLargeToReview);
            }

            Ok(ParsedWindowResult::Action(HtmlPendingAction::Submit(
                Box::new(HtmlSubmitAction {
                    action: action_raw.to_owned(),
                    label,
                    summary,
                    state: validated_state.state,
                    state_rows: validated_state.rows,
                    payload,
                    payload_rows,
                }),
            )))
        }
        _ => Err(HtmlParseError::Invalid),
    }
}

/// Do not derive `Debug`: `document` and `bridge_token` are sensitive in-memory values.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OpenHtmlResponse {
    pub ok: bool,
    #[serde(default)]
    pub window: bool,
    pub anchor: String,
    pub digest: String,
    pub handle: String,
    pub document: String,
    pub bridge_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AnswerHtmlResponse {
    pub ok: bool,
    pub anchor: String,
    pub digest: String,
    pub decision: ReviewDecision,
}

pub(super) fn extract_cancel_target(row_id: usize, value: &Value) -> Option<HtmlCancelTarget> {
    let obj = value.as_object()?;
    let anchor = obj.get("anchor")?.as_str()?;
    let digest = obj.get("digest")?.as_str()?;
    let handle = obj.get("handle")?.as_str()?;
    if !is_valid_hex64(anchor) || !is_valid_hex64(digest) || !is_valid_hex64(handle) {
        return None;
    }
    Some(HtmlCancelTarget {
        row_id,
        anchor: anchor.to_owned(),
        digest: digest.to_owned(),
        handle: handle.to_owned(),
    })
}

pub(super) fn validate_open_html_response(
    resp: &OpenHtmlResponse,
    target: &HtmlTarget,
) -> Result<(), &'static str> {
    if !resp.ok || !resp.window || resp.anchor != target.anchor {
        return Err("request_failed");
    }
    if resp.digest != target.digest {
        return Err("conflict");
    }
    if !is_valid_hex64(&resp.handle)
        || !is_valid_hex64(&resp.bridge_token)
        || resp.document.is_empty()
        || resp.document.len() > MAX_OPEN_DOCUMENT_BYTES
    {
        return Err("request_failed");
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HtmlTarget {
    pub row_id: usize,
    pub anchor: String,
    pub digest: String,
}

impl HtmlTarget {
    pub(super) fn matches(&self, row_id: usize, anchor: &str, digest: &str) -> bool {
        self.row_id == row_id && self.anchor == anchor && self.digest == digest
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HtmlCancelTarget {
    pub row_id: usize,
    pub anchor: String,
    pub digest: String,
    pub handle: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HtmlCardView<'a> {
    Opening,
    WindowOpen,
    Confirming(&'a HtmlPendingAction),
    Answering(ReviewDecision),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum HtmlOpenTokenMatch {
    Active(HtmlTarget),
    Cancelled,
}

enum HtmlPhase<G> {
    Opening {
        token: u32,
        target: HtmlTarget,
    },
    WindowOpen {
        generation: u64,
        target: HtmlTarget,
        handle: String,
        _guard: G,
        _task: Option<Task<()>>,
    },
    Confirming {
        target: HtmlTarget,
        handle: String,
        action: Box<HtmlPendingAction>,
    },
    Answering {
        token: u32,
        target: HtmlTarget,
        decision: ReviewDecision,
    },
}

pub(super) struct HtmlState<G = super::html_window::WindowGuard> {
    next_generation: u64,
    phase: Option<HtmlPhase<G>>,
    cancelled_open_tokens: HashSet<u32>,
    cancel_tokens: HashSet<u32>,
}

impl<G> Default for HtmlState<G> {
    fn default() -> Self {
        Self {
            next_generation: 0,
            phase: None,
            cancelled_open_tokens: HashSet::new(),
            cancel_tokens: HashSet::new(),
        }
    }
}

impl<G> HtmlState<G> {
    pub(super) fn is_open_or_cancelled_token(&self, token: u32) -> bool {
        if token == 0 {
            return false;
        }
        self.cancelled_open_tokens.contains(&token)
            || matches!(self.phase, Some(HtmlPhase::Opening { token: t, .. }) if t == token)
    }

    pub(super) fn is_answer_token(&self, token: u32) -> bool {
        token != 0
            && matches!(self.phase, Some(HtmlPhase::Answering { token: t, .. }) if t == token)
    }

    pub(super) fn take_cancel_token(&mut self, token: u32) -> bool {
        token != 0 && self.cancel_tokens.remove(&token)
    }

    pub(super) fn record_cancel_token(&mut self, token: u32) {
        if token != 0 {
            self.cancel_tokens.insert(token);
        }
    }

    pub(super) fn has_active_blocking_op(&self) -> bool {
        matches!(
            self.phase,
            Some(
                HtmlPhase::Opening { .. }
                    | HtmlPhase::WindowOpen { .. }
                    | HtmlPhase::Answering { .. }
            )
        )
    }

    pub(super) fn has_other_active_blocking_op(
        &self,
        row_id: usize,
        anchor: Option<&str>,
        digest: &str,
    ) -> bool {
        let Some(phase) = self.phase.as_ref() else {
            return false;
        };
        let target = match phase {
            HtmlPhase::Opening { target, .. }
            | HtmlPhase::WindowOpen { target, .. }
            | HtmlPhase::Answering { target, .. } => target,
            HtmlPhase::Confirming { .. } => return false,
        };
        !anchor.is_some_and(|a| target.matches(row_id, a, digest))
    }

    pub(super) fn view_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<HtmlCardView<'_>> {
        match self.phase.as_ref()? {
            HtmlPhase::Opening { target, .. } if target.matches(row_id, anchor, digest) => {
                Some(HtmlCardView::Opening)
            }
            HtmlPhase::WindowOpen { target, .. } if target.matches(row_id, anchor, digest) => {
                Some(HtmlCardView::WindowOpen)
            }
            HtmlPhase::Confirming { target, action, .. }
                if target.matches(row_id, anchor, digest) =>
            {
                Some(HtmlCardView::Confirming(action.as_ref()))
            }
            HtmlPhase::Answering {
                target, decision, ..
            } if target.matches(row_id, anchor, digest) => Some(HtmlCardView::Answering(*decision)),
            _ => None,
        }
    }

    pub(super) fn active_cancellable_target(&self) -> Option<&HtmlTarget> {
        match self.phase.as_ref()? {
            HtmlPhase::Opening { target, .. }
            | HtmlPhase::WindowOpen { target, .. }
            | HtmlPhase::Confirming { target, .. } => Some(target),
            HtmlPhase::Answering { .. } => None,
        }
    }

    pub(super) fn begin_open(&mut self, token: u32, target: HtmlTarget) {
        self.phase = Some(HtmlPhase::Opening { token, target });
    }

    pub(super) fn take_open_token(&mut self, token: u32) -> Option<HtmlOpenTokenMatch> {
        if self.cancelled_open_tokens.remove(&token) {
            return Some(HtmlOpenTokenMatch::Cancelled);
        }
        if matches!(self.phase, Some(HtmlPhase::Opening { token: t, .. }) if t == token) {
            let Some(HtmlPhase::Opening { target, .. }) = self.phase.take() else {
                unreachable!();
            };
            return Some(HtmlOpenTokenMatch::Active(target));
        }
        None
    }

    pub(super) fn enter_window_open(
        &mut self,
        target: HtmlTarget,
        handle: String,
        guard: G,
        task: Option<Task<()>>,
    ) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let generation = self.next_generation;
        self.phase = Some(HtmlPhase::WindowOpen {
            generation,
            target,
            handle,
            _guard: guard,
            _task: task,
        });
        generation
    }

    pub(super) fn attach_window_task(&mut self, generation: u64, task: Task<()>) {
        if let Some(HtmlPhase::WindowOpen {
            generation: g,
            _task,
            ..
        }) = self.phase.as_mut()
            && *g == generation
        {
            *_task = Some(task);
        }
    }

    pub(super) fn take_window_open(&mut self, generation: u64) -> Option<(HtmlTarget, String)> {
        if matches!(
            self.phase,
            Some(HtmlPhase::WindowOpen { generation: g, .. }) if g == generation
        ) {
            let Some(HtmlPhase::WindowOpen { target, handle, .. }) = self.phase.take() else {
                unreachable!();
            };
            return Some((target, handle));
        }
        None
    }

    pub(super) fn enter_confirming(
        &mut self,
        target: HtmlTarget,
        handle: String,
        action: HtmlPendingAction,
    ) {
        self.phase = Some(HtmlPhase::Confirming {
            target,
            handle,
            action: Box::new(action),
        });
    }

    pub(super) fn take_confirming_matching(
        &mut self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<(HtmlTarget, String, HtmlPendingAction)> {
        if matches!(
            self.phase,
            Some(HtmlPhase::Confirming { ref target, .. })
                if target.matches(row_id, anchor, digest)
        ) {
            let Some(HtmlPhase::Confirming {
                target,
                handle,
                action,
            }) = self.phase.take()
            else {
                unreachable!();
            };
            return Some((target, handle, *action));
        }
        None
    }

    pub(super) fn begin_answering(
        &mut self,
        token: u32,
        target: HtmlTarget,
        decision: ReviewDecision,
    ) {
        self.phase = Some(HtmlPhase::Answering {
            token,
            target,
            decision,
        });
    }

    pub(super) fn take_answering(&mut self, token: u32) -> Option<(HtmlTarget, ReviewDecision)> {
        if matches!(self.phase, Some(HtmlPhase::Answering { token: t, .. }) if t == token) {
            let Some(HtmlPhase::Answering {
                target, decision, ..
            }) = self.phase.take()
            else {
                unreachable!();
            };
            return Some((target, decision));
        }
        None
    }

    pub(super) fn cancel_active(&mut self) -> Option<HtmlCancelTarget> {
        let should_clear = matches!(
            self.phase,
            Some(
                HtmlPhase::Opening { .. }
                    | HtmlPhase::WindowOpen { .. }
                    | HtmlPhase::Confirming { .. }
            )
        );
        if !should_clear {
            return None;
        }
        match self.phase.take()? {
            HtmlPhase::Opening { token, .. } => {
                self.cancelled_open_tokens.insert(token);
                None
            }
            HtmlPhase::WindowOpen { target, handle, .. }
            | HtmlPhase::Confirming { target, handle, .. } => Some(HtmlCancelTarget {
                row_id: target.row_id,
                anchor: target.anchor,
                digest: target.digest,
                handle,
            }),
            HtmlPhase::Answering { .. } => None,
        }
    }

    pub(super) fn cancel_active_for_row(&mut self, row_id: usize) -> Option<HtmlCancelTarget> {
        let matches_row = self
            .active_cancellable_target()
            .is_some_and(|t| t.row_id == row_id);
        if matches_row {
            self.cancel_active()
        } else {
            None
        }
    }

    pub(super) fn cancel_active_for_card(
        &mut self,
        row_id: usize,
        anchor: &str,
    ) -> Option<HtmlCancelTarget> {
        let matches_card = self
            .active_cancellable_target()
            .is_some_and(|t| t.row_id == row_id && t.anchor == anchor);
        if matches_card {
            self.cancel_active()
        } else {
            None
        }
    }

    pub(super) fn clear_all(&mut self) {
        self.phase = None;
        self.cancelled_open_tokens.clear();
        self.cancel_tokens.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use super::*;
    use crate::review_live::genui::GenUiInteraction;

    struct TestGuard(Arc<AtomicBool>);

    impl Drop for TestGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn html_review(
        status: ReviewStatus,
        unsupported: Option<ReviewUnsupported>,
        blocked: Vec<String>,
    ) -> (Review, GenUiCard) {
        let card = GenUiCard {
            mode: GenUiMode::Html,
            interaction: GenUiInteraction::Blocking,
            subtitle: None,
            tab_groups: Vec::new(),
            info_rows: Vec::new(),
            fields: Vec::new(),
            tables: Vec::new(),
            charts: Vec::new(),
            submit_actions: Vec::new(),
            can_save: false,
            blocked_reasons: blocked,
        };
        let review = Review {
            kind: ReviewKind::Genui,
            status,
            digest: hex('a'),
            risk: crate::review_live::ReviewRisk::Caution,
            op: Some("html".into()),
            version: None,
            summary: None,
            rows: Vec::new(),
            options: Vec::new(),
            preview: Some("Fallback".into()),
            warning: None,
            actions: Vec::new(),
            unsupported,
            genui: Some(card.clone()),
        };
        (review, card)
    }

    #[test]
    fn html_openable_allows_active_and_waiting_only_on_windows_local_live() {
        let (waiting, waiting_card) = html_review(
            ReviewStatus::Pending,
            Some(ReviewUnsupported::UnsupportedKind),
            vec!["html_mode_not_executed".into()],
        );
        let (active, active_card) = html_review(ReviewStatus::Info, None, Vec::new());

        assert!(is_html_card_openable_for(
            &waiting,
            &waiting_card,
            true,
            true,
            false,
            true
        ));
        assert!(is_html_card_openable_for(
            &active,
            &active_card,
            true,
            true,
            false,
            true
        ));

        // Non-Windows, demo/test-host, remote workspace, missing anchor -> fallback only.
        assert!(!is_html_card_openable_for(
            &waiting,
            &waiting_card,
            false,
            true,
            false,
            true
        ));
        assert!(!is_html_card_openable_for(
            &waiting,
            &waiting_card,
            true,
            false,
            false,
            true
        ));
        assert!(!is_html_card_openable_for(
            &waiting,
            &waiting_card,
            true,
            true,
            true,
            true
        ));
        assert!(!is_html_card_openable_for(
            &waiting,
            &waiting_card,
            true,
            true,
            false,
            false
        ));

        // Terminal states or real blockers degrade safely to fallback only.
        for terminal in [
            ReviewStatus::Applied,
            ReviewStatus::Declined,
            ReviewStatus::Expired,
            ReviewStatus::Ended,
            ReviewStatus::Failed,
        ] {
            let (rev, card) = html_review(terminal, None, Vec::new());
            assert!(!is_html_card_openable_for(
                &rev, &card, true, true, false, true
            ));
        }

        let (blocked_rev, blocked_card) =
            html_review(ReviewStatus::Pending, None, vec!["invalid_html".into()]);
        assert!(!is_html_card_openable_for(
            &blocked_rev,
            &blocked_card,
            true,
            true,
            false,
            true
        ));

        let (incomplete_rev, incomplete_card) = html_review(
            ReviewStatus::Pending,
            Some(ReviewUnsupported::IncompleteScope),
            Vec::new(),
        );
        assert!(!is_html_card_openable_for(
            &incomplete_rev,
            &incomplete_card,
            true,
            true,
            false,
            true
        ));
    }

    #[test]
    fn parse_window_result_validates_all_variants_and_rejects_oversized_or_dangerous_output() {
        assert_eq!(
            parse_window_result(r#"{"kind":"cancel"}"#),
            Ok(ParsedWindowResult::Cancel)
        );
        assert_eq!(
            parse_window_result(r#"{"kind":"dismiss"}"#),
            Ok(ParsedWindowResult::Action(HtmlPendingAction::Dismiss))
        );

        let save_raw = r#"{"kind":"save","state":{"count":3,"tags":["a","b"],"enabled":true}}"#;
        let Ok(ParsedWindowResult::Action(HtmlPendingAction::Save { state, state_rows })) =
            parse_window_result(save_raw)
        else {
            panic!("expected valid save result");
        };
        assert_eq!(state.get("count"), Some(&json!(3)));
        assert_eq!(
            state_rows,
            vec![
                ("count".into(), "3".into()),
                ("enabled".into(), "true".into()),
                ("tags".into(), r#"["a","b"]"#.into()),
            ]
        );

        let submit_raw = r#"{"kind":"submit","action":"apply_plan","label":"Apply","summary":"2 pods","state":{"env":"staging"},"payload":{"dryRun":false}}"#;
        let Ok(ParsedWindowResult::Action(action)) = parse_window_result(submit_raw) else {
            panic!("expected valid submit result");
        };
        assert_eq!(action.decision(), ReviewDecision::Submit);
        assert_eq!(
            action.to_result_json(),
            json!({
                "kind": "submit",
                "action": "apply_plan",
                "label": "Apply",
                "summary": "2 pods",
                "state": { "env": "staging" },
                "payload": { "dryRun": false }
            })
        );

        // Forbidden prototype keys, nested objects, unexpected fields, and bidi spoofing are rejected.
        assert_eq!(
            parse_window_result(r#"{"kind":"save","state":{"__proto__":"bad"}}"#),
            Err(HtmlParseError::Invalid)
        );
        assert_eq!(
            parse_window_result(r#"{"kind":"save","state":{"nested":{"a":1}}}"#),
            Err(HtmlParseError::Invalid)
        );
        assert_eq!(
            parse_window_result(r#"{"kind":"cancel","extra":1}"#),
            Err(HtmlParseError::Invalid)
        );
        assert_eq!(
            parse_window_result(
                "{\"kind\":\"submit\",\"action\":\"ok\",\"label\":\"\u{202E}evil\",\"state\":{}}"
            ),
            Err(HtmlParseError::Invalid)
        );

        // Oversized review payload is rejected explicitly rather than silently truncated.
        let mut big = Map::new();
        for i in 0..4 {
            big.insert(format!("k{i}"), Value::String("x".repeat(3000)));
        }
        let oversized = serde_json::to_string(&json!({ "kind": "save", "state": big })).unwrap();
        assert_eq!(
            parse_window_result(&oversized),
            Err(HtmlParseError::TooLargeToReview)
        );
    }

    #[test]
    fn html_state_drops_window_guard_immediately_on_cancel_conflict_and_stale_open() {
        let anchor = hex('1');
        let digest = hex('2');
        let handle = hex('3');
        let target = HtmlTarget {
            row_id: 0,
            anchor: anchor.clone(),
            digest: digest.clone(),
        };

        let mut state: HtmlState<TestGuard> = HtmlState::default();
        let dropped = Arc::new(AtomicBool::new(false));
        let generation = state.enter_window_open(
            target.clone(),
            handle.clone(),
            TestGuard(dropped.clone()),
            None,
        );
        assert!(!dropped.load(Ordering::SeqCst));
        assert_eq!(
            state.view_for(0, &anchor, &digest),
            Some(HtmlCardView::WindowOpen)
        );
        assert_eq!(state.view_for(0, &anchor, &hex('9')), None);
        assert_eq!(state.active_cancellable_target(), Some(&target));

        // Cancelling drops WindowGuard immediately and returns the server handle to cancelHtml.
        let cancel = state
            .cancel_active()
            .expect("cancel target returned for open window");
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(cancel.handle, handle);
        assert!(state.take_window_open(generation).is_none());

        // Cancelling an in-flight openHtml remembers the token so late responses never open a window.
        state.begin_open(77, target);
        assert!(state.cancel_active().is_none());
        assert!(state.is_open_or_cancelled_token(77));
        assert_eq!(
            state.take_open_token(77),
            Some(HtmlOpenTokenMatch::Cancelled)
        );
        assert!(!state.is_open_or_cancelled_token(77));
    }
}
