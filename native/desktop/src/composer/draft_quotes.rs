//! Draft quote chips and clipboard quote round-trip for the composer.
//!
//! Aligns with upstream `draft-quotes.ts`, `editor-chips.tsx`, and `chip-view.tsx`:
//! long quoted passages stay collapsed as removable, previewable chips instead of
//! flooding the editor with raw `> ...` lines, expand to clean Markdown blockquotes
//! on send or copy, and round-trip cleanly across copy/paste inside Kettu without
//! interfering with IME composition or normal multi-paragraph pasting.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    ops::Range,
};

use gpui::{Context, Div, FontWeight, MouseButton, Window, div, prelude::*, px};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};
use serde::{Deserialize, Serialize};

pub(crate) use crate::thread::quote::{
    QuoteDraftResult, format_quote_block, merge_quote_into_draft, normalize_quote_text,
    quote_line_count, quote_summary,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

/// Custom clipboard MIME identifier matching upstream `CLIPBOARD_QUOTES_MIME`.
#[allow(dead_code)]
pub(crate) const CLIPBOARD_QUOTES_MIME: &str = "application/x-kettu-quotes";

/// Maximum quotes retained per composer draft (matching upstream `MAX_STORED_QUOTES`).
pub(crate) const MAX_STORED_QUOTES: usize = 64;

const MAX_QUOTE_ID_LEN: usize = 64;
const MAX_CLIPBOARD_CACHE: usize = 8;
const TOKEN_PREFIX: &str = "[[quote:";
const TOKEN_SUFFIX: &str = "]]";

/// One passage quote attached to a composer draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftQuote {
    pub(crate) id: String,
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) start: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) end: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) turn_number: Option<usize>,
}

/// Input payload for recording a new draft quote chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftQuoteInput {
    pub(crate) text: String,
    pub(crate) entry_id: Option<String>,
    pub(crate) start: Option<usize>,
    pub(crate) end: Option<usize>,
    pub(crate) turn_number: Option<usize>,
}

impl DraftQuoteInput {
    pub(crate) fn from_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            entry_id: None,
            start: None,
            end: None,
            turn_number: None,
        }
    }
}

/// Resolved inline `[[quote:<id>]]` token inside draft text.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchedQuoteToken {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) quote: DraftQuote,
    pub(crate) label: String,
}

/// Serialized payload for Kettu composer clipboard round-trip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ClipboardQuotesPayload {
    pub(crate) raw: String,
    pub(crate) quotes: Vec<DraftQuote>,
}

/// Outcome of adding a new quote chip to a session draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AddQuoteOutcome {
    Added(DraftQuote),
    Empty,
    TooLong,
}

/// Outcome of inspecting clipboard text during composer paste.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PasteQuotesResult {
    /// Clipboard content is not a Kettu quote payload; fall through to normal paste.
    NotQuote,
    /// Importing the pasted quotes would exceed the prompt UTF-16 limit.
    TooLong,
    /// Quote chips were imported cleanly; `remaining_text` holds any accompanying
    /// non-quote text to insert at the caret (empty when only quote chips were pasted).
    Inserted {
        remaining_text: String,
        added: Vec<DraftQuote>,
    },
}

/// Inline document token representing quote `id`.
pub(crate) fn quote_token(id: &str) -> String {
    format!("{TOKEN_PREFIX}{id}{TOKEN_SUFFIX}")
}

/// Whether `id` matches upstream `[A-Za-z0-9_-]+` within safe length bounds.
pub(crate) fn is_valid_quote_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_QUOTE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Computes the byte range to delete when removing an inline chip token, swallowing
/// one adjacent ASCII space so surrounding text keeps clean spacing.
pub(crate) fn chip_removal_range(doc: &str, from: usize, to: usize) -> (usize, usize) {
    let from = from.min(doc.len());
    let to = to.clamp(from, doc.len());
    if !doc.is_char_boundary(from) || !doc.is_char_boundary(to) {
        return (from, to);
    }
    let after_space = doc[to..].starts_with(' ');
    if after_space {
        return (from, to + 1);
    }
    let before_space = doc[..from].ends_with(' ');
    if before_space {
        return (from - 1, to);
    }
    (from, to)
}

/// Scans all syntactically valid `[[quote:<id>]]` token spans in `text`, in order.
fn scan_quote_token_spans(text: &str) -> Vec<(usize, usize, &str)> {
    if !text.contains(TOKEN_PREFIX) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = text[cursor..].find(TOKEN_PREFIX) {
        let start = cursor + rel_start;
        let id_start = start + TOKEN_PREFIX.len();
        let Some(rel_end) = text[id_start..].find(TOKEN_SUFFIX) else {
            break;
        };
        let id_end = id_start + rel_end;
        let id = &text[id_start..id_end];
        if is_valid_quote_id(id) {
            let end = id_end + TOKEN_SUFFIX.len();
            out.push((start, end, id));
            cursor = end;
        } else {
            cursor = id_start;
        }
    }
    out
}

/// Finds every resolved inline quote token in `text`, in document order.
pub(crate) fn find_quote_tokens(text: &str, quotes: &[DraftQuote]) -> Vec<MatchedQuoteToken> {
    if quotes.is_empty() || !text.contains(TOKEN_PREFIX) {
        return Vec::new();
    }
    let by_id: HashMap<&str, &DraftQuote> = quotes.iter().map(|q| (q.id.as_str(), q)).collect();
    let mut matches = Vec::new();
    for (from, to, id) in scan_quote_token_spans(text) {
        if let Some(&quote) = by_id.get(id) {
            matches.push(MatchedQuoteToken {
                from,
                to,
                quote: quote.clone(),
                label: quote_summary(&quote.text),
            });
        }
    }
    matches
}

/// Deduplicated quotes referenced inline inside `text`, preserving first-appearance order.
pub(crate) fn referenced_draft_quotes(text: &str, quotes: &[DraftQuote]) -> Vec<DraftQuote> {
    if quotes.is_empty() || !text.contains(TOKEN_PREFIX) {
        return Vec::new();
    }
    let by_id: HashMap<&str, &DraftQuote> = quotes.iter().map(|q| (q.id.as_str(), q)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (_, _, id) in scan_quote_token_spans(text) {
        if !seen.insert(id) {
            continue;
        }
        if let Some(&quote) = by_id.get(id) {
            out.push(quote.clone());
        }
    }
    out
}

/// Expands resolved inline `[[quote:<id>]]` tokens in `text` into standard Markdown
/// blockquotes separated by blank lines. Text without resolved tokens is returned verbatim.
pub(crate) fn serialize_composer_quotes(text: &str, quotes: &[DraftQuote]) -> String {
    if quotes.is_empty() || !text.contains(TOKEN_PREFIX) {
        return text.to_owned();
    }
    let tokens = find_quote_tokens(text, quotes);
    if tokens.is_empty() {
        return text.to_owned();
    }

    let mut parts: Vec<String> = Vec::new();
    let mut cursor = 0usize;

    let push_text = |parts: &mut Vec<String>, raw: &str, after_quote: bool, before_quote: bool| {
        let mut chunk = raw;
        if after_quote {
            chunk = chunk.trim_start();
        }
        if before_quote {
            chunk = chunk.trim_end();
        }
        if !chunk.is_empty() {
            parts.push(chunk.to_owned());
        }
    };

    for (idx, token) in tokens.iter().enumerate() {
        push_text(&mut parts, &text[cursor..token.from], idx > 0, true);
        if let Some(block) = format_quote_block(&token.quote.text) {
            parts.push(block);
        }
        cursor = token.to;
    }
    push_text(&mut parts, &text[cursor..], true, false);

    parts.join("\n\n")
}

/// Composes the final prompt text from the composer editor string `raw` and attached
/// `quotes` chips:
/// - Expands any inline `[[quote:<id>]]` tokens in document order.
/// - Prepends any standalone chip-tray quotes (not referenced inline) as Markdown
///   blockquotes separated by blank lines, keeping multi-paragraph user text intact.
pub(crate) fn compose_draft_with_quotes(raw: &str, quotes: &[DraftQuote]) -> String {
    if quotes.is_empty() {
        return raw.to_owned();
    }
    let referenced: BTreeSet<String> = referenced_draft_quotes(raw, quotes)
        .into_iter()
        .map(|q| q.id)
        .collect();
    let mut parts: Vec<String> = Vec::new();
    for quote in quotes {
        if referenced.contains(&quote.id) {
            continue;
        }
        if let Some(block) = format_quote_block(&quote.text) {
            parts.push(block);
        }
    }
    let expanded_body = serialize_composer_quotes(raw, quotes);
    if !expanded_body.trim().is_empty() {
        parts.push(expanded_body);
    }
    parts.join("\n\n")
}

/// Outcome of expanding a quote chip inline into the editor text as Markdown blockquote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExpandQuoteResult {
    Empty,
    TooLong,
    Expanded(String),
}

/// Expands one quote chip into Markdown blockquote text merged with `existing` while
/// preserving existing draft content and enforcing UTF-16 limits across remaining chips.
pub(crate) fn expand_quote_into_text(
    existing: &str,
    quote: &DraftQuote,
    remaining_quotes: &[DraftQuote],
    max_utf16_units: Option<usize>,
) -> ExpandQuoteResult {
    let cleaned_existing = remove_inline_token(existing, &quote.id);
    let base = cleaned_existing.as_deref().unwrap_or(existing);
    let merged = match merge_quote_into_draft(base, &quote.text, None) {
        QuoteDraftResult::Merged(merged) => merged,
        QuoteDraftResult::Empty => return ExpandQuoteResult::Empty,
        QuoteDraftResult::TooLong => return ExpandQuoteResult::TooLong,
    };

    if let Some(limit) = max_utf16_units
        && serialized_utf16_units(&merged, remaining_quotes) > limit
    {
        return ExpandQuoteResult::TooLong;
    }
    ExpandQuoteResult::Expanded(merged)
}

/// Inserts `inserted` at `selection` inside `current`, clamping byte indices to valid
/// UTF-8 character boundaries and returning the updated text and next caret offset.
pub(crate) fn insert_text_at_selection(
    current: &str,
    selection: Range<usize>,
    inserted: &str,
) -> (String, usize) {
    let start = clamp_char_boundary(current, selection.start.min(selection.end));
    let end = clamp_char_boundary(current, selection.start.max(selection.end));
    let mut updated = String::with_capacity(current.len() - (end - start) + inserted.len());
    updated.push_str(&current[..start]);
    updated.push_str(inserted);
    updated.push_str(&current[end..]);
    (updated, start + inserted.len())
}

/// Removes `selection` from `current` (for Cut) and prunes any quote chips whose inline
/// tokens were in the cut range and no longer appear in the remaining text.
pub(crate) fn remove_range_and_prune_quotes(
    current: &str,
    selection: Range<usize>,
    quotes: &mut SessionQuotes,
) -> (String, usize) {
    let start = clamp_char_boundary(current, selection.start.min(selection.end));
    let end = clamp_char_boundary(current, selection.start.max(selection.end));
    let cut_slice = &current[start..end];
    let cut_ids: Vec<String> = referenced_draft_quotes(cut_slice, quotes.items())
        .into_iter()
        .map(|q| q.id)
        .collect();
    let (updated, caret) = insert_text_at_selection(current, start..end, "");
    if !cut_ids.is_empty() {
        let still_referenced: BTreeSet<String> = referenced_draft_quotes(&updated, quotes.items())
            .into_iter()
            .map(|q| q.id)
            .collect();
        for id in cut_ids {
            if !still_referenced.contains(&id) {
                let _ = quotes.remove(&id, &updated);
            }
        }
    }
    (updated, caret)
}

fn clamp_char_boundary(text: &str, byte_ix: usize) -> usize {
    let mut idx = byte_ix.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Counts UTF-16 code units of the composed draft + quotes for host prompt-limit checks.
pub(crate) fn serialized_utf16_units(raw: &str, quotes: &[DraftQuote]) -> usize {
    compose_draft_with_quotes(raw, quotes)
        .encode_utf16()
        .count()
}

/// Serializes `raw` and its referenced quotes for internal clipboard round-trip.
pub(crate) fn encode_clipboard_quotes(raw: &str, quotes: &[DraftQuote]) -> Option<String> {
    let referenced = referenced_draft_quotes(raw, quotes);
    if referenced.is_empty() {
        return None;
    }
    serde_json::to_string(&ClipboardQuotesPayload {
        raw: raw.to_owned(),
        quotes: referenced,
    })
    .ok()
}

/// Decodes and validates a clipboard quotes JSON payload, returning `None` on invalid input.
pub(crate) fn decode_clipboard_quotes(payload: &str) -> Option<ClipboardQuotesPayload> {
    if payload.trim().is_empty() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(payload).ok()?;
    let obj = parsed.as_object()?;
    let raw = obj.get("raw")?.as_str()?.to_owned();
    let arr = obj.get("quotes")?.as_array()?;
    let mut quotes = Vec::new();
    for item in arr {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        if !is_valid_quote_id(id) {
            continue;
        }
        let Some(text) = rec.get("text").and_then(|v| v.as_str()) else {
            continue;
        };
        let normalized = normalize_quote_text(text);
        if normalized.is_empty() {
            continue;
        }
        let entry_id = rec
            .get("entryId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let start = rec
            .get("start")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok());
        let end = rec
            .get("end")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok());
        let turn_number = rec
            .get("turnNumber")
            .and_then(|v| v.as_u64())
            .filter(|&n| n >= 1)
            .and_then(|n| usize::try_from(n).ok());
        quotes.push(DraftQuote {
            id: id.to_owned(),
            text: normalized,
            entry_id,
            start,
            end,
            turn_number,
        });
    }
    if quotes.is_empty() {
        return None;
    }
    Some(ClipboardQuotesPayload { raw, quotes })
}

fn remove_inline_token(doc: &str, id: &str) -> Option<String> {
    let token = quote_token(id);
    if !doc.contains(&token) {
        return None;
    }
    let mut out = doc.to_owned();
    while let Some(from) = out.find(&token) {
        let to = from + token.len();
        let (cut_from, cut_to) = chip_removal_range(&out, from, to);
        out.replace_range(cut_from..cut_to, "");
    }
    Some(out)
}

fn strip_resolved_tokens_preserving_text(raw: &str, resolved_ids: &BTreeSet<String>) -> String {
    if !raw.contains(TOKEN_PREFIX) || resolved_ids.is_empty() {
        return raw.to_owned();
    }
    let mut out = raw.to_owned();
    for id in resolved_ids {
        if let Some(cleaned) = remove_inline_token(&out, id) {
            out = cleaned;
        }
    }
    out.trim().to_owned()
}

fn normalize_newlines_for_cache(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Per-session collection of draft quote chips and preview state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionQuotes {
    items: Vec<DraftQuote>,
    expanded_id: Option<String>,
    next_seq: u64,
}

impl SessionQuotes {
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn items(&self) -> &[DraftQuote] {
        &self.items
    }

    pub(crate) fn expanded_id(&self) -> Option<&str> {
        self.expanded_id.as_deref()
    }

    pub(crate) fn get(&self, id: &str) -> Option<&DraftQuote> {
        self.items.iter().find(|q| q.id == id)
    }

    fn alloc_id(&mut self, used: &mut BTreeSet<String>) -> String {
        loop {
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let candidate = format!("q{}", self.next_seq);
            if used.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn used_ids(&self, current_text: &str) -> BTreeSet<String> {
        let mut used: BTreeSet<String> = self.items.iter().map(|q| q.id.clone()).collect();
        for (_, _, id) in scan_quote_token_spans(current_text) {
            used.insert(id.to_owned());
        }
        used
    }

    /// Adds a new quote chip after normalizing text and verifying prompt UTF-16 bounds.
    pub(crate) fn add(
        &mut self,
        current_text: &str,
        input: DraftQuoteInput,
        max_utf16_units: Option<usize>,
    ) -> AddQuoteOutcome {
        let normalized = normalize_quote_text(&input.text);
        if normalized.is_empty() {
            return AddQuoteOutcome::Empty;
        }
        let mut used = self.used_ids(current_text);
        let id = self.alloc_id(&mut used);
        let quote = DraftQuote {
            id,
            text: normalized,
            entry_id: input.entry_id.filter(|s| !s.is_empty()),
            start: input.start,
            end: input.end,
            turn_number: input.turn_number.filter(|&n| n >= 1),
        };
        let mut candidate = self.items.clone();
        candidate.push(quote.clone());
        if candidate.len() > MAX_STORED_QUOTES {
            let overflow = candidate.len() - MAX_STORED_QUOTES;
            candidate.drain(0..overflow);
        }
        if let Some(limit) = max_utf16_units
            && serialized_utf16_units(current_text, &candidate) > limit
        {
            return AddQuoteOutcome::TooLong;
        }
        self.items = candidate;
        AddQuoteOutcome::Added(quote)
    }

    /// Removes one quote chip by `id`. Returns the removed quote and, if an inline
    /// `[[quote:<id>]]` token was present in `current_text`, the cleaned editor text.
    pub(crate) fn remove(
        &mut self,
        id: &str,
        current_text: &str,
    ) -> Option<(DraftQuote, Option<String>)> {
        let pos = self.items.iter().position(|q| q.id == id)?;
        let removed = self.items.remove(pos);
        if self.expanded_id.as_deref() == Some(id) {
            self.expanded_id = None;
        }
        let cleaned = remove_inline_token(current_text, id);
        Some((removed, cleaned))
    }

    /// Toggles the expandable inline preview card for `id`.
    pub(crate) fn toggle_preview(&mut self, id: &str) {
        if self.expanded_id.as_deref() == Some(id) {
            self.expanded_id = None;
        } else if self.items.iter().any(|q| q.id == id) {
            self.expanded_id = Some(id.to_owned());
        }
    }

    /// Collapses any expanded quote preview card. Returns `true` when one was open.
    pub(crate) fn collapse_preview(&mut self) -> bool {
        self.expanded_id.take().is_some()
    }

    pub(crate) fn is_preview_open(&self) -> bool {
        self.expanded_id.is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.expanded_id = None;
    }

    /// Clears all quote chips and strips any resolved inline `[[quote:<id>]]` tokens
    /// from `current_text`, returning the cleaned editor text when it changed.
    pub(crate) fn clear_cleaning_text(&mut self, current_text: &str) -> Option<String> {
        let ids: Vec<String> = self.items.iter().map(|q| q.id.clone()).collect();
        self.clear();
        let mut cleaned = None;
        for id in ids {
            let source = cleaned.as_deref().unwrap_or(current_text);
            if let Some(next) = remove_inline_token(source, &id) {
                cleaned = Some(next);
            }
        }
        cleaned
    }

    /// Extracts all quote chips for submit or stash, clearing the active draft chips.
    pub(crate) fn take_all(&mut self) -> Vec<DraftQuote> {
        self.expanded_id = None;
        std::mem::take(&mut self.items)
    }

    /// Restores quote chips after a failed send, stash swap, or cancelled turn;
    /// newer quotes with the same id win (matching upstream `restoreDraftQuotes`).
    pub(crate) fn restore(&mut self, incoming: Vec<DraftQuote>) {
        if incoming.is_empty() {
            return;
        }
        let existing_ids: BTreeSet<String> = self.items.iter().map(|q| q.id.clone()).collect();
        let mut merged: Vec<DraftQuote> = incoming
            .into_iter()
            .filter(|q| !existing_ids.contains(&q.id))
            .collect();
        merged.append(&mut self.items);
        if merged.len() > MAX_STORED_QUOTES {
            let overflow = merged.len() - MAX_STORED_QUOTES;
            merged.drain(0..overflow);
        }
        self.items = merged;
    }

    /// Imports quotes from a decoded clipboard payload, reusing matching entries,
    /// remapping colliding IDs, and returning accompanying non-quote text cleanly.
    pub(crate) fn import_payload(
        &mut self,
        current_text: &str,
        payload: &ClipboardQuotesPayload,
        max_utf16_units: Option<usize>,
    ) -> PasteQuotesResult {
        if payload.quotes.is_empty() {
            return PasteQuotesResult::NotQuote;
        }
        let mut used = self.used_ids(current_text);
        let mut next_items = self.items.clone();
        let mut added = Vec::new();
        let mut resolved_ids = BTreeSet::new();

        for incoming in &payload.quotes {
            resolved_ids.insert(incoming.id.clone());
            if next_items.iter().any(|q| {
                q.text == incoming.text
                    && q.entry_id == incoming.entry_id
                    && q.start == incoming.start
                    && q.end == incoming.end
                    && q.turn_number == incoming.turn_number
            }) {
                // Identical quote already attached in this draft; reuse without duplicating.
                continue;
            }
            let target_id = if used.contains(&incoming.id) {
                self.alloc_id(&mut used)
            } else {
                used.insert(incoming.id.clone());
                incoming.id.clone()
            };
            let imported = DraftQuote {
                id: target_id,
                ..incoming.clone()
            };
            next_items.push(imported.clone());
            added.push(imported);
        }

        if next_items.len() > MAX_STORED_QUOTES {
            let overflow = next_items.len() - MAX_STORED_QUOTES;
            next_items.drain(0..overflow);
        }

        let remaining_text = strip_resolved_tokens_preserving_text(&payload.raw, &resolved_ids);
        let combined_preview = if remaining_text.is_empty() {
            current_text.to_owned()
        } else if current_text.trim().is_empty() {
            remaining_text.clone()
        } else {
            format!("{current_text}\n{remaining_text}")
        };
        if let Some(limit) = max_utf16_units
            && serialized_utf16_units(&combined_preview, &next_items) > limit
        {
            return PasteQuotesResult::TooLong;
        }

        self.items = next_items;
        PasteQuotesResult::Inserted {
            remaining_text,
            added,
        }
    }
}

#[derive(Clone, Debug)]
struct ClipboardCacheEntry {
    plain_normalized: String,
    payload_json: String,
}

/// In-process clipboard quote round-trip cache (works identically on macOS, Windows, and Linux).
/// Writes standard Markdown blockquotes to the OS clipboard while caching structured quote
/// metadata so pasting inside Kettu restores quote chips losslessly across sessions.
#[derive(Default)]
pub(crate) struct QuoteClipboard {
    cache: VecDeque<ClipboardCacheEntry>,
}

impl QuoteClipboard {
    fn remember(&mut self, plain: &str, payload_json: String) {
        let plain_normalized = normalize_newlines_for_cache(plain);
        self.cache
            .retain(|entry| entry.plain_normalized != plain_normalized);
        self.cache.push_front(ClipboardCacheEntry {
            plain_normalized,
            payload_json,
        });
        self.cache.truncate(MAX_CLIPBOARD_CACHE);
    }

    /// Formats one quote chip as standard Markdown blockquote for the OS clipboard
    /// while caching structured quote metadata for lossless Kettu round-trip paste.
    pub(crate) fn copy_quote(&mut self, quote: &DraftQuote) -> Option<String> {
        let plain = format_quote_block(&quote.text)?;
        let raw = quote_token(&quote.id);
        if let Some(payload_json) = encode_clipboard_quotes(&raw, std::slice::from_ref(quote)) {
            self.remember(&plain, payload_json);
        }
        Some(plain)
    }

    /// Formats a copied composer text selection (with any inline `[[quote:<id>]]` tokens)
    /// into Markdown blockquotes and caches structured quote metadata for round-trip paste.
    pub(crate) fn copy_selection(
        &mut self,
        quotes: &[DraftQuote],
        raw_selection: &str,
    ) -> Option<String> {
        let payload_json = encode_clipboard_quotes(raw_selection, quotes)?;
        let plain = serialize_composer_quotes(raw_selection, quotes);
        self.remember(&plain, payload_json);
        Some(plain)
    }

    /// Formats all attached quote chips (plus optional draft text) into Markdown blockquotes
    /// and caches metadata for cross-session copy/cut/paste round-trip.
    pub(crate) fn copy_all_quotes(
        &mut self,
        quotes: &[DraftQuote],
        extra_text: &str,
    ) -> Option<String> {
        if quotes.is_empty() {
            return None;
        }
        let referenced: BTreeSet<String> = referenced_draft_quotes(extra_text, quotes)
            .into_iter()
            .map(|q| q.id)
            .collect();
        let mut raw_parts: Vec<String> = quotes
            .iter()
            .filter(|q| !referenced.contains(&q.id))
            .map(|q| quote_token(&q.id))
            .collect();
        if !extra_text.trim().is_empty() {
            raw_parts.push(extra_text.to_owned());
        }
        let raw = raw_parts.join("\n\n");
        let payload_json = encode_clipboard_quotes(&raw, quotes)?;
        let plain = compose_draft_with_quotes(extra_text, quotes);
        self.remember(&plain, payload_json);
        Some(plain)
    }

    /// Attempts to import Kettu quote chips from `clipboard_text` into `session`.
    /// Returns `PasteQuotesResult::NotQuote` for normal plain/multi-paragraph pastes so
    /// existing paste handling runs untouched.
    pub(crate) fn paste_into(
        &mut self,
        session: &mut SessionQuotes,
        current_text: &str,
        clipboard_text: &str,
        max_utf16_units: Option<usize>,
    ) -> PasteQuotesResult {
        let decoded = decode_clipboard_quotes(clipboard_text).or_else(|| {
            let normalized = normalize_newlines_for_cache(clipboard_text);
            let cached = self
                .cache
                .iter()
                .find(|entry| entry.plain_normalized == normalized)?;
            decode_clipboard_quotes(&cached.payload_json)
        });
        let Some(payload) = decoded else {
            return PasteQuotesResult::NotQuote;
        };
        session.import_payload(current_text, &payload, max_utf16_units)
    }
}

/// Standalone session-indexed quote store backed by `QuoteClipboard`.
#[allow(dead_code)]
#[derive(Default)]
pub(crate) struct QuoteStore {
    by_session: HashMap<usize, SessionQuotes>,
    clipboard: QuoteClipboard,
}

#[allow(dead_code)]
impl QuoteStore {
    pub(crate) fn session(&self, id: usize) -> Option<&SessionQuotes> {
        self.by_session.get(&id).filter(|s| !s.is_empty())
    }

    pub(crate) fn session_mut(&mut self, id: usize) -> &mut SessionQuotes {
        self.by_session.entry(id).or_default()
    }

    pub(crate) fn has_quotes(&self, id: usize) -> bool {
        self.by_session.get(&id).is_some_and(|s| !s.is_empty())
    }

    pub(crate) fn clear_session(&mut self, id: usize) {
        self.by_session.remove(&id);
    }

    /// Reindexes session keys after removing a session at `removed_idx` from `Workbench.sessions`.
    pub(crate) fn reindex_after_remove(&mut self, removed_idx: usize) {
        let old = std::mem::take(&mut self.by_session);
        for (idx, quotes) in old {
            if idx == removed_idx {
                continue;
            }
            let next_idx = if idx > removed_idx { idx - 1 } else { idx };
            self.by_session.insert(next_idx, quotes);
        }
    }

    pub(crate) fn copy_quote(&mut self, quote: &DraftQuote) -> Option<String> {
        self.clipboard.copy_quote(quote)
    }

    pub(crate) fn copy_selection(
        &mut self,
        session_id: usize,
        raw_selection: &str,
    ) -> Option<String> {
        let quotes = self.by_session.get(&session_id)?.items();
        self.clipboard.copy_selection(quotes, raw_selection)
    }

    pub(crate) fn copy_all_quotes(
        &mut self,
        session_id: usize,
        extra_text: &str,
    ) -> Option<String> {
        let quotes = self.by_session.get(&session_id)?.items().to_vec();
        self.clipboard.copy_all_quotes(&quotes, extra_text)
    }

    pub(crate) fn paste_from_clipboard(
        &mut self,
        session_id: usize,
        current_text: &str,
        clipboard_text: &str,
        max_utf16_units: Option<usize>,
    ) -> PasteQuotesResult {
        let session = self.by_session.entry(session_id).or_default();
        self.clipboard
            .paste_into(session, current_text, clipboard_text, max_utf16_units)
    }
}

/// Callbacks wired by `composer.rs` for interactive quote chip operations.
#[derive(Clone)]
pub(crate) struct QuoteChipActions<FToggle, FRemove, FCopy, FExpand, FClear> {
    pub(crate) on_toggle_preview: FToggle,
    pub(crate) on_remove: FRemove,
    pub(crate) on_copy: FCopy,
    pub(crate) on_expand_inline: FExpand,
    pub(crate) on_clear_all: FClear,
}

/// Renders the compact Draft Quote Chips strip and optional expanded preview card
/// inside the composer. Returns `None` when the session holds no quote chips.
pub(crate) fn render_quote_chips<FToggle, FRemove, FCopy, FExpand, FClear>(
    session_ix: usize,
    quotes: &SessionQuotes,
    focused: bool,
    t: Theme,
    actions: QuoteChipActions<FToggle, FRemove, FCopy, FExpand, FClear>,
    cx: &mut Context<Workbench>,
) -> Option<Div>
where
    FToggle:
        Fn(&mut Workbench, usize, String, &mut Window, &mut Context<Workbench>) + Clone + 'static,
    FRemove:
        Fn(&mut Workbench, usize, String, &mut Window, &mut Context<Workbench>) + Clone + 'static,
    FCopy:
        Fn(&mut Workbench, usize, String, &mut Window, &mut Context<Workbench>) + Clone + 'static,
    FExpand:
        Fn(&mut Workbench, usize, String, &mut Window, &mut Context<Workbench>) + Clone + 'static,
    FClear: Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>) + Clone + 'static,
{
    if quotes.is_empty() {
        return None;
    }

    let mut container = col().w_full().min_w_0().px(px(4.)).gap(px(6.)).pb(px(6.));

    if focused
        && let Some(expanded_id) = quotes.expanded_id()
        && let Some(expanded) = quotes.get(expanded_id)
    {
        let lines = quote_line_count(&expanded.text);
        let meta = match (expanded.turn_number, lines) {
            (Some(turn), n) if n > 1 => {
                if t.zh {
                    format!("第 {turn} 轮 · {n} 行")
                } else {
                    format!("Turn {turn} · {n} lines")
                }
            }
            (Some(turn), _) => {
                if t.zh {
                    format!("第 {turn} 轮")
                } else {
                    format!("Turn {turn}")
                }
            }
            (None, n) if n > 1 => {
                if t.zh {
                    format!("引用片段 · {n} 行")
                } else {
                    format!("Quoted passage · {n} lines")
                }
            }
            (None, _) => t.tr("Quoted passage", "引用片段").to_owned(),
        };
        let copy_id = expanded.id.clone();
        let expand_id = expanded.id.clone();
        let remove_id = expanded.id.clone();
        let close_id = expanded.id.clone();
        let on_copy = actions.on_copy.clone();
        let on_expand = actions.on_expand_inline.clone();
        let on_remove = actions.on_remove.clone();
        let on_close = actions.on_toggle_preview.clone();

        let preview_card = col()
            .id(("composer-quote-preview", session_ix))
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(5.))
                            .child(icon("QuoteDownIcon", 12., t.c("text-tertiary")))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-secondary"))
                                    .child(meta),
                            ),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .flex_wrap()
                            .gap(px(4.))
                            .child(
                                row()
                                    .id(("composer-quote-copy", session_ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Copy quote", "复制引用"))
                                    .focusable()
                                    .tab_stop(true)
                                    .h(px(20.))
                                    .px(px(6.))
                                    .gap(px(3.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-secondary"))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        on_copy(this, session_ix, copy_id.clone(), window, cx);
                                    }))
                                    .child(icon("Copy01Icon", 11., t.c("text-secondary")))
                                    .child(t.tr("Copy", "复制")),
                            )
                            .child(
                                row()
                                    .id(("composer-quote-expand-text", session_ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Expand as text", "展开为文本"))
                                    .focusable()
                                    .tab_stop(true)
                                    .h(px(20.))
                                    .px(px(6.))
                                    .gap(px(3.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-secondary"))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        on_expand(this, session_ix, expand_id.clone(), window, cx);
                                    }))
                                    .child(t.tr("Expand as text", "展开为文本")),
                            )
                            .child(
                                row()
                                    .id(("composer-quote-preview-remove", session_ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Remove quote", "移除引用"))
                                    .focusable()
                                    .tab_stop(true)
                                    .h(px(20.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("danger-tint")))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        on_remove(this, session_ix, remove_id.clone(), window, cx);
                                    }))
                                    .child(t.tr("Remove", "移除")),
                            )
                            .child(
                                row()
                                    .id(("composer-quote-preview-close", session_ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Close preview", "收起预览"))
                                    .focusable()
                                    .tab_stop(true)
                                    .size(px(20.))
                                    .justify_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        on_close(this, session_ix, close_id.clone(), window, cx);
                                    }))
                                    .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                            ),
                    ),
            )
            .child(
                div()
                    .id(("composer-quote-preview-body", session_ix))
                    .w_full()
                    .max_h(px(160.))
                    .overflow_y_scrollbar()
                    .pl(px(8.))
                    .border_l_2()
                    .border_color(t.c("border-default"))
                    .whitespace_normal()
                    .text_size(px(12.))
                    .line_height(px(17.5))
                    .text_color(t.c("text-secondary"))
                    .child(expanded.text.clone()),
            );
        container = container.child(preview_card);
    }

    let mut chips_row = row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap(px(5.))
        .items_center();
    for (idx, quote) in quotes.items().iter().enumerate() {
        let chip_key = ((session_ix as u64) << 32) | (idx as u64);
        let summary = quote_summary(&quote.text);
        let lines = quote_line_count(&quote.text);
        let is_expanded = focused && quotes.expanded_id() == Some(quote.id.as_str());
        let tip = if lines > 1 {
            if t.zh {
                format!("{summary}\n（共 {lines} 行，点击展开完整预览）")
            } else {
                format!("{summary}\n({lines} lines — click to preview)")
            }
        } else {
            summary.clone()
        };
        let toggle_id = quote.id.clone();
        let remove_id = quote.id.clone();
        let on_toggle = actions.on_toggle_preview.clone();
        let on_remove = actions.on_remove.clone();

        let chip = row()
            .id(("composer-quote-chip", chip_key))
            .aria_label(summary.clone())
            .h(px(24.))
            .max_w(px(248.))
            .min_w_0()
            .pl(px(7.))
            .pr(px(if focused { 4. } else { 7. }))
            .gap(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(if is_expanded {
                t.c("control-on").opacity(0.6)
            } else {
                t.c("border-default")
            })
            .bg(if is_expanded {
                t.c("control-on-tint")
            } else {
                t.c("bg-subtle")
            })
            .when(focused, |d| {
                d.role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        on_toggle(this, session_ix, toggle_id.clone(), window, cx);
                    }))
            })
            .child(icon("QuoteDownIcon", 12., t.c("text-tertiary")))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-primary"))
                    .child(summary),
            )
            .when(lines > 1, |r| {
                r.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("{lines}行")
                        } else {
                            format!("{lines}L")
                        }),
                )
            })
            .when(focused, |r| {
                r.child(
                    row()
                        .id(("composer-quote-chip-remove", chip_key))
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Remove quote", "移除引用"))
                        .size(px(16.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_remove(this, session_ix, remove_id.clone(), window, cx);
                        }))
                        .child(icon("Cancel01Icon", 10.5, t.c("text-tertiary"))),
                )
            });
        chips_row = chips_row.child(chip);
    }

    if focused && quotes.len() > 1 {
        let on_clear = actions.on_clear_all;
        chips_row = chips_row.child(
            row()
                .id(("composer-quote-clear-all", session_ix))
                .role(gpui::Role::Button)
                .aria_label(t.tr("Clear quotes", "清空引用"))
                .focusable()
                .tab_stop(true)
                .h(px(22.))
                .px(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_clear(this, session_ix, window, cx);
                }))
                .child(t.tr("Clear quotes", "清空引用")),
        );
    }

    Some(container.child(chips_row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_quote(id: &str, text: &str) -> DraftQuote {
        DraftQuote {
            id: id.into(),
            text: normalize_quote_text(text),
            entry_id: Some("entry-1".into()),
            start: Some(0),
            end: Some(10),
            turn_number: Some(2),
        }
    }

    #[test]
    fn chip_removal_range_swallows_adjacent_space_without_breaking_utf8() {
        let doc = "前文 [[quote:q1]] 后文";
        let from = doc.find("[[quote:q1]]").unwrap();
        let to = from + "[[quote:q1]]".len();
        let (cut_from, cut_to) = chip_removal_range(doc, from, to);
        let mut s = doc.to_owned();
        s.replace_range(cut_from..cut_to, "");
        assert_eq!(s, "前文 后文");

        let end_doc = "hello [[quote:q1]]";
        let efrom = end_doc.find("[[quote:q1]]").unwrap();
        let eto = efrom + "[[quote:q1]]".len();
        let (cf, ct) = chip_removal_range(end_doc, efrom, eto);
        let mut s2 = end_doc.to_owned();
        s2.replace_range(cf..ct, "");
        assert_eq!(s2, "hello");
    }

    #[test]
    fn serialize_and_compose_expand_inline_and_tray_quotes_cleanly() {
        let q1 = sample_quote("q1", "第一段\n\n第二段");
        let q2 = sample_quote("q2", "let x = 1;\nlet y = 2;");

        // Inline token expansion preserves surrounding text cleanly.
        let inline =
            serialize_composer_quotes("请解释 [[quote:q1]] 的原因", std::slice::from_ref(&q1));
        assert_eq!(inline, "请解释\n\n> 第一段\n>\n> 第二段\n\n的原因");

        // Unknown token stays verbatim.
        assert_eq!(
            serialize_composer_quotes("keep [[quote:missing]] text", std::slice::from_ref(&q1)),
            "keep [[quote:missing]] text"
        );

        // Standalone tray chips prepend before multi-paragraph user text without losing lines.
        let composed =
            compose_draft_with_quotes("第一段说明\n\n第二段追问", &[q1.clone(), q2.clone()]);
        assert_eq!(
            composed,
            "> 第一段\n>\n> 第二段\n\n> let x = 1;\n> let y = 2;\n\n第一段说明\n\n第二段追问"
        );

        // Mixed tray chip + inline token avoids duplicating the inline quote.
        let mixed = compose_draft_with_quotes("看这里 [[quote:q2]]", &[q1, q2]);
        assert_eq!(
            mixed,
            "> 第一段\n>\n> 第二段\n\n看这里\n\n> let x = 1;\n> let y = 2;"
        );
    }

    #[test]
    fn session_quotes_enforces_utf16_limits_and_clean_removal() {
        let mut sq = SessionQuotes::default();
        assert_eq!(
            sq.add("", DraftQuoteInput::from_text("  \r\n "), None),
            AddQuoteOutcome::Empty
        );

        // Surrogate-pair emoji counts as 2 UTF-16 units (`"> 🦊"` = 4 units).
        assert_eq!(
            sq.add("", DraftQuoteInput::from_text("🦊"), Some(3)),
            AddQuoteOutcome::TooLong
        );
        let AddQuoteOutcome::Added(added) = sq.add("", DraftQuoteInput::from_text("🦊"), Some(4))
        else {
            panic!("expected added");
        };
        assert_eq!(sq.len(), 1);
        sq.toggle_preview(&added.id);
        assert_eq!(sq.expanded_id(), Some(added.id.as_str()));

        let text = format!("note {} end", quote_token(&added.id));
        let (removed, cleaned) = sq.remove(&added.id, &text).expect("removed");
        assert_eq!(removed.id, added.id);
        assert_eq!(cleaned.as_deref(), Some("note end"));
        assert_eq!(sq.expanded_id(), None);
        assert!(sq.is_empty());
    }

    #[test]
    fn clipboard_round_trip_preserves_quotes_remaps_collisions_and_leaves_plain_paste_alone() {
        let mut store = QuoteStore::default();
        let AddQuoteOutcome::Added(q1) = store.session_mut(0).add(
            "",
            DraftQuoteInput {
                text: "Line 1\r\n\r\nLine 2 🦊".into(),
                entry_id: Some("msg-9".into()),
                start: Some(4),
                end: Some(20),
                turn_number: Some(3),
            },
            None,
        ) else {
            panic!("expected q1");
        };

        // Copy produces standard Markdown blockquote for external apps + caches metadata.
        let plain = store.copy_quote(&q1).expect("copied markdown");
        assert_eq!(plain, "> Line 1\n>\n> Line 2 🦊");

        // Pre-populate session 1 with a different quote that has the same id (`q1`).
        let AddQuoteOutcome::Added(other) =
            store
                .session_mut(1)
                .add("", DraftQuoteInput::from_text("Different quote"), None)
        else {
            panic!("expected other");
        };
        assert_eq!(other.id, q1.id);

        // Pasting into session 1 restores the quote chip with a remapped non-colliding id!
        let pasted = store.paste_from_clipboard(1, "existing draft", &plain, None);
        match pasted {
            PasteQuotesResult::Inserted {
                remaining_text,
                added,
            } => {
                assert_eq!(remaining_text, "");
                assert_eq!(added.len(), 1);
                assert_ne!(added[0].id, other.id);
                assert_eq!(added[0].text, "Line 1\n\nLine 2 🦊");
                assert_eq!(added[0].entry_id.as_deref(), Some("msg-9"));
                assert_eq!(added[0].turn_number, Some(3));
            }
            other_res => panic!("unexpected paste result: {other_res:?}"),
        }
        assert_eq!(store.session(1).unwrap().len(), 2);

        // Copying all quotes + accompanying multi-paragraph text round-trips both cleanly.
        let all_plain = store
            .copy_all_quotes(0, "Paragraph A\n\nParagraph B")
            .expect("copied all");
        let pasted_multi = store.paste_from_clipboard(2, "", &all_plain, None);
        match pasted_multi {
            PasteQuotesResult::Inserted {
                remaining_text,
                added,
            } => {
                assert_eq!(remaining_text, "Paragraph A\n\nParagraph B");
                assert_eq!(added.len(), 1);
                assert_eq!(added[0].text, "Line 1\n\nLine 2 🦊");
            }
            other_res => panic!("unexpected multi paste result: {other_res:?}"),
        }

        // Normal multi-paragraph text paste is NOT intercepted.
        assert_eq!(
            store.paste_from_clipboard(2, "", "Normal paragraph 1\n\nNormal paragraph 2", None),
            PasteQuotesResult::NotQuote
        );

        // Malformed clipboard JSON payloads fail closed to None.
        assert!(decode_clipboard_quotes("").is_none());
        assert!(decode_clipboard_quotes("{}").is_none());
        assert!(
            decode_clipboard_quotes(r#"{"raw":"x","quotes":[{"id":"bad id!","text":"ok"}]}"#)
                .is_none()
        );
    }

    #[test]
    fn restore_preserves_newer_quotes_on_id_collision_and_caps_storage() {
        let mut sq = SessionQuotes::default();
        let older = vec![
            sample_quote("q1", "old text"),
            sample_quote("q2", "kept old"),
        ];
        sq.restore(vec![sample_quote("q1", "new text")]);
        sq.restore(older);
        assert_eq!(sq.len(), 2);
        assert_eq!(sq.get("q1").unwrap().text, "new text");
        assert_eq!(sq.get("q2").unwrap().text, "kept old");

        // Adding beyond MAX_STORED_QUOTES stays bounded.
        for i in 0..(MAX_STORED_QUOTES + 10) {
            let _ = sq.add("", DraftQuoteInput::from_text(format!("passage {i}")), None);
        }
        assert_eq!(sq.len(), MAX_STORED_QUOTES);
    }

    #[test]
    fn expand_quote_into_text_preserves_existing_draft_and_checks_utf16_limit() {
        let q1 = sample_quote("q1", "第一行\n第二行");
        let q2 = sample_quote("q2", "other chip");
        assert_eq!(
            expand_quote_into_text("  已有草稿", &q1, &[], None),
            ExpandQuoteResult::Expanded("  已有草稿\n\n> 第一行\n> 第二行\n\n".into())
        );
        assert_eq!(
            expand_quote_into_text("draft", &q1, std::slice::from_ref(&q2), Some(8)),
            ExpandQuoteResult::TooLong
        );
    }

    #[test]
    fn selection_insert_cut_prune_collapse_and_clear_handle_utf8_and_cross_session_round_trip() {
        let (inserted, caret) = insert_text_at_selection("前文后文", 6..6, "中间🦊");
        assert_eq!(inserted, "前文中间🦊后文");
        assert_eq!(caret, "前文中间🦊".len());

        let mut s1 = SessionQuotes::default();
        let AddQuoteOutcome::Added(q1) =
            s1.add("", DraftQuoteInput::from_text("第一段\n第二段"), None)
        else {
            panic!("expected q1");
        };
        let AddQuoteOutcome::Added(q2) = s1.add("", DraftQuoteInput::from_text("keep me"), None)
        else {
            panic!("expected q2");
        };
        s1.toggle_preview(&q1.id);
        assert!(s1.is_preview_open());
        assert!(s1.collapse_preview());
        assert!(!s1.collapse_preview());

        let doc = format!(
            "请看 {} 然后保留 {}",
            quote_token(&q1.id),
            quote_token(&q2.id)
        );
        let cut_from = doc.find(&quote_token(&q1.id)).unwrap();
        let cut_to = cut_from + quote_token(&q1.id).len();
        let mut clip = QuoteClipboard::default();
        let copied = clip
            .copy_selection(s1.items(), &doc[cut_from..cut_to])
            .expect("copied inline selection");
        assert_eq!(copied, "> 第一段\n> 第二段");

        let (after_cut, _) = remove_range_and_prune_quotes(&doc, cut_from..cut_to, &mut s1);
        assert!(!after_cut.contains(&quote_token(&q1.id)));
        assert!(s1.get(&q1.id).is_none());
        assert!(s1.get(&q2.id).is_some());

        let mut s2 = SessionQuotes::default();
        let pasted = clip.paste_into(&mut s2, "草稿", &copied, None);
        assert!(matches!(
            pasted,
            PasteQuotesResult::Inserted {
                ref remaining_text,
                ref added
            } if remaining_text.is_empty() && added.len() == 1 && added[0].text == "第一段\n第二段"
        ));

        let cleaned = s1.clear_cleaning_text(&after_cut).expect("cleaned token");
        assert!(!cleaned.contains(&quote_token(&q2.id)));
        assert!(s1.is_empty());
    }
}
