//! Read-only loader and frontmatter parser for `<profile>/marketplace/commands/*.md`.
//!
//! Mirrors `src/agent-host/commands/service.ts`, `src/agent-host/commands/format.ts`,
//! and `parseKettuCommands` in `native/desktop/preview/live-commands.ts`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use super::wire::{
    MAX_COMMANDS, MAX_DESC_CHARS, MAX_HINT_CHARS, NEEDS_HOST, UserCommand, has_forbidden_control,
    is_regular_single_link_file, is_symlink_or_reparse, normalize_single_line, parse_command_name,
    probe_rel_entry, utf16_len,
};

const COMMAND_FILE_BYTES: u64 = 256 * 1024;
const MAX_ARGUMENTS: usize = 10;
const MAX_NEEDS: usize = 20;
const MAX_DESC_RAW_CHARS: usize = 500;
const MAX_FLOW_CONTINUATION_LINES: usize = 64;

/// Loads sorted valid user slash commands from `<profile>/marketplace/commands/*.md`.
pub(crate) fn load_user_commands(profile: &Path) -> Result<Vec<UserCommand>, &'static str> {
    let Some((dir, meta)) = probe_rel_entry(profile, &["marketplace", "commands"])? else {
        return Ok(Vec::new());
    };
    if !meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let read_dir = fs::read_dir(&dir).map_err(|_| NEEDS_HOST)?;
    let mut file_names = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|_| NEEDS_HOST)?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        file_names.push(name);
    }
    file_names.sort();

    let mut out = Vec::new();
    for file_name in file_names {
        if file_name.starts_with('.') || !file_name.ends_with(".md") {
            continue;
        }
        let stem = &file_name[..file_name.len() - 3];
        if !is_command_item_name(stem) {
            continue;
        }
        let file_path = dir.join(&file_name);
        let file_meta = match fs::symlink_metadata(&file_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(NEEDS_HOST),
        };
        if is_symlink_or_reparse(&file_meta) {
            return Err(NEEDS_HOST);
        }
        if !file_meta.is_file() {
            continue;
        }
        if !is_regular_single_link_file(&file_meta) {
            return Err(NEEDS_HOST);
        }
        if file_meta.len() > COMMAND_FILE_BYTES {
            continue;
        }

        let file = File::open(&file_path).map_err(|_| NEEDS_HOST)?;
        let mut buf = Vec::with_capacity(file_meta.len() as usize);
        let mut limited = file.take(COMMAND_FILE_BYTES.saturating_add(1));
        limited.read_to_end(&mut buf).map_err(|_| NEEDS_HOST)?;
        if buf.len() as u64 > COMMAND_FILE_BYTES {
            continue;
        }
        let text = String::from_utf8(buf).map_err(|_| NEEDS_HOST)?;

        let Some(parsed) = parse_command_file(&text)? else {
            continue;
        };

        let Some(name) = parse_command_name(stem) else {
            return Err("request_failed");
        };
        if has_forbidden_control(&parsed.description) {
            return Err("request_failed");
        }
        let description = normalize_single_line(&parsed.description, MAX_DESC_CHARS);
        let input_hint = parsed
            .input_hint
            .filter(|hint| !has_forbidden_control(hint))
            .map(|hint| normalize_single_line(&hint, MAX_HINT_CHARS))
            .filter(|hint| !hint.is_empty());

        out.push(UserCommand {
            name,
            description,
            input_hint,
        });
        if out.len() >= MAX_COMMANDS {
            break;
        }
    }
    Ok(out)
}

/// Matches `COMMAND_ITEM_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,62}[A-Za-z0-9])?$/`.
pub(crate) fn is_command_item_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.len() {
        0 => false,
        1 => bytes[0].is_ascii_alphanumeric(),
        2..=64 => {
            bytes[0].is_ascii_alphanumeric()
                && bytes[bytes.len() - 1].is_ascii_alphanumeric()
                && bytes[1..bytes.len() - 1]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
        }
        _ => false,
    }
}

fn is_argument_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

struct ParsedCommandMeta {
    description: String,
    input_hint: Option<String>,
}

#[derive(Debug)]
enum YamlVal {
    Null,
    Bool(bool),
    Number,
    Str(String),
    Seq(Vec<YamlVal>),
    Map(Vec<(String, YamlVal)>),
}

#[derive(Debug, PartialEq, Eq)]
enum YamlErr {
    Invalid,
    NeedsHost,
}

#[derive(Clone, Copy, Debug)]
struct BlockScalarHeader {
    folded: bool,
    chomp: i8,
    explicit_indent: Option<usize>,
}

/// Splits YAML frontmatter matching `FRONT_MATTER` in `src/agent-host/commands/format.ts`:
/// `/^\uFEFF?---[ \t]*\r?\n([\s\S]*?)\r?\n(?:---|\.\.\.)[ \t]*(?:\r?\n|$)/`.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(after_open) = stripped.strip_prefix("---") else {
        return (None, stripped);
    };
    let open_end = match after_open.find('\n') {
        Some(pos) => pos,
        None => return (None, stripped),
    };
    let open_trail = after_open[..open_end]
        .strip_suffix('\r')
        .unwrap_or(&after_open[..open_end]);
    if !open_trail.bytes().all(|b| b == b' ' || b == b'\t') {
        return (None, stripped);
    }

    let rest = &after_open[open_end + 1..];
    // There must be a newline before the closing `---` or `...`, matching
    // `([\s\S]*?)\r?\n(?:---|\.\.\.)[ \t]*(?:\r?\n|$)`.
    let mut offset = 0usize;
    while let Some(nl_rel) = rest[offset..].find('\n') {
        let nl = offset + nl_rel;
        let line_start = nl + 1;
        let next_nl = rest[line_start..]
            .find('\n')
            .map(|p| line_start + p)
            .unwrap_or(rest.len());
        let candidate = rest[line_start..next_nl]
            .strip_suffix('\r')
            .unwrap_or(&rest[line_start..next_nl]);
        if let Some(trail) = candidate
            .strip_prefix("---")
            .or_else(|| candidate.strip_prefix("..."))
            && trail.bytes().all(|b| b == b' ' || b == b'\t')
        {
            let yaml_end = if nl > 0 && rest.as_bytes()[nl - 1] == b'\r' {
                nl - 1
            } else {
                nl
            };
            let body_start = if next_nl < rest.len() {
                next_nl + 1
            } else {
                rest.len()
            };
            return (Some(&rest[..yaml_end]), &rest[body_start..]);
        }
        offset = line_start;
    }
    (None, stripped)
}

fn parse_command_file(text: &str) -> Result<Option<ParsedCommandMeta>, &'static str> {
    let (front_yaml, body) = split_frontmatter(text);
    let fields = match front_yaml {
        None => Vec::new(),
        Some(yaml_text) => match parse_frontmatter_map(yaml_text) {
            Ok(Some(map)) => map,
            Ok(None) | Err(YamlErr::Invalid) => return Ok(None),
            Err(YamlErr::NeedsHost) => return Err(NEEDS_HOST),
        },
    };

    if body.trim().is_empty() {
        return Ok(None);
    }

    let mut description = String::new();
    let mut input_hint: Option<String> = None;

    for (key, value) in fields {
        match key.as_str() {
            "description" => match value {
                YamlVal::Str(s) => description = one_line_chars(&s, MAX_DESC_RAW_CHARS),
                _ => return Ok(None),
            },
            "arguments" => match parse_arguments(&value) {
                Some(args) => {
                    if !args.is_empty() {
                        input_hint = Some(
                            args.into_iter()
                                .map(|(name, required)| {
                                    if required {
                                        format!("<{name}>")
                                    } else {
                                        format!("[{name}]")
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(" "),
                        );
                    }
                }
                None => return Ok(None),
            },
            "skills" | "mcp" => {
                if !validate_needs_list(&value) {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }

    Ok(Some(ParsedCommandMeta {
        description,
        input_hint,
    }))
}

fn parse_arguments(value: &YamlVal) -> Option<Vec<(String, bool)>> {
    match value {
        YamlVal::Null => Some(Vec::new()),
        YamlVal::Seq(items) => {
            if items.len() > MAX_ARGUMENTS {
                return None;
            }
            let mut seen = HashSet::with_capacity(items.len());
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let YamlVal::Map(entries) = item else {
                    return None;
                };
                let mut name: Option<String> = None;
                let mut required = true;
                for (k, v) in entries {
                    match k.as_str() {
                        "name" => match v {
                            YamlVal::Str(s) => name = Some(s.clone()),
                            _ => return None,
                        },
                        "help" => match v {
                            YamlVal::Str(_) => {}
                            _ => return None,
                        },
                        "required" => match v {
                            YamlVal::Bool(b) => required = *b,
                            _ => return None,
                        },
                        _ => {}
                    }
                }
                let arg_name = name?;
                if !is_argument_name(&arg_name)
                    || arg_name == "arguments"
                    || !seen.insert(arg_name.clone())
                {
                    return None;
                }
                out.push((arg_name, required));
            }
            Some(out)
        }
        _ => None,
    }
}

fn validate_needs_list(value: &YamlVal) -> bool {
    match value {
        YamlVal::Null => true,
        YamlVal::Seq(items) => {
            if items.len() > MAX_NEEDS {
                return false;
            }
            items.iter().all(|item| match item {
                YamlVal::Str(s) => !s.trim().is_empty() && utf16_len(s) <= 200,
                _ => false,
            })
        }
        _ => false,
    }
}

fn one_line_chars(value: &str, max_chars: usize) -> String {
    let collapsed = super::wire::collapse_whitespace(value);
    let mut iter = collapsed.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        let Some(ch) = iter.next() else {
            break;
        };
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------------
// Strict subset YAML 1.2 frontmatter parser matching `yaml` v2 Core Schema:
// returns `YamlErr::Invalid` only for guaranteed invalid/non-map YAML (which
// TS `CommandsService` skips), and fails closed with `YamlErr::NeedsHost` on
// unsupported or ambiguous YAML constructs (anchors, aliases, tags, explicit
// keys, merge keys, tabs, multiline quoted scalars, compact nested sequences).
// ---------------------------------------------------------------------------

fn parse_frontmatter_map(yaml: &str) -> Result<Option<Vec<(String, YamlVal)>>, YamlErr> {
    let lines: Vec<&str> = yaml.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut idx = 0usize;
    skip_blank_and_comments(&lines, &mut idx);
    if idx >= lines.len() {
        return Ok(Some(Vec::new()));
    }

    let first = lines[idx].trim_start();
    if first.starts_with('%')
        || first.starts_with('&')
        || first.starts_with('*')
        || first.starts_with('!')
        || first == "?"
        || first.starts_with("? ")
        || first.starts_with("?\t")
    {
        return Err(YamlErr::NeedsHost);
    }
    // Root flow map `{ ... }` (single-line or multiline).
    if first.starts_with('{') {
        leading_spaces(lines[idx])?;
        let first_trimmed = strip_inline_comment(first).trim();
        idx += 1;
        let collected = collect_flow_value(&lines, &mut idx, first_trimmed)?;
        let val = parse_inline_value(&collected)?;
        skip_blank_and_comments(&lines, &mut idx);
        if idx < lines.len() {
            return Err(YamlErr::NeedsHost);
        }
        return match val {
            YamlVal::Map(entries) => Ok(Some(entries)),
            YamlVal::Null => Ok(Some(Vec::new())),
            _ => Ok(None),
        };
    }
    // Root block sequence or flow sequence is never a map -> invalid command frontmatter.
    if first.starts_with("- ") || first == "-" || first.starts_with("-\t") || first.starts_with('[')
    {
        return Ok(None);
    }

    let base_indent = leading_spaces(lines[idx])?;
    if !looks_like_mapping_line(first) {
        let trimmed = strip_inline_comment(first).trim();
        if trimmed.starts_with('|') || trimmed.starts_with('>') {
            return Ok(None);
        }
        let mut rest_idx = idx + 1;
        skip_blank_and_comments(&lines, &mut rest_idx);
        if rest_idx >= lines.len() {
            return match parse_inline_value(trimmed)? {
                YamlVal::Null => Ok(Some(Vec::new())),
                _ => Ok(None),
            };
        }
        return Err(YamlErr::NeedsHost);
    }

    let map = parse_block_map(&lines, &mut idx, base_indent)?;
    skip_blank_and_comments(&lines, &mut idx);
    if idx < lines.len() {
        return Err(YamlErr::NeedsHost);
    }
    Ok(Some(map))
}

fn skip_blank_and_comments(lines: &[&str], idx: &mut usize) {
    while *idx < lines.len() {
        let trimmed = lines[*idx].trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            *idx += 1;
        } else {
            break;
        }
    }
}

fn leading_spaces(line: &str) -> Result<usize, YamlErr> {
    let mut count = 0usize;
    for b in line.bytes() {
        if b == b' ' {
            count += 1;
        } else if b == b'\t' {
            return Err(YamlErr::NeedsHost);
        } else {
            break;
        }
    }
    Ok(count)
}

fn parse_block_map(
    lines: &[&str],
    idx: &mut usize,
    indent: usize,
) -> Result<Vec<(String, YamlVal)>, YamlErr> {
    let mut entries: Vec<(String, YamlVal)> = Vec::new();
    while *idx < lines.len() {
        skip_blank_and_comments(lines, idx);
        if *idx >= lines.len() {
            break;
        }
        let line = lines[*idx];
        let cur_indent = leading_spaces(line)?;
        if cur_indent < indent {
            break;
        }
        if cur_indent > indent {
            return Err(YamlErr::NeedsHost);
        }
        let content = &line[cur_indent..];
        if content.starts_with("- ") || content == "-" || content.starts_with("-\t") {
            break;
        }
        if content.starts_with("? ") || content == "?" || content.starts_with("?\t") {
            return Err(YamlErr::NeedsHost);
        }
        let (key, raw_val) = split_key_value(content)?;
        if key == "<<" {
            return Err(YamlErr::NeedsHost);
        }
        *idx += 1;
        let value = parse_value_after_colon(lines, idx, indent, raw_val)?;
        if entries.iter().any(|(k, _)| k == &key) {
            return Err(YamlErr::Invalid);
        }
        entries.push((key, value));
    }
    Ok(entries)
}

fn split_key_value(content: &str) -> Result<(String, &str), YamlErr> {
    if content.starts_with('\'') || content.starts_with('"') {
        let (key, rest) = parse_quoted_prefix(content)?;
        let rest = rest.trim_start_matches(' ');
        let Some(after_colon) = rest.strip_prefix(':') else {
            return Err(YamlErr::NeedsHost);
        };
        return Ok((key, after_colon.trim_start_matches([' ', '\t'])));
    }
    let bytes = content.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next = bytes.get(i + 1).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                let raw_key = content[..i].trim();
                if raw_key.is_empty()
                    || raw_key.starts_with('&')
                    || raw_key.starts_with('*')
                    || raw_key.starts_with('!')
                {
                    return Err(YamlErr::NeedsHost);
                }
                let raw_val = content[i + 1..].trim_start_matches([' ', '\t']);
                return Ok((raw_key.to_owned(), raw_val));
            }
        }
    }
    Err(YamlErr::NeedsHost)
}

fn parse_value_after_colon(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    raw_val: &str,
) -> Result<YamlVal, YamlErr> {
    let trimmed = strip_inline_comment(raw_val).trim();
    if trimmed.starts_with('&') || trimmed.starts_with('*') || trimmed.starts_with('!') {
        return Err(YamlErr::NeedsHost);
    }

    if trimmed.starts_with('|') || trimmed.starts_with('>') {
        let header = parse_block_scalar_header(trimmed)?;
        return parse_block_scalar(lines, idx, parent_indent, header);
    }

    if trimmed.is_empty() {
        // Look ahead for a nested block sequence or nested block mapping.
        let mut probe = *idx;
        skip_blank_and_comments(lines, &mut probe);
        if probe >= lines.len() {
            return Ok(YamlVal::Null);
        }
        let next_indent = leading_spaces(lines[probe])?;
        let next_content = &lines[probe][next_indent..];
        if next_content.starts_with("-\t") {
            return Err(YamlErr::NeedsHost);
        }
        let is_seq = next_content == "-" || next_content.starts_with("- ");
        if next_indent > parent_indent || (next_indent == parent_indent && is_seq) {
            *idx = probe;
            if is_seq {
                let seq = parse_block_seq(lines, idx, next_indent)?;
                return Ok(YamlVal::Seq(seq));
            }
            let map = parse_block_map(lines, idx, next_indent)?;
            return Ok(YamlVal::Map(map));
        }
        return Ok(YamlVal::Null);
    }

    // Flow collection (single-line or multiline) or quoted scalar.
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        let collected = collect_flow_value(lines, idx, trimmed)?;
        return parse_inline_value(&collected);
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let (s, rest) = parse_quoted_prefix(trimmed)?;
        let trailing = strip_inline_comment(rest).trim();
        if !trailing.is_empty() {
            return Err(YamlErr::NeedsHost);
        }
        return Ok(YamlVal::Str(s));
    }

    if has_forbidden_plain_start(trimmed) || has_unquoted_mapping_colon(trimmed) {
        return Err(YamlErr::NeedsHost);
    }

    let mut combined = trimmed.to_owned();
    let mut had_continuation = false;
    while *idx < lines.len() {
        let mut probe = *idx;
        let mut blanks = 0usize;
        while probe < lines.len() && lines[probe].trim().is_empty() {
            probe += 1;
            blanks += 1;
        }
        if probe >= lines.len() {
            break;
        }
        let next_line = lines[probe];
        if next_line.trim_start().starts_with('#') {
            break;
        }
        let next_indent = leading_spaces(next_line)?;
        if next_indent <= parent_indent {
            break;
        }
        let cont = strip_inline_comment(&next_line[next_indent..]).trim();
        if cont.starts_with("- ")
            || cont == "-"
            || cont.starts_with("-\t")
            || looks_like_mapping_line(cont)
            || has_unquoted_mapping_colon(cont)
        {
            return Err(YamlErr::NeedsHost);
        }
        if blanks > 0 {
            for _ in 0..blanks {
                combined.push('\n');
            }
        } else {
            combined.push(' ');
        }
        combined.push_str(cont);
        had_continuation = true;
        *idx = probe + 1;
    }

    if had_continuation {
        Ok(YamlVal::Str(combined))
    } else {
        parse_plain_scalar(&combined)
    }
}

fn has_forbidden_plain_start(text: &str) -> bool {
    let Some(first) = text.as_bytes().first().copied() else {
        return false;
    };
    if matches!(
        first,
        b'@' | b'`'
            | b'%'
            | b','
            | b']'
            | b'}'
            | b'&'
            | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'['
            | b'{'
            | b'#'
    ) {
        return true;
    }
    if matches!(first, b'-' | b'?' | b':') {
        return matches!(text.as_bytes().get(1), None | Some(b' ' | b'\t'));
    }
    false
}

fn parse_block_seq(
    lines: &[&str],
    idx: &mut usize,
    indent: usize,
) -> Result<Vec<YamlVal>, YamlErr> {
    let mut items = Vec::new();
    while *idx < lines.len() {
        skip_blank_and_comments(lines, idx);
        if *idx >= lines.len() {
            break;
        }
        let line = lines[*idx];
        let cur_indent = leading_spaces(line)?;
        if cur_indent < indent {
            break;
        }
        if cur_indent > indent {
            return Err(YamlErr::NeedsHost);
        }
        let content = &line[cur_indent..];
        if content.starts_with("-\t") {
            return Err(YamlErr::NeedsHost);
        }
        let after_dash = if content == "-" {
            ""
        } else if let Some(rest) = content.strip_prefix("- ") {
            rest
        } else {
            break;
        };
        let extra_spaces = after_dash.bytes().take_while(|&b| b == b' ').count();
        let item_indent = indent + 2 + extra_spaces;
        let item_text = &after_dash[extra_spaces..];
        *idx += 1;

        if item_text.trim().is_empty() || item_text.trim_start().starts_with('#') {
            let mut probe = *idx;
            skip_blank_and_comments(lines, &mut probe);
            if probe < lines.len() {
                let next_indent = leading_spaces(lines[probe])?;
                if next_indent > indent {
                    *idx = probe;
                    let next_content = &lines[*idx][next_indent..];
                    if next_content.starts_with("-\t") {
                        return Err(YamlErr::NeedsHost);
                    }
                    if next_content == "-" || next_content.starts_with("- ") {
                        items.push(YamlVal::Seq(parse_block_seq(lines, idx, next_indent)?));
                    } else {
                        items.push(YamlVal::Map(parse_block_map(lines, idx, next_indent)?));
                    }
                    continue;
                }
            }
            items.push(YamlVal::Null);
            continue;
        }

        if item_text == "-" || item_text.starts_with("- ") || item_text.starts_with("-\t") {
            return Err(YamlErr::NeedsHost);
        }

        if looks_like_mapping_line(item_text) {
            let (first_key, first_raw) = split_key_value(item_text)?;
            if first_key == "<<" {
                return Err(YamlErr::NeedsHost);
            }
            let first_val = parse_value_after_colon(lines, idx, item_indent, first_raw)?;
            let mut map = vec![(first_key, first_val)];
            let rest = parse_block_map(lines, idx, item_indent)?;
            for (k, v) in rest {
                if map.iter().any(|(ek, _)| ek == &k) {
                    return Err(YamlErr::Invalid);
                }
                map.push((k, v));
            }
            items.push(YamlVal::Map(map));
        } else {
            items.push(parse_value_after_colon(lines, idx, indent, item_text)?);
        }
    }
    Ok(items)
}

fn looks_like_mapping_line(text: &str) -> bool {
    if text.starts_with('[') || text.starts_with('{') {
        return false;
    }
    if text.starts_with('"') || text.starts_with('\'') {
        if let Ok((_, rest)) = parse_quoted_prefix(text) {
            return rest.trim_start_matches(' ').starts_with(':');
        }
        return false;
    }
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' && i > 0 {
            let next = bytes.get(i + 1).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                return true;
            }
        }
    }
    false
}

fn parse_block_scalar_header(trimmed: &str) -> Result<BlockScalarHeader, YamlErr> {
    let mut chars = trimmed.chars();
    let folded = match chars.next() {
        Some('>') => true,
        Some('|') => false,
        _ => return Err(YamlErr::Invalid),
    };
    let mut chomp: Option<i8> = None;
    let mut explicit_indent: Option<usize> = None;
    for ch in chars {
        match ch {
            '+' if chomp.is_none() => chomp = Some(1),
            '-' if chomp.is_none() => chomp = Some(-1),
            '1'..='9' if explicit_indent.is_none() => {
                explicit_indent = ch.to_digit(10).map(|d| d as usize);
            }
            _ => return Err(YamlErr::Invalid),
        }
    }
    Ok(BlockScalarHeader {
        folded,
        chomp: chomp.unwrap_or(0),
        explicit_indent,
    })
}

fn parse_block_scalar(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    header: BlockScalarHeader,
) -> Result<YamlVal, YamlErr> {
    let mut raw_lines: Vec<&str> = Vec::new();
    let mut block_indent: Option<usize> = header.explicit_indent.map(|d| parent_indent + d);

    while *idx < lines.len() {
        let line = lines[*idx];
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        if line[spaces..].trim().is_empty() {
            raw_lines.push("");
            *idx += 1;
            continue;
        }
        let min_indent = block_indent.unwrap_or(parent_indent + 1);
        if spaces < min_indent {
            if line.as_bytes()[spaces] == b'\t' {
                return Err(YamlErr::NeedsHost);
            }
            break;
        }
        let indent = *block_indent.get_or_insert(spaces);
        raw_lines.push(&line[indent..]);
        *idx += 1;
    }

    let mut trailing_blanks = 0usize;
    while raw_lines.last().is_some_and(|l| l.is_empty()) {
        raw_lines.pop();
        trailing_blanks += 1;
    }

    let mut out = String::new();
    if !header.folded {
        for (i, line) in raw_lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
    } else {
        let mut blanks = 0usize;
        let mut prev_indented = false;
        let mut started = false;
        for line in &raw_lines {
            if line.is_empty() {
                blanks += 1;
                continue;
            }
            let indented = line.starts_with(' ') || line.starts_with('\t');
            if !started {
                for _ in 0..blanks {
                    out.push('\n');
                }
                started = true;
            } else if blanks > 0 {
                let newlines = if indented || prev_indented {
                    blanks + 1
                } else {
                    blanks
                };
                for _ in 0..newlines {
                    out.push('\n');
                }
            } else if indented || prev_indented {
                out.push('\n');
            } else {
                out.push(' ');
            }
            out.push_str(line);
            blanks = 0;
            prev_indented = indented;
        }
    }

    if !out.is_empty() && header.chomp >= 0 {
        out.push('\n');
    }
    if header.chomp > 0 {
        for _ in 0..trailing_blanks {
            out.push('\n');
        }
    }
    Ok(YamlVal::Str(out))
}

fn scan_flow_balance(text: &str) -> Result<(usize, usize, bool), YamlErr> {
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut opened = false;
    let mut closed = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if closed {
            if !ch.is_whitespace() {
                return Ok((0, 0, true));
            }
            continue;
        }
        if let Some(q) = quote {
            if q == '"' && escaped {
                escaped = false;
                continue;
            }
            if q == '"' && ch == '\\' {
                escaped = true;
                continue;
            }
            if q == '\'' && ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                } else {
                    quote = None;
                }
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => {
                opened = true;
                depth_bracket += 1;
            }
            ']' => {
                depth_bracket = depth_bracket.checked_sub(1).ok_or(YamlErr::Invalid)?;
                if opened && depth_bracket == 0 && depth_brace == 0 {
                    closed = true;
                }
            }
            '{' => {
                opened = true;
                depth_brace += 1;
            }
            '}' => {
                depth_brace = depth_brace.checked_sub(1).ok_or(YamlErr::Invalid)?;
                if opened && depth_bracket == 0 && depth_brace == 0 {
                    closed = true;
                }
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err(YamlErr::NeedsHost);
    }
    Ok((depth_bracket, depth_brace, false))
}

fn collect_flow_value(
    lines: &[&str],
    idx: &mut usize,
    first_trimmed: &str,
) -> Result<String, YamlErr> {
    let mut acc = first_trimmed.to_owned();
    let (mut b, mut c, trailing) = scan_flow_balance(&acc)?;
    if trailing {
        return Err(YamlErr::Invalid);
    }
    let mut cont_lines = 0usize;
    while b > 0 || c > 0 {
        if *idx >= lines.len() {
            return Err(YamlErr::Invalid);
        }
        cont_lines += 1;
        if cont_lines > MAX_FLOW_CONTINUATION_LINES {
            return Err(YamlErr::NeedsHost);
        }
        let line = lines[*idx];
        leading_spaces(line)?;
        let piece = strip_inline_comment(line.trim_start()).trim();
        *idx += 1;
        if piece.is_empty() {
            continue;
        }
        acc.push(' ');
        acc.push_str(piece);
        let next = scan_flow_balance(&acc)?;
        if next.2 {
            return Err(YamlErr::Invalid);
        }
        b = next.0;
        c = next.1;
    }
    Ok(acc)
}

fn parse_inline_value(raw: &str) -> Result<YamlVal, YamlErr> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(YamlVal::Null);
    }
    if text.starts_with('&') || text.starts_with('*') || text.starts_with('!') {
        return Err(YamlErr::NeedsHost);
    }
    if text.starts_with('[') {
        let inner = text
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or(YamlErr::Invalid)?;
        if inner.trim().is_empty() {
            return Ok(YamlVal::Seq(Vec::new()));
        }
        let parts = split_flow_items(inner)?;
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return Err(YamlErr::NeedsHost);
            }
            out.push(parse_inline_value(trimmed)?);
        }
        return Ok(YamlVal::Seq(out));
    }
    if text.starts_with('{') {
        let inner = text
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .ok_or(YamlErr::Invalid)?;
        if inner.trim().is_empty() {
            return Ok(YamlVal::Map(Vec::new()));
        }
        let parts = split_flow_items(inner)?;
        let mut out: Vec<(String, YamlVal)> = Vec::with_capacity(parts.len());
        for part in parts {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return Err(YamlErr::NeedsHost);
            }
            let (key, val_str) = split_key_value(trimmed)?;
            if key == "<<" {
                return Err(YamlErr::NeedsHost);
            }
            if out.iter().any(|(ek, _)| ek == &key) {
                return Err(YamlErr::Invalid);
            }
            out.push((key, parse_inline_value(val_str)?));
        }
        return Ok(YamlVal::Map(out));
    }
    if text.starts_with('"') || text.starts_with('\'') {
        let (s, rest) = parse_quoted_prefix(text)?;
        if !rest.trim().is_empty() {
            return Err(YamlErr::NeedsHost);
        }
        return Ok(YamlVal::Str(s));
    }
    parse_plain_scalar(text)
}

fn split_flow_items(inner: &str) -> Result<Vec<&str>, YamlErr> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth_bracket = 0usize;
    let mut depth_brace = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in inner.char_indices() {
        if let Some(q) = quote {
            if q == '"' && escaped {
                escaped = false;
                continue;
            }
            if q == '"' && ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => depth_bracket += 1,
            ']' => {
                depth_bracket = depth_bracket.checked_sub(1).ok_or(YamlErr::Invalid)?;
            }
            '{' => depth_brace += 1,
            '}' => {
                depth_brace = depth_brace.checked_sub(1).ok_or(YamlErr::Invalid)?;
            }
            ',' if depth_bracket == 0 && depth_brace == 0 => {
                parts.push(&inner[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err(YamlErr::NeedsHost);
    }
    if depth_bracket != 0 || depth_brace != 0 {
        return Err(YamlErr::Invalid);
    }
    let tail = &inner[start..];
    if !tail.trim().is_empty() {
        parts.push(tail);
    }
    Ok(parts)
}

fn parse_plain_scalar(text: &str) -> Result<YamlVal, YamlErr> {
    if has_forbidden_plain_start(text) || has_unquoted_mapping_colon(text) {
        return Err(YamlErr::NeedsHost);
    }
    match text {
        "null" | "Null" | "NULL" | "~" => Ok(YamlVal::Null),
        "true" | "True" | "TRUE" => Ok(YamlVal::Bool(true)),
        "false" | "False" | "FALSE" => Ok(YamlVal::Bool(false)),
        _ => {
            if is_yaml_number(text) {
                Ok(YamlVal::Number)
            } else {
                Ok(YamlVal::Str(text.to_owned()))
            }
        }
    }
}

fn has_unquoted_mapping_colon(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next = bytes.get(i + 1).copied();
            if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                return true;
            }
        }
    }
    false
}

fn is_yaml_number(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    if let Some(hex) = text.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(oct) = text.strip_prefix("0o") {
        return !oct.is_empty() && oct.bytes().all(|b| (b'0'..=b'7').contains(&b));
    }
    let body = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if matches!(body, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let mut has_digit = false;
    let mut seen_dot = false;
    let mut seen_exp = false;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            has_digit = true;
            i += 1;
        } else if b == b'.' && !seen_dot && !seen_exp {
            seen_dot = true;
            i += 1;
        } else if (b == b'e' || b == b'E') && has_digit && !seen_exp {
            seen_exp = true;
            i += 1;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            if i >= bytes.len() || !bytes[i].is_ascii_digit() {
                return false;
            }
        } else {
            return false;
        }
    }
    has_digit
}

fn parse_quoted_prefix(text: &str) -> Result<(String, &str), YamlErr> {
    let mut chars = text.char_indices();
    let Some((_, quote)) = chars.next() else {
        return Err(YamlErr::NeedsHost);
    };
    let mut out = String::new();
    if quote == '\'' {
        while let Some((idx, ch)) = chars.next() {
            if ch == '\'' {
                if let Some((_, '\'')) = chars.clone().next() {
                    chars.next();
                    out.push('\'');
                } else {
                    return Ok((out, &text[idx + 1..]));
                }
            } else {
                out.push(ch);
            }
        }
        return Err(YamlErr::NeedsHost);
    }
    if quote == '"' {
        while let Some((idx, ch)) = chars.next() {
            if ch == '"' {
                return Ok((out, &text[idx + 1..]));
            }
            if ch == '\\' {
                let Some((_, esc)) = chars.next() else {
                    return Err(YamlErr::NeedsHost);
                };
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    '0' => out.push('\0'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    ' ' => out.push(' '),
                    'x' => out.push(parse_hex_escape(&mut chars, 2)?),
                    'u' => out.push(parse_hex_escape(&mut chars, 4)?),
                    'U' => out.push(parse_hex_escape(&mut chars, 8)?),
                    _ => return Err(YamlErr::NeedsHost),
                }
            } else {
                out.push(ch);
            }
        }
        return Err(YamlErr::NeedsHost);
    }
    Err(YamlErr::NeedsHost)
}

fn parse_hex_escape(chars: &mut std::str::CharIndices<'_>, digits: usize) -> Result<char, YamlErr> {
    let mut code = 0u32;
    for _ in 0..digits {
        let Some((_, ch)) = chars.next() else {
            return Err(YamlErr::NeedsHost);
        };
        let val = ch.to_digit(16).ok_or(YamlErr::NeedsHost)?;
        code = (code << 4) | val;
    }
    char::from_u32(code).ok_or(YamlErr::NeedsHost)
}

fn strip_inline_comment(value: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev_ws = true;
    for (idx, ch) in value.char_indices() {
        if let Some(q) = quote {
            if q == '"' && escaped {
                escaped = false;
                continue;
            }
            if q == '"' && ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            prev_ws = false;
            continue;
        }
        if ch == '#' && prev_ws {
            return &value[..idx];
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            prev_ws = false;
            continue;
        }
        prev_ws = ch == ' ' || ch == '\t';
    }
    value
}
