//! Rich persisted review-entry projection, legacy `#156` artifact link splitting,
//! settled URL elicitation helpers, and CommonMark fence-aware suggestion marker stripping.
//!
//! Matches `src/agent-host/threads/model.ts` (`settled`, `splitLinks`),
//! `src/agent-host/next-message-marker.ts` (`stripSuggestionMarker`),
//! `native/desktop/preview/authorization-url.ts`, and
//! `native/desktop/preview/review-entries.ts`.

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{
    ERR_INVALID_DATA, ERR_SNAPSHOT_FAILED, ERR_UNSUPPORTED, hex_lower, is_js_whitespace,
    json_safe_nonneg_i64, trim_js, utf16_len,
};

const MAX_TITLE_CHARS: usize = 160;
const MAX_SUMMARY_CHARS: usize = 240;
const MAX_LABEL_CHARS: usize = 80;
const MAX_VALUE_CHARS: usize = 320;
const MAX_WARNING_CHARS: usize = 260;
const MAX_MEMORY_PREVIEW_CHARS: usize = 8_000;
const MAX_CHANNEL_PREVIEW_CHARS: usize = 8_000;
const MAX_SCOPE_ITEMS: usize = 16;
const MAX_PROJECT_MCP_ITEMS: usize = 20;
const MAX_PROJECT_FILES: usize = 10;
const FROM_HANDOFF_MAX_FILES: usize = 12;
const MAX_AUTHORIZATION_SERVER_CHARS: usize = 120;
const MAX_BROWSER_URL_CHARS: usize = 16_384;
const MAX_MARKER_BODY_CHARS: usize = 2048;

// ---------------------------------------------------------------------------
// Legacy #156 inline tool artifact link splitting (threads/model.ts::splitLinks)
// ---------------------------------------------------------------------------

pub(super) fn split_legacy_tool_artifact_link(entry: &Value) -> Vec<Value> {
    let Some(obj) = entry.as_object() else {
        return vec![entry.clone()];
    };
    if obj.get("kind").and_then(Value::as_str) != Some("tool") || !obj.contains_key("artifact") {
        return vec![entry.clone()];
    }
    let mut tool = obj.clone();
    let link = tool.remove("artifact");
    let mut out = Vec::with_capacity(2);
    out.push(Value::Object(tool));

    if let Some(lo) = link.as_ref().and_then(Value::as_object) {
        if let (Some(art_id), Some(title), Some(action), Some(entry_id)) = (
            lo.get("id").and_then(Value::as_str),
            lo.get("title").and_then(Value::as_str),
            lo.get("action").and_then(Value::as_str),
            obj.get("id").and_then(Value::as_str),
        ) {
            if matches!(action, "create" | "update" | "restore" | "delete") {
                let version = if action == "delete" {
                    Value::Null
                } else {
                    lo.get("version")
                        .filter(|v| v.is_number())
                        .cloned()
                        .unwrap_or(Value::Null)
                };
                out.push(json!({
                    "kind": "artifact",
                    "id": format!("a:{entry_id}"),
                    "artifactId": art_id,
                    "title": title,
                    "action": action,
                    "version": version,
                    "writes": 1,
                    "after": entry_id,
                }));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Fence-aware `<!--kettu-next: ...-->` stripper (next-message-marker.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum FenceStage {
    Prefix,
    ListDigits,
    ListSpace,
    FenceChars,
    Info,
    CloseTail,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerStage {
    Idle,
    Leading,
    Prefix,
    Body,
    After,
    DiscardLine,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefixStep {
    Open,
    Ws1,
    Keyword,
    Ws2,
}

struct OpenFence {
    ch: char,
    length: usize,
    max_close_indent: usize,
    blockquote_depth: usize,
}

struct SuggestionStripper {
    fence: Option<OpenFence>,
    line_stage: FenceStage,
    line_col: usize,
    line_spaces: usize,
    line_blockquotes: usize,
    line_after_bq: bool,
    line_list_col: usize,
    line_list_digits: usize,
    line_fence_char: char,
    line_fence_len: usize,

    inline_code_len: usize,
    backtick_run: usize,
    escape_next: bool,

    stage: MarkerStage,
    hold: String,
    same_line: bool,
    leading_ready: bool,
    prefix_step: PrefixStep,
    open_index: usize,
    keyword_index: usize,
    marker_start: usize,
    marker_body_start: usize,
    marker_end: usize,
    after_line_break: Option<usize>,
}

const OPEN_TAG_BYTES: &[u8] = b"<!--";
const KEYWORD_BYTES: &[u8] = b"kettu-next";
const MAX_IN_FENCE_LEADING: usize = 256;
const MAX_IN_FENCE_AFTER: usize = 256;

impl SuggestionStripper {
    fn new() -> Self {
        Self {
            fence: None,
            line_stage: FenceStage::Prefix,
            line_col: 0,
            line_spaces: 0,
            line_blockquotes: 0,
            line_after_bq: false,
            line_list_col: 0,
            line_list_digits: 0,
            line_fence_char: '`',
            line_fence_len: 0,
            inline_code_len: 0,
            backtick_run: 0,
            escape_next: false,
            stage: MarkerStage::Leading,
            hold: String::new(),
            same_line: false,
            leading_ready: true,
            prefix_step: PrefixStep::Open,
            open_index: 0,
            keyword_index: 0,
            marker_start: 0,
            marker_body_start: 0,
            marker_end: 0,
            after_line_break: None,
        }
    }

    fn reset_line_fence_state(&mut self) {
        self.line_stage = FenceStage::Prefix;
        self.line_col = 0;
        self.line_spaces = 0;
        self.line_blockquotes = 0;
        self.line_after_bq = false;
        self.line_list_col = 0;
        self.line_list_digits = 0;
        self.line_fence_len = 0;
    }

    fn reset_inline_code_state(&mut self) {
        self.inline_code_len = 0;
        self.backtick_run = 0;
        self.escape_next = false;
    }

    fn finish_backtick_run(&mut self) {
        if self.backtick_run == 0 {
            return;
        }
        if self.inline_code_len == 0 {
            self.inline_code_len = self.backtick_run;
        } else if self.backtick_run == self.inline_code_len {
            self.inline_code_len = 0;
        }
        self.backtick_run = 0;
    }

    fn feed_inline_code_char(&mut self, ch: char, in_fence: bool) {
        if in_fence || ch == '\n' || ch == '\r' {
            self.reset_inline_code_state();
            return;
        }
        if matches!(self.stage, MarkerStage::Body | MarkerStage::DiscardLine) {
            return;
        }
        if ch == '`' {
            if self.inline_code_len == 0 && self.backtick_run == 0 && self.escape_next {
                self.escape_next = false;
                return;
            }
            self.escape_next = false;
            self.backtick_run += 1;
            return;
        }
        self.finish_backtick_run();
        if ch == '\\' && self.inline_code_len == 0 {
            self.escape_next = !self.escape_next;
        } else {
            self.escape_next = false;
        }
    }

    fn reset_marker_to_idle(&mut self) {
        self.stage = MarkerStage::Idle;
        self.hold.clear();
        self.same_line = false;
        self.leading_ready = false;
        self.prefix_step = PrefixStep::Open;
        self.open_index = 0;
        self.keyword_index = 0;
        self.marker_start = 0;
        self.marker_body_start = 0;
        self.marker_end = 0;
        self.after_line_break = None;
    }

    fn feed_fence_char(&mut self, ch: char) {
        if ch == '\n' {
            if self.fence.is_none() {
                if self.line_stage == FenceStage::Info
                    || (self.line_stage == FenceStage::FenceChars && self.line_fence_len >= 3)
                {
                    self.fence = Some(OpenFence {
                        ch: self.line_fence_char,
                        length: self.line_fence_len,
                        max_close_indent: self.line_list_col + 3,
                        blockquote_depth: self.line_blockquotes,
                    });
                }
            } else if let Some(ref f) = self.fence {
                if self.line_blockquotes == f.blockquote_depth
                    && (self.line_stage == FenceStage::CloseTail
                        || (self.line_stage == FenceStage::FenceChars
                            && self.line_fence_char == f.ch
                            && self.line_fence_len >= f.length))
                {
                    self.fence = None;
                }
            }
            self.reset_line_fence_state();
            return;
        }

        match self.line_stage {
            FenceStage::Prefix => match ch {
                ' ' => {
                    if self.line_after_bq {
                        self.line_after_bq = false;
                        return;
                    }
                    self.line_col += 1;
                    self.line_spaces += 1;
                    let max_indent = self.fence.as_ref().map_or(3, |f| f.max_close_indent);
                    if self.line_spaces > max_indent {
                        self.line_stage = FenceStage::Other;
                    }
                }
                '\t' => {
                    let width = 4 - (self.line_col % 4);
                    if self.line_after_bq {
                        self.line_after_bq = false;
                        self.line_col += width - 1;
                        self.line_spaces += width - 1;
                    } else {
                        self.line_col += width;
                        self.line_spaces += width;
                    }
                    let max_indent = self.fence.as_ref().map_or(3, |f| f.max_close_indent);
                    if self.line_spaces > max_indent {
                        self.line_stage = FenceStage::Other;
                    }
                }
                '>' if self.line_spaces <= 3
                    && self
                        .fence
                        .as_ref()
                        .is_none_or(|f| self.line_blockquotes < f.blockquote_depth) =>
                {
                    self.line_blockquotes += 1;
                    self.line_col = 0;
                    self.line_list_col = 0;
                    self.line_spaces = 0;
                    self.line_after_bq = true;
                }
                '-' | '*' | '+' if self.fence.is_none() => {
                    self.line_after_bq = false;
                    self.line_col += 1;
                    self.line_stage = FenceStage::ListSpace;
                }
                '0'..='9' if self.fence.is_none() => {
                    self.line_after_bq = false;
                    self.line_col += 1;
                    self.line_list_digits = 1;
                    self.line_stage = FenceStage::ListDigits;
                }
                '`' | '~' => {
                    self.line_after_bq = false;
                    self.line_fence_char = ch;
                    self.line_fence_len = 1;
                    self.line_stage = FenceStage::FenceChars;
                }
                _ => {
                    self.line_after_bq = false;
                    self.line_stage = FenceStage::Other;
                }
            },
            FenceStage::ListDigits => {
                if ch.is_ascii_digit() && self.line_list_digits < 9 {
                    self.line_col += 1;
                    self.line_list_digits += 1;
                } else if ch == '.' || ch == ')' {
                    self.line_col += 1;
                    self.line_stage = FenceStage::ListSpace;
                } else {
                    self.line_stage = FenceStage::Other;
                }
            }
            FenceStage::ListSpace => {
                if ch == ' ' || ch == '\t' {
                    let width = if ch == '\t' {
                        4 - (self.line_col % 4)
                    } else {
                        1
                    };
                    self.line_col += width;
                    self.line_list_col = self.line_col;
                    self.line_spaces = 0;
                    self.line_stage = FenceStage::Prefix;
                } else {
                    self.line_stage = FenceStage::Other;
                }
            }
            FenceStage::FenceChars => {
                if ch == self.line_fence_char {
                    self.line_fence_len += 1;
                } else if self.fence.is_none() {
                    self.line_stage = if self.line_fence_len >= 3 {
                        FenceStage::Info
                    } else {
                        FenceStage::Other
                    };
                } else if let Some(ref f) = self.fence {
                    if self.line_fence_char == f.ch
                        && self.line_fence_len >= f.length
                        && matches!(ch, ' ' | '\t' | '\r')
                    {
                        self.line_stage = FenceStage::CloseTail;
                    } else {
                        self.line_stage = FenceStage::Other;
                    }
                }
            }
            FenceStage::Info => {
                if self.line_fence_char == '`' && ch == '`' {
                    self.line_stage = FenceStage::Other;
                }
            }
            FenceStage::CloseTail => {
                if !matches!(ch, ' ' | '\t' | '\r') {
                    self.line_stage = FenceStage::Other;
                }
            }
            FenceStage::Other => {}
        }
    }

    fn advance_prefix(&mut self, ch: char) -> bool {
        match self.prefix_step {
            PrefixStep::Open => {
                if ch.is_ascii() && ch as u8 == OPEN_TAG_BYTES[self.open_index] {
                    self.hold.push(ch);
                    self.open_index += 1;
                    if self.open_index == OPEN_TAG_BYTES.len() {
                        self.prefix_step = PrefixStep::Ws1;
                    }
                    true
                } else {
                    false
                }
            }
            PrefixStep::Ws1 => {
                if ch == ' ' || ch == '\t' {
                    self.hold.push(ch);
                    true
                } else if ch.is_ascii() && ch.to_ascii_lowercase() as u8 == KEYWORD_BYTES[0] {
                    self.hold.push(ch);
                    self.prefix_step = PrefixStep::Keyword;
                    self.keyword_index = 1;
                    true
                } else {
                    false
                }
            }
            PrefixStep::Keyword => {
                if ch.is_ascii()
                    && ch.to_ascii_lowercase() as u8 == KEYWORD_BYTES[self.keyword_index]
                {
                    self.hold.push(ch);
                    self.keyword_index += 1;
                    if self.keyword_index == KEYWORD_BYTES.len() {
                        self.prefix_step = PrefixStep::Ws2;
                    }
                    true
                } else {
                    false
                }
            }
            PrefixStep::Ws2 => {
                if ch == ' ' || ch == '\t' {
                    self.hold.push(ch);
                    true
                } else if ch == ':' || ch == '\u{ff1a}' {
                    self.hold.push(ch);
                    self.marker_body_start = self.hold.len();
                    self.stage = MarkerStage::Body;
                    true
                } else {
                    false
                }
            }
        }
    }

    fn trim_in_fence_leading(&mut self) -> String {
        if utf16_len(&self.hold) <= MAX_IN_FENCE_LEADING {
            return String::new();
        }
        if let Some(last_nl) = self.hold.rfind('\n') {
            if last_nl > 0 {
                let cut = if self.hold.as_bytes()[last_nl - 1] == b'\r' {
                    last_nl - 1
                } else {
                    last_nl
                };
                if cut > 0 {
                    let flushed = self.hold[..cut].to_owned();
                    self.hold = self.hold[cut..].to_owned();
                    if utf16_len(&self.hold) <= MAX_IN_FENCE_LEADING {
                        return flushed;
                    }
                    let rest = std::mem::take(&mut self.hold);
                    self.reset_marker_to_idle();
                    return flushed + &rest;
                }
            }
        }
        let flushed = std::mem::take(&mut self.hold);
        self.reset_marker_to_idle();
        flushed
    }

    fn trim_in_fence_after(&mut self) -> String {
        if utf16_len(&self.hold[self.marker_end..]) <= MAX_IN_FENCE_AFTER {
            return String::new();
        }
        if let Some(brk) = self.after_line_break {
            let flushed = self.hold[..brk].to_owned();
            let tail = self.hold[brk..].to_owned();
            self.reset_marker_to_idle();
            self.stage = MarkerStage::Leading;
            self.leading_ready = !tail.ends_with('\r');
            self.hold = tail;
            let extra = self.trim_in_fence_leading();
            return flushed + &extra;
        }
        let flushed = std::mem::take(&mut self.hold);
        self.reset_marker_to_idle();
        flushed
    }

    fn has_cr_after_last_nl(s: &str) -> bool {
        let start = s.rfind('\n').map_or(0, |i| i + 1);
        s[start..].contains('\r')
    }

    fn process_char(&mut self, ch: char, in_fence: bool, in_inline_code: bool) -> String {
        match self.stage {
            MarkerStage::Idle => {
                if ch == '\n' {
                    self.stage = MarkerStage::Leading;
                    self.same_line = false;
                    self.hold.clear();
                    self.hold.push('\n');
                    self.leading_ready = true;
                    return String::new();
                }
                if ch == '\r' {
                    self.stage = MarkerStage::Leading;
                    self.same_line = false;
                    self.hold.clear();
                    self.hold.push('\r');
                    self.leading_ready = false;
                    return String::new();
                }
                if !in_fence && !in_inline_code {
                    if ch == ' ' || ch == '\t' {
                        self.stage = MarkerStage::Leading;
                        self.same_line = true;
                        self.hold.clear();
                        self.hold.push(ch);
                        self.leading_ready = true;
                        return String::new();
                    }
                    if ch == '<' {
                        self.stage = MarkerStage::Prefix;
                        self.same_line = true;
                        self.hold.clear();
                        self.hold.push('<');
                        self.marker_start = 0;
                        self.prefix_step = PrefixStep::Open;
                        self.open_index = 1;
                        return String::new();
                    }
                }
                ch.to_string()
            }
            MarkerStage::Leading => {
                if ch == '\n' {
                    if self.same_line {
                        let flushed = std::mem::take(&mut self.hold);
                        self.same_line = false;
                        self.hold.push('\n');
                        self.leading_ready = true;
                        return flushed;
                    }
                    self.hold.push('\n');
                    self.leading_ready = true;
                    return if in_fence {
                        self.trim_in_fence_leading()
                    } else {
                        String::new()
                    };
                }
                if ch == '\r' {
                    if self.same_line {
                        let flushed = std::mem::take(&mut self.hold);
                        self.same_line = false;
                        self.hold.push('\r');
                        self.leading_ready = false;
                        return flushed;
                    }
                    if self.hold.ends_with('\r') {
                        let flushed = std::mem::take(&mut self.hold);
                        self.hold.push('\r');
                        self.leading_ready = false;
                        return flushed;
                    }
                    self.hold.push('\r');
                    self.leading_ready = false;
                    return if in_fence {
                        self.trim_in_fence_leading()
                    } else {
                        String::new()
                    };
                }
                if self.leading_ready && (ch == ' ' || ch == '\t') {
                    self.hold.push(ch);
                    return if in_fence {
                        self.trim_in_fence_leading()
                    } else {
                        String::new()
                    };
                }
                if self.leading_ready && !in_inline_code && ch == '<' {
                    self.marker_start = self.hold.len();
                    self.hold.push('<');
                    self.stage = MarkerStage::Prefix;
                    self.prefix_step = PrefixStep::Open;
                    self.open_index = 1;
                    return String::new();
                }
                let flushed = std::mem::take(&mut self.hold);
                self.reset_marker_to_idle();
                flushed + &self.process_char(ch, in_fence, in_inline_code)
            }
            MarkerStage::Prefix => {
                if self.advance_prefix(ch) {
                    return String::new();
                }
                let flushed = std::mem::take(&mut self.hold);
                self.reset_marker_to_idle();
                flushed + &self.process_char(ch, in_fence, in_inline_code)
            }
            MarkerStage::Body => {
                if ch == '\n' || ch == '\r' {
                    if in_fence {
                        let flushed = std::mem::take(&mut self.hold);
                        self.reset_marker_to_idle();
                        self.stage = MarkerStage::Leading;
                        self.hold.push(ch);
                        self.leading_ready = ch == '\n';
                        return flushed;
                    }
                    self.reset_marker_to_idle();
                    self.stage = MarkerStage::Leading;
                    self.hold.push(ch);
                    self.leading_ready = ch == '\n';
                    return String::new();
                }
                self.hold.push(ch);
                if self.hold.len() - self.marker_body_start >= 3 && self.hold.ends_with("-->") {
                    self.marker_end = self.hold.len();
                    self.after_line_break = None;
                    self.stage = MarkerStage::After;
                    return String::new();
                }
                if utf16_len(&self.hold[self.marker_body_start..]) > MAX_MARKER_BODY_CHARS {
                    if in_fence {
                        let flushed = std::mem::take(&mut self.hold);
                        self.reset_marker_to_idle();
                        return flushed;
                    }
                    self.hold.clear();
                    self.stage = MarkerStage::DiscardLine;
                }
                String::new()
            }
            MarkerStage::DiscardLine => {
                if ch == '\n' || ch == '\r' {
                    self.stage = MarkerStage::Leading;
                    self.same_line = false;
                    self.hold.clear();
                    self.hold.push(ch);
                    self.leading_ready = ch == '\n';
                }
                String::new()
            }
            MarkerStage::After => {
                if ch == ' ' || ch == '\t' || ch == '\r' {
                    self.hold.push(ch);
                    return if in_fence {
                        self.trim_in_fence_after()
                    } else {
                        String::new()
                    };
                }
                if ch == '\n' {
                    if self.after_line_break.is_none() {
                        self.after_line_break = Some(
                            if self.hold.len() > self.marker_end && self.hold.ends_with('\r') {
                                self.hold.len() - 1
                            } else {
                                self.hold.len()
                            },
                        );
                    }
                    self.hold.push('\n');
                    return if in_fence {
                        self.trim_in_fence_after()
                    } else {
                        String::new()
                    };
                }
                if in_fence {
                    if let Some(brk) = self.after_line_break {
                        let flushed = self.hold[..brk].to_owned();
                        let tail = self.hold[brk..].to_owned();
                        self.reset_marker_to_idle();
                        self.stage = MarkerStage::Leading;
                        self.leading_ready = !Self::has_cr_after_last_nl(&tail);
                        self.hold = tail;
                        return flushed + &self.process_char(ch, in_fence, in_inline_code);
                    }
                    let flushed = std::mem::take(&mut self.hold);
                    self.reset_marker_to_idle();
                    return flushed + &self.process_char(ch, in_fence, in_inline_code);
                }

                let was_same_line = self.same_line;
                let leading = self.hold[..self.marker_start].to_owned();
                if let Some(brk) = self.after_line_break {
                    let tail = &self.hold[brk..];
                    let kept_leading = if was_same_line {
                        tail.to_owned()
                    } else {
                        let leading_prefix = leading.rfind('\n').map_or("", |i| &leading[..=i]);
                        let tail_after = tail
                            .strip_prefix("\r\n")
                            .or_else(|| tail.strip_prefix('\n'))
                            .unwrap_or(tail);
                        format!("{leading_prefix}{tail_after}")
                    };
                    self.reset_marker_to_idle();
                    self.stage = MarkerStage::Leading;
                    self.same_line = false;
                    self.leading_ready = !Self::has_cr_after_last_nl(&kept_leading);
                    self.hold = kept_leading;
                    return self.process_char(ch, in_fence, in_inline_code);
                }
                if was_same_line {
                    let after = self.hold[self.marker_end..].to_owned();
                    let kept_leading = if !leading.is_empty() { leading } else { after };
                    self.reset_marker_to_idle();
                    if !kept_leading.is_empty() {
                        let has_cr = kept_leading.contains('\r');
                        self.stage = MarkerStage::Leading;
                        self.same_line = !has_cr;
                        self.leading_ready = !has_cr;
                        self.hold = kept_leading;
                    }
                    return self.process_char(ch, in_fence, in_inline_code);
                }
                self.reset_marker_to_idle();
                self.stage = MarkerStage::Leading;
                self.same_line = false;
                self.leading_ready = !Self::has_cr_after_last_nl(&leading);
                self.hold = leading;
                self.process_char(ch, in_fence, in_inline_code)
            }
        }
    }

    fn finish(self) -> String {
        let in_fence = self.fence.is_some();
        match self.stage {
            MarkerStage::After => String::new(),
            MarkerStage::Body | MarkerStage::DiscardLine => {
                if in_fence {
                    self.hold
                } else {
                    String::new()
                }
            }
            MarkerStage::Prefix => {
                if !in_fence && matches!(self.prefix_step, PrefixStep::Keyword | PrefixStep::Ws2) {
                    String::new()
                } else {
                    self.hold
                }
            }
            MarkerStage::Leading => self.hold,
            MarkerStage::Idle => String::new(),
        }
    }
}

pub(super) fn strip_suggestion_marker(markdown: &str) -> String {
    if !markdown.contains("<!--") {
        return markdown.to_owned();
    }
    let mut stripper = SuggestionStripper::new();
    let mut out = String::with_capacity(markdown.len());
    for ch in markdown.chars() {
        stripper.feed_fence_char(ch);
        let in_fence = stripper.fence.is_some();
        stripper.feed_inline_code_char(ch, in_fence);
        let in_inline_code =
            stripper.inline_code_len > 0 || stripper.line_stage == FenceStage::Info;
        let emitted = stripper.process_char(ch, in_fence, in_inline_code);
        out.push_str(&emitted);
    }
    out.push_str(&stripper.finish());
    out
}

// ---------------------------------------------------------------------------
// Settled URL elicitation sanitization (authorization-url.ts & protocol.ts)
// ---------------------------------------------------------------------------

fn has_unsafe_url_chars(s: &str) -> bool {
    s.chars().any(|ch| {
        let c = ch as u32;
        c <= 0x20
            || c == 0x7f
            || (0x80..=0x9f).contains(&c)
            || (0x202a..=0x202e).contains(&c)
            || (0x2066..=0x2069).contains(&c)
    })
}

fn is_private_host_suffix(host: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "localhost",
        "local",
        "internal",
        "localdomain",
        "home.arpa",
        "in-addr.arpa",
        "ip6.arpa",
    ];
    SUFFIXES
        .iter()
        .any(|suf| host == *suf || host.ends_with(&format!(".{suf}")))
}

fn is_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (a == 100 && (64..=127).contains(&b)) // CGNAT
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

fn is_public_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let segs = ip.segments();
    // Unique local fc00::/7, link-local fe80::/10, documentation 2001:db8::/32, mapped IPv4.
    if (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        || ip.to_ipv4_mapped().is_some()
    {
        return false;
    }
    true
}

/// Extracts a safe `scheme://host[:port]` origin from an authorization URL, matching
/// `authorizationOrigin` in `native/desktop/preview/authorization-url.ts`.
pub(in crate::desktop) fn authorization_origin(target: &str) -> Option<String> {
    if target.is_empty()
        || utf16_len(target) > MAX_BROWSER_URL_CHARS
        || has_unsafe_url_chars(target)
    {
        return None;
    }
    let scheme_end = target.find("://")?;
    let scheme = target[..scheme_end].to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let after = &target[scheme_end + 3..];
    let auth_end = after
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(after.len());
    let authority = &after[..auth_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }

    let (raw_host, port_str): (&str, Option<&str>) =
        if let Some(after_open) = authority.strip_prefix('[') {
            let close = after_open.find(']')?;
            let host = &authority[..=close + 1];
            let rest = &after_open[close + 1..];
            let port = if rest.is_empty() {
                None
            } else if let Some(p) = rest.strip_prefix(':') {
                Some(p)
            } else {
                return None;
            };
            (host, port)
        } else if let Some(colon) = authority.rfind(':') {
            (&authority[..colon], Some(&authority[colon + 1..]))
        } else {
            (authority, None)
        };

    if raw_host.is_empty() {
        return None;
    }

    let port: Option<u16> = match port_str {
        None | Some("") => None,
        Some(p) => {
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            Some(parsed)
        }
    };

    let host_lower = raw_host.to_ascii_lowercase();
    let legal_loopback =
        host_lower == "localhost" || host_lower == "127.0.0.1" || host_lower == "[::1]";

    if scheme == "http" && !legal_loopback {
        return None;
    }

    let canonical_host = if legal_loopback {
        host_lower
    } else if host_lower.starts_with('[') && host_lower.ends_with(']') {
        let inner = &host_lower[1..host_lower.len() - 1];
        let ip: std::net::Ipv6Addr = inner.parse().ok()?;
        if !is_public_ipv6(ip) {
            return None;
        }
        format!("[{ip}]")
    } else if let Ok(ip) = host_lower.parse::<std::net::Ipv4Addr>() {
        if !is_public_ipv4(ip) {
            return None;
        }
        ip.to_string()
    } else {
        let trimmed_dot = host_lower.strip_suffix('.').unwrap_or(&host_lower);
        if !trimmed_dot.contains('.')
            || is_private_host_suffix(trimmed_dot)
            || !trimmed_dot
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
            || trimmed_dot.contains("..")
            || trimmed_dot.starts_with('.')
        {
            return None;
        }
        host_lower
    };

    let default_port = if scheme == "https" { 443 } else { 80 };
    let origin = match port {
        Some(p) if p != default_port => format!("{scheme}://{canonical_host}:{p}"),
        _ => format!("{scheme}://{canonical_host}"),
    };
    Some(origin)
}

fn is_scoped_package_server(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('@') else {
        return false;
    };
    let Some((scope, pkg)) = rest.split_once('/') else {
        return false;
    };
    if pkg.contains('/') {
        return false;
    }
    let valid_part = |p: &str| {
        !p.is_empty()
            && p.len() <= 64
            && p.as_bytes()[0].is_ascii_alphanumeric()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    valid_part(scope) && valid_part(pkg)
}

fn has_percent_encoding(s: &str) -> bool {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(2) {
        if b[i] == b'%' && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            return true;
        }
    }
    false
}

fn has_url_scheme_token(s: &str) -> bool {
    for token in s.split_whitespace() {
        if let Some(colon) = token.find(':') {
            let scheme = &token[..colon];
            let after = &token[colon + 1..];
            if !scheme.is_empty()
                && !after.is_empty()
                && scheme.as_bytes()[0].is_ascii_alphabetic()
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
            {
                return true;
            }
        }
    }
    false
}

/// Mirrors `sanitizeAuthorizationServer` in `native/desktop/preview/protocol.ts`.
pub(in crate::desktop) fn sanitize_authorization_server(raw: Option<&str>) -> Option<String> {
    let value = raw?;
    if utf16_len(value) > 10_000 || trim_js(value).is_empty() || value.contains('\0') {
        return None;
    }
    let mut clean = String::with_capacity(value.len());
    let mut in_space = false;
    for ch in value.chars() {
        if matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            continue;
        }
        if ch.is_control() || is_js_whitespace(ch) {
            if !in_space && !clean.is_empty() {
                clean.push(' ');
                in_space = true;
            }
        } else {
            clean.push(ch);
            in_space = false;
        }
    }
    while clean.ends_with(' ') {
        clean.pop();
    }
    if clean.is_empty() || clean.chars().count() > MAX_AUTHORIZATION_SERVER_CHARS {
        return None;
    }
    if clean.contains('?')
        || clean.contains('#')
        || clean.contains('\\')
        || clean.contains("..")
        || clean.contains('=')
        || has_percent_encoding(&clean)
    {
        return None;
    }
    if let Some(idx) = clean.find("://") {
        let origin = authorization_origin(&clean)?;
        let after_scheme = &clean[idx + 3..];
        if after_scheme.contains('/') {
            return None;
        }
        return Some(origin);
    }
    if clean.contains('/') {
        return is_scoped_package_server(&clean).then_some(clean);
    }
    if clean.contains('@') || has_url_scheme_token(&clean) {
        return None;
    }
    Some(clean)
}

// ---------------------------------------------------------------------------
// Shared review sanitization & digest helpers (review-entries.ts)
// ---------------------------------------------------------------------------

fn clip_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let prefix: String = chars[..max_chars].iter().collect();
    format!("{}\u{2026}", prefix.trim_end_matches(is_js_whitespace))
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_prefixed_secret_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn starts_with_ascii_ci(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn mask_url_creds(text: &str) -> String {
    if !text.contains('@') || !text.contains("://") {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        let at_word_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
        let scheme_len = if at_word_boundary && starts_with_ascii_ci(rest, "https://") {
            Some(8)
        } else if at_word_boundary && starts_with_ascii_ci(rest, "http://") {
            Some(7)
        } else {
            None
        };
        if let Some(slen) = scheme_len {
            let mut at_pos = None;
            for (rel, ch) in text[i + slen..].char_indices() {
                if ch == '@' {
                    if rel > 0 {
                        at_pos = Some(i + slen + rel);
                    }
                    break;
                }
                if ch == '/' || is_js_whitespace(ch) {
                    break;
                }
            }
            if let Some(at_idx) = at_pos {
                out.push_str(&text[i..i + slen]);
                out.push_str("[redacted]@");
                i = at_idx + 1;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn consume_js_ws(s: &str) -> usize {
    let mut n = 0usize;
    for ch in s.chars() {
        if is_js_whitespace(ch) {
            n += ch.len_utf8();
        } else {
            break;
        }
    }
    n
}

fn consume_non_js_ws(s: &str) -> usize {
    let mut n = 0usize;
    for ch in s.chars() {
        if is_js_whitespace(ch) {
            break;
        }
        n += ch.len_utf8();
    }
    n
}

fn mask_secrets(text: &str) -> String {
    let url_masked = mask_url_creds(text);
    let src = url_masked.as_str();
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;

    while i < src.len() {
        let rest = &src[i..];

        // 1. Bearer <token>
        if starts_with_ascii_ci(rest, "bearer") {
            let ws = consume_js_ws(&rest[6..]);
            if ws > 0 {
                let tok_start = 6 + ws;
                let tok_len = rest[tok_start..]
                    .bytes()
                    .take_while(|&b| is_bearer_token_byte(b))
                    .count();
                if tok_len >= 8 {
                    out.push_str("[redacted]");
                    i += tok_start + tok_len;
                    continue;
                }
            }
        }

        // 2. Prefixed provider tokens: sk-/pk-/ghp-/.../glpat-/xox[baprs]-
        const PREFIXES: &[&str] = &[
            "sk-", "pk-", "ghp-", "gho-", "ghu-", "ghs-", "ghr-", "glpat-", "xoxb-", "xoxa-",
            "xoxp-", "xoxr-", "xoxs-",
        ];
        if let Some(plen) = PREFIXES
            .iter()
            .find(|p| starts_with_ascii_ci(rest, p))
            .map(|p| p.len())
        {
            let tok_len = rest[plen..]
                .bytes()
                .take_while(|&b| is_prefixed_secret_byte(b))
                .count();
            if tok_len >= 8 {
                out.push_str("[redacted]");
                i += plen + tok_len;
                continue;
            }
        }

        // 3. CLI flag secrets: --(api[-_]?key|token|secret|password|passwd|auth) <value>
        if rest.starts_with("--") {
            const FLAGS: &[&str] = &[
                "--api-key",
                "--api_key",
                "--apikey",
                "--password",
                "--passwd",
                "--secret",
                "--token",
                "--auth",
            ];
            if let Some(flen) = FLAGS
                .iter()
                .find(|f| starts_with_ascii_ci(rest, f))
                .map(|f| f.len())
            {
                let ws = consume_js_ws(&rest[flen..]);
                if ws > 0 {
                    let val_len = consume_non_js_ws(&rest[flen + ws..]);
                    if val_len > 0 {
                        out.push_str(&rest[..flen]);
                        out.push_str(" [redacted]");
                        i += flen + ws + val_len;
                        continue;
                    }
                }
            }
        }

        // 4. Key-value secrets: \b(api[_-]?key|token|secret|password|passwd|auth|credential)\s*[:=]\s*(value)
        if i == 0 || !is_word_byte(bytes[i - 1]) {
            const KEYS: &[&str] = &[
                "credential",
                "password",
                "api_key",
                "api-key",
                "apikey",
                "passwd",
                "secret",
                "token",
                "auth",
            ];
            if let Some(klen) = KEYS
                .iter()
                .find(|k| starts_with_ascii_ci(rest, k))
                .map(|k| k.len())
            {
                let ws1 = consume_js_ws(&rest[klen..]);
                let after_ws1 = &rest[klen + ws1..];
                if after_ws1.starts_with(':') || after_ws1.starts_with('=') {
                    let sep_end = klen + ws1 + 1;
                    let ws2 = consume_js_ws(&rest[sep_end..]);
                    let val_start = sep_end + ws2;
                    let val_rest = &rest[val_start..];
                    let val_len = if let Some(inner) = val_rest.strip_prefix('"') {
                        inner
                            .find('"')
                            .map(|end| end + 2)
                            .unwrap_or_else(|| consume_non_js_ws(val_rest))
                    } else if let Some(inner) = val_rest.strip_prefix('\'') {
                        inner
                            .find('\'')
                            .map(|end| end + 2)
                            .unwrap_or_else(|| consume_non_js_ws(val_rest))
                    } else {
                        consume_non_js_ws(val_rest)
                    };
                    if val_len > 0 {
                        out.push_str(&rest[..sep_end]);
                        out.push_str("[redacted]");
                        i += val_start + val_len;
                        continue;
                    }
                }
            }
        }

        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn sanitize_line(value: Option<&str>, max_chars: usize) -> String {
    let Some(raw) = value else {
        return String::new();
    };
    let mut collapsed = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_control() || is_js_whitespace(ch) {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    while collapsed.ends_with(' ') {
        collapsed.pop();
    }
    let masked = mask_secrets(&collapsed);
    if masked.is_empty() {
        String::new()
    } else {
        clip_chars(&masked, max_chars)
    }
}

fn sanitize_multiline(value: Option<&str>, max_chars: usize) -> (String, bool) {
    let Some(raw) = value else {
        return (String::new(), false);
    };
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let filtered: String = normalized
        .chars()
        .filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t')
        .collect();
    let trimmed = trim_js(&filtered);
    let masked = mask_secrets(trimmed);
    if masked.is_empty() {
        return (String::new(), false);
    }
    let chars: Vec<char> = masked.chars().collect();
    if chars.len() <= max_chars {
        (masked, false)
    } else {
        let prefix: String = chars[..max_chars].iter().collect();
        (
            format!("{}\u{2026}", prefix.trim_end_matches(is_js_whitespace)),
            true,
        )
    }
}

fn safe_path_basename(raw: Option<&str>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let filtered: String = value.chars().filter(|c| !c.is_control()).collect();
    let trimmed = trim_js(&filtered).trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    sanitize_line(
        Some(if base.is_empty() { trimmed } else { base }),
        MAX_LABEL_CHARS,
    )
}

fn safe_relative_file(raw: Option<&str>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let filtered: String = value.chars().filter(|c| !c.is_control()).collect();
    let clean = trim_js(&filtered).replace('\\', "/");
    if clean.is_empty() {
        return String::new();
    }
    let has_drive = clean.len() >= 2
        && clean.as_bytes()[0].is_ascii_alphabetic()
        && clean.as_bytes()[1] == b':';
    if clean.starts_with('/')
        || clean.starts_with('~')
        || has_drive
        || clean.split('/').any(|seg| seg == "..")
    {
        return safe_path_basename(Some(&clean));
    }
    sanitize_line(Some(&clean), MAX_VALUE_CHARS)
}

fn sanitize_url(raw: Option<&str>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let trimmed = trim_js(value);
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(scheme_len) = if lower.starts_with("https://") {
        Some(8)
    } else if lower.starts_with("http://") {
        Some(7)
    } else {
        None
    } {
        let scheme = &lower[..scheme_len];
        let rest = &trimmed[scheme_len..];
        let cut = rest.find(|c| matches!(c, '?' | '#')).unwrap_or(rest.len());
        let host_and_path = &rest[..cut];
        let (host, path) = match host_and_path.find('/') {
            Some(slash) => (&host_and_path[..slash], &host_and_path[slash..]),
            None => (host_and_path, ""),
        };
        let host_no_creds = host.rsplit('@').next().unwrap_or(host);
        if !host_no_creds.is_empty() && !host_no_creds.chars().any(char::is_whitespace) {
            let clean_path = if path == "/" { "" } else { path };
            let formatted = format!("{scheme}{}{clean_path}", host_no_creds.to_ascii_lowercase());
            return sanitize_line(Some(&formatted), MAX_VALUE_CHARS);
        }
    }
    sanitize_line(Some(trimmed), MAX_VALUE_CHARS)
}

fn mask_abs_paths_in_command(trimmed: &str) -> String {
    const UNIX_PREFIXES: &[&str] = &[
        "/Users/", "/home/", "/root/", "/var/", "/tmp/", "/etc/", "/opt/", "/mnt/",
    ];
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0usize;
    while i < trimmed.len() {
        let rest = &trimmed[i..];
        let prefix_len = if rest.len() >= 3
            && rest.as_bytes()[0].is_ascii_alphabetic()
            && rest.as_bytes()[1] == b':'
            && rest.as_bytes()[2] == b'\\'
        {
            Some(3)
        } else {
            UNIX_PREFIXES
                .iter()
                .find(|p| rest.starts_with(*p))
                .map(|p| p.len())
        };
        if let Some(plen) = prefix_len {
            let mut seg_len = plen;
            for ch in rest[plen..].chars() {
                if is_js_whitespace(ch) || matches!(ch, '"' | '\'' | '`') {
                    break;
                }
                seg_len += ch.len_utf8();
            }
            if seg_len > plen {
                let base = safe_path_basename(Some(&rest[..seg_len]));
                if base.is_empty() {
                    out.push_str("<path>");
                } else {
                    out.push_str("<path>/");
                    out.push_str(&base);
                }
                i += seg_len;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn sanitize_command_or_target(raw: Option<&str>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let trimmed = trim_js(value);
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return sanitize_url(Some(trimmed));
    }
    let without_abs = mask_abs_paths_in_command(trimmed);
    sanitize_line(Some(&without_abs), MAX_VALUE_CHARS)
}

fn safe_external_http_url(raw: Option<&str>) -> Option<&str> {
    let trimmed = trim_js(raw?);
    if trimmed.is_empty() || utf16_len(trimmed) > 2048 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let scheme_len = if starts_with_ascii_ci(trimmed, "https://") {
        8
    } else if starts_with_ascii_ci(trimmed, "http://") {
        7
    } else {
        return None;
    };
    let after = &trimmed[scheme_len..];
    let auth_end = after
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(after.len());
    let authority = &after[..auth_end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority.chars().any(is_js_whitespace)
    {
        return None;
    }
    Some(trimmed)
}

fn compute_digest<T: Serialize>(payload: &T) -> Result<String, &'static str> {
    let json = serde_json::to_string(payload).map_err(|_| ERR_SNAPSHOT_FAILED)?;
    let digest = Sha256::digest(json.as_bytes());
    Ok(hex_lower(&digest[..]))
}

struct Row {
    label: String,
    value: String,
    oid: Option<String>,
    before: Option<String>,
    warning: Option<String>,
    mono: bool,
}

impl Row {
    fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("label".to_owned(), Value::String(self.label.clone()));
        obj.insert("value".to_owned(), Value::String(self.value.clone()));
        if let Some(ref oid) = self.oid {
            obj.insert("oid".to_owned(), Value::String(oid.clone()));
        }
        if let Some(ref before) = self.before {
            obj.insert("before".to_owned(), Value::String(before.clone()));
        }
        if let Some(ref warning) = self.warning {
            obj.insert("warning".to_owned(), Value::String(warning.clone()));
        }
        if self.mono {
            obj.insert("mono".to_owned(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

fn push_row(
    rows: &mut Vec<Row>,
    label: &str,
    value: &str,
    before: Option<&str>,
    warning: Option<&str>,
    mono: bool,
) {
    let clean_label = sanitize_line(Some(label), MAX_LABEL_CHARS);
    let clean_value = sanitize_line(Some(value), MAX_VALUE_CHARS);
    if clean_label.is_empty() || clean_value.is_empty() {
        return;
    }
    let clean_before = before
        .map(|b| sanitize_line(Some(b), MAX_VALUE_CHARS))
        .filter(|s| !s.is_empty());
    let clean_warning = warning
        .map(|w| sanitize_line(Some(w), MAX_WARNING_CHARS))
        .filter(|s| !s.is_empty());
    rows.push(Row {
        label: clean_label,
        value: clean_value,
        oid: None,
        before: clean_before,
        warning: clean_warning,
        mono,
    });
}

fn build_body(summary: Option<&str>, rows: &[Row], warning: Option<&str>) -> String {
    let mut lines = Vec::new();
    if let Some(s) = summary.filter(|s| !s.is_empty()) {
        lines.push(s.to_owned());
    }
    for row in rows {
        let val = match row.before.as_deref() {
            Some(before) => format!("{before} -> {}", row.value),
            None => row.value.clone(),
        };
        lines.push(format!("{}: {val}", row.label));
    }
    if let Some(w) = warning.filter(|w| !w.is_empty()) {
        lines.push(w.to_owned());
    }
    lines.join("\n")
}

fn wrap_review_message(title: String, body: String, review: Value) -> Value {
    json!({
        "kind": "tool",
        "title": title,
        "body": body,
        "info": {
            "kind": "other",
            "status": "completed",
            "path": Value::Null,
            "changes": [],
            "review": review,
        }
    })
}

fn is_hex_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// Individual review entry projectors (after `settled()` semantics)
// ---------------------------------------------------------------------------

pub(crate) fn project_review_entry(
    entry: &Map<String, Value>,
) -> Result<Option<Value>, &'static str> {
    let kind = entry
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    match kind {
        "artifact" => project_artifact(entry).map(Some),
        "memory" => project_memory(entry).map(Some),
        "git" => project_git(entry).map(Some),
        "takeover" => project_takeover(entry).map(Some),
        "task_delivery" => project_task_delivery(entry).map(Some),
        "remote_delegation" => project_remote_delegation(entry).map(Some),
        "project_hooks" => project_project_hooks(entry).map(Some),
        "project_mcp" => project_project_mcp(entry).map(Some),
        "settings_change" => project_settings_change(entry).map(Some),
        "control_ask" => project_control_ask(entry).map(Some),
        "surface_access" => project_surface_access(entry).map(Some),
        "device_access" => project_device_access(entry).map(Some),
        "browser_origin" => project_browser_origin(entry).map(Some),
        "bot_event" => project_bot_event(entry).map(Some),
        "bot_notice" => project_bot_notice(entry).map(Some),
        "bot_receipt" => project_bot_receipt(entry),
        _ => Err(ERR_UNSUPPORTED),
    }
}

pub(super) fn project_bot_handoff_result(
    entry_id: &str,
    handoff: &Map<String, Value>,
) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        entry_id: &'a str,
        id: &'a Value,
        bot_id: &'a Value,
        status: &'a str,
        title: &'a str,
        took_ms: i64,
        files: Vec<(&'a Value, &'a Value, &'a Value)>,
    }

    let raw_name = handoff.get("name").and_then(Value::as_str);
    let bot_name = {
        let s = sanitize_line(raw_name, 80);
        if s.is_empty() { "Bot".to_owned() } else { s }
    };
    let raw_title = handoff
        .get("title")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let title = {
        let s = sanitize_line(Some(raw_title), MAX_TITLE_CHARS);
        if s.is_empty() {
            "Handoff result".to_owned()
        } else {
            s
        }
    };
    let status = handoff
        .get("status")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let failed = status == "failed";
    let took_ms = handoff
        .get("tookMs")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && *f > 0.0)
        .map(|f| f.round() as i64)
        .unwrap_or(0);
    let (result_text, result_truncated) = sanitize_multiline(
        handoff.get("result").and_then(Value::as_str),
        MAX_CHANNEL_PREVIEW_CHARS,
    );

    let raw_files = handoff
        .get("files")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut wire_files = Vec::new();
    let mut digest_files = Vec::new();
    for (index, file) in raw_files.iter().take(FROM_HANDOFF_MAX_FILES).enumerate() {
        let fo = file.as_object().ok_or(ERR_INVALID_DATA)?;
        let fname = {
            let s = safe_path_basename(fo.get("name").and_then(Value::as_str));
            if s.is_empty() {
                format!("file-{}", index + 1)
            } else {
                s
            }
        };
        let bytes = fo
            .get("bytes")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as i64)
            .unwrap_or(0);
        let lower = fname.to_ascii_lowercase();
        let is_image = lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp")
            || lower.ends_with(".svg")
            || lower.ends_with(".heic")
            || lower.ends_with(".avif");
        wire_files.push(json!({
            "index": index,
            "name": fname,
            "bytes": bytes,
            "isImage": is_image,
        }));
        digest_files.push((
            fo.get("name").unwrap_or(&Value::Null),
            fo.get("path").unwrap_or(&Value::Null),
            fo.get("bytes").unwrap_or(&Value::Null),
        ));
    }

    let digest = compute_digest(&Digest {
        kind: "bot_handoff_result",
        entry_id,
        id: handoff.get("id").ok_or(ERR_INVALID_DATA)?,
        bot_id: handoff.get("botId").ok_or(ERR_INVALID_DATA)?,
        status,
        title: raw_title,
        took_ms,
        files: digest_files,
    })?;

    let summary = sanitize_line(
        Some(&format!("{bot_name} \u{00b7} {title}")),
        MAX_SUMMARY_CHARS,
    );
    let mut bhr = Map::new();
    bhr.insert("botName".to_owned(), Value::String(bot_name.clone()));
    bhr.insert("title".to_owned(), Value::String(title.clone()));
    bhr.insert("failed".to_owned(), Value::Bool(failed));
    if !result_text.is_empty() {
        bhr.insert("result".to_owned(), Value::String(result_text));
    }
    if result_truncated {
        bhr.insert("resultTruncated".to_owned(), Value::Bool(true));
    }
    bhr.insert("tookMs".to_owned(), Value::from(took_ms));
    if !wire_files.is_empty() {
        bhr.insert("files".to_owned(), Value::Array(wire_files));
    }

    let review = json!({
        "kind": "bot_handoff_result",
        "status": if failed { "failed" } else { "applied" },
        "digest": digest,
        "risk": "info",
        "op": status,
        "summary": summary,
        "rows": [],
        "botHandoffResult": Value::Object(bhr),
        "botLinks": [{
            "key": "open_bot",
            "label": bot_name,
            "kind": "bot",
            "clickable": true,
        }],
        "actions": [],
    });

    let card_title = sanitize_line(
        Some(&format!("{bot_name} \u{00b7} {title}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &[], None);
    Ok(wrap_review_message(card_title, body, review))
}

fn project_artifact(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        artifact_id: &'a Value,
        action: &'a str,
        version: &'a Value,
        writes: &'a Value,
        title: &'a Value,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let action = entry
        .get("action")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let raw_title = entry.get("title").unwrap_or(&Value::Null);
    let title = {
        let s = sanitize_line(raw_title.as_str(), MAX_TITLE_CHARS);
        if s.is_empty() {
            "Artifact".to_owned()
        } else {
            s
        }
    };
    let artifact_id_val = entry.get("artifactId").unwrap_or(&Value::Null);
    let artifact_id_str = artifact_id_val.as_str().unwrap_or("");
    let version_val = entry.get("version").unwrap_or(&Value::Null);
    let version_num = version_val.as_u64();
    let writes_val = entry.get("writes").ok_or(ERR_INVALID_DATA)?;
    let writes = writes_val.as_u64().ok_or(ERR_INVALID_DATA)?;

    let mut rows = Vec::new();
    push_row(&mut rows, "Action", action, None, None, false);
    if let Some(v) = version_num {
        push_row(&mut rows, "Version", &format!("v{v}"), None, None, false);
    }
    if writes > 1 {
        push_row(
            &mut rows,
            "Writes in turn",
            &writes.to_string(),
            None,
            None,
            false,
        );
    }

    let can_open = action != "delete" && !trim_js(artifact_id_str).is_empty();
    let digest = compute_digest(&Digest {
        kind: "artifact",
        id,
        artifact_id: artifact_id_val,
        action,
        version: version_val,
        writes: writes_val,
        title: raw_title,
    })?;
    let key = hex_lower(&Sha256::digest(artifact_id_str.as_bytes())[..]);
    let summary = if action == "delete" {
        "Deleted artifact".to_owned()
    } else if let Some(v) = version_num {
        format!("Version {v}")
    } else {
        action.to_owned()
    };
    let actions = if can_open {
        vec![json!({ "id": "open", "style": "secondary" })]
    } else {
        Vec::new()
    };
    let wire_rows: Vec<Value> = rows.iter().map(Row::to_value).collect();
    let review = json!({
        "kind": "artifact",
        "status": "info",
        "digest": digest,
        "risk": "info",
        "op": action,
        "artifact": {
            "key": key,
            "version": version_num,
            "writes": writes,
        },
        "summary": summary,
        "rows": wire_rows,
        "actions": actions,
    });
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_memory(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    let raw_status = entry
        .get("status")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let pending = raw_status == "proposed";

    #[derive(Serialize)]
    struct DraftDigest<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<&'a Value>,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        layer: &'a str,
        action: &'a str,
        status: &'a str,
        has_undo: bool,
        memory_id: Option<&'a str>,
        title: &'a Value,
        draft: Option<DraftDigest<'a>>,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let layer = entry
        .get("layer")
        .and_then(Value::as_str)
        .filter(|l| matches!(*l, "global" | "project" | "bot"))
        .ok_or(ERR_INVALID_DATA)?;
    let action = entry
        .get("action")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let status = match raw_status {
        "proposed" => "pending",
        "written" | "accepted" => "applied",
        "undone" => "undone",
        "declined" => "declined",
        _ => return Err(ERR_INVALID_DATA),
    };
    let layer_label = match layer {
        "global" => "Global",
        "bot" => "Bot",
        _ => "Project",
    };

    let draft = entry.get("draft").and_then(Value::as_object);
    let raw_entry_title = entry.get("title").unwrap_or(&Value::Null);
    let item_title_raw = draft
        .and_then(|d| d.get("title"))
        .and_then(Value::as_str)
        .or_else(|| raw_entry_title.as_str());
    let item_title = sanitize_line(item_title_raw, MAX_VALUE_CHARS);
    let desc = sanitize_line(
        draft
            .and_then(|d| d.get("description"))
            .and_then(Value::as_str),
        MAX_VALUE_CHARS,
    );
    let (body_preview, truncated) = sanitize_multiline(
        draft.and_then(|d| d.get("body")).and_then(Value::as_str),
        MAX_MEMORY_PREVIEW_CHARS,
    );

    let mut rows = Vec::new();
    push_row(&mut rows, "Layer", layer_label, None, None, false);
    push_row(&mut rows, "Action", action, None, None, false);
    if !item_title.is_empty() {
        push_row(&mut rows, "Entry", &item_title, None, None, false);
    }
    if !desc.is_empty() {
        push_row(&mut rows, "When it matters", &desc, None, None, false);
    }

    let has_undo = entry.get("undo").is_some_and(|v| !v.is_null());
    let mut actions = Vec::new();
    if pending {
        if !item_title.is_empty() && (action == "forget" || draft.is_some() && !truncated) {
            actions.push(
                json!({"id":"remember","style":if action=="forget" {"danger"} else {"primary"}}),
            );
        }
        actions.push(json!({"id":"skip","style":"secondary"}));
    } else if raw_status == "written" && has_undo {
        actions.push(json!({ "id": "undo", "style": "secondary" }));
    }

    let memory_id = entry
        .get("memoryId")
        .and_then(Value::as_str)
        .map(trim_js)
        .filter(|s| !s.is_empty());
    let entry_exists = if action == "forget" {
        raw_status == "undone"
    } else {
        matches!(raw_status, "written" | "accepted")
    };
    let mut bot_links = Vec::new();
    if entry_exists && (layer == "bot" || memory_id.is_some()) {
        bot_links.push(json!({
            "key": "open_memory",
            "kind": "memory",
            "label": if item_title.is_empty() { layer_label } else { &item_title },
            "meta": layer_label,
            "clickable": true,
        }));
    }

    let draft_digest = draft.map(|d| DraftDigest {
        title: d.get("title"),
        description: d.get("description"),
        body: d.get("body"),
    });
    let digest = compute_digest(&Digest {
        kind: "memory",
        id,
        layer,
        action,
        status: raw_status,
        has_undo,
        memory_id,
        title: raw_entry_title,
        draft: draft_digest,
    })?;

    let is_step = matches!(raw_status, "written" | "undone");
    let display_subject = if item_title.is_empty() {
        action
    } else {
        &item_title
    };
    let summary = format!("{layer_label} memory \u{00b7} {display_subject}");

    let mut review = Map::new();
    review.insert("kind".to_owned(), Value::String("memory".to_owned()));
    review.insert("status".to_owned(), Value::String(status.to_owned()));
    review.insert("digest".to_owned(), Value::String(digest));
    let risk = match (pending, layer, action) {
        (false, _, _) => "info",
        (true, "global", _) | (true, _, "forget") => "high",
        _ => "caution",
    };
    review.insert("risk".to_owned(), json!(risk));
    if pending && layer == "global" {
        review.insert(
            "warning".to_owned(),
            json!("Global memory applies across all projects."),
        );
    }
    if pending && actions.len() == 1 {
        review.insert("unsupported".to_owned(), json!("incomplete_scope"));
    }
    review.insert("op".to_owned(), Value::String(action.to_owned()));
    review.insert(
        "memory".to_owned(),
        json!({
            "layer": layer,
            "title": item_title,
            "step": is_step,
        }),
    );
    review.insert("summary".to_owned(), Value::String(summary.clone()));
    review.insert(
        "rows".to_owned(),
        Value::Array(rows.iter().map(Row::to_value).collect()),
    );
    if !body_preview.is_empty() {
        review.insert("preview".to_owned(), Value::String(body_preview));
    }
    review.insert("actions".to_owned(), Value::Array(actions));
    if !bot_links.is_empty() {
        review.insert("botLinks".to_owned(), Value::Array(bot_links));
    }

    let title = sanitize_line(
        Some(&format!("Memory \u{00b7} {display_subject}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, Value::Object(review)))
}

fn project_git(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        event: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let event = entry
        .get("event")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;

    let mut rows = Vec::new();
    let title: String;
    let mut summary = String::new();
    let mut git_commit_count: Option<usize> = None;

    match event {
        "commit" => {
            let commits = entry
                .get("commits")
                .and_then(Value::as_array)
                .ok_or(ERR_INVALID_DATA)?;
            let more = entry
                .get("more")
                .and_then(json_safe_nonneg_i64)
                .ok_or(ERR_INVALID_DATA)? as usize;
            let count = commits.len() + more;
            git_commit_count = Some(count);
            title = format!(
                "Git \u{00b7} {count} commit{}",
                if count == 1 { "" } else { "s" }
            );
            for c in commits.iter().take(6) {
                let co = c.as_object().ok_or(ERR_INVALID_DATA)?;
                let oid = co
                    .get("oid")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let subject = co
                    .get("subject")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let short = oid.chars().take(7).collect::<String>();
                let label = sanitize_line(Some(&short), 7);
                if label.is_empty() {
                    continue;
                }
                rows.push(Row {
                    label,
                    value: sanitize_line(Some(subject), MAX_VALUE_CHARS),
                    oid: is_hex_oid(oid).then(|| oid.to_owned()),
                    before: None,
                    warning: None,
                    mono: true,
                });
            }
            let rem = count.saturating_sub(rows.len());
            if rem > 0 {
                summary = format!("+{rem} more");
            }
        }
        "push" => {
            let count = entry
                .get("count")
                .and_then(json_safe_nonneg_i64)
                .ok_or(ERR_INVALID_DATA)? as usize;
            let upstream = entry
                .get("upstream")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?;
            git_commit_count = Some(count);
            title = format!("Git \u{00b7} Pushed {count}");
            push_row(&mut rows, "Upstream", upstream, None, None, true);
        }
        "branch" => {
            let branch = entry
                .get("branch")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?;
            title = format!("Git \u{00b7} Branch {}", sanitize_line(Some(branch), 60));
            push_row(&mut rows, "Branch", branch, None, None, true);
        }
        "pull_request" => {
            let url = entry
                .get("url")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?;
            title = "Git \u{00b7} Pull request".to_owned();
            let clean_url = sanitize_url(Some(url));
            push_row(&mut rows, "URL", &clean_url, None, None, true);
        }
        _ => return Err(ERR_INVALID_DATA),
    }

    let digest = compute_digest(&Digest {
        kind: "git",
        id,
        event,
    })?;
    let mut review = Map::new();
    review.insert("kind".to_owned(), Value::String("git".to_owned()));
    review.insert("status".to_owned(), Value::String("info".to_owned()));
    review.insert("digest".to_owned(), Value::String(digest));
    review.insert("risk".to_owned(), Value::String("info".to_owned()));
    review.insert("op".to_owned(), Value::String(event.to_owned()));
    if let Some(cnt) = git_commit_count {
        review.insert("gitCommitCount".to_owned(), Value::from(cnt));
    }
    if !summary.is_empty() {
        review.insert("summary".to_owned(), Value::String(summary.clone()));
    }
    review.insert(
        "rows".to_owned(),
        Value::Array(rows.iter().map(Row::to_value).collect()),
    );
    review.insert("actions".to_owned(), Value::Array(Vec::new()));

    let clean_title = sanitize_line(Some(&title), MAX_TITLE_CHARS);
    let body = build_body(
        (!summary.is_empty()).then_some(summary.as_str()),
        &rows,
        None,
    );
    Ok(wrap_review_message(
        clean_title,
        body,
        Value::Object(review),
    ))
}

fn project_takeover(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        agent_id: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let agent_id = entry
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let turns = entry
        .get("turns")
        .and_then(json_safe_nonneg_i64)
        .ok_or(ERR_INVALID_DATA)?;
    let omitted = entry
        .get("omitted")
        .and_then(json_safe_nonneg_i64)
        .unwrap_or(0);

    let mut rows = Vec::new();
    let limit = entry.get("atLimit").and_then(Value::as_object);
    let summary = if let Some(lim) = limit {
        let from_name = sanitize_line(
            lim.get("fromAgentName").and_then(Value::as_str),
            MAX_LABEL_CHARS,
        );
        let from_agent_id = lim.get("fromAgentId").and_then(Value::as_str).unwrap_or("");
        let from_label = if from_name.is_empty() {
            from_agent_id
        } else {
            &from_name
        };
        let reason = match lim.get("reason").and_then(Value::as_str) {
            Some("disabled") => "Agent disabled",
            Some("revoked") => "Sign-in expired",
            _ => "Quota reached",
        };
        push_row(&mut rows, reason, agent_id, Some(from_label), None, false);
        let before_model = lim
            .get("fromModelName")
            .and_then(Value::as_str)
            .or_else(|| lim.get("fromModel").and_then(Value::as_str));
        let to_model = lim
            .get("toModelName")
            .and_then(Value::as_str)
            .or_else(|| lim.get("toModel").and_then(Value::as_str));
        if let Some(m) = to_model {
            let b = before_model.filter(|&bm| bm != m);
            push_row(&mut rows, "Model", m, b, None, false);
        }
        if let Some(eff) = lim.get("toEffort").and_then(Value::as_str) {
            let b = lim
                .get("fromEffort")
                .and_then(Value::as_str)
                .filter(|&be| be != eff);
            push_row(&mut rows, "Effort", eff, b, None, false);
        }
        if let Some(dropped) = lim.get("droppedSubagents").and_then(json_safe_nonneg_i64) {
            if dropped > 0 {
                push_row(
                    &mut rows,
                    "Dropped subagents",
                    &dropped.to_string(),
                    None,
                    None,
                    false,
                );
            }
        }
        format!("{from_name} \u{2192} {agent_id}")
    } else {
        push_row(&mut rows, "Agent", agent_id, None, None, false);
        format!("Handed over to {agent_id}")
    };

    push_row(
        &mut rows,
        "Turns carried",
        &turns.to_string(),
        None,
        None,
        false,
    );
    if omitted > 0 {
        push_row(
            &mut rows,
            "Omitted turns",
            &omitted.to_string(),
            None,
            None,
            false,
        );
    }
    if let Some(rt) = entry
        .get("roleTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Role", rt, None, None, false);
    }
    if let Some(crt) = entry
        .get("clearedRoleTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Cleared role", crt, None, None, false);
    }

    let digest = compute_digest(&Digest {
        kind: "takeover",
        id,
        agent_id,
    })?;
    let review = json!({
        "kind": "takeover",
        "status": "info",
        "digest": digest,
        "risk": "info",
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Handover \u{00b7} {agent_id}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn format_task_delivery_duration(ms: f64) -> Option<String> {
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    let total_sec = (ms / 1000.0).round().max(1.0) as u64;
    if total_sec < 60 {
        return Some(format!("{total_sec}s"));
    }
    let total_min = total_sec / 60;
    let rem_sec = total_sec % 60;
    if total_min < 60 {
        return Some(if rem_sec > 0 {
            format!("{total_min}m {rem_sec}s")
        } else {
            format!("{total_min}m")
        });
    }
    let hours = total_min / 60;
    let rem_min = total_min % 60;
    Some(if rem_min > 0 {
        format!("{hours}h {rem_min}m")
    } else {
        format!("{hours}h")
    })
}

fn project_task_delivery(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        task_id: &'a str,
        status: &'a str,
        deliverables: &'a [Value],
        written: &'a Value,
        publish_asked: &'a Value,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let task_id = entry
        .get("taskId")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let status = entry
        .get("status")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let steps = entry
        .get("steps")
        .and_then(json_safe_nonneg_i64)
        .ok_or(ERR_INVALID_DATA)?;
    let raw_title = entry
        .get("title")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let deliverables = entry
        .get("deliverables")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut rows = Vec::new();
    push_row(&mut rows, "Status", status, None, None, false);
    push_row(&mut rows, "Steps", &steps.to_string(), None, None, false);
    if let Some(dur) = entry
        .get("durationMs")
        .and_then(Value::as_f64)
        .and_then(format_task_delivery_duration)
    {
        push_row(&mut rows, "Duration", &dur, None, None, false);
    }
    if !deliverables.is_empty() {
        push_row(
            &mut rows,
            "Deliverables",
            &deliverables.len().to_string(),
            None,
            None,
            false,
        );
    }

    let mut bot_links = Vec::new();
    if !trim_js(task_id).is_empty() {
        let label = {
            let t = sanitize_line(Some(raw_title), MAX_LABEL_CHARS);
            if !t.is_empty() {
                t
            } else {
                let tid = sanitize_line(Some(task_id), 64);
                if !tid.is_empty() {
                    tid
                } else {
                    "Task".to_owned()
                }
            }
        };
        bot_links.push(json!({
            "key": "open_task",
            "label": label,
            "kind": "task",
            "clickable": true,
        }));
    }

    let capped_deliverables = &deliverables[..deliverables.len().min(MAX_SCOPE_ITEMS)];
    for (idx, item) in capped_deliverables.iter().enumerate() {
        let Some(io) = item.as_object() else {
            continue;
        };
        match io.get("kind").and_then(Value::as_str) {
            Some("pull_request") => {
                let raw_url = io.get("url").and_then(Value::as_str);
                let safe = safe_external_http_url(raw_url);
                let label = {
                    let s = sanitize_line(raw_url, MAX_LABEL_CHARS);
                    if s.is_empty() {
                        "Pull request".to_owned()
                    } else {
                        s
                    }
                };
                bot_links.push(json!({
                    "key": format!("deliverable:{idx}"),
                    "label": label,
                    "meta": "Pull request",
                    "kind": "external_url",
                    "clickable": safe.is_some(),
                }));
            }
            Some("document") => {
                let raw_art = io.get("artifactId").and_then(Value::as_str);
                let valid_artifact = raw_art
                    .is_some_and(|a| !trim_js(a).is_empty() && !a.chars().any(char::is_control));
                let ver = io
                    .get("version")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| format!("v{}", v.trunc() as u64));
                let label = {
                    let t = sanitize_line(io.get("title").and_then(Value::as_str), MAX_LABEL_CHARS);
                    if !t.is_empty() {
                        t
                    } else {
                        let a = sanitize_line(raw_art, 64);
                        if !a.is_empty() {
                            a
                        } else {
                            "Document".to_owned()
                        }
                    }
                };
                let mut link = Map::new();
                link.insert(
                    "key".to_owned(),
                    Value::String(format!("deliverable:{idx}")),
                );
                link.insert("label".to_owned(), Value::String(label));
                if let Some(v) = ver {
                    link.insert("meta".to_owned(), Value::String(v));
                }
                link.insert("kind".to_owned(), Value::String("artifact".to_owned()));
                link.insert("clickable".to_owned(), Value::Bool(valid_artifact));
                bot_links.push(Value::Object(link));
            }
            Some("link") => {
                let raw_url = io.get("url").and_then(Value::as_str);
                let safe = safe_external_http_url(raw_url);
                let detail =
                    sanitize_line(io.get("detail").and_then(Value::as_str), MAX_LABEL_CHARS);
                let label = {
                    let t = sanitize_line(io.get("title").and_then(Value::as_str), MAX_LABEL_CHARS);
                    if !t.is_empty() {
                        t
                    } else {
                        sanitize_line(raw_url, MAX_LABEL_CHARS)
                    }
                };
                let mut link = Map::new();
                link.insert(
                    "key".to_owned(),
                    Value::String(format!("deliverable:{idx}")),
                );
                link.insert("label".to_owned(), Value::String(label));
                if !detail.is_empty() {
                    link.insert("meta".to_owned(), Value::String(detail));
                }
                link.insert("kind".to_owned(), Value::String("external_url".to_owned()));
                link.insert("clickable".to_owned(), Value::Bool(safe.is_some()));
                bot_links.push(Value::Object(link));
            }
            Some("file") => {
                let detail =
                    sanitize_line(io.get("detail").and_then(Value::as_str), MAX_LABEL_CHARS);
                let label = {
                    let t = sanitize_line(io.get("title").and_then(Value::as_str), MAX_LABEL_CHARS);
                    if !t.is_empty() { t } else { "File".to_owned() }
                };
                let mut link = Map::new();
                link.insert(
                    "key".to_owned(),
                    Value::String(format!("deliverable:{idx}")),
                );
                link.insert("label".to_owned(), Value::String(label));
                if !detail.is_empty() {
                    link.insert("meta".to_owned(), Value::String(detail));
                }
                link.insert(
                    "kind".to_owned(),
                    Value::String("file_deliverable".to_owned()),
                );
                link.insert("clickable".to_owned(), Value::Bool(false));
                bot_links.push(Value::Object(link));
            }
            _ => {}
        }
    }

    if let Some(writer_id) = entry
        .get("written")
        .and_then(Value::as_object)
        .and_then(|w| w.get("agentId"))
        .and_then(Value::as_str)
    {
        let writer = sanitize_line(Some(writer_id), 60);
        let mut save_link = Map::new();
        save_link.insert("key".to_owned(), Value::String("save_workflow".to_owned()));
        save_link.insert(
            "label".to_owned(),
            Value::String("Save as my workflow".to_owned()),
        );
        if !writer.is_empty() {
            save_link.insert("meta".to_owned(), Value::String(writer));
        }
        save_link.insert("kind".to_owned(), Value::String("save_workflow".to_owned()));
        save_link.insert("clickable".to_owned(), Value::Bool(true));
        bot_links.push(Value::Object(save_link));

        let mut pub_link = Map::new();
        pub_link.insert(
            "key".to_owned(),
            Value::String("publish_workflow".to_owned()),
        );
        pub_link.insert(
            "label".to_owned(),
            Value::String("Publish to Marketplace".to_owned()),
        );
        if entry.get("publishAsked").is_some_and(|v| !v.is_null()) {
            pub_link.insert("status".to_owned(), Value::String("Requested".to_owned()));
        }
        pub_link.insert(
            "kind".to_owned(),
            Value::String("publish_workflow".to_owned()),
        );
        pub_link.insert("clickable".to_owned(), Value::Bool(true));
        bot_links.push(Value::Object(pub_link));
    }

    let digest = compute_digest(&Digest {
        kind: "task_delivery",
        id,
        task_id,
        status,
        deliverables: capped_deliverables,
        written: entry.get("written").unwrap_or(&Value::Null),
        publish_asked: entry.get("publishAsked").unwrap_or(&Value::Null),
    })?;
    let summary = sanitize_line(Some(raw_title), MAX_SUMMARY_CHARS);
    let mut review = Map::new();
    review.insert("kind".to_owned(), Value::String("task_delivery".to_owned()));
    review.insert(
        "status".to_owned(),
        Value::String(if status == "done" { "applied" } else { "ended" }.to_owned()),
    );
    review.insert("digest".to_owned(), Value::String(digest));
    review.insert("risk".to_owned(), Value::String("info".to_owned()));
    review.insert("op".to_owned(), Value::String(status.to_owned()));
    review.insert("summary".to_owned(), Value::String(summary.clone()));
    review.insert(
        "rows".to_owned(),
        Value::Array(rows.iter().map(Row::to_value).collect()),
    );
    review.insert("actions".to_owned(), Value::Array(Vec::new()));
    if !bot_links.is_empty() {
        review.insert("botLinks".to_owned(), Value::Array(bot_links));
    }

    let title = sanitize_line(Some(&format!("Task \u{00b7} {raw_title}")), MAX_TITLE_CHARS);
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, Value::Object(review)))
}

fn project_remote_delegation(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        phase: &'a str,
        outcome: &'a Value,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let phase = entry
        .get("phase")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let host_name = entry
        .get("targetHostName")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let agent_name = entry
        .get("targetAgentName")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let target_title = entry
        .get("targetTitle")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let outcome_val = entry.get("outcome").unwrap_or(&Value::Null);
    let outcome = outcome_val.as_str();

    let mut rows = Vec::new();
    push_row(&mut rows, "Computer", host_name, None, None, false);
    if let Some(proj) = entry
        .get("targetProjectName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Project", proj, None, None, false);
    }
    push_row(&mut rows, "Agent", agent_name, None, None, false);
    if let Some(out) = outcome.filter(|s| !s.is_empty()) {
        push_row(&mut rows, "Outcome", out, None, None, false);
    }
    if let Some(sum) = entry
        .get("summary")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Summary", sum, None, None, false);
    }

    let digest = compute_digest(&Digest {
        kind: "remote_delegation",
        id,
        phase,
        outcome: outcome_val,
    })?;
    let status = match outcome {
        Some("failed") => "failed",
        Some("completed") => "applied",
        _ => "info",
    };
    let summary = sanitize_line(Some(target_title), MAX_SUMMARY_CHARS);
    let review = json!({
        "kind": "remote_delegation",
        "status": status,
        "digest": digest,
        "risk": "info",
        "op": phase,
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Remote \u{00b7} {host_name}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_project_hooks(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        decision: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let hooks = entry
        .get("hooks")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    // `settled()` turns null decision into "timeout".
    let decision = entry
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("timeout");

    let mut rows = Vec::new();
    let mut events = Vec::new();
    let mut seen = HashSet::new();
    for h in hooks {
        if let Some(ev) = h.get("event").and_then(Value::as_str) {
            let clean = sanitize_line(Some(ev), MAX_LABEL_CHARS);
            if !clean.is_empty() && seen.insert(clean.clone()) {
                events.push(clean);
            }
        }
    }
    push_row(
        &mut rows,
        "Declared hooks",
        &format!(
            "{} hook{}",
            hooks.len(),
            if hooks.len() == 1 { "" } else { "s" }
        ),
        None,
        None,
        false,
    );
    if !events.is_empty() {
        let joined = events
            .iter()
            .take(MAX_SCOPE_ITEMS)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        push_row(&mut rows, "Events", &joined, None, None, true);
    }

    let status = match decision {
        "skip" => "declined",
        "timeout" => "expired",
        _ => "applied",
    };
    let digest = compute_digest(&Digest {
        kind: "project_hooks",
        id,
        decision,
    })?;
    let summary = format!("Legacy hooks decision: {decision}");
    let review = json!({
        "kind": "project_hooks",
        "status": status,
        "digest": digest,
        "risk": "info",
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
        "unsupported": "legacy_closed",
    });
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(
        "Project hooks (legacy)".to_owned(),
        body,
        review,
    ))
}

fn project_project_mcp(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    // `settled()` resolves null decision to "timeout" (caller already confirmed no active folder question).
    let notice = entry.get("notice") == Some(&Value::Bool(true));
    let instructions = entry.get("instructions") == Some(&Value::Bool(true));
    let folder_trust = entry.get("folderTrust") == Some(&Value::Bool(true));
    let decision: Option<&str> = if notice {
        entry.get("decision").and_then(Value::as_str)
    } else {
        Some(
            entry
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or("timeout"),
        )
    };

    let servers = entry
        .get("servers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let items = entry
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut server_digests = Vec::with_capacity(servers.len());
    for s in servers {
        let so = s.as_object().ok_or(ERR_INVALID_DATA)?;
        server_digests.push((
            so.get("name")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?,
            so.get("target")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?,
        ));
    }
    let mut item_digests = Vec::with_capacity(items.len());
    for it in items {
        let io = it.as_object().ok_or(ERR_INVALID_DATA)?;
        item_digests.push((
            io.get("kind")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?,
            io.get("target")
                .and_then(Value::as_str)
                .ok_or(ERR_INVALID_DATA)?,
        ));
    }

    #[derive(Serialize)]
    struct ServerDigest<'a> {
        name: &'a str,
        target: &'a str,
    }
    #[derive(Serialize)]
    struct ItemDigest<'a> {
        kind: &'a str,
        target: &'a str,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        notice: bool,
        instructions: bool,
        folder_trust: bool,
        decision: Option<&'a str>,
        device_name: Option<&'a str>,
        files: Option<&'a Value>,
        servers: Vec<ServerDigest<'a>>,
        items: Vec<ItemDigest<'a>>,
        self_run: Option<&'a Value>,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let files = entry
        .get("files")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut rows = Vec::new();
    let mut sanitized_files = Vec::new();
    for f in files.iter().take(MAX_PROJECT_FILES) {
        let clean = safe_relative_file(f.as_str());
        if !clean.is_empty() {
            sanitized_files.push(clean);
        }
    }
    if !sanitized_files.is_empty() {
        push_row(
            &mut rows,
            "Config files",
            &sanitized_files.join(", "),
            None,
            None,
            true,
        );
    }

    let mut structured_items = Vec::new();
    for &(name_raw, target_raw) in server_digests.iter().take(MAX_PROJECT_MCP_ITEMS) {
        let name = sanitize_line(Some(name_raw), MAX_LABEL_CHARS);
        let target = sanitize_command_or_target(Some(target_raw));
        if name.is_empty() {
            continue;
        }
        push_row(
            &mut rows,
            &format!("MCP \u{00b7} {name}"),
            if target.is_empty() { &name } else { &target },
            None,
            None,
            true,
        );
        let mut si = Map::new();
        si.insert("kind".to_owned(), Value::String("server".to_owned()));
        si.insert("name".to_owned(), Value::String(name));
        if !target.is_empty() {
            si.insert("target".to_owned(), Value::String(target));
        }
        structured_items.push(Value::Object(si));
    }

    let remaining = MAX_PROJECT_MCP_ITEMS.saturating_sub(servers.len());
    for &(kind_raw, target_raw) in item_digests.iter().take(remaining) {
        let target = if kind_raw == "env" {
            sanitize_line(Some(target_raw), MAX_VALUE_CHARS)
        } else {
            sanitize_command_or_target(Some(target_raw))
        };
        if target.is_empty() {
            continue;
        }
        push_row(&mut rows, kind_raw, &target, None, None, true);
        structured_items.push(json!({ "kind": kind_raw, "name": target }));
    }

    let mut sanitized_self_run = Vec::new();
    if let Some(arr) = entry.get("selfRun").and_then(Value::as_array) {
        for s in arr {
            let clean = sanitize_line(s.as_str(), 60);
            if !clean.is_empty() {
                sanitized_self_run.push(clean);
            }
        }
    }
    if !sanitized_self_run.is_empty() {
        push_row(
            &mut rows,
            "Harness-managed",
            &sanitized_self_run.join(", "),
            None,
            None,
            false,
        );
    }

    let device_name = sanitize_line(
        entry
            .get("device")
            .and_then(Value::as_object)
            .and_then(|d| d.get("name"))
            .and_then(Value::as_str),
        80,
    );

    let status = if notice {
        "info"
    } else {
        match decision {
            Some("use" | "all") => "applied",
            Some("skip") => "declined",
            Some("timeout") => "expired",
            _ => return Err(ERR_INVALID_DATA),
        }
    };
    let whole = entry.get("files").is_some_and(|v| !v.is_null());
    let mode = if notice {
        "notice"
    } else if folder_trust {
        "folder_trust"
    } else if instructions {
        "instructions"
    } else if whole {
        "settings"
    } else {
        "mcp"
    };

    let digest = compute_digest(&Digest {
        kind: "project_mcp",
        id,
        notice,
        instructions,
        folder_trust,
        decision,
        device_name: (!device_name.is_empty()).then_some(device_name.as_str()),
        files: entry.get("files").filter(|v| !v.is_null()),
        servers: server_digests
            .iter()
            .map(|&(name, target)| ServerDigest { name, target })
            .collect(),
        items: item_digests
            .iter()
            .map(|&(kind, target)| ItemDigest { kind, target })
            .collect(),
        self_run: entry.get("selfRun").filter(|v| !v.is_null()),
    })?;

    let mut pmcp = Map::new();
    pmcp.insert("mode".to_owned(), Value::String(mode.to_owned()));
    pmcp.insert(
        "decision".to_owned(),
        decision.map_or(Value::Null, |d| Value::String(d.to_owned())),
    );
    pmcp.insert(
        "files".to_owned(),
        Value::Array(sanitized_files.into_iter().map(Value::String).collect()),
    );
    pmcp.insert("items".to_owned(), Value::Array(structured_items));
    if !sanitized_self_run.is_empty() {
        pmcp.insert(
            "selfRun".to_owned(),
            Value::Array(sanitized_self_run.into_iter().map(Value::String).collect()),
        );
    }
    if !device_name.is_empty() {
        pmcp.insert("deviceName".to_owned(), Value::String(device_name));
    }

    let summary = if notice {
        "Project config active in harness".to_owned()
    } else if let Some(d) = decision {
        format!("Decision: {d}")
    } else {
        let total = servers.len() + items.len();
        format!("{total} declared item{}", if total == 1 { "" } else { "s" })
    };

    let review = json!({
        "kind": "project_mcp",
        "status": status,
        "digest": digest,
        "risk": "info",
        "op": if whole { "project_config" } else { "project_mcp" },
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "projectMcp": Value::Object(pmcp),
        "actions": [],
    });
    let title = if whole {
        "Project config approval"
    } else {
        "Project MCP approval"
    };
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title.to_owned(), body, review))
}

fn project_settings_change(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    // `settled()` resolves null outcome into `{ kind: "ended" }`.
    let settled_outcome = match entry.get("outcome") {
        None | Some(Value::Null) => json!({ "kind": "ended" }),
        Some(v) => v.clone(),
    };
    let out_obj = settled_outcome.as_object().ok_or(ERR_INVALID_DATA)?;
    let out_kind = out_obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let can_undo = out_kind == "changed"
        && out_obj.get("undone") != Some(&Value::Bool(true))
        && out_obj.get("stale") != Some(&Value::Bool(true));

    #[derive(Serialize)]
    struct ItemDigest<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to: Option<&'a Value>,
        warning: &'a Value,
    }
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        asked: &'a Value,
        outcome: &'a Value,
        items: Vec<ItemDigest<'a>>,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let items = entry
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut rows = Vec::new();
    let mut has_warning = false;
    let mut digest_items = Vec::with_capacity(items.len());

    for (idx, item) in items.iter().enumerate() {
        let io = item.as_object().ok_or(ERR_INVALID_DATA)?;
        let from_obj = io.get("from").and_then(Value::as_object);
        let to_obj = io.get("to").and_then(Value::as_object);
        digest_items.push(ItemDigest {
            id: io.get("id"),
            from: from_obj.and_then(|f| f.get("value")),
            to: to_obj.and_then(|t| t.get("value")),
            warning: io.get("warning").unwrap_or(&Value::Null),
        });
        if idx >= MAX_SCOPE_ITEMS {
            continue;
        }
        let place = sanitize_line(io.get("place").and_then(Value::as_str), 60);
        let name = sanitize_line(io.get("name").and_then(Value::as_str), 60);
        let raw_from = from_obj
            .and_then(|f| f.get("text"))
            .and_then(Value::as_str)
            .map(trim_js)
            .unwrap_or("");
        let raw_to = to_obj
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .map(trim_js)
            .unwrap_or("");
        let from_text = sanitize_line(Some(raw_from), MAX_VALUE_CHARS);
        let to_text = sanitize_line(Some(raw_to), MAX_VALUE_CHARS);
        if name.is_empty()
            || from_text.is_empty()
            || to_text.is_empty()
            || raw_from.chars().count() > MAX_VALUE_CHARS
            || raw_to.chars().count() > MAX_VALUE_CHARS
        {
            continue;
        }
        let warn = match io.get("warning").and_then(Value::as_str) {
            Some(w) => {
                let s = sanitize_line(Some(w), MAX_WARNING_CHARS);
                if !s.is_empty() {
                    has_warning = true;
                    Some(s)
                } else {
                    None
                }
            }
            None => None,
        };
        let label = if place.is_empty() {
            name
        } else {
            format!("{place} \u{203a} {name}")
        };
        push_row(
            &mut rows,
            &label,
            &to_text,
            Some(&from_text),
            warn.as_deref(),
            false,
        );
    }

    let status = match out_kind {
        "changed" => {
            if out_obj.get("undone") == Some(&Value::Bool(true)) {
                "undone"
            } else {
                "applied"
            }
        }
        "declined" => "declined",
        "expired" => "expired",
        "ended" => "ended",
        "failed" => "failed",
        _ => return Err(ERR_INVALID_DATA),
    };
    let summary = if out_kind == "failed" {
        sanitize_line(
            out_obj.get("message").and_then(Value::as_str),
            MAX_SUMMARY_CHARS,
        )
    } else {
        format!(
            "{} setting{}",
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        )
    };
    let digest = compute_digest(&Digest {
        kind: "settings_change",
        id,
        asked: entry.get("asked").unwrap_or(&Value::Null),
        outcome: &settled_outcome,
        items: digest_items,
    })?;

    let warning = has_warning
        .then_some("Includes sensitive setting changes that always ask before taking effect.");
    let actions = if can_undo
        && rows.len() == items.len()
        && crate::desktop::management::turn::edits::setting_patches(items).is_ok()
    {
        vec![json!({ "id": "undo", "style": "secondary" })]
    } else {
        Vec::new()
    };
    let mut review = Map::new();
    review.insert(
        "kind".to_owned(),
        Value::String("settings_change".to_owned()),
    );
    review.insert("status".to_owned(), Value::String(status.to_owned()));
    review.insert("digest".to_owned(), Value::String(digest));
    review.insert(
        "risk".to_owned(),
        Value::String(if has_warning { "high" } else { "info" }.to_owned()),
    );
    review.insert("op".to_owned(), Value::String("change".to_owned()));
    review.insert("summary".to_owned(), Value::String(summary.clone()));
    review.insert(
        "rows".to_owned(),
        Value::Array(rows.iter().map(Row::to_value).collect()),
    );
    if let Some(w) = warning {
        review.insert("warning".to_owned(), Value::String(w.to_owned()));
    }
    review.insert("actions".to_owned(), Value::Array(actions));

    let title = if items.len() == 1 && !rows.is_empty() {
        format!("Settings \u{00b7} {}", rows[0].label)
    } else {
        format!("Settings change ({})", items.len())
    };
    let clean_title = sanitize_line(Some(&title), MAX_TITLE_CHARS);
    let body = build_body(Some(&summary), &rows, warning);
    Ok(wrap_review_message(
        clean_title,
        body,
        Value::Object(review),
    ))
}

fn project_control_ask(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        surface: &'a str,
        step: &'a str,
        target: Option<&'a str>,
        reason: &'a Value,
        outcome: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let surface = entry
        .get("surface")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let step = entry
        .get("step")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    // `settled()` resolves null outcome to "ended".
    let outcome = entry
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("ended");

    let mut rows = Vec::new();
    push_row(&mut rows, "Surface", surface, None, None, false);
    push_row(&mut rows, "Step", step, None, None, false);
    if let Some(target) = entry
        .get("target")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let lower = trim_js(target).to_ascii_lowercase();
        let val = if lower.starts_with("http://") || lower.starts_with("https://") {
            sanitize_url(Some(target))
        } else {
            sanitize_line(Some(target), MAX_VALUE_CHARS)
        };
        push_row(&mut rows, "Target", &val, None, None, false);
    }
    if let Some(reason) = entry
        .get("reason")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Reason", reason, None, None, false);
    }

    let status = match outcome {
        "done" => "applied",
        "skipped" => "declined",
        _ => "ended",
    };
    let digest = compute_digest(&Digest {
        kind: "control_ask",
        id,
        surface,
        step,
        target: entry.get("target").and_then(Value::as_str),
        reason: entry.get("reason").unwrap_or(&Value::Null),
        outcome,
    })?;
    let summary = format!("Outcome: {outcome}");
    let review = json!({
        "kind": "control_ask",
        "status": status,
        "digest": digest,
        "risk": "info",
        "op": step,
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Control handoff \u{00b7} {surface}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_surface_access(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct UploadFileDigest<'a> {
        name: &'a Value,
        size: &'a Value,
    }
    #[derive(Serialize)]
    struct UploadDigest<'a> {
        url: &'a Value,
        files: Vec<UploadFileDigest<'a>>,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        surface: &'a str,
        target_id: &'a Value,
        target_name: &'a Value,
        read_only: bool,
        passwords: bool,
        rename: Option<&'a str>,
        browser_target: bool,
        browser_upload: Option<UploadDigest<'a>>,
        decision: &'a str,
        revoked: bool,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let surface = entry
        .get("surface")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    // `settled()` resolves null decision to "timeout".
    let decision = entry
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("timeout");
    let revoked = entry.get("revoked") == Some(&Value::Bool(true));

    let mut rows = Vec::new();
    push_row(&mut rows, "Surface", surface, None, None, false);
    let target_name = entry
        .get("targetName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(surface);
    push_row(&mut rows, "Target", target_name, None, None, false);

    let read_only = entry.get("readOnly") == Some(&Value::Bool(true));
    let passwords = entry.get("passwords") == Some(&Value::Bool(true));
    let rename = entry
        .get("rename")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let browser_target = entry.get("browserTarget") == Some(&Value::Bool(true));

    let mut flags = Vec::new();
    if read_only {
        flags.push("read-only".to_owned());
    }
    if passwords {
        flags.push("password typing enabled".to_owned());
    }
    if let Some(rn) = rename {
        flags.push(format!("rename to {}", sanitize_line(Some(rn), 40)));
    }
    if browser_target {
        flags.push("cross-profile browser switch".to_owned());
    }
    if !flags.is_empty() {
        push_row(
            &mut rows,
            "Scope",
            &flags.join(" \u{00b7} "),
            None,
            None,
            false,
        );
    }

    let upload_digest = if let Some(up) = entry.get("browserUpload").and_then(Value::as_object) {
        let up_url = sanitize_url(up.get("url").and_then(Value::as_str));
        push_row(&mut rows, "Upload destination", &up_url, None, None, true);
        let files = up
            .get("files")
            .and_then(Value::as_array)
            .ok_or(ERR_INVALID_DATA)?;
        let mut names = Vec::new();
        let mut f_digests = Vec::with_capacity(files.len());
        for (idx, f) in files.iter().enumerate() {
            let fo = f.as_object().ok_or(ERR_INVALID_DATA)?;
            f_digests.push(UploadFileDigest {
                name: fo.get("name").unwrap_or(&Value::Null),
                size: fo.get("size").unwrap_or(&Value::Null),
            });
            if idx < MAX_SCOPE_ITEMS {
                let raw = fo
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| fo.get("path").and_then(Value::as_str));
                let bn = safe_path_basename(raw);
                if !bn.is_empty() {
                    names.push(bn);
                }
            }
        }
        let suffix = if names.is_empty() {
            String::new()
        } else {
            format!(" ({})", names.join(", "))
        };
        push_row(
            &mut rows,
            "Local files",
            &format!(
                "{} file{}{suffix}",
                files.len(),
                if files.len() == 1 { "" } else { "s" }
            ),
            None,
            None,
            false,
        );
        Some(UploadDigest {
            url: up.get("url").unwrap_or(&Value::Null),
            files: f_digests,
        })
    } else {
        None
    };

    let status = match decision {
        "allow" => {
            if revoked {
                "undone"
            } else {
                "applied"
            }
        }
        "deny" => "declined",
        _ => "expired",
    };
    let digest = compute_digest(&Digest {
        kind: "surface_access",
        id,
        surface,
        target_id: entry.get("targetId").unwrap_or(&Value::Null),
        target_name: entry.get("targetName").unwrap_or(&Value::Null),
        read_only,
        passwords,
        rename,
        browser_target,
        browser_upload: upload_digest,
        decision,
        revoked,
    })?;
    let summary = format!("Access {}", if revoked { "revoked" } else { decision });
    let review = json!({
        "kind": "surface_access",
        "status": status,
        "digest": digest,
        "risk": "info",
        "op": surface,
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Surface access \u{00b7} {surface}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_device_access(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        device_id: &'a Value,
        device_name: &'a Value,
        decision: &'a str,
        revoked: bool,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let decision = entry
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("timeout");
    let revoked = entry.get("revoked") == Some(&Value::Bool(true));
    let device_name = entry
        .get("deviceName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let mut rows = Vec::new();
    push_row(
        &mut rows,
        "Device",
        device_name.unwrap_or("Mobile device"),
        None,
        None,
        false,
    );

    let status = match decision {
        "deny" => "declined",
        "timeout" => "expired",
        _ => {
            if revoked {
                "undone"
            } else {
                "applied"
            }
        }
    };
    let digest = compute_digest(&Digest {
        kind: "device_access",
        id,
        device_id: entry.get("deviceId").unwrap_or(&Value::Null),
        device_name: entry.get("deviceName").unwrap_or(&Value::Null),
        decision,
        revoked,
    })?;
    let summary = format!(
        "Device access {}",
        if revoked { "revoked" } else { decision }
    );
    let review = json!({
        "kind": "device_access",
        "status": status,
        "digest": digest,
        "risk": "info",
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!(
            "Device access \u{00b7} {}",
            device_name.unwrap_or("Device")
        )),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_browser_origin(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        request_id: &'a Value,
        origin: &'a str,
        decision: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let origin = entry
        .get("origin")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let decision = entry
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("timeout");

    let mut rows = Vec::new();
    let clean_origin = sanitize_url(Some(origin));
    push_row(&mut rows, "Site", &clean_origin, None, None, true);

    let status = match decision {
        "deny" => "declined",
        "timeout" => "expired",
        _ => "applied",
    };
    let digest = compute_digest(&Digest {
        kind: "browser_origin",
        id,
        request_id: entry.get("requestId").unwrap_or(&Value::Null),
        origin,
        decision,
    })?;
    let summary = format!("Origin {decision}");
    let review = json!({
        "kind": "browser_origin",
        "status": status,
        "digest": digest,
        "risk": "info",
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "actions": [],
    });
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(
        "Browser site access".to_owned(),
        body,
        review,
    ))
}

fn format_bot_job_link(job: &Map<String, Value>, index: usize) -> Result<Value, &'static str> {
    let place = if job.get("workspace") == Some(&Value::Bool(true)) {
        "Bot workspace".to_owned()
    } else {
        sanitize_line(job.get("projectName").and_then(Value::as_str), 60)
    };
    let host = sanitize_line(job.get("targetHostName").and_then(Value::as_str), 40);
    let extra = if let Some(b) = job
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        sanitize_line(Some(b), 40)
    } else {
        job.get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mut meta_parts = Vec::new();
    if !place.is_empty() {
        meta_parts.push(place);
    }
    if !host.is_empty() {
        meta_parts.push(host);
    }
    if !extra.is_empty() {
        meta_parts.push(extra);
    }
    let status = job
        .get("status")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    if status == "queued"
        && job
            .get("waitsFor")
            .is_some_and(|v| !v.is_null() && v != &Value::String(String::new()))
    {
        meta_parts.push("Waiting for previous job".to_owned());
    }
    let label = {
        let t = sanitize_line(job.get("title").and_then(Value::as_str), MAX_LABEL_CHARS);
        if t.is_empty() {
            format!("Job {}", index + 1)
        } else {
            t
        }
    };
    let kind = if job
        .get("sessionId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        "session"
    } else {
        "bot"
    };
    let mut link = Map::new();
    link.insert("key".to_owned(), Value::String(format!("job:{index}")));
    link.insert("label".to_owned(), Value::String(label));
    if !meta_parts.is_empty() {
        link.insert(
            "meta".to_owned(),
            Value::String(meta_parts.join(" \u{00b7} ")),
        );
    }
    link.insert("status".to_owned(), Value::String(status.to_owned()));
    link.insert("kind".to_owned(), Value::String(kind.to_owned()));
    link.insert("clickable".to_owned(), Value::Bool(true));
    Ok(Value::Object(link))
}

fn project_bot_event(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        event: &'a str,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let event = entry
        .get("event")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let bot_name = entry
        .get("botName")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;

    let digest = compute_digest(&Digest {
        kind: "bot_event",
        id,
        event,
    })?;
    let summary = sanitize_line(Some(&format!("{bot_name} {event}")), MAX_SUMMARY_CHARS);
    let review = json!({
        "kind": "bot_event",
        "status": "info",
        "digest": digest,
        "risk": "info",
        "op": event,
        "summary": summary,
        "rows": [],
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Bot \u{00b7} {bot_name} {event}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &[], None);
    Ok(wrap_review_message(title, body, review))
}

fn project_bot_notice(entry: &Map<String, Value>) -> Result<Value, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JobDigest<'a> {
        request_id: &'a Value,
        status: &'a Value,
        session_id: &'a Value,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        bot_id: &'a Value,
        request_id: &'a Value,
        source_kind: &'a str,
        source_label: &'a str,
        job: JobDigest<'a>,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let source_kind = entry
        .get("sourceKind")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let source_label = entry
        .get("sourceLabel")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let job = entry
        .get("job")
        .and_then(Value::as_object)
        .ok_or(ERR_INVALID_DATA)?;

    let source_type = match source_kind {
        "webhook" => "Webhook",
        "routine" => "Routine",
        _ => "Channel",
    };

    let mut rows = Vec::new();
    push_row(
        &mut rows,
        "Source",
        &format!("{source_type} \u{00b7} {source_label}"),
        None,
        None,
        false,
    );
    if let Some(sender) = entry
        .get("senderLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "From", sender, None, None, false);
    }
    if let Some(asked) = entry
        .get("asked")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Request", asked, None, None, false);
    }
    if let Some(level) = job
        .get("level")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        push_row(&mut rows, "Level", level, None, None, false);
    }
    if matches!(source_kind, "channel" | "webhook") {
        push_row(
            &mut rows,
            "Origin",
            "External trigger (visible only to you, not sent to Bot)",
            None,
            None,
            false,
        );
    }

    let bot_links = vec![format_bot_job_link(job, 0)?];
    let digest = compute_digest(&Digest {
        kind: "bot_notice",
        id,
        bot_id: entry.get("botId").unwrap_or(&Value::Null),
        request_id: entry.get("requestId").unwrap_or(&Value::Null),
        source_kind,
        source_label,
        job: JobDigest {
            request_id: job.get("requestId").unwrap_or(&Value::Null),
            status: job.get("status").unwrap_or(&Value::Null),
            session_id: job.get("sessionId").unwrap_or(&Value::Null),
        },
    })?;
    let summary = sanitize_line(
        Some(&format!("{source_type} \u{00b7} {source_label}")),
        MAX_SUMMARY_CHARS,
    );
    let review = json!({
        "kind": "bot_notice",
        "status": "info",
        "digest": digest,
        "risk": "info",
        "op": source_kind,
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "botLinks": bot_links,
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Bot trigger \u{00b7} {source_label}")),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(wrap_review_message(title, body, review))
}

fn project_bot_receipt(entry: &Map<String, Value>) -> Result<Option<Value>, &'static str> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct JobDigest<'a> {
        request_id: &'a Value,
        status: &'a Value,
        session_id: &'a Value,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Digest<'a> {
        kind: &'static str,
        id: &'a str,
        bot_id: &'a Value,
        jobs: Vec<JobDigest<'a>>,
    }

    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let jobs = entry
        .get("jobs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if jobs.is_empty() {
        return Ok(None);
    }
    let mut bot_links = Vec::new();
    let mut job_digests = Vec::with_capacity(jobs.len());
    for (idx, j) in jobs.iter().enumerate() {
        let jo = j.as_object().ok_or(ERR_INVALID_DATA)?;
        if idx < MAX_SCOPE_ITEMS {
            bot_links.push(format_bot_job_link(jo, idx)?);
        }
        job_digests.push(JobDigest {
            request_id: jo.get("requestId").unwrap_or(&Value::Null),
            status: jo.get("status").unwrap_or(&Value::Null),
            session_id: jo.get("sessionId").unwrap_or(&Value::Null),
        });
    }
    let mut rows = Vec::new();
    if jobs.len() > MAX_SCOPE_ITEMS {
        push_row(
            &mut rows,
            "Jobs",
            &format!("{} total (showing first {MAX_SCOPE_ITEMS})", jobs.len()),
            None,
            None,
            false,
        );
    }

    let digest = compute_digest(&Digest {
        kind: "bot_receipt",
        id,
        bot_id: entry.get("botId").unwrap_or(&Value::Null),
        jobs: job_digests,
    })?;
    let summary = format!(
        "Dispatched {} job{}",
        jobs.len(),
        if jobs.len() == 1 { "" } else { "s" }
    );
    let review = json!({
        "kind": "bot_receipt",
        "status": "info",
        "digest": digest,
        "risk": "info",
        "summary": summary,
        "rows": rows.iter().map(Row::to_value).collect::<Vec<_>>(),
        "botLinks": bot_links,
        "actions": [],
    });
    let title = sanitize_line(
        Some(&format!("Bot jobs \u{00b7} {}", jobs.len())),
        MAX_TITLE_CHARS,
    );
    let body = build_body(Some(&summary), &rows, None);
    Ok(Some(wrap_review_message(title, body, review)))
}
