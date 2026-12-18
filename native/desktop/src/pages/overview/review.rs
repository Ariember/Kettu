use super::{LiveReviewItem, OverviewState, OverviewTab, ReviewFilter, ReviewKey};
use super::{action_btn, col, icon, kbd_cap, row, surface_card};
use crate::{Pane, Workbench, host::review::Risk, keys::matches_binding};
use gpui::{AnyElement, Context, Focusable, FontWeight, KeyDownEvent, Window, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

impl ReviewKey {
    pub(super) fn batch_eligible(&self, hosted: bool) -> bool {
        match self {
            Self::Deck { .. } => false,
            // Local examples have no effects outside the sample conversation.
            Self::Permission { painted: None, .. } => !hosted,
            Self::Permission {
                painted: Some(review),
                ..
            } => {
                review.risk == Some(Risk::Safe)
                    && review.default_index(true).is_some()
                    && review.default_index(false).is_some()
            }
        }
    }

    pub(super) fn requires_modifier(&self) -> bool {
        matches!(self, Self::Permission { painted: Some(review), .. }
            if review.risk == Some(Risk::Destructive))
    }

    pub(super) fn needs_card(&self) -> bool {
        matches!(self, Self::Permission { painted: Some(review), .. }
            if review.default_index(true).is_none() || review.default_index(false).is_none())
    }

    fn origin(&self) -> usize {
        match self {
            Self::Permission { session_idx, .. } | Self::Deck { session_idx } => *session_idx,
        }
    }
}

impl OverviewState {
    pub(super) fn sync_rows(&mut self, items: &[LiveReviewItem], tab: OverviewTab, hosted: bool) {
        let selected = self.visible.get(self.selected_idx).cloned();
        self.visible.clear();
        if tab == OverviewTab::Review {
            self.visible.extend(
                items
                    .iter()
                    .filter(|item| self.filter.includes(item))
                    .map(|item| item.key.clone()),
            );
        }
        self.batch_selected
            .retain(|key| key.batch_eligible(hosted) && self.visible.contains(key));
        self.selected_idx = selected
            .and_then(|key| self.visible.iter().position(|row| row == &key))
            .unwrap_or_else(|| self.selected_idx.min(self.visible.len().saturating_sub(1)));
        if self.visible.is_empty() {
            self.drawer_open = false;
        }
    }
}

impl ReviewFilter {
    pub(super) fn includes(self, item: &LiveReviewItem) -> bool {
        match self {
            Self::All => true,
            Self::Permission => !item.is_delivery,
            Self::Delivery => item.is_delivery,
        }
    }
}

impl Workbench {
    pub(super) fn render_batch(
        &self,
        items: &[&LiveReviewItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let batch = &self.pages.overview.batch_selected;
        let count = batch.len();
        let title = if t.zh {
            format!("选了 {count} 个授权")
        } else if count == 1 {
            "1 permission selected".to_owned()
        } else {
            format!("{count} permissions selected")
        };
        let description = t.tr(
            "None are flagged risky or destructive. Each session receives the same answer as clicking Allow once in its thread.",
            "都没有标成有风险或破坏性。每个会话收到的回答和你在它对话里点「允许一次」一样。",
        );
        let mut body = col()
            .w_full()
            .max_w(px(660.))
            .mx_auto()
            .gap(px(14.))
            .child(
                div()
                    .font_family("Manrope")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(19.))
                    .child(title),
            )
            .child(
                div()
                    .text_color(t.c("text-secondary"))
                    .text_size(px(13.))
                    .child(description),
            );
        let mut list = surface_card(t).p(px(14.)).gap(px(12.));
        for (index, item) in items
            .iter()
            .filter(|item| batch.contains(&item.key))
            .enumerate()
        {
            let key = item.key.clone();
            list = list.child(
                row()
                    .gap(px(12.))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(format!("{} · {}", item.project, item.session_title)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(item.prompt.clone()),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .child(item.target.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(("ov-remove", index))
                            .cursor_pointer()
                            .rounded(px(6.))
                            .p(px(5.))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages
                                    .overview
                                    .batch_selected
                                    .retain(|other| other != &key);
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 14., t.c("text-tertiary"))),
                    ),
            );
        }
        let deny = batch.clone();
        let allow = batch.clone();
        body = body.child(list).child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(10.))
                .child(
                    action_btn(
                        "ov-batch-deny",
                        Some("Cancel01Icon"),
                        t.tr("Deny all", "全部拒绝"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.resolve_batch(&deny, false, window, cx)
                    })),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(kbd_cap(
                            if cfg!(target_os = "macos") {
                                "⌘ Enter"
                            } else {
                                "Ctrl Enter"
                            },
                            t,
                        ))
                        .child(
                            action_btn(
                                "ov-batch-approve",
                                Some("Tick02Icon"),
                                t.tr("Allow all once", "全部允许一次"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.resolve_batch(&allow, true, window, cx)
                                },
                            )),
                        ),
                ),
        );
        div()
            .id("ov-batch-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p(px(24.))
            .overflow_y_scrollbar()
            .child(body)
            .into_any_element()
    }

    pub(super) fn resolve_batch(
        &mut self,
        keys: &[ReviewKey],
        approve: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A dialog painted before a refresh cannot change the selection of a
        // later request. Each actual send also verifies the live host request.
        if self.pages.overview.batch_selected != keys || keys.is_empty() {
            return;
        }
        for key in keys {
            if key.batch_eligible(self.host.is_some()) && self.pages.overview.visible.contains(key)
            {
                self.resolve_review_key(key, approve, window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn overview_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_some() {
            return self.live_overview_key(event, window, cx);
        }
        let ov = &self.pages.overview;
        let Some(key) = ov.visible.get(ov.selected_idx).cloned() else {
            return false;
        };
        let note = ov.note_input().map(|input| input.read(cx));
        let typing = note.is_some_and(|input| input.focus_handle(cx).is_focused(window));
        if typing && note.is_some_and(|input| input.is_composing()) {
            return false;
        }
        let matches = |name| matches_binding(&event.keystroke, name);
        let batch = !ov.batch_selected.is_empty();
        let submit =
            matches("Mod+Enter") || (matches("Enter") && !batch && !key.requires_modifier());
        let cancel = matches("Esc");
        if !typing && !self.focus.is_focused(window) {
            return false;
        }
        if (submit || cancel) && event.is_held {
            return true;
        }
        if cancel {
            if typing {
                self.focus.focus(window, cx);
            } else if ov.drawer_open {
                self.pages.overview.drawer_open = false;
            } else if batch {
                self.pages.overview.batch_selected.clear();
            } else if matches!(key, ReviewKey::Permission { .. }) && !key.needs_card() {
                self.resolve_review_key(&key, false, window, cx);
            } else {
                return false;
            }
        } else if submit && batch {
            self.resolve_batch(&ov.batch_selected.clone(), true, window, cx);
        } else if submit && !key.needs_card() {
            self.resolve_review_key(&key, true, window, cx);
            self.focus.focus(window, cx);
        } else if typing {
            return false;
        } else if matches("E") || (submit && key.needs_card()) {
            self.open_session(key.origin(), window, cx);
            match key {
                ReviewKey::Deck { .. } => self.show_pane(Some(Pane::Deck), cx),
                ReviewKey::Permission {
                    session_idx,
                    msg_idx,
                    ..
                } => self.sessions[session_idx].reveal(msg_idx),
            }
        } else if matches("J") || matches("Down") {
            self.pages.overview.selected_idx = (ov.selected_idx + 1).min(ov.visible.len() - 1);
        } else if matches("K") || matches("Up") {
            self.pages.overview.selected_idx = ov.selected_idx.saturating_sub(1);
        } else if matches("I") && !batch {
            if !event.is_held {
                self.pages.overview.drawer_open = !ov.drawer_open;
            }
        } else if (matches("R") || matches("/"))
            && !batch
            && let Some(input) = note
        {
            input.focus_handle(cx).focus(window, cx);
        } else {
            return false;
        }
        if matches("J") || matches("K") || matches("Down") || matches("Up") {
            let state = &self.pages.overview;
            state.scroll.scroll_to_item(state.selected_idx);
        }
        cx.notify();
        true
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn overview_selection(&self) -> (usize, bool, usize) {
        let ov = &self.pages.overview;
        (ov.selected_idx, ov.drawer_open, ov.batch_selected.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::review::Review;
    use std::sync::Arc;

    fn row(id: &str, risk: &str) -> LiveReviewItem {
        let review: Review = serde_json::from_value(serde_json::json!({
            "entry":"file-1", "request":id, "risk":risk,
            "options":[
                {"id":"yes","kind":"allow_once","name":"Yes"},
                {"id":"no","kind":"reject_once","name":"No"}
            ]
        }))
        .unwrap();
        LiveReviewItem {
            key: ReviewKey::Permission {
                session_idx: 2,
                msg_idx: 3,
                painted: Some(Arc::new(review)),
            },
            session_idx: 2,
            project: String::new(),
            session_title: String::new(),
            agent: "",
            prompt: String::new(),
            target: String::new(),
            is_delivery: false,
        }
    }

    #[test]
    fn approval_selection_does_not_follow_a_recycled_index() {
        let mut state = OverviewState::default();
        let original = row("original", "safe");
        state.sync_rows(std::slice::from_ref(&original), OverviewTab::Review, true);
        state.batch_selected.push(original.key.clone());
        state.sync_rows(&[row("original", "safe")], OverviewTab::Review, true);
        assert_eq!(
            state.batch_selected.as_slice(),
            std::slice::from_ref(&original.key)
        );
        state.sync_rows(&[row("next", "safe")], OverviewTab::Review, true);
        assert!(state.batch_selected.is_empty());
        assert_ne!(state.visible[0], original.key);
    }

    #[test]
    fn only_visible_safe_requests_with_single_use_options_are_batchable() {
        let mut state = OverviewState::default();
        let safe = row("a", "safe");
        assert!(safe.key.batch_eligible(true));
        assert!(!row("b", "risky").key.batch_eligible(true));
        let destructive = row("c", "destructive");
        assert!(!destructive.key.batch_eligible(true));
        assert!(destructive.key.requires_modifier());
        let local = ReviewKey::Permission {
            session_idx: 0,
            msg_idx: 1,
            painted: None,
        };
        assert!(!local.batch_eligible(true));
        assert!(!ReviewKey::Deck { session_idx: 0 }.batch_eligible(false));
        state.batch_selected.push(safe.key.clone());
        state.sync_rows(&[safe], OverviewTab::Done, true);
        assert!(state.visible.is_empty());
        assert!(state.batch_selected.is_empty());
    }
}
