//! `code.fence` plugin slot matching, compliant `PluginViewAbout` payload building,
//! and preview/source switcher UI for Markdown fenced code blocks.
//!
//! Aligns with `src/shared/plugin-slots.ts`, `src/shared/plugin-slot-content.ts`,
//! and upstream `src/renderer/src/features/slots/fence-slot.tsx`.

use std::collections::HashSet;

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use serde_json::{Value, json};

use crate::{
    Workbench,
    files_live::{PLUGIN_CODE_CHARS, SlotFacts, slot_shows},
    market_live::slots::Entry,
    ui::{Theme, row},
};

use super::CodeBlockData;

/// Snapshot of enabled `code.fence` plugin entries and per-block source toggles for one message.
/// Captured once per assistant message in `thread.rs` to avoid per-block or per-frame recomputation.
#[derive(Clone, Default)]
pub(crate) struct CodeFenceSlots {
    pub entries: Vec<Entry>,
    pub source_blocks: HashSet<(usize, usize, usize)>,
}

impl CodeFenceSlots {
    /// Captures all visible enabled `code.fence` entries and current source toggles from `Workbench`.
    /// Works identically for local and remote sessions (remote windows query their host's market).
    pub(crate) fn from_workbench(wb: &Workbench) -> Self {
        let entries: Vec<Entry> = wb
            .plugin_slots("code.fence")
            .filter(|entry| entry.shown && entry.view.is_some())
            .cloned()
            .collect();
        if entries.is_empty() {
            return Self::default();
        }
        Self {
            entries,
            source_blocks: wb.live_files.plugin_slots.code_fence_source.clone(),
        }
    }

    /// Returns `(entry, matched_language)` when a completed fenced code block matches a plugin
    /// `code.fence` slot and stays within `PLUGIN_CODE_CHARS`.
    pub(super) fn match_block(
        &self,
        code: &CodeBlockData,
        is_incomplete: bool,
        is_streaming_tail: bool,
        unclosed_fence: bool,
    ) -> Option<(&Entry, String)> {
        if self.entries.is_empty()
            || !code.is_fenced
            || is_incomplete
            || is_streaming_tail
            || unclosed_fence
        {
            return None;
        }
        let language = fence_language(code)?;
        if !code_within_plugin_limit(code.code.as_ref()) {
            return None;
        }
        let facts = SlotFacts {
            languages: Some(language),
            ..Default::default()
        };
        let entry = self
            .entries
            .iter()
            .find(|e| e.shown && e.view.is_some() && slot_shows(&e.when, &["languages"], &facts))?;
        Some((entry, language.to_owned()))
    }

    pub(super) fn is_source_mode(&self, key: (usize, usize, usize)) -> bool {
        self.source_blocks.contains(&key)
    }
}

fn fence_language(code: &CodeBlockData) -> Option<&str> {
    let raw = code.raw_lang.trim();
    if !raw.is_empty() {
        return Some(raw);
    }
    let norm = code.lang.trim();
    if !norm.is_empty() { Some(norm) } else { None }
}

/// Checks whether a code block stays within `PLUGIN_CODE_CHARS` (200,000 characters).
pub(crate) fn code_within_plugin_limit(code: &str) -> bool {
    // Fast byte-length check avoids full UTF-8 char scan for small blocks.
    if code.len() <= PLUGIN_CODE_CHARS {
        return true;
    }
    code.chars().count() <= PLUGIN_CODE_CHARS
}

/// Builds the exact `PluginViewAbout` `kind: "code"` subject passed to `invoke_plugin_slot`.
/// Returns `None` if `code` exceeds `PLUGIN_CODE_CHARS`.
pub(crate) fn code_fence_subject(entry: &Entry, language: &str, code: &str) -> Option<Value> {
    if !code_within_plugin_limit(code) {
        return None;
    }
    Some(json!({
        "kind": "code",
        "entry": entry.id,
        "language": language,
        "code": code,
    }))
}

/// Renders the segmented Preview / Source switch in a matched `code.fence` block header.
pub(super) fn render_preview_source_switch(
    key: (usize, usize, usize),
    source_mode: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let id_base = ((key.1 as u64) << 16) | (key.2 as u64);
    let preview_btn = div()
        .id(("code-slot-preview", id_base))
        .role(Role::Button)
        .aria_label(t.tr("Preview", "预览"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .when(!source_mode, |d| {
            d.bg(t.c("bg-surface"))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(source_mode, |d| {
            d.text_color(t.c("text-secondary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if this.live_files.plugin_slots.code_fence_source.remove(&key) {
                this.remeasure_thread_item(key.1);
                cx.notify();
            }
        }))
        .child(t.tr("Preview", "预览"));

    let source_btn = div()
        .id(("code-slot-source", id_base))
        .role(Role::Button)
        .aria_label(t.tr("Source", "源码"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .when(source_mode, |d| {
            d.bg(t.c("bg-surface"))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!source_mode, |d| {
            d.text_color(t.c("text-secondary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if this.live_files.plugin_slots.code_fence_source.insert(key) {
                this.remeasure_thread_item(key.1);
                cx.notify();
            }
        }))
        .child(t.tr("Source", "源码"));

    row()
        .flex_none()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(6.0))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(preview_btn)
        .child(source_btn)
}

pub(super) fn render_code_fence_stage(
    key: (usize, usize, usize),
    entry: &Entry,
    language: &str,
    code: &SharedString,
    cx: &mut Context<Workbench>,
) -> Div {
    let Some(subject) = code_fence_subject(entry, language, code) else {
        return div().child(code.clone());
    };
    Workbench::inline_plugin_slot(
        key.0,
        format!("code-{}-{}", key.1, key.2),
        entry.clone(),
        subject,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::thread::markdown::build_code_block_data;

    fn fence_entry(id: &str, langs: &[&str]) -> Entry {
        let mut when = BTreeMap::new();
        if !langs.is_empty() {
            when.insert(
                "languages".into(),
                langs.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        Entry {
            plugin_id: "p0123456789ab".into(),
            plugin_name: "diagram-kit".into(),
            slot: "code.fence".into(),
            id: id.into(),
            key: format!("p0123456789ab:{id}"),
            title: "Diagram Renderer".into(),
            description: Some("Interactive diagram view".into()),
            view: Some("diagram".into()),
            when,
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    #[test]
    fn matches_completed_fenced_block_case_insensitively_and_rejects_streaming_or_oversized() {
        let slots = CodeFenceSlots {
            entries: vec![fence_entry("mermaid-view", &["mermaid", "d2"])],
            source_blocks: HashSet::new(),
        };
        let block = build_code_block_data("Mermaid", "graph TD\nA-->B");
        let matched = slots
            .match_block(&block, false, false, false)
            .expect("matched mermaid");
        assert_eq!(matched.0.id, "mermaid-view");
        assert_eq!(matched.1, "mermaid");

        // Incomplete, streaming tail, or unclosed fence must fall back to plain code.
        assert!(slots.match_block(&block, true, false, false).is_none());
        assert!(slots.match_block(&block, false, true, false).is_none());
        assert!(slots.match_block(&block, false, false, true).is_none());

        // Indented (non-fenced) code block never matches code.fence.
        let mut indented = block.clone();
        indented.is_fenced = false;
        assert!(slots.match_block(&indented, false, false, false).is_none());

        // Exceeding PLUGIN_CODE_CHARS (200,000 chars) falls back to plain code and refuses subject.
        let too_long = "a".repeat(PLUGIN_CODE_CHARS + 1);
        assert!(!code_within_plugin_limit(&too_long));
        assert!(code_fence_subject(&slots.entries[0], "mermaid", &too_long).is_none());
        let exact = "a".repeat(PLUGIN_CODE_CHARS);
        assert!(code_within_plugin_limit(&exact));
        let subj = code_fence_subject(&slots.entries[0], "mermaid", "graph TD\nA-->B")
            .expect("valid subject");
        assert_eq!(
            subj,
            json!({
                "kind": "code",
                "entry": "mermaid-view",
                "language": "mermaid",
                "code": "graph TD\nA-->B"
            })
        );
    }

    #[test]
    fn rejects_code_fence_entry_without_languages_condition() {
        let slots = CodeFenceSlots {
            entries: vec![fence_entry("unbounded", &[])],
            source_blocks: HashSet::new(),
        };
        let block = build_code_block_data("rust", "fn main() {}");
        assert!(slots.match_block(&block, false, false, false).is_none());
    }
}
