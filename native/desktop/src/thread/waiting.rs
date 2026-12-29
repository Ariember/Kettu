//! Empty-composer shortcuts follow the first displayed request's own
//! decision. Never use a new, unseen request with the old card's keystroke.
use super::cards::needs_explicit_confirmation;
use crate::{
    Message, Workbench,
    host::review::{Card, Review},
    keys::matches_binding,
};
use gpui::{AnyElement, Context, Div, KeyDownEvent, Window, canvas, div, prelude::*};
use std::{cell::RefCell, rc::Rc, sync::Arc};

struct Target {
    session: usize,
    index: usize,
    review: Option<Arc<Review>>,
    choice: Option<usize>,
    expanded: bool,
}

impl Target {
    fn matches(&self, other: &Self) -> bool {
        self.session == other.session
            && self.index == other.index
            && self.choice == other.choice
            && self.expanded == other.expanded
            && match (&self.review, &other.review) {
                (None, None) => true,
                (Some(old), Some(current)) => Arc::ptr_eq(old, current),
                _ => false,
            }
    }

    fn new(session: usize, index: usize, card: Option<Card<'_>>) -> Self {
        Self {
            session,
            index,
            review: card.map(|c| c.review.clone()),
            choice: card.and_then(|c| c.selected),
            expanded: card.is_some_and(|c| c.expanded),
        }
    }
}

#[derive(Default)]
pub(super) struct Painted(Rc<RefCell<Option<Target>>>);

impl Painted {
    pub(super) fn clear(&self) {
        self.0.borrow_mut().take();
    }

    pub(super) fn observe(
        &self,
        row: Div,
        session: usize,
        index: usize,
        card: Option<Card<'_>>,
    ) -> AnyElement {
        let slot = self.0.clone();
        let target = Target::new(session, index, card);
        div()
            .relative()
            .w_full()
            .min_w_0()
            .child(row)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        // Virtualized rows can be laid out outside the visible range.
                        // Require the entire request, including the action bar.
                        let clip = window.content_mask().bounds;
                        if bounds.top() >= clip.top()
                            && bounds.bottom() <= clip.bottom()
                            && bounds.size.height > gpui::px(0.)
                            && slot.borrow().as_ref().is_none_or(|p| p.index > index)
                        {
                            *slot.borrow_mut() = Some(target);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

impl Workbench {
    pub(crate) fn waiting_composer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.active;
        let stroke = &event.keystroke;
        let reject = matches_binding(stroke, "Esc");
        let confirm = matches_binding(stroke, "Mod+Enter");
        if !(reject || confirm || matches_binding(stroke, "Enter"))
            || !self.sessions[id].waiting
            || !self.composer.editor_focused(window, cx)
            || self.composer.is_composing(cx)
            || crate::keys::is_ime_preedit(stroke)
        {
            return false;
        }
        if self.composer.has_pending_input(cx) {
            return reject;
        }
        self.press_waiting_card(event, window, cx)
    }

    pub(crate) fn press_waiting_card(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.active;
        let reject = matches_binding(&event.keystroke, "Esc");
        let confirm = matches_binding(&event.keystroke, "Mod+Enter");
        if event.is_held {
            return true;
        }
        let Some(index) = self.sessions[id].messages.iter().position(Message::pending) else {
            return false;
        };
        let card = self.host.as_ref().and_then(|h| h.review_card(id, index));
        let target = Target::new(id, index, card);
        if !self
            .thread
            .waiting
            .0
            .borrow()
            .as_ref()
            .is_some_and(|painted| painted.matches(&target))
        {
            self.sessions[id].reveal(index);
            cx.notify();
            return true;
        }
        if (self.host.is_some() && card.is_none())
            || card.is_some_and(|c| c.sending || !c.review.can_answer())
        {
            return true;
        }
        if target.expanded {
            if reject && let Some(review) = &target.review {
                self.change_choice(
                    id,
                    index,
                    review,
                    crate::host::review::ChoiceAction::Toggle,
                    window,
                    cx,
                );
            }
            return true;
        }
        let Message::Permission { title, detail, .. } = &self.sessions[id].messages[index] else {
            return false;
        };
        if !reject && !confirm && needs_explicit_confirmation(title, detail, card) {
            return true;
        }
        let selected = if reject { None } else { target.choice };
        let allow = !reject
            && card
                .and_then(|c| selected.and_then(|i| c.review.options.get(i)))
                .is_none_or(|o| o.grants());
        if selected.is_none() && card.is_some_and(|c| c.review.default_index(allow).is_none()) {
            return true;
        }
        self.answer_review(id, index, target.review.as_ref(), allow, selected, cx);
        true
    }
}
