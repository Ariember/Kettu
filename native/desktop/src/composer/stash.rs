//! New-session stashes belong to the project draft. Established conversations
//! keep their own stashes and cancelled turns.
mod menu;

pub(super) use menu::{Menu, Toolbar};

use super::{Attachment, AttachmentKind, Composer, ComposerMenu};
use crate::{Message, Page, Session, Workbench};
use gpui::Focusable as _;
use gpui::{Context, Task, Window, point, px};
use std::{collections::VecDeque, time::Duration};

const MAX_ITEMS: usize = 50;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRACKED: usize = 10;

#[derive(Clone, Default)]
struct Prompt {
    text: String,
    attachments: Vec<Attachment>,
    quotes: Vec<super::draft_quotes::DraftQuote>,
    manual: bool,
}

impl Prompt {
    fn empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty() && self.quotes.is_empty()
    }

    fn bytes(&self) -> usize {
        self.text.len()
            + self
                .attachments
                .iter()
                .map(|item| {
                    let body = match &item.kind {
                        AttachmentKind::Text { content } => content.len(),
                        _ => 0,
                    };
                    item.name.len() + item.detail.len() + body
                })
                .sum::<usize>()
            + self
                .quotes
                .iter()
                .map(|quote| {
                    quote.id.len()
                        + quote.text.len()
                        + quote.entry_id.as_deref().map_or(0, str::len)
                })
                .sum::<usize>()
    }
}

#[derive(Default)]
pub(crate) struct Stash {
    pub(crate) computers: super::host_mentions::Bindings,
    items: Vec<Prompt>,
    removed: Vec<(usize, Prompt)>,
    cleared: bool,
    undo: Option<Task<()>>,
    sent: VecDeque<(String, Prompt)>,
    interrupted: Option<Prompt>,
    // A host can return a message while the editor is composing and the
    // bounded stash is full. Keep it with its session until editing is safe.
    deferred_return: Option<String>,
}

impl Stash {
    pub(crate) fn stash_returned_text(&mut self, text: String) -> bool {
        self.stash_or_defer(text, None)
    }

    fn stash_or_defer(&mut self, text: String, draft: Option<&mut Stash>) -> bool {
        let mut prompt = Prompt {
            text,
            ..Default::default()
        };
        let tray = match draft {
            Some(draft) => draft,
            None => &mut *self,
        };
        if tray.accepts(&prompt, None) {
            tray.items.insert(0, prompt);
            true
        } else {
            if let Some(earlier) = self.deferred_return.take() {
                prompt.text.push('\n');
                prompt.text.push_str(&earlier);
            }
            self.deferred_return = Some(prompt.text);
            false
        }
    }

    pub(crate) fn take_deferred_return(&mut self) -> Option<String> {
        self.deferred_return.take()
    }

    fn accepts(&self, prompt: &Prompt, swap: Option<usize>) -> bool {
        if prompt.empty() {
            return true;
        }
        let retained = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != swap);
        retained.clone().count() < MAX_ITEMS
            && retained.map(|(_, p)| p.bytes()).sum::<usize>() + prompt.bytes() <= MAX_BYTES
    }

    fn take_or_swap(&mut self, index: usize, draft: Prompt) -> Option<Prompt> {
        if index >= self.items.len() || !self.accepts(&draft, Some(index)) {
            return None;
        }
        let result = if draft.empty() {
            self.items.remove(index)
        } else {
            std::mem::replace(&mut self.items[index], draft)
        };
        Some(result)
    }

    fn remove(&mut self, index: Option<usize>) -> bool {
        match index {
            Some(i) if i < self.items.len() => self.removed.push((i, self.items.remove(i))),
            None if !self.items.is_empty() => {
                self.removed.extend(self.items.drain(..).enumerate().rev());
            }
            _ => return false,
        }
        self.cleared = index.is_none();
        true
    }

    fn undo_removals(&mut self) -> bool {
        if self.items.len() + self.removed.len() > MAX_ITEMS
            || self
                .items
                .iter()
                .chain(self.removed.iter().map(|(_, p)| p))
                .map(Prompt::bytes)
                .sum::<usize>()
                > MAX_BYTES
        {
            return false;
        }
        self.undo = None;
        // Replaying the steps backwards also restores the positions of multiple
        // consecutive removals from the same slot.
        while let Some((index, item)) = self.removed.pop() {
            self.items.insert(index.min(self.items.len()), item);
        }
        true
    }

    fn remember(&mut self, wire: String, draft: Prompt) {
        self.sent.push_front((wire, draft));
        self.sent.truncate(MAX_TRACKED);
    }

    fn snapshot(&self, wire: &str, include_files: bool) -> Prompt {
        let mut p = self
            .sent
            .iter()
            .find(|(text, _)| text == wire)
            .map(|(_, saved)| saved.clone())
            .unwrap_or_else(|| Prompt {
                text: wire.into(),
                ..Default::default()
            });
        if !include_files {
            p.attachments.clear();
        }
        p.manual = false;
        p
    }

    pub(crate) fn discard_interrupted(&mut self) {
        self.interrupted = None;
    }

    pub(crate) fn manual_plain_texts(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|prompt| {
                prompt.manual
                    && prompt.attachments.is_empty()
                    && prompt.quotes.is_empty()
                    && !prompt.text.trim().is_empty()
            })
            .take(crate::drafts_live::MAX_STASH_ITEMS)
            .map(|prompt| prompt.text.clone())
            .collect()
    }

    pub(crate) fn restore_persisted_manual(&mut self, texts: Vec<String>) -> usize {
        let mut added = 0;
        for text in texts {
            if text.trim().is_empty() {
                continue;
            }
            let already_present = self.items.iter().any(|item| {
                item.manual
                    && item.attachments.is_empty()
                    && item.quotes.is_empty()
                    && item.text == text
            });
            if already_present {
                continue;
            }
            let prompt = Prompt {
                text,
                attachments: Vec::new(),
                quotes: Vec::new(),
                manual: true,
            };
            if !self.accepts(&prompt, None) {
                break;
            }
            self.items.push(prompt);
            added += 1;
        }
        added
    }

    pub(crate) fn manual_quoted_entries(
        &self,
    ) -> Vec<(String, Vec<super::draft_quotes::DraftQuote>)> {
        self.items
            .iter()
            .filter(|prompt| {
                prompt.manual && prompt.attachments.is_empty() && !prompt.quotes.is_empty()
            })
            .take(crate::drafts_live::MAX_STASH_ITEMS)
            .map(|prompt| (prompt.text.clone(), prompt.quotes.clone()))
            .collect()
    }

    pub(crate) fn restore_persisted_quoted(
        &mut self,
        entries: Vec<(String, Vec<super::draft_quotes::DraftQuote>)>,
    ) -> usize {
        let mut added = 0;
        for (text, quotes) in entries {
            if quotes.is_empty() {
                continue;
            }
            let already_present = self.items.iter().any(|item| {
                item.manual
                    && item.attachments.is_empty()
                    && item.text == text
                    && item.quotes == quotes
            });
            if already_present {
                continue;
            }
            let prompt = Prompt {
                text,
                attachments: Vec::new(),
                quotes,
                manual: true,
            };
            if !self.accepts(&prompt, None) {
                break;
            }
            self.items.push(prompt);
            added += 1;
        }
        added
    }

    pub(crate) fn has_unsent_draft(&self) -> bool {
        self.items.iter().any(|prompt| !prompt.empty()) || self.has_pending_restore()
    }

    pub(crate) fn has_pending_restore(&self) -> bool {
        self.interrupted
            .as_ref()
            .is_some_and(|prompt| !prompt.empty())
            || self
                .deferred_return
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
    }
}

impl Composer {
    pub(crate) fn has_new_session_stash(&self) -> bool {
        self.drafts
            .new_session_stashes
            .values()
            .any(Stash::has_unsent_draft)
    }

    fn new_session_stash_mut(&mut self, session: &Session) -> Option<&mut Stash> {
        let project = session.stash_project()?;
        Some(
            self.drafts
                .new_session_stashes
                .entry(project.to_owned())
                .or_default(),
        )
    }

    fn snapshot(&self, cx: &gpui::App) -> Prompt {
        Prompt {
            text: self.value(cx),
            attachments: self.drafts.current.attachments.clone(),
            quotes: self.drafts.current.quotes.items().to_vec(),
            manual: false,
        }
    }

    fn put(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Workbench>) {
        self.drafts.current.attachments = prompt.attachments;
        self.drafts.current.quotes.clear();
        self.drafts.current.quotes.restore(prompt.quotes);
        self.set_value(prompt.text, window, cx);
    }

    pub(crate) fn editor_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl Session {
    fn stash_project(&self) -> Option<&str> {
        // A create request reserves the row before the host confirms the session.
        // Keep the draft accessible on failure, including the no-project draft.
        (self.messages.is_empty() && self.live.session_key().is_none())
            .then_some(self.project.as_str())
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn stash_state(&self, id: usize) -> (usize, bool) {
        (
            self.prompt_stash(id).items.len(),
            self.active == id && self.composer.open_menu == Some(ComposerMenu::Stash),
        )
    }

    pub(crate) fn prompt_stash(&self, id: usize) -> &Stash {
        let session = &self.sessions[id];
        session
            .stash_project()
            .and_then(|project| self.composer.drafts.new_session_stashes.get(project))
            .unwrap_or(&session.stash)
    }

    pub(super) fn prompt_stash_mut(&mut self, id: usize) -> &mut Stash {
        let session = &mut self.sessions[id];
        self.composer
            .new_session_stash_mut(session)
            .unwrap_or(&mut session.stash)
    }

    pub(crate) fn stash_returned_prompt(&mut self, id: usize, text: String) -> bool {
        let session = &mut self.sessions[id];
        let draft = self.composer.new_session_stash_mut(session);
        session.stash.stash_or_defer(text, draft)
    }

    pub(crate) fn add_shortcut(&mut self, files: bool, cx: &mut Context<Self>) {
        if files {
            self.prompt_attach_paths(false, cx);
        } else {
            self.toggle_composer_menu(ComposerMenu::Add, point(px(0.), px(0.)), cx);
        }
    }

    pub(crate) fn track_composed_text(&mut self, wire: String, text: String) {
        self.track_composed_text_with_quotes(wire, text, Vec::new());
    }

    pub(crate) fn track_composed_text_with_quotes(
        &mut self,
        wire: String,
        text: String,
        quotes: Vec<super::draft_quotes::DraftQuote>,
    ) {
        self.sessions[self.active].stash.remember(
            wire,
            Prompt {
                text,
                attachments: self.composer.drafts.current.attachments.clone(),
                quotes,
                manual: false,
            },
        );
    }

    pub(crate) fn mark_interrupted(&mut self, id: usize, pending: Option<String>) {
        let session = &mut self.sessions[id];
        if !self.settings.restore_cancelled_prompt
            || !session.running
            || session.stash.interrupted.is_some()
        {
            return;
        }
        let wire = pending.as_deref().or_else(|| {
            session.messages.iter().rev().find_map(|m| match m {
                Message::User(prompt) => Some(prompt.as_str()),
                _ => None,
            })
        });
        if let Some(wire) = wire {
            let payload = session
                .stash
                .snapshot(wire, self.settings.restore_cancelled_attachments);
            if !payload.empty() {
                session.stash.interrupted = Some(payload);
            }
        }
    }

    pub(crate) fn finish_interruption(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(payload) = self.sessions[id].stash.interrupted.take() else {
            return;
        };
        if id == self.active
            && self.composer.snapshot(cx).empty()
            && !self.composer.is_composing(cx)
        {
            let restored_text = payload.text.clone();
            self.with_suppressed_draft_change(|this| {
                this.composer.put(payload, window, cx);
            });
            self.sessions[id].draft = restored_text;
            self.note_live_draft_recovered(id, cx);
        } else if id != self.active
            && self.sessions[id].draft.trim().is_empty()
            && self
                .composer
                .drafts
                .get(self.active, id)
                .is_none_or(|state| state.attachments.is_empty() && state.quotes.is_empty())
        {
            self.sessions[id].draft = payload.text;
            let state = self.composer.drafts.get_mut(self.active, id);
            state.attachments = payload.attachments;
            state.quotes.clear();
            state.quotes.restore(payload.quotes);
            self.note_live_draft_recovered(id, cx);
        } else if self.prompt_stash(id).accepts(&payload, None) {
            self.prompt_stash_mut(id).items.insert(0, payload);
            self.notice(
                self.theme.tr(
                    "Interrupted prompt stashed. Your draft is unchanged.",
                    "已暂存被打断的提示词，保留了当前草稿。",
                ),
                cx,
            );
        } else {
            self.full_stash_notice(cx);
        }
        cx.notify();
    }

    fn full_stash_notice(&mut self, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "Prompt stash is full. The current draft is unchanged.",
                "暂存草稿箱已满，已保留当前草稿。",
            ),
            cx,
        );
    }

    pub(crate) fn stash_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.is_composing(cx) || self.page != Page::Chat {
            return;
        }
        let mut draft = self.composer.snapshot(cx);
        if draft.empty() {
            self.composer.dismissed_at = None;
            self.toggle_composer_menu(ComposerMenu::Stash, Default::default(), cx);
            if self.composer.open_menu.is_none() {
                self.composer.focus(window, cx);
            }
            return;
        }
        if let Some(reason) = self.stash_blocker() {
            return self.notice(reason, cx);
        }
        draft.manual = true;
        let stash = self.prompt_stash_mut(self.active);
        if !stash.accepts(&draft, None) {
            return self.full_stash_notice(cx);
        }
        stash.items.insert(0, draft);
        self.with_suppressed_draft_change(|this| {
            this.composer.put(Prompt::default(), window, cx);
        });
        self.flush_live_draft_after_stash(self.active, cx);
        self.composer.focus(window, cx);
        cx.notify();
    }

    fn stash_blocker(&self) -> Option<&'static str> {
        if self.live.is_some() {
            return self.attachment_notice(&self.composer.drafts.current, self.active);
        }
        None
    }

    pub(crate) fn restore_stash(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.is_composing(cx) {
            return;
        }
        if let Some(reason) = self.stash_blocker() {
            return self.notice(reason, cx);
        }
        let mut current = self.composer.snapshot(cx);
        current.manual = true;
        if let Some(new) = self
            .prompt_stash_mut(self.active)
            .take_or_swap(index, current)
        {
            self.with_suppressed_draft_change(|this| {
                this.composer.put(new, window, cx);
            });
            self.flush_live_draft_after_stash(self.active, cx);
            self.composer.focus(window, cx);
            cx.notify();
        } else {
            self.full_stash_notice(cx);
        }
    }

    pub(crate) fn remove_stashed(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let id = self.active;
        let project = self.sessions[id].stash_project().map(str::to_owned);
        let stash = self.prompt_stash_mut(id);
        if !stash.remove(index) {
            return;
        }
        stash.undo = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            let _ = weak.update(cx, |this, cx| {
                // The row may have become a conversation during the undo window.
                if let Some(project) = project {
                    if let Some(stash) = this.composer.drafts.new_session_stashes.get_mut(&project)
                    {
                        stash.removed.clear();
                    }
                } else {
                    if let Some(session) = this.sessions.get_mut(id) {
                        session.stash.removed.clear();
                    }
                }
                cx.notify();
            });
        }));
        let count = self.prompt_stash(id).count();
        self.composer
            .stash_menu
            .select(index.unwrap_or_default(), count);
        self.flush_live_draft_after_stash(id, cx);
        cx.notify();
    }

    pub(crate) fn undo_remove_stash(&mut self, cx: &mut Context<Self>) {
        if !self.prompt_stash_mut(self.active).undo_removals() {
            return self.full_stash_notice(cx);
        }
        let count = self.prompt_stash(self.active).count();
        self.composer.stash_menu.select(0, count);
        self.flush_live_draft_after_stash(self.active, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Prompt {
        Prompt {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn returning_a_queue_item_during_preedit_respects_stash_limits_and_keeps_every_message() {
        let mut stash = Stash::default();
        assert!(stash.stash_returned_text("editable".into()));
        assert_eq!(stash.take_deferred_return(), None);
        assert_eq!(
            stash.take_or_swap(0, Prompt::default()).unwrap().text,
            "editable"
        );
        stash.items = vec![draft("keep"); MAX_ITEMS];
        assert!(!stash.stash_returned_text("first".into()));
        assert!(!stash.stash_returned_text("second".into()));
        assert_eq!(stash.items.len(), MAX_ITEMS);
        assert!(stash.items.iter().all(|p| p.text == "keep"));
        assert_eq!(
            stash.take_deferred_return().as_deref(),
            Some("second\nfirst")
        );
        assert_eq!(stash.take_deferred_return(), None);
    }

    #[test]
    fn full_project_stash_defers_a_return_only_in_its_original_pane() {
        let mut session = Stash::default();
        let mut project = Stash::default();
        assert!(session.stash_or_defer("visible".into(), Some(&mut project)));
        assert_eq!(project.items[0].text, "visible");
        assert!(session.items.is_empty());
        project.items.resize(MAX_ITEMS, draft("keep"));
        assert!(!session.stash_or_defer("pending".into(), Some(&mut project)));
        assert_eq!(project.take_deferred_return(), None);
        assert_eq!(session.take_deferred_return().as_deref(), Some("pending"));
    }

    #[test]
    fn undo_restores_every_row_removed_in_the_same_window_in_order() {
        let mut s = Stash::default();
        s.items = ["a", "b", "c", "d"].map(draft).into();
        assert!(s.remove(Some(1)));
        assert!(s.remove(Some(1)));
        assert!(!s.cleared);
        assert!(s.remove(None));
        assert!(s.cleared && s.items.is_empty());
        assert!(s.undo_removals());
        assert_eq!(
            s.items.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
        assert!(s.removed.is_empty());
    }

    #[test]
    fn undo_rejects_overflow_without_discarding_a_newer_prompt() {
        let mut s = Stash::default();
        s.items.push(draft("old"));
        assert!(s.remove(None));
        s.items.resize(MAX_ITEMS, draft("new"));
        assert!(!s.undo_removals());
        assert_eq!(s.removed.len(), 1);
        assert!(s.items.iter().all(|p| p.text == "new"));
    }

    #[test]
    fn swapping_and_restoring_drafts_cannot_send_or_drop_an_existing_draft() {
        let mut s = Stash::default();
        s.items.push(draft("first"));
        assert_eq!(s.take_or_swap(0, draft("second")).unwrap().text, "first");
        assert_eq!(s.items[0].text, "second");
        assert!(
            s.take_or_swap(0, draft(&"x".repeat(MAX_BYTES + 1)))
                .is_none()
        );
        assert_eq!(s.take_or_swap(0, Prompt::default()).unwrap().text, "second");
        assert!(s.items.is_empty());
    }

    #[test]
    fn cancellation_restores_only_the_requested_attachment_metadata() {
        let mut s = Stash::default();
        let mut payload = draft("draft");
        payload.attachments.push(Attachment {
            id: 1,
            name: "example".into(),
            detail: String::new(),
            kind: AttachmentKind::File,
            preview: None,
        });
        s.remember("wire".into(), payload);
        assert_eq!(s.snapshot("wire", false).text, "draft");
        assert!(s.snapshot("wire", false).attachments.is_empty());
        assert_eq!(s.snapshot("wire", true).attachments[0].id, 1);
        assert!(s.snapshot("other", true).attachments.is_empty());
    }

    #[test]
    fn unsent_draft_detection_tracks_stashed_interrupted_and_deferred_items_only() {
        let mut s = Stash::default();
        assert!(!s.has_unsent_draft());

        // Sent history and explicitly deleted undo entries are not active drafts.
        s.remember("sent".into(), draft("sent"));
        s.removed.push((0, draft("deleted")));
        assert!(!s.has_unsent_draft());

        // Whitespace-only entries without attachments do not warn.
        s.items.push(draft("  \n\t "));
        s.interrupted = Some(draft("   "));
        s.deferred_return = Some(" \n ".into());
        assert!(!s.has_unsent_draft());

        s.items.clear();
        s.interrupted = None;
        s.deferred_return = None;

        s.items.push(draft("stashed"));
        assert!(s.has_unsent_draft());
        assert!(!s.has_pending_restore());
        s.items.clear();

        let mut attachment_only = Prompt::default();
        attachment_only.attachments.push(Attachment {
            id: 2,
            name: "spec.md".into(),
            detail: "1 KB".into(),
            kind: AttachmentKind::File,
            preview: None,
        });
        s.interrupted = Some(attachment_only);
        assert!(s.has_unsent_draft());
        assert!(s.has_pending_restore());
        s.interrupted = None;

        s.deferred_return = Some("returned".into());
        assert!(s.has_unsent_draft());
        assert!(s.has_pending_restore());
    }

    #[test]
    fn persisted_manual_stash_excludes_returned_interrupted_and_attachments() {
        let mut s = Stash::default();
        assert!(s.stash_returned_text("returned msg".into()));
        s.remember(
            "wire".into(),
            Prompt {
                text: "interrupted msg".into(),
                attachments: Vec::new(),
                quotes: Vec::new(),
                manual: false,
            },
        );
        let interrupted = s.snapshot("wire", false);
        assert!(!interrupted.manual);
        s.items.push(interrupted);

        let mut manual_with_file = Prompt {
            text: "with file".into(),
            attachments: vec![Attachment {
                id: 3,
                name: "a.png".into(),
                detail: "2 KB".into(),
                kind: AttachmentKind::Image,
                preview: None,
            }],
            quotes: Vec::new(),
            manual: true,
        };
        s.items.push(manual_with_file.clone());
        manual_with_file.attachments.clear();
        manual_with_file.text = "manual plain".into();
        s.items.push(manual_with_file);

        let manual_with_quote = Prompt {
            text: String::new(),
            attachments: Vec::new(),
            quotes: vec![super::super::draft_quotes::DraftQuote {
                id: "q1".into(),
                text: "stashed quote".into(),
                entry_id: None,
                start: None,
                end: None,
                turn_number: Some(1),
            }],
            manual: true,
        };
        assert!(!manual_with_quote.empty());
        s.items.push(manual_with_quote);

        assert_eq!(s.manual_plain_texts(), vec!["manual plain".to_owned()]);

        let added = s.restore_persisted_manual(vec![
            "manual plain".into(),
            "   ".into(),
            "restored item".into(),
        ]);
        assert_eq!(added, 1);
        assert_eq!(
            s.manual_plain_texts(),
            vec!["manual plain".to_owned(), "restored item".to_owned()]
        );
    }

    #[test]
    fn stashing_swapping_and_cancelling_preserve_draft_quotes() {
        let quote = super::super::draft_quotes::DraftQuote {
            id: "q9".into(),
            text: "quoted line 1\nquoted line 2".into(),
            entry_id: None,
            start: Some(0),
            end: Some(12),
            turn_number: Some(3),
        };
        let mut s = Stash::default();
        let quote_only = Prompt {
            text: String::new(),
            attachments: Vec::new(),
            quotes: vec![quote.clone()],
            manual: true,
        };
        assert!(!quote_only.empty());
        assert!(quote_only.bytes() > 0);
        s.items.push(quote_only.clone());
        assert!(s.has_unsent_draft());

        // Swap stashed quote-only draft with a plain draft and swap back.
        let restored = s.take_or_swap(0, draft("active draft")).unwrap();
        assert_eq!(restored.quotes, vec![quote.clone()]);
        assert_eq!(s.items[0].text, "active draft");
        let back = s.take_or_swap(0, restored).unwrap();
        assert_eq!(back.text, "active draft");
        assert_eq!(s.items[0].quotes, vec![quote.clone()]);

        // Interrupted turn recovery keeps quotes even when attachment restoration is off.
        s.remember(
            "> quoted line 1\n> quoted line 2\n\nask".into(),
            Prompt {
                text: "ask".into(),
                attachments: Vec::new(),
                quotes: vec![quote.clone()],
                manual: false,
            },
        );
        let recovered = s.snapshot("> quoted line 1\n> quoted line 2\n\nask", false);
        assert_eq!(recovered.text, "ask");
        assert_eq!(recovered.quotes, vec![quote.clone()]);

        // Persisted quoted manual stash round-trips cleanly without duplicating.
        let exported = s.manual_quoted_entries();
        assert_eq!(exported, vec![(String::new(), vec![quote.clone()])]);
        assert_eq!(s.restore_persisted_quoted(exported.clone()), 0);
        let mut fresh = Stash::default();
        assert_eq!(fresh.restore_persisted_quoted(exported), 1);
        assert_eq!(
            fresh.manual_quoted_entries(),
            vec![(String::new(), vec![quote])]
        );
    }
}
