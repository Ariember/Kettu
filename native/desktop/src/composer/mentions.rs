//! Mid-sentence `@` mention detection, caret-preserving replacement, session access
//! extraction, and Files-pane reference formatting. Pure UTF-8 byte-safe helpers.
use crate::files_live::relative_path;
use crate::session::Message;
use serde::{Deserialize, Serialize};
use std::ops::Range;

const MAX_SESSION_ACCESS_PATHS: usize = 128;
const TERMINAL_SHORT_ID_CHARS: usize = 8;
const TERMINAL_ID_CHARS: usize = 128;
const TERMINAL_NAME_CHARS: usize = 256;
const MAX_TERMINAL_REFS_PER_MESSAGE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalMentionRef {
    pub terminal_id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MentionSpan<'a> {
    /// Byte offset of the `@` or full-width `＠` sign.
    pub start: usize,
    /// Byte offset of the caret (exclusive end of the active query).
    pub end: usize,
    /// Text typed between the sign and the caret.
    pub query: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FileMentionRequest<'a> {
    pub session: usize,
    pub workspace: &'a str,
    pub path: &'a str,
    pub folder: bool,
    pub lines: Option<(u32, u32)>,
}

/// Whether a trigger sign at byte offset `at` starts a mention word:
/// at the start of text, after whitespace, or after non-ASCII text (CJK, emoji, etc.).
/// Rejects ASCII characters before `@` so `email@domain.com` and `a@b` stay plain text.
fn starts_word(text: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let Some(prev) = text.get(..at).and_then(|prefix| prefix.chars().next_back()) else {
        return false;
    };
    prev.is_whitespace() || !prev.is_ascii()
}

fn is_at_sign(c: char) -> bool {
    matches!(c, '@' | '\u{FF20}')
}

pub(crate) fn clamp_char_boundary(text: &str, offset: usize) -> usize {
    let mut pos = offset.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

pub(crate) fn clamp_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_char_boundary(text, range.start);
    let end = clamp_char_boundary(text, range.end);
    if start > end { end..end } else { start..end }
}

/// Finds the active `@` mention directly preceding `caret` within the current
/// non-whitespace word. Returns `None` if `caret` is out of bounds, not on a UTF-8
/// boundary, or not inside a valid word-starting mention.
pub(crate) fn mention_at(text: &str, caret: usize) -> Option<MentionSpan<'_>> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    for (idx, ch) in text[..caret].char_indices().rev() {
        if ch.is_whitespace() {
            return None;
        }
        if is_at_sign(ch) {
            if starts_word(text, idx) {
                let sign_len = ch.len_utf8();
                return Some(MentionSpan {
                    start: idx,
                    end: caret,
                    query: &text[idx + sign_len..caret],
                });
            }
            return None;
        }
    }
    None
}

/// Mention lookup for a collapsed selection only; non-empty selections never trigger completion.
pub(crate) fn active_mention_in_selection(
    text: &str,
    selection: Range<usize>,
) -> Option<MentionSpan<'_>> {
    if selection.start != selection.end {
        return None;
    }
    mention_at(text, selection.start)
}

/// Formats a safe project-relative file or folder reference token:
/// - File: `@src/main.rs`
/// - Folder: `@src/panes/`
/// - File with line(s): `@src/main.rs#L12` or `@src/main.rs#L12-20`
pub(crate) fn format_mention_token(
    path: &str,
    folder: bool,
    lines: Option<(u32, u32)>,
) -> Option<String> {
    if path.is_empty()
        || path.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        || relative_path("", path).as_deref() != Some(path)
    {
        return None;
    }
    if folder {
        return Some(format!("@{path}/"));
    }
    if let Some((start, end)) = lines {
        if start == 0 || end == 0 {
            return Some(format!("@{path}"));
        }
        let (lo, hi) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if lo == hi {
            return Some(format!("@{path}#L{lo}"));
        }
        return Some(format!("@{path}#L{lo}-{hi}"));
    }
    Some(format!("@{path}"))
}

/// Short alphanumeric token matching upstream `shortId(id)` in `composer/chips.ts`.
pub(crate) fn terminal_short_id(id: &str) -> String {
    let tail = id.rsplit_once(':').map_or(id, |(_, rest)| rest);
    tail.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(TERMINAL_SHORT_ID_CHARS)
        .collect()
}

/// Formats a terminal reference token (`@terminal:<shortId>`) matching upstream
/// `surfaceMention('terminal', id)` so a terminal's display name with spaces never
/// breaks the mention.
pub(crate) fn format_terminal_mention_token(terminal_id: &str) -> Option<String> {
    if terminal_id.is_empty()
        || terminal_id.len() > TERMINAL_ID_CHARS
        || terminal_id.chars().any(char::is_control)
    {
        return None;
    }
    let short = terminal_short_id(terminal_id);
    if short.is_empty() {
        return None;
    }
    Some(format!("@terminal:{short}"))
}

fn sanitize_terminal_ref_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    let source = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    source.chars().take(TERMINAL_NAME_CHARS).collect()
}

/// Resolves `@terminal:<shortId>` mentions in `text` against the active session's
/// live terminals, deduplicated by `terminal_id` in first-seen order.
pub(crate) fn extract_terminal_refs(
    text: &str,
    terminals: &[(String, String)],
) -> Vec<TerminalMentionRef> {
    if text.is_empty() || terminals.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, ch) in text.char_indices() {
        if out.len() >= MAX_TERMINAL_REFS_PER_MESSAGE {
            break;
        }
        if !is_at_sign(ch) || !starts_word(text, idx) {
            continue;
        }
        let Some(after) = text[idx + ch.len_utf8()..].strip_prefix("terminal:") else {
            continue;
        };
        let short_len = after.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if short_len == 0 {
            continue;
        }
        let next = after[short_len..].chars().next();
        if next.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':')) {
            continue;
        }
        let short = &after[..short_len];
        let Some((terminal_id, name)) = terminals.iter().find(|(id, _)| {
            !id.is_empty()
                && id.len() <= TERMINAL_ID_CHARS
                && !id.chars().any(char::is_control)
                && terminal_short_id(id) == short
        }) else {
            continue;
        };
        if out
            .iter()
            .any(|existing: &TerminalMentionRef| existing.terminal_id == *terminal_id)
        {
            continue;
        }
        out.push(TerminalMentionRef {
            terminal_id: terminal_id.clone(),
            name: sanitize_terminal_ref_name(name, terminal_id),
        });
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MentionArrowAction {
    None,
    EnterFolder,
    NavigateUp,
}

#[derive(Clone, Debug)]
pub(crate) struct MentionArrowInput<'a> {
    pub forward: bool,
    pub mention_open: bool,
    pub composing: bool,
    pub text: &'a str,
    pub selection: Range<usize>,
    pub query: &'a str,
    pub has_browse_folder: bool,
    pub active_is_folder: bool,
}

/// Whether `caret` sits at the end of the active `@` token (end of text or followed
/// by whitespace) so Right/Left never hijack cursor movement inside a typed word.
pub(crate) fn is_caret_at_mention_end(text: &str, caret: usize) -> bool {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return false;
    }
    caret == text.len()
        || text[caret..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
}

/// Decides whether `MoveRight` (`forward = true`) or `MoveLeft` (`forward = false`)
/// drills into a highlighted folder or steps up to the parent folder without
/// interfering with normal cursor movement inside typed text or selections.
pub(crate) fn resolve_mention_arrow(input: MentionArrowInput<'_>) -> MentionArrowAction {
    if !input.mention_open || input.composing || input.selection.start != input.selection.end {
        return MentionArrowAction::None;
    }
    if !is_caret_at_mention_end(input.text, input.selection.start) {
        return MentionArrowAction::None;
    }
    if input.forward {
        if input.active_is_folder {
            return MentionArrowAction::EnterFolder;
        }
        return MentionArrowAction::None;
    }
    if input.has_browse_folder && input.query.is_empty() {
        return MentionArrowAction::NavigateUp;
    }
    MentionArrowAction::None
}

/// Clears only the typed query after `@` or full-width `＠` (preserving prefix,
/// trigger sign, and suffix, without adding a trailing space) when drilling into
/// or stepping out of a folder. Returns `(updated_text, new_caret, span_start)`.
pub(crate) fn clear_mention_query(
    text: &str,
    selection: Range<usize>,
) -> Option<(String, usize, usize)> {
    let span = active_mention_in_selection(text, selection)?;
    let sign_len = text[span.start..].chars().next()?.len_utf8();
    let after_sign = span.start + sign_len;
    if span.query.is_empty() {
        return Some((text.to_owned(), after_sign, span.start));
    }
    let updated = format!("{}{}", &text[..after_sign], &text[span.end..]);
    Some((updated, after_sign, span.start))
}

/// Steps up one directory level from a safe relative folder path, or returns `None`
/// when stepping up exits folder browsing back to the root mention list.
pub(crate) fn parent_folder_path(folder: &str) -> Option<String> {
    if folder.is_empty()
        || folder.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        || relative_path("", folder).as_deref() != Some(folder)
    {
        return None;
    }
    folder
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_owned())
        .filter(|parent| !parent.is_empty())
}

/// Formats a row's display label inside the mention popover, stripping the active
/// browse folder prefix so direct children show concise names while preserving
/// workspace-relative paths for insertion.
pub(crate) fn child_display_label(path: &str, browse_folder: Option<&str>, folder: bool) -> String {
    let shown = browse_folder
        .and_then(|base| path.strip_prefix(base)?.strip_prefix('/'))
        .unwrap_or(path);
    if folder {
        format!("{shown}/")
    } else {
        shown.to_owned()
    }
}

/// Replaces only `[span.start .. span.end]` with the formatted mention token and a
/// trailing space (reusing an existing space right after the caret), preserving all
/// prefix and suffix text. Returns `(updated_text, new_caret)`.
pub(crate) fn replace_mention_at(
    text: &str,
    selection: Range<usize>,
    path: &str,
    folder: bool,
) -> Option<(String, usize)> {
    let span = active_mention_in_selection(text, selection)?;
    let token = format_mention_token(path, folder, None)?;
    let prefix = &text[..span.start];
    let suffix = &text[span.end..];
    let updated = if suffix.starts_with(' ') {
        format!("{prefix}{token}{suffix}")
    } else {
        format!("{prefix}{token} {suffix}")
    };
    let caret = prefix.len() + token.len() + 1;
    Some((updated, caret))
}

/// Inserts a trigger sign (`@` or `/`) at `selection`, replacing any selected range
/// while preserving suffix text, prepending a space when needed, and returning the
/// new caret immediately after the sign.
pub(crate) fn insert_sign_at(text: &str, selection: Range<usize>, sign: char) -> (String, usize) {
    let range = clamp_selection(text, selection);
    let prefix = &text[..range.start];
    let suffix = &text[range.end..];
    let needs_space = !prefix.is_empty() && !prefix.ends_with(char::is_whitespace);
    let mut updated =
        String::with_capacity(text.len() + sign.len_utf8() + usize::from(needs_space));
    updated.push_str(prefix);
    if needs_space {
        updated.push(' ');
    }
    updated.push(sign);
    let caret = updated.len();
    updated.push_str(suffix);
    (updated, caret)
}

/// Inserts a formatted reference token (e.g. `@src/main.rs#L10-15` or `@src/panes/`)
/// at the composer's current caret/selection without altering attachments or suffix text.
/// Adds a leading space after non-whitespace text and a trailing space (reusing an
/// existing space immediately after the selection).
pub(crate) fn insert_reference_at(
    text: &str,
    selection: Range<usize>,
    token: &str,
) -> (String, usize) {
    let range = clamp_selection(text, selection);
    let prefix = &text[..range.start];
    let suffix = &text[range.end..];
    let needs_lead = !prefix.is_empty() && !prefix.ends_with(char::is_whitespace);
    let has_trailing_space = suffix.starts_with(' ');
    let mut updated = String::with_capacity(text.len() + token.len() + 2);
    updated.push_str(prefix);
    if needs_lead {
        updated.push(' ');
    }
    updated.push_str(token);
    let caret = if has_trailing_space {
        let pos = updated.len() + 1;
        updated.push_str(suffix);
        pos
    } else {
        updated.push(' ');
        let pos = updated.len();
        updated.push_str(suffix);
        pos
    };
    (updated, caret)
}

/// Converts 0-based editor selection/cursor line positions into an optional 1-based
/// inclusive line range for Files-to-chat references:
/// - Non-empty selection: 1-based inclusive range (excluding a trailing line whose
///   selection end sits at column 0).
/// - Collapsed caret past line 1: single 1-based line.
/// - Collapsed caret on line 1 (default unopened/top position): `None` (whole file).
pub(crate) fn editor_line_range(
    has_selection: bool,
    start_line: u32,
    end_line: u32,
    end_character: u32,
) -> Option<(u32, u32)> {
    if has_selection {
        let (lo_line, hi_line, hi_col) = if start_line <= end_line {
            (start_line, end_line, end_character)
        } else {
            (end_line, start_line, u32::MAX)
        };
        let start = lo_line.saturating_add(1);
        let end = if hi_col == 0 && hi_line > lo_line {
            hi_line
        } else {
            hi_line.saturating_add(1)
        }
        .max(start);
        return Some((start, end));
    }
    if start_line > 0 {
        let line = start_line.saturating_add(1);
        return Some((line, line));
    }
    None
}

/// Extracts workspace-relative file paths read or edited in the current session's
/// messages, ordered newest-first (capped for bounded ranking cost). Paths outside
/// `workspace_root` or containing unsafe segments are dropped.
pub(crate) fn session_accessed_paths(messages: &[Message], workspace_root: &str) -> Vec<String> {
    if workspace_root.trim().is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for msg in messages.iter().rev() {
        if out.len() >= MAX_SESSION_ACCESS_PATHS {
            break;
        }
        let Message::Tool {
            info: Some(info), ..
        } = msg
        else {
            continue;
        };
        if !matches!(info.kind.as_str(), "read" | "edit" | "move") {
            continue;
        }
        for raw in info
            .path
            .as_deref()
            .into_iter()
            .chain(info.changes.iter().map(|c| c.path.as_str()))
        {
            if out.len() >= MAX_SESSION_ACCESS_PATHS {
                break;
            }
            if let Some(rel) = relative_path(workspace_root, raw)
                && !rel.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            {
                out.push(rel);
            }
        }
    }
    out
}

/// Deterministic FNV-1a fingerprint over the ordered accessed paths so mention cache
/// invalidates only when the current session's accessed paths actually change.
pub(crate) fn access_fingerprint(paths: &[String]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for path in paths {
        for &b in path.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FileChange, ToolInfo};
    use std::sync::Arc;

    #[test]
    fn mid_sentence_mention_handles_utf8_cjk_emoji_selection_and_suffix() {
        let text = "请看🚀@src/说明 后文保留";
        let caret = "请看🚀@src/说明".len();
        let span = mention_at(text, caret).unwrap();
        assert_eq!(span.query, "src/说明");
        assert_eq!(span.end, caret);

        // Replacing mid-sentence preserves suffix and reuses existing space.
        let (updated, new_caret) =
            replace_mention_at(text, caret..caret, "src/说明 文档.md", false).unwrap();
        assert_eq!(updated, "请看🚀@src/说明 文档.md 后文保留");
        assert_eq!(&updated[..new_caret], "请看🚀@src/说明 文档.md ");
        assert_eq!(&updated[new_caret..], "后文保留");

        // Folder mention adds trailing `/` and inserts space before CJK suffix.
        let text_no_space = "比较＠pan后文";
        let caret_no_space = "比较＠pan".len();
        let (folder_updated, folder_caret) = replace_mention_at(
            text_no_space,
            caret_no_space..caret_no_space,
            "src/panes",
            true,
        )
        .unwrap();
        assert_eq!(folder_updated, "比较@src/panes/ 后文");
        assert_eq!(&folder_updated[..folder_caret], "比较@src/panes/ ");
        assert_eq!(&folder_updated[folder_caret..], "后文");

        // Non-empty selection and email addresses never trigger mention replacement.
        assert!(active_mention_in_selection(text, 0..caret).is_none());
        assert!(mention_at("email@domain.com", "email@domain.com".len()).is_none());
        assert!(mention_at("mail＠example.org", "mail＠example.org".len()).is_none());
        assert!(mention_at("check @old.rs next", "check @old.rs next".len()).is_none());
    }

    #[test]
    fn insert_sign_and_reference_preserve_suffix_spaces_and_line_ranges() {
        let (signed, caret) = insert_sign_at("先看后文", "先看".len().."先看".len(), '@');
        assert_eq!(signed, "先看 @后文");
        assert_eq!(&signed[..caret], "先看 @");

        let token = format_mention_token("src/Test file.rs", false, Some((12, 18))).unwrap();
        assert_eq!(token, "@src/Test file.rs#L12-18");
        let (inserted, ref_caret) =
            insert_reference_at("检查这段 后文", "检查这段".len().."检查这段".len(), &token);
        assert_eq!(inserted, "检查这段 @src/Test file.rs#L12-18 后文");
        assert_eq!(&inserted[..ref_caret], "检查这段 @src/Test file.rs#L12-18 ");

        // Folder token never attaches lines and unsafe paths are rejected.
        assert_eq!(
            format_mention_token("src/panes", true, Some((1, 2))).as_deref(),
            Some("@src/panes/")
        );
        assert!(format_mention_token("../secret.txt", false, None).is_none());
        assert!(format_mention_token("src/.git/config", false, None).is_none());
        assert!(format_mention_token("src/a\u{202e}rs", false, None).is_none());

        // Editor line range rules: selection excludes col-0 trailing line; caret at line 1 omits #L.
        assert_eq!(editor_line_range(false, 0, 0, 0), None);
        assert_eq!(editor_line_range(false, 4, 4, 2), Some((5, 5)));
        assert_eq!(editor_line_range(true, 3, 5, 0), Some((4, 5)));
        assert_eq!(editor_line_range(true, 3, 5, 4), Some((4, 6)));
    }

    #[test]
    fn folder_browse_helpers_handle_arrows_query_clear_cjk_and_parent_steps() {
        // Right enters folder at mention end; Left steps up only when query is empty.
        let mid_text = "请看 ＠src 后文";
        let mid_caret = "请看 ＠src".len();
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: true,
                mention_open: true,
                composing: false,
                text: mid_text,
                selection: mid_caret..mid_caret,
                query: "src",
                has_browse_folder: false,
                active_is_folder: true,
            }),
            MentionArrowAction::EnterFolder
        );
        // Right inside word ("请看 ＠sr|c 后文") passes through to textarea.
        let inside_word = "请看 ＠sr".len();
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: true,
                mention_open: true,
                composing: false,
                text: mid_text,
                selection: inside_word..inside_word,
                query: "sr",
                has_browse_folder: false,
                active_is_folder: true,
            }),
            MentionArrowAction::None
        );
        // Right on a file or during IME composition or non-empty selection passes through.
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: true,
                mention_open: true,
                composing: false,
                text: mid_text,
                selection: mid_caret..mid_caret,
                query: "src",
                has_browse_folder: false,
                active_is_folder: false,
            }),
            MentionArrowAction::None
        );
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: true,
                mention_open: true,
                composing: true,
                text: mid_text,
                selection: mid_caret..mid_caret,
                query: "src",
                has_browse_folder: false,
                active_is_folder: true,
            }),
            MentionArrowAction::None
        );
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: false,
                mention_open: true,
                composing: false,
                text: "请看 ＠ 后文",
                selection: "请看 ＠".len().."请看 ＠".len(),
                query: "",
                has_browse_folder: true,
                active_is_folder: false,
            }),
            MentionArrowAction::NavigateUp
        );
        // Left with non-empty filter query moves caret inside query instead of stepping up.
        assert_eq!(
            resolve_mention_arrow(MentionArrowInput {
                forward: false,
                mention_open: true,
                composing: false,
                text: mid_text,
                selection: mid_caret..mid_caret,
                query: "src",
                has_browse_folder: true,
                active_is_folder: false,
            }),
            MentionArrowAction::None
        );

        // Clearing query preserves full-width `＠` and suffix with no added space.
        let (cleared, caret, start) = clear_mention_query(mid_text, mid_caret..mid_caret).unwrap();
        assert_eq!(cleared, "请看 ＠ 后文");
        assert_eq!(&cleared[..caret], "请看 ＠");
        assert_eq!(&cleared[caret..], " 后文");
        assert_eq!(start, "请看 ".len());

        // Parent stepping and concise child display labels.
        assert_eq!(
            parent_folder_path("src/panes/files").as_deref(),
            Some("src/panes")
        );
        assert_eq!(parent_folder_path("src"), None);
        assert_eq!(parent_folder_path("../escape"), None);
        assert_eq!(
            child_display_label("src/panes/files.rs", Some("src/panes"), false),
            "files.rs"
        );
        assert_eq!(
            child_display_label("src/panes/git", Some("src/panes"), true),
            "git/"
        );
        assert_eq!(child_display_label("src/panes", None, true), "src/panes/");
    }

    #[test]
    fn session_accessed_paths_scopes_strictly_to_active_workspace() {
        let root = r"E:\worktrees\feat-1";
        let tool = |kind: &str, path: Option<&str>, changes: &[&str]| Message::Tool {
            title: String::new(),
            body: String::new(),
            info: Some(Arc::new(ToolInfo {
                kind: kind.into(),
                status: "completed".into(),
                path: path.map(str::to_owned),
                changes: changes
                    .iter()
                    .map(|p| FileChange {
                        path: (*p).into(),
                        created: false,
                        additions: 1,
                        deletions: 0,
                        preview: String::new(),
                    })
                    .collect(),
                ..Default::default()
            })),
            expanded: false,
        };
        let messages = vec![
            tool("read", Some(r"E:\worktrees\feat-1\src\old.rs"), &[]),
            tool(
                "execute",
                Some(r"E:\worktrees\feat-1\src\ignored_cmd.rs"),
                &[],
            ),
            tool("read", Some(r"E:\other\outside.rs"), &[]),
            tool(
                "edit",
                None,
                &[r"E:\worktrees\feat-1\src\new.rs", "../escape.rs"],
            ),
        ];
        assert_eq!(
            session_accessed_paths(&messages, root),
            vec!["src/new.rs", "src/old.rs"]
        );
    }

    #[test]
    fn terminal_mention_token_and_extraction_match_upstream_short_id() {
        assert_eq!(terminal_short_id("term-9a8b7c6d-1234"), "term9a8b");
        assert_eq!(terminal_short_id("local:pty_01ab23cd45"), "pty01ab2");
        assert_eq!(
            format_terminal_mention_token("term-9a8b7c6d-1234").as_deref(),
            Some("@terminal:term9a8b")
        );
        assert_eq!(format_terminal_mention_token(""), None);
        assert_eq!(format_terminal_mention_token("bad\nid"), None);
        assert_eq!(format_terminal_mention_token("---"), None);

        let tabs = vec![
            ("term-9a8b7c6d-1234".to_owned(), "pnpm dev".to_owned()),
            ("local:pty_01ab23cd45".to_owned(), "zsh".to_owned()),
        ];
        // Matches ASCII/CJK boundaries, deduplicates repeated mentions, ignores non-word email@ and unknown/extended tokens.
        let refs = extract_terminal_refs(
            "请查看@terminal:term9a8b，对比 @terminal:pty01ab2 和 @terminal:term9a8b；忽略 foo@terminal:pty01ab2 与 @terminal:term9a8bEXTRA",
            &tabs,
        );
        assert_eq!(
            refs,
            vec![
                TerminalMentionRef {
                    terminal_id: "term-9a8b7c6d-1234".to_owned(),
                    name: "pnpm dev".to_owned(),
                },
                TerminalMentionRef {
                    terminal_id: "local:pty_01ab23cd45".to_owned(),
                    name: "zsh".to_owned(),
                },
            ]
        );
    }
}
