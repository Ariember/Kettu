//! Parsing, summarizing, and fallback detail projection for agent hook failure tool entries.
//!
//! Aligns with `src/shared/hook-failure.ts`, `entries/helpers.ts`, `entries/tool-call-model.ts`,
//! and `entries/tool-call-parts.tsx`: surfaces concise multilingual summaries for Claude Code,
//! ACP, and shell-wrapped hook failures (including Windows PowerShell flag stripping), keeps
//! hook failures and long-title failed tools expandable even when body output is absent, and
//! exposes copyable full command / raw detail sections.

use crate::ui::Theme;

/// Threshold above which a failed tool call's header title may truncate and needs an expandable body.
pub(crate) const FAILED_TITLE_EXPAND_CHARS: usize = 50;

const KNOWN_HOOK_EVENTS: &[&str] = &[
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "Stop",
    "SubagentStart",
    "SubagentStop",
    "Notification",
    "PreCompact",
    "PermissionRequest",
    "PostModelSwitch",
    "Setup",
    "ConfigChange",
];

/// Events whose matcher is a user-chosen name that may contain spaces or slashes.
const NAMED_MATCHER_EVENTS: &[&str] = &[
    "SubagentStart",
    "SubagentStop",
    "FileChanged",
    "Elicitation",
    "ElicitationResult",
];

const PS_STANDALONE_FLAGS: &[&str] = &[
    "-nologo",
    "-nol",
    "-noprofile",
    "-nop",
    "-noninteractive",
    "-noni",
    "-noexit",
    "-noe",
    "-sta",
    "-mta",
    "-noprofileloadtime",
];

const PS_VALUE_FLAGS: &[&str] = &[
    "-executionpolicy",
    "-ep",
    "-ex",
    "-windowstyle",
    "-w",
    "-inputformat",
    "-if",
    "-outputformat",
    "-of",
    "-version",
    "-v",
    "-configurationname",
    "-workingdirectory",
    "-wd",
];

const CMD_SKIP_FLAGS: &[&str] = &[
    "/d", "/s", "/q", "/u", "/a", "/v:on", "/v:off", "/e:on", "/e:off",
];

const POSIX_SKIP_FLAGS: &[&str] = &[
    "-l",
    "-i",
    "-e",
    "-u",
    "-x",
    "--noprofile",
    "--norc",
    "--login",
];

const SCRIPT_EXTS: &[&str] = &[
    ".ps1", ".psm1", ".psd1", ".mjs", ".cjs", ".js", ".ts", ".mts", ".cts", ".py", ".cmd", ".bat",
    ".sh", ".zsh", ".bash", ".rb", ".pl",
];

const EXPR_SCRIPT_EXTS: &[&str] = &[
    ".ps1", ".psm1", ".mjs", ".cjs", ".js", ".ts", ".py", ".cmd", ".bat", ".sh",
];

const METADATA_PREFIXES: &[&str] = &[
    "hook",
    "source",
    "exit code",
    "outcome",
    "occurrences",
    "command",
    "error",
    "stderr",
    "stdout",
    "output",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedHookFailureTitle {
    pub(crate) hook_event: Option<String>,
    pub(crate) hook_matcher: Option<String>,
    pub(crate) command: Option<String>,
    pub(crate) repeat_count: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedHookFailure {
    pub(crate) hook_event: Option<String>,
    pub(crate) hook_matcher: Option<String>,
    /// Full untruncated hook command or target text, when known.
    pub(crate) command: Option<String>,
    /// Concise single-line command label for the timeline row header.
    pub(crate) command_summary: Option<String>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) repeat_count: Option<u32>,
    pub(crate) error_preview: Option<String>,
    pub(crate) has_expandable_detail: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FailedToolFallbackDetails {
    /// Full hook command to render in a copyable Command section.
    pub(crate) command: Option<String>,
    /// Full tool title to render when a failed tool has a long/multiline title and no body.
    pub(crate) title_detail: Option<String>,
    /// Structured rawInput JSON detail when not already covered by `command`.
    pub(crate) raw_input_detail: Option<String>,
    /// Remaining raw body output (e.g. formatted hook metadata, stderr, stdout).
    pub(crate) body_detail: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct HookIdentity {
    hook_event: Option<String>,
    hook_matcher: Option<String>,
    command: Option<String>,
    explicit_command: bool,
}

#[derive(Clone, Debug, Default)]
struct ContentHookMeta {
    hook_event: Option<String>,
    hook_matcher: Option<String>,
    command: Option<String>,
    repeat_count: Option<u32>,
    has_structured_meta: bool,
}

fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn json_non_empty_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<String> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(non_empty_trimmed)
}

fn to_lf(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_ws = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn looks_like_hook_command(hook_event: &str, text: &str) -> bool {
    !NAMED_MATCHER_EVENTS.contains(&hook_event)
        && text
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '\\' || ch == '/')
}

fn is_known_hook_event(name: &str) -> bool {
    KNOWN_HOOK_EVENTS.contains(&name)
}

fn is_pascal_event(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && name.len() >= 2 && chars.all(|c| c.is_ascii_alphanumeric())
}

fn is_event_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_inline_event_ident(name: &str) -> bool {
    if name.len() < 2 || name.len() > 48 {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn describe_hook(
    hook_event: Option<String>,
    hook_name: Option<String>,
    hook_matcher: Option<String>,
    command: Option<String>,
) -> HookIdentity {
    let mut event = hook_event;
    let mut matcher = hook_matcher;
    let mut cmd = command;
    let explicit_command = cmd.is_some();

    if let Some(name) = hook_name {
        let (prefix, after) = match name.split_once(':') {
            Some((p, rest)) => (p, non_empty_trimmed(rest)),
            None => (name.as_str(), None),
        };
        if event.is_none() && is_known_hook_event(prefix) {
            event = Some(prefix.to_owned());
        }
        if let Some(ev) = event.as_deref()
            && prefix == ev
        {
            if let Some(detail) = after {
                if looks_like_hook_command(ev, &detail) {
                    if cmd.is_none() {
                        cmd = Some(detail);
                    }
                } else if cmd.as_deref() != Some(detail.as_str()) && matcher.is_none() {
                    matcher = Some(detail);
                }
            }
        } else if name
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '\\' || ch == '/')
            && cmd.is_none()
        {
            cmd = Some(name);
        }
    }

    HookIdentity {
        hook_matcher: if event.is_some() { matcher } else { None },
        hook_event: event,
        command: cmd,
        explicit_command,
    }
}

fn split_event_matcher(text: &str) -> (String, Option<String>) {
    let trimmed = text.trim();
    // Form 1: `Event (Matcher)`
    if let Some(open) = trimmed.find('(')
        && trimmed.ends_with(')')
        && open > 0
    {
        let prefix = trimmed[..open].trim_end();
        if !prefix.is_empty() && prefix.len() < open && is_event_ident(prefix) {
            let inner = &trimmed[open + 1..trimmed.len() - 1];
            return (prefix.to_owned(), non_empty_trimmed(inner));
        }
    }
    // Form 2: `Event: Matcher`
    if let Some((prefix, rest)) = trimmed.split_once(':')
        && is_event_ident(prefix)
    {
        return (prefix.to_owned(), non_empty_trimmed(rest));
    }
    (trimmed.to_owned(), None)
}

fn path_base_name(file_path: &str) -> &str {
    let cleaned = file_path.trim_end_matches(['/', '\\']);
    if cleaned.is_empty() {
        return file_path;
    }
    match cleaned.rfind(['/', '\\']) {
        Some(sep) => &cleaned[sep + 1..],
        None => cleaned,
    }
}

fn strip_outer_quotes(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn looks_truncated(value: &str) -> bool {
    let trimmed = value.trim_end();
    trimmed.ends_with('…') || trimmed.ends_with("...")
}

fn has_ext_in(value: &str, exts: &[&str]) -> bool {
    let lower = value.to_ascii_lowercase();
    exts.iter().any(|ext| lower.ends_with(ext))
}

fn is_powershell_exe(exe: &str) -> bool {
    let lower = exe.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(stem, "pwsh" | "pwsh-preview" | "powershell")
}

fn is_cmd_exe(exe: &str) -> bool {
    let lower = exe.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "cmd"
}

fn is_posix_shell_exe(exe: &str) -> bool {
    let lower = exe.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(stem, "bash" | "sh" | "zsh" | "dash" | "fish")
}

struct CmdToken {
    text: String,
    start: usize,
}

/// Splits a single command line into tokens while preserving quoted spans and Windows backslashes.
/// Keeps byte offsets so callers can slice the exact remainder after `-Command` / `/c`.
fn tokenize_with_offsets(command: &str) -> Vec<CmdToken> {
    let mut tokens = Vec::new();
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        while i < len && chars[i].1.is_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = chars[i].0;
        let mut text = String::new();
        let mut quote: Option<char> = None;

        while i < len {
            let ch = chars[i].1;
            match quote {
                None => {
                    if ch.is_whitespace() {
                        break;
                    }
                    if ch == '"' || ch == '\'' {
                        quote = Some(ch);
                        i += 1;
                        continue;
                    }
                    text.push(ch);
                    i += 1;
                }
                Some('\'') => {
                    if ch == '\'' {
                        if i + 1 < len && chars[i + 1].1 == '\'' {
                            text.push('\'');
                            i += 2;
                            continue;
                        }
                        quote = None;
                        i += 1;
                        continue;
                    }
                    text.push(ch);
                    i += 1;
                }
                Some('"') => {
                    if ch == '`' && i + 1 < len && chars[i + 1].1 == '"' {
                        text.push('"');
                        i += 2;
                        continue;
                    }
                    if ch == '\\'
                        && i + 1 < len
                        && chars[i + 1].1 == '"'
                        && i + 2 < len
                        && !chars[i + 2].1.is_whitespace()
                    {
                        text.push('"');
                        i += 2;
                        continue;
                    }
                    if ch == '"' {
                        if i + 1 < len && chars[i + 1].1 == '"' {
                            text.push('"');
                            i += 2;
                            continue;
                        }
                        quote = None;
                        i += 1;
                        continue;
                    }
                    text.push(ch);
                    i += 1;
                }
                Some(_) => {
                    text.push(ch);
                    i += 1;
                }
            }
        }
        tokens.push(CmdToken { text, start });
    }
    tokens
}

fn extract_inline_script_basename(expr: &str) -> Option<String> {
    // Pass 1: quoted path ending with a known script extension.
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' || b == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'"' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b && j > start {
                let inner = &expr[start..j];
                if has_ext_in(inner, EXPR_SCRIPT_EXTS) {
                    let base = path_base_name(inner);
                    if !base.is_empty() {
                        return Some(base.to_owned());
                    }
                }
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }

    // Pass 2: unquoted path token inside shell expression.
    for part in expr.split(|c: char| {
        c.is_whitespace() || matches!(c, '\'' | '"' | '(' | ')' | '|' | ';' | '&' | '<' | '>')
    }) {
        if part.is_empty() {
            continue;
        }
        if has_ext_in(part, EXPR_SCRIPT_EXTS) {
            let base = path_base_name(part);
            if !base.is_empty() {
                return Some(base.to_owned());
            }
        }
    }
    None
}

/// Produces a concise one-line summary for a hook command, skipping noisy Windows PowerShell /
/// shell bootstrap flags so the actual script or command stays visible in the timeline header.
pub(crate) fn summarize_hook_command(command: &str) -> String {
    let line = collapse_ws(command);
    if line.is_empty() {
        return String::new();
    }
    let tokens = tokenize_with_offsets(&line);
    if tokens.is_empty() {
        return line;
    }
    let exe = path_base_name(&tokens[0].text);

    if is_powershell_exe(exe) {
        let mut i = 1;
        while i < tokens.len() {
            let token = &tokens[i].text;
            let lower = token.to_ascii_lowercase();
            if looks_truncated(token) && token.starts_with('-') {
                return line;
            }
            if PS_STANDALONE_FLAGS.contains(&lower.as_str()) {
                i += 1;
                continue;
            }
            if PS_VALUE_FLAGS.contains(&lower.as_str()) {
                i += 2;
                continue;
            }
            if lower == "-file" || lower == "-f" {
                if let Some(target) = tokens.get(i + 1) {
                    return format!("{exe} · {}", path_base_name(&target.text));
                }
                break;
            }
            if matches!(lower.as_str(), "-encodedcommand" | "-enc" | "-ec" | "-e") {
                return format!("{exe} -EncodedCommand");
            }
            if lower == "-command" || lower == "-c" {
                let Some(next) = tokens.get(i + 1) else {
                    break;
                };
                let rest = strip_outer_quotes(&line[next.start..]);
                if rest.is_empty() {
                    break;
                }
                return match extract_inline_script_basename(rest) {
                    Some(script) => format!("{exe} · {script}"),
                    None => format!("{exe} · {rest}"),
                };
            }
            if lower.starts_with('-') {
                i += 1;
                continue;
            }
            let rest = strip_outer_quotes(&line[tokens[i].start..]);
            if rest.is_empty() {
                break;
            }
            let script = if has_ext_in(token, SCRIPT_EXTS) {
                Some(path_base_name(token).to_owned())
            } else {
                extract_inline_script_basename(rest)
            };
            return match script {
                Some(script) => format!("{exe} · {script}"),
                None => format!("{exe} · {rest}"),
            };
        }
        return line;
    }

    if is_cmd_exe(exe) {
        let mut i = 1;
        while i < tokens.len() {
            let lower = tokens[i].text.to_ascii_lowercase();
            if CMD_SKIP_FLAGS.contains(&lower.as_str()) {
                i += 1;
                continue;
            }
            if lower == "/c" || lower == "/k" {
                let Some(next) = tokens.get(i + 1) else {
                    break;
                };
                let rest = strip_outer_quotes(&line[next.start..]);
                if rest.is_empty() {
                    break;
                }
                return match extract_inline_script_basename(rest) {
                    Some(script) => format!("{exe} · {script}"),
                    None => format!("{exe} · {rest}"),
                };
            }
            break;
        }
        return line;
    }

    if is_posix_shell_exe(exe) {
        let mut i = 1;
        while i < tokens.len() {
            let lower = tokens[i].text.to_ascii_lowercase();
            if POSIX_SKIP_FLAGS.contains(&lower.as_str()) {
                i += 1;
                continue;
            }
            if matches!(lower.as_str(), "-c" | "-lc" | "-cl") {
                let Some(next) = tokens.get(i + 1) else {
                    break;
                };
                let rest = strip_outer_quotes(&line[next.start..]);
                if rest.is_empty() {
                    break;
                }
                return match extract_inline_script_basename(rest) {
                    Some(script) => format!("{exe} · {script}"),
                    None => format!("{exe} · {rest}"),
                };
            }
            break;
        }
        return line;
    }

    if tokens.len() >= 2 {
        let second = &tokens[1].text;
        if has_ext_in(second, SCRIPT_EXTS) && (second.contains('/') || second.contains('\\')) {
            return format!("{exe} · {}", path_base_name(second));
        }
    }

    line
}

fn strip_repeat_suffix(text: &str) -> (&str, Option<u32>) {
    let trimmed = text.trim_end();
    if !trimmed.ends_with(')') {
        return (trimmed, None);
    }
    let Some(open) = trimmed.rfind('(') else {
        return (trimmed, None);
    };
    let inner = trimmed[open + 1..trimmed.len() - 1].trim();
    let digits = inner
        .strip_prefix('×')
        .or_else(|| inner.strip_prefix('x'))
        .or_else(|| inner.strip_prefix('X'));
    if let Some(digits) = digits
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(parsed) = digits.parse::<u32>()
        && parsed > 1
    {
        return (trimmed[..open].trim_end(), Some(parsed));
    }
    (trimmed, None)
}

fn strip_ascii_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn parse_direct_hook_failed(
    without_repeat: &str,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let after_hook = strip_ascii_prefix_ci(without_repeat, "hook")?;
    let ws_len = after_hook.len() - after_hook.trim_start().len();
    if ws_len == 0 {
        return None;
    }
    let mut rest = strip_ascii_prefix_ci(&after_hook[ws_len..], "failed")?.trim_start();
    let mut hook_event = None;
    let mut hook_matcher = None;
    if let Some(after_open) = rest.strip_prefix('(') {
        let close = after_open.find(')')?;
        let inside = &after_open[..close];
        if inside.contains(['(', '\r', '\n']) {
            return None;
        }
        if let Some(named) = non_empty_trimmed(inside) {
            let (ev, mat) = split_event_matcher(&named);
            hook_event = Some(ev);
            hook_matcher = mat;
        }
        rest = &after_open[close + 1..];
    }
    let after_parens = rest.trim_start();
    if after_parens.is_empty() {
        Some((hook_event, hook_matcher, None))
    } else if let Some(after_colon) = after_parens.strip_prefix(':') {
        Some((hook_event, hook_matcher, non_empty_trimmed(after_colon)))
    } else {
        None
    }
}

/// Parses a hook failure title such as `Hook failed: powershell.exe ...`,
/// `Hook failed (PreToolUse: Bash): ...`, or `PreToolUse hook failed: ...`.
pub(crate) fn parse_hook_failure_title(title: &str) -> Option<ParsedHookFailureTitle> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (without_repeat, repeat_count) = strip_repeat_suffix(trimmed);

    let (mut hook_event, mut hook_matcher, mut remainder) =
        if let Some(direct) = parse_direct_hook_failed(without_repeat) {
            direct
        } else {
            // Pattern 2: `<Event> hook failed[: remainder]`
            let first_ws = without_repeat.find(char::is_whitespace)?;
            let candidate_event = &without_repeat[..first_ws];
            if candidate_event.len() < 2 || !is_event_ident(candidate_event) {
                return None;
            }
            let after_event = without_repeat[first_ws..].trim_start();
            let after_hook = strip_ascii_prefix_ci(after_event, "hook")?;
            let ws_len = after_hook.len() - after_hook.trim_start().len();
            if ws_len == 0 {
                return None;
            }
            let after_failed = strip_ascii_prefix_ci(&after_hook[ws_len..], "failed")?.trim_start();
            if after_failed.is_empty() {
                (Some(candidate_event.to_owned()), None, None)
            } else if let Some(after_colon) = after_failed.strip_prefix(':') {
                (
                    Some(candidate_event.to_owned()),
                    None,
                    non_empty_trimmed(after_colon),
                )
            } else {
                return None;
            }
        };

    // Inline `Event:rest` inside remainder (skipping Windows drive letters `C:\` and URLs `https://`).
    if hook_event.is_none()
        && let Some(rem) = remainder.clone()
        && let Some((candidate, raw_after)) = rem.split_once(':')
        && is_inline_event_ident(candidate)
        && !raw_after.starts_with(['\\', '/'])
    {
        let is_known = is_known_hook_event(candidate);
        let is_tight_pascal = is_pascal_event(candidate)
            && raw_after.chars().next().is_some_and(|c| !c.is_whitespace());
        if (is_known || is_tight_pascal)
            && let Some(candidate_rest) = non_empty_trimmed(raw_after)
        {
            hook_event = Some(candidate.to_owned());
            if is_known && !looks_like_hook_command(candidate, &candidate_rest) {
                hook_matcher = Some(candidate_rest);
                remainder = None;
            } else {
                remainder = Some(candidate_rest);
            }
        }
    }

    Some(ParsedHookFailureTitle {
        hook_event,
        hook_matcher,
        command: remainder,
        repeat_count,
    })
}

fn parse_hook_raw_json(body: &str) -> Option<HookIdentity> {
    let trimmed = body.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = parsed.as_object()?;
    let command = json_non_empty_string(obj, "command")
        .or_else(|| {
            obj.get("command")
                .and_then(serde_json::Value::as_array)
                .and_then(|arr| {
                    let parts: Option<Vec<&str>> =
                        arr.iter().map(serde_json::Value::as_str).collect();
                    parts.and_then(|p| non_empty_trimmed(&p.join(" ")))
                })
        })
        .or_else(|| json_non_empty_string(obj, "hook_command"))
        .or_else(|| json_non_empty_string(obj, "hookCommand"));
    let hook_event = json_non_empty_string(obj, "hook_event")
        .or_else(|| json_non_empty_string(obj, "hookEvent"))
        .or_else(|| json_non_empty_string(obj, "hook_event_name"))
        .or_else(|| json_non_empty_string(obj, "hookEventName"))
        .or_else(|| json_non_empty_string(obj, "event"));
    let hook_name =
        json_non_empty_string(obj, "hook_name").or_else(|| json_non_empty_string(obj, "hookName"));
    let hook_matcher = json_non_empty_string(obj, "hookMatcher")
        .or_else(|| json_non_empty_string(obj, "hook_matcher"))
        .or_else(|| json_non_empty_string(obj, "matcher"));
    Some(describe_hook(hook_event, hook_name, hook_matcher, command))
}

fn is_word_boundary_byte(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 || idx >= bytes.len() {
        return true;
    }
    let prev = bytes[idx - 1];
    let curr = bytes[idx];
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    is_word(prev) != is_word(curr)
}

fn parse_signed_int_at(text: &str, start: usize) -> Option<(i32, usize)> {
    let bytes = text.as_bytes();
    let mut i = start;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    if i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        return None;
    }
    text[start..i].parse::<i32>().ok().map(|v| (v, i))
}

fn find_exit_code_in(text: &str) -> Option<i32> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    // Pattern 1: `\bexit(?:\s+code|_code)\s*[:=]\s*(-?\d+)\b`
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("exit") {
        let idx = pos + rel;
        if is_word_boundary_byte(bytes, idx) {
            let after_exit = &lower[idx + 4..];
            let after_code = if let Some(rest) = after_exit.strip_prefix("_code") {
                Some(rest)
            } else {
                let ws_trimmed = after_exit.trim_start();
                if ws_trimmed.len() < after_exit.len() {
                    ws_trimmed.strip_prefix("code")
                } else {
                    None
                }
            };
            if let Some(after_code) = after_code {
                let trimmed = after_code.trim_start();
                if let Some(after_sep) = trimmed
                    .strip_prefix(':')
                    .or_else(|| trimmed.strip_prefix('='))
                {
                    let num_start = lower.len() - after_sep.trim_start().len();
                    if let Some((code, _)) = parse_signed_int_at(&lower, num_start) {
                        return Some(code);
                    }
                }
            }
        }
        pos = idx + 4;
    }

    // Pattern 2: `\bexited\s+with\s+code\s+(-?\d+)\b`
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("exited") {
        let idx = pos + rel;
        if is_word_boundary_byte(bytes, idx) {
            let rest = &lower[idx + 6..];
            let r1 = rest.trim_start();
            if r1.len() < rest.len()
                && let Some(after_with) = r1.strip_prefix("with")
            {
                let r2 = after_with.trim_start();
                if r2.len() < after_with.len()
                    && let Some(after_code) = r2.strip_prefix("code")
                {
                    let r3 = after_code.trim_start();
                    if r3.len() < after_code.len() {
                        let num_start = lower.len() - r3.len();
                        if let Some((code, _)) = parse_signed_int_at(&lower, num_start) {
                            return Some(code);
                        }
                    }
                }
            }
        }
        pos = idx + 6;
    }

    // Pattern 3: `\(\s*exit\s+(-?\d+)\s*\)`
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find('(') {
        let idx = pos + rel;
        let inner = lower[idx + 1..].trim_start();
        if let Some(after_exit) = inner.strip_prefix("exit") {
            let after_ws = after_exit.trim_start();
            if after_ws.len() < after_exit.len() {
                let num_start = lower.len() - after_ws.len();
                if let Some((code, end)) = parse_signed_int_at(&lower, num_start)
                    && lower[end..].trim_start().starts_with(')')
                {
                    return Some(code);
                }
            }
        }
        pos = idx + 1;
    }

    None
}

/// Extracts an exit code from body output or title, preferring body output.
pub(crate) fn extract_hook_exit_code(title: &str, body: Option<&str>) -> Option<i32> {
    if let Some(body) = body
        && let Some(code) = find_exit_code_in(body)
    {
        return Some(code);
    }
    find_exit_code_in(title)
}

fn is_metadata_line(line: &str) -> bool {
    let Some((head, _)) = line.split_once(':') else {
        return false;
    };
    let key = head.trim().to_ascii_lowercase();
    METADATA_PREFIXES.contains(&key.as_str())
}

fn strip_markdown_bold_label(line: &str) -> Option<(&str, &str)> {
    let (left, right) = line.split_once(':')?;
    let key = left.trim().trim_matches('*').trim();
    Some((key, right))
}

fn first_meaningful_in_lines(lines: &[&str]) -> Option<String> {
    for raw in lines {
        let line = collapse_ws(raw);
        if line.is_empty() || line.starts_with("```") || is_metadata_line(&line) {
            continue;
        }
        return Some(line);
    }
    None
}

/// Extracts the first meaningful diagnostic error line from hook markdown body
/// (preferring `stderr:` / `Error:`, skipping `Command:` fenced blocks and metadata lines).
pub(crate) fn extract_hook_error_preview(body: &str) -> Option<String> {
    let lf = to_lf(body);
    let trimmed = lf.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lines: Vec<&str> = lf.split('\n').collect();

    // Pass 1: explicit `stderr:` or `Error:` sections.
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if let Some((key, rest)) = strip_markdown_bold_label(line)
            && (key.eq_ignore_ascii_case("stderr") || key.eq_ignore_ascii_case("error"))
        {
            let inline = collapse_ws(rest);
            if !inline.is_empty() && !inline.starts_with("```") {
                return Some(inline);
            }
            if rest.trim().is_empty()
                && let Some(found) = first_meaningful_in_lines(&lines[i + 1..])
            {
                return Some(found);
            }
        }
    }

    // Pass 2: first non-metadata line outside a `Command:` fenced block.
    let mut skip_command_block = false;
    let mut in_skipped_fence = false;
    for raw in &lines {
        let line = collapse_ws(raw);
        if in_skipped_fence {
            if line.starts_with("```") {
                in_skipped_fence = false;
                skip_command_block = false;
            }
            continue;
        }
        if let Some((key, rest)) = strip_markdown_bold_label(&line)
            && key.eq_ignore_ascii_case("command")
            && rest.trim().is_empty()
        {
            skip_command_block = true;
            continue;
        }
        if skip_command_block {
            if line.is_empty() {
                continue;
            }
            if line.starts_with("```") {
                in_skipped_fence = true;
                continue;
            }
            skip_command_block = false;
        }
        if line.is_empty() || line.starts_with("```") || is_metadata_line(&line) {
            continue;
        }
        return Some(line);
    }

    None
}

fn extract_content_hook_meta(body: &str) -> ContentHookMeta {
    let lf = to_lf(body);
    let mut meta = ContentHookMeta::default();
    let head_block = lf.trim_start().split("\n\n").next().unwrap_or("");

    for line in lf.lines() {
        let trimmed = line.trim();
        if meta.hook_event.is_none()
            && let Some(rest) = strip_ascii_prefix_ci(trimmed, "hook:")
            && let Some(val) = non_empty_trimmed(rest)
        {
            let (ev, mat) = split_event_matcher(&val);
            meta.hook_event = Some(ev);
            meta.hook_matcher = mat;
            meta.has_structured_meta = true;
        }
        if meta.repeat_count.is_none()
            && let Some(rest) = strip_ascii_prefix_ci(trimmed, "occurrences:")
        {
            let digits = rest
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            if let Ok(parsed) = digits.parse::<u32>()
                && parsed > 1
            {
                meta.repeat_count = Some(parsed);
                meta.has_structured_meta = true;
            }
        }
        if is_metadata_line(trimmed) {
            meta.has_structured_meta = true;
        }
    }

    if meta.hook_event.is_some() {
        for line in head_block.lines() {
            if let Some(rest) = strip_ascii_prefix_ci(line.trim(), "command:")
                && let Some(cmd) = non_empty_trimmed(rest)
            {
                meta.command = Some(cmd);
                break;
            }
        }
    }

    meta
}

fn real_body_slice(body: &str) -> Option<&str> {
    let trimmed = body.trim();
    if trimmed.is_empty()
        || matches!(
            trimmed,
            "Running..." | "Running…" | "Failed" | "Cancelled" | "Canceled"
        )
    {
        None
    } else {
        Some(trimmed)
    }
}

/// Inspects a GPUI `Message::Tool` (`title` + `body`) and returns structured hook-failure metadata
/// when it represents a hook failure; returns `None` for ordinary tool calls.
pub(crate) fn parse_hook_failure_message(title: &str, body: &str) -> Option<ParsedHookFailure> {
    let parsed_title = parse_hook_failure_title(title)?;
    let real_body = real_body_slice(body);

    let from_json = real_body.and_then(parse_hook_raw_json);
    let from_content = if from_json.is_none() {
        real_body.map(extract_content_hook_meta).unwrap_or_default()
    } else {
        ContentHookMeta::default()
    };

    // When `protocol.ts` had no `entry.content`, it placed `entry.rawInput` directly in `body`.
    // Detect plain-command `body` only when it carries no structured markdown metadata/exit/stderr.
    let plain_raw_command = match (real_body, &from_json) {
        (Some(raw), None)
            if !from_content.has_structured_meta
                && !raw.contains('\n')
                && find_exit_code_in(raw).is_none() =>
        {
            let looks_like_same_cmd = parsed_title.command.as_deref().is_some_and(|tcmd| {
                raw == tcmd
                    || (looks_truncated(tcmd) && raw.starts_with(tcmd.trim_end_matches(['…', '.'])))
            });
            let is_shell_cmd = raw.contains(' ') || raw.contains('\\') || raw.contains('/');
            (looks_like_same_cmd || (parsed_title.command.is_none() && is_shell_cmd))
                .then(|| raw.to_owned())
        }
        _ => None,
    };

    let hook_event = parsed_title
        .hook_event
        .clone()
        .or_else(|| from_json.as_ref().and_then(|r| r.hook_event.clone()))
        .or_else(|| from_content.hook_event.clone());
    let mut hook_matcher = parsed_title
        .hook_matcher
        .clone()
        .or_else(|| from_json.as_ref().and_then(|r| r.hook_matcher.clone()))
        .or_else(|| from_content.hook_matcher.clone());
    let repeat_count = parsed_title.repeat_count.or(from_content.repeat_count);

    let raw_command = from_json
        .as_ref()
        .and_then(|r| r.command.clone())
        .or(plain_raw_command);
    let explicit_raw_command = from_json.as_ref().is_some_and(|r| r.explicit_command);

    let mut command = parsed_title.command.clone();
    if let Some(raw_cmd) = raw_command
        && (command.is_none()
            || command.as_deref().is_some_and(looks_truncated)
            || command.as_deref().is_some_and(|c| raw_cmd.len() > c.len()))
    {
        command = Some(raw_cmd);
    }

    if let (Some(cmd), Some(ev)) = (command.as_deref(), hook_event.as_deref()) {
        let prefix = format!("{ev}:");
        if let Some(stripped) = cmd.strip_prefix(&prefix)
            && let Some(clean) = non_empty_trimmed(stripped)
        {
            command = Some(clean);
        }
    }

    // Saved threads from before matcher separation may hold the matcher, or the event alone, as command.
    let may_hold_matcher = parsed_title.hook_matcher.is_none()
        && !explicit_raw_command
        && from_content.command.is_none()
        && from_content.hook_event.is_some();
    if let (Some(cmd), Some(ev)) = (command.clone(), hook_event.as_deref())
        && may_hold_matcher
        && !looks_like_hook_command(ev, &cmd)
    {
        if cmd != ev && hook_matcher.is_none() {
            hook_matcher = Some(cmd);
        }
        command = None;
    }

    let command_summary = command
        .as_deref()
        .map(summarize_hook_command)
        .filter(|s| !s.is_empty());
    let exit_code = extract_hook_exit_code(title, real_body);
    let error_preview =
        if from_json.is_some() || real_body.is_some_and(|raw| command.as_deref() == Some(raw)) {
            None
        } else {
            real_body.and_then(extract_hook_error_preview)
        };

    let has_expandable_detail =
        command.is_some() || real_body.is_some() || !title.trim().is_empty();

    Some(ParsedHookFailure {
        hook_event,
        hook_matcher,
        command,
        command_summary,
        exit_code,
        repeat_count,
        error_preview,
        has_expandable_detail,
    })
}

/// Localized header verb for hook failures (`session:tool.hookFailed`).
pub(crate) fn hook_failed_label(t: Theme) -> &'static str {
    t.tr("Hook failed", "Hook 失败")
}

/// Localized provenance line shown at the top of an expanded hook failure card (`session:tool.hookOrigin`).
pub(crate) fn hook_origin_notice(t: Theme) -> &'static str {
    t.tr(
        "This hook comes from the agent’s own settings, not from Kettu.",
        "这个 Hook 来自智能体自己的设置，不是 Kettu 的。",
    )
}

/// Localized hook event + matcher name (`session:tool.hookName` / `session:tool.hookNameMatcher`).
pub(crate) fn hook_display_name(hook: &ParsedHookFailure, t: Theme) -> Option<String> {
    let event = hook.hook_event.as_deref()?;
    Some(match hook.hook_matcher.as_deref() {
        Some(matcher) => {
            if t.zh {
                format!("{event} Hook（{matcher}）")
            } else {
                format!("{event} hook ({matcher})")
            }
        }
        None => {
            if t.zh {
                format!("{event} Hook")
            } else {
                format!("{event} hook")
            }
        }
    })
}

/// Concise single-line summary beside the "Hook failed" / "Hook 失败" label.
pub(crate) fn hook_failure_summary(hook: &ParsedHookFailure, t: Theme) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(name) = hook_display_name(hook, t) {
        parts.push(name);
    }
    if let Some(summary) = hook.command_summary.as_deref() {
        parts.push(summary.to_owned());
    }
    if let Some(code) = hook.exit_code {
        parts.push(format!("exit {code}"));
    }
    if let Some(repeat) = hook.repeat_count
        && repeat > 1
    {
        parts.push(format!("×{repeat}"));
    }
    if let Some(preview) = hook.error_preview.as_deref()
        && hook.command_summary.as_deref() != Some(preview)
        && hook.command.as_deref() != Some(preview)
    {
        parts.push(preview.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(crate) fn is_long_failed_title(title: &str) -> bool {
    title.chars().count() > FAILED_TITLE_EXPAND_CHARS || title.contains('\n')
}

/// Whether a tool entry should be expandable even when `body` is empty or a sentinel like `"Failed"`.
pub(crate) fn has_expandable_failure_detail(title: &str, body: &str, is_failed: bool) -> bool {
    if parse_hook_failure_message(title, body).is_some_and(|hook| hook.has_expandable_detail) {
        return true;
    }
    is_failed && is_long_failed_title(title)
}

/// Computes the structured sections to render inside an expanded hook failure or failed-tool card
/// so the full untruncated command, title, raw input, and output can always be read and copied.
pub(crate) fn failed_tool_fallback_details(
    title: &str,
    body: &str,
    is_failed: bool,
    hook: Option<&ParsedHookFailure>,
) -> FailedToolFallbackDetails {
    let real_body = real_body_slice(body);
    if let Some(hook) = hook {
        let command = hook.command.clone();
        let trimmed_title = title.trim();
        let (raw_input_detail, body_detail) = match real_body {
            Some(raw) if command.as_deref() == Some(raw) => (None, None),
            Some(raw) if raw.starts_with('{') && parse_hook_raw_json(raw).is_some() => {
                let raw_detail = (raw != trimmed_title).then(|| raw.to_owned());
                (raw_detail, None)
            }
            Some(raw) => (None, Some(raw.to_owned())),
            None => (None, None),
        };
        let title_detail = if command.is_none()
            && raw_input_detail.is_none()
            && body_detail.is_none()
            && !trimmed_title.is_empty()
        {
            Some(trimmed_title.to_owned())
        } else {
            None
        };
        return FailedToolFallbackDetails {
            command,
            title_detail,
            raw_input_detail,
            body_detail,
        };
    }

    if is_failed && real_body.is_none() && is_long_failed_title(title) {
        return FailedToolFallbackDetails {
            command: None,
            title_detail: Some(title.to_owned()),
            raw_input_detail: None,
            body_detail: None,
        };
    }

    FailedToolFallbackDetails {
        command: None,
        title_detail: None,
        raw_input_detail: None,
        body_detail: real_body.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn en_theme() -> Theme {
        Theme {
            dark: false,
            zh: false,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn zh_theme() -> Theme {
        Theme {
            dark: false,
            zh: true,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn parses_hook_failure_titles_including_powershell_events_matchers_and_repeats() {
        let ps = r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\guard-workflow.ps1""#;
        assert_eq!(
            parse_hook_failure_title(&format!("Hook failed: {ps}")),
            Some(ParsedHookFailureTitle {
                hook_event: None,
                hook_matcher: None,
                command: Some(ps.to_owned()),
                repeat_count: None,
            })
        );

        assert_eq!(
            parse_hook_failure_title(
                r#"Hook failed (PreToolUse): powershell.exe -NoProfile -NonInteractive -File "C:\hooks\check.ps1" (×3)"#,
            ),
            Some(ParsedHookFailureTitle {
                hook_event: Some("PreToolUse".to_owned()),
                hook_matcher: None,
                command: Some(
                    r#"powershell.exe -NoProfile -NonInteractive -File "C:\hooks\check.ps1""#
                        .to_owned()
                ),
                repeat_count: Some(3),
            })
        );

        assert_eq!(
            parse_hook_failure_title("Hook failed (SessionStart: startup)"),
            Some(ParsedHookFailureTitle {
                hook_event: Some("SessionStart".to_owned()),
                hook_matcher: Some("startup".to_owned()),
                command: None,
                repeat_count: None,
            })
        );

        assert_eq!(
            parse_hook_failure_title(
                r#"Hook failed: PostToolUse:powershell.exe -NoProfile -NonInteractive -Command "exit 1""#,
            ),
            Some(ParsedHookFailureTitle {
                hook_event: Some("PostToolUse".to_owned()),
                hook_matcher: None,
                command: Some(
                    r#"powershell.exe -NoProfile -NonInteractive -Command "exit 1""#.to_owned()
                ),
                repeat_count: None,
            })
        );

        assert_eq!(
            parse_hook_failure_title("PreToolUse hook failed: node hooks/check.mjs"),
            Some(ParsedHookFailureTitle {
                hook_event: Some("PreToolUse".to_owned()),
                hook_matcher: None,
                command: Some("node hooks/check.mjs".to_owned()),
                repeat_count: None,
            })
        );
    }

    #[test]
    fn does_not_misparsed_drive_letters_urls_or_non_hook_titles() {
        assert_eq!(
            parse_hook_failure_title(r"Hook failed: C:\Users\alice\hooks\check.cmd"),
            Some(ParsedHookFailureTitle {
                hook_event: None,
                hook_matcher: None,
                command: Some(r"C:\Users\alice\hooks\check.cmd".to_owned()),
                repeat_count: None,
            })
        );
        assert_eq!(
            parse_hook_failure_title("Hook failed: https://hooks.example.com/pre-tool"),
            Some(ParsedHookFailureTitle {
                hook_event: None,
                hook_matcher: None,
                command: Some("https://hooks.example.com/pre-tool".to_owned()),
                repeat_count: None,
            })
        );
        assert_eq!(
            parse_hook_failure_title(
                "Hook failed: powershell.exe: The system cannot find the file"
            ),
            Some(ParsedHookFailureTitle {
                hook_event: None,
                hook_matcher: None,
                command: Some("powershell.exe: The system cannot find the file".to_owned()),
                repeat_count: None,
            })
        );
        assert_eq!(parse_hook_failure_title("Read src/app.ts"), None);
        assert_eq!(parse_hook_failure_title(r#"grep "Hook failed" src/"#), None);
        assert_eq!(parse_hook_failure_title(""), None);
    }

    #[test]
    fn summarizes_powershell_cmd_posix_and_direct_interpreter_commands() {
        assert_eq!(
            summarize_hook_command(
                r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\guard-workflow.ps1""#,
            ),
            "powershell.exe · guard-workflow.ps1"
        );
        assert_eq!(
            summarize_hook_command(
                r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -Command "& 'C:\Users\alice\My Scripts\dev loop.ps1' -Strict""#,
            ),
            "powershell.exe · dev loop.ps1"
        );
        assert_eq!(
            summarize_hook_command(
                r#"pwsh.exe -NoProfile -NonInteractive -Command "Write-Error 'missing jq'; exit 1""#,
            ),
            "pwsh.exe · Write-Error 'missing jq'; exit 1"
        );
        assert_eq!(
            summarize_hook_command(
                "powershell.exe -NoProfile -NonInteractive -EncodedCommand JABlAHIAcgA=",
            ),
            "powershell.exe -EncodedCommand"
        );
        assert_eq!(
            summarize_hook_command("powershell.exe -NoProfile -NonInterac…"),
            "powershell.exe -NoProfile -NonInterac…"
        );
        assert_eq!(
            summarize_hook_command(r#"cmd.exe /d /c "C:\Users\alice\hooks\check.cmd""#),
            "cmd.exe · check.cmd"
        );
        assert_eq!(
            summarize_hook_command(r#"/bin/bash -lc "/repo/.claude/hooks/pre-tool.sh""#),
            "bash · pre-tool.sh"
        );
        assert_eq!(
            summarize_hook_command(r#"node "C:\Users\alice\hooks\pre-tool.mjs""#),
            "node · pre-tool.mjs"
        );
    }

    #[test]
    fn builds_bilingual_summary_and_details_for_claude_and_powershell_hooks() {
        let en = en_theme();
        let zh = zh_theme();

        // 1. Claude SessionStart:startup without command.
        let body = "Hook: SessionStart (startup)\nExit code: 1\nOutcome: error";
        let hook = parse_hook_failure_message("Hook failed (SessionStart: startup)", body).unwrap();
        assert_eq!(hook.hook_event.as_deref(), Some("SessionStart"));
        assert_eq!(hook.hook_matcher.as_deref(), Some("startup"));
        assert_eq!(hook.command, None);
        assert_eq!(hook.exit_code, Some(1));
        assert_eq!(
            hook_failure_summary(&hook, en).as_deref(),
            Some("SessionStart hook (startup) · exit 1")
        );
        assert_eq!(
            hook_failure_summary(&hook, zh).as_deref(),
            Some("SessionStart Hook（startup） · exit 1")
        );
        let details = failed_tool_fallback_details(
            "Hook failed (SessionStart: startup)",
            body,
            true,
            Some(&hook),
        );
        assert_eq!(details.command, None);
        assert_eq!(details.body_detail.as_deref(), Some(body));

        // 2. PowerShell hook with matcher, command, exit code, stderr preferred over stdout.
        let ps = r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\check-workflow.ps1""#;
        let ps_title = format!("Hook failed (PreToolUse: Bash): {ps}");
        let ps_body = "Hook: PreToolUse (Bash)\nExit code: 2\n\nstderr:\n```\nHook blocked protected workflow\n```\n\nstdout:\n```\nstdout banner\n```";
        let ps_hook = parse_hook_failure_message(&ps_title, ps_body).unwrap();
        assert_eq!(ps_hook.command.as_deref(), Some(ps));
        assert_eq!(
            ps_hook.command_summary.as_deref(),
            Some("powershell.exe · check-workflow.ps1")
        );
        assert_eq!(ps_hook.exit_code, Some(2));
        assert_eq!(
            ps_hook.error_preview.as_deref(),
            Some("Hook blocked protected workflow")
        );
        assert_eq!(
            hook_failure_summary(&ps_hook, en).as_deref(),
            Some(
                "PreToolUse hook (Bash) · powershell.exe · check-workflow.ps1 · exit 2 · Hook blocked protected workflow"
            )
        );
        assert_eq!(
            hook_failure_summary(&ps_hook, zh).as_deref(),
            Some(
                "PreToolUse Hook（Bash） · powershell.exe · check-workflow.ps1 · exit 2 · Hook blocked protected workflow"
            )
        );
        let ps_details = failed_tool_fallback_details(&ps_title, ps_body, true, Some(&ps_hook));
        assert_eq!(ps_details.command.as_deref(), Some(ps));
        assert_eq!(ps_details.body_detail.as_deref(), Some(ps_body));
    }

    #[test]
    fn recovers_full_command_from_json_body_and_handles_legacy_matcher_threads() {
        let ps = r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\check-workflow.ps1""#;
        let raw_json = serde_json::json!({
            "hookEvent": "PreToolUse",
            "command": ps
        })
        .to_string();
        let hook = parse_hook_failure_message(
            "Hook failed: powershell.exe -NoProfile -NonInterac…",
            &raw_json,
        )
        .unwrap();
        assert_eq!(hook.hook_event.as_deref(), Some("PreToolUse"));
        assert_eq!(hook.command.as_deref(), Some(ps));
        assert_eq!(
            hook.command_summary.as_deref(),
            Some("powershell.exe · check-workflow.ps1")
        );
        let details = failed_tool_fallback_details(
            "Hook failed: powershell.exe -NoProfile -NonInterac…",
            &raw_json,
            true,
            Some(&hook),
        );
        assert_eq!(details.command.as_deref(), Some(ps));
        assert_eq!(details.raw_input_detail.as_deref(), Some(raw_json.as_str()));
        assert_eq!(details.body_detail, None);

        // Legacy thread storing matcher as command.
        let legacy_body =
            "Hook: SessionStart\nExit code: 1\nOutcome: error\nOccurrences: 2 consecutive failures";
        let legacy =
            parse_hook_failure_message("Hook failed (SessionStart): startup (×2)", legacy_body)
                .unwrap();
        assert_eq!(legacy.hook_event.as_deref(), Some("SessionStart"));
        assert_eq!(legacy.hook_matcher.as_deref(), Some("startup"));
        assert_eq!(legacy.command, None);
        assert_eq!(legacy.repeat_count, Some(2));

        // Legacy thread storing event name alone as command.
        let event_only =
            parse_hook_failure_message("Hook failed (Stop): Stop", "Hook: Stop\nExit code: 1")
                .unwrap();
        assert_eq!(event_only.hook_event.as_deref(), Some("Stop"));
        assert_eq!(event_only.hook_matcher, None);
        assert_eq!(event_only.command, None);
    }

    #[test]
    fn expandability_handles_empty_hook_failures_and_long_failed_titles_without_affecting_ok_tools()
    {
        let ps = r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\check.ps1""#;
        assert!(has_expandable_failure_detail(
            &format!("Hook failed: {ps}"),
            "Failed",
            true
        ));
        let hook = parse_hook_failure_message(&format!("Hook failed: {ps}"), "Failed").unwrap();
        let details = failed_tool_fallback_details(
            &format!("Hook failed: {ps}"),
            "Failed",
            true,
            Some(&hook),
        );
        assert_eq!(details.command.as_deref(), Some(ps));
        assert_eq!(details.body_detail, None);

        let long_failed =
            "Failed to invoke external hook runner with powershell.exe -NoProfile -NonInteractive";
        assert!(has_expandable_failure_detail(long_failed, "Failed", true));
        assert_eq!(
            failed_tool_fallback_details(long_failed, "Failed", true, None)
                .title_detail
                .as_deref(),
            Some(long_failed)
        );
        assert!(!has_expandable_failure_detail(long_failed, "", false));
        assert!(!has_expandable_failure_detail("Bash", "Failed", true));
    }

    #[test]
    fn ignores_command_fenced_block_when_extracting_error_preview() {
        let command_only =
            "Hook: PreToolUse\nExit code: 1\n\nCommand:\n```\npowershell.exe -File check.ps1\n```";
        assert_eq!(extract_hook_error_preview(command_only), None);
        assert_eq!(extract_hook_exit_code("", Some(command_only)), Some(1));
    }
}
