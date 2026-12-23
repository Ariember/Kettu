//! Searchable message content extraction for thread entries.
//!
//! Mirrors `src/agent-host/search/messages.ts` and `@shared/mcp-call` card detection
//! rules directly in Rust so both live writes and SQLite batch indexing share one
//! zero-JS-fallback implementation.

use std::collections::HashSet;

use napi_derive::napi;
use serde_json::{Map, Value};

use crate::js_text::{is_js_whitespace, trim_js, utf16_len};
use crate::message_diff::{
    MessageDiffHunkInput, extract_structured_lines, extract_unstructured_lines, slice_utf16,
};
use crate::thread_query::strip_legacy_bot_context;

const KETTU_SERVER: &str = "kettu";
const GATEWAY_TOOL_NAME: &str = "call_kettu_tool";
const AGY_KETTU_PREFIX: &str = "mcp_kettu_";
const AGY_GATEWAY_TITLE: &str = "mcp_kettu_call_kettu_tool";

pub(crate) const MAX_ORDINARY_TOOL_CHARS: usize = 4_096;
const MAX_WORKFLOW_CARD_CHARS: usize = 65_536;
const MAX_JSON_DEPTH: usize = 6;
const GENUI_FORMAT: i64 = 1;
const DECISION_FORMAT: i64 = 1;

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeIndexedMessage {
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    pub text: String,
    pub is_global: bool,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMessageChanges {
    pub upserts: Vec<NativeIndexedMessage>,
    pub removed: Vec<i64>,
    pub deferred: Vec<i64>,
}

struct McpCall<'a> {
    server: &'a str,
    tool: &'a str,
    direct: bool,
}

fn is_lower_alnum_underscore(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_artifact_write_tool_name(name: &str) -> bool {
    matches!(
        name,
        "create_artifact"
            | "create_artifact_from_type"
            | "update_artifact"
            | "delete_artifact"
            | "restore_artifact_version"
    )
}

fn is_workflow_card_tool_name(name: &str) -> bool {
    matches!(
        name,
        "suggest_workflow" | "create_workflow" | "report_step" | "pick_step_agents"
    )
}

fn mcp_call_of(title: &str) -> Option<McpCall<'_>> {
    let name = trim_js(title);
    // Claude Code / ACP format: /^mcp__(\S+?)__(\S+)$/
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some(sep) = rest.find("__")
    {
        let server = &rest[..sep];
        let tool = &rest[sep + 2..];
        if !server.is_empty()
            && !tool.is_empty()
            && !server.chars().any(is_js_whitespace)
            && !tool.chars().any(is_js_whitespace)
        {
            return Some(McpCall {
                server,
                tool,
                direct: true,
            });
        }
    }
    // Colon format: /^kettu\s*[:：]\s*([a-z0-9_]+)$/
    if let Some(after_kettu) = name.strip_prefix(KETTU_SERVER) {
        let after_ws = after_kettu.trim_start_matches(is_js_whitespace);
        let after_colon = after_ws
            .strip_prefix(':')
            .or_else(|| after_ws.strip_prefix('\u{FF1A}'));
        if let Some(tail) = after_colon {
            let tool = tail.trim_start_matches(is_js_whitespace);
            if is_lower_alnum_underscore(tool) {
                return Some(McpCall {
                    server: KETTU_SERVER,
                    tool,
                    direct: true,
                });
            }
        }
        // Other format: /^kettu([_./])([a-z0-9_]+)$/
        let mut chars = after_kettu.chars();
        if let Some(sep) = chars.next()
            && matches!(sep, '_' | '.' | '/')
        {
            let tool = chars.as_str();
            if is_lower_alnum_underscore(tool) {
                return Some(McpCall {
                    server: KETTU_SERVER,
                    tool,
                    direct: sep != '.',
                });
            }
        }
    }
    None
}

fn mcp_calls_of(title: &str) -> Option<Vec<McpCall<'_>>> {
    let mut out = Vec::new();
    for part in title.split(',') {
        out.push(mcp_call_of(part)?);
    }
    Some(out)
}

fn is_kettu_gateway_title(title: &str) -> bool {
    let trimmed = trim_js(title);
    if let Some(single) = mcp_call_of(trimmed) {
        return single.server == KETTU_SERVER && single.tool == GATEWAY_TOOL_NAME;
    }
    trimmed == AGY_GATEWAY_TITLE || trimmed == GATEWAY_TOOL_NAME
}

fn parse_object_record(value: Option<&Value>) -> Option<Map<String, Value>> {
    match value? {
        Value::Object(map) => Some(map.clone()),
        Value::String(s) => {
            let trimmed = trim_js(s);
            if !trimmed.starts_with('{') {
                return None;
            }
            match serde_json::from_str::<Value>(trimmed).ok()? {
                Value::Object(map) => Some(map),
                _ => None,
            }
        }
        _ => None,
    }
}

fn kettu_gateway_tool_of(title: &str, raw_input: Option<&Value>) -> Option<String> {
    if !is_kettu_gateway_title(title) {
        return None;
    }
    let input = parse_object_record(raw_input)?;
    if let Some(raw_server) = input.get("server")
        && !raw_server.is_null()
    {
        let server = trim_js(raw_server.as_str()?);
        if !server.is_empty() && server != KETTU_SERVER {
            return None;
        }
    }
    let tool = trim_js(input.get("tool")?.as_str()?);
    if tool.is_empty() {
        return None;
    }
    let args_val = input.get("arguments")?;
    if args_val.is_null() {
        return None;
    }
    parse_object_record(Some(args_val))?;
    Some(tool.to_owned())
}

fn split_shell_commands(command: &str) -> Vec<Vec<String>> {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;

    let push_token = |tokens: &mut Vec<String>, current: &mut String, has_token: &mut bool| {
        if !*has_token {
            return;
        }
        tokens.push(std::mem::take(current));
        *has_token = false;
    };
    let push_segment = |segments: &mut Vec<Vec<String>>,
                        tokens: &mut Vec<String>,
                        current: &mut String,
                        has_token: &mut bool| {
        push_token(tokens, current, has_token);
        if !tokens.is_empty() {
            segments.push(std::mem::take(tokens));
        }
    };

    let chars: Vec<char> = command.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if quote == Some('\'') {
            if ch == '\'' {
                quote = None;
            } else {
                current.push(ch);
            }
            i += 1;
            continue;
        }
        if quote == Some('"') {
            if ch == '"' {
                quote = None;
            } else if ch == '\\' && i + 1 < chars.len() {
                i += 1;
                current.push(chars[i]);
            } else {
                current.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            has_token = true;
            i += 1;
            continue;
        }
        if ch == '\\' && i + 1 < chars.len() {
            i += 1;
            current.push(chars[i]);
            has_token = true;
            i += 1;
            continue;
        }
        if ch == ';' || ch == '\n' || ch == '\r' {
            push_segment(&mut segments, &mut tokens, &mut current, &mut has_token);
            i += 1;
            continue;
        }
        if (ch == '&' || ch == '|') && i + 1 < chars.len() && chars[i + 1] == ch {
            push_segment(&mut segments, &mut tokens, &mut current, &mut has_token);
            i += 2;
            continue;
        }
        if is_js_whitespace(ch) {
            push_token(&mut tokens, &mut current, &mut has_token);
            i += 1;
            continue;
        }
        current.push(ch);
        has_token = true;
        i += 1;
    }
    push_segment(&mut segments, &mut tokens, &mut current, &mut has_token);
    segments
}

fn is_env_assignment(token: &str) -> bool {
    let Some(eq) = token.find('=') else {
        return false;
    };
    let name = &token[..eq];
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn shell_kettu_tool_name(cmd: &str) -> Option<&str> {
    // Matches /^mcp__?kettu__?([a-z0-9_]+)$/
    let after_mcp = cmd
        .strip_prefix("mcp__")
        .or_else(|| cmd.strip_prefix("mcp_"))?;
    let after_server = after_mcp.strip_prefix(KETTU_SERVER)?;
    let tool = after_server
        .strip_prefix("__")
        .or_else(|| after_server.strip_prefix('_'))?;
    is_lower_alnum_underscore(tool).then_some(tool)
}

fn is_workflow_tool_of_shell(trimmed: &str) -> bool {
    let Some(after_dollar) = trimmed.strip_prefix('$') else {
        return false;
    };
    let rest = after_dollar.trim_start_matches(is_js_whitespace);
    if rest.len() == after_dollar.len() {
        return false;
    }
    let segments = split_shell_commands(rest);
    for tokens in segments.iter().rev() {
        let mut idx = 0usize;
        while idx < tokens.len() && is_env_assignment(&tokens[idx]) {
            idx += 1;
        }
        let Some(cmd) = tokens.get(idx) else {
            continue;
        };
        let Some(tool) = shell_kettu_tool_name(cmd) else {
            continue;
        };
        if !is_workflow_card_tool_name(tool) {
            continue;
        }
        if tokens[idx + 1..]
            .iter()
            .any(|arg| arg == "--help" || arg == "-h")
        {
            continue;
        }
        return true;
    }
    false
}

fn is_workflow_tool_of_title(title: &str) -> bool {
    let trimmed = trim_js(title);
    if let Some(single) = mcp_call_of(trimmed) {
        return single.server == KETTU_SERVER && is_workflow_card_tool_name(single.tool);
    }
    if let Some(multi) = mcp_calls_of(trimmed) {
        for call in multi.iter().rev() {
            if call.server == KETTU_SERVER && is_workflow_card_tool_name(call.tool) {
                return true;
            }
        }
        return false;
    }
    if let Some(tool) = trimmed.strip_prefix(AGY_KETTU_PREFIX) {
        return is_workflow_card_tool_name(tool);
    }
    if is_workflow_tool_of_shell(trimmed) {
        return true;
    }
    is_workflow_card_tool_name(trimmed)
}

fn is_workflow_card(entry: &Map<String, Value>) -> bool {
    let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
    if is_workflow_tool_of_title(title) {
        return true;
    }
    kettu_gateway_tool_of(title, entry.get("rawInput"))
        .is_some_and(|tool| is_workflow_card_tool_name(&tool))
}

fn is_artifact_write_tool(entry: &Map<String, Value>) -> bool {
    let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
    let tool = match mcp_call_of(title) {
        Some(call) => {
            if call.server == KETTU_SERVER && call.direct {
                Some(call.tool)
            } else {
                None
            }
        }
        None => Some(trim_js(title)),
    };
    tool.is_some_and(is_artifact_write_tool_name)
}

fn has_defined_field(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key).is_some_and(|value| !value.is_null())
}

fn is_plan_card(entry: &Map<String, Value>) -> bool {
    has_defined_field(entry, "planVersion")
        || entry
            .get("permission")
            .and_then(Value::as_object)
            .is_some_and(|perm| has_defined_field(perm, "plan"))
}

fn is_question_card(entry: &Map<String, Value>) -> bool {
    has_defined_field(entry, "question")
        || entry
            .get("permission")
            .and_then(Value::as_object)
            .is_some_and(|perm| has_defined_field(perm, "questions"))
        || entry
            .get("permissionResult")
            .and_then(Value::as_object)
            .is_some_and(|res| has_defined_field(res, "questions"))
}

fn is_elicitation_card(entry: &Map<String, Value>) -> bool {
    has_defined_field(entry, "elicitation")
        || entry
            .get("permission")
            .and_then(Value::as_object)
            .is_some_and(|perm| has_defined_field(perm, "elicitation"))
}

pub(crate) fn is_global_tool_card(entry: &Map<String, Value>) -> bool {
    is_plan_card(entry)
        || is_question_card(entry)
        || is_elicitation_card(entry)
        || is_workflow_card(entry)
}

struct TextCollector {
    parts: Vec<String>,
    seen: HashSet<String>,
    total: usize,
    limit: Option<usize>,
}

impl TextCollector {
    fn new(limit: Option<usize>) -> Self {
        Self {
            parts: Vec::new(),
            seen: HashSet::new(),
            total: 0,
            limit,
        }
    }

    fn push_text(&mut self, value: Option<&str>) {
        let Some(raw) = value else {
            return;
        };
        if raw.is_empty() {
            return;
        }
        let trimmed = trim_js(raw);
        if trimmed.is_empty() || self.seen.contains(trimmed) {
            return;
        }
        if let Some(limit) = self.limit {
            let sep = usize::from(!self.parts.is_empty());
            let Some(remaining) = limit.checked_sub(self.total.saturating_add(sep)) else {
                return;
            };
            if remaining == 0 {
                return;
            }
            let piece = slice_utf16(trimmed, remaining);
            if piece.is_empty() {
                return;
            }
            let piece_len = utf16_len(piece);
            let owned = piece.to_owned();
            self.seen.insert(owned.clone());
            self.parts.push(owned);
            self.total += piece_len + usize::from(self.parts.len() > 1);
            return;
        }
        let trimmed_len = utf16_len(trimmed);
        let owned = trimmed.to_owned();
        self.seen.insert(owned.clone());
        self.parts.push(owned);
        self.total += trimmed_len + usize::from(self.parts.len() > 1);
    }

    fn at_limit(&self) -> bool {
        self.limit.is_some_and(|limit| self.total >= limit)
    }

    fn finish(self) -> String {
        self.parts.join("\n")
    }
}

fn collect_structured_strings(value: &Value, collector: &mut TextCollector, depth: usize) {
    if depth > MAX_JSON_DEPTH || value.is_null() || collector.at_limit() {
        return;
    }
    match value {
        Value::String(s) => collector.push_text(Some(s.as_str())),
        Value::Array(items) => {
            for item in items {
                collect_structured_strings(item, collector, depth + 1);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_structured_strings(item, collector, depth + 1);
            }
        }
        _ => {}
    }
}

fn collect_raw_input(raw_input: Option<&str>, collector: &mut TextCollector) {
    let Some(raw) = raw_input else {
        return;
    };
    if raw.is_empty() {
        return;
    }
    let trimmed = trim_js(raw);
    if trimmed.is_empty() {
        return;
    }
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        && (parsed.is_object() || parsed.is_array())
    {
        let before = collector.parts.len();
        collect_structured_strings(&parsed, collector, 0);
        if collector.parts.len() > before {
            return;
        }
    }
    collector.push_text(Some(trimmed));
}

fn ref_text(ref_obj: &Map<String, Value>) -> Option<String> {
    let kind = ref_obj.get("kind").and_then(Value::as_str)?;
    match kind {
        "link" => {
            let name = ref_obj.get("name").and_then(Value::as_str).unwrap_or("");
            let uri = ref_obj.get("uri").and_then(Value::as_str).unwrap_or("");
            if !name.is_empty() && name != uri {
                Some(format!("{name}\n{uri}"))
            } else if !uri.is_empty() {
                Some(uri.to_owned())
            } else if !name.is_empty() {
                Some(name.to_owned())
            } else {
                Some(String::new())
            }
        }
        "attachment" => ref_obj
            .get("attachment")
            .and_then(Value::as_object)
            .and_then(|att| att.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        "terminal" | "page" | "device" | "plugin" | "audio" | "video" => ref_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        "unsupported" => ref_obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_owned),
        "image" => None,
        _ => None,
    }
}

fn hunks_of_diff(diff: &Map<String, Value>) -> Option<Vec<MessageDiffHunkInput>> {
    if let Some(hunks) = diff.get("hunks").and_then(Value::as_array)
        && !hunks.is_empty()
    {
        let mut out = Vec::with_capacity(hunks.len());
        for hunk in hunks {
            let obj = hunk.as_object()?;
            let old_text = obj.get("oldText").and_then(Value::as_str)?.to_owned();
            let new_text = obj.get("newText").and_then(Value::as_str)?.to_owned();
            out.push(MessageDiffHunkInput { old_text, new_text });
        }
        return Some(out);
    }
    if diff.get("oldStart").is_some_and(|v| !v.is_null())
        && diff.get("newStart").is_some_and(|v| !v.is_null())
        && let Some(old_text) = diff.get("oldText").and_then(Value::as_str)
        && let Some(new_text) = diff.get("newText").and_then(Value::as_str)
    {
        return Some(vec![MessageDiffHunkInput {
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
        }]);
    }
    None
}

fn collect_diff_text(diff: &Map<String, Value>, collector: &mut TextCollector) {
    collector.push_text(diff.get("path").and_then(Value::as_str));
    let old_text = diff.get("oldText").and_then(Value::as_str);
    let new_text = diff.get("newText").and_then(Value::as_str).unwrap_or("");
    if old_text.is_none() {
        collector.push_text(Some(new_text));
        return;
    }
    let remaining = collector.limit.map(|limit| {
        limit.saturating_sub(
            collector
                .total
                .saturating_add(usize::from(!collector.parts.is_empty())),
        )
    });
    if matches!(remaining, Some(0)) {
        return;
    }

    let lines = if let Some(hunks) = hunks_of_diff(diff) {
        extract_structured_lines(&hunks, remaining, None, Some(&collector.seen))
    } else {
        let old = old_text.unwrap_or("");
        if old == new_text {
            Vec::new()
        } else {
            extract_unstructured_lines(old, new_text, remaining, None, Some(&collector.seen))
        }
    };
    for line in lines {
        collector.push_text(Some(line.as_str()));
    }
}

fn collect_tool_content(
    content: &[Value],
    collector: &mut TextCollector,
    skip_modified_diffs: bool,
) {
    for item in content {
        if collector.at_limit() {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("markdown") => collector.push_text(obj.get("markdown").and_then(Value::as_str)),
            Some("diff") => {
                if skip_modified_diffs && obj.get("oldText").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                collect_diff_text(obj, collector);
            }
            Some("ref") => {
                if let Some(ref_obj) = obj.get("ref").and_then(Value::as_object)
                    && let Some(text) = ref_text(ref_obj)
                {
                    collector.push_text(Some(text.as_str()));
                }
            }
            _ => {}
        }
    }
}

fn plan_card_text(entry: &Map<String, Value>) -> String {
    let mut collector = TextCollector::new(None);
    if let Some(markdown) = entry
        .get("permission")
        .and_then(Value::as_object)
        .and_then(|perm| perm.get("plan"))
        .and_then(Value::as_object)
        .and_then(|plan| plan.get("markdown"))
        .and_then(Value::as_str)
    {
        collector.push_text(Some(markdown));
    }
    if let Some(content) = entry.get("content").and_then(Value::as_array) {
        for item in content {
            if let Some(obj) = item.as_object()
                && obj.get("type").and_then(Value::as_str) == Some("markdown")
            {
                collector.push_text(obj.get("markdown").and_then(Value::as_str));
            }
        }
    }
    if let Some(res) = entry.get("permissionResult").and_then(Value::as_object) {
        collector.push_text(res.get("note").and_then(Value::as_str));
    }
    if collector.parts.is_empty() {
        collector.push_text(entry.get("title").and_then(Value::as_str));
    }
    collector.finish()
}

fn question_card_text(entry: &Map<String, Value>) -> String {
    let mut collector = TextCollector::new(None);
    collector.push_text(entry.get("question").and_then(Value::as_str));
    if let Some(perm) = entry.get("permission").and_then(Value::as_object) {
        if let Some(questions) = perm.get("questions").and_then(Value::as_array) {
            for q in questions {
                let Some(q_obj) = q.as_object() else {
                    continue;
                };
                collector.push_text(q_obj.get("header").and_then(Value::as_str));
                collector.push_text(q_obj.get("question").and_then(Value::as_str));
                if let Some(options) = q_obj.get("options").and_then(Value::as_array) {
                    for opt in options {
                        if let Some(opt_obj) = opt.as_object() {
                            collector.push_text(opt_obj.get("label").and_then(Value::as_str));
                            collector.push_text(opt_obj.get("description").and_then(Value::as_str));
                        }
                    }
                }
            }
        } else if has_defined_field(entry, "question")
            && let Some(options) = perm.get("options").and_then(Value::as_array)
        {
            for opt in options {
                if let Some(opt_obj) = opt.as_object() {
                    collector.push_text(opt_obj.get("name").and_then(Value::as_str));
                    collector.push_text(opt_obj.get("description").and_then(Value::as_str));
                }
            }
        }
    }
    if let Some(res) = entry.get("permissionResult").and_then(Value::as_object) {
        if let Some(questions) = res.get("questions").and_then(Value::as_array) {
            for answered in questions {
                if let Some(ans_obj) = answered.as_object() {
                    collector.push_text(ans_obj.get("question").and_then(Value::as_str));
                    collector.push_text(ans_obj.get("answer").and_then(Value::as_str));
                }
            }
        }
        collector.push_text(res.get("name").and_then(Value::as_str));
        collector.push_text(res.get("note").and_then(Value::as_str));
    }
    collector.finish()
}

fn elicitation_card_text(entry: &Map<String, Value>) -> String {
    let mut collector = TextCollector::new(None);
    if let Some(pending) = entry
        .get("permission")
        .and_then(Value::as_object)
        .and_then(|perm| perm.get("elicitation"))
        .and_then(Value::as_object)
    {
        collector.push_text(pending.get("server").and_then(Value::as_str));
        collector.push_text(pending.get("message").and_then(Value::as_str));
        if pending.get("kind").and_then(Value::as_str) == Some("url") {
            collector.push_text(pending.get("url").and_then(Value::as_str));
        } else if let Some(fields) = pending.get("fields").and_then(Value::as_array) {
            for field in fields {
                let Some(f_obj) = field.as_object() else {
                    continue;
                };
                collector.push_text(f_obj.get("title").and_then(Value::as_str));
                collector.push_text(f_obj.get("description").and_then(Value::as_str));
                if matches!(
                    f_obj.get("type").and_then(Value::as_str),
                    Some("choice" | "choices")
                ) && let Some(choices) = f_obj.get("choices").and_then(Value::as_array)
                {
                    for choice in choices {
                        if let Some(c_obj) = choice.as_object() {
                            collector.push_text(c_obj.get("label").and_then(Value::as_str));
                        }
                    }
                }
            }
        }
    }
    if let Some(elicit) = entry.get("elicitation").and_then(Value::as_object) {
        collector.push_text(elicit.get("server").and_then(Value::as_str));
        collector.push_text(elicit.get("url").and_then(Value::as_str));
    }
    if let Some(res) = entry.get("permissionResult").and_then(Value::as_object)
        && let Some(fields) = res.get("fields").and_then(Value::as_array)
    {
        for field in fields {
            if let Some(f_obj) = field.as_object() {
                collector.push_text(f_obj.get("title").and_then(Value::as_str));
                collector.push_text(f_obj.get("value").and_then(Value::as_str));
            }
        }
    }
    collector.finish()
}

fn workflow_card_text(entry: &Map<String, Value>) -> String {
    let mut collector = TextCollector::new(Some(MAX_WORKFLOW_CARD_CHARS));
    if let Some(structured) = entry.get("structured")
        && !structured.is_null()
    {
        collect_structured_strings(structured, &mut collector, 0);
    }
    if let Some(content) = entry.get("content").and_then(Value::as_array) {
        collect_tool_content(content, &mut collector, false);
    }
    collect_raw_input(
        entry.get("rawInput").and_then(Value::as_str),
        &mut collector,
    );
    if collector.parts.is_empty() {
        collector.push_text(entry.get("title").and_then(Value::as_str));
    }
    collector.finish()
}

fn ordinary_tool_text(entry: &Map<String, Value>) -> String {
    // Completed artifact write tools are replaced by artifact cards and omitted.
    if entry.get("status").and_then(Value::as_str) == Some("completed")
        && is_artifact_write_tool(entry)
    {
        return String::new();
    }
    let mut collector = TextCollector::new(Some(MAX_ORDINARY_TOOL_CHARS));
    collector.push_text(entry.get("title").and_then(Value::as_str));
    collector.push_text(entry.get("label").and_then(Value::as_str));
    collector.push_text(entry.get("description").and_then(Value::as_str));
    if let Some(perm) = entry.get("permission").and_then(Value::as_object) {
        collector.push_text(perm.get("reason").and_then(Value::as_str));
        collector.push_text(
            perm.get("autoReview")
                .and_then(Value::as_object)
                .and_then(|ar| ar.get("trigger"))
                .and_then(Value::as_object)
                .and_then(|tr| tr.get("detail"))
                .and_then(Value::as_str),
        );
    }
    if let Some(locations) = entry.get("locations").and_then(Value::as_array) {
        for loc in locations {
            if let Some(loc_obj) = loc.as_object() {
                collector.push_text(loc_obj.get("path").and_then(Value::as_str));
            }
        }
    }
    let content = entry.get("content").and_then(Value::as_array);
    if let Some(items) = content {
        for item in items {
            if let Some(obj) = item.as_object()
                && obj.get("type").and_then(Value::as_str) == Some("diff")
            {
                collector.push_text(obj.get("path").and_then(Value::as_str));
            }
        }
        // Prioritize modified diff lines over rawInput so huge file contents cannot starve changes.
        for item in items {
            if collector.at_limit() {
                break;
            }
            if let Some(obj) = item.as_object()
                && obj.get("type").and_then(Value::as_str) == Some("diff")
                && obj.get("oldText").is_some_and(|v| !v.is_null())
            {
                collect_diff_text(obj, &mut collector);
            }
        }
    }
    collect_raw_input(
        entry.get("rawInput").and_then(Value::as_str),
        &mut collector,
    );
    if let Some(items) = content {
        collect_tool_content(items, &mut collector, true);
    }
    if let Some(res) = entry.get("permissionResult").and_then(Value::as_object) {
        collector.push_text(res.get("note").and_then(Value::as_str));
    }
    collector.finish()
}

fn tool_text(entry: &Map<String, Value>) -> String {
    if is_plan_card(entry) {
        return plan_card_text(entry);
    }
    if is_question_card(entry) {
        return question_card_text(entry);
    }
    if is_elicitation_card(entry) {
        return elicitation_card_text(entry);
    }
    if is_workflow_card(entry) {
        return workflow_card_text(entry);
    }
    ordinary_tool_text(entry)
}

pub(crate) fn is_searchable_kind(kind: &str) -> bool {
    matches!(
        kind,
        "user" | "agent" | "genui" | "decision" | "tool" | "thought"
    )
}

fn is_truthy_json(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

pub(crate) fn message_text_from_value(entry: &Map<String, Value>) -> String {
    let Some(kind) = entry.get("kind").and_then(Value::as_str) else {
        return String::new();
    };
    match kind {
        "agent" | "thought" => entry
            .get("markdown")
            .and_then(Value::as_str)
            .map(trim_js)
            .unwrap_or("")
            .to_owned(),
        "tool" => tool_text(entry),
        "genui" => {
            let mut parts: Vec<&str> = Vec::with_capacity(3);
            if let Some(t) = entry.get("title").and_then(Value::as_str).map(trim_js)
                && !t.is_empty()
            {
                parts.push(t);
            }
            if let Some(m) = entry
                .get("fallbackMarkdown")
                .and_then(Value::as_str)
                .map(trim_js)
                && !m.is_empty()
            {
                parts.push(m);
            }
            if let Some(s) = entry
                .get("submission")
                .and_then(Value::as_object)
                .and_then(|sub| sub.get("summary"))
                .and_then(Value::as_str)
                .map(trim_js)
                && !s.is_empty()
            {
                parts.push(s);
            }
            parts.join("\n")
        }
        "decision" => {
            let mut parts: Vec<&str> = Vec::with_capacity(3);
            if let Some(t) = entry.get("title").and_then(Value::as_str).map(trim_js)
                && !t.is_empty()
            {
                parts.push(t);
            }
            if let Some(m) = entry
                .get("fallbackMarkdown")
                .and_then(Value::as_str)
                .map(trim_js)
                && !m.is_empty()
            {
                parts.push(m);
            }
            if let Some(n) = entry
                .get("answer")
                .and_then(Value::as_object)
                .and_then(|ans| ans.get("note"))
                .and_then(Value::as_str)
                .map(trim_js)
                && !n.is_empty()
            {
                parts.push(n);
            }
            parts.join("\n")
        }
        "user" => {
            if is_truthy_json(entry.get("approval")) || is_truthy_json(entry.get("kettu")) {
                return String::new();
            }
            let Some(content) = entry.get("content").and_then(Value::as_array) else {
                return String::new();
            };
            let mut texts: Vec<&str> = Vec::new();
            for part in content {
                let Some(obj) = part.as_object() else {
                    continue;
                };
                if obj.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                let Some(text) = obj.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let stripped = strip_legacy_bot_context(text);
                if stripped.len() != text.len() && stripped.is_empty() {
                    continue;
                }
                texts.push(stripped);
            }
            trim_js(&texts.join("\n")).to_owned()
        }
        _ => String::new(),
    }
}

pub(crate) fn is_deferred_entry(entry: &Map<String, Value>) -> bool {
    let Some(kind) = entry.get("kind").and_then(Value::as_str) else {
        return false;
    };
    if matches!(kind, "agent" | "thought")
        && entry.get("streaming").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    if kind == "tool"
        && matches!(
            entry.get("status").and_then(Value::as_str),
            Some("pending" | "in_progress")
        )
        && !is_global_tool_card(entry)
    {
        return true;
    }
    false
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn is_string_or_null(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Null | Value::String(_)))
}

fn is_valid_attachment(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.get("id").is_some_and(Value::is_string)
        && matches!(
            obj.get("type").and_then(Value::as_str),
            Some("image" | "file" | "folder" | "text")
        )
        && obj.get("name").is_some_and(Value::is_string)
        && is_string_or_null(obj.get("uri"))
        && is_string_or_null(obj.get("mimeType"))
        && matches!(obj.get("size"), Some(Value::Null | Value::Number(_)))
        && match obj.get("sent") {
            Some(Value::Null) => true,
            Some(Value::String(s)) => {
                matches!(s.as_str(), "image" | "embedded" | "linked" | "inline")
            }
            _ => false,
        }
        && is_string_or_null(obj.get("thumb"))
        && is_string_or_null(obj.get("blob"))
        && match obj.get("animated") {
            None | Some(Value::Bool(true)) => true,
            _ => false,
        }
}

fn is_valid_content_ref(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("kind").and_then(Value::as_str) {
        Some("image") => {
            obj.get("mimeType").is_some_and(Value::is_string)
                && (obj.get("data").is_some_and(Value::is_string)
                    || obj
                        .get("blob")
                        .and_then(Value::as_str)
                        .is_some_and(is_hex64))
        }
        Some("audio" | "video") => {
            obj.get("mimeType").is_some_and(Value::is_string)
                && (obj.get("data").is_some_and(Value::is_string)
                    || obj
                        .get("blob")
                        .and_then(Value::as_str)
                        .is_some_and(|blob| !blob.is_empty()))
                && obj.get("size").is_some_and(Value::is_number)
                && is_string_or_null(obj.get("name"))
        }
        Some("link") => {
            obj.get("uri").is_some_and(Value::is_string)
                && obj.get("name").is_some_and(Value::is_string)
        }
        Some("terminal") => {
            obj.get("terminalId").is_some_and(Value::is_string)
                && obj.get("name").is_some_and(Value::is_string)
        }
        Some("page") => {
            obj.get("tabId").is_some_and(Value::is_string)
                && obj.get("name").is_some_and(Value::is_string)
        }
        Some("device") => {
            obj.get("deviceId").is_some_and(Value::is_string)
                && obj.get("name").is_some_and(Value::is_string)
        }
        Some("plugin") => {
            obj.get("pluginId").is_some_and(Value::is_string)
                && obj.get("source").is_some_and(Value::is_string)
                && obj.get("item").is_some_and(Value::is_string)
                && obj.get("word").is_some_and(Value::is_string)
                && obj.get("name").is_some_and(Value::is_string)
        }
        Some("attachment") => obj.get("attachment").is_some_and(is_valid_attachment),
        Some("unsupported") => obj.get("label").is_some_and(Value::is_string),
        _ => false,
    }
}

fn is_valid_user_content(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("text") => obj.get("text").is_some_and(Value::is_string),
        Some("ref") => obj.get("ref").is_some_and(is_valid_content_ref),
        _ => false,
    }
}

fn is_valid_tool_content(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("markdown") => {
            obj.get("markdown").is_some_and(Value::is_string)
                && obj.get("trailingNewline").is_none_or(Value::is_boolean)
        }
        Some("diff") => {
            obj.get("path").is_some_and(Value::is_string)
                && obj.get("newText").is_some_and(Value::is_string)
                && obj
                    .get("oldText")
                    .is_some_and(|v| v.is_null() || v.is_string())
        }
        Some("ref") => obj.get("ref").is_some_and(is_valid_content_ref),
        _ => false,
    }
}

/// Validates a parsed JSON object read from SQLite `entries` for the six searchable kinds,
/// matching `isThreadEntry` in `src/shared/thread.ts` so corrupt rows are skipped cleanly.
pub(crate) fn is_valid_searchable_entry(entry: &Map<String, Value>) -> bool {
    if !entry
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        return false;
    }
    match entry.get("kind").and_then(Value::as_str) {
        Some("user") => {
            entry
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|items| items.iter().all(is_valid_user_content))
                && entry.get("agentRef").is_none_or(Value::is_string)
        }
        Some("agent") => {
            entry.get("markdown").is_some_and(Value::is_string)
                && entry
                    .get("attachments")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(is_valid_content_ref))
                && entry.get("streaming").is_some_and(Value::is_boolean)
        }
        Some("thought") => {
            entry.get("markdown").is_some_and(Value::is_string)
                && entry.get("streaming").is_some_and(Value::is_boolean)
        }
        Some("tool") => {
            entry.get("title").is_some_and(Value::is_string)
                && entry.get("toolKind").is_some_and(Value::is_string)
                && entry.get("status").is_some_and(Value::is_string)
                && entry
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(is_valid_tool_content))
                && entry
                    .get("locations")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(Value::is_object))
                && entry.get("description").is_none_or(Value::is_string)
                && entry.get("undone").is_none_or(Value::is_boolean)
                && entry.get("permission").is_none_or(|p| {
                    p.is_null()
                        || p.as_object().is_some_and(|perm| {
                            perm.get("options")
                                .and_then(Value::as_array)
                                .is_some_and(|opts| opts.iter().all(Value::is_object))
                        })
                })
        }
        Some("genui") => {
            entry.get("format").and_then(Value::as_i64) == Some(GENUI_FORMAT)
                && matches!(
                    entry.get("mode").and_then(Value::as_str),
                    Some("spec" | "html")
                )
                && entry.get("title").is_some_and(Value::is_string)
                && matches!(
                    entry.get("interaction").and_then(Value::as_str),
                    Some("passive" | "blocking")
                )
                && matches!(
                    entry.get("status").and_then(Value::as_str),
                    Some("active" | "waiting" | "submitted" | "dismissed" | "error")
                )
                && entry.get("fallbackMarkdown").is_none_or(Value::is_string)
                && entry
                    .get("after")
                    .is_some_and(|v| v.is_null() || v.is_string())
        }
        Some("decision") => {
            entry.get("format").and_then(Value::as_i64) == Some(DECISION_FORMAT)
                && entry
                    .get("version")
                    .and_then(Value::as_i64)
                    .is_some_and(|v| v >= 1)
                && entry.get("title").is_some_and(Value::is_string)
                && entry.get("context").is_some_and(Value::is_string)
                && entry
                    .get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|opts| opts.len() >= 2)
                && matches!(
                    entry.get("compare").and_then(Value::as_str),
                    Some("swipe" | "side" | "flip")
                )
                && entry.get("blocking").is_some_and(Value::is_boolean)
                && matches!(
                    entry.get("status").and_then(Value::as_str),
                    Some("waiting" | "answered" | "withdrawn" | "expired")
                )
                && entry.get("fallbackMarkdown").is_some_and(Value::is_string)
                && entry.get("at").is_some_and(Value::is_number)
                && entry
                    .get("after")
                    .is_some_and(|v| v.is_null() || v.is_string())
        }
        _ => false,
    }
}

pub(crate) fn indexed_message_from_value(
    pos: i64,
    entry: &Map<String, Value>,
    include_streaming: bool,
) -> Option<NativeIndexedMessage> {
    let entry_id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let kind = entry.get("kind").and_then(Value::as_str)?;
    if !is_searchable_kind(kind) {
        return None;
    }
    if !include_streaming && is_deferred_entry(entry) {
        return None;
    }
    let text = message_text_from_value(entry);
    if text.is_empty() {
        return None;
    }
    let role = if kind == "user" {
        "user".to_owned()
    } else {
        "agent".to_owned()
    };
    let is_global = matches!(kind, "user" | "agent" | "genui" | "decision")
        || (kind == "tool" && is_global_tool_card(entry));
    Some(NativeIndexedMessage {
        pos,
        entry_id,
        role,
        text,
        is_global,
    })
}

pub(crate) fn extract_message_changes_from_json(entries_json: &str) -> NativeMessageChanges {
    let mut upserts = Vec::new();
    let mut removed = Vec::new();
    let mut deferred = Vec::new();
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(entries_json) else {
        return NativeMessageChanges {
            upserts,
            removed,
            deferred,
        };
    };
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(pos) = obj.get("pos").and_then(Value::as_i64) else {
            continue;
        };
        let Some(entry) = obj.get("entry").and_then(Value::as_object) else {
            removed.push(pos);
            continue;
        };
        let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
        if !is_searchable_kind(kind) {
            removed.push(pos);
            continue;
        }
        if is_deferred_entry(entry) {
            deferred.push(pos);
            continue;
        }
        if let Some(indexed) = indexed_message_from_value(pos, entry, false) {
            upserts.push(indexed);
        } else {
            removed.push(pos);
        }
    }
    NativeMessageChanges {
        upserts,
        removed,
        deferred,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_mcp_gateway_and_shell_workflow_cards() {
        assert!(is_workflow_tool_of_title("mcp__kettu__suggest_workflow"));
        assert!(is_workflow_tool_of_title("kettu: create_workflow"));
        assert!(is_workflow_tool_of_title("kettu：report_step"));
        assert!(is_workflow_tool_of_title("mcp_kettu_pick_step_agents"));
        assert!(is_workflow_tool_of_title(
            "$ FOO=1 mcp__kettu__suggest_workflow --title test"
        ));
        assert!(!is_workflow_tool_of_title(
            "$ mcp__kettu__suggest_workflow --help"
        ));
        assert!(!is_workflow_tool_of_title("mcp__other__suggest_workflow"));

        let gw = json!({
            "kind": "tool",
            "id": "t1",
            "title": "mcp__kettu__call_kettu_tool",
            "toolKind": "other",
            "status": "in_progress",
            "content": [],
            "locations": [],
            "rawInput": "{\"server\":\"kettu\",\"tool\":\"suggest_workflow\",\"arguments\":{\"title\":\"Ship\"}}"
        });
        let map = gw.as_object().unwrap();
        assert!(is_global_tool_card(map));
        assert!(!is_deferred_entry(map));
    }

    #[test]
    fn extracts_user_agent_tool_diff_and_strips_bot_context() {
        let user = json!({
            "kind": "user",
            "id": "u1",
            "content": [
                { "type": "text", "text": "<kettu-bot-context>system</kettu-bot-context>\n\nHello world" }
            ]
        });
        let indexed = indexed_message_from_value(0, user.as_object().unwrap(), false).unwrap();
        assert_eq!(indexed.text, "Hello world");
        assert_eq!(indexed.role, "user");
        assert!(indexed.is_global);

        let tool = json!({
            "kind": "tool",
            "id": "t2",
            "title": "Edit file",
            "toolKind": "edit",
            "status": "completed",
            "content": [{
                "type": "diff",
                "path": "/repo/app.ts",
                "oldText": "keep\nBEFORE_VAL\nkeep2",
                "newText": "keep\nAFTER_VAL\nkeep2"
            }],
            "locations": []
        });
        let indexed_tool = indexed_message_from_value(1, tool.as_object().unwrap(), false).unwrap();
        assert!(!indexed_tool.is_global);
        assert!(indexed_tool.text.contains("/repo/app.ts"));
        assert!(indexed_tool.text.contains("BEFORE_VAL"));
        assert!(indexed_tool.text.contains("AFTER_VAL"));
        assert!(!indexed_tool.text.contains("keep2"));
    }

    #[test]
    fn skips_completed_artifact_writes_and_defers_streaming() {
        let art = json!({
            "kind": "tool",
            "id": "a1",
            "title": "kettu:update_artifact",
            "toolKind": "other",
            "status": "completed",
            "content": [{ "type": "markdown", "markdown": "body" }],
            "locations": []
        });
        assert!(indexed_message_from_value(0, art.as_object().unwrap(), false).is_none());

        let streaming = json!({
            "kind": "agent",
            "id": "ag1",
            "markdown": "partial",
            "attachments": [],
            "streaming": true
        });
        assert!(indexed_message_from_value(1, streaming.as_object().unwrap(), false).is_none());
        assert!(indexed_message_from_value(1, streaming.as_object().unwrap(), true).is_some());
    }

    #[test]
    fn validates_stored_media_blob_refs_and_rejects_empty_entry_ids() {
        let valid_audio = json!({
            "kind": "user",
            "id": "u-audio",
            "content": [
                { "type": "text", "text": "voice note" },
                {
                    "type": "ref",
                    "ref": {
                        "kind": "audio",
                        "mimeType": "audio/wav",
                        "blob": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        "size": 100,
                        "name": "voice.wav"
                    }
                }
            ]
        });
        assert!(is_valid_searchable_entry(valid_audio.as_object().unwrap()));

        let missing_blob = json!({
            "kind": "user",
            "id": "u-bad-missing",
            "content": [
                { "type": "text", "text": "bad" },
                {
                    "type": "ref",
                    "ref": { "kind": "audio", "mimeType": "audio/wav", "size": 100, "name": "bad.wav" }
                }
            ]
        });
        assert!(!is_valid_searchable_entry(
            missing_blob.as_object().unwrap()
        ));

        let empty_blob = json!({
            "kind": "user",
            "id": "u-bad-empty",
            "content": [
                { "type": "text", "text": "bad" },
                {
                    "type": "ref",
                    "ref": {
                        "kind": "video",
                        "mimeType": "video/mp4",
                        "blob": "",
                        "size": 100,
                        "name": "bad.mp4"
                    }
                }
            ]
        });
        assert!(!is_valid_searchable_entry(empty_blob.as_object().unwrap()));

        let empty_id = json!({
            "kind": "agent",
            "id": "",
            "markdown": "reply",
            "attachments": [],
            "streaming": false
        });
        assert!(!is_valid_searchable_entry(empty_id.as_object().unwrap()));
        assert!(indexed_message_from_value(0, empty_id.as_object().unwrap(), true).is_none());

        let changes = extract_message_changes_from_json(
            &json!([{ "pos": 0, "entry": empty_id }]).to_string(),
        );
        assert!(changes.upserts.is_empty());
        assert_eq!(changes.removed, vec![0]);
    }
}
