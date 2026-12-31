//! Codex server-to-client approval requests, fail-closed refusals, option
//! ranking, and shell command safety checks.
//!
//! Mirrors `src/agent-host/codex/approvals.ts` and `src/agent-host/command-safety.ts`.
//! Never auto-grants or widens permissions.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::desktop::history::review::{authorization_origin, sanitize_authorization_server};

/// What "Something else" sends back for `item/tool/requestUserInput` so Codex
/// stops and waits for the user's own reply.
pub(super) const ANSWER_IN_REPLY: &str = "The user will answer this question in their own words in their next message. Stop here and wait for it.";

const APPROVAL_KIND_KEY: &str = "codex_approval_kind";
const APPROVAL_KIND_MCP_TOOL_CALL: &str = "mcp_tool_call";
const REQUIRES_USER_INPUT_KEY: &str = "codex_requires_user_input";
const PERSIST_KEY: &str = "persist";
const PERSIST_SESSION: &str = "session";
const PERSIST_ALWAYS: &str = "always";
const TOOL_NAME_KEY: &str = "tool_name";
const TOOL_TITLE_KEY: &str = "tool_title";
const CANCELLATION_REASON_KEY: &str = "codex_approval_cancellation_reason";

pub(super) struct BuiltPermission {
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) options: Vec<Value>,
    pub(super) handler: ApprovalHandler,
}

pub(super) enum ApprovalHandler {
    Command {
        choices: Vec<(String, Value)>,
    },
    FileChange,
    Permissions {
        requested: Value,
    },
    UserInput {
        question_id: String,
        labels: Vec<String>,
    },
    ElicitationUrl {
        target: String,
        origin: String,
    },
    ElicitationConfirm {
        mcp_tool_approval: bool,
        allow_session: bool,
        allow_always: bool,
    },
}

impl ApprovalHandler {
    /// Consume the local decision once. An MCP accept means that the user
    /// chose to open the link. Only the MCP server can confirm authentication.
    pub(super) fn choose(
        self,
        option: &str,
        open: impl FnOnce(&str) -> bool,
    ) -> Result<Value, &'static str> {
        if let Self::ElicitationUrl { target, origin } = &self
            && option == "open_browser_once"
        {
            if authorization_origin(target).as_ref() != Some(origin) || !open(target) {
                return Err("permission_browser_failed");
            }
            return Ok(json!({"action":"accept","content":null,"_meta":null}));
        }
        Ok(self.respond(Some(option)))
    }

    pub(super) fn respond(&self, option_id: Option<&str>) -> Value {
        match self {
            Self::Command { choices } => {
                let decision = option_id
                    .and_then(|id| choices.iter().find(|(opt_id, _)| opt_id == id))
                    .map(|(_, decision)| decision.clone())
                    .unwrap_or_else(|| json!("cancel"));
                json!({ "decision": decision })
            }
            Self::FileChange => {
                let decision = match option_id {
                    Some("allow_once") => "accept",
                    Some("allow_for_session") => "acceptForSession",
                    Some("decline") => "decline",
                    _ => "cancel",
                };
                json!({ "decision": decision })
            }
            Self::Permissions { requested } => match option_id {
                Some("allow_permissions_turn") => json!({
                    "permissions": requested,
                    "scope": "turn",
                }),
                Some("allow_permissions_session") => json!({
                    "permissions": requested,
                    "scope": "session",
                }),
                _ => json!({
                    "permissions": {},
                    "scope": "turn",
                }),
            },
            Self::UserInput {
                question_id,
                labels,
            } => {
                let Some(id) = option_id else {
                    return json!({ "answers": {} });
                };
                let text = if let Some(idx_str) = id.strip_prefix("answer:") {
                    idx_str
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| labels.get(i))
                        .map(String::as_str)
                } else if id == "other" {
                    Some(ANSWER_IN_REPLY)
                } else {
                    None
                };
                match text {
                    Some(answer) => {
                        let mut answers = Map::new();
                        answers.insert(question_id.clone(), json!({ "answers": [answer] }));
                        json!({ "answers": answers })
                    }
                    None => json!({ "answers": {} }),
                }
            }
            Self::ElicitationUrl { .. } => {
                let action = match option_id {
                    Some("decline") => "decline",
                    _ => "cancel",
                };
                json!({
                    "action": action,
                    "content": Value::Null,
                    "_meta": Value::Null,
                })
            }
            Self::ElicitationConfirm {
                mcp_tool_approval,
                allow_session,
                allow_always,
            } => match option_id {
                None => json!({
                    "action": "cancel",
                    "content": Value::Null,
                    "_meta": if *mcp_tool_approval {
                        json!({ CANCELLATION_REASON_KEY: "interrupted" })
                    } else {
                        Value::Null
                    },
                }),
                Some("allow_once") => json!({
                    "action": "accept",
                    "content": {},
                    "_meta": Value::Null,
                }),
                Some("allow_session") if *allow_session => json!({
                    "action": "accept",
                    "content": {},
                    "_meta": { PERSIST_KEY: PERSIST_SESSION },
                }),
                Some("allow_always") if *allow_always => json!({
                    "action": "accept",
                    "content": {},
                    "_meta": { PERSIST_KEY: PERSIST_ALWAYS },
                }),
                Some("decline") => json!({
                    "action": "decline",
                    "content": Value::Null,
                    "_meta": Value::Null,
                }),
                _ => json!({
                    "action": "cancel",
                    "content": Value::Null,
                    "_meta": if *mcp_tool_approval {
                        json!({ CANCELLATION_REASON_KEY: "user" })
                    } else {
                        Value::Null
                    },
                }),
            },
        }
    }
}

/// Fail-closed refusal response for known Codex approval methods. Returns
/// `None` for unknown methods so the caller replies with JSON-RPC `-32601`.
pub(super) fn refusal(method: &str) -> Option<Value> {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            Some(json!({ "decision": "decline" }))
        }
        "item/permissions/requestApproval" => Some(json!({ "permissions": {}, "scope": "turn" })),
        "item/tool/requestUserInput" => Some(json!({ "answers": {} })),
        "mcpServer/elicitation/request" => Some(json!({
            "action": "decline",
            "content": Value::Null,
            "_meta": Value::Null,
        })),
        _ => None,
    }
}

/// Builds a user-facing permission prompt for a supported server request.
/// Returns `None` when the request cannot be safely shown through `Choice`
/// (in which case the caller replies with `refusal(method)`).
pub(super) fn build_permission(
    method: &str,
    params: &Value,
    dynamic_mcp_servers: &HashSet<String>,
) -> Option<BuiltPermission> {
    match method {
        "item/commandExecution/requestApproval" => Some(build_command_approval(params)),
        "item/fileChange/requestApproval" => Some(build_file_change_approval(params)),
        "item/permissions/requestApproval" => Some(build_permissions_approval(params)),
        "item/tool/requestUserInput" => build_user_input_approval(params),
        "mcpServer/elicitation/request" => build_elicitation_approval(params, dynamic_mcp_servers),
        _ => None,
    }
}

fn option_rank(opt: &Value) -> i32 {
    let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
    let id = opt.get("id").and_then(Value::as_str).unwrap_or("");
    let base = match kind {
        "allow_once" => 0,
        "allow_always" => 2,
        "reject_once" => 4,
        "reject_always" => 6,
        _ => 8,
    };
    if id == "cancel" { base - 1 } else { base }
}

fn ordered_options(options: Vec<Value>) -> Vec<Value> {
    let mut indexed: Vec<(usize, Value)> = options.into_iter().enumerate().collect();
    indexed.sort_by_key(|(idx, opt)| (option_rank(opt), *idx));
    indexed.into_iter().map(|(_, opt)| opt).collect()
}

fn permissions_detail_lines(permissions: Option<&Value>) -> Vec<String> {
    let Some(obj) = permissions.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if obj
        .get("network")
        .and_then(Value::as_object)
        .and_then(|n| n.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        lines.push("- Network access".to_owned());
    }
    if let Some(fs) = obj.get("fileSystem").and_then(Value::as_object) {
        if let Some(reads) = fs.get("read").and_then(Value::as_array) {
            for path in reads.iter().filter_map(Value::as_str) {
                lines.push(format!("- Read {path}"));
            }
        }
        if let Some(writes) = fs.get("write").and_then(Value::as_array) {
            for path in writes.iter().filter_map(Value::as_str) {
                lines.push(format!("- Write {path}"));
            }
        }
    }
    lines
}

fn command_decisions(params: &Value) -> Vec<Value> {
    if let Some(avail) = params.get("availableDecisions").and_then(Value::as_array)
        && !avail.is_empty()
    {
        return avail.clone();
    }
    if params
        .get("additionalPermissions")
        .is_some_and(|v| !v.is_null())
    {
        return vec![json!("accept"), json!("cancel")];
    }
    let mut decisions = vec![json!("accept"), json!("acceptForSession")];
    if let Some(prefix) = params
        .get("proposedExecpolicyAmendment")
        .and_then(Value::as_array)
        && !prefix.is_empty()
    {
        decisions.push(json!({
            "acceptWithExecpolicyAmendment": {
                "execpolicy_amendment": prefix,
            }
        }));
    }
    if let Some(amendments) = params
        .get("proposedNetworkPolicyAmendments")
        .and_then(Value::as_array)
    {
        for amendment in amendments {
            decisions.push(json!({
                "applyNetworkPolicyAmendment": {
                    "network_policy_amendment": amendment,
                }
            }));
        }
    }
    decisions.push(json!("decline"));
    decisions.push(json!("cancel"));
    decisions
}

fn command_option(decision: &Value, index: usize, unsafe_cmd: bool) -> Option<(Value, Value)> {
    if let Some(kind) = decision.as_str() {
        return match kind {
            "accept" => Some((
                json!({ "id": "allow_once", "name": "Allow once", "kind": "allow_once" }),
                decision.clone(),
            )),
            "acceptForSession" => {
                if unsafe_cmd {
                    return None;
                }
                Some((
                    json!({
                        "id": "allow_for_session",
                        "name": "Allow for session",
                        "kind": "allow_always",
                    }),
                    decision.clone(),
                ))
            }
            "decline" => Some((
                json!({ "id": "decline", "name": "Decline", "kind": "reject_once" }),
                decision.clone(),
            )),
            "cancel" => Some((
                json!({ "id": "cancel", "name": "Cancel", "kind": "reject_once" }),
                decision.clone(),
            )),
            _ => None,
        };
    }

    let obj = decision.as_object()?;
    if let Some(exec_obj) = obj
        .get("acceptWithExecpolicyAmendment")
        .and_then(Value::as_object)
        && let Some(words_val) = exec_obj
            .get("execpolicy_amendment")
            .and_then(Value::as_array)
    {
        let words: Option<Vec<&str>> = words_val.iter().map(Value::as_str).collect();
        let words = words?;
        if unsafe_argv_prefix(&words) {
            return None;
        }
        return Some((
            json!({
                "id": "accept_execpolicy_amendment",
                "name": format!("Allow `{}`", words.join(" ")),
                "kind": "allow_always",
            }),
            decision.clone(),
        ));
    }

    if let Some(net_obj) = obj
        .get("applyNetworkPolicyAmendment")
        .and_then(Value::as_object)
        && let Some(amendment) = net_obj
            .get("network_policy_amendment")
            .and_then(Value::as_object)
    {
        let host = amendment.get("host").and_then(Value::as_str)?;
        let action = amendment.get("action").and_then(Value::as_str)?;
        let allow = action == "allow";
        return Some((
            json!({
                "id": format!("apply_network_policy_amendment:{index}"),
                "name": if allow {
                    format!("Allow {host}")
                } else {
                    format!("Deny {host}")
                },
                "kind": if allow { "allow_always" } else { "reject_always" },
            }),
            decision.clone(),
        ));
    }

    None
}

fn build_command_approval(params: &Value) -> BuiltPermission {
    let command = params.get("command").and_then(Value::as_str);
    let reason = params.get("reason").and_then(Value::as_str);
    let network = params
        .get("networkApprovalContext")
        .and_then(Value::as_object);

    let title = if let Some(net) = network {
        let host = net.get("host").and_then(Value::as_str).unwrap_or("network");
        let protocol = net.get("protocol").and_then(Value::as_str).unwrap_or("");
        if protocol.is_empty() {
            format!("Network access: {host}")
        } else {
            format!("Network access: {protocol}://{host}")
        }
    } else if let Some(cmd) = command.filter(|c| !c.trim().is_empty()) {
        strip_shell_prefix(cmd).to_owned()
    } else {
        "Run command".to_owned()
    };

    let mut detail_parts = Vec::new();
    if let Some(r) = reason.filter(|s| !s.trim().is_empty()) {
        detail_parts.push(r.trim().to_owned());
    }
    if let Some(cmd) = command.filter(|c| !c.trim().is_empty()) {
        detail_parts.push(cmd.to_owned());
    }
    detail_parts.extend(permissions_detail_lines(
        params.get("additionalPermissions"),
    ));

    let unsafe_cmd = unsafe_session_command(command);
    let mut raw_options = Vec::new();
    let mut choices = Vec::new();
    for (idx, decision) in command_decisions(params).iter().enumerate() {
        if let Some((opt, raw_decision)) = command_option(decision, idx, unsafe_cmd) {
            if let Some(id) = opt.get("id").and_then(Value::as_str) {
                choices.push((id.to_owned(), raw_decision));
            }
            raw_options.push(opt);
        }
    }

    // Always ensure at least a fail-closed reject option exists.
    if raw_options.is_empty() {
        raw_options.push(json!({ "id": "cancel", "name": "Cancel", "kind": "reject_once" }));
        choices.push(("cancel".to_owned(), json!("cancel")));
    }

    BuiltPermission {
        title,
        detail: detail_parts.join("\n"),
        options: ordered_options(raw_options),
        handler: ApprovalHandler::Command { choices },
    }
}

fn build_file_change_approval(params: &Value) -> BuiltPermission {
    let reason = params
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let grant_root = params
        .get("grantRoot")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut detail_parts = Vec::new();
    if let Some(r) = reason {
        detail_parts.push(r.to_owned());
    }
    if let Some(root) = grant_root {
        detail_parts.push(format!("Root: {root}"));
    }

    let options = ordered_options(vec![
        json!({ "id": "allow_once", "name": "Allow edit", "kind": "allow_once" }),
        json!({ "id": "allow_for_session", "name": "Allow for session", "kind": "allow_always" }),
        json!({ "id": "decline", "name": "Decline", "kind": "reject_once" }),
        json!({ "id": "cancel", "name": "Cancel", "kind": "reject_once" }),
    ]);

    BuiltPermission {
        title: "Edit files".to_owned(),
        detail: detail_parts.join("\n"),
        options,
        handler: ApprovalHandler::FileChange,
    }
}

fn build_permissions_approval(params: &Value) -> BuiltPermission {
    let reason = params
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let requested = params
        .get("permissions")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let mut detail_parts = Vec::new();
    if let Some(r) = reason {
        detail_parts.push(r.to_owned());
    }
    detail_parts.extend(permissions_detail_lines(Some(&requested)));

    let options = vec![
        json!({ "id": "allow_permissions_turn", "name": "Allow for turn", "kind": "allow_once" }),
        json!({ "id": "allow_permissions_session", "name": "Allow for session", "kind": "allow_always" }),
        json!({ "id": "reject_permissions", "name": "Decline", "kind": "reject_once" }),
    ];

    BuiltPermission {
        title: "Additional permissions".to_owned(),
        detail: detail_parts.join("\n"),
        options,
        handler: ApprovalHandler::Permissions { requested },
    }
}

fn build_user_input_approval(params: &Value) -> Option<BuiltPermission> {
    let questions = params.get("questions").and_then(Value::as_array)?;
    let first = questions.first()?.as_object()?;
    let question_id = first.get("id").and_then(Value::as_str)?.to_owned();
    let header = first
        .get("header")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let question = first
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let title = if !header.is_empty() {
        header.to_owned()
    } else if !question.is_empty() {
        question.to_owned()
    } else {
        "Question".to_owned()
    };

    let mut options = Vec::new();
    let mut labels = Vec::new();
    if let Some(choices) = first.get("options").and_then(Value::as_array) {
        for (idx, choice) in choices.iter().enumerate() {
            let Some(label) = choice.get("label").and_then(Value::as_str) else {
                continue;
            };
            labels.push(label.to_owned());
            let mut opt = Map::new();
            opt.insert("id".to_owned(), Value::String(format!("answer:{idx}")));
            opt.insert("name".to_owned(), Value::String(label.to_owned()));
            opt.insert("kind".to_owned(), Value::String("allow_once".to_owned()));
            if let Some(desc) = choice
                .get("description")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                opt.insert("description".to_owned(), Value::String(desc.to_owned()));
            }
            options.push(Value::Object(opt));
        }
    }
    options.push(json!({
        "id": "other",
        "name": "Something else",
        "kind": "reject_once",
    }));

    Some(BuiltPermission {
        title,
        detail: question.to_owned(),
        options,
        handler: ApprovalHandler::UserInput {
            question_id,
            labels,
        },
    })
}

fn is_empty_schema(schema: Option<&Value>) -> bool {
    let Some(obj) = schema.and_then(Value::as_object) else {
        return true;
    };
    match obj.get("properties").and_then(Value::as_object) {
        None => true,
        Some(props) => props.is_empty(),
    }
}

fn supports_persist_mode(meta: Option<&Map<String, Value>>, expected: &str) -> bool {
    let Some(persist) = meta.and_then(|m| m.get(PERSIST_KEY)) else {
        return false;
    };
    if let Some(s) = persist.as_str() {
        return s == expected;
    }
    if let Some(arr) = persist.as_array() {
        return arr.iter().any(|v| v.as_str() == Some(expected));
    }
    false
}

fn build_elicitation_approval(
    params: &Value,
    dynamic_mcp_servers: &HashSet<String>,
) -> Option<BuiltPermission> {
    let obj = params.as_object()?;
    let server = obj.get("serverName").and_then(Value::as_str)?;
    let mode = obj.get("mode").and_then(Value::as_str)?;

    if mode == "url" {
        let server = sanitize_authorization_server(Some(server))?;
        let raw = obj.get("url")?.as_str()?;
        let origin = authorization_origin(raw)?;
        let parsed = reqwest::Url::parse(raw).ok()?;
        if parsed.origin().ascii_serialization() != origin
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || raw.contains(['\\', '"'])
            || obj.contains_key("requestedSchema")
        {
            return None;
        }
        // The path, query, fragment and free-form prompt may contain secrets.
        // Keep them out of the transcript, client payload and diagnostics.
        return Some(BuiltPermission {
            title: format!("Open link from {server}"),
            detail: origin.clone(),
            options: vec![
                json!({ "id": "open_browser_once", "name": "Open in browser", "kind": "allow_once" }),
                json!({ "id": "decline", "name": "Decline", "kind": "reject_once" }),
            ],
            handler: ApprovalHandler::ElicitationUrl {
                target: parsed.to_string(),
                origin,
            },
        });
    }

    // Structured MCP forms require typed form values that `Input::Choice` cannot carry;
    // fail closed so the caller refuses rather than accepting an empty form.
    if mode != "openai/userVerification" && !is_empty_schema(obj.get("requestedSchema")) {
        return None;
    }

    let meta = obj.get("_meta").and_then(Value::as_object);
    let mcp_tool_approval = mode != "openai/userVerification"
        && is_empty_schema(obj.get("requestedSchema"))
        && meta
            .and_then(|m| m.get(APPROVAL_KIND_KEY))
            .and_then(Value::as_str)
            == Some(APPROVAL_KIND_MCP_TOOL_CALL)
        && meta
            .and_then(|m| m.get(REQUIRES_USER_INPUT_KEY))
            .and_then(Value::as_bool)
            != Some(true);

    let tool_name = meta
        .and_then(|m| {
            m.get(TOOL_NAME_KEY)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    m.get(TOOL_TITLE_KEY)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
        })
        .map(ToOwned::to_owned);

    let allow_session = supports_persist_mode(meta, PERSIST_SESSION);
    let allow_always =
        !dynamic_mcp_servers.contains(server) && supports_persist_mode(meta, PERSIST_ALWAYS);

    let title = if mcp_tool_approval && let Some(tool) = tool_name.as_deref() {
        format!("{server}: {tool}")
    } else if mode == "openai/userVerification" {
        obj.get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Confirm request from {server}"))
    } else {
        format!("Confirm request from {server}")
    };

    let detail = if mode == "openai/userVerification" {
        obj.get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    } else {
        obj.get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };

    let mut options = vec![json!({
        "id": "allow_once",
        "name": if mcp_tool_approval { "Allow once" } else { "Accept" },
        "kind": "allow_once",
    })];
    if allow_session {
        options.push(json!({
            "id": "allow_session",
            "name": "Allow for session",
            "kind": "allow_always",
        }));
    }
    if allow_always {
        options.push(json!({
            "id": "allow_always",
            "name": "Allow always",
            "kind": "allow_always",
        }));
    }
    options.push(json!({ "id": "decline", "name": "Decline", "kind": "reject_once" }));
    options.push(json!({ "id": "dismiss", "name": "Dismiss", "kind": "reject_once" }));

    Some(BuiltPermission {
        title,
        detail,
        options: ordered_options(options),
        handler: ApprovalHandler::ElicitationConfirm {
            mcp_tool_approval,
            allow_session,
            allow_always,
        },
    })
}

/// Strips `/bin/zsh -lc '...'` wrapper that Codex places around shell commands.
pub(super) fn strip_shell_prefix(command: &str) -> &str {
    let trimmed = command.trim();
    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let Some(first) = parts.next() else {
        return trimmed;
    };
    let shell_name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if !matches!(shell_name, "sh" | "bash" | "zsh") {
        return trimmed;
    }
    let Some(flag) = parts.next() else {
        return trimmed;
    };
    if !matches!(flag, "-c" | "-lc" | "-cl") {
        return trimmed;
    }
    let Some(rest) = parts.next() else {
        return trimmed;
    };
    let rest = rest.trim_start();
    if rest.len() >= 2 && rest.starts_with('\'') && rest.ends_with('\'') {
        &rest[1..rest.len() - 1]
    } else {
        rest
    }
}

// ---------------------------------------------------------------------------
// Conservative shell command safety checks (`src/agent-host/command-safety.ts`)
// Fail-closed: anything not parsed cleanly counts as unsafe so we never offer
// persistent `allow_always` options for destructive or opaque commands.
// ---------------------------------------------------------------------------

pub(super) fn unsafe_session_command(command: Option<&str>) -> bool {
    let Some(cmd) = command.filter(|c| !c.trim().is_empty()) else {
        return true;
    };
    let Some(steps) = command_steps(cmd) else {
        return true;
    };
    if steps.len() == 1 && steps[0].len() == 3 {
        let shell = steps[0][0]
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&steps[0][0]);
        let flag = steps[0][1].as_str();
        if matches!(shell, "sh" | "bash" | "zsh") && matches!(flag, "-c" | "-lc") {
            return unsafe_command(&steps[0][2]);
        }
    }
    unsafe_steps(&steps, false)
}

pub(super) fn unsafe_argv_prefix(words: &[&str]) -> bool {
    if words.is_empty() {
        return true;
    }
    for word in words {
        if word.is_empty()
            || word.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(
                        c,
                        '\'' | '"'
                            | '`'
                            | '$'
                            | '\\'
                            | ';'
                            | '&'
                            | '|'
                            | '<'
                            | '>'
                            | '('
                            | ')'
                            | '{'
                            | '}'
                            | '!'
                            | '*'
                            | '?'
                            | '['
                            | ']'
                            | '#'
                    )
            })
        {
            return true;
        }
    }
    let owned: Vec<String> = words.iter().map(|s| (*s).to_owned()).collect();
    unsafe_step(&owned, true)
}

fn unsafe_command(command: &str) -> bool {
    let Some(steps) = command_steps(command) else {
        return true;
    };
    unsafe_steps(&steps, false)
}

fn unsafe_steps(steps: &[Vec<String>], open_last: bool) -> bool {
    steps
        .iter()
        .enumerate()
        .any(|(i, step)| unsafe_step(step, open_last && i + 1 == steps.len()))
}

fn command_steps(command: &str) -> Option<Vec<Vec<String>>> {
    let chars: Vec<char> = command.chars().collect();
    let mut steps: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;

    let mut i = 0usize;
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
                let start = i + 1;
                let mut close = start;
                while close < chars.len() && chars[close] != '\'' {
                    close += 1;
                }
                if close >= chars.len() {
                    return None;
                }
                let buf = word.get_or_insert_with(String::new);
                for &ch in &chars[start..close] {
                    buf.push(ch);
                }
                i = close;
            }
            '"' => {
                let mut text = String::new();
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '"' {
                    let d = chars[j];
                    let esc = chars.get(j + 1).copied();
                    if d == '\\'
                        && let Some(e) = esc
                        && matches!(e, '$' | '`' | '"' | '\\')
                    {
                        text.push(e);
                        j += 2;
                    } else if matches!(d, '$' | '`' | '!') || d < ' ' {
                        return None;
                    } else {
                        text.push(d);
                        j += 1;
                    }
                }
                if j >= chars.len() {
                    return None;
                }
                word.get_or_insert_with(String::new).push_str(&text);
                i = j;
            }
            '\\' => {
                let e = next?;
                if e < ' ' {
                    return None;
                }
                word.get_or_insert_with(String::new).push(e);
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

fn unsafe_step(words: &[String], open: bool) -> bool {
    let mut i = 0;
    while i < words.len() {
        if let Some(safe_var) = is_plain_env_assignment(&words[i]) {
            if !safe_var {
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
    let cmd = rest[0]
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&rest[0])
        .to_ascii_lowercase();
    let cmd = cmd.strip_suffix(".exe").unwrap_or(&cmd);
    let args = &rest[1..];

    if is_destructive_or_opaque(cmd) || is_shell_or_interpreter(cmd) {
        return true;
    }
    // Wrappers and runners can execute arbitrary subcommands.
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
        // Conservative: any in-place or script-file flag is unsafe.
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
        // Reject git flags that can execute commands or override config/hooks.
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
        if open && matches!(sub, Some("diff" | "show" | "log")) {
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
