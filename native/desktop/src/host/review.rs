//! Keep a card bound to the exact permission request that was painted. A
//! suffix update or an older page can reuse a list index for a different tool.
use super::{Host, Request};
use crate::{Workbench, ui::Theme};
use gpui::Context;
use serde::Deserialize;
use std::sync::Arc;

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
        !self.note
            && !self.id.is_empty()
            && !matches!(self.kind, Outcome::Cancelled | Outcome::Withdrawn)
    }
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct Review {
    pub entry: String,
    pub request: Option<String>,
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
    pub(crate) fn can_answer(&self) -> bool {
        self.result.is_none()
            && !self.unsupported
            && self.request.as_deref().is_some_and(|v| !v.is_empty())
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
        candidates.next().is_none().then_some(index)
    }

    pub(crate) fn outcome_label(&self, t: Theme) -> Option<String> {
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
pub(super) struct ReviewState {
    painted: Option<Arc<Review>>,
    pub(crate) expanded: bool,
    pub(crate) selected: Option<usize>,
}

impl ReviewState {
    pub(super) fn matches(&self, review: &Review) -> bool {
        self.painted.as_deref() == Some(review)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Card<'a> {
    pub review: &'a Arc<Review>,
    pub expanded: bool,
    pub selected: Option<usize>,
    pub sending: bool,
}

impl Host {
    pub(crate) fn review(&self, id: usize, index: usize) -> Option<&Arc<Review>> {
        self.sessions.get(&id)?.reviews.get(&index)
    }
    pub(crate) fn review_card(&self, id: usize, index: usize) -> Option<Card<'_>> {
        let session = self.sessions.get(&id)?;
        let review = session.reviews.get(&index)?;
        let state = session.selection.as_ref().filter(|s| s.matches(review));
        Some(Card {
            review,
            expanded: state.is_some_and(|s| s.expanded),
            selected: state.and_then(|s| s.selected),
            sending: session.answering.contains(&review.entry),
        })
    }

    fn current(&self, id: usize, index: usize, painted: &Review) -> bool {
        self.review(id, index)
            .is_some_and(|r| r.as_ref() == painted)
            && self.permission(id, index).as_deref() == Some(painted.entry.as_str())
    }

    fn response(
        &self,
        id: usize,
        index: usize,
        painted: &Review,
        allow: bool,
        explicit: Option<usize>,
    ) -> Result<Request, &'static str> {
        if !self.current(id, index, painted) {
            return Err("permission_not_pending");
        }
        if !painted.can_answer() {
            return Err("permission_unsupported");
        }
        if explicit.is_some() && explicit != self.review_card(id, index).and_then(|s| s.selected) {
            return Err("permission_request_mismatch");
        }
        let choice = explicit
            .or_else(|| painted.default_index(allow))
            .and_then(|i| painted.options.get(i))
            .filter(|c| c.selectable() && c.grants() == allow)
            .ok_or("permission_option_missing")?;
        Ok(Request::Choose {
            entry: painted.entry.clone(),
            request: painted
                .request
                .clone()
                .ok_or("permission_request_mismatch")?,
            option: choice.id.clone(),
        })
    }
}

impl Workbench {
    pub(crate) fn change_choice(
        &mut self,
        id: usize,
        index: usize,
        painted: &Arc<Review>,
        choice: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if id != self.active || self.overlay.is_some() {
            return;
        }
        let Some(host) = self.host.as_mut() else {
            return;
        };
        if !host.current(id, index, painted) || !painted.can_answer() {
            return;
        }
        if let Some(i) = choice
            && !painted.options.get(i).is_some_and(Choice::selectable)
        {
            return;
        }
        let Some(session) = host.sessions.get_mut(&id) else {
            return;
        };
        let state = session.selection.get_or_insert_default();
        if !state.matches(painted) {
            *state = ReviewState {
                painted: Some(painted.clone()),
                ..Default::default()
            };
        }
        if let Some(i) = choice {
            state.selected = Some(i);
            state.expanded = false;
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
        let result = painted
            .ok_or("permission_not_pending")
            .and_then(|review| host.response(id, index, review, allow, explicit));
        match result {
            Ok(request) => {
                self.send_host_for(id, request, cx);
            }
            Err(code) => self.notice(error_label(code, self.theme).unwrap_or(code), cx),
        }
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
            "This request requires a form or a note that the preview cannot send.",
            "这项审批需要填写表单或备注，当前预览无法提交。",
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{RemoteSession, WireMessage};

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
        }
    }

    #[test]
    fn preferred_permanent_choice_never_replaces_allow_once() {
        let card = pending("a");
        let mut host = host(card.clone());
        assert_eq!(card.risk, Some(Risk::Destructive));
        assert_eq!(card.default_index(false), Some(2));
        assert!(matches!(host.response(0,3,&card,true,None),
            Ok(Request::Choose { entry,request,option }) if entry=="edit-1" && request=="a" && option=="yes"));
        assert!(host.response(0, 3, &card, true, Some(0)).is_err());
        host.sessions.get_mut(&0).unwrap().selection = Some(ReviewState {
            painted: Some(card.clone()),
            selected: Some(0),
            expanded: false,
        });
        assert!(
            matches!(host.response(0,3,&card,true,Some(0)),Ok(Request::Choose{option,..}) if option=="permanent")
        );
        assert!(host.response(0, 3, &card, false, Some(0)).is_err());
        assert!(host.response(0, 3, &card, true, Some(1)).is_err());
        assert!(
            matches!(host.response(0,3,&card,false,None),Ok(Request::Choose{option,..}) if option=="no")
        );
    }

    #[test]
    fn stale_card_or_pending_send_cannot_answer_a_new_request() {
        let card = pending("new");
        let mut host = host(card.clone());
        assert!(host.response(0, 3, &pending("old"), true, None).is_err());
        assert!(host.response(1, 3, &card, true, None).is_err());
        assert!(host.response(0, 2, &card, true, None).is_err());
        host.sessions
            .get_mut(&0)
            .unwrap()
            .answering
            .insert("edit-1".to_owned());
        assert!(host.response(0, 3, &card, true, None).is_err());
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
