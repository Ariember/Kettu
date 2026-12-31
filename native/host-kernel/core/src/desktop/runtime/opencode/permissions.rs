//! Permission requests, question/elicitation forms, and saved-pattern shell safety
//! for OpenCode's server protocol.
//!
//! Mirrors `src/agent-host/opencode/connection.ts` (`ask`, `fill`, `formQuestions`,
//! `questionAnswer`, `formElicitation`), `saved-patterns.ts` (`unsafeSavedPattern`),
//! and `command-safety.ts`. Never auto-grants or widens permissions.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::super::Event;
use super::preflight::{MAX_ID_BYTES, has_any_control_chars};

pub(super) const OPTION_ALLOW: &str = "allow-once";
pub(super) const OPTION_ALWAYS: &str = "allow-always";
pub(super) const OPTION_REJECT: &str = "reject";
pub(super) const OPTION_OTHER: &str = "other";

const MAX_PENDING_REQUESTS: usize = 64;
const MAX_OPTIONS: usize = 64;
const MAX_TEXT_BYTES: usize = 4 * 1024;

#[derive(Clone, Debug)]
struct QuestionField {
    key: String,
    multi_select: bool,
    option_values: Vec<String>,
    allows_custom: bool,
}

#[derive(Clone, Debug)]
enum PendingKind {
    Permission { allow_always_offered: bool },
    QuestionForm { fields: Vec<QuestionField> },
    UrlElicitation,
}

#[derive(Clone, Debug)]
pub(super) enum RequestAction {
    Emit(Event),
    RejectPermission { request_id: String },
    CancelForm { form_id: String },
    Ignore,
}

#[derive(Clone, Debug)]
pub(super) enum ChoiceReply {
    Permission {
        request_id: String,
        decision: &'static str,
    },
    FormReply {
        form_id: String,
        answer: Value,
    },
    FormCancel {
        form_id: String,
    },
}

pub(super) struct RequestTracker {
    pending: HashMap<String, PendingKind>,
}

impl RequestTracker {
    pub(super) fn new() -> Self {
        Self {
            pending: HashMap::new(),
        }
    }

    pub(super) fn clear_request(&mut self, request_id: &str) {
        self.pending.remove(request_id);
    }

    pub(super) fn clear_all(&mut self) {
        self.pending.clear();
    }

    /// Processes a `permission.asked` event payload.
    pub(super) fn handle_permission_asked(&mut self, data: &Value) -> RequestAction {
        let Some(obj) = data.as_object() else {
            return RequestAction::Ignore;
        };
        let Some(id) = clean_id(obj.get("id")) else {
            return RequestAction::Ignore;
        };
        if self.pending.contains_key(&id) {
            return RequestAction::Ignore;
        }
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return RequestAction::RejectPermission { request_id: id };
        }

        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("permission")
            .trim();
        let resources: Vec<String> = obj
            .get("resources")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "*")
                    .take(16)
                    .map(|s| truncate_utf8(s, 256))
                    .collect()
            })
            .unwrap_or_default();

        let saved: Vec<String> = obj
            .get("save")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .take(16)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let allow_always_offered = !saved.is_empty()
            && !saved
                .iter()
                .any(|pattern| unsafe_saved_pattern(action, pattern));

        let mut options = Vec::with_capacity(3);
        options.push(json!({
            "id": OPTION_ALLOW,
            "name": "Allow once",
            "kind": "allow_once",
        }));
        if allow_always_offered {
            let changes = saved
                .iter()
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", ");
            options.push(json!({
                "id": OPTION_ALWAYS,
                "name": format!("Always allow {changes}"),
                "kind": "allow_always",
            }));
        }
        options.push(json!({
            "id": OPTION_REJECT,
            "name": "Reject",
            "kind": "reject_once",
        }));

        let title = if resources.is_empty() {
            truncate_utf8(action, 200)
        } else {
            truncate_utf8(&format!("{action}: {}", resources.join(", ")), 200)
        };
        let detail = obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_utf8(s, MAX_TEXT_BYTES))
            .unwrap_or_else(|| truncate_utf8(&resources.join("\n"), MAX_TEXT_BYTES));

        self.pending.insert(
            id.clone(),
            PendingKind::Permission {
                allow_always_offered,
            },
        );

        RequestAction::Emit(Event::Permission {
            request: id,
            title,
            detail,
            options,
        })
    }

    /// Processes a `form.created` event payload (`data.form`).
    pub(super) fn handle_form_created(&mut self, data: &Value) -> RequestAction {
        let Some(form) = data.get("form").and_then(Value::as_object) else {
            return RequestAction::Ignore;
        };
        let Some(id) = clean_id(form.get("id")) else {
            return RequestAction::Ignore;
        };
        if self.pending.contains_key(&id) {
            return RequestAction::Ignore;
        }
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return RequestAction::CancelForm { form_id: id };
        }

        let Some(raw_fields) = form.get("fields").and_then(Value::as_array) else {
            return RequestAction::CancelForm { form_id: id };
        };
        if raw_fields.is_empty() {
            return RequestAction::CancelForm { form_id: id };
        }

        let is_question = form
            .get("metadata")
            .and_then(|m| m.get("kind"))
            .and_then(Value::as_str)
            == Some("question");

        if is_question {
            return self.build_question_form(id, form, raw_fields);
        }

        self.build_url_elicitation_form(id, form, raw_fields)
    }

    fn build_question_form(
        &mut self,
        id: String,
        form: &Map<String, Value>,
        raw_fields: &[Value],
    ) -> RequestAction {
        let mut fields = Vec::with_capacity(raw_fields.len());
        let mut detail_lines = Vec::new();
        let mut first_options_json = Vec::new();

        for (idx, raw) in raw_fields.iter().take(16).enumerate() {
            let Some(fobj) = raw.as_object() else {
                return RequestAction::CancelForm { form_id: id };
            };
            let Some(key) = fobj
                .get("key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
            else {
                return RequestAction::CancelForm { form_id: id };
            };
            let ftype = fobj.get("type").and_then(Value::as_str).unwrap_or("");
            if ftype != "string" && ftype != "multiselect" {
                return RequestAction::CancelForm { form_id: id };
            }
            let multi_select = ftype == "multiselect";
            let allows_custom = fobj.get("custom").and_then(Value::as_bool).unwrap_or(false);

            let mut option_values = Vec::new();
            if let Some(opts) = fobj.get("options").and_then(Value::as_array) {
                for (opt_idx, opt) in opts.iter().take(MAX_OPTIONS).enumerate() {
                    let Some(oobj) = opt.as_object() else {
                        continue;
                    };
                    let Some(value) = oobj.get("value").and_then(Value::as_str) else {
                        continue;
                    };
                    let label = oobj.get("label").and_then(Value::as_str).unwrap_or(value);
                    option_values.push(value.to_owned());
                    if idx == 0 {
                        let mut entry = Map::new();
                        entry.insert("id".to_owned(), Value::String(format!("answer:{opt_idx}")));
                        entry.insert("name".to_owned(), Value::String(truncate_utf8(label, 256)));
                        entry.insert("kind".to_owned(), Value::String("allow_once".to_owned()));
                        if let Some(desc) = oobj.get("description").and_then(Value::as_str)
                            && !desc.is_empty()
                        {
                            entry.insert(
                                "description".to_owned(),
                                Value::String(truncate_utf8(desc, 512)),
                            );
                        }
                        first_options_json.push(Value::Object(entry));
                    }
                }
            }

            let prompt_line = fobj
                .get("description")
                .and_then(Value::as_str)
                .or_else(|| fobj.get("title").and_then(Value::as_str))
                .unwrap_or(key);
            detail_lines.push(truncate_utf8(prompt_line.trim(), 512));

            fields.push(QuestionField {
                key: key.to_owned(),
                multi_select,
                option_values,
                allows_custom,
            });
        }

        if fields.is_empty() {
            return RequestAction::CancelForm { form_id: id };
        }

        // `Input::Choice` only carries option ids; cancel free-text-only questions with no choices.
        if first_options_json.is_empty() {
            return RequestAction::CancelForm { form_id: id };
        }

        first_options_json.push(json!({
            "id": OPTION_OTHER,
            "name": "Other",
            "kind": "reject_once",
        }));

        let title = form
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_utf8(s, 200))
            .unwrap_or_else(|| {
                detail_lines
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Question".to_owned())
            });
        let detail = truncate_utf8(&detail_lines.join("\n"), MAX_TEXT_BYTES);

        self.pending
            .insert(id.clone(), PendingKind::QuestionForm { fields });

        RequestAction::Emit(Event::Permission {
            request: id,
            title,
            detail,
            options: first_options_json,
        })
    }

    fn build_url_elicitation_form(
        &mut self,
        id: String,
        form: &Map<String, Value>,
        raw_fields: &[Value],
    ) -> RequestAction {
        let shown: Vec<&Map<String, Value>> = raw_fields
            .iter()
            .filter_map(Value::as_object)
            .filter(|f| f.get("hidden").and_then(Value::as_bool) != Some(true))
            .collect();
        if shown.len() != 1 {
            return RequestAction::CancelForm { form_id: id };
        }
        let field = shown[0];
        if field.get("type").and_then(Value::as_str) != Some("external") {
            return RequestAction::CancelForm { form_id: id };
        }
        let Some(url) = field
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| {
                !u.is_empty()
                    && !has_any_control_chars(u)
                    && (u.starts_with("https://") || u.starts_with("http://"))
            })
        else {
            return RequestAction::CancelForm { form_id: id };
        };

        let title = form
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_utf8(s, 200))
            .unwrap_or_else(|| "Open link".to_owned());
        let desc = field
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let detail = if desc.is_empty() {
            truncate_utf8(url, MAX_TEXT_BYTES)
        } else {
            truncate_utf8(&format!("{desc}\n{url}"), MAX_TEXT_BYTES)
        };

        let options = vec![
            json!({
                "id": OPTION_ALLOW,
                "name": "Open",
                "kind": "allow_once",
            }),
            json!({
                "id": OPTION_REJECT,
                "name": "Decline",
                "kind": "reject_once",
            }),
        ];

        self.pending.insert(id.clone(), PendingKind::UrlElicitation);

        RequestAction::Emit(Event::Permission {
            request: id,
            title,
            detail,
            options,
        })
    }

    /// Resolves a user `Input::Choice` against tracked pending permissions and forms.
    pub(super) fn resolve_choice(&mut self, request: &str, option: &str) -> Option<ChoiceReply> {
        let kind = self.pending.remove(request)?;
        match kind {
            PendingKind::Permission {
                allow_always_offered,
            } => {
                let decision = match option {
                    OPTION_ALLOW => "once",
                    OPTION_ALWAYS if allow_always_offered => "always",
                    _ => "reject",
                };
                Some(ChoiceReply::Permission {
                    request_id: request.to_owned(),
                    decision,
                })
            }
            PendingKind::QuestionForm { fields } => {
                match resolve_question_answer(&fields, option) {
                    Some(answer) => Some(ChoiceReply::FormReply {
                        form_id: request.to_owned(),
                        answer,
                    }),
                    None => Some(ChoiceReply::FormCancel {
                        form_id: request.to_owned(),
                    }),
                }
            }
            PendingKind::UrlElicitation => {
                if option == OPTION_ALLOW {
                    Some(ChoiceReply::FormReply {
                        form_id: request.to_owned(),
                        answer: json!({}),
                    })
                } else {
                    Some(ChoiceReply::FormCancel {
                        form_id: request.to_owned(),
                    })
                }
            }
        }
    }
}

fn resolve_question_answer(fields: &[QuestionField], option: &str) -> Option<Value> {
    if let Some(idx_str) = option.strip_prefix("answer:") {
        let idx = idx_str.parse::<usize>().ok()?;
        let first = fields.first()?;
        let value = first.option_values.get(idx)?;
        let mut map = Map::new();
        if first.multi_select {
            map.insert(first.key.clone(), json!([value]));
        } else {
            map.insert(first.key.clone(), Value::String(value.clone()));
        }
        return Some(Value::Object(map));
    }

    // Optional structured JSON answer map for multi-question callers.
    if option.starts_with('{')
        && let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(option)
    {
        let mut out = Map::new();
        for field in fields {
            let Some(val) = raw.get(&field.key) else {
                continue;
            };
            if field.multi_select {
                let items = val.as_array()?;
                let mut chosen = Vec::with_capacity(items.len());
                for item in items {
                    let s = item.as_str()?.trim();
                    if s.is_empty() || has_any_control_chars(s) {
                        return None;
                    }
                    if !field.allows_custom && !field.option_values.iter().any(|v| v == s) {
                        return None;
                    }
                    chosen.push(Value::String(s.to_owned()));
                }
                if !chosen.is_empty() {
                    out.insert(field.key.clone(), Value::Array(chosen));
                }
            } else {
                let s = val.as_str()?.trim();
                if s.is_empty() || has_any_control_chars(s) {
                    return None;
                }
                if !field.allows_custom && !field.option_values.iter().any(|v| v == s) {
                    return None;
                }
                out.insert(field.key.clone(), Value::String(s.to_owned()));
            }
        }
        if !out.is_empty() {
            return Some(Value::Object(out));
        }
    }

    None
}

/// Mirrors `unsafeSavedPattern` in `src/agent-host/opencode/saved-patterns.ts`
/// and fails closed on shell metacharacters, wildcards, destructive/opaque commands,
/// or prefix rules that could write files or run arbitrary commands.
pub(super) fn unsafe_saved_pattern(action: &str, pattern: &str) -> bool {
    if action != "shell" && action != "bash" {
        return false;
    }
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return true;
    }
    let (command, is_prefix) = match trimmed.strip_suffix('*') {
        Some(before) => {
            if !before.ends_with(|c: char| c == ' ' || c == '\t') {
                return true;
            }
            (before.trim_end_matches([' ', '\t']), true)
        }
        None => (trimmed, false),
    };
    // OpenCode treats `*` anywhere in a pattern as a wildcard.
    if command.is_empty() || command.contains('*') {
        return true;
    }
    let Some(steps) = parse_command_steps(command) else {
        return true;
    };
    let last_idx = steps.len().saturating_sub(1);
    for (idx, words) in steps.iter().enumerate() {
        let open = is_prefix && idx == last_idx;
        if unsafe_step(words, open) {
            return true;
        }
        if is_prefix && step_may_write(words) {
            return true;
        }
    }
    false
}

fn parse_command_steps(command: &str) -> Option<Vec<Vec<String>>> {
    let mut steps = Vec::new();
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            ' ' | '\t' => {
                if let Some(w) = word.take() {
                    words.push(w);
                }
            }
            '\'' => {
                let mut j = i + 1;
                let mut buf = String::new();
                while j < chars.len() && chars[j] != '\'' {
                    buf.push(chars[j]);
                    j += 1;
                }
                if j >= chars.len() {
                    return None;
                }
                word.get_or_insert_with(String::new).push_str(&buf);
                i = j;
            }
            '"' => {
                let mut j = i + 1;
                let mut buf = String::new();
                while j < chars.len() && chars[j] != '"' {
                    let d = chars[j];
                    if d == '\\'
                        && let Some(esc) = chars.get(j + 1).copied()
                        && matches!(esc, '$' | '`' | '"' | '\\')
                    {
                        buf.push(esc);
                        j += 2;
                        continue;
                    }
                    if matches!(d, '$' | '`' | '!') || d < ' ' {
                        return None;
                    }
                    buf.push(d);
                    j += 1;
                }
                if j >= chars.len() {
                    return None;
                }
                word.get_or_insert_with(String::new).push_str(&buf);
                i = j;
            }
            '\\' => {
                let esc = next?;
                if esc < ' ' {
                    return None;
                }
                word.get_or_insert_with(String::new).push(esc);
                i += 1;
            }
            '&' | '|' | ';' => {
                if c == '&' {
                    if next != Some('&') {
                        return None;
                    }
                    i += 1;
                } else if c == '|' {
                    if next == Some('&') {
                        return None;
                    }
                    if next == Some('|') {
                        i += 1;
                    }
                } else if next == Some(';') {
                    return None;
                }
                if let Some(w) = word.take() {
                    words.push(w);
                }
                if words.is_empty() {
                    return None;
                }
                steps.push(std::mem::take(&mut words));
            }
            _ if c < ' '
                || c == '\x7f'
                || matches!(
                    c,
                    '$' | '`' | '(' | ')' | '{' | '}' | '<' | '>' | '!' | '*' | '?' | '[' | ']'
                )
                || (c == '#' && word.is_none()) =>
            {
                return None;
            }
            _ => {
                word.get_or_insert_with(String::new).push(c);
            }
        }
        i += 1;
    }

    if let Some(w) = word.take() {
        words.push(w);
    }
    if words.is_empty() {
        return None;
    }
    steps.push(words);
    Some(steps)
}

fn unsafe_step(words: &[String], open: bool) -> bool {
    let mut i = 0;
    while i < words.len() {
        if let Some(safe) = is_plain_env_assignment(&words[i]) {
            if !safe {
                return true;
            }
            i += 1;
        } else {
            break;
        }
    }
    if i >= words.len() {
        return true;
    }

    let rest = &words[i..];
    let cmd_raw = rest[0]
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&rest[0])
        .to_ascii_lowercase();
    let cmd = cmd_raw.strip_suffix(".exe").unwrap_or(&cmd_raw);
    let args = &rest[1..];

    if is_destructive_or_opaque(cmd) || is_shell_or_interpreter(cmd) {
        return true;
    }
    if matches!(
        cmd,
        "env"
            | "command"
            | "builtin"
            | "nohup"
            | "nice"
            | "time"
            | "timeout"
            | "xargs"
            | "npx"
            | "pnpx"
            | "bunx"
            | "uvx"
            | "bun"
            | "deno"
    ) {
        return true;
    }
    if cmd == "find" {
        return open
            || args.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "-delete"
                        | "-exec"
                        | "-execdir"
                        | "-ok"
                        | "-okdir"
                        | "-fprint"
                        | "-fprint0"
                        | "-fprintf"
                        | "-fls"
                )
            });
    }
    if cmd == "sed" {
        return open
            || args.iter().any(|a| {
                a == "-i"
                    || a.starts_with("-i")
                    || a == "--in-place"
                    || a.starts_with("--in-place=")
                    || a == "-f"
                    || a == "--file"
                    || a.starts_with("--file=")
            });
    }
    if cmd == "git" {
        if open && args.is_empty() {
            return true;
        }
        if args.iter().any(|a| {
            a == "-c"
                || a.starts_with("-c")
                || a == "--config-env"
                || a.starts_with("--config-env=")
                || a == "--upload-pack"
                || a == "--exec-path"
        }) {
            return true;
        }
        let sub = args
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str);
        if matches!(
            sub,
            Some(
                "clean"
                    | "reset"
                    | "push"
                    | "rebase"
                    | "checkout"
                    | "switch"
                    | "filter-branch"
                    | "gc"
                    | "config"
            )
        ) {
            return true;
        }
    }
    if matches!(cmd, "curl" | "wget") && (open || args.iter().any(|a| a == "-o" || a == "-O")) {
        return true;
    }
    if open && matches!(cmd, "npm" | "pnpm" | "yarn" | "uv" | "pipx" | "poetry") && args.is_empty()
    {
        return true;
    }
    false
}

fn step_may_write(words: &[String]) -> bool {
    let mut i = 0;
    while i < words.len() && is_plain_env_assignment(&words[i]).is_some() {
        i += 1;
    }
    let Some(first) = words.get(i) else {
        return true;
    };
    let cmd_raw = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_ascii_lowercase();
    let cmd = cmd_raw.strip_suffix(".exe").unwrap_or(&cmd_raw);
    let args = &words[i + 1..];
    if cmd == "git" {
        let sub = args
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str);
        return matches!(
            sub,
            Some("diff" | "show" | "log" | "format-patch" | "archive")
        );
    }
    matches!(
        cmd,
        "tee" | "cp" | "mv" | "install" | "tar" | "unzip" | "patch"
    )
}

fn is_plain_env_assignment(word: &str) -> Option<bool> {
    let eq = word.find('=')?;
    let name = word[..eq].strip_suffix('+').unwrap_or(&word[..eq]);
    if name.is_empty() {
        return None;
    }
    let mut bytes = name.bytes();
    let first = bytes.next()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let safe = matches!(
        name,
        "CI" | "NODE_ENV"
            | "DEBUG"
            | "PORT"
            | "HOST"
            | "TZ"
            | "LANG"
            | "LANGUAGE"
            | "TERM"
            | "COLUMNS"
            | "LINES"
            | "FORCE_COLOR"
            | "NO_COLOR"
            | "CLICOLOR"
            | "CLICOLOR_FORCE"
            | "VERBOSE"
            | "LOG_LEVEL"
            | "RUST_LOG"
            | "RUST_BACKTRACE"
            | "PYTHONUNBUFFERED"
            | "PYTHONDONTWRITEBYTECODE"
            | "NODE_NO_WARNINGS"
            | "GOOS"
            | "GOARCH"
            | "CGO_ENABLED"
    ) || name.starts_with("LC_")
        || name.starts_with("VITE_")
        || name.starts_with("NEXT_PUBLIC_")
        || name.starts_with("REACT_APP_")
        || name.starts_with("PUBLIC_");
    Some(safe)
}

fn is_destructive_or_opaque(cmd: &str) -> bool {
    matches!(
        cmd,
        "rm" | "rmdir"
            | "unlink"
            | "shred"
            | "srm"
            | "dd"
            | "mkfs"
            | "newfs"
            | "format"
            | "truncate"
            | "wipefs"
            | "fdisk"
            | "sfdisk"
            | "parted"
            | "diskutil"
            | "diskpart"
            | "rimraf"
            | "trash"
            | "del"
            | "erase"
            | "rd"
            | "remove-item"
            | "ri"
            | "sudo"
            | "su"
            | "doas"
            | "gsudo"
            | "run0"
            | "pkexec"
            | "runas"
            | "chmod"
            | "chown"
            | "chgrp"
            | "chattr"
            | "chflags"
            | "setfacl"
            | "icacls"
            | "takeown"
            | "kill"
            | "killall"
            | "pkill"
            | "taskkill"
            | "stop-process"
            | "shutdown"
            | "reboot"
            | "halt"
            | "poweroff"
            | "eval"
            | "exec"
            | "source"
            | "."
            | "ssh"
            | "chroot"
            | "nsenter"
            | "unshare"
            | "cmd"
            | "invoke-expression"
            | "iex"
            | "invoke-command"
            | "icm"
    )
}

fn is_shell_or_interpreter(cmd: &str) -> bool {
    matches!(
        cmd,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "csh"
            | "tcsh"
            | "pwsh"
            | "powershell"
            | "node"
            | "nodejs"
            | "py"
            | "perl"
            | "ruby"
            | "php"
            | "lua"
            | "osascript"
    ) || cmd.starts_with("python")
        || cmd.starts_with("pypy")
}

fn clean_id(raw: Option<&Value>) -> Option<String> {
    let text = raw?.as_str()?.trim();
    if text.is_empty() || text.len() > MAX_ID_BYTES || has_any_control_chars(text) {
        return None;
    }
    Some(text.to_owned())
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
