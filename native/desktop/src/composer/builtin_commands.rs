//! Upstream-aligned local builtin slash commands (`/btw` and `/swarm board`).
//! Builtins are injected only when the active live session supports them,
//! shadow same-name agent commands while qualifying same-name user/plugin
//! commands, and are intercepted locally on submit so they never leak to the
//! main model.

use gpui::{Context, SharedString, Window};

use crate::{
    Pane, Workbench,
    commands_live::{CommandKind, CommandSource, LiveCommand},
    ui::Theme,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BuiltinCaps {
    pub(crate) side_available: bool,
    pub(crate) has_swarm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalCommand<'a> {
    SwarmBoard,
    Btw(&'a str),
}

/// Exact upstream `SWARM_BOARD_CMD_RE = /^\s*\/swarm\s+board\s*$/i`.
pub(crate) fn parse_swarm_board(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return false;
    };
    let mut parts = rest.split_whitespace();
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && first.eq_ignore_ascii_case("swarm")
        && second.eq_ignore_ascii_case("board")
}

/// Exact upstream `sideQuestionOf`: `/^\/btw(?:\s+([\s\S]*))?$/` on trimmed input.
/// Case-sensitive (`/btw`), returns `Some("")` for bare `/btw` and `None` for
/// unrelated commands like `/btwx` or qualified `/user:btw`.
pub(crate) fn parse_btw(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("/btw")?;
    if rest.is_empty() {
        return Some("");
    }
    let first = rest.chars().next()?;
    if !first.is_whitespace() {
        return None;
    }
    Some(rest.trim())
}

pub(crate) fn parse_local_command(text: &str) -> Option<LocalCommand<'_>> {
    if parse_swarm_board(text) {
        return Some(LocalCommand::SwarmBoard);
    }
    parse_btw(text).map(LocalCommand::Btw)
}

pub(crate) fn builtin_commands(caps: BuiltinCaps, t: Theme) -> Vec<LiveCommand> {
    let mut list = Vec::new();
    if caps.has_swarm {
        list.push(LiveCommand {
            name: SharedString::from("swarm board"),
            command: SharedString::from("/swarm board"),
            description: SharedString::from(
                t.tr("Open the Swarm board panel", "打开右侧 Swarm 面板"),
            ),
            input_hint: None,
            kind: CommandKind::Command,
            source: CommandSource::Kettu,
        });
    }
    if caps.side_available {
        list.push(LiveCommand {
            name: SharedString::from("btw"),
            command: SharedString::from("/btw"),
            description: SharedString::from(t.tr(
                "Ask a quick side question without interrupting the main thread",
                "在侧聊中发起临时提问，不打断主对话",
            )),
            input_hint: Some(SharedString::from(t.tr("[question]", "[问题]"))),
            kind: CommandKind::Command,
            source: CommandSource::Kettu,
        });
    }
    list
}

fn plugin_qualifier(label: &str) -> String {
    let slug: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "plugin".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Merges local builtins ahead of loaded Kettu/agent commands using upstream
/// `slash-list.ts` precedence:
/// - Builtin commands take the name over agent commands of the same name.
/// - Same-name Kettu user/plugin file commands stay listed under a qualified name
///   (`user:<name>` or `<plugin>:<name>`).
pub(crate) fn merge_with_builtins(
    commands: &[LiveCommand],
    caps: BuiltinCaps,
    t: Theme,
) -> Vec<LiveCommand> {
    let builtins = builtin_commands(caps, t);
    if builtins.is_empty() {
        return commands.to_vec();
    }

    let builtin_names: Vec<String> = builtins.iter().map(|b| b.name.to_string()).collect();

    let mut out = Vec::with_capacity(builtins.len() + commands.len());
    out.extend(builtins);
    for cmd in commands {
        if !builtin_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&cmd.name))
        {
            out.push(cmd.clone());
            continue;
        }
        match &cmd.source {
            CommandSource::Agent(_) | CommandSource::Kettu => {
                // Builtin takes precedence over agent/app command of the same name.
            }
            CommandSource::User => {
                let qualified = if cmd.name.contains(':') {
                    cmd.name.to_string()
                } else {
                    format!("user:{}", cmd.name)
                };
                out.push(LiveCommand {
                    command: SharedString::from(format!("/{qualified}")),
                    name: SharedString::from(qualified),
                    ..cmd.clone()
                });
            }
            CommandSource::Plugin(label) => {
                let qualified = if cmd.name.contains(':') {
                    cmd.name.to_string()
                } else {
                    format!("{}:{}", plugin_qualifier(label), cmd.name)
                };
                out.push(LiveCommand {
                    command: SharedString::from(format!("/{qualified}")),
                    name: SharedString::from(qualified),
                    ..cmd.clone()
                });
            }
        }
    }
    out
}

pub(crate) fn can_clear_btw_draft(
    composing: bool,
    current_session_key: Option<&str>,
    origin_session_key: Option<&str>,
    current_draft: &str,
    origin_raw_draft: &str,
    has_attachments: bool,
) -> bool {
    !composing
        && !has_attachments
        && current_session_key == origin_session_key
        && current_draft == origin_raw_draft
}

impl Workbench {
    pub(crate) fn builtin_command_caps(&self, id: usize) -> BuiltinCaps {
        if self.live.is_none() {
            return BuiltinCaps::default();
        }
        let has_swarm = self
            .sessions
            .get(id)
            .is_some_and(|s| !s.archived && s.host_info.swarm.is_some());
        BuiltinCaps {
            side_available: self.side_btw_available(id),
            has_swarm,
        }
    }

    /// Intercepts `/swarm board` and `/btw` locally in live mode so they never
    /// leak to the main model. Returns `true` when the submission was handled
    /// (whether executed or blocked with an explicit notice).
    pub(super) fn try_intercept_builtin_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(command) = parse_local_command(raw) else {
            return false;
        };
        let t = self.theme;
        let id = self.active;
        let has_attachments = !self.composer.drafts.current.attachments.is_empty();

        match command {
            LocalCommand::SwarmBoard => {
                if has_attachments {
                    self.notice(
                        t.tr(
                            "Remove attachments before running /swarm board. Your draft was kept.",
                            "使用 /swarm board 前请先移除附件，已保留草稿。",
                        ),
                        cx,
                    );
                    return true;
                }
                let has_swarm = self
                    .sessions
                    .get(id)
                    .is_some_and(|s| !s.archived && s.host_info.swarm.is_some());
                if !has_swarm {
                    self.notice(
                        t.tr(
                            "This session has no active Swarm yet.",
                            "当前会话还没有活跃的 Swarm。",
                        ),
                        cx,
                    );
                    return true;
                }
                self.clear_main_draft_after_local_command(id, false, window, cx);
                self.show_pane(Some(Pane::Swarm), cx);
                self.notice(t.tr("Swarm board opened.", "已打开 Swarm 面板。"), cx);
                true
            }
            LocalCommand::Btw(question) => {
                if has_attachments {
                    self.notice(
                        t.tr(
                            "Side chat does not support attachments. Remove them to use /btw. Your draft was kept.",
                            "侧聊不支持附件，请先移除附件再使用 /btw。已保留草稿。",
                        ),
                        cx,
                    );
                    return true;
                }
                let composed_question = if self.composer.drafts.current.quotes.is_empty() {
                    question.to_owned()
                } else {
                    super::draft_quotes::compose_draft_with_quotes(
                        question,
                        self.composer.drafts.current.quotes.items(),
                    )
                };
                if self.dispatch_btw_to_side(id, raw, &composed_question, cx) {
                    self.clear_main_draft_after_local_command(id, false, window, cx);
                }
                true
            }
        }
    }

    pub(crate) fn btw_accepted(
        &mut self,
        id: usize,
        raw_draft: &str,
        origin_session_key: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let current_session_key = session.live.session_key();
        if id == self.active {
            let composing = self.composer.is_composing(cx);
            let current_draft = self.composer.value(cx);
            let has_attachments = !self.composer.drafts.current.attachments.is_empty();
            if can_clear_btw_draft(
                composing,
                current_session_key,
                origin_session_key,
                &current_draft,
                raw_draft,
                has_attachments,
            ) {
                self.clear_main_draft_after_local_command(id, true, window, cx);
            }
            self.notice(self.theme.tr("Sent to side chat.", "已发送至侧聊。"), cx);
            cx.notify();
        } else {
            let has_attachments = self
                .composer
                .drafts
                .get(self.active, id)
                .is_some_and(|state| !state.attachments.is_empty());
            if can_clear_btw_draft(
                false,
                current_session_key,
                origin_session_key,
                &session.draft,
                raw_draft,
                has_attachments,
            ) {
                self.sessions[id].draft.clear();
                self.composer.drafts.get_mut(self.active, id).quotes.clear();
                cx.notify();
            }
        }
    }

    fn clear_main_draft_after_local_command(
        &mut self,
        id: usize,
        clear_quotes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.sessions.get_mut(id) {
            session.draft.clear();
        }
        self.composer.input_history.clear();
        self.composer.drafts.current.dismissed_suggestion = None;
        if clear_quotes {
            self.composer.drafts.current.quotes.clear();
        }
        self.composer.open_menu = None;
        self.composer.set_value(String::new(), window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str, source: CommandSource) -> LiveCommand {
        LiveCommand {
            command: SharedString::from(format!("/{name}")),
            name: SharedString::from(name.to_owned()),
            description: SharedString::from("desc"),
            input_hint: None,
            kind: CommandKind::Command,
            source,
        }
    }

    #[test]
    fn parses_btw_and_swarm_board_with_upstream_boundaries() {
        assert_eq!(parse_local_command("/btw"), Some(LocalCommand::Btw("")));
        assert_eq!(parse_local_command("  /btw  "), Some(LocalCommand::Btw("")));
        assert_eq!(
            parse_local_command("/btw   explain this\nline 2 "),
            Some(LocalCommand::Btw("explain this\nline 2"))
        );
        assert_eq!(parse_local_command("/btwx hello"), None);
        assert_eq!(parse_local_command("/BTW hello"), None);
        assert_eq!(parse_local_command("/user:btw hello"), None);

        assert_eq!(
            parse_local_command("/swarm board"),
            Some(LocalCommand::SwarmBoard)
        );
        assert_eq!(
            parse_local_command("  /SWARM   Board  "),
            Some(LocalCommand::SwarmBoard)
        );
        assert_eq!(parse_local_command("/swarm"), None);
        assert_eq!(parse_local_command("/swarm board extra"), None);
        assert_eq!(parse_local_command("/user:swarm board"), None);
    }

    fn test_theme() -> Theme {
        Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn builtin_merge_shadows_agent_and_qualifies_user_or_plugin_collisions() {
        let t = test_theme();
        let loaded = vec![
            cmd("btw", CommandSource::User),
            cmd("btw", CommandSource::Plugin("Quick Pack".into())),
            cmd("btw", CommandSource::Agent(Some("Claude Code".into()))),
            cmd("compact", CommandSource::Agent(Some("Claude Code".into()))),
        ];
        let merged = merge_with_builtins(
            &loaded,
            BuiltinCaps {
                side_available: true,
                has_swarm: true,
            },
            t,
        );
        let names: Vec<(&str, bool)> = merged
            .iter()
            .map(|c| (c.name.as_ref(), matches!(c.source, CommandSource::Kettu)))
            .collect();
        assert_eq!(
            names,
            vec![
                ("swarm board", true),
                ("btw", true),
                ("user:btw", false),
                ("quick-pack:btw", false),
                ("compact", false),
            ]
        );
    }

    #[test]
    fn btw_draft_clear_requires_exact_draft_same_session_no_ime_and_no_attachments() {
        let raw = "/btw why did it fail?";
        assert!(can_clear_btw_draft(
            false,
            Some("sess-1"),
            Some("sess-1"),
            raw,
            raw,
            false
        ));
        // IME preedit, edited text, added attachments, or rebound session never clear.
        assert!(!can_clear_btw_draft(
            true,
            Some("sess-1"),
            Some("sess-1"),
            raw,
            raw,
            false
        ));
        assert!(!can_clear_btw_draft(
            false,
            Some("sess-1"),
            Some("sess-1"),
            "/btw why did it fail? extra",
            raw,
            false
        ));
        assert!(!can_clear_btw_draft(
            false,
            Some("sess-1"),
            Some("sess-1"),
            raw,
            raw,
            true
        ));
        assert!(!can_clear_btw_draft(
            false,
            Some("sess-2"),
            Some("sess-1"),
            raw,
            raw,
            false
        ));
    }
}
