//! Native MCP paste parsing for JSON snippets, `claude`/`codex mcp add` commands, and raw
//! stdio command lines.
//!
//! Direct `http(s)://` URL pastes are recognized and returned to JavaScript so hostname extraction
//! and URL validation use Node/V8's exact WHATWG `URL` parser.

use crate::js_text::{is_js_whitespace, trim_js};

use super::jsonc::{JsonObject, JsonValue, ParseOptions, RootFilter, parse_document};
use super::{NativeMcpParsedServer, extract_configured_mcp};

const MAX_PASTE_SERVERS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PasteOutcome {
    Url(String),
    Servers(Vec<NativeMcpParsedServer>),
    InvalidPaste,
    InvalidServer,
}

pub(crate) fn parse_mcp_paste_input(input: &str) -> PasteOutcome {
    let text = trim_js(input);
    if text.is_empty() {
        return PasteOutcome::InvalidPaste;
    }
    if text.starts_with('{') {
        return parse_json_paste(text);
    }
    if starts_with_http_scheme(text) {
        return PasteOutcome::Url(text.to_string());
    }
    let Some(words) = split_command(text) else {
        return PasteOutcome::InvalidPaste;
    };
    if words.is_empty() {
        return PasteOutcome::InvalidPaste;
    }
    if matches!(words[0].as_str(), "claude" | "codex")
        && words.get(1).map(String::as_str) == Some("mcp")
        && words.get(2).map(String::as_str) == Some("add")
    {
        return parse_cli_add(&words);
    }
    parse_generic_command(&words)
}

fn starts_with_http_scheme(text: &str) -> bool {
    let bytes = text.as_bytes();
    (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
}

fn parse_json_paste(text: &str) -> PasteOutcome {
    let Ok(Some(JsonValue::Object(root))) = parse_document(
        text,
        ParseOptions::STRICT_JSON,
        RootFilter::TopLevel(&["mcpServers"]),
    ) else {
        return PasteOutcome::InvalidPaste;
    };
    let Some(servers) = root.get("mcpServers").and_then(JsonValue::as_object) else {
        return PasteOutcome::InvalidPaste;
    };
    if servers.is_empty() || servers.len() > MAX_PASTE_SERVERS {
        return PasteOutcome::InvalidPaste;
    }
    let mut out = Vec::with_capacity(servers.len());
    for (name, config) in servers.entries_js_order() {
        match extract_configured_mcp(name, config, None, false, true) {
            Ok(Some(server)) => out.push(server),
            Ok(None) => return PasteOutcome::InvalidPaste,
            Err(()) => return PasteOutcome::InvalidServer,
        }
    }
    PasteOutcome::Servers(out)
}

/// Splits a command line into shell-style words, matching `@shared/mcp-command`'s `splitCommand`.
/// Returns `None` while a single or double quote remains unclosed.
pub(crate) fn split_command(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            } else if ch == '\\' && open == '"' && chars.peek() == Some(&'"') {
                word.push(chars.next().unwrap());
            } else {
                word.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            has = true;
        } else if ch == '\\'
            && chars
                .peek()
                .is_some_and(|&next| is_js_whitespace(next) || next == '"' || next == '\'')
        {
            word.push(chars.next().unwrap());
            has = true;
        } else if is_js_whitespace(ch) {
            if has {
                words.push(std::mem::take(&mut word));
            }
            has = false;
        } else {
            word.push(ch);
            has = true;
        }
    }
    if quote.is_some() {
        return None;
    }
    if has {
        words.push(word);
    }
    Some(words)
}

fn split_pair(text: &str, separator: char) -> Option<(String, String)> {
    let at = text.find(separator)?;
    if at == 0 {
        return None;
    }
    let left = trim_js(&text[..at]).to_string();
    let right = text[at + separator.len_utf8()..]
        .trim_start_matches(is_js_whitespace)
        .to_string();
    Some((left, right))
}

fn parse_cli_add(words: &[String]) -> PasteOutcome {
    let codex = words[0] == "codex";
    let args = &words[3..];
    let mut opt_transport: Option<String> = None;
    let mut opt_short_t: Option<String> = None;
    let mut opt_url: Option<String> = None;
    let mut opt_bearer: Option<String> = None;
    let mut env = JsonObject::new();
    let mut headers = JsonObject::new();
    let mut positional: Vec<String> = Vec::new();
    let mut separator: Option<usize> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            separator = Some(positional.len());
            positional.extend(args[i + 1..].iter().cloned());
            break;
        }
        let transport = opt_transport.as_deref().or(opt_short_t.as_deref());
        let remote = matches!(transport, Some("http" | "sse")) || opt_url.is_some();
        if !arg.starts_with('-') || (!codex && !remote && positional.len() > 1) {
            positional.push(arg.clone());
            i += 1;
            continue;
        }
        let (flag, value) = match arg.find('=') {
            Some(eq) => (&arg[..eq], arg[eq + 1..].to_string()),
            None => {
                i += 1;
                let Some(next) = args.get(i) else {
                    return PasteOutcome::InvalidPaste;
                };
                (arg.as_str(), next.clone())
            }
        };
        match flag {
            "-e" | "--env" => {
                let Some((name, val)) = split_pair(&value, '=') else {
                    return PasteOutcome::InvalidPaste;
                };
                env.insert(name, JsonValue::String(val));
            }
            "-H" | "--header" => {
                let Some((name, val)) = split_pair(&value, ':') else {
                    return PasteOutcome::InvalidPaste;
                };
                headers.insert(name, JsonValue::String(val));
            }
            "--transport" => opt_transport = Some(value),
            "-t" => opt_short_t = Some(value),
            "--url" => opt_url = Some(value),
            "--bearer-token-env-var" => opt_bearer = Some(value),
            "-s" | "--scope" => {}
            _ => return PasteOutcome::InvalidPaste,
        }
        i += 1;
    }

    let Some(name) = positional.first() else {
        return PasteOutcome::InvalidPaste;
    };
    if name.is_empty() || (codex && separator.is_some_and(|at| at != 1)) {
        return PasteOutcome::InvalidPaste;
    }
    let target = positional.get(1);
    let transport_type = opt_transport.or(opt_short_t);
    let url = opt_url.or_else(|| {
        if matches!(transport_type.as_deref(), Some("http" | "sse")) {
            target.cloned()
        } else {
            None
        }
    });

    let config = if let Some(url) = url {
        let mut fields = JsonObject::with_capacity(4);
        fields.insert("url".to_string(), JsonValue::String(url));
        fields.insert("headers".to_string(), JsonValue::Object(headers));
        if let Some(kind) = transport_type {
            fields.insert("type".to_string(), JsonValue::String(kind));
        }
        if let Some(bearer) = opt_bearer {
            fields.insert(
                "bearer_token_env_var".to_string(),
                JsonValue::String(bearer),
            );
        }
        JsonValue::Object(fields)
    } else {
        let Some(target) = target else {
            return PasteOutcome::InvalidPaste;
        };
        let server_args = positional[2..]
            .iter()
            .cloned()
            .map(JsonValue::String)
            .collect();
        let mut fields = JsonObject::with_capacity(3);
        fields.insert("command".to_string(), JsonValue::String(target.clone()));
        fields.insert("args".to_string(), JsonValue::Array(server_args));
        fields.insert("env".to_string(), JsonValue::Object(env));
        JsonValue::Object(fields)
    };

    match extract_configured_mcp(name, &config, None, false, true) {
        Ok(Some(server)) => PasteOutcome::Servers(vec![server]),
        Ok(None) => PasteOutcome::InvalidPaste,
        Err(()) => PasteOutcome::InvalidServer,
    }
}

fn parse_generic_command(words: &[String]) -> PasteOutcome {
    let command = &words[0];
    let action = words.get(1).map(String::as_str);
    let target = words.get(2).map(String::as_str);

    let base = command.rsplit(['\\', '/']).next().unwrap_or("server");
    let pkg = if command == "npx" && matches!(action, Some("-y" | "--yes")) {
        target
            .and_then(|value| value.rsplit('/').next())
            .and_then(|value| value.split('@').next())
            .filter(|value| !value.is_empty())
    } else {
        None
    };
    let raw_name = match pkg {
        Some(value) => value.to_string(),
        None => strip_windows_executable_ext(base).to_string(),
    };
    let name = if is_market_name(&raw_name) {
        raw_name
    } else {
        server_name_standalone(&raw_name)
    };

    let args = words[1..].iter().cloned().map(JsonValue::String).collect();
    let mut fields = JsonObject::with_capacity(2);
    fields.insert("command".to_string(), JsonValue::String(command.clone()));
    fields.insert("args".to_string(), JsonValue::Array(args));
    let config = JsonValue::Object(fields);

    match extract_configured_mcp(&name, &config, None, false, true) {
        Ok(Some(server)) => PasteOutcome::Servers(vec![server]),
        Ok(None) => PasteOutcome::InvalidPaste,
        Err(()) => PasteOutcome::InvalidServer,
    }
}

fn strip_windows_executable_ext(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 {
        let suffix = &bytes[bytes.len() - 4..];
        if suffix.eq_ignore_ascii_case(b".exe")
            || suffix.eq_ignore_ascii_case(b".cmd")
            || suffix.eq_ignore_ascii_case(b".bat")
        {
            return &name[..name.len() - 4];
        }
    }
    name
}

/// Matches `MARKET_NAME = /^[a-z0-9][a-z0-9_-]{0,47}$/` in `@shared/marketplace`.
pub(crate) fn is_market_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Matches `plain(text)` in `@shared/marketplace`'s `serverName`.
fn plain_server_name(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut prev_dash = false;
    for ch in lower.chars() {
        let allowed = ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-';
        if allowed {
            if ch == '-' {
                if !prev_dash {
                    out.push('-');
                    prev_dash = true;
                }
            } else {
                out.push(ch);
                prev_dash = false;
            }
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out
        .trim_start_matches(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .trim_end_matches(['-', '_']);
    trimmed.to_string()
}

/// Matches `last.replace(/^mcp[-_]?(server)?[-_]?|[-_]?mcp([-_]?server)?$/gi, '')`.
fn strip_mcp_affixes(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    if bytes
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"mcp"))
    {
        let mut p = 3;
        if matches!(bytes.get(p), Some(b'-' | b'_')) {
            p += 1;
        }
        if bytes
            .get(p..p + 6)
            .is_some_and(|word| word.eq_ignore_ascii_case(b"server"))
        {
            p += 6;
        }
        if matches!(bytes.get(p), Some(b'-' | b'_')) {
            p += 1;
        }
        start = p;
    }
    let rest = &text[start..];
    let rbytes = rest.as_bytes();
    let mut end = rbytes.len();

    // Check longest greedy match for `[-_]?mcp([-_]?server)?$` from left-to-right within `rest`.
    let mut best_suffix_start: Option<usize> = None;
    for pos in 0..rbytes.len() {
        let mut p = pos;
        if matches!(rbytes.get(p), Some(b'-' | b'_')) {
            p += 1;
        }
        if !rbytes
            .get(p..p + 3)
            .is_some_and(|word| word.eq_ignore_ascii_case(b"mcp"))
        {
            continue;
        }
        p += 3;
        if p == rbytes.len() {
            best_suffix_start = Some(pos);
            break;
        }
        if matches!(rbytes.get(p), Some(b'-' | b'_')) {
            p += 1;
        }
        if p + 6 == rbytes.len()
            && rbytes
                .get(p..p + 6)
                .is_some_and(|word| word.eq_ignore_ascii_case(b"server"))
        {
            best_suffix_start = Some(pos);
            break;
        }
    }
    if let Some(cut) = best_suffix_start {
        end = cut;
    }
    &rest[..end]
}

/// Matches `serverName(id, [])` in `@shared/marketplace`.
pub(crate) fn server_name_standalone(id: &str) -> String {
    let last = id.rsplit('/').next().unwrap_or(id);
    let short = plain_server_name(strip_mcp_affixes(last));
    let full = if short.is_empty() {
        plain_server_name(last)
    } else {
        short
    };
    let truncated = if full.len() > 40 { &full[..40] } else { &full };
    let base = if is_market_name(truncated) {
        truncated
    } else {
        "server"
    };
    if base == "kettu" {
        "kettu-2".to_string()
    } else {
        base.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_command_matches_shell_quoting_semantics() {
        assert_eq!(
            split_command(r#"npx -y "@scope/pkg" --arg='hello world' a\ b"#),
            Some(vec![
                "npx".to_string(),
                "-y".to_string(),
                "@scope/pkg".to_string(),
                "--arg=hello world".to_string(),
                "a b".to_string(),
            ])
        );
        assert_eq!(split_command(r#"npx "unclosed"#), None);
        assert_eq!(
            split_command(r#"echo "" ''"#),
            Some(vec!["echo".into(), "".into(), "".into()])
        );
        assert_eq!(
            split_command(
                r#"claude mcp add fs -- "C:\Program Files\MCP\server.exe" 'C:\dir\' next \\server\share\data"#
            ),
            Some(vec![
                "claude".into(),
                "mcp".into(),
                "add".into(),
                "fs".into(),
                "--".into(),
                r"C:\Program Files\MCP\server.exe".into(),
                r"C:\dir\".into(),
                "next".into(),
                r"\\server\share\data".into(),
            ])
        );
    }

    #[test]
    fn server_name_matches_marketplace_rules() {
        assert_eq!(server_name_standalone("mcp-server-github"), "github");
        assert_eq!(server_name_standalone("docs-mcp-server"), "docs");
        assert_eq!(server_name_standalone("mcp-server"), "mcp-server");
        assert_eq!(server_name_standalone("Kettu"), "kettu-2");
        assert_eq!(server_name_standalone("!!!"), "server");
        assert_eq!(server_name_standalone("io.github.foo/bar_mcp"), "bar");
    }

    #[test]
    fn parses_json_cli_and_generic_pastes() {
        let json = r#"{"mcpServers":{"docs":{"command":"npx","args":["-y","docs-mcp"],"env":{"TOKEN":"","HOME":"${HOME}","KEY":"secret"}}}}"#;
        let PasteOutcome::Servers(servers) = parse_mcp_paste_input(json) else {
            panic!("expected servers");
        };
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "docs");
        let env = servers[0].env.as_ref().unwrap();
        // Empty string in paste becomes unset secret placeholder, not literal.
        assert_eq!(env[0].name, "TOKEN");
        assert_eq!(env[0].value, None);
        assert_eq!(env[1].value.as_deref(), Some("${HOME}"));
        assert_eq!(env[2].value, None);
        let secrets = servers[0].secrets.as_ref().unwrap();
        assert_eq!(secrets.len(), 1);
        assert_eq!(secrets[0].name, "KEY");
        assert_eq!(secrets[0].value, "secret");

        let cli_http = parse_mcp_paste_input(
            r#"claude mcp add --transport sse -H "Authorization: Bearer tok" remote https://mcp.example.com/sse"#,
        );
        let PasteOutcome::Servers(http_servers) = cli_http else {
            panic!("expected cli http server");
        };
        assert_eq!(http_servers[0].name, "remote");
        assert_eq!(http_servers[0].spec_type, "http");
        assert_eq!(http_servers[0].transport.as_deref(), Some("sse"));
        assert_eq!(
            http_servers[0].url.as_deref(),
            Some("https://mcp.example.com/sse")
        );

        let cli_codex = parse_mcp_paste_input(
            r#"codex mcp add -e API_KEY=val123 local -- npx -y @modelcontextprotocol/server-memory"#,
        );
        let PasteOutcome::Servers(codex_servers) = cli_codex else {
            panic!("expected codex stdio server");
        };
        assert_eq!(codex_servers[0].name, "local");
        assert_eq!(codex_servers[0].command.as_deref(), Some("npx"));
        assert_eq!(
            codex_servers[0].args.as_deref(),
            Some(
                &[
                    "-y".to_string(),
                    "@modelcontextprotocol/server-memory".to_string()
                ][..]
            )
        );

        let generic = parse_mcp_paste_input("npx -y @example/notes@2.0.0 --port 8080");
        let PasteOutcome::Servers(gen_servers) = generic else {
            panic!("expected generic server");
        };
        assert_eq!(gen_servers[0].name, "notes");

        assert_eq!(
            parse_mcp_paste_input("  https://mcp.example.com/v1  "),
            PasteOutcome::Url("https://mcp.example.com/v1".to_string())
        );

        assert_eq!(
            parse_mcp_paste_input(
                r#"{"mcpServers":{"disabled":{"command":"node","disabled":true}}}"#
            ),
            PasteOutcome::InvalidPaste
        );
        assert_eq!(
            parse_mcp_paste_input(r#"{"mcpServers":{"bad":{"command":"   "}}}"#),
            PasteOutcome::InvalidServer
        );
        assert_eq!(
            parse_mcp_paste_input(
                r#"{"mcpServers":{"cred":{"url":"https://user:TOP_SECRET@example.com/mcp"}}}"#
            ),
            PasteOutcome::InvalidServer
        );
    }
}
