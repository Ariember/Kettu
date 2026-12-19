//! Local live reply-command confirmation, request tracking, and session-switch isolation.
//!
//! Only local started live sessions are eligible. Remote workspaces, preview/demo mode, drafts,
//! archived sessions, and streaming assistant messages are rejected. No raw commands, secrets, or
//! terminal contents are logged.

use std::{collections::HashMap, time::Duration};

use gpui::{Context, SharedString, Window};
use serde_json::json;

use crate::{
    Pane, Workbench,
    pages::kit::agent_display_name,
    session::Message,
    thread::reply_command::{
        ReplyBlockUiState, ReplyCommandContext, extract_reply_command_from_markdown,
        reply_command_problem,
    },
    ui::Theme,
};

use super::Action;

const FOCUS_FLASH_DURATION: Duration = Duration::from_millis(2500);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BlockKey {
    pub row: usize,
    pub session: String,
    pub anchor: String,
    pub code_ix: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmDraft {
    pub key: BlockKey,
    pub msg_ix: usize,
    pub project: String,
    pub command: String,
    pub notify: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRun {
    pub key: BlockKey,
    pub msg_ix: usize,
    pub project: String,
    pub token: u32,
    pub notify: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunOutcome {
    Ran {
        terminal: String,
        notified: bool,
        requested_notify: bool,
        focused_flash: bool,
        flash_seq: u64,
    },
    Failed {
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplyReceiveEvent {
    Ran {
        key: BlockKey,
        msg_ix: usize,
        flash_seq: u64,
    },
    Failed {
        key: BlockKey,
        msg_ix: usize,
    },
}

#[derive(Default)]
pub(crate) struct State {
    pub confirm: Option<ConfirmDraft>,
    pub pending: Option<PendingRun>,
    pub outcomes: HashMap<BlockKey, RunOutcome>,
    next_flash_seq: u64,
}

impl State {
    pub(crate) fn open_confirm(
        &mut self,
        key: BlockKey,
        msg_ix: usize,
        project: String,
        command: String,
    ) -> Option<usize> {
        if self.pending.is_some() {
            return None;
        }
        let prev_msg = self.confirm.as_ref().map(|draft| draft.msg_ix);
        if matches!(self.outcomes.get(&key), Some(RunOutcome::Failed { .. })) {
            self.outcomes.remove(&key);
        }
        self.confirm = Some(ConfirmDraft {
            key,
            msg_ix,
            project,
            command,
            notify: true,
        });
        prev_msg
    }

    pub(crate) fn toggle_notify(&mut self, key: &BlockKey) -> bool {
        let Some(draft) = self.confirm.as_mut().filter(|d| &d.key == key) else {
            return false;
        };
        draft.notify = !draft.notify;
        true
    }

    pub(crate) fn cancel_confirm(&mut self, key: &BlockKey) -> Option<usize> {
        if self.confirm.as_ref().is_some_and(|d| &d.key == key) {
            self.confirm.take().map(|d| d.msg_ix)
        } else {
            None
        }
    }

    pub(crate) fn dismiss_outcome(&mut self, key: &BlockKey) -> bool {
        self.outcomes.remove(key).is_some()
    }

    pub(crate) fn on_active_session_changed(&mut self) -> Option<(usize, usize)> {
        self.confirm
            .take()
            .map(|draft| (draft.key.row, draft.msg_ix))
    }

    pub(crate) fn start_pending(
        &mut self,
        key: BlockKey,
        msg_ix: usize,
        project: String,
        token: u32,
        notify: bool,
    ) {
        self.confirm = None;
        self.outcomes.remove(&key);
        self.pending = Some(PendingRun {
            key,
            msg_ix,
            project,
            token,
            notify,
        });
    }

    pub(crate) fn fail_immediate(&mut self, key: BlockKey, code: impl Into<String>) {
        if self.confirm.as_ref().is_some_and(|d| d.key == key) {
            self.confirm = None;
        }
        self.outcomes
            .insert(key, RunOutcome::Failed { code: code.into() });
    }

    /// Resolve a pending `runReply` response. Strictly ignores responses when the active session
    /// or its binding no longer matches the request (session-switch isolation).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn receive_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        active_session: Option<&str>,
        active_project: Option<&str>,
        remote: bool,
        result: Result<(String, usize, bool), String>,
    ) -> Option<ReplyReceiveEvent> {
        let matches_pending = self
            .pending
            .as_ref()
            .is_some_and(|p| p.key.row == id && p.token == token);
        if !matches_pending {
            return None;
        }
        let pending = self.pending.take()?;
        let binding_matches = !remote
            && id == active_row
            && active_session == Some(pending.key.session.as_str())
            && active_project == Some(pending.project.as_str());
        if !binding_matches {
            // Session switched or rebound while request was in flight: ignore stale response.
            return None;
        }
        match result {
            Ok((terminal, _tab_id, notified)) => {
                self.next_flash_seq = self.next_flash_seq.wrapping_add(1);
                let flash_seq = self.next_flash_seq;
                self.outcomes.insert(
                    pending.key.clone(),
                    RunOutcome::Ran {
                        terminal,
                        notified,
                        requested_notify: pending.notify,
                        focused_flash: true,
                        flash_seq,
                    },
                );
                Some(ReplyReceiveEvent::Ran {
                    key: pending.key,
                    msg_ix: pending.msg_ix,
                    flash_seq,
                })
            }
            Err(code) => {
                self.outcomes
                    .insert(pending.key.clone(), RunOutcome::Failed { code });
                Some(ReplyReceiveEvent::Failed {
                    key: pending.key,
                    msg_ix: pending.msg_ix,
                })
            }
        }
    }

    pub(crate) fn clear_flash(&mut self, key: &BlockKey, seq: u64) -> bool {
        if let Some(RunOutcome::Ran {
            focused_flash,
            flash_seq,
            ..
        }) = self.outcomes.get_mut(key)
            && *flash_seq == seq
            && *focused_flash
        {
            *focused_flash = false;
            return true;
        }
        false
    }

    pub(crate) fn blocks_for_message<F>(
        &self,
        row: usize,
        session: &str,
        anchor: &str,
        t: Theme,
        mut has_terminal: F,
    ) -> HashMap<usize, ReplyBlockUiState>
    where
        F: FnMut(&str) -> bool,
    {
        let mut out = HashMap::new();
        for (key, outcome) in &self.outcomes {
            if key.row != row || key.session != session || key.anchor != anchor {
                continue;
            }
            let state = match outcome {
                RunOutcome::Ran {
                    terminal,
                    notified,
                    requested_notify,
                    focused_flash,
                    ..
                } => ReplyBlockUiState::Ran {
                    terminal: terminal.clone(),
                    tab_exists: has_terminal(terminal),
                    notified: *notified,
                    requested_notify: *requested_notify,
                    focused_flash: *focused_flash,
                },
                RunOutcome::Failed { code } => ReplyBlockUiState::Failed {
                    message: error_message(code, t).into(),
                },
            };
            out.insert(key.code_ix, state);
        }
        if let Some(pending) = self.pending.as_ref()
            && pending.key.row == row
            && pending.key.session == session
            && pending.key.anchor == anchor
        {
            out.insert(
                pending.key.code_ix,
                ReplyBlockUiState::Pending {
                    notify: pending.notify,
                },
            );
        }
        if let Some(confirm) = self.confirm.as_ref()
            && confirm.key.row == row
            && confirm.key.session == session
            && confirm.key.anchor == anchor
        {
            out.insert(
                confirm.key.code_ix,
                ReplyBlockUiState::Confirming {
                    command: confirm.command.clone(),
                    notify: confirm.notify,
                },
            );
        }
        out
    }
}

pub(crate) fn error_message(code: &str, t: Theme) -> &'static str {
    match code {
        "not_allowed" | "operation_restricted" => t.tr(
            "Running reply commands is not allowed in this session.",
            "当前会话不允许运行回复中的命令。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "This session is not ready to run terminal commands.",
            "当前会话未就绪，无法运行终端命令。",
        ),
        "not_found" | "stale_reply" | "invalid_anchor" | "command_mismatch" | "conflict" => t.tr(
            "This reply command could not be verified for the current message.",
            "无法校验当前消息对应的回复命令。",
        ),
        "invalid_command" | "invalid_request" => t.tr(
            "This command contains unsupported characters or exceeds the length limit.",
            "该命令包含不受支持的字符或超出长度限制。",
        ),
        "disconnected" | "unavailable" => t.tr(
            "Local terminal service is unavailable.",
            "本机终端服务不可用。",
        ),
        _ => t.tr(
            "Could not run command in the local terminal.",
            "无法在本机终端中运行此命令。",
        ),
    }
}

pub(crate) fn session_agent_label(this: &Workbench, id: usize) -> SharedString {
    let t = this.theme;
    let Some(row) = this.sessions.get(id) else {
        return t.tr("The agent", "智能体").into();
    };
    if let Some(name) = row
        .live
        .checked
        .as_deref()
        .map(|a| a.name.as_str())
        .filter(|name| !name.trim().is_empty())
    {
        return name.to_owned().into();
    }
    if let Some(name) = this.live.as_ref().and_then(|live| {
        live.agents()
            .iter()
            .find(|a| a.id == row.live.agent_id)
            .map(|a| a.name.as_str())
            .filter(|name| !name.trim().is_empty())
    }) {
        return name.to_owned().into();
    }
    let fallback = agent_display_name(row.agent);
    if fallback == "Agent" {
        t.tr("The agent", "智能体").into()
    } else {
        fallback.into()
    }
}

impl Workbench {
    fn remeasure_reply_row(&self, session_ix: usize, msg_ix: usize) {
        if let Some(session) = self.sessions.get(session_ix)
            && msg_ix < session.list.item_count()
        {
            session.list.remeasure_items(msg_ix..(msg_ix + 1));
        }
    }

    /// Build the owned reply-command render snapshot for an assistant message.
    ///
    /// Returns `None` outside local started live sessions, in remote workspaces, in preview/demo
    /// mode, for drafts/archived/non-active sessions, or while the message is still streaming.
    pub(crate) fn live_reply_command_context(
        &self,
        session_ix: usize,
        msg_ix: usize,
        width: f32,
        is_streaming_tail: bool,
    ) -> Option<ReplyCommandContext> {
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || is_streaming_tail
            || session_ix != self.active
        {
            return None;
        }
        let row = self.sessions.get(session_ix)?;
        if row.archived || row.live.is_draft() || !row.live.current() {
            return None;
        }
        let session = row.live.session_key()?;
        let _workspace = row.workspace_folder()?;
        let anchor = self.live_reply_anchor(session_ix, msg_ix)?;
        let panel = self.live_terminal.panels.get(&session_ix);
        let blocks = self.live_terminal.reply.blocks_for_message(
            session_ix,
            session,
            &anchor,
            self.theme,
            |terminal_id| {
                panel.is_some_and(|p| p.tabs.iter().any(|tab| tab.info.terminal == terminal_id))
            },
        );
        Some(ReplyCommandContext {
            row: session_ix,
            session: session.to_owned(),
            anchor,
            agent_label: session_agent_label(self, session_ix),
            narrow: width < 440.0,
            any_pending: self.live_terminal.reply.pending.is_some(),
            blocks,
        })
    }

    pub(crate) fn open_reply_command_confirm(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        code_ix: usize,
        command: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || session_ix != self.active
            || reply_command_problem(&command).is_some()
        {
            return;
        }
        let Some((project, session)) = self.sessions.get(session_ix).and_then(|row| {
            let streaming = row.running && !row.waiting && msg_ix + 1 == row.messages.len();
            if row.archived || row.live.is_draft() || !row.live.current() || streaming {
                return None;
            }
            Some((
                row.workspace_folder()?.to_owned(),
                row.live.session_key()?.to_owned(),
            ))
        }) else {
            return;
        };
        let Some(anchor) = self.live_reply_anchor(session_ix, msg_ix) else {
            return;
        };
        let key = BlockKey {
            row: session_ix,
            session,
            anchor,
            code_ix,
        };
        let prev_msg = self
            .live_terminal
            .reply
            .open_confirm(key, msg_ix, project, command);
        if let Some(prev) = prev_msg
            && prev != msg_ix
        {
            self.remeasure_reply_row(session_ix, prev);
        }
        self.remeasure_reply_row(session_ix, msg_ix);
        cx.notify();
    }

    pub(crate) fn toggle_reply_command_notify(&mut self, key: BlockKey, cx: &mut Context<Self>) {
        if key.row != self.active {
            return;
        }
        if self.live_terminal.reply.toggle_notify(&key) {
            cx.notify();
        }
    }

    pub(crate) fn cancel_reply_command_confirm(&mut self, key: BlockKey, cx: &mut Context<Self>) {
        if let Some(msg_ix) = self.live_terminal.reply.cancel_confirm(&key) {
            self.remeasure_reply_row(key.row, msg_ix);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_reply_command_outcome(&mut self, key: BlockKey, cx: &mut Context<Self>) {
        if self.live_terminal.reply.dismiss_outcome(&key) {
            cx.notify();
        }
    }

    /// Re-verify the active local session, anchor, non-streaming state, and exact command block
    /// before sending `{action: "runReply", confirmed: true}` to the host terminal service.
    pub(crate) fn confirm_reply_command(
        &mut self,
        key: BlockKey,
        msg_ix: usize,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || key.row != self.active
            || self.live_terminal.reply.pending.is_some()
        {
            return;
        }
        let Some(draft) = self
            .live_terminal
            .reply
            .confirm
            .as_ref()
            .filter(|d| d.key == key && d.msg_ix == msg_ix)
            .cloned()
        else {
            return;
        };

        let verified = self.sessions.get(key.row).is_some_and(|row| {
            let streaming = row.running && !row.waiting && msg_ix + 1 == row.messages.len();
            if row.archived
                || row.live.is_draft()
                || !row.live.current()
                || streaming
                || row.live.session_key() != Some(key.session.as_str())
                || row.workspace_folder() != Some(draft.project.as_str())
            {
                return false;
            }
            let Some(Message::Assistant(raw_md)) = row.messages.get(msg_ix) else {
                return false;
            };
            extract_reply_command_from_markdown(raw_md, key.code_ix, cfg!(target_os = "windows"))
                .as_deref()
                == Some(draft.command.as_str())
        }) && self.live_reply_anchor(key.row, msg_ix).as_deref()
            == Some(key.anchor.as_str())
            && reply_command_problem(&draft.command).is_none();

        if !verified {
            self.live_terminal
                .reply
                .fail_immediate(key.clone(), "stale_reply");
            self.remeasure_reply_row(key.row, msg_ix);
            cx.notify();
            return;
        }

        // Ensure a local panel binding exists before sending runReply.
        self.load_terminals(cx);
        let token = self.terminal_request_token(
            Action::RunReply,
            None,
            json!({
                "anchor": draft.key.anchor,
                "command": draft.command,
                "notify": draft.notify,
                "confirmed": true,
            }),
            cx,
        );
        if let Some(token) = token {
            self.live_terminal.reply.start_pending(
                draft.key,
                msg_ix,
                draft.project,
                token,
                draft.notify,
            );
        } else {
            self.live_terminal
                .reply
                .fail_immediate(draft.key, "unavailable");
        }
        self.remeasure_reply_row(key.row, msg_ix);
        cx.notify();
    }

    pub(crate) fn focus_reply_command_terminal(
        &mut self,
        terminal: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let id = self.active;
        if let Some(panel) = self.live_terminal.panels.get_mut(&id)
            && let Some(tab_id) = panel
                .tabs
                .iter()
                .find(|tab| tab.info.terminal == terminal)
                .map(|tab| tab.id)
        {
            panel.select(tab_id, false);
        }
        self.show_pane(Some(Pane::Terminal), cx);
        self.focus_terminal_pane(window, cx);
        cx.notify();
    }

    pub(super) fn handle_reply_receive_event(
        &mut self,
        event: ReplyReceiveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ReplyReceiveEvent::Ran {
                key,
                msg_ix,
                flash_seq,
                ..
            } => {
                self.show_pane(Some(Pane::Terminal), cx);
                self.focus_terminal_pane(window, cx);
                self.remeasure_reply_row(key.row, msg_ix);
                let flash_key = key;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FOCUS_FLASH_DURATION).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.live_terminal.reply.clear_flash(&flash_key, flash_seq) {
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            ReplyReceiveEvent::Failed { key, msg_ix } => {
                self.remeasure_reply_row(key.row, msg_ix);
                cx.notify();
            }
        }
    }

    /// Dismiss any open reply confirmation drawer and transient held-input prompts when switching
    /// active sessions or leaving chat.
    pub(crate) fn on_active_session_changed(&mut self) {
        if let Some((row, msg_ix)) = self.live_terminal.reply.on_active_session_changed() {
            self.remeasure_reply_row(row, msg_ix);
        }
        for panel in self.live_terminal.panels.values_mut() {
            panel.held_input_notice = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(row: usize, session: &str, anchor: &str, code_ix: usize) -> BlockKey {
        BlockKey {
            row,
            session: session.into(),
            anchor: anchor.into(),
            code_ix,
        }
    }

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: true,
            reduce_transparency: false,
        }
    }

    #[test]
    fn confirm_defaults_to_notify_true_and_allows_toggling_off() {
        let mut state = State::default();
        let k = key(0, "s1", "a1", 0);
        state.open_confirm(k.clone(), 2, "/repo".into(), "npm test".into());
        let draft = state.confirm.as_ref().unwrap();
        assert!(draft.notify);
        assert_eq!(draft.command, "npm test");

        assert!(state.toggle_notify(&k));
        assert!(!state.confirm.as_ref().unwrap().notify);

        assert!(state.cancel_confirm(&k).is_some());
        assert!(state.confirm.is_none());
    }

    #[test]
    fn switching_sessions_or_rebinding_ignores_stale_run_reply_response() {
        let mut state = State::default();
        let k = key(0, "sess-a", "anchor-1", 0);
        state.start_pending(k.clone(), 3, "/repo".into(), 11, true);

        // User switched active session from row 0 to row 1 before response arrived.
        let stale = state.receive_response(
            0,
            11,
            1,
            Some("sess-b"),
            Some("/repo"),
            false,
            Ok(("term-1".into(), 1, true)),
        );
        assert!(stale.is_none());
        assert!(state.pending.is_none());
        assert!(state.outcomes.is_empty());

        // Same row but rebound to a different session or remote workspace is also ignored.
        state.start_pending(k.clone(), 3, "/repo".into(), 12, true);
        let rebound = state.receive_response(
            0,
            12,
            0,
            Some("sess-other"),
            Some("/repo"),
            false,
            Ok(("term-2".into(), 2, true)),
        );
        assert!(rebound.is_none());
        assert!(state.outcomes.is_empty());

        state.start_pending(k, 3, "/repo".into(), 13, true);
        let remote = state.receive_response(
            0,
            13,
            0,
            Some("sess-a"),
            Some("/repo"),
            true,
            Ok(("term-3".into(), 3, true)),
        );
        assert!(remote.is_none());
        assert!(state.outcomes.is_empty());
    }

    #[test]
    fn active_run_reply_records_focus_flash_notified_warning_and_failure_states() {
        let mut state = State::default();
        let k = key(0, "sess-a", "anchor-1", 1);
        state.start_pending(k.clone(), 4, "/repo".into(), 21, true);

        let event = state
            .receive_response(
                0,
                21,
                0,
                Some("sess-a"),
                Some("/repo"),
                false,
                Ok(("term-9".into(), 7, false)),
            )
            .expect("matching active session should record run outcome");
        let ReplyReceiveEvent::Ran { flash_seq, .. } = event else {
            panic!("expected Ran event");
        };

        let blocks = state.blocks_for_message(0, "sess-a", "anchor-1", test_theme(false), |id| {
            id == "term-9"
        });
        assert_eq!(
            blocks.get(&1),
            Some(&ReplyBlockUiState::Ran {
                terminal: "term-9".into(),
                tab_exists: true,
                notified: false,
                requested_notify: true,
                focused_flash: true,
            })
        );

        assert!(state.clear_flash(&k, flash_seq));
        assert!(!state.clear_flash(&k, flash_seq));

        // Failure is visible with localized safe message (never leaking raw error details).
        state.start_pending(k.clone(), 4, "/repo".into(), 22, false);
        let failed = state.receive_response(
            0,
            22,
            0,
            Some("sess-a"),
            Some("/repo"),
            false,
            Err("not_allowed".into()),
        );
        assert!(matches!(failed, Some(ReplyReceiveEvent::Failed { .. })));
        let zh_blocks =
            state.blocks_for_message(0, "sess-a", "anchor-1", test_theme(true), |_| false);
        assert_eq!(
            zh_blocks.get(&1),
            Some(&ReplyBlockUiState::Failed {
                message: "当前会话不允许运行回复中的命令。".into(),
            })
        );
    }

    #[test]
    fn leaving_or_switching_sessions_clears_open_confirmation_so_it_does_not_reappear() {
        let mut state = State::default();
        let k = key(0, "sess-a", "anchor-1", 0);
        state.open_confirm(k.clone(), 2, "/repo".into(), "pnpm test".into());

        let before =
            state.blocks_for_message(0, "sess-a", "anchor-1", test_theme(false), |_| false);
        assert!(matches!(
            before.get(&0),
            Some(ReplyBlockUiState::Confirming { notify: true, .. })
        ));

        assert_eq!(state.on_active_session_changed(), Some((0, 2)));
        assert!(state.confirm.is_none());
        let after = state.blocks_for_message(0, "sess-a", "anchor-1", test_theme(false), |_| false);
        assert!(after.is_empty());
        assert_eq!(state.on_active_session_changed(), None);
    }
}
