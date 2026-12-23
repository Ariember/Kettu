//! `thread.tool-card` plugin slot matching, Kettu MCP/gateway tool ownership resolution,
//! and card/raw-call switching UI for plugin tool calls inside threads.
//!
//! Aligns with `src/shared/plugin-tool-call.ts`, `src/shared/mcp-call.ts`,
//! `src/shared/plugins.ts`, `src/shared/plugin-slot-content.ts`,
//! and upstream `src/renderer/src/features/slots/tool-card.ts` + `tool-slot.tsx`.

use std::collections::HashSet;

use gpui::{
    Context, Div, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use serde_json::{Map, Value, json};

use crate::{
    Workbench,
    files_live::{SlotFacts, slot_shows},
    market_live::slots::Entry,
    ui::{Theme, icon, row},
};

use super::ToolStatus;

const KETTU_SERVER: &str = "kettu";
const GATEWAY_TOOL_NAME: &str = "call_kettu_tool";
const AGY_KETTU_GATEWAY: &str = "mcp_kettu_call_kettu_tool";

/// Snapshot of enabled `thread.tool-card` entries, session/call identity, and raw-view toggles.
/// Captured in `thread.rs` for a tool message without per-frame recomputation.
#[derive(Clone, Default)]
pub(crate) struct ToolCardSlots {
    pub entries: Vec<Entry>,
    pub session_id: Option<String>,
    pub call_id: Option<String>,
    pub raw_cards: HashSet<(usize, usize)>,
}

impl ToolCardSlots {
    /// Captures enabled `thread.tool-card` entries, session key, tool call anchor, and toggle state.
    /// Never blocks on remote workspaces; remote windows query their connected host's market.
    pub(crate) fn from_workbench(wb: &Workbench, session_ix: usize, msg_ix: usize) -> Self {
        let entries: Vec<Entry> = wb
            .plugin_slots("thread.tool-card")
            .filter(|entry| entry.shown && entry.view.is_some())
            .cloned()
            .collect();
        if entries.is_empty() {
            return Self::default();
        }
        let session_id = wb
            .sessions
            .get(session_ix)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned);
        let call_id = wb
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix))
            .map(str::to_owned);
        Self {
            entries,
            session_id,
            call_id,
            raw_cards: wb.live_files.plugin_slots.tool_card_raw.clone(),
        }
    }

    pub(super) fn match_tool(
        &self,
        title: &str,
        body: &str,
        tool_kind: Option<&str>,
    ) -> Option<MatchedToolCard<'_>> {
        match_tool_card(title, body, tool_kind, &self.entries)
    }

    pub(super) fn is_raw_mode(&self, key: (usize, usize)) -> bool {
        self.raw_cards.contains(&key)
    }
}

/// A matched `thread.tool-card` entry together with the manifest tool name it owns.
pub(crate) struct MatchedToolCard<'a> {
    pub entry: &'a Entry,
    pub tool: String,
}

/// The name a plugin's tool has on Kettu's MCP service: `<short_plugin_name>__<tool>`
/// (exact parity with `pluginToolName` in `src/shared/plugins.ts`).
pub(crate) fn plugin_tool_name(plugin_name: &str, tool: &str) -> String {
    let mut normalized = String::with_capacity(plugin_name.len());
    let mut prev_sep = false;
    for ch in plugin_name.chars() {
        if ch.is_ascii_alphanumeric() {
            normalized.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep {
            normalized.push('_');
            prev_sep = true;
        }
    }
    let trimmed = normalized.trim_start_matches('_');
    let truncated = if trimmed.len() > 24 {
        &trimmed[..24]
    } else {
        trimmed
    };
    let short = truncated.trim_end_matches('_');
    let prefix = if short.is_empty() { "plugin" } else { short };
    format!("{prefix}__{tool}")
}

/// Whether `name` matches `^[a-z0-9_]{1,24}__[a-z][a-z0-9_]{0,23}$`
/// (exact parity with `isPluginToolName` in `src/shared/plugins.ts`).
pub(crate) fn is_plugin_tool_name(name: &str) -> bool {
    let Some((prefix, tool)) = name.split_once("__") else {
        return false;
    };
    if prefix.is_empty() || prefix.len() > 24 || tool.is_empty() || tool.len() > 24 {
        return false;
    }
    let prefix_ok = prefix
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
    let mut tool_bytes = tool.bytes();
    let first_ok = tool_bytes.next().is_some_and(|b| b.is_ascii_lowercase());
    let rest_ok = tool_bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
    prefix_ok && first_ok && rest_ok
}

struct McpCall<'a> {
    server: &'a str,
    tool: &'a str,
    direct: bool,
}

fn is_lower_tool_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// Parses a direct MCP tool title (`mcp__<server>__<tool>`, `kettu: <tool>`, `kettu_<tool>`,
/// `kettu/<tool>`, `kettu.<tool>`) matching `mcpCallOf` in `src/shared/mcp-call.ts`.
fn mcp_call_of(title: &str) -> Option<McpCall<'_>> {
    let name = title.trim();
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
        && !server.chars().any(char::is_whitespace)
        && !tool.chars().any(char::is_whitespace)
    {
        return Some(McpCall {
            server,
            tool,
            direct: true,
        });
    }
    if let Some(after_kettu) = name.strip_prefix(KETTU_SERVER) {
        let trimmed_after = after_kettu.trim_start();
        if let Some(after_colon) = trimmed_after
            .strip_prefix(':')
            .or_else(|| trimmed_after.strip_prefix('：'))
        {
            let tool = after_colon.trim_start();
            if is_lower_tool_token(tool) {
                return Some(McpCall {
                    server: KETTU_SERVER,
                    tool,
                    direct: true,
                });
            }
        }
        if let Some(first) = after_kettu.as_bytes().first().copied()
            && matches!(first, b'_' | b'.' | b'/')
        {
            let tool = &after_kettu[1..];
            if is_lower_tool_token(tool) {
                return Some(McpCall {
                    server: KETTU_SERVER,
                    tool,
                    direct: first != b'.',
                });
            }
        }
    }
    None
}

fn parse_json_object(raw: &str) -> Option<Map<String, Value>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn as_object_record(val: &Value) -> Option<Map<String, Value>> {
    match val {
        Value::Object(map) => Some(map.clone()),
        Value::String(text) => parse_json_object(text),
        _ => None,
    }
}

fn is_kettu_gateway_title(title: &str) -> bool {
    let trimmed = title.trim();
    if let Some(single) = mcp_call_of(trimmed) {
        return single.server == KETTU_SERVER && single.tool == GATEWAY_TOOL_NAME;
    }
    trimmed == AGY_KETTU_GATEWAY || trimmed == GATEWAY_TOOL_NAME
}

fn kettu_gateway_listed_tool(title: &str, raw_input: &str) -> Option<String> {
    if !is_kettu_gateway_title(title) {
        return None;
    }
    let input = parse_json_object(raw_input)?;
    if let Some(raw_server) = input.get("server")
        && !raw_server.is_null()
    {
        let server = raw_server.as_str()?.trim();
        if !server.is_empty() && server != KETTU_SERVER {
            return None;
        }
    }
    let tool = input.get("tool")?.as_str()?.trim();
    if tool.is_empty() {
        return None;
    }
    // Omitted or null arguments is a schema lookup, not a real tool execution.
    let args = input.get("arguments")?;
    if args.is_null() {
        return None;
    }
    let _ = as_object_record(args)?;
    Some(tool.to_owned())
}

fn listed_plugin_tool(title: &str, body: &str) -> Option<String> {
    if let Some(gw_tool) = kettu_gateway_listed_tool(title, body) {
        return Some(gw_tool);
    }
    let call = mcp_call_of(title)?;
    if call.server != KETTU_SERVER || !call.direct {
        return None;
    }
    Some(call.tool.to_owned())
}

/// Resolves which `thread.tool-card` plugin entry owns a tool call.
/// Matches `useToolCard` + `pluginToolCallOf`: rejects `execute` commands and non-Kettu calls,
/// and grants ownership only to the plugin whose listed MCP tool matches first.
pub(crate) fn match_tool_card<'a>(
    title: &str,
    body: &str,
    tool_kind: Option<&str>,
    entries: &'a [Entry],
) -> Option<MatchedToolCard<'a>> {
    if entries.is_empty() || tool_kind == Some("execute") {
        return None;
    }
    let listed = listed_plugin_tool(title, body)?;
    if !is_plugin_tool_name(&listed) {
        return None;
    }
    let mut matched_owner: Option<(&str, &str)> = None;
    'outer: for entry in entries {
        if let Some(tools) = entry.when.get("tools") {
            for tool in tools {
                if plugin_tool_name(&entry.plugin_name, tool) == listed {
                    matched_owner = Some((entry.plugin_id.as_str(), tool.as_str()));
                    break 'outer;
                }
            }
        }
    }
    let (owner_plugin_id, tool_name) = matched_owner?;
    let facts = SlotFacts {
        tools: Some(tool_name),
        ..Default::default()
    };
    let entry = entries.iter().find(|entry| {
        entry.plugin_id == owner_plugin_id
            && entry.shown
            && entry.view.is_some()
            && slot_shows(&entry.when, &["tools"], &facts)
    })?;
    Some(MatchedToolCard {
        entry,
        tool: tool_name.to_owned(),
    })
}

/// Builds the exact `PluginViewAbout` `kind: "tool"` subject sent to `invoke_plugin_slot`.
/// Returns `None` when the session or call anchor is not yet persisted on the host.
pub(crate) fn tool_card_subject(
    entry: &Entry,
    session_id: Option<&str>,
    call_id: Option<&str>,
) -> Option<Value> {
    let sid = session_id.filter(|s| !s.is_empty())?;
    let cid = call_id.filter(|c| !c.is_empty())?;
    Some(json!({
        "kind": "tool",
        "entry": entry.id,
        "sessionId": sid,
        "callId": cid,
    }))
}

fn status_text(status: ToolStatus, t: Theme) -> &'static str {
    match status {
        ToolStatus::Running => t.tr("Running…", "执行中…"),
        ToolStatus::Completed => t.tr("Completed", "已完成"),
        ToolStatus::Failed => t.tr("Failed", "失败"),
        ToolStatus::Cancelled => t.tr("Cancelled", "已取消"),
        ToolStatus::Empty => t.tr("Ready", "就绪"),
    }
}

/// Context needed to render the plugin tool-card surface and its footer switch.
pub(super) struct ToolCardRender<'a> {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub entry: &'a Entry,
    pub tool_name: &'a str,
    pub status: ToolStatus,
    pub session_id: Option<&'a str>,
    pub call_id: Option<&'a str>,
    pub has_raw_body: bool,
    pub show_raw: bool,
}

pub(super) fn render_tool_card_body(
    info: &ToolCardRender<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let status = status_text(info.status, t);
    let Some(subject) = tool_card_subject(info.entry, info.session_id, info.call_id) else {
        return div()
            .text_color(t.c("text-secondary"))
            .child(format!("{} · {}", info.tool_name, status));
    };
    Workbench::inline_plugin_slot(
        info.session_ix,
        format!("tool-{}-{status}", info.msg_ix),
        info.entry.clone(),
        subject,
        cx,
    )
}

/// Renders the footer under a plugin tool card (owner badge + Show raw call / Show card switch),
/// matching upstream `ToolCard` in `tool-slot.tsx`.
pub(super) fn render_tool_card_footer(
    info: &ToolCardRender<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let key = (info.session_ix, info.msg_ix);
    let show_raw = info.show_raw;
    let owner_label = if t.zh {
        format!("由 {} 提供", info.entry.plugin_name)
    } else {
        format!("Drawn by {}", info.entry.plugin_name)
    };
    let toggle_label = if show_raw {
        t.tr("Show card", "显示插件卡片")
    } else {
        t.tr("Show call", "查看原始调用")
    };

    row()
        .w_full()
        .min_w_0()
        .px(px(10.0))
        .py(px(5.0))
        .gap(px(8.0))
        .bg(t.c("bg-app"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(5.0))
                .child(icon("PuzzleIcon", 12.0, t.c("text-tertiary")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(owner_label),
                ),
        )
        .when(info.has_raw_body, |d| {
            d.child(
                row()
                    .id(("tool-slot-toggle", info.msg_ix as u64))
                    .role(Role::Button)
                    .aria_label(toggle_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .flex_none()
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if show_raw {
                            this.live_files.plugin_slots.tool_card_raw.remove(&key);
                        } else {
                            this.live_files.plugin_slots.tool_card_raw.insert(key);
                        }
                        this.remeasure_thread_item(key.1);
                        cx.notify();
                    }))
                    .child(toggle_label),
            )
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn tool_entry(plugin_id: &str, plugin_name: &str, id: &str, tools: &[&str]) -> Entry {
        let mut when = BTreeMap::new();
        if !tools.is_empty() {
            when.insert(
                "tools".into(),
                tools.iter().map(|t| (*t).to_owned()).collect(),
            );
        }
        Entry {
            plugin_id: plugin_id.into(),
            plugin_name: plugin_name.into(),
            slot: "thread.tool-card".into(),
            id: id.into(),
            key: format!("{plugin_id}:{id}"),
            title: "Query Result".into(),
            description: Some("Structured SQL table".into()),
            view: Some("sql-card".into()),
            when,
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    #[test]
    fn formats_and_validates_plugin_tool_names_like_shared_plugins_ts() {
        assert_eq!(
            plugin_tool_name("My-SQL.Kit", "run_query"),
            "my_sql_kit__run_query"
        );
        assert_eq!(plugin_tool_name("___", "ping"), "plugin__ping");
        assert_eq!(
            plugin_tool_name("a-very-long-plugin-name-exceeding-limit", "go"),
            "a_very_long_plugin_name__go"
        );
        assert!(is_plugin_tool_name("my_sql_kit__run_query"));
        assert!(!is_plugin_tool_name("plain_tool"));
        assert!(!is_plugin_tool_name("my_sql__1bad"));
        assert!(!is_plugin_tool_name("my_sql__Upper"));
    }

    #[test]
    fn matches_direct_kettu_mcp_and_gateway_calls_and_blocks_execute_and_third_party() {
        let entries = vec![tool_entry(
            "p0123456789ab",
            "db-kit",
            "query-card",
            &["run_query"],
        )];

        // Claude / Codex / Chinese colon / underscore / slash direct Kettu calls match.
        for title in [
            "mcp__kettu__db_kit__run_query",
            "kettu: db_kit__run_query",
            "kettu：db_kit__run_query",
            "kettu_db_kit__run_query",
            "kettu/db_kit__run_query",
        ] {
            let matched = match_tool_card(title, "", Some("other"), &entries)
                .unwrap_or_else(|| panic!("expected match for {title}"));
            assert_eq!(matched.entry.id, "query-card");
            assert_eq!(matched.tool, "run_query");
        }

        // Kettu gateway call with valid arguments object matches.
        let gw_body = r#"{"tool":"db_kit__run_query","arguments":{"sql":"SELECT 1"}}"#;
        let gw = match_tool_card(
            "mcp__kettu__call_kettu_tool",
            gw_body,
            Some("other"),
            &entries,
        )
        .expect("gateway match");
        assert_eq!(gw.tool, "run_query");

        // Gateway schema lookup (missing or null arguments) or third-party server must NOT match.
        assert!(
            match_tool_card(
                "mcp__kettu__call_kettu_tool",
                r#"{"tool":"db_kit__run_query"}"#,
                Some("other"),
                &entries
            )
            .is_none()
        );
        assert!(
            match_tool_card(
                "mcp__kettu__call_kettu_tool",
                r#"{"server":"other","tool":"db_kit__run_query","arguments":{}}"#,
                Some("other"),
                &entries
            )
            .is_none()
        );

        // OpenCode script call (`kettu.<tool>`), third-party MCP server, and `execute` commands
        // must never match plugin tool cards.
        assert!(match_tool_card("kettu.db_kit__run_query", "", Some("other"), &entries).is_none());
        assert!(
            match_tool_card("mcp__other__db_kit__run_query", "", Some("other"), &entries).is_none()
        );
        assert!(
            match_tool_card(
                "mcp__kettu__db_kit__run_query",
                "",
                Some("execute"),
                &entries
            )
            .is_none()
        );
    }

    #[test]
    fn enforces_first_owner_priority_and_builds_tool_about_subject() {
        let first = tool_entry("p111111111111", "sql-kit", "first-card", &["query"]);
        let second = tool_entry("p222222222222", "sql-kit", "second-card", &["query"]);
        let entries = [first.clone(), second];
        let matched =
            match_tool_card("kettu: sql_kit__query", "", Some("other"), &entries).expect("owner");
        assert_eq!(matched.entry.plugin_id, "p111111111111");
        assert_eq!(matched.entry.id, "first-card");

        assert!(tool_card_subject(&first, None, Some("call-1")).is_none());
        assert!(tool_card_subject(&first, Some("sess-1"), None).is_none());
        assert_eq!(
            tool_card_subject(&first, Some("sess-1"), Some("call-1")),
            Some(json!({
                "kind": "tool",
                "entry": "first-card",
                "sessionId": "sess-1",
                "callId": "call-1"
            }))
        );
    }
}
