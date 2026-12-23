//! Wire types, per-session state models, formatting helpers, and CJK-aware
//! word diff for the live `insights` desktop service channel.
#![allow(dead_code)]
use std::collections::{BTreeMap, BTreeSet};

use gpui::ScrollHandle;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum InsightsTab {
    #[default]
    Outline,
    Entries,
    Outputs,
    Context,
    Requests,
    Family,
}

impl InsightsTab {
    pub(crate) const ALL: [Self; 6] = [
        Self::Outline,
        Self::Entries,
        Self::Outputs,
        Self::Context,
        Self::Requests,
        Self::Family,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EntryKind {
    User,
    Agent,
    Thought,
    Tool,
    Plan,
    Notice,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginAuthor {
    pub(crate) plugin_id: String,
    pub(crate) plugin: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RewrittenInfo {
    #[serde(default)]
    pub(crate) by: Vec<PluginAuthor>,
    pub(crate) original: String,
    pub(crate) sent_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InsightEntry {
    pub(crate) entry_id: String,
    pub(crate) anchor: String,
    pub(crate) kind: EntryKind,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) tool_kind: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) has_digest: bool,
    #[serde(default)]
    pub(crate) translatable: bool,
    #[serde(default)]
    pub(crate) streaming: bool,
    #[serde(default)]
    pub(crate) duration_ms: Option<u64>,
    #[serde(default)]
    pub(crate) at: Option<u64>,
    #[serde(default)]
    pub(crate) rewritten: Option<RewrittenInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PageWindowState {
    pub(crate) entries: Vec<InsightEntry>,
    pub(crate) older: Option<u64>,
    pub(crate) newer: Option<u64>,
    pub(crate) truncated: bool,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FullContentItem {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) old_text: Option<String>,
    #[serde(default)]
    pub(crate) new_text: Option<String>,
    #[serde(default)]
    pub(crate) added: Option<u64>,
    #[serde(default)]
    pub(crate) removed: Option<u64>,
    #[serde(default)]
    pub(crate) size: Option<u64>,
    #[serde(default)]
    pub(crate) lines: Option<u64>,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntryLocation {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) line: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FullEntry {
    pub(crate) entry_id: String,
    pub(crate) anchor: String,
    pub(crate) kind: EntryKind,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) tool_kind: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) raw_input: Option<String>,
    #[serde(default)]
    pub(crate) has_digest: bool,
    #[serde(default)]
    pub(crate) translatable: bool,
    #[serde(default)]
    pub(crate) duration_ms: Option<u64>,
    #[serde(default)]
    pub(crate) at: Option<u64>,
    #[serde(default)]
    pub(crate) rewritten: Option<RewrittenInfo>,
    #[serde(default)]
    pub(crate) content_items: Vec<FullContentItem>,
    #[serde(default)]
    pub(crate) locations: Vec<EntryLocation>,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutlineEntry {
    pub(crate) pos: u64,
    pub(crate) entry_id: String,
    pub(crate) anchor: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutlineTitle {
    pub(crate) pos: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) anchor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutlineState {
    pub(crate) entries: Vec<OutlineEntry>,
    pub(crate) truncated: bool,
    pub(crate) loading: bool,
    pub(crate) titling: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThoughtViewMode {
    #[default]
    Original,
    Translation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThoughtTranslation {
    pub(crate) loading: bool,
    pub(crate) view: ThoughtViewMode,
    pub(crate) language: String,
    pub(crate) source_text: String,
    pub(crate) translation: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) fallback_from: Option<String>,
    pub(crate) error: Option<String>,
}

impl ThoughtTranslation {
    pub(crate) fn matches(&self, source_text: &str, language: &str) -> bool {
        self.language == language
            && (self.source_text.is_empty() || self.source_text == source_text)
    }
}

pub(crate) const THOUGHT_TRANSLATE_MAX_CHARS: usize = 60_000;
pub(crate) const MAX_CACHED_THOUGHT_TRANSLATIONS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThoughtScript {
    Latin,
    Zh,
    Ja,
    Ko,
    Other,
}

fn is_han(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x30000..=0x3134F
    )
}

fn is_kana(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F
    )
}

fn is_hangul(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF | 0xD7B0..=0xD7FF
    )
}

fn is_cjk_script(ch: char) -> bool {
    is_han(ch) || is_kana(ch) || is_hangul(ch)
}

fn is_latin_letter(ch: char) -> bool {
    ch.is_alphabetic()
        && matches!(
            ch as u32,
            0x0041..=0x007A
                | 0x00C0..=0x024F
                | 0x1E00..=0x1EFF
                | 0x2C60..=0x2C7F
                | 0xA720..=0xA7FF
        )
}

fn is_token_break(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(ch as u32, 0x3000..=0x303F | 0xFF01..=0xFF60)
        || is_cjk_script(ch)
}

fn strip_fenced_and_inline_code_and_urls(markdown: &str) -> String {
    // 1. Strip fenced code blocks (``` or ~~~).
    let mut without_fences = String::with_capacity(markdown.len());
    let mut fence: Option<(char, usize)> = None;
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some((fc, flen)) = fence {
            let count = trimmed.chars().take_while(|&c| c == fc).count();
            let rest = trimmed[count * fc.len_utf8()..].trim();
            if count >= flen && rest.is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(fc @ ('`' | '~')) = trimmed.chars().next() {
            let count = trimmed.chars().take_while(|&c| c == fc).count();
            if count >= 3 {
                fence = Some((fc, count));
                without_fences.push('\n');
                continue;
            }
        }
        without_fences.push_str(line);
    }

    // 2. Strip inline code spans (`...` without crossing newlines).
    let mut without_code = String::with_capacity(without_fences.len());
    let bytes = without_fences.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut ticks = 0;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let after_open = i + ticks;
            let mut j = after_open;
            let mut closed = None;
            while j < bytes.len() && bytes[j] != b'\n' {
                if bytes[j] == b'`' {
                    let mut close_ticks = 0;
                    while j + close_ticks < bytes.len() && bytes[j + close_ticks] == b'`' {
                        close_ticks += 1;
                    }
                    if close_ticks == ticks {
                        closed = Some(j + close_ticks);
                        break;
                    }
                    j += close_ticks;
                    continue;
                }
                j += 1;
            }
            if let Some(end) = closed {
                without_code.push(' ');
                i = end;
                continue;
            }
            for _ in 0..ticks {
                without_code.push('`');
            }
            i = after_open;
        } else if let Some(ch) = without_fences[i..].chars().next() {
            without_code.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    // 3. Strip scheme://... URLs.
    let mut prose = String::with_capacity(without_code.len());
    let mut rest = without_code.as_str();
    while let Some(pos) = rest.find("://") {
        let prefix = &rest[..pos];
        let scheme_start = prefix
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
            .map_or(0, |idx| idx + 1);
        let scheme = &prefix[scheme_start..];
        let valid_scheme = scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
            && (scheme_start == 0
                || !prefix[..scheme_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_'));
        if valid_scheme {
            prose.push_str(&prefix[..scheme_start]);
            prose.push(' ');
            let after_sep = &rest[pos + 3..];
            let url_end = after_sep
                .find(char::is_whitespace)
                .unwrap_or(after_sep.len());
            rest = &after_sep[url_end..];
        } else {
            prose.push_str(&rest[..pos + 3]);
            rest = &rest[pos + 3..];
        }
    }
    prose.push_str(rest);
    prose
}

fn trim_edge_marks(token: &str) -> &str {
    let start_trimmed = token.trim_start_matches(|c: char| {
        matches!(
            c,
            '(' | '['
                | '{'
                | '<'
                | '"'
                | '\''
                | '*'
                | '_'
                | '~'
                | '#'
                | '>'
                | '-'
                | '“'
                | '‘'
                | '«'
                | '‹'
                | '（'
                | '【'
                | '「'
                | '『'
        )
    });
    start_trimmed.trim_end_matches(|c: char| {
        matches!(
            c,
            ')' | ']'
                | '}'
                | '>'
                | '"'
                | '\''
                | '*'
                | '_'
                | '~'
                | '.'
                | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | '…'
                | '-'
                | '”'
                | '’'
                | '»'
                | '›'
                | '）'
                | '】'
                | '」'
                | '』'
        )
    })
}

fn is_plain_latin_word(bare: &str) -> bool {
    if bare.is_empty() {
        return false;
    }
    let mut prev_lower = false;
    let mut segment_has_letter = false;
    for ch in bare.chars() {
        if is_latin_letter(ch) {
            if prev_lower && ch.is_uppercase() {
                // Reject camelCase identifiers.
                return false;
            }
            prev_lower = ch.is_lowercase();
            segment_has_letter = true;
        } else if matches!(ch, '\'' | '\u{2019}' | '-') {
            if !segment_has_letter {
                return false;
            }
            segment_has_letter = false;
            prev_lower = false;
        } else {
            return false;
        }
    }
    segment_has_letter
}

/// Detects the dominant prose script of a thought entry, matching upstream
/// `src/shared/thought-auto-translate.ts#thoughtScript`.
pub(crate) fn thought_script(markdown: &str) -> Option<ThoughtScript> {
    const MIN_WORDS: usize = 5;
    const MIN_CHARS: usize = 8;

    let prose = strip_fenced_and_inline_code_and_urls(markdown);
    let mut cjk = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut other = 0usize;
    for ch in prose.chars() {
        if is_cjk_script(ch) {
            cjk += 1;
            if is_kana(ch) {
                kana += 1;
            }
            if is_hangul(ch) {
                hangul += 1;
            }
        } else if ch.is_alphabetic() && !is_latin_letter(ch) {
            other += 1;
        }
    }

    let mut tokens = 0usize;
    let mut words = 0usize;
    for token in prose.split(is_token_break) {
        if token.is_empty() {
            continue;
        }
        tokens += 1;
        let bare = trim_edge_marks(token);
        if is_plain_latin_word(bare) {
            words += 1;
        }
    }

    if cjk >= MIN_CHARS && cjk >= words && cjk >= other {
        if hangul * 2 >= cjk {
            return Some(ThoughtScript::Ko);
        }
        return Some(if kana * 10 >= cjk {
            ThoughtScript::Ja
        } else {
            ThoughtScript::Zh
        });
    }
    if other >= MIN_CHARS * 2 && other >= words * 4 && other > cjk {
        return Some(ThoughtScript::Other);
    }
    if words >= MIN_WORDS && words * 2 >= tokens && (cjk + other) * 4 <= words {
        return Some(ThoughtScript::Latin);
    }
    None
}

/// Whether a finished thought is in another script than the UI language, matching
/// upstream `src/shared/thought-auto-translate.ts#thoughtNeedsTranslation`.
pub(crate) fn thought_needs_translation(markdown: &str, language: &str) -> bool {
    let Some(script) = thought_script(markdown) else {
        return false;
    };
    let base = language
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let own = match base.as_str() {
        "zh" => ThoughtScript::Zh,
        "ja" => ThoughtScript::Ja,
        "ko" => ThoughtScript::Ko,
        _ => ThoughtScript::Latin,
    };
    script != own
}

/// Formats the translation attribution footnote matching upstream `thought-translation.tsx`.
pub(crate) fn format_thought_attribution(
    agent: Option<&str>,
    model: Option<&str>,
    fallback_from: Option<&str>,
    zh: bool,
) -> Option<String> {
    let clean_agent = agent.map(str::trim).filter(|s| !s.is_empty());
    let clean_model = model.map(str::trim).filter(|s| !s.is_empty());
    let clean_fallback = fallback_from.map(str::trim).filter(|s| !s.is_empty());
    let attribution = match (clean_agent, clean_model) {
        (Some(a), Some(m)) if a.eq_ignore_ascii_case(m) => a.to_owned(),
        (Some(a), Some(m)) => format!("{a} · {m}"),
        (Some(a), None) => a.to_owned(),
        (None, Some(m)) => m.to_owned(),
        (None, None) => return None,
    };
    Some(match clean_fallback {
        Some(from) if zh => format!("由 {attribution} 翻译（自 {from} 回退）"),
        Some(from) => format!("Translated by {attribution} (fallback from {from})"),
        None if zh => format!("由 {attribution} 翻译"),
        None => format!("Translated by {attribution}"),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestTokensOverview {
    pub(crate) input: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
    pub(crate) cache_write_1h: Option<u64>,
    pub(crate) output: Option<u64>,
    pub(crate) reasoning: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SystemBlock {
    pub(crate) preview: String,
    pub(crate) chars: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolGroup {
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolChange {
    pub(crate) at: Option<u64>,
    #[serde(default)]
    pub(crate) added: Vec<String>,
    #[serde(default)]
    pub(crate) removed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestsSystemOverview {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) blocks: Vec<SystemBlock>,
    #[serde(default)]
    pub(crate) groups: Vec<ToolGroup>,
    pub(crate) tool_count: Option<u64>,
    #[serde(default)]
    pub(crate) changes: Vec<ToolChange>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelRequestsOverview {
    pub(crate) source: String,
    pub(crate) requests: Option<u64>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) tokens: Option<RequestTokensOverview>,
    pub(crate) system: Option<RequestsSystemOverview>,
    pub(crate) turn_count: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OverviewState {
    pub(crate) loaded: bool,
    pub(crate) available: bool,
    pub(crate) loading: bool,
    pub(crate) overview: Option<ModelRequestsOverview>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputPlanItem {
    pub(crate) content: String,
    pub(crate) priority: String,
    pub(crate) status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionOutputs {
    #[serde(default)]
    pub(crate) artifacts: Vec<OutputArtifact>,
    #[serde(default)]
    pub(crate) references: Vec<String>,
    #[serde(default)]
    pub(crate) reply: Option<String>,
    #[serde(default)]
    pub(crate) turn_ms: Option<u64>,
    #[serde(default)]
    pub(crate) plan: Option<Vec<OutputPlanItem>>,
    #[serde(default)]
    pub(crate) turn_started_at: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputsState {
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) outputs: Option<SessionOutputs>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContextDefinitionEstimate {
    pub(crate) name: String,
    pub(crate) tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContextEstimates {
    #[serde(default)]
    pub(crate) skills: Option<Vec<ContextDefinitionEstimate>>,
    #[serde(default)]
    pub(crate) mcp_servers: Option<Vec<ContextDefinitionEstimate>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContextEstimatesState {
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) estimates: Option<ContextEstimates>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageCost {
    pub(crate) amount: f64,
    pub(crate) currency: String,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageTokens {
    pub(crate) total: u64,
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) thought: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionUsageSnapshot {
    pub(crate) used: u64,
    pub(crate) size: u64,
    #[serde(default)]
    pub(crate) auto_compact_window: Option<u64>,
    #[serde(default)]
    pub(crate) pending: bool,
    pub(crate) cost: Option<UsageCost>,
    pub(crate) tokens: Option<UsageTokens>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionUsageItem {
    pub(crate) handle: String,
    pub(crate) usage: Option<SessionUsageSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CurrencyTotal {
    pub(crate) currency: String,
    pub(crate) amount: f64,
    #[serde(default)]
    pub(crate) estimated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FamilyUsageRollup {
    pub(crate) member_count: u64,
    pub(crate) tokens_known: u64,
    pub(crate) tokens_missing: u64,
    pub(crate) tokens_partial: bool,
    pub(crate) total_tokens: Option<u64>,
    pub(crate) input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
    pub(crate) cache_read_tokens: Option<u64>,
    pub(crate) cache_write_tokens: Option<u64>,
    pub(crate) cost_known: u64,
    pub(crate) cost_missing: u64,
    pub(crate) cost_partial: bool,
    #[serde(default)]
    pub(crate) costs: Vec<CurrencyTotal>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FamilyUsagesState {
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) items: Vec<SessionUsageItem>,
    pub(crate) rollup: Option<FamilyUsageRollup>,
    pub(crate) error: Option<String>,
}

#[derive(Default)]
pub(crate) struct SessionInsights {
    pub(crate) handle: String,
    pub(crate) outline: OutlineState,
    pub(crate) window: PageWindowState,
    pub(crate) inspecting_entry: Option<String>,
    pub(crate) loading_entry: bool,
    pub(crate) full_entry: Option<FullEntry>,
    pub(crate) full_entry_error: Option<String>,
    pub(crate) thoughts: BTreeMap<String, ThoughtTranslation>,
    pub(crate) thought_order: Vec<String>,
    pub(crate) thought_anchor_index: BTreeMap<String, String>,
    pub(crate) seen_finished_thoughts: BTreeSet<String>,
    pub(crate) seen_finished_thought_anchors: BTreeSet<String>,
    pub(crate) thought_snapshot_seeded: bool,
    pub(crate) thread_thoughts_seeded: bool,
    pub(crate) auto_sync_inflight: bool,
    pub(crate) expanded_rewritten: BTreeSet<String>,
    pub(crate) sending_original: BTreeSet<String>,
    pub(crate) sent_original: BTreeSet<String>,
    pub(crate) overview: OverviewState,
    pub(crate) outputs: OutputsState,
    pub(crate) estimates: ContextEstimatesState,
    pub(crate) usages: FamilyUsagesState,
    pub(crate) stale: BTreeSet<String>,
    pub(crate) scroll: ScrollHandle,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePageWindowReply {
    pub(super) action: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) entries: Vec<InsightEntry>,
    pub(super) older: Option<u64>,
    pub(super) newer: Option<u64>,
    #[serde(default)]
    pub(super) truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireEntryReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) entry: FullEntry,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireOverviewReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) available: bool,
    pub(super) overview: Option<ModelRequestsOverview>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireOutputsReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) outputs: SessionOutputs,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireOutlineReply {
    pub(super) action: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) entries: Vec<OutlineEntry>,
    #[serde(default)]
    pub(super) truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireOutlineTitlesReply {
    pub(super) action: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) titles: Vec<OutlineTitle>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireTranslateThoughtReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) entry_id: String,
    #[serde(default)]
    pub(super) anchor: Option<String>,
    pub(super) language: String,
    pub(super) translation: String,
    pub(super) agent: String,
    pub(super) model: Option<String>,
    pub(super) fallback_from: Option<String>,
}

/// Detects the newest newly finished thought from a live thread update, matching
/// upstream `finishedThought`: initial load / older-page prepends seed the baseline
/// without translating history, and when multiple thoughts finish in one batch only
/// the newest one is returned.
pub(crate) fn detect_newly_finished_thought(
    seen_anchors: &mut BTreeSet<String>,
    seeded: &mut bool,
    was_synced: bool,
    in_turn: bool,
    prepended: bool,
    thoughts: &[(String, String, bool)],
) -> Option<(String, String)> {
    if !was_synced || prepended || !*seeded {
        for (anchor, _, finished) in thoughts {
            if *finished {
                seen_anchors.insert(anchor.clone());
            }
        }
        *seeded = true;
        return None;
    }
    let mut newest: Option<(String, String)> = None;
    for (anchor, text, finished) in thoughts {
        if !*finished {
            continue;
        }
        if seen_anchors.insert(anchor.clone()) && in_turn && !text.trim().is_empty() {
            newest = Some((anchor.clone(), text.clone()));
        }
    }
    newest
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireUsagesReply {
    pub(super) action: String,
    #[serde(default)]
    pub(super) items: Vec<SessionUsageItem>,
    pub(super) rollup: FamilyUsageRollup,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireContextEstimatesReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) estimates: Option<ContextEstimates>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireSendOriginalReply {
    pub(super) action: String,
    pub(super) handle: String,
    pub(super) entry_id: String,
    pub(super) sent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffOp {
    Equal,
    Removed,
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffPart {
    pub(crate) op: DiffOp,
    pub(crate) text: String,
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn split_pieces(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut mode: u8 = 0; // 1 = whitespace, 2 = word
    for (idx, ch) in input.char_indices() {
        let ch_mode = if ch.is_whitespace() {
            1
        } else if is_cjk(ch) {
            3
        } else {
            2
        };
        if ch_mode == 3 {
            if let Some(s) = start.take() {
                out.push(&input[s..idx]);
            }
            out.push(&input[idx..idx + ch.len_utf8()]);
            mode = 0;
        } else if start.is_none() {
            start = Some(idx);
            mode = ch_mode;
        } else if mode != ch_mode {
            if let Some(s) = start {
                out.push(&input[s..idx]);
            }
            start = Some(idx);
            mode = ch_mode;
        }
    }
    if let Some(s) = start {
        out.push(&input[s..]);
    }
    out
}

/// Computes a bounded word/CJK diff matching upstream `RewrittenNote`'s inline changes view.
pub(crate) fn word_diff(original: &str, sent: &str) -> Vec<DiffPart> {
    if original == sent {
        return vec![DiffPart {
            op: DiffOp::Equal,
            text: original.to_owned(),
        }];
    }
    let a = split_pieces(original);
    let b = split_pieces(sent);
    // Keep DP table bounded on huge rewritten prompts so UI render never stalls.
    if a.len().saturating_mul(b.len()) > 60_000 {
        let mut parts = Vec::new();
        if !original.is_empty() {
            parts.push(DiffPart {
                op: DiffOp::Removed,
                text: original.to_owned(),
            });
        }
        if !sent.is_empty() {
            parts.push(DiffPart {
                op: DiffOp::Added,
                text: sent.to_owned(),
            });
        }
        return parts;
    }
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut parts: Vec<DiffPart> = Vec::new();
    let mut push_part = |op: DiffOp, slice: &str| {
        if let Some(last) = parts.last_mut()
            && last.op == op
        {
            last.text.push_str(slice);
            return;
        }
        parts.push(DiffPart {
            op,
            text: slice.to_owned(),
        });
    };
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            push_part(DiffOp::Equal, a[i]);
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            push_part(DiffOp::Removed, a[i]);
            i += 1;
        } else {
            push_part(DiffOp::Added, b[j]);
            j += 1;
        }
    }
    while i < n {
        push_part(DiffOp::Removed, a[i]);
        i += 1;
    }
    while j < m {
        push_part(DiffOp::Added, b[j]);
        j += 1;
    }
    parts
}

pub(crate) fn format_duration(ms: u64, zh: bool) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    let secs = ms as f64 / 1_000.0;
    if secs < 60.0 {
        return if zh {
            format!("{secs:.1} 秒")
        } else {
            format!("{secs:.1}s")
        };
    }
    let total_secs = ms / 1_000;
    let mins = total_secs / 60;
    let rem = total_secs % 60;
    if zh {
        format!("{mins} 分 {rem} 秒")
    } else {
        format!("{mins}m {rem}s")
    }
}

pub(crate) fn format_currency(amount: f64, currency: &str) -> String {
    let formatted = if amount < 0.01 && amount > 0.0 {
        format!("{amount:.4}")
    } else {
        format!("{amount:.2}")
    };
    if currency.eq_ignore_ascii_case("USD") {
        format!("${formatted}")
    } else {
        format!("{formatted} {currency}")
    }
}
