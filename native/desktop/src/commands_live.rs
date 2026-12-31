//! Live slash command catalog for GPUI `--live` mode.
//! Loads Kettu commands (`commands.list`) and prepared or active session commands
//! through the `commands` desktop service, validates row + session + token
//! ownership on every response, and provides upstream-aligned filtering and
//! draft-only insertion helpers.

use std::collections::HashMap;

use gpui::{Context, SharedString, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, composer::ComposerMenu, session_controls::PreparedPhase, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Command,
    Skill,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandSource {
    Kettu,
    User,
    Agent(Option<SharedString>),
}

impl CommandSource {
    pub(crate) fn label(&self, t: Theme) -> SharedString {
        match self {
            Self::Kettu => t.tr("Oinas", "Oinas").into(),
            Self::User => t.tr("Yours", "我的").into(),
            Self::Agent(Some(name)) if !name.is_empty() => name.clone(),
            Self::Agent(_) => t.tr("Agent", "智能体").into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveCommand {
    pub(crate) name: SharedString,
    pub(crate) command: SharedString,
    pub(crate) description: SharedString,
    pub(crate) input_hint: Option<SharedString>,
    pub(crate) kind: CommandKind,
    pub(crate) source: CommandSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AgentState {
    #[default]
    Draft,
    Loaded,
    Archived,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowKey {
    pub(crate) session_key: Option<String>,
    pub(crate) agent_id: String,
    pub(crate) archived: bool,
    // The host rotates this handle when the prepared command list changes.
    pub(crate) commands_handle: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RowState {
    pub(crate) key: RowKey,
    pub(crate) loading: bool,
    pub(crate) in_flight: Option<u32>,
    pub(crate) loaded: bool,
    pub(crate) dirty: bool,
    pub(crate) error: Option<String>,
    pub(crate) agent_state: AgentState,
    pub(crate) commands: Vec<LiveCommand>,
}

#[derive(Default)]
pub(crate) struct State {
    rows: HashMap<usize, RowState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiveOutcome {
    Ignored,
    Updated,
    RefreshRow,
}

impl State {
    pub(crate) fn invalidate(&mut self, id: usize) {
        if let Some(row) = self.rows.get_mut(&id) {
            row.dirty = true;
        }
    }

    pub(crate) fn row_for(&self, id: usize, key: &RowKey) -> Option<&RowState> {
        self.rows.get(&id).filter(|row| row.key == *key)
    }

    pub(crate) fn needs_load(&self, id: usize, key: &RowKey, retry: bool) -> bool {
        let Some(row) = self.rows.get(&id) else {
            return true;
        };
        if row.key != *key {
            return true;
        }
        if row.loading {
            return false;
        }
        if retry {
            return row.error.is_some()
                || row.agent_state == AgentState::Failed
                || !row.loaded
                || row.dirty;
        }
        !row.loaded && row.error.is_none() || row.dirty
    }

    pub(crate) fn begin_load(&mut self, id: usize, key: RowKey, token: u32) {
        let entry = self.rows.entry(id).or_default();
        if entry.key != key {
            *entry = RowState {
                key,
                loading: true,
                in_flight: Some(token),
                ..RowState::default()
            };
        } else {
            entry.loading = true;
            entry.in_flight = Some(token);
            entry.error = None;
            entry.dirty = false;
        }
    }

    pub(crate) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        current_key: &RowKey,
        active_slash_open: bool,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if token == 0 {
            let Ok(value) = result else {
                return ReceiveOutcome::Ignored;
            };
            let Ok(event) = serde_json::from_value::<WireEvent>(value) else {
                return ReceiveOutcome::Ignored;
            };
            if event.event != "changed" {
                return ReceiveOutcome::Ignored;
            }
            if event.scope.as_deref() == Some("all") {
                for row in self.rows.values_mut() {
                    row.dirty = true;
                }
            } else {
                self.invalidate(id);
            }
            return if active_slash_open {
                ReceiveOutcome::RefreshRow
            } else {
                ReceiveOutcome::Ignored
            };
        }

        let Some(row) = self.rows.get_mut(&id) else {
            return ReceiveOutcome::Ignored;
        };
        if row.in_flight != Some(token) || row.key != *current_key {
            return ReceiveOutcome::Ignored;
        }
        row.in_flight = None;
        row.loading = false;

        let parsed = result.and_then(|value| {
            if current_key.commands_handle.is_some()
                && (value["sessionBound"] != false
                    || value["agentId"] != current_key.agent_id
                    || !matches!(value["agentState"].as_str(), Some("loaded" | "failed")))
            {
                return Err("conflict".into());
            }
            parse_list_response(value).map_err(str::to_owned)
        });
        match parsed {
            Ok(parsed) => {
                row.commands = parsed.commands;
                row.agent_state = parsed.agent_state;
                row.loaded = true;
                row.error = None;
            }
            Err(code) => {
                row.commands.clear();
                row.loaded = false;
                row.error = Some(code);
            }
        }
        ReceiveOutcome::Updated
    }
}

#[derive(Deserialize)]
struct WireEvent {
    event: String,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCommand {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    input_hint: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    source_kind: String,
    #[serde(default)]
    source_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireListResponse {
    action: String,
    agent_state: String,
    commands: Vec<WireCommand>,
}

struct ParsedList {
    agent_state: AgentState,
    commands: Vec<LiveCommand>,
}

fn parse_list_response(value: Value) -> Result<ParsedList, &'static str> {
    let raw: WireListResponse = serde_json::from_value(value).map_err(|_| "request_failed")?;
    if raw.action != "list" {
        return Err("request_failed");
    }
    let agent_state = match raw.agent_state.as_str() {
        "loaded" => AgentState::Loaded,
        "draft" => AgentState::Draft,
        "archived" => AgentState::Archived,
        "failed" => AgentState::Failed,
        _ => return Err("request_failed"),
    };
    let mut commands = Vec::with_capacity(raw.commands.len());
    for item in raw.commands {
        let name = item.name.trim();
        if name.is_empty() || name.contains('/') {
            return Err("request_failed");
        }
        let kind = match item.kind.as_deref() {
            Some("skill") => CommandKind::Skill,
            Some("command") | None => CommandKind::Command,
            Some(_) => return Err("request_failed"),
        };
        let label = item
            .source_label
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(SharedString::from);
        let source = match item.source_kind.as_str() {
            "kettu" => CommandSource::Kettu,
            "user" => CommandSource::User,
            "agent" => CommandSource::Agent(label),
            _ => return Err("request_failed"),
        };
        let input_hint = item
            .input_hint
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(SharedString::from);
        commands.push(LiveCommand {
            command: SharedString::from(format!("/{name}")),
            name: SharedString::from(name.to_owned()),
            description: SharedString::from(item.description.trim().to_owned()),
            input_hint,
            kind,
            source,
        });
    }
    Ok(ParsedList {
        agent_state,
        commands,
    })
}

fn is_swarm_priority(name: &str) -> u8 {
    if name.eq_ignore_ascii_case("swarm board") {
        0
    } else if name.eq_ignore_ascii_case("swarm") {
        1
    } else {
        2
    }
}

/// Filters and orders live commands like upstream `orderSlashMatches`:
/// prefix matches first (with multi-agent swarm commands prioritized),
/// then substring matches, preserving original order within each group.
pub(crate) fn filter_commands(commands: &[LiveCommand], query: &str) -> Vec<LiveCommand> {
    let needle = query.to_lowercase();
    let mut starts_priority: Vec<LiveCommand> = Vec::new();
    let mut starts_rest: Vec<LiveCommand> = Vec::new();
    let mut contains: Vec<LiveCommand> = Vec::new();

    for cmd in commands {
        let lower = cmd.name.to_lowercase();
        if lower.starts_with(&needle) {
            if is_swarm_priority(&lower) < 2 {
                starts_priority.push(cmd.clone());
            } else {
                starts_rest.push(cmd.clone());
            }
        } else if lower.contains(&needle) {
            contains.push(cmd.clone());
        }
    }

    starts_priority.sort_by_key(|cmd| is_swarm_priority(&cmd.name));
    starts_priority.extend(starts_rest);
    starts_priority.extend(contains);
    starts_priority
}

/// Finds the active `/query` token at the end of committed text.
/// `/` starts a command only at index 0, after whitespace, or after a non-ASCII char
/// (matching upstream `startsSlashWord`), so paths like `src/main.rs` and URLs stay plain text.
pub(crate) fn active_slash_token(text: &str) -> Option<(usize, &str)> {
    let (slash, _) = text.rmatch_indices('/').next()?;
    let tail = &text[slash + 1..];
    if tail.contains(char::is_whitespace) {
        return None;
    }
    if slash > 0 {
        let prev = text[..slash].chars().next_back()?;
        if prev.is_ascii() && !prev.is_whitespace() {
            return None;
        }
    }
    Some((slash, tail))
}

fn leading_exclusive_len(text: &str, exclusive_names: &[&str]) -> usize {
    let Some(after_slash) = text.strip_prefix('/') else {
        return 0;
    };
    let mut best = 0usize;
    for name in exclusive_names {
        if let Some(rest) = after_slash.strip_prefix(name)
            && (rest.is_empty() || rest.starts_with([' ', '\n']))
        {
            best = best.max(1 + name.len());
        }
    }
    best
}

/// Applies a chosen live slash command to the draft text without sending or clearing attachments.
/// - Skills insert inline at the active `/` token, leaving earlier text and commands intact.
/// - Exclusive commands move to position 0, replacing only a prior leading exclusive command
///   while preserving all remaining text/arguments.
pub(crate) fn apply_slash_draft(
    text: &str,
    chosen: &LiveCommand,
    all_commands: &[LiveCommand],
) -> Option<String> {
    let (slash_start, _) = active_slash_token(text)?;
    let before = &text[..slash_start];

    if chosen.kind == CommandKind::Skill {
        return Some(format!("{before}/{} ", chosen.name));
    }

    let head = format!("/{} ", chosen.name);
    if slash_start == 0 {
        return Some(head);
    }

    let exclusive_names: Vec<&str> = all_commands
        .iter()
        .filter(|cmd| cmd.kind == CommandKind::Command)
        .map(|cmd| cmd.name.as_ref())
        .collect();
    let led = leading_exclusive_len(before, &exclusive_names);
    let mut rest = if led > 0 {
        let drop = if before.as_bytes().get(led) == Some(&b' ') {
            led + 1
        } else {
            led
        };
        &before[drop..]
    } else {
        before
    };
    rest = rest.trim_start();
    if rest.is_empty() {
        Some(head)
    } else if rest.ends_with(char::is_whitespace) {
        Some(format!("{head}{rest}"))
    } else {
        Some(format!("{head}{rest} "))
    }
}

impl Workbench {
    pub(crate) fn live_commands_row_key(&self, id: usize) -> Option<RowKey> {
        let session = self.sessions.get(id)?;
        Some(RowKey {
            session_key: session.live.session_key().map(str::to_owned),
            agent_id: session.live.agent_id.clone(),
            archived: session.archived,
            commands_handle: self
                .draft_preparation(id)
                .and_then(|phase| phase.ready())
                .map(|prep| prep.commands_handle.clone()),
        })
    }

    pub(crate) fn request_live_commands(&mut self, id: usize, retry: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(mut key) = self.live_commands_row_key(id) else {
            return;
        };
        if self.sessions[id].is_draft() {
            let phase = self.draft_preparation(id);
            let retry_agent = retry
                && (matches!(phase, Some(PreparedPhase::Failed { .. }))
                    || self
                        .live_commands
                        .row_for(id, &key)
                        .is_some_and(|row| row.agent_state == AgentState::Failed));
            if phase.is_none() || retry_agent {
                self.prepare_for_draft_row(id, retry_agent, cx);
                key.commands_handle = None;
            }
        }
        if !self.live_commands.needs_load(id, &key, retry) {
            return;
        }
        let mut data = json!({ "action": "list" });
        if let Some(handle) = &key.commands_handle {
            data["commandsHandle"] = json!(handle);
        }
        let Some(token) = self.send_service("commands", id, data, cx) else {
            return;
        };
        self.live_commands.begin_load(id, key, token);
        cx.notify();
    }

    pub(crate) fn receive_commands(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current_key) = self.live_commands_row_key(id) else {
            return;
        };
        let active_slash_open =
            id == self.active && self.composer.open_menu == Some(ComposerMenu::Slash);
        match self
            .live_commands
            .apply_response(id, token, &current_key, active_slash_open, result)
        {
            ReceiveOutcome::Ignored => {}
            ReceiveOutcome::Updated => {
                if active_slash_open {
                    self.composer.reset_inline_highlight();
                }
                cx.notify();
            }
            ReceiveOutcome::RefreshRow => {
                self.request_live_commands(id, false, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_command(name: &str, kind: CommandKind, source: CommandSource) -> LiveCommand {
        LiveCommand {
            command: SharedString::from(format!("/{name}")),
            name: SharedString::from(name.to_owned()),
            description: SharedString::from(format!("Desc for {name}")),
            input_hint: None,
            kind,
            source,
        }
    }

    #[test]
    fn parses_wire_list_and_rejects_malformed_payloads() {
        let ok = parse_list_response(json!({
            "action": "list",
            "sessionBound": true,
            "agentId": "claude-code",
            "agentName": "Claude Code",
            "agentState": "loaded",
            "commands": [
                {
                    "name": "user:review",
                    "description": "Custom review",
                    "inputHint": "[files]",
                    "kind": "command",
                    "sourceKind": "user"
                },
                {
                    "name": "security-audit",
                    "description": "Audit code",
                    "kind": "skill",
                    "sourceKind": "agent",
                    "sourceLabel": "Claude Code"
                },
                {
                    "name": "github:review-pr",
                    "description": "Review pull request via MCP",
                    "kind": "skill",
                    "sourceKind": "agent",
                    "sourceLabel": "Claude Code"
                }
            ]
        }))
        .unwrap();
        assert_eq!(ok.agent_state, AgentState::Loaded);
        assert_eq!(ok.commands.len(), 3);
        assert_eq!(ok.commands[0].command, "/user:review");
        assert_eq!(ok.commands[0].input_hint.as_deref(), Some("[files]"));
        assert_eq!(ok.commands[1].kind, CommandKind::Skill);
        assert_eq!(ok.commands[2].command, "/github:review-pr");
        assert_eq!(ok.commands[2].kind, CommandKind::Skill);

        assert!(parse_list_response(json!({ "action": "other" })).is_err());
        assert!(
            parse_list_response(json!({
                "action": "list",
                "agentState": "loaded",
                "commands": [{ "name": "bad/slash", "sourceKind": "user" }]
            }))
            .is_err()
        );
        // Legacy external plugin command source must be rejected.
        assert!(
            parse_list_response(json!({
                "action": "list",
                "agentState": "loaded",
                "commands": [{
                    "name": "sec:audit",
                    "description": "Legacy plugin command",
                    "sourceKind": "plugin",
                    "sourceLabel": "Sec"
                }]
            }))
            .is_err()
        );
    }

    #[test]
    fn filters_prefix_first_then_substring_and_prioritizes_swarm() {
        let list = vec![
            sample_command(
                "mcp:audit",
                CommandKind::Skill,
                CommandSource::Agent(Some("Claude Code".into())),
            ),
            sample_command("audit", CommandKind::Command, CommandSource::User),
            sample_command("swarm", CommandKind::Command, CommandSource::Agent(None)),
            sample_command("swarm board", CommandKind::Command, CommandSource::Kettu),
            sample_command("compact", CommandKind::Command, CommandSource::Agent(None)),
        ];
        let audit = filter_commands(&list, "AUD");
        assert_eq!(
            audit.iter().map(|c| c.name.as_ref()).collect::<Vec<_>>(),
            vec!["audit", "mcp:audit"]
        );

        let all = filter_commands(&list, "");
        assert_eq!(
            all.iter().map(|c| c.name.as_ref()).collect::<Vec<_>>(),
            vec!["swarm board", "swarm", "mcp:audit", "audit", "compact"]
        );
    }

    #[test]
    fn active_slash_token_matches_word_boundaries_and_ignores_paths() {
        assert_eq!(active_slash_token("/rev"), Some((0, "rev")));
        assert_eq!(active_slash_token("  /rev"), Some((2, "rev")));
        assert_eq!(active_slash_token("fix auth /rev"), Some((9, "rev")));
        assert_eq!(active_slash_token("检查/sec"), Some(("检查".len(), "sec")));
        assert_eq!(active_slash_token("/review now"), None);
        assert_eq!(active_slash_token("src/main.rs"), None);
        assert_eq!(active_slash_token("https://example.com"), None);
        assert_eq!(active_slash_token("@src/main"), None);
    }

    #[test]
    fn apply_slash_draft_preserves_arguments_and_supports_stackable_skills() {
        let compact = sample_command("compact", CommandKind::Command, CommandSource::Agent(None));
        let review = sample_command("review", CommandKind::Command, CommandSource::Agent(None));
        let skill = sample_command("security", CommandKind::Skill, CommandSource::Agent(None));
        let all = vec![compact.clone(), review.clone(), skill.clone()];

        assert_eq!(
            apply_slash_draft("/comp", &compact, &all).as_deref(),
            Some("/compact ")
        );
        assert_eq!(
            apply_slash_draft("focus on auth /rev", &review, &all).as_deref(),
            Some("/review focus on auth ")
        );
        assert_eq!(
            apply_slash_draft("/compact focus on auth /rev", &review, &all).as_deref(),
            Some("/review focus on auth ")
        );
        assert_eq!(
            apply_slash_draft("/security focus /rev", &review, &all).as_deref(),
            Some("/review /security focus ")
        );
        assert_eq!(
            apply_slash_draft("/review auth /sec", &skill, &all).as_deref(),
            Some("/review auth /security ")
        );
    }

    #[test]
    fn draft_slash_rejects_another_agent_and_refreshes_changes_during_a_load() {
        let key = RowKey {
            agent_id: "codex".into(),
            commands_handle: Some("prepared-commands".into()),
            ..Default::default()
        };
        let mut state = State::default();
        let response = |agent: &str| {
            json!({
                "action":"list","sessionBound":false,"agentId":agent,"agentState":"loaded",
                "commands":[{"name":"review","sourceKind":"agent"}]
            })
        };
        state.begin_load(0, key.clone(), 1);
        state.apply_response(0, 1, &key, true, Ok(response("claude-code")));
        let row = state.row_for(0, &key).unwrap();
        assert_eq!(row.error.as_deref(), Some("conflict"));
        assert!(row.commands.is_empty());
        state.begin_load(0, key.clone(), 2);
        state.invalidate(0);
        assert!(!state.needs_load(0, &key, false));
        state.apply_response(0, 2, &key, true, Ok(response("codex")));
        assert!(state.needs_load(0, &key, false));
        state.begin_load(0, key.clone(), 3);
        state.apply_response(0, 3, &key, true, Ok(response("codex")));
        assert!(!state.needs_load(0, &key, false));
    }

    #[test]
    fn response_checks_token_row_and_session_binding_and_preserves_errors() {
        let mut state = State::default();
        let key_a = RowKey {
            session_key: Some("sess-a".into()),
            agent_id: "claude-code".into(),
            ..Default::default()
        };
        let key_b = RowKey {
            session_key: Some("sess-b".into()),
            agent_id: "codex".into(),
            ..Default::default()
        };

        assert!(state.needs_load(0, &key_a, false));
        state.begin_load(0, key_a.clone(), 11);
        assert!(!state.needs_load(0, &key_a, false));

        // Stale token or switched session key must be ignored.
        assert_eq!(
            state.apply_response(0, 99, &key_a, true, Ok(json!({}))),
            ReceiveOutcome::Ignored
        );
        assert_eq!(
            state.apply_response(0, 11, &key_b, true, Ok(json!({}))),
            ReceiveOutcome::Ignored
        );

        // Failure is surfaced and retryable, never disguised as empty loaded state.
        assert_eq!(
            state.apply_response(0, 11, &key_a, true, Err("request_failed".into())),
            ReceiveOutcome::Updated
        );
        let row = state.row_for(0, &key_a).unwrap();
        assert!(!row.loaded);
        assert_eq!(row.error.as_deref(), Some("request_failed"));
        assert!(!state.needs_load(0, &key_a, false));
        assert!(state.needs_load(0, &key_a, true));

        // Successful load populates commands, and push event marks dirty.
        state.begin_load(0, key_a.clone(), 12);
        let payload = json!({
            "action": "list",
            "agentState": "loaded",
            "commands": [{ "name": "compact", "description": "Compact", "sourceKind": "agent" }]
        });
        assert_eq!(
            state.apply_response(0, 12, &key_a, true, Ok(payload)),
            ReceiveOutcome::Updated
        );
        assert_eq!(state.row_for(0, &key_a).unwrap().commands.len(), 1);
        assert_eq!(
            state.apply_response(
                0,
                0,
                &key_a,
                true,
                Ok(json!({ "event": "changed", "scope": "session" }))
            ),
            ReceiveOutcome::RefreshRow
        );
        assert!(state.needs_load(0, &key_a, false));
    }
}
