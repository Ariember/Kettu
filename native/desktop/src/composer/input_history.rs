//! In-session composer input history (`Up`/`Down` recall, `Esc` returns to the draft).
//! Scoped strictly to the active session, preserves the user's unsent draft and
//! selection range, stays invariant across older-page prepends, aborts on tail
//! drift or in-flight sends, never alters attachments, and skips secret-like text.
use crate::session::Message;
use std::ops::Range;

const MAX_RECALL_BYTES: usize = 64 * 1024;

const TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "npm_",
    "AIza",
    "AKIA",
];

const SENSITIVE_ASSIGN_KEYS: &[&str] = &[
    "API_KEY",
    "SECRET_KEY",
    "SECRET",
    "ACCESS_KEY",
    "PRIVATE_KEY",
    "PASSWORD",
    "PASSWD",
    "AUTH_TOKEN",
    "ACCESS_TOKEN",
    "REFRESH_TOKEN",
    "TOKEN",
    "COOKIE",
    "DATABASE_URL",
    "CREDENTIAL",
];

const URL_CRED_SCHEMES: &[&str] = &[
    "http://",
    "https://",
    "ssh://",
    "ftp://",
    "postgres://",
    "postgresql://",
    "mysql://",
    "redis://",
    "mongodb://",
    "mongodb+srv://",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Browsing {
    session_ix: usize,
    session_key: Option<String>,
    saved_draft: String,
    saved_selection: Range<usize>,
    shown_text: String,
    /// Zero-based distance from the newest recallable user entry so prepending
    /// older history pages never shifts the active slot.
    shown_from_end: usize,
    newest_text: String,
}

#[derive(Default)]
pub(super) struct InputHistory {
    browsing: Option<Browsing>,
    applying_text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryAction {
    Older,
    Newer,
    Leave,
}

pub(super) struct StepContext<'a> {
    pub(super) session_ix: usize,
    pub(super) session_key: Option<&'a str>,
    pub(super) messages: &'a [Message],
    pub(super) text: &'a str,
    pub(super) selection: Range<usize>,
    pub(super) action: HistoryAction,
    pub(super) sending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HistoryStep {
    Pass,
    Keep,
    Apply {
        text: String,
        selection: Range<usize>,
    },
}

impl InputHistory {
    pub(super) fn is_browsing(&self) -> bool {
        self.browsing.is_some()
    }

    pub(super) fn expect_apply(&mut self, text: &str) {
        self.applying_text = Some(text.to_owned());
    }

    pub(super) fn consume_apply(&mut self, text: &str) -> bool {
        if self.applying_text.as_deref() == Some(text) {
            self.applying_text = None;
            true
        } else {
            self.applying_text = None;
            false
        }
    }

    pub(super) fn clear(&mut self) {
        self.browsing = None;
        self.applying_text = None;
    }

    fn restore_draft(&mut self) -> HistoryStep {
        let Some(saved) = self.browsing.take() else {
            return HistoryStep::Pass;
        };
        HistoryStep::Apply {
            selection: clamp_selection(&saved.saved_draft, saved.saved_selection),
            text: saved.saved_draft,
        }
    }

    pub(super) fn step(&mut self, ctx: StepContext<'_>) -> HistoryStep {
        self.applying_text = None;
        if ctx.sending {
            self.clear();
            return HistoryStep::Pass;
        }
        if let Some(active) = &self.browsing
            && (active.session_ix != ctx.session_ix
                || active.session_key.as_deref() != ctx.session_key
                || active.shown_text != ctx.text)
        {
            self.clear();
        }
        let forward = match ctx.action {
            HistoryAction::Older => false,
            HistoryAction::Newer => true,
            HistoryAction::Leave => return self.restore_draft(),
        };
        if !can_move(ctx.text, ctx.selection.clone(), self.is_browsing(), forward) {
            return HistoryStep::Pass;
        }

        let entries = recallable_entries(ctx.messages);

        if let Some(active) = self.browsing.as_mut() {
            let Some(&newest) = entries.last() else {
                self.clear();
                return HistoryStep::Pass;
            };
            let Some(cur_idx) = entries.len().checked_sub(1 + active.shown_from_end) else {
                self.clear();
                return HistoryStep::Pass;
            };
            if newest != active.newest_text || entries[cur_idx] != active.shown_text {
                // Tail shifted (e.g. a queued message fired or the thread reset).
                self.clear();
                return HistoryStep::Pass;
            }
            if forward {
                if cur_idx + 1 < entries.len() {
                    let next_idx = cur_idx + 1;
                    let next_text = entries[next_idx].to_owned();
                    let end = next_text.len();
                    active.shown_text = next_text.clone();
                    active.shown_from_end = entries.len() - 1 - next_idx;
                    return HistoryStep::Apply {
                        text: next_text,
                        selection: end..end,
                    };
                }
                return self.restore_draft();
            }
            if cur_idx > 0 {
                let prev_idx = cur_idx - 1;
                let prev_text = entries[prev_idx].to_owned();
                active.shown_text = prev_text.clone();
                active.shown_from_end = entries.len() - 1 - prev_idx;
                return HistoryStep::Apply {
                    text: prev_text,
                    selection: 0..0,
                };
            }
            return HistoryStep::Keep;
        }

        let Some(&newest) = entries.last() else {
            return HistoryStep::Pass;
        };
        let saved_selection = clamp_selection(ctx.text, ctx.selection);
        self.browsing = Some(Browsing {
            session_ix: ctx.session_ix,
            session_key: ctx.session_key.map(str::to_owned),
            saved_draft: ctx.text.to_owned(),
            saved_selection,
            shown_text: newest.to_owned(),
            shown_from_end: 0,
            newest_text: newest.to_owned(),
        });
        HistoryStep::Apply {
            text: newest.to_owned(),
            selection: 0..0,
        }
    }
}

pub(super) fn clamp_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let mut start = range.start.min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = range.end.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if start > end { end..end } else { start..end }
}

pub(super) fn is_at_line_boundary(text: &str, caret: usize, forward: bool) -> bool {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return false;
    }
    if forward {
        !text[caret..].contains('\n')
    } else {
        !text[..caret].contains('\n')
    }
}

pub(super) fn can_move(text: &str, selection: Range<usize>, browsing: bool, forward: bool) -> bool {
    if selection.start != selection.end {
        return false;
    }
    if !is_at_line_boundary(text, selection.start, forward) {
        return false;
    }
    if !browsing {
        return !forward && selection.start == 0;
    }
    true
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn has_prefixed_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    for prefix in TOKEN_PREFIXES {
        let mut offset = 0;
        while let Some(pos) = text[offset..].find(prefix) {
            let start = offset + pos;
            let boundary_ok = start == 0 || !is_token_char(bytes[start - 1]);
            if boundary_ok {
                let tail = &bytes[start + prefix.len()..];
                let token_len = tail.iter().take_while(|&&b| is_token_char(b)).count();
                if token_len >= 16 {
                    return true;
                }
            }
            offset = start + prefix.len();
        }
    }
    false
}

fn has_auth_header_token(lower: &str) -> bool {
    for scheme in ["bearer ", "basic "] {
        let mut offset = 0;
        while let Some(pos) = lower[offset..].find(scheme) {
            let start = offset + pos;
            let boundary_ok = start == 0 || !lower.as_bytes()[start - 1].is_ascii_alphanumeric();
            if boundary_ok {
                let rest = lower[start + scheme.len()..].trim_start_matches(' ');
                let token_len = rest
                    .bytes()
                    .take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b';'))
                    .count();
                if token_len >= 12 {
                    return true;
                }
            }
            offset = start + scheme.len();
        }
    }
    false
}

fn has_sensitive_assignment(text: &str) -> bool {
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | '&' | '?')) {
        let Some((lhs, rhs)) = token.split_once('=') else {
            continue;
        };
        let key = lhs.trim_start_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if key.is_empty() {
            continue;
        }
        let upper = key.to_ascii_uppercase();
        if !SENSITIVE_ASSIGN_KEYS.iter().any(|k| upper.ends_with(k)) {
            continue;
        }
        let val = rhs.trim_matches(|c: char| matches!(c, '"' | '\'' | '`'));
        if !val.is_empty() && !matches!(val, "<redacted>" | "REDACTED" | "***" | "...") {
            return true;
        }
    }
    false
}

fn has_url_credentials(lower: &str) -> bool {
    for scheme in URL_CRED_SCHEMES {
        let mut offset = 0;
        while let Some(pos) = lower[offset..].find(scheme) {
            let after = &lower[offset + pos + scheme.len()..];
            let authority_end = after
                .find(|c: char| {
                    c.is_ascii_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'')
                })
                .unwrap_or(after.len());
            let authority = &after[..authority_end];
            if let Some((userinfo, host)) = authority.split_once('@')
                && !host.is_empty()
                && let Some((user, pass)) = userinfo.split_once(':')
                && !user.is_empty()
                && !pass.is_empty()
            {
                return true;
            }
            offset += pos + scheme.len();
        }
    }
    false
}

pub(crate) fn contains_secret_like(text: &str) -> bool {
    if text.len() > MAX_RECALL_BYTES || text.contains('\0') || text.contains("<redacted>") {
        return true;
    }
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY") {
        return true;
    }
    if has_prefixed_token(text) || has_sensitive_assignment(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    has_auth_header_token(&lower) || has_url_credentials(&lower)
}

pub(super) fn recallable_entries(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|msg| match msg {
            Message::User(text) if !text.trim().is_empty() && !contains_secret_like(text) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        Message::User(text.to_owned())
    }

    fn assistant(text: &str) -> Message {
        Message::Assistant(text.to_owned())
    }

    #[test]
    fn escape_restores_the_draft_once_from_any_history_position() {
        let messages = [user("older\nprompt"), user("latest")];
        let older = |text| StepContext {
            session_ix: 0,
            session_key: Some("s1"),
            messages: &messages,
            text,
            selection: 0..0,
            action: HistoryAction::Older,
            sending: false,
        };
        for draft in ["", "unfinished 🦀\nsecond line"] {
            let mut history = InputHistory::default();
            for (text, expected) in [(draft, "latest"), ("latest", "older\nprompt")] {
                assert_eq!(
                    history.step(older(text)),
                    HistoryStep::Apply {
                        text: expected.into(),
                        selection: 0..0,
                    }
                );
            }

            // Escape needs neither a line boundary nor the original page of messages.
            let leave = || StepContext {
                action: HistoryAction::Leave,
                messages: &[],
                selection: 1..4,
                ..older("older\nprompt")
            };
            assert_eq!(
                history.step(leave()),
                HistoryStep::Apply {
                    text: draft.into(),
                    selection: 0..0,
                }
            );
            assert_eq!(history.step(leave()), HistoryStep::Pass);
        }
    }

    #[test]
    fn escape_never_restores_over_edits_sends_or_another_session() {
        let messages = [user("sent")];
        let leave = || StepContext {
            session_ix: 0,
            session_key: Some("s1"),
            messages: &messages,
            text: "sent",
            selection: 0..0,
            action: HistoryAction::Leave,
            sending: false,
        };
        for changed in [
            StepContext {
                text: "edited",
                ..leave()
            },
            StepContext {
                sending: true,
                ..leave()
            },
            StepContext {
                session_ix: 1,
                ..leave()
            },
            StepContext {
                session_key: Some("s2"),
                ..leave()
            },
        ] {
            let mut history = InputHistory::default();
            assert_eq!(
                history.step(StepContext {
                    action: HistoryAction::Older,
                    text: "private draft",
                    ..leave()
                }),
                HistoryStep::Apply {
                    text: "sent".into(),
                    selection: 0..0,
                }
            );
            assert_eq!(history.step(changed), HistoryStep::Pass);
            assert!(!history.is_browsing());
        }
    }

    #[test]
    fn recalls_older_and_newer_prompts_and_restores_draft_with_selection() {
        let mut history = InputHistory::default();
        let messages = vec![
            user("first prompt"),
            assistant("first reply"),
            user("second prompt"),
            assistant("second reply"),
        ];

        // Non-zero caret or non-empty selection outside browsing passes through.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "unsent draft",
                selection: 4..4,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Pass
        );
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "unsent draft",
                selection: 0..6,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Pass
        );

        // Down outside browsing passes through.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "",
                selection: 0..0,
                action: HistoryAction::Newer,
                sending: false,
            }),
            HistoryStep::Pass
        );

        // Up at 0..0 enters browsing and recalls newest prompt.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "unsent draft",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "second prompt".into(),
                selection: 0..0,
            }
        );

        // Second Up steps to older prompt; third Up stays at oldest.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "second prompt",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "first prompt".into(),
                selection: 0..0,
            }
        );
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "first prompt",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Keep
        );

        // Down steps forward, then restores original draft and saved selection.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "first prompt",
                selection: 0..0,
                action: HistoryAction::Newer,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "second prompt".into(),
                selection: "second prompt".len().."second prompt".len(),
            }
        );
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: Some("s1"),
                messages: &messages,
                text: "second prompt",
                selection: "second prompt".len().."second prompt".len(),
                action: HistoryAction::Newer,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "unsent draft".into(),
                selection: 0..0,
            }
        );
    }

    #[test]
    fn survives_older_page_prepend_and_aborts_on_tail_send_or_session_change() {
        let mut history = InputHistory::default();
        let initial = vec![user("mid prompt"), assistant("ok"), user("latest prompt")];

        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &initial,
                text: "",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "latest prompt".into(),
                selection: 0..0,
            }
        );

        // Prepending an older page keeps the current position intact and unlocks older prompts.
        let mut paged = vec![user("oldest from page"), assistant("old reply")];
        paged.extend(initial.clone());

        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &paged,
                text: "latest prompt",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "mid prompt".into(),
                selection: 0..0,
            }
        );
        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &paged,
                text: "mid prompt",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "oldest from page".into(),
                selection: 0..0,
            }
        );

        // Sending in flight cancels browsing without altering text.
        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &paged,
                text: "oldest from page",
                selection: 0..0,
                action: HistoryAction::Newer,
                sending: true,
            }),
            HistoryStep::Pass
        );

        // Re-enter browsing, then simulate a queued send appending to the tail.
        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &paged,
                text: "",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "latest prompt".into(),
                selection: 0..0,
            }
        );
        let mut with_tail_send = paged.clone();
        with_tail_send.push(user("queued fired"));
        assert_eq!(
            history.step(StepContext {
                session_ix: 2,
                session_key: Some("sess-a"),
                messages: &with_tail_send,
                text: "latest prompt",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Pass
        );
    }

    #[test]
    fn skips_secret_like_messages_and_respects_multiline_boundaries() {
        let mut history = InputHistory::default();
        let messages = vec![
            user("safe first\nsecond line"),
            user("export OPENAI_API_KEY=sk-1234567890abcdefghij"),
            user("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9"),
            user("postgres://admin:supersecret@db.internal/app"),
            user("-----BEGIN OPENSSH PRIVATE KEY-----\nabc"),
            user("contains <redacted> secret"),
            user("safe newest"),
        ];

        assert_eq!(
            recallable_entries(&messages),
            vec!["safe first\nsecond line", "safe newest"]
        );

        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: None,
                messages: &messages,
                text: "",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "safe newest".into(),
                selection: 0..0,
            }
        );
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: None,
                messages: &messages,
                text: "safe newest",
                selection: 0..0,
                action: HistoryAction::Older,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "safe first\nsecond line".into(),
                selection: 0..0,
            }
        );

        // Down on line 1 of a multiline prompt stays in the textarea.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: None,
                messages: &messages,
                text: "safe first\nsecond line",
                selection: 4..4,
                action: HistoryAction::Newer,
                sending: false,
            }),
            HistoryStep::Pass
        );
        // Down on the last line steps forward.
        assert_eq!(
            history.step(StepContext {
                session_ix: 0,
                session_key: None,
                messages: &messages,
                text: "safe first\nsecond line",
                selection: 15..15,
                action: HistoryAction::Newer,
                sending: false,
            }),
            HistoryStep::Apply {
                text: "safe newest".into(),
                selection: "safe newest".len().."safe newest".len(),
            }
        );
    }
}
