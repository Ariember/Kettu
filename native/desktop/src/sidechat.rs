//! Side replies are independent of a session's main turn. The snapshot can
//! arrive before or after its command acknowledgement. Only the latter may
//! consume the matching draft.
use crate::{Workbench, host::Request, ui::Theme};
use gpui::{Context, Window};
use serde::Deserialize;

const MAX_TEXT_UNITS: usize = 16_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Route {
    #[default]
    None,
    Hidden,
    Fork,
    Claude,
    Codex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Answering,
    Answered,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Entry {
    pub id: String,
    pub question: String,
    pub quote: Option<String>,
    #[serde(default, rename = "agentId")]
    pub agent_id: Option<String>,
    pub status: Status,
    pub answer: String,
    #[serde(rename = "elapsedMs")]
    pub elapsed_ms: Option<u64>,
    #[serde(default, rename = "sawFork")]
    pub saw_fork: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Queued {
    pub id: String,
    pub question: String,
    pub quote: Option<String>,
    #[serde(default, rename = "agentId")]
    pub agent_id: Option<String>,
}

#[derive(Clone, Default, Debug, Deserialize)]
pub(crate) struct Chat {
    pub route: Route,
    #[serde(default, rename = "answerAgent")]
    pub answer_agent: Option<String>,
    #[serde(default, rename = "canSteer")]
    pub can_steer: bool,
    pub entries: Vec<Entry>,
    pub queue: Vec<Queued>,
    pub omitted: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Ask {
        question: String,
        quote: Option<String>,
        agent: Option<String>,
    },
    Stop,
    Clear {
        undo: bool,
    },
    Unqueue {
        entry: String,
    },
}

impl Command {
    fn wire(&self, token: u32) -> Request {
        match self {
            Self::Ask {
                question,
                quote,
                agent,
            } => Request::SideAsk {
                token,
                question: question.clone(),
                quote: quote.clone(),
                agent: agent.clone(),
            },
            Self::Stop => Request::SideStop { token },
            Self::Clear { undo } => Request::SideClear { token, undo: *undo },
            Self::Unqueue { entry } => Request::SideUnqueue {
                token,
                entry: entry.clone(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interrupted {
    Detached,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AskOrigin {
    SidePane,
    ComposerBtw {
        raw_draft: String,
        session_key: Option<String>,
    },
}

#[derive(Default)]
pub(crate) struct State {
    pub chat: Chat,
    pub can_undo: bool,
    seq: u32,
    pending: Option<Pending>,
    interrupted_unqueue: Option<(String, Interrupted)>,
}

// The snapshot may have removed the entries before the acknowledgement.
// Capture whether there was anything to undo at the time of the clear.
struct Pending {
    token: u32,
    command: Command,
    origin: AskOrigin,
    undo_on_success: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Blocked {
    Unavailable,
    InFlight,
    Empty,
    TooLong,
    Changed,
}

impl Blocked {
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Unavailable => t.tr(
                "Side chat is unavailable for this session.",
                "此会话暂不支持侧聊。",
            ),
            Self::InFlight => t.tr(
                "Waiting for the previous side chat action.",
                "正在等待上一条侧聊操作完成。",
            ),
            Self::Empty => t.tr("Enter a side question first.", "请先输入侧聊问题。"),
            Self::TooLong => t.tr(
                "The question and quote can each contain up to 16,000 UTF-16 units.",
                "侧聊问题和引用分别最多为 16,000 个 UTF-16 代码单元。",
            ),
            Self::Changed => t.tr(
                "The side conversation has changed. Check it before trying again.",
                "侧聊内容已变化，请检查后重试。",
            ),
        }
    }
}

fn valid_agent_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "fake-agent"
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

impl State {
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn pending_unqueue_id(&self) -> Option<&str> {
        match self.pending.as_ref().map(|pending| &pending.command) {
            Some(Command::Unqueue { entry }) => Some(entry.as_str()),
            _ => None,
        }
    }

    pub(crate) fn take_interrupted_unqueue(&mut self) -> Option<(String, Interrupted)> {
        self.interrupted_unqueue.take()
    }

    #[cfg(test)]
    pub(crate) fn begin_for_test_unqueue(&mut self, entry: &str) {
        self.begin(Command::Unqueue {
            entry: entry.to_owned(),
        })
        .unwrap();
    }

    pub(crate) fn has_pending_draft(&self) -> bool {
        matches!(
            self.pending.as_ref().map(|pending| &pending.command),
            Some(Command::Ask { question, quote, .. })
                if !question.trim().is_empty()
                    || quote.as_deref().is_some_and(|q| !q.trim().is_empty())
        )
    }

    pub(crate) fn detached(&mut self) {
        // The next replica owns a new queue and undo history. Acknowledge no
        // old command, and leave the user's editor and sequence number intact.
        if let Some(Pending {
            command: Command::Unqueue { entry },
            ..
        }) = self.pending.take()
        {
            self.interrupted_unqueue = Some((entry, Interrupted::Detached));
        }
        self.can_undo = false;
        self.chat = Chat::default();
    }

    pub(crate) fn disconnected(&mut self) {
        if let Some(Pending {
            command: Command::Unqueue { entry },
            ..
        }) = self.pending.take()
        {
            self.interrupted_unqueue = Some((entry, Interrupted::Disconnected));
        }
        self.can_undo = false;
        self.chat.route = Route::None;
        self.chat.answer_agent = None;
        self.chat.can_steer = false;
        for entry in &mut self.chat.entries {
            if entry.status == Status::Answering {
                entry.status = Status::Failed;
            }
        }
    }

    #[cfg(test)]
    fn begin(&mut self, command: Command) -> Result<Request, Blocked> {
        self.begin_with_origin(command, AskOrigin::SidePane)
    }

    fn begin_with_origin(
        &mut self,
        command: Command,
        origin: AskOrigin,
    ) -> Result<Request, Blocked> {
        if self.pending() {
            return Err(Blocked::InFlight);
        }
        let has_borrowed = match &command {
            Command::Ask { agent, .. } => agent.is_some() || self.chat.answer_agent.is_some(),
            Command::Stop | Command::Unqueue { .. } | Command::Clear { .. } => {
                self.chat.answer_agent.is_some()
                    || !self.chat.entries.is_empty()
                    || !self.chat.queue.is_empty()
                    || self.can_undo
            }
        };
        if self.chat.route == Route::None && !has_borrowed {
            return Err(Blocked::Unavailable);
        }
        match &command {
            Command::Ask {
                question,
                quote,
                agent,
            } => {
                if agent.as_deref().is_some_and(|id| !valid_agent_id(id)) {
                    return Err(Blocked::Unavailable);
                }
                if question.trim().is_empty() {
                    return Err(Blocked::Empty);
                }
                if question.encode_utf16().count() > MAX_TEXT_UNITS
                    || quote
                        .as_ref()
                        .is_some_and(|value| value.encode_utf16().count() > MAX_TEXT_UNITS)
                {
                    return Err(Blocked::TooLong);
                }
            }
            Command::Stop
                if self.chat.queue.is_empty()
                    && !self
                        .chat
                        .entries
                        .iter()
                        .any(|row| row.status == Status::Answering) =>
            {
                return Err(Blocked::Changed);
            }
            Command::Unqueue { entry } if !self.chat.queue.iter().any(|row| row.id == *entry) => {
                return Err(Blocked::Changed);
            }
            Command::Clear { undo: true } if !self.can_undo => return Err(Blocked::Changed),
            Command::Clear { undo: false }
                if self.chat.entries.is_empty() && self.chat.queue.is_empty() =>
            {
                return Err(Blocked::Changed);
            }
            _ => {}
        }
        self.seq = self.seq.wrapping_add(1).max(1);
        let token = self.seq;
        let request = command.wire(token);
        let undo_on_success = match &command {
            Command::Ask { .. } => false,
            Command::Clear { undo } => !undo && !self.chat.entries.is_empty(),
            _ => self.can_undo,
        };
        self.pending = Some(Pending {
            token,
            command,
            origin,
            undo_on_success,
        });
        Ok(request)
    }

    #[cfg(test)]
    fn finish(&mut self, token: u32, ok: bool) -> Option<Command> {
        self.finish_with_origin(token, ok)
            .map(|(command, _)| command)
    }

    fn finish_with_origin(&mut self, token: u32, ok: bool) -> Option<(Command, AskOrigin)> {
        if token != self.seq || self.pending.as_ref().is_none_or(|p| p.token != token) {
            return None;
        }
        let pending = self.pending.take()?;
        if ok {
            self.can_undo = pending.undo_on_success;
        }
        Some((pending.command, pending.origin))
    }
}

impl Workbench {
    pub(crate) fn send_side(
        &mut self,
        id: usize,
        command: Command,
        cx: &mut Context<Self>,
    ) -> bool {
        self.send_side_with_origin(id, command, AskOrigin::SidePane, cx)
    }

    pub(crate) fn send_side_with_origin(
        &mut self,
        id: usize,
        command: Command,
        origin: AskOrigin,
        cx: &mut Context<Self>,
    ) -> bool {
        if id != self.active || self.host.is_none() || self.sessions[id].messages.is_empty() {
            self.notice(Blocked::Unavailable.label(self.theme), cx);
            return false;
        }
        let request = match self.sessions[id]
            .side_chat
            .begin_with_origin(command, origin)
        {
            Ok(request) => request,
            Err(reason) => {
                self.notice(reason.label(self.theme), cx);
                return false;
            }
        };
        let sent = self.send_host_for(id, request, cx);
        if !sent {
            self.sessions[id].side_chat.pending = None;
        }
        cx.notify();
        sent
    }

    pub(crate) fn side_ack(
        &mut self,
        id: usize,
        token: u32,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((command, origin)) = self.sessions[id].side_chat.finish_with_origin(token, ok)
        else {
            return;
        };
        if let Command::Unqueue { entry } = &command {
            self.side_unqueued(id, entry, ok, window, cx);
        }
        if !ok {
            let msg = match origin {
                AskOrigin::ComposerBtw { .. } => self.theme.tr(
                    "Couldn’t send /btw to side chat. Your draft was kept.",
                    "未能将 /btw 发送至侧聊，已保留草稿。",
                ),
                AskOrigin::SidePane => self.theme.tr(
                    "Side chat action failed. Check the conversation before retrying.",
                    "侧聊操作失败，请检查会话后重试。",
                ),
            };
            self.notice(msg, cx);
            cx.notify();
        } else if let Command::Ask {
            question, quote, ..
        } = command
        {
            match origin {
                AskOrigin::SidePane => {
                    self.side_accepted(id, &question, quote.as_deref(), window, cx);
                }
                AskOrigin::ComposerBtw {
                    raw_draft,
                    session_key,
                } => {
                    self.btw_accepted(id, &raw_draft, session_key.as_deref(), window, cx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available() -> State {
        let mut state = State::default();
        state.chat.route = Route::Fork;
        state
    }

    fn ask(text: &str) -> Command {
        Command::Ask {
            question: text.to_owned(),
            quote: Some("passage".into()),
            agent: None,
        }
    }

    fn response(status: Status) -> Entry {
        Entry {
            id: "side-4".into(),
            question: "Why?".into(),
            answer: "answer".into(),
            agent_id: None,
            elapsed_ms: Some(124),
            saw_fork: true,
            status,
            quote: None,
        }
    }

    #[test]
    fn an_early_snapshot_cannot_acknowledge_input_or_a_later_question() {
        let mut state = available();
        let question = "  Why?\n";
        assert!(matches!(
            state.begin(ask(question)),
            Ok(Request::SideAsk { token: 1, .. })
        ));
        state.chat.entries.push(response(Status::Answered));
        assert!(matches!(
            state.begin(ask("Follow up")),
            Err(Blocked::InFlight)
        ));
        assert_eq!(state.finish(1, true), Some(ask(question)));
        state.begin(ask("Follow up")).unwrap();
        assert_eq!(state.finish(1, true), None);
        assert!(state.pending());
        assert_eq!(state.finish(2, false), Some(ask("Follow up")));
        assert!(!state.pending());
        assert_eq!(state.finish(2, true), None);
    }

    #[test]
    fn a_clear_can_be_undone_only_after_confirmation() {
        let mut state = available();
        state.chat.entries.push(response(Status::Answered));
        state.begin(Command::Clear { undo: false }).unwrap();
        state.finish(1, false);
        assert!(!state.can_undo);
        assert!(matches!(
            state.begin(Command::Clear { undo: true }),
            Err(Blocked::Changed)
        ));
        state.begin(Command::Clear { undo: false }).unwrap();
        state.chat.entries.clear();
        state.finish(2, true);
        assert!(state.can_undo);
        state.begin(Command::Clear { undo: true }).unwrap();
        state.finish(3, false);
        assert!(state.can_undo);
        state.begin(Command::Clear { undo: true }).unwrap();
        state.finish(4, true);
        assert!(!state.can_undo);
    }

    #[test]
    fn only_an_accepted_followup_discards_the_undo() {
        let mut state = available();
        state.can_undo = true;
        state.begin(ask("Follow up")).unwrap();
        state.finish(1, false);
        assert!(state.can_undo);
        state.begin(ask("Follow up")).unwrap();
        state.finish(2, true);
        assert!(!state.can_undo);
    }

    #[test]
    fn question_and_quotation_limits_use_utf16_without_cutting_the_draft() {
        let mut state = available();
        let max = "💬".repeat(MAX_TEXT_UNITS / 2);
        assert!(matches!(state.begin(ask(" ")), Err(Blocked::Empty)));
        assert!(matches!(
            state.begin(ask(&format!("{max}x"))),
            Err(Blocked::TooLong)
        ));
        let long_quote = Command::Ask {
            question: "a".into(),
            quote: Some(format!("{max}x")),
            agent: None,
        };
        assert!(matches!(state.begin(long_quote), Err(Blocked::TooLong)));
        assert!(!state.pending());
        let sent = state.begin(ask(&max)).unwrap();
        assert!(matches!(sent, Request::SideAsk { question, .. } if question == max));
    }

    #[test]
    fn an_old_queue_action_cannot_remove_a_different_question() {
        let mut state = available();
        state.chat.queue.push(Queued {
            id: "keep".into(),
            question: "Who?".into(),
            quote: None,
            agent_id: None,
        });
        assert!(matches!(
            state.begin(Command::Unqueue {
                entry: "gone".into()
            }),
            Err(Blocked::Changed)
        ));
        state.chat.queue.clear();
        assert!(matches!(state.begin(Command::Stop), Err(Blocked::Changed)));
        state.chat.entries.push(response(Status::Answering));
        state.begin(Command::Stop).unwrap();
        state.disconnected();
        assert!(!state.pending());
        assert_eq!(state.chat.entries[0].status, Status::Failed);
        assert_eq!(state.chat.entries[0].answer, "answer");
        assert!(matches!(
            state.begin(ask("not available")),
            Err(Blocked::Unavailable)
        ));
    }

    #[test]
    fn pending_draft_only_reports_unacknowledged_side_questions() {
        let mut state = available();
        assert!(!state.has_pending_draft());

        state.chat.entries.push(response(Status::Answering));
        state.begin(Command::Stop).unwrap();
        assert!(!state.has_pending_draft());
        state.finish(1, true);

        state.begin(Command::Clear { undo: false }).unwrap();
        assert!(!state.has_pending_draft());
        state.finish(2, true);

        state.begin(ask("follow up")).unwrap();
        assert!(state.has_pending_draft());
        state.finish(3, true);
        assert!(!state.has_pending_draft());

        state.begin(ask("interrupted")).unwrap();
        assert!(state.has_pending_draft());
        state.detached();
        assert!(!state.has_pending_draft());
    }

    #[test]
    fn borrowed_agent_ask_works_on_route_none_and_rejects_invalid_agent() {
        let mut state = State::default();
        assert!(matches!(
            state.begin(Command::Ask {
                question: "Explain".into(),
                quote: None,
                agent: Some("fake-agent".into()),
            }),
            Err(Blocked::Unavailable)
        ));
        assert!(matches!(
            state.begin(Command::Ask {
                question: "Explain".into(),
                quote: None,
                agent: Some("claude\n".into()),
            }),
            Err(Blocked::Unavailable)
        ));
        let sent = state
            .begin(Command::Ask {
                question: "Explain".into(),
                quote: None,
                agent: Some("claude-code".into()),
            })
            .unwrap();
        assert!(matches!(
            sent,
            Request::SideAsk {
                token: 1,
                agent: Some(ref agent),
                ..
            } if agent == "claude-code"
        ));
        state.finish(1, true);
        state.chat.answer_agent = Some("claude-code".into());
        state.chat.can_steer = true;
        state.disconnected();
        assert_eq!(state.chat.answer_agent, None);
        assert!(!state.chat.can_steer);
    }

    #[test]
    fn detached_and_disconnected_record_interrupted_unqueue_without_accepting_stale_ack() {
        let mut state = available();
        state.chat.queue.push(Queued {
            id: "q-detach".into(),
            question: "Edit before switch".into(),
            quote: None,
            agent_id: None,
        });
        state
            .begin(Command::Unqueue {
                entry: "q-detach".into(),
            })
            .unwrap();
        assert_eq!(state.pending_unqueue_id(), Some("q-detach"));
        state.detached();
        assert!(!state.pending());
        assert_eq!(state.pending_unqueue_id(), None);
        assert_eq!(state.finish(1, true), None);
        assert_eq!(
            state.take_interrupted_unqueue(),
            Some(("q-detach".into(), Interrupted::Detached))
        );
        assert_eq!(state.take_interrupted_unqueue(), None);

        state.chat.route = Route::Fork;
        state.chat.queue.push(Queued {
            id: "q-disc".into(),
            question: "Edit before disconnect".into(),
            quote: Some("quoted".into()),
            agent_id: None,
        });
        state
            .begin(Command::Unqueue {
                entry: "q-disc".into(),
            })
            .unwrap();
        state.disconnected();
        assert!(!state.pending());
        assert_eq!(
            state.take_interrupted_unqueue(),
            Some(("q-disc".into(), Interrupted::Disconnected))
        );

        // Non-unqueue commands do not fabricate an interrupted unqueue.
        state.chat.route = Route::Fork;
        state.begin(ask("Plain ask")).unwrap();
        state.detached();
        assert_eq!(state.take_interrupted_unqueue(), None);
    }

    #[test]
    fn composer_btw_origin_binds_token_blocks_duplicates_and_ignores_late_acks() {
        let mut state = available();
        let origin = AskOrigin::ComposerBtw {
            raw_draft: "/btw why did it fail?".into(),
            session_key: Some("sess-1".into()),
        };
        let req = state
            .begin_with_origin(ask("why did it fail?"), origin.clone())
            .unwrap();
        assert!(matches!(req, Request::SideAsk { token: 1, .. }));
        assert!(state.has_pending_draft());

        // Duplicate /btw or normal side ask while in flight is blocked.
        assert!(matches!(
            state.begin_with_origin(ask("why did it fail?"), origin.clone()),
            Err(Blocked::InFlight)
        ));
        assert!(matches!(
            state.begin(ask("same text")),
            Err(Blocked::InFlight)
        ));

        // Wrong token cannot settle the pending /btw.
        assert_eq!(state.finish_with_origin(99, true), None);
        assert!(state.pending());

        // Async failure settles with ComposerBtw origin (distinct from SidePane).
        assert_eq!(
            state.finish_with_origin(1, false),
            Some((ask("why did it fail?"), origin.clone()))
        );
        assert!(!state.pending());
        // Late duplicate ack is ignored.
        assert_eq!(state.finish_with_origin(1, true), None);

        // Detach or disconnect clears pending so a late ack cannot clear drafts.
        state
            .begin_with_origin(ask("retry"), origin.clone())
            .unwrap();
        state.disconnected();
        assert!(!state.pending());
        assert_eq!(state.finish_with_origin(2, true), None);

        state.chat.route = Route::Fork;
        state.begin_with_origin(ask("retry 2"), origin).unwrap();
        state.detached();
        assert!(!state.pending());
        assert_eq!(state.finish_with_origin(3, true), None);
    }
}
