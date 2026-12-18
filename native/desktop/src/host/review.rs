//! Keep a card bound to the exact permission request that was painted. A
//! suffix update or an older page can reuse a list index for a different tool.
use super::{Host, RemoteSession, Request};
use crate::{Page, Workbench, ui::Theme};
use gpui::{App, AppContext as _, Context, Entity, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};

mod forms;
use forms::{Answer, note_text};
pub(crate) use forms::{FieldKind, Question, Reply};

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

    pub(crate) fn requires_choice(&self) -> bool {
        self.binding.is_some() && !self.quick_actions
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
    }

    pub(crate) fn selectable(&self, choice: &Choice) -> bool {
        !self.structured()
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

    fn answers(self, cx: &App) -> Result<Vec<Answer>, &'static str> {
        let mut out = Vec::new();
        for (i, question) in self.review.questions.iter().enumerate() {
            let draft = self.draft(i);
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
            expanded: state.map_or(review.requires_choice() && !review.structured(), |s| {
                s.expanded
            }),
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
            expanded: painted.requires_choice() && !painted.structured(),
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
        if !painted.can_answer() || painted.structured() {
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
}

#[derive(Clone, Copy)]
pub(crate) enum FormAction {
    Pick(usize),
    Write,
    Clear,
    Go(usize),
    Submit,
    Decline,
}

#[derive(Clone)]
pub(crate) struct FormTarget {
    pub session: usize,
    pub index: usize,
    pub review: Arc<Review>,
    pub step: usize,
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
        choice: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active || self.overlay.is_some() || self.page != Page::Chat {
            return;
        }
        if painted.structured() {
            return;
        }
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
            state.selected = Some(i);
            state.expanded = false;
            if painted.options[i].note {
                let label = self.theme.tr("Optional note…", "可选备注…");
                let input = state
                    .notes
                    .entry(i)
                    .or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(label)));
                input.update(cx, |s, cx| s.focus(window, cx));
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
            step,
        } = *target;
        if self.page != Page::Chat || self.active != id || self.overlay.is_some() {
            return;
        }
        let Some(host) = self.host.as_mut() else {
            return;
        };
        let count = review.questions.len();
        let Some(card) = host.review_card(id, index).filter(|card| {
            review.structured()
                && card.step() == step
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
        if matches!(action, FormAction::Submit | FormAction::Decline) {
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
            } else if step == count {
                card.answers(cx).and_then(|answers| {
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
            if next > count {
                return;
            }
            state.step = next;
        } else if matches!(action, FormAction::Clear) {
            state.drafts.remove(&step);
        } else {
            let Some(question) = review.questions.get(step) else {
                return;
            };
            let draft = state.drafts.entry(step).or_default();
            match action {
                FormAction::Pick(i) if i < question.options.len() => {
                    draft.pick(i, question.multi_select);
                }
                FormAction::Write if question.allows_text => {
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
                    input.update(cx, |s, cx| s.focus(window, cx));
                }
                _ => return,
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
}
