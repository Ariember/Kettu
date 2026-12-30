//! Keep a card bound to the exact permission request that was painted. A
//! suffix update or an older page can reuse a list index for a different tool.
use super::{Host, RemoteSession, Request};
use crate::{Page, Workbench, ui::Theme};
use gpui::{App, AppContext as _, Context, Entity, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};

mod forms;
mod questions;
use forms::{Answer, note_text};
pub(crate) use forms::{FieldKind, Question, Reply};
use questions::Steps;

// Number keys and the compact scope switch select an answer for review.
// Only activating a named option can take its explicit one-click action.
#[derive(Clone, Copy)]
pub(crate) enum ChoiceAction {
    Toggle,
    Select(usize),
    Activate(usize),
}

impl ChoiceAction {
    fn index(self) -> Option<usize> {
        match self {
            Self::Toggle => None,
            Self::Select(i) | Self::Activate(i) => Some(i),
        }
    }

    fn submits(self, review: &Review) -> bool {
        matches!(self, Self::Activate(i) if review.direct_choice_allowed(i))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Cancelled,
    Withdrawn,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Risk {
    Safe,
    Risky,
    Destructive,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: String,
    pub name: String,
    pub kind: Outcome,
    pub description: Option<String>,
    #[serde(default)]
    pub preferred: bool,
    #[serde(default)]
    pub note: bool,
}

impl Choice {
    pub(crate) fn grants(&self) -> bool {
        matches!(self.kind, Outcome::AllowOnce | Outcome::AllowAlways)
    }

    pub(crate) fn selectable(&self) -> bool {
        !self.note && self.valid()
    }

    fn valid(&self) -> bool {
        !self.id.trim().is_empty() && !matches!(self.kind, Outcome::Cancelled | Outcome::Withdrawn)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Authorization {
    pub server: String,
    pub origin: Option<String>,
    #[serde(default)]
    pub can_open: bool,
}

fn safe_origin(raw: &str) -> Option<&str> {
    let origin = raw.trim();
    let authority = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    if authority.is_empty()
        || authority.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\')
        })
    {
        return None;
    }
    Some(origin)
}

impl Authorization {
    pub(crate) fn server_name(&self) -> Option<&str> {
        let name = self.server.trim();
        (!name.is_empty() && !name.chars().any(char::is_control)).then_some(name)
    }

    pub(crate) fn origin(&self) -> Option<&str> {
        safe_origin(self.origin.as_deref()?)
    }

    pub(crate) fn can_open(&self) -> bool {
        self.can_open && self.origin().is_some()
    }
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct Review {
    pub entry: String,
    pub request: Option<String>,
    pub binding: Option<String>,
    #[serde(default, rename = "quickActions")]
    pub quick_actions: bool,
    #[serde(default)]
    pub questions: Vec<Question>,
    pub form: Option<String>,
    pub authorization: Option<Authorization>,
    pub answered: Option<usize>,
    #[serde(default)]
    pub submitted: bool,
    pub question: Option<String>,
    pub risk: Option<Risk>,
    #[serde(default)]
    pub unsupported: bool,
    #[serde(default)]
    pub options: Vec<Choice>,
    pub result: Option<Outcome>,
    pub answer: Option<String>,
}

impl Review {
    pub(crate) fn structured(&self) -> bool {
        self.form.is_some() || !self.questions.is_empty()
    }

    pub(crate) fn is_authorization(&self) -> bool {
        self.authorization.is_some()
    }

    pub(crate) fn requires_choice(&self) -> bool {
        self.is_authorization() || (self.binding.is_some() && !self.quick_actions)
    }

    fn valid_authorization(&self) -> bool {
        let Some(auth) = self.authorization.as_ref() else {
            return false;
        };
        if self.structured() || auth.server_name().is_none() || self.options.is_empty() {
            return false;
        }
        let mut allow_once = 0usize;
        let mut reject_once = 0usize;
        for (i, opt) in self.options.iter().enumerate() {
            if !opt.selectable() || self.options[i + 1..].iter().any(|other| other.id == opt.id) {
                return false;
            }
            match opt.kind {
                Outcome::AllowOnce => allow_once += 1,
                Outcome::RejectOnce => reject_once += 1,
                Outcome::AllowAlways
                | Outcome::RejectAlways
                | Outcome::Cancelled
                | Outcome::Withdrawn => return false,
            }
        }
        if allow_once > 1 || reject_once > 1 {
            return false;
        }
        reject_once == 1 || (auth.can_open() && allow_once == 1)
    }

    pub(crate) fn can_answer(&self) -> bool {
        self.result.is_none()
            && !self.unsupported
            && !self.entry.trim().is_empty()
            && self
                .request
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty())
            && (!self.structured() || self.binding.is_some())
            && (!self.is_authorization() || (self.binding.is_some() && self.valid_authorization()))
    }

    pub(crate) fn selectable(&self, choice: &Choice) -> bool {
        !self.structured()
            && !self.is_authorization()
            && choice.valid()
            && (!choice.note || self.binding.is_some())
            && self.options.iter().filter(|o| o.id == choice.id).count() == 1
    }

    pub(crate) fn default_index(&self, allow: bool) -> Option<usize> {
        let kind = if allow {
            Outcome::AllowOnce
        } else {
            Outcome::RejectOnce
        };
        // An explicit question needs an explicit answer. A suggested permanent
        // grant can never stand in for the single-use button.
        if !self.can_answer()
            || self.requires_choice()
            || self.structured()
            || self.is_authorization()
            || (allow && self.question.as_ref().is_some_and(|s| !s.trim().is_empty()))
        {
            return None;
        }
        let mut candidates = self
            .options
            .iter()
            .enumerate()
            .filter(|(_, o)| o.selectable() && o.kind == kind);
        let (index, _) = candidates.next()?;
        (candidates.next().is_none() && self.selectable(&self.options[index])).then_some(index)
    }

    fn request(&self, reply: Reply) -> Result<Request, &'static str> {
        Ok(Request::Choose {
            entry: self.entry.clone(),
            request: self.request.clone().ok_or("permission_request_mismatch")?,
            binding: self.binding.clone(),
            reply,
        })
    }

    pub(crate) fn form_option(&self, submit: bool) -> Option<&Choice> {
        self.form.as_ref()?;
        let kind = if submit {
            Outcome::AllowOnce
        } else {
            Outcome::RejectOnce
        };
        let mut matches = self
            .options
            .iter()
            .filter(|o| o.kind == kind && o.selectable());
        let choice = matches.next()?;
        matches.next().is_none().then_some(choice)
    }

    pub(crate) fn authorization_option(&self, allow: bool) -> Option<&Choice> {
        let auth = self.authorization.as_ref()?;
        if !self.can_answer() || (allow && !auth.can_open()) {
            return None;
        }
        let kind = if allow {
            Outcome::AllowOnce
        } else {
            Outcome::RejectOnce
        };
        let mut matches = self
            .options
            .iter()
            .filter(|o| o.kind == kind && o.selectable());
        let choice = matches.next()?;
        matches.next().is_none().then_some(choice)
    }

    pub(crate) fn direct_choice_allowed(&self, index: usize) -> bool {
        !self.structured()
            && !self.is_authorization()
            && !self.requires_choice()
            && self.question.is_none()
            && self.options.get(index).is_some_and(|option| {
                self.selectable(option)
                    && !option.note
                    && !(self.risk == Some(Risk::Destructive)
                        && option.kind == Outcome::AllowAlways)
            })
    }

    pub(crate) fn outcome_label(&self, t: Theme) -> Option<String> {
        if self.submitted {
            return Some(t.tr("Form submitted", "已提交表单").to_owned());
        }
        if let Some(count) = self.answered {
            return Some(if count == 0 {
                t.tr("Questions skipped", "已跳过问题").to_owned()
            } else if t.zh {
                format!("已回答 {count} 个问题")
            } else if count == 1 {
                "1 question answered".to_owned()
            } else {
                format!("{count} questions answered")
            });
        }
        if self.is_authorization() {
            return Some(
                match self.result? {
                    Outcome::AllowOnce => t.tr(
                        "Allowed once · continue in browser",
                        "已允许一次 · 请在系统浏览器中继续",
                    ),
                    Outcome::AllowAlways => t.tr(
                        "Allowed · continue in browser",
                        "已允许 · 请在系统浏览器中继续",
                    ),
                    Outcome::RejectOnce => t.tr("Declined", "已拒绝"),
                    Outcome::RejectAlways => t.tr("Always declined", "已始终拒绝"),
                    Outcome::Cancelled => t.tr("Cancelled", "已取消"),
                    Outcome::Withdrawn => t.tr("Withdrawn", "已撤回"),
                }
                .to_owned(),
            );
        }
        if let Some(answer) = &self.answer
            && !answer.trim().is_empty()
        {
            return Some(answer.clone());
        }
        Some(
            match self.result? {
                Outcome::AllowOnce => t.tr("Allowed once", "已允许一次"),
                Outcome::AllowAlways => t.tr("Always allowed", "已始终允许"),
                Outcome::RejectOnce => t.tr("Denied", "已拒绝"),
                Outcome::RejectAlways => t.tr("Always denied", "已始终拒绝"),
                Outcome::Cancelled => t.tr("Cancelled", "已取消"),
                Outcome::Withdrawn => t.tr("Withdrawn", "已撤回"),
            }
            .to_owned(),
        )
    }
}

#[derive(Default)]
pub(crate) struct Draft {
    pub choices: Vec<usize>,
    pub input: Option<Entity<InputState>>,
    input_change: Option<gpui::Subscription>,
}

impl Draft {
    pub fn given(&self, cx: &App) -> bool {
        !self.choices.is_empty()
            || self
                .input
                .as_ref()
                .is_some_and(|input| !input.read(cx).value().trim().is_empty())
    }

    fn pick(&mut self, choice: usize, multi: bool) {
        if let Ok(i) = self.choices.binary_search(&choice) {
            self.choices.remove(i);
        } else if multi {
            self.choices.push(choice);
            self.choices.sort_unstable();
        } else {
            self.choices = vec![choice];
            self.input = None;
        }
    }
}

#[derive(Default)]
pub(super) struct ReviewState {
    painted: Arc<Review>,
    expanded: bool,
    selected: Option<usize>,
    notes: HashMap<usize, Entity<InputState>>,
    step: usize,
    resume_step: usize,
    question_focus: Option<gpui::FocusHandle>,
    drafts: HashMap<usize, Draft>,
}

impl ReviewState {
    pub(super) fn matches(&self, review: &Arc<Review>) -> bool {
        // A bound form can move when an older page is prepended. Ordinary
        // selections need the exact card, including its command and detail.
        Arc::ptr_eq(&self.painted, review)
            || (review.binding.is_some() && self.painted.as_ref() == review.as_ref())
    }
}

impl RemoteSession {
    pub(super) fn review_failed(&mut self, entry: &str, session: &crate::Session) {
        if self.answering.remove(entry).is_some()
            && let Some((&index, _)) = self.permissions.iter().find(|(_, key)| *key == entry)
        {
            // Replace the short sending indicator with the original editable card.
            session.list.remeasure_items(index..index + 1);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Card<'a> {
    pub review: &'a Arc<Review>,
    pub expanded: bool,
    pub selected: Option<usize>,
    pub sending: bool,
    state: Option<&'a ReviewState>,
}

impl<'a> Card<'a> {
    pub(crate) fn note(self) -> Option<&'a Entity<InputState>> {
        self.state?.notes.get(&self.selected?)
    }

    pub(crate) fn step(self) -> usize {
        self.state.map_or(0, |s| s.step)
    }

    pub(crate) fn draft(self, question: usize) -> Option<&'a Draft> {
        self.state?.drafts.get(&question)
    }

    fn answers(self, skipped: Option<usize>, cx: &App) -> Result<Vec<Answer>, &'static str> {
        let mut out = Vec::new();
        for (i, question) in self.review.questions.iter().enumerate() {
            let draft = self.draft(i).filter(|_| skipped != Some(i));
            let choices = draft.map_or(&[][..], |d| d.choices.as_slice());
            let text = input_text(draft.and_then(|d| d.input.as_ref()), cx)?;
            if let Some(answer) = question.answer(i, choices, text.as_deref().unwrap_or(""))? {
                out.push(answer);
            }
        }
        Ok(out)
    }
}

fn input_text(
    input: Option<&Entity<InputState>>,
    cx: &App,
) -> Result<Option<gpui::SharedString>, &'static str> {
    let Some(input) = input else {
        return Ok(None);
    };
    let state = input.read(cx);
    if state.is_composing() {
        return Err("permission_composing");
    }
    Ok(Some(state.value()))
}

impl Host {
    pub(crate) fn review(&self, id: usize, index: usize) -> Option<&Arc<Review>> {
        self.sessions.get(&id)?.reviews.get(&index)
    }

    pub(crate) fn first_pending_form(&self, id: usize) -> Option<usize> {
        let session = self.sessions.get(&id)?;
        let (&index, _) = session.permissions.first_key_value()?;
        session.reviews.get(&index)?.structured().then_some(index)
    }
    pub(crate) fn review_card(&self, id: usize, index: usize) -> Option<Card<'_>> {
        let session = self.sessions.get(&id)?;
        let review = session.reviews.get(&index)?;
        let state = session
            .selections
            .get(&review.entry)
            .filter(|s| s.matches(review));
        Some(Card {
            review,
            expanded: state.map_or(
                review.requires_choice() && !review.structured() && !review.is_authorization(),
                |s| s.expanded,
            ),
            selected: state.and_then(|s| s.selected),
            sending: session.answering.contains_key(&review.entry),
            state,
        })
    }

    fn current(&self, id: usize, index: usize, painted: &Arc<Review>) -> bool {
        self.review(id, index)
            .is_some_and(|r| Arc::ptr_eq(r, painted))
            && self.permission(id, index).as_deref() == Some(painted.entry.as_str())
    }

    fn editable(
        &mut self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
    ) -> Option<&mut ReviewState> {
        if !self.current(id, index, painted) || !painted.can_answer() {
            return None;
        }
        let state = self
            .sessions
            .get_mut(&id)?
            .selections
            .entry(painted.entry.clone());
        Some(state.or_insert_with(|| ReviewState {
            painted: painted.clone(),
            expanded: painted.requires_choice()
                && !painted.structured()
                && !painted.is_authorization(),
            ..Default::default()
        }))
    }

    fn response(
        &self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
        allow: bool,
        explicit: Option<usize>,
        note: Option<&str>,
    ) -> Result<Request, &'static str> {
        if !self.current(id, index, painted) {
            return Err("permission_not_pending");
        }
        if !painted.can_answer() || painted.structured() || painted.is_authorization() {
            return Err("permission_unsupported");
        }
        if explicit.is_some() && explicit != self.review_card(id, index).and_then(|s| s.selected) {
            return Err("permission_request_mismatch");
        }
        let choice = explicit
            .or_else(|| painted.default_index(allow))
            .and_then(|i| painted.options.get(i))
            .filter(|c| painted.selectable(c) && c.grants() == allow)
            .ok_or("permission_option_missing")?;
        if choice.note != note.is_some() {
            return Err("invalid_permission_note");
        }
        painted.request(Reply::Option {
            option: choice.id.clone(),
            note: note_text(note.unwrap_or(""))?,
        })
    }

    fn authorization_response(
        &self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
        allow: bool,
    ) -> Result<Request, &'static str> {
        if !self.current(id, index, painted) {
            return Err("permission_not_pending");
        }
        if !painted.is_authorization() || !painted.can_answer() {
            return Err("permission_unsupported");
        }
        let choice = painted
            .authorization_option(allow)
            .ok_or("permission_option_missing")?;
        painted.request(Reply::Option {
            option: choice.id.clone(),
            note: None,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FormAction {
    Pick(usize),
    Write,
    Clear,
    Go(usize),
    Skip,
    Submit,
    Decline,
}

#[derive(Clone)]
pub(crate) struct FormTarget {
    pub session: usize,
    pub index: usize,
    pub review: Arc<Review>,
    pub steps: Steps,
}

impl Workbench {
    pub(crate) fn waiting_label(&self, id: usize) -> &'static str {
        if self
            .host
            .as_ref()
            .and_then(|h| h.first_pending_form(id))
            .is_some()
        {
            self.theme.tr("Waiting for your answer", "等待你的回答")
        } else {
            self.theme.tr("Waiting for your approval", "等待你的授权")
        }
    }

    pub(crate) fn change_choice(
        &mut self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
        action: ChoiceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active || self.overlay.is_some() || self.page != Page::Chat {
            return;
        }
        if painted.structured() || painted.is_authorization() {
            return;
        }
        let choice = action.index();
        if let Some(i) = choice
            && !painted
                .options
                .get(i)
                .is_some_and(|o| painted.selectable(o))
        {
            return;
        }
        let Some(state) = self
            .host
            .as_mut()
            .and_then(|host| host.editable(id, index, painted))
        else {
            return;
        };
        if let Some(i) = choice {
            let option = &painted.options[i];
            let direct_submit = action.submits(painted);
            let allow = option.grants();
            state.selected = Some(i);
            state.expanded = false;
            if option.note {
                let label = self.theme.tr("Optional note…", "可选备注…");
                let input = state
                    .notes
                    .entry(i)
                    .or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(label)));
                input.update(cx, |s, cx| s.focus(window, cx));
            } else if direct_submit {
                self.answer_review(id, index, Some(painted), allow, Some(i), cx);
                self.composer.focus(window, cx);
                self.remeasure_thread_item(index);
                return;
            }
        } else {
            state.expanded = !state.expanded;
        }
        self.remeasure_thread_item(index);
        cx.notify();
    }

    pub(crate) fn answer_review(
        &mut self,
        id: usize,
        index: usize,
        painted: Option<&Arc<Review>>,
        allow: bool,
        explicit: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host.as_ref() else {
            if painted.is_none() {
                self.answer_in_session(id, index, allow, cx);
            }
            return;
        };
        let result = painted.ok_or("permission_not_pending").and_then(|review| {
            let input = explicit.and_then(|_| host.review_card(id, index)?.note());
            let note = input_text(input, cx)?;
            host.response(id, index, review, allow, explicit, note.as_deref())
        });
        match result {
            Ok(request) => {
                if self.send_host_for(id, request, cx) {
                    self.sessions[id].list.remeasure_items(index..index + 1);
                    cx.notify();
                }
            }
            Err(code) => self.notice(error_label(code, self.theme).unwrap_or(code), cx),
        }
    }

    pub(crate) fn answer_authorization(
        &mut self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
        allow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Chat || self.active != id || self.overlay.is_some() {
            return;
        }
        let Some(host) = self.host.as_ref() else {
            return;
        };
        let result = if allow && self.live.is_none() {
            Err("permission_unsupported")
        } else {
            host.authorization_response(id, index, painted, allow)
        };
        match result {
            Ok(request) => {
                if self.send_host_for(id, request, cx) {
                    self.composer.focus(window, cx);
                    self.remeasure_thread_item(index);
                    cx.notify();
                }
            }
            Err(code) => self.notice(error_label(code, self.theme).unwrap_or(code), cx),
        }
    }

    pub(crate) fn edit_review_form(
        &mut self,
        target: &FormTarget,
        action: FormAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let FormTarget {
            session: id,
            index,
            ref review,
            steps,
        } = *target;
        if self.page != Page::Chat || self.active != id || self.overlay.is_some() {
            return;
        }
        let Some(host) = self.host.as_mut() else {
            return;
        };
        let step = steps.step;
        let Some(card) = host.review_card(id, index).filter(|card| {
            review.structured()
                && !card.sending
                && card.steps(self.settings.guided_questions) == steps
                && review.can_answer()
                && host.current(id, index, review)
        }) else {
            return;
        };
        if card
            .draft(step)
            .and_then(|draft| draft.input.as_ref())
            .is_some_and(|input| input.read(cx).is_composing())
        {
            self.notice(
                self.theme
                    .tr("Finish composing first.", "请先完成输入法组字。"),
                cx,
            );
            return;
        }
        let answered = card.draft(step).is_some_and(|draft| draft.given(cx));
        let skipping = matches!(action, FormAction::Skip);
        if skipping && !steps.can_skip(answered) {
            return;
        }
        if matches!(action, FormAction::Submit | FormAction::Decline)
            || (skipping && steps.finishes())
        {
            let result = if matches!(action, FormAction::Decline) {
                review
                    .form_option(false)
                    .ok_or("permission_option_missing")
                    .and_then(|deny| {
                        review.request(Reply::Option {
                            option: deny.id.clone(),
                            note: None,
                        })
                    })
            } else if skipping || steps.can_submit(answered) {
                card.answers(skipping.then_some(step), cx)
                    .and_then(|answers| {
                        review.request(if review.form.is_some() {
                            let submit = review
                                .form_option(true)
                                .ok_or("permission_option_missing")?;
                            Reply::Form {
                                option: submit.id.clone(),
                                fields: answers,
                            }
                        } else {
                            Reply::Questions { answers }
                        })
                    })
            } else {
                return;
            };
            match result {
                Ok(request) => {
                    if self.send_host_for(id, request, cx) {
                        self.composer.focus(window, cx);
                        self.remeasure_thread_item(index);
                        cx.notify();
                    }
                }
                Err(code) => self.notice(error_label(code, self.theme).unwrap_or(code), cx),
            }
            return;
        }
        let Some(state) = host.editable(id, index, review) else {
            return;
        };
        if let FormAction::Go(next) = action {
            if !steps.can_go(next) {
                return;
            }
            state.go_to(steps, next);
        } else if skipping {
            state.drafts.remove(&step);
            state.go_to(steps, step + 1);
        } else if matches!(action, FormAction::Clear) {
            state.drafts.remove(&step);
        } else {
            let Some(question) = review.questions.get(step) else {
                return;
            };
            match action {
                FormAction::Pick(i) if i < question.options.len() => {
                    state.choose_answer(steps, i, question.multi_select);
                }
                FormAction::Write if question.allows_text => {
                    let draft = state.drafts.entry(step).or_default();
                    if !question.multi_select {
                        draft.choices.clear();
                    }
                    let label = self.theme.tr("Your answer…", "输入回答…");
                    let input = draft.input.get_or_insert_with(|| {
                        cx.new(|cx| {
                            InputState::new(window, cx)
                                .masked(question.secret)
                                .placeholder(label)
                        })
                    });
                    if !steps.form && draft.input_change.is_none() {
                        draft.input_change = Some(cx.observe(input, |_, _, cx| cx.notify()));
                    }
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
                _ => return,
            }
        }
        if !steps.form && state.step != step {
            if let Some(input) = state.drafts.get(&state.step).and_then(|d| d.input.as_ref()) {
                input.update(cx, |input, cx| input.focus(window, cx));
            } else {
                let handle = state
                    .question_focus
                    .get_or_insert_with(|| cx.focus_handle());
                window.focus(handle, cx);
            }
        }
        self.remeasure_thread_item(index);
        cx.notify();
    }
}

pub(super) fn error_label(code: &str, t: Theme) -> Option<&'static str> {
    match code {
        "permission_not_pending"
        | "permission_already_answered"
        | "permission_request_mismatch" => Some(t.tr(
            "This request is no longer pending.",
            "这项审批已不再等待处理。",
        )),
        "permission_option_missing" | "invalid_permission_option" => Some(t.tr(
            "Choose an available response on the original card.",
            "请在原审批卡片中选择可用选项。",
        )),
        "permission_unsupported" => Some(t.tr(
            "This request cannot be answered here. You can stop the turn.",
            "此处暂不支持这项请求。你可以停止本轮对话。",
        )),
        "invalid_permission_note" => Some(t.tr(
            "Use a note of up to 4,000 characters on an option that accepts one.",
            "请在支持备注的选项上填写不超过 4,000 个字符的备注。",
        )),
        "permission_answer_too_long" => Some(t.tr(
            "Each answer can contain up to 10,000 characters.",
            "每个回答最多可填写 10,000 个字符。",
        )),
        "permission_composing" => Some(t.tr("Finish composing first.", "请先完成输入法组字。")),
        "permission_field_required" => {
            Some(t.tr("Fill in the required fields.", "请填写所有必填项。"))
        }
        "invalid_permission_answers" => Some(t.tr(
            "Check your answers and select only the listed choices.",
            "请核对回答和可选项后重试。",
        )),
        "invalid_permission_form" => Some(t.tr(
            "Check the required fields, formats and limits, then submit again.",
            "请核对必填项、格式和取值范围后重新提交。",
        )),
        "permission_browser_failed" => Some(t.tr(
            "Request confirmed, but the browser could not be opened. Ask the agent to send the request again.",
            "请求已确认，浏览器未能打开，请让智能体重新发起请求",
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::WireMessage;

    fn pending(request: &str) -> Arc<Review> {
        let payload = serde_json::json!({
            "kind": "permission", "entry": "edit-1", "title": "Edit file",
            "detail": "test.txt", "approved": null, "request": request,
            "risk": "destructive",
            "options":[
                {"id":"permanent","kind":"allow_always","name":"Remember", "preferred":true},
                {"id":"yes","kind":"allow_once","name":"Once"},
                {"id":"no","kind":"reject_once","name":"Deny"},
                {"id":"feedback","kind":"reject_once","name":"With a note","note":true}
            ]
        });
        let WireMessage::Permission { review, .. } = serde_json::from_value(payload).unwrap()
        else {
            panic!("wrong message type");
        };
        Arc::from(review)
    }

    fn host(card: Arc<Review>) -> Host {
        let mut session = RemoteSession::default();
        session.permissions.insert(3, card.entry.clone());
        session.reviews.insert(3, card);
        Host {
            connection: super::super::transport::Connection {
                commands: async_channel::bounded(1).0,
                events: async_channel::bounded(1).1,
                exited: async_channel::bounded(1).1,
            },
            sessions: [(0, session)].into(),
            ready: true,
            native: false,
            notifications: super::super::notifications::Tracker::disabled(),
        }
    }

    #[test]
    fn preferred_permanent_choice_never_replaces_allow_once() {
        let card = pending("a");
        let mut host = host(card.clone());
        assert_eq!(card.risk, Some(Risk::Destructive));
        assert_eq!(card.default_index(false), Some(2));
        let once = host.response(0, 3, &card, true, None, None).unwrap();
        assert_eq!(
            serde_json::to_value(once).unwrap(),
            serde_json::json!({"op":"choose","entry":"edit-1","request":"a","option":"yes"})
        );
        assert!(host.response(0, 3, &card, true, Some(0), None).is_err());
        host.editable(0, 3, &card).unwrap().selected = Some(0);
        assert!(matches!(host.response(0, 3, &card, true, Some(0), None),
                Ok(Request::Choose { reply: Reply::Option { option, .. }, .. }) if option == "permanent"));
        assert!(host.response(0, 3, &card, false, Some(0), None).is_err());
        assert!(host.response(0, 3, &card, true, Some(1), None).is_err());
        assert!(matches!(host.response(0, 3, &card, false, None, None),
                Ok(Request::Choose { reply: Reply::Option { option, .. }, .. }) if option == "no"));
    }

    #[test]
    fn live_once_action_carries_the_exact_card_fingerprint() {
        let mut review = Arc::try_unwrap(pending("command")).unwrap();
        review.options.truncate(3);
        review.binding = Some("a".repeat(64));
        review.quick_actions = true;
        let card = Arc::new(review);
        let host = host(card.clone());
        assert!(!host.review_card(0, 3).unwrap().expanded);
        let once = host.response(0, 3, &card, true, None, None).unwrap();
        assert_eq!(
            serde_json::to_value(once).unwrap(),
            serde_json::json!({
                "op": "choose", "entry": "edit-1", "request": "command",
                "option": "yes", "binding": "a".repeat(64)
            })
        );
    }

    #[test]
    fn stale_card_or_pending_send_cannot_answer_a_new_request() {
        let card = pending("new");
        let mut host = host(card.clone());
        assert!(
            host.response(0, 3, &pending("old"), true, None, None)
                .is_err()
        );
        assert!(
            host.response(0, 3, &pending("new"), true, None, None)
                .is_err()
        );
        assert!(host.response(1, 3, &card, true, None, None).is_err());
        assert!(host.response(0, 2, &card, true, None, None).is_err());
        host.sessions
            .get_mut(&0)
            .unwrap()
            .answering
            .insert("edit-1".to_owned(), "new".to_owned());
        assert!(host.response(0, 3, &card, true, None, None).is_err());
    }

    #[test]
    fn notes_require_a_bound_explicit_option_and_cannot_follow_a_selection_change() {
        let mut review = Arc::try_unwrap(pending("a")).unwrap();
        assert!(!review.selectable(&review.options[3]));
        review.binding = Some("a".repeat(64));
        let card = Arc::new(review);
        assert!(card.selectable(&card.options[3]));
        assert_eq!(card.default_index(true), None);
        assert_eq!(card.default_index(false), None);
        let mut host = host(card.clone());
        let choose = |h: &Host| h.response(0, 3, &card, false, Some(3), Some("  revise  "));
        assert!(choose(&host).is_err());
        host.editable(0, 3, &card).unwrap().selected = Some(3);
        assert_eq!(
            serde_json::to_value(choose(&host).unwrap()).unwrap(),
            serde_json::json!({
                "op":"choose", "entry":"edit-1", "request":"a",
                "option":"feedback", "note":"revise", "binding":"a".repeat(64)
            })
        );
        host.editable(0, 3, &card).unwrap().selected = Some(1);
        assert!(choose(&host).is_err());
        assert!(
            host.response(0, 3, &card, true, Some(1), Some("x"))
                .is_err()
        );
    }

    #[test]
    fn structured_answers_never_use_an_ordinary_choice_or_a_default() {
        let mut card = Arc::try_unwrap(pending("a")).unwrap();
        card.binding = Some("b".repeat(64));
        card.questions = serde_json::from_value(serde_json::json!([{
            "header":"Target", "question":"Which?", "options":[{"label":"Test"}],
            "multiSelect":false, "secret":false, "allowsText":true
        }]))
        .unwrap();
        let card = Arc::new(card);
        assert_eq!(card.default_index(true), None);
        assert_eq!(card.default_index(false), None);
        let mut host = host(card.clone());
        host.editable(0, 3, &card).unwrap().selected = Some(1);
        assert!(host.response(0, 3, &card, true, Some(1), None).is_err());
        let skip = card.request(Reply::Questions { answers: vec![] }).unwrap();
        assert_eq!(
            serde_json::to_value(skip).unwrap(),
            serde_json::json!({
                "op":"choose","entry":"edit-1","request":"a","binding":"b".repeat(64),"answers":[]
            })
        );
        let mut draft = Draft::default();
        draft.pick(3, true);
        draft.pick(0, true);
        draft.pick(1, true);
        draft.pick(0, true);
        assert_eq!(draft.choices, [1, 3]);
        draft.pick(2, false);
        assert_eq!(draft.choices, [2]);
    }

    #[test]
    fn empty_form_still_requires_an_explicit_submission_with_values() {
        let mut review = Arc::try_unwrap(pending("form")).unwrap();
        review
            .options
            .retain(|o| !o.note && o.kind != Outcome::AllowAlways);
        review.form = Some("Example".into());
        assert!(!review.can_answer());
        review.binding = Some("f".repeat(64));
        let card = Arc::new(review);
        assert!(card.structured());
        assert!(card.can_answer());
        assert_eq!(card.default_index(true), None);
        assert_eq!(card.default_index(false), None);
        assert!(!card.selectable(&card.options[0]));
        let host = host(card.clone());
        assert!(host.response(0, 3, &card, true, None, None).is_err());
        assert_eq!(card.form_option(false).unwrap().id, "no");
        let reply = Reply::Form {
            option: card.form_option(true).unwrap().id.clone(),
            fields: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(card.request(reply).unwrap()).unwrap(),
            serde_json::json!({
                "op":"choose", "entry":"edit-1", "request":"form", "binding":"f".repeat(64),
                "option":"yes", "fields":[]
            })
        );
    }

    #[test]
    fn changing_one_parallel_request_drops_only_its_draft_and_send_guard() {
        let wire = |entry: &str, request: &str| -> WireMessage {
            serde_json::from_value(serde_json::json!({
                "kind":"permission", "entry":entry, "title":"Question",
                "detail":"Choose", "approved":null, "request":request,
                "options":[{"id":"one","kind":"allow_once","name":"One"}]
            }))
            .unwrap()
        };
        let mut host = host(pending("old"));
        let mut row = crate::Session::new("test".into(), "Review", "CodexMark", vec![]);
        let remote = host.sessions.get_mut(&0).unwrap();
        remote
            .replace(
                &mut row,
                0,
                vec![wire("a", "a1"), wire("b", "b1")],
                true,
                false,
            )
            .unwrap();
        let a = host.review(0, 0).unwrap().clone();
        let b = host.review(0, 1).unwrap().clone();
        host.editable(0, 0, &a).unwrap().selected = Some(0);
        host.editable(0, 1, &b).unwrap().selected = Some(0);
        let remote = host.sessions.get_mut(&0).unwrap();
        remote.answering.insert("a".into(), "a1".into());
        remote
            .replace(
                &mut row,
                0,
                vec![wire("a", "a2"), wire("b", "b1")],
                true,
                false,
            )
            .unwrap();
        assert!(!host.current(0, 0, &a));
        assert!(host.current(0, 1, &b));
        assert!(host.permission(0, 0).is_some());
        assert_eq!(host.review_card(0, 0).unwrap().selected, None);
        assert_eq!(host.review_card(0, 1).unwrap().selected, Some(0));

        let mut changed = wire("b", "b1");
        let WireMessage::Permission { detail, .. } = &mut changed else {
            unreachable!()
        };
        *detail = "Changed command".to_owned();
        host.sessions
            .get_mut(&0)
            .unwrap()
            .replace(&mut row, 1, vec![changed], true, false)
            .unwrap();
        assert!(!host.current(0, 1, &b));
        assert_eq!(host.review_card(0, 1).unwrap().selected, None);
    }

    #[test]
    fn a_moved_form_keeps_its_draft_only_with_the_same_binding() {
        let form = |binding: &str| {
            Arc::new(Review {
                entry: "e".into(),
                request: Some("r".into()),
                binding: Some(binding.into()),
                form: Some("Example".into()),
                ..Default::default()
            })
        };
        let state = ReviewState {
            painted: form("original"),
            ..Default::default()
        };
        assert!(state.matches(&form("original")));
        assert!(!state.matches(&form("updated")));
    }

    #[test]
    fn incomplete_answers_and_questions_have_no_implicit_grant() {
        let mut card = Arc::try_unwrap(pending("a")).unwrap();
        card.question = Some("Choose a mode".to_owned());
        assert_eq!(card.default_index(true), None);
        card.question = None;
        card.options[1].note = true;
        assert_eq!(card.default_index(true), None);
        card.unsupported = true;
        assert_eq!(card.default_index(false), None);
        card.unsupported = false;
        card.result = Some(Outcome::Withdrawn);
        assert!(!card.can_answer());
    }

    fn authorization_card(
        origin: Option<&str>,
        can_open: bool,
        options: serde_json::Value,
    ) -> Arc<Review> {
        let payload = serde_json::json!({
            "kind": "permission",
            "entry": "auth-1",
            "title": "Linear asks to continue",
            "detail": "Sign in to Linear in your browser.",
            "approved": null,
            "request": "req-auth-1",
            "binding": "c".repeat(64),
            "authorization": {
                "server": "Linear",
                "origin": origin,
                "canOpen": can_open
            },
            "options": options
        });
        let WireMessage::Permission { review, .. } = serde_json::from_value(payload).unwrap()
        else {
            panic!("wrong message type");
        };
        Arc::from(review)
    }

    #[test]
    fn authorization_requires_explicit_choice_binding_and_blocks_quick_actions() {
        let mut review = Arc::try_unwrap(authorization_card(
            Some("https://auth.linear.app:8443"),
            true,
            serde_json::json!([
                {"id":"allow","kind":"allow_once","name":"Open"},
                {"id":"deny","kind":"reject_once","name":"Decline"}
            ]),
        ))
        .unwrap();
        // Even if quickActions were somehow set, authorization never permits shortcuts.
        review.quick_actions = true;
        let card = Arc::new(review);
        assert!(card.is_authorization());
        assert!(!card.structured());
        assert!(card.requires_choice());
        assert!(card.can_answer());
        assert_eq!(card.default_index(true), None);
        assert_eq!(card.default_index(false), None);
        assert!(!card.selectable(&card.options[0]));
        assert!(!card.selectable(&card.options[1]));

        let mut host = host(card.clone());
        assert!(!host.review_card(0, 3).unwrap().expanded);
        assert!(host.response(0, 3, &card, true, None, None).is_err());
        assert!(host.response(0, 3, &card, false, None, None).is_err());

        let allow = host.authorization_response(0, 3, &card, true).unwrap();
        assert_eq!(
            serde_json::to_value(allow).unwrap(),
            serde_json::json!({
                "op": "choose",
                "entry": "auth-1",
                "request": "req-auth-1",
                "option": "allow",
                "binding": "c".repeat(64)
            })
        );
        let deny = host.authorization_response(0, 3, &card, false).unwrap();
        assert_eq!(
            serde_json::to_value(deny).unwrap(),
            serde_json::json!({
                "op": "choose",
                "entry": "auth-1",
                "request": "req-auth-1",
                "option": "deny",
                "binding": "c".repeat(64)
            })
        );
        // Stale card pointer or in-flight answer is refused.
        let duplicate = authorization_card(
            Some("https://auth.linear.app:8443"),
            true,
            serde_json::json!([
                {"id":"allow","kind":"allow_once","name":"Open"},
                {"id":"deny","kind":"reject_once","name":"Decline"}
            ]),
        );
        assert_eq!(
            host.authorization_response(0, 3, &duplicate, true).err(),
            Some("permission_not_pending")
        );
        host.sessions
            .get_mut(&0)
            .unwrap()
            .answering
            .insert("auth-1".into(), "req-auth-1".into());
        assert_eq!(
            host.authorization_response(0, 3, &card, true).err(),
            Some("permission_not_pending")
        );
    }

    #[test]
    fn authorization_without_open_capability_or_safe_origin_allows_only_decline() {
        let both = serde_json::json!([
            {"id":"allow","kind":"allow_once","name":"Open"},
            {"id":"deny","kind":"reject_once","name":"Decline"}
        ]);
        for card in [
            authorization_card(Some("https://auth.linear.app"), false, both.clone()),
            authorization_card(None, true, both.clone()),
            authorization_card(
                Some("https://auth.linear.app/oauth?code=secret#frag"),
                true,
                both.clone(),
            ),
            authorization_card(Some("javascript:alert(1)"), true, both),
        ] {
            assert!(card.can_answer());
            assert!(card.authorization_option(true).is_none());
            assert_eq!(card.authorization_option(false).unwrap().id, "deny");
            let host = host(card.clone());
            assert_eq!(
                host.authorization_response(0, 3, &card, true).err(),
                Some("permission_option_missing")
            );
            assert!(host.authorization_response(0, 3, &card, false).is_ok());
        }

        let no_decline = authorization_card(
            Some("https://auth.linear.app"),
            false,
            serde_json::json!([{"id":"allow","kind":"allow_once","name":"Open"}]),
        );
        assert!(!no_decline.can_answer());
        assert!(no_decline.authorization_option(true).is_none());
        assert!(no_decline.authorization_option(false).is_none());
    }

    #[test]
    fn authorization_rejects_permanent_note_mixed_and_unbound_payloads() {
        let valid_options = serde_json::json!([
            {"id":"allow","kind":"allow_once","name":"Open"},
            {"id":"deny","kind":"reject_once","name":"Decline"}
        ]);
        let mut unbound = Arc::try_unwrap(authorization_card(
            Some("https://auth.linear.app"),
            true,
            valid_options.clone(),
        ))
        .unwrap();
        unbound.binding = None;
        assert!(!unbound.can_answer());

        let mut mixed_form = Arc::try_unwrap(authorization_card(
            Some("https://auth.linear.app"),
            true,
            valid_options,
        ))
        .unwrap();
        mixed_form.form = Some("Linear".into());
        assert!(!mixed_form.can_answer());

        let permanent = authorization_card(
            Some("https://auth.linear.app"),
            true,
            serde_json::json!([
                {"id":"always","kind":"allow_always","name":"Always"},
                {"id":"deny","kind":"reject_once","name":"Decline"}
            ]),
        );
        assert!(!permanent.can_answer());

        let with_note = authorization_card(
            Some("https://auth.linear.app"),
            true,
            serde_json::json!([
                {"id":"allow","kind":"allow_once","name":"Open"},
                {"id":"deny","kind":"reject_once","name":"Decline","note":true}
            ]),
        );
        assert!(!with_note.can_answer());
    }

    #[test]
    fn authorization_outcomes_and_browser_failure_never_claim_oauth_success() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        let mut card = Review {
            entry: "auth-1".into(),
            authorization: Some(Authorization {
                server: "Linear".into(),
                origin: Some("https://auth.linear.app".into()),
                can_open: false,
            }),
            result: Some(Outcome::AllowOnce),
            answer: Some("OAuth succeeded".into()),
            ..Default::default()
        };
        assert_eq!(
            card.outcome_label(en).as_deref(),
            Some("Allowed once · continue in browser")
        );
        assert_eq!(
            card.outcome_label(zh).as_deref(),
            Some("已允许一次 · 请在系统浏览器中继续")
        );
        card.result = Some(Outcome::RejectOnce);
        assert_eq!(card.outcome_label(en).as_deref(), Some("Declined"));
        assert_eq!(card.outcome_label(zh).as_deref(), Some("已拒绝"));
        assert_eq!(
            error_label("permission_browser_failed", zh),
            Some("请求已确认，浏览器未能打开，请让智能体重新发起请求")
        );
        assert_eq!(
            error_label("permission_browser_failed", en),
            Some(
                "Request confirmed, but the browser could not be opened. Ask the agent to send the request again."
            )
        );
    }

    #[test]
    fn direct_choice_matches_upstream_one_click_and_blocks_destructive_always_allow() {
        let binding = "a".repeat(64);
        let parse_review = |value: serde_json::Value| -> Arc<Review> {
            let WireMessage::Permission { review, .. } = serde_json::from_value(value).unwrap()
            else {
                panic!("wrong message type");
            };
            Arc::from(review)
        };

        let regular = parse_review(serde_json::json!({
            "kind": "permission", "entry": "bash-1", "title": "Run command",
            "detail": "git status", "approved": null, "request": "req-1",
            "binding": binding, "quickActions": true, "risk": "risky",
            "options": [
                {"id": "yes", "kind": "allow_once", "name": "Allow once"},
                {"id": "always", "kind": "allow_always", "name": "Always allow"},
                {"id": "no", "kind": "reject_once", "name": "Deny"},
                {"id": "feedback", "kind": "reject_once", "name": "With note", "note": true}
            ]
        }));
        assert!(regular.direct_choice_allowed(0));
        assert!(regular.direct_choice_allowed(1));
        assert!(regular.direct_choice_allowed(2));
        assert!(!regular.direct_choice_allowed(3));
        for i in 0..regular.options.len() {
            assert!(!ChoiceAction::Select(i).submits(&regular));
            assert_eq!(
                ChoiceAction::Activate(i).submits(&regular),
                regular.direct_choice_allowed(i)
            );
        }
        assert!(!ChoiceAction::Toggle.submits(&regular));

        // Destructive requests submit AllowOnce/RejectOnce directly (1 click),
        // while never allowing 1-click AllowAlways or note options.
        let destructive = parse_review(serde_json::json!({
            "kind": "permission", "entry": "rm-1", "title": "Delete files",
            "detail": "rm -rf tmp", "approved": null, "request": "req-2",
            "binding": binding, "quickActions": true, "risk": "destructive",
            "options": [
                {"id": "permanent", "kind": "allow_always", "name": "Always allow"},
                {"id": "yes", "kind": "allow_once", "name": "Allow once"},
                {"id": "no", "kind": "reject_once", "name": "Deny"},
                {"id": "feedback", "kind": "reject_once", "name": "With note", "note": true}
            ]
        }));
        assert!(!destructive.direct_choice_allowed(0));
        assert!(!ChoiceAction::Select(0).submits(&destructive));
        assert!(!ChoiceAction::Activate(0).submits(&destructive));
        assert!(destructive.direct_choice_allowed(1));
        assert!(destructive.direct_choice_allowed(2));
        assert!(!destructive.direct_choice_allowed(3));

        // Bound Plan / explicit-choice cards (`quickActions: false`) require explicit submit.
        let plan = parse_review(serde_json::json!({
            "kind": "permission", "entry": "plan-1", "title": "Plan",
            "detail": "Review plan", "approved": null, "request": "req-3",
            "binding": binding, "quickActions": false, "risk": "safe",
            "options": [
                {"id": "yes", "kind": "allow_once", "name": "Start building"},
                {"id": "no", "kind": "reject_once", "name": "Keep planning"}
            ]
        }));
        assert!(!plan.direct_choice_allowed(0));
        assert!(!plan.direct_choice_allowed(1));

        // OptionQuestion cards require explicit select + submit.
        let question = parse_review(serde_json::json!({
            "kind": "permission", "entry": "q-1", "title": "Question",
            "detail": "Pick one", "approved": null, "request": "req-4",
            "binding": binding, "quickActions": true, "question": "Pick one",
            "options": [
                {"id": "opt-a", "kind": "allow_once", "name": "Option A"}
            ]
        }));
        assert!(!question.direct_choice_allowed(0));
    }
}
