//! Decisions are bound to the painted step and presentation. Changing the
//! preference cannot turn an old "Next" or "Review" click into a submission.
use super::{Card, ReviewState};
use crate::Workbench;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) struct Steps {
    pub(crate) step: usize,
    pub(crate) count: usize,
    pub(crate) guided: bool,
    pub(crate) form: bool,
    pub(crate) resume: usize,
}

impl Steps {
    fn new(step: usize, count: usize, form: bool, enabled: bool, resume: usize) -> Self {
        let guided = enabled && !form && count > 1;
        let step = if !guided && !form && step == count {
            resume.min(count.saturating_sub(1))
        } else {
            step
        };
        Self {
            step,
            count,
            guided,
            form,
            resume,
        }
    }
    pub(crate) fn reviewing(self) -> bool {
        self.step == self.count && (self.guided || self.form)
    }
    pub(crate) fn can_go(self, next: usize) -> bool {
        next < self.count || ((self.form || self.guided) && next == self.count)
    }
    pub(crate) fn finishes(self) -> bool {
        self.reviewing() || (!self.form && !self.guided && self.step + 1 == self.count)
    }
    pub(crate) fn can_skip(self, answered: bool) -> bool {
        !self.form && self.step < self.count && (self.count == 1 || !self.finishes() || answered)
    }
    pub(crate) fn can_submit(self, answered: bool) -> bool {
        self.finishes() && (self.count != 1 || self.form || answered)
    }
}

impl Card<'_> {
    pub(crate) fn steps(self, enabled: bool) -> Steps {
        Steps::new(
            self.step(),
            self.review.questions.len(),
            self.review.form.is_some(),
            enabled,
            self.state.map_or(0, |s| s.resume_step),
        )
    }
    pub(crate) fn question_focus(self) -> Option<gpui::FocusHandle> {
        self.state.and_then(|s| s.question_focus.clone())
    }
}

impl ReviewState {
    pub(super) fn go_to(&mut self, mode: Steps, next: usize) {
        if mode.step < mode.count {
            self.resume_step = mode.step;
        }
        self.step = next;
    }
    pub(super) fn choose_answer(&mut self, mode: Steps, choice: usize, multi: bool) {
        let draft = self.drafts.entry(mode.step).or_default();
        if !multi && !mode.form {
            draft.choices = vec![choice];
            draft.input = None;
            draft.input_change = None;
        } else {
            draft.pick(choice, multi);
        }
        if mode.guided && !multi {
            self.go_to(mode, mode.step + 1);
        }
    }
}

impl Workbench {
    pub(crate) fn refresh_question_steps(&mut self) {
        let Some(host) = self.host.as_mut() else {
            return;
        };
        for (&id, remote) in &mut host.sessions {
            let Some(session) = self.sessions.get(id) else {
                continue;
            };
            for (&index, review) in &remote.reviews {
                if review.form.is_some() || review.questions.len() <= 1 || !review.can_answer() {
                    continue;
                }
                if !self.settings.guided_questions
                    && let Some(state) = remote.selections.get_mut(&review.entry)
                    && state.matches(review)
                    && state.step == review.questions.len()
                {
                    state.step = state.resume_step.min(review.questions.len() - 1);
                }
                if index < session.messages.len() {
                    session.list.remeasure_items(index..index + 1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_single_select_steps_through_answers_and_requires_explicit_review() {
        let mut state = ReviewState::default();
        let start = Steps::new(0, 2, false, true, 0);
        state.choose_answer(start, 1, false);
        assert_eq!(state.step, 1);
        let last = Steps::new(1, 2, false, true, 0);
        assert!(!last.can_submit(true));
        state.choose_answer(last, 0, false);
        assert_eq!(state.step, 2);
        let review = Steps::new(state.step, 2, false, true, state.resume_step);
        assert!(review.can_submit(false));
        assert!(!review.can_skip(true));
        state.go_to(review, 0);
        state.choose_answer(start, 1, false);
        assert_eq!(state.drafts[&0].choices, vec![1]);
        assert_eq!(state.drafts[&1].choices, vec![0]);
        assert_eq!(state.step, 1);
    }
    #[test]
    fn multiselect_never_advances_and_ordinary_questions_finish_on_the_last_step() {
        let mut state = ReviewState::default();
        let guided = Steps::new(0, 2, false, true, 0);
        state.choose_answer(guided, 1, true);
        state.choose_answer(guided, 0, true);
        assert_eq!(state.step, 0);
        assert_eq!(state.drafts[&0].choices, vec![0, 1]);
        let plain = Steps::new(0, 2, false, false, 0);
        state.choose_answer(plain, 0, false);
        assert_eq!(state.step, 0);
        assert!(!plain.can_go(2));
        assert!(!plain.can_submit(true));
        assert!(plain.can_skip(false));
        let final_step = Steps::new(1, 2, false, false, 0);
        assert!(final_step.can_submit(false));
        assert!(!final_step.can_skip(false));
        assert!(final_step.can_skip(true));
        assert_eq!(Steps::new(2, 2, false, false, 0).step, 0);
    }
    #[test]
    fn one_question_never_auto_submits_and_mcp_forms_always_require_review() {
        for guided in [false, true] {
            let single = Steps::new(0, 1, false, guided, 0);
            assert!(!single.guided);
            assert!(!single.can_submit(false));
            assert!(single.can_skip(false));
            assert!(single.can_submit(true));
            let form = Steps::new(0, 1, true, guided, 0);
            assert!(!form.guided);
            assert!(!form.can_skip(true));
            assert!(!form.can_submit(true));
            assert!(form.can_go(1));
            assert!(Steps::new(1, 1, true, guided, 0).can_submit(true));
        }
    }
}
