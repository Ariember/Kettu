//! Read-only loader and frontmatter parser for `<profile>/marketplace/commands/*.md`.
//!
//! Mirrors `src/agent-host/commands/service.ts`, `src/agent-host/commands/format.ts`,
//! and `parseKettuCommands` in `native/desktop/preview/live-commands.ts`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use super::wire::{
    MAX_COMMANDS, MAX_DESC_CHARS, MAX_HINT_CHARS, UserCommand, has_forbidden_control,
    is_regular_single_link_file, is_symlink_or_reparse, normalize_single_line, parse_command_name,
    probe_rel_entry, utf16_len,
};

const COMMAND_FILE_BYTES: u64 = 256 * 1024;
const MAX_ARGUMENTS: usize = 10;
const MAX_NEEDS: usize = 20;
const MAX_DESC_RAW_CHARS: usize = 500;
const MAX_FLOW_CONTINUATION_LINES: usize = 64;
const MAX_ALIAS_EXPANSIONS: usize = 256;

/// Loads sorted valid user slash commands from `<profile>/marketplace/commands/*.md`.
pub(crate) fn load_user_commands(profile: &Path) -> Result<Vec<UserCommand>, &'static str> {
    let Some((dir, meta)) = probe_rel_entry(profile, &["marketplace", "commands"])? else {
        return Ok(Vec::new());
    };
    if !meta.is_dir() {
        return Err("request_failed");
    }

    let read_dir = fs::read_dir(&dir).map_err(|_| "request_failed")?;
    let mut file_names = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|_| "request_failed")?;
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
            Err(_) => return Err("request_failed"),
        };
        if is_symlink_or_reparse(&file_meta) {
            return Err("operation_restricted");
        }
        if !file_meta.is_file() {
            continue;
        }
        if !is_regular_single_link_file(&file_meta) {
            return Err("operation_restricted");
        }
        if file_meta.len() > COMMAND_FILE_BYTES {
            continue;
        }

        let Ok(file) = File::open(&file_path) else {
            continue;
        };
        let mut buf = Vec::with_capacity(file_meta.len() as usize);
        let mut limited = file.take(COMMAND_FILE_BYTES.saturating_add(1));
        if limited.read_to_end(&mut buf).is_err() {
            continue;
        }
        if buf.len() as u64 > COMMAND_FILE_BYTES {
            continue;
        }
        let Ok(text) = String::from_utf8(buf) else {
            continue;
        };

        let Some(parsed) = parse_command_file(&text) else {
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

#[derive(Clone, Debug)]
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
}

#[derive(Default)]
struct YamlState {
    anchors: HashMap<String, YamlVal>,
    alias_expansions: usize,
}

impl YamlState {
    fn resolve_alias(&mut self, name: &str) -> Result<YamlVal, YamlErr> {
        if self.alias_expansions >= MAX_ALIAS_EXPANSIONS {
            return Err(YamlErr::Invalid);
        }
        self.alias_expansions += 1;
        self.anchors.get(name).cloned().ok_or(YamlErr::Invalid)
    }
}

#[derive(Clone, Copy, Debug)]
enum YamlTag {
    Str,
    Null,
    Bool,
    Number,
    Seq,
    Map,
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

fn parse_command_file(text: &str) -> Option<ParsedCommandMeta> {
    let (front_yaml, body) = split_frontmatter(text);
    let fields = match front_yaml {
        None => Vec::new(),
        Some(yaml_text) => match parse_frontmatter_map(yaml_text) {
            Ok(Some(map)) => map,
            Ok(None) | Err(YamlErr::Invalid) => return None,
        },
    };

    if body.trim().is_empty() {
        return None;
    }

    let mut description = String::new();
    let mut input_hint: Option<String> = None;

    for (key, value) in fields {
        match key.as_str() {
            "description" => match value {
                YamlVal::Str(s) => description = one_line_chars(&s, MAX_DESC_RAW_CHARS),
                _ => return None,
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
                None => return None,
            },
            "skills" | "mcp" => {
                if !validate_needs_list(&value) {
                    return None;
                }
            }
            _ => {}
        }
    }

    Some(ParsedCommandMeta {
        description,
        input_hint,
    })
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
// YAML 1.2 Core Schema frontmatter parser matching `yaml` v2:
// supports block/flow mappings & sequences, block scalars, multiline plain &
// quoted scalars, directives (`%YAML`/`%TAG`), anchors (`&name`), aliases
// (`*name`), merge keys (`<<:`), standard Core tags (`!!str`, `!!null`,
// `!!bool`, `!!int`, `!!float`, `!!seq`, `!!map`), and compact nested
// sequences. Returns `YamlErr::Invalid` on invalid YAML so callers skip
// malformed command files like TS `CommandsService`.
// ---------------------------------------------------------------------------

fn parse_frontmatter_map(yaml: &str) -> Result<Option<Vec<(String, YamlVal)>>, YamlErr> {
    let lines: Vec<&str> = yaml.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut idx = 0usize;
    let mut state = YamlState::default();

    loop {
        skip_blank_and_comments(&lines, &mut idx);
        if idx >= lines.len() {
            return Ok(Some(Vec::new()));
        }
        let trimmed = lines[idx].trim_start();
        if trimmed.starts_with('%') {
            if trimmed.starts_with("%YAML ") || trimmed.starts_with("%TAG ") {
                idx += 1;
                continue;
            }
            return Err(YamlErr::Invalid);
        }
        if trimmed == "---" || trimmed.starts_with("--- ") {
            idx += 1;
            continue;
        }
        break;
    }

    skip_blank_and_comments(&lines, &mut idx);
    if idx >= lines.len() {
        return Ok(Some(Vec::new()));
    }

    let first = lines[idx].trim_start();
    if first == "?" || first.starts_with("? ") || first.starts_with("?\t") {
        return Err(YamlErr::Invalid);
    }

    // Root flow map `{ ... }` (single-line or multiline).
    if first.starts_with('{') {
        leading_spaces(lines[idx])?;
        let first_trimmed = strip_inline_comment(first).trim();
        idx += 1;
        let collected = collect_flow_value(&lines, &mut idx, first_trimmed)?;
        let val = parse_inline_value(&collected, &mut state)?;
        skip_blank_and_comments(&lines, &mut idx);
        if idx < lines.len() {
            return Err(YamlErr::Invalid);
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
            return match parse_inline_value(trimmed, &mut state)? {
                YamlVal::Null => Ok(Some(Vec::new())),
                YamlVal::Map(entries) => Ok(Some(entries)),
                _ => Ok(None),
            };
        }
        return Err(YamlErr::Invalid);
    }

    let map = parse_block_map(&lines, &mut idx, base_indent, &mut state)?;
    skip_blank_and_comments(&lines, &mut idx);
    if idx < lines.len() {
        return Err(YamlErr::Invalid);
    }
    Ok(Some(map))
}

fn parse_node_props(mut text: &str) -> Result<(Option<String>, Option<YamlTag>, &str), YamlErr> {
    let mut anchor: Option<String> = None;
    let mut tag: Option<YamlTag> = None;
    loop {
        text = text.trim_start_matches([' ', '\t']);
        if let Some(rest) = text.strip_prefix('&') {
            if anchor.is_some() {
                return Err(YamlErr::Invalid);
            }
            let end = rest
                .find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '[' | ']' | '{' | '}'))
                .unwrap_or(rest.len());
            if end == 0 {
                return Err(YamlErr::Invalid);
            }
            anchor = Some(rest[..end].to_owned());
            text = &rest[end..];
            continue;
        }
        if text.starts_with('!') {
            if tag.is_some() {
                return Err(YamlErr::Invalid);
            }
            let end = text
                .find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '[' | ']' | '{' | '}'))
                .unwrap_or(text.len());
            let raw_tag = &text[..end];
            let parsed = match raw_tag {
                "!!str" | "tag:yaml.org,2002:str" => YamlTag::Str,
                "!!null" | "tag:yaml.org,2002:null" => YamlTag::Null,
                "!!bool" | "tag:yaml.org,2002:bool" => YamlTag::Bool,
                "!!int" | "!!float" | "tag:yaml.org,2002:int" | "tag:yaml.org,2002:float" => {
                    YamlTag::Number
                }
                "!!seq" | "tag:yaml.org,2002:seq" => YamlTag::Seq,
                "!!map" | "tag:yaml.org,2002:map" => YamlTag::Map,
                _ => return Err(YamlErr::Invalid),
            };
            tag = Some(parsed);
            text = &text[end..];
            continue;
        }
        break;
    }
    Ok((anchor, tag, text.trim_start_matches([' ', '\t'])))
}

fn apply_yaml_tag(tag: Option<YamlTag>, raw_hint: &str, val: YamlVal) -> Result<YamlVal, YamlErr> {
    let Some(tag) = tag else {
        return Ok(val);
    };
    match tag {
        YamlTag::Str => match val {
            YamlVal::Str(s) => Ok(YamlVal::Str(s)),
            YamlVal::Null => Ok(YamlVal::Str(raw_hint.to_owned())),
            YamlVal::Bool(b) => Ok(YamlVal::Str(if b { "true" } else { "false" }.to_owned())),
            YamlVal::Number => Ok(YamlVal::Str(raw_hint.to_owned())),
            _ => Err(YamlErr::Invalid),
        },
        YamlTag::Null => Ok(YamlVal::Null),
        YamlTag::Bool => match val {
            YamlVal::Bool(b) => Ok(YamlVal::Bool(b)),
            YamlVal::Str(ref s) if matches!(s.as_str(), "true" | "True" | "TRUE") => {
                Ok(YamlVal::Bool(true))
            }
            YamlVal::Str(ref s) if matches!(s.as_str(), "false" | "False" | "FALSE") => {
                Ok(YamlVal::Bool(false))
            }
            _ => Err(YamlErr::Invalid),
        },
        YamlTag::Number => match val {
            YamlVal::Number => Ok(YamlVal::Number),
            YamlVal::Str(ref s) if is_yaml_number(s) => Ok(YamlVal::Number),
            _ => Err(YamlErr::Invalid),
        },
        YamlTag::Seq => match val {
            YamlVal::Seq(s) => Ok(YamlVal::Seq(s)),
            _ => Err(YamlErr::Invalid),
        },
        YamlTag::Map => match val {
            YamlVal::Map(m) => Ok(YamlVal::Map(m)),
            _ => Err(YamlErr::Invalid),
        },
    }
}

fn merge_map_entries(
    entries: &mut Vec<(String, YamlVal)>,
    merge_val: YamlVal,
) -> Result<(), YamlErr> {
    match merge_val {
        YamlVal::Map(src) => {
            for (k, v) in src {
                if !entries.iter().any(|(ek, _)| ek == &k) {
                    entries.push((k, v));
                }
            }
            Ok(())
        }
        YamlVal::Seq(items) => {
            for item in items {
                let YamlVal::Map(src) = item else {
                    return Err(YamlErr::Invalid);
                };
                for (k, v) in src {
                    if !entries.iter().any(|(ek, _)| ek == &k) {
                        entries.push((k, v));
                    }
                }
            }
            Ok(())
        }
        _ => Err(YamlErr::Invalid),
    }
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
            return Err(YamlErr::Invalid);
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
    state: &mut YamlState,
) -> Result<Vec<(String, YamlVal)>, YamlErr> {
    let mut entries: Vec<(String, YamlVal)> = Vec::new();
    let mut explicit_keys: HashSet<String> = HashSet::new();
    let mut pending_merges: Vec<YamlVal> = Vec::new();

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
            return Err(YamlErr::Invalid);
        }
        let content = &line[cur_indent..];
        if content.starts_with("- ") || content == "-" || content.starts_with("-\t") {
            break;
        }
        if content.starts_with("? ") || content == "?" || content.starts_with("?\t") {
            return Err(YamlErr::Invalid);
        }
        let (key, raw_val) = split_key_value(content)?;
        *idx += 1;
        let value = parse_value_after_colon(lines, idx, indent, raw_val, state)?;
        if key == "<<" {
            pending_merges.push(value);
            continue;
        }
        if !explicit_keys.insert(key.clone()) {
            return Err(YamlErr::Invalid);
        }
        entries.push((key, value));
    }

    for merge_val in pending_merges {
        merge_map_entries(&mut entries, merge_val)?;
    }
    Ok(entries)
}

fn split_key_value(content: &str) -> Result<(String, &str), YamlErr> {
    if content.starts_with('\'') || content.starts_with('"') {
        let (key, rest) = parse_quoted_prefix(content)?;
        let rest = rest.trim_start_matches(' ');
        let Some(after_colon) = rest.strip_prefix(':') else {
            return Err(YamlErr::Invalid);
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
                    return Err(YamlErr::Invalid);
                }
                let raw_val = content[i + 1..].trim_start_matches([' ', '\t']);
                return Ok((raw_key.to_owned(), raw_val));
            }
        }
    }
    Err(YamlErr::Invalid)
}

fn parse_value_after_colon(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    raw_val: &str,
    state: &mut YamlState,
) -> Result<YamlVal, YamlErr> {
    let stripped = strip_inline_comment(raw_val).trim();
    if let Some(alias_name) = stripped.strip_prefix('*') {
        let name = alias_name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(YamlErr::Invalid);
        }
        return state.resolve_alias(name);
    }

    let (anchor, tag, trimmed) = parse_node_props(stripped)?;
    let val = parse_value_after_colon_inner(lines, idx, parent_indent, trimmed, tag, state)?;
    if let Some(name) = anchor {
        state.anchors.insert(name, val.clone());
    }
    Ok(val)
}

fn parse_value_after_colon_inner(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    trimmed: &str,
    tag: Option<YamlTag>,
    state: &mut YamlState,
) -> Result<YamlVal, YamlErr> {
    if let Some(alias_name) = trimmed.strip_prefix('*') {
        let name = alias_name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(YamlErr::Invalid);
        }
        let resolved = state.resolve_alias(name)?;
        return apply_yaml_tag(tag, "", resolved);
    }

    if trimmed.starts_with('|') || trimmed.starts_with('>') {
        let header = parse_block_scalar_header(trimmed)?;
        let val = parse_block_scalar(lines, idx, parent_indent, header)?;
        return apply_yaml_tag(tag, "", val);
    }

    if trimmed.is_empty() {
        // Look ahead for a nested block sequence or nested block mapping.
        let mut probe = *idx;
        skip_blank_and_comments(lines, &mut probe);
        if probe >= lines.len() {
            return apply_yaml_tag(tag, "", YamlVal::Null);
        }
        let next_indent = leading_spaces(lines[probe])?;
        let next_content = &lines[probe][next_indent..];
        if next_content.starts_with("-\t") {
            return Err(YamlErr::Invalid);
        }
        let is_seq = next_content == "-" || next_content.starts_with("- ");
        if next_indent > parent_indent || (next_indent == parent_indent && is_seq) {
            *idx = probe;
            let val = if is_seq {
                YamlVal::Seq(parse_block_seq(lines, idx, next_indent, state)?)
            } else {
                YamlVal::Map(parse_block_map(lines, idx, next_indent, state)?)
            };
            return apply_yaml_tag(tag, "", val);
        }
        return apply_yaml_tag(tag, "", YamlVal::Null);
    }

    // Flow collection (single-line or multiline) or quoted scalar (single-line or multiline).
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        let collected = collect_flow_value(lines, idx, trimmed)?;
        let val = parse_inline_value(&collected, state)?;
        return apply_yaml_tag(tag, "", val);
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let (s, rest) = match parse_quoted_prefix(trimmed) {
            Ok(pair) => pair,
            Err(_) => {
                let collected = collect_multiline_quoted(lines, idx, parent_indent, trimmed)?;
                let (s, rest) = parse_quoted_prefix(&collected)?;
                let trailing = strip_inline_comment(rest).trim();
                if !trailing.is_empty() {
                    return Err(YamlErr::Invalid);
                }
                return apply_yaml_tag(tag, "", YamlVal::Str(s));
            }
        };
        let trailing = strip_inline_comment(rest).trim();
        if !trailing.is_empty() {
            return Err(YamlErr::Invalid);
        }
        return apply_yaml_tag(tag, "", YamlVal::Str(s));
    }

    if has_forbidden_plain_start(trimmed) || has_unquoted_mapping_colon(trimmed) {
        return Err(YamlErr::Invalid);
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
            return Err(YamlErr::Invalid);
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

    let val = if had_continuation {
        YamlVal::Str(combined.clone())
    } else {
        parse_plain_scalar(&combined)?
    };
    apply_yaml_tag(tag, &combined, val)
}

fn collect_multiline_quoted(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    first_trimmed: &str,
) -> Result<String, YamlErr> {
    let mut acc = first_trimmed.to_owned();
    let mut cont_lines = 0usize;
    while *idx < lines.len() {
        cont_lines += 1;
        if cont_lines > MAX_FLOW_CONTINUATION_LINES {
            return Err(YamlErr::Invalid);
        }
        let mut probe = *idx;
        let mut blanks = 0usize;
        while probe < lines.len() && lines[probe].trim().is_empty() {
            probe += 1;
            blanks += 1;
        }
        if probe >= lines.len() {
            return Err(YamlErr::Invalid);
        }
        let line = lines[probe];
        let next_indent = leading_spaces(line)?;
        if next_indent <= parent_indent {
            return Err(YamlErr::Invalid);
        }
        let piece = line[next_indent..].trim_end();
        *idx = probe + 1;
        if blanks > 0 {
            for _ in 0..blanks {
                acc.push('\n');
            }
        } else {
            acc.push(' ');
        }
        acc.push_str(piece);
        if parse_quoted_prefix(&acc).is_ok() {
            return Ok(acc);
        }
    }
    Err(YamlErr::Invalid)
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
    state: &mut YamlState,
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
            return Err(YamlErr::Invalid);
        }
        let content = &line[cur_indent..];
        if content.starts_with("-\t") {
            return Err(YamlErr::Invalid);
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
                        return Err(YamlErr::Invalid);
                    }
                    if next_content == "-" || next_content.starts_with("- ") {
                        items.push(YamlVal::Seq(parse_block_seq(
                            lines,
                            idx,
                            next_indent,
                            state,
                        )?));
                    } else {
                        items.push(YamlVal::Map(parse_block_map(
                            lines,
                            idx,
                            next_indent,
                            state,
                        )?));
                    }
                    continue;
                }
            }
            items.push(YamlVal::Null);
            continue;
        }

        if item_text.starts_with("-\t") {
            return Err(YamlErr::Invalid);
        }

        if item_text == "-" || item_text.starts_with("- ") {
            // Compact nested sequence (`- - item`): parse first nested item inline, then
            // continue reading any sibling items at `item_indent`.
            let inner = parse_compact_nested_seq(lines, idx, item_indent, item_text, state)?;
            items.push(YamlVal::Seq(inner));
            continue;
        }

        if looks_like_mapping_line(item_text) {
            let (first_key, first_raw) = split_key_value(item_text)?;
            let first_val = parse_value_after_colon(lines, idx, item_indent, first_raw, state)?;
            let mut map = Vec::new();
            let mut explicit_keys = HashSet::new();
            let mut pending_merges = Vec::new();
            if first_key == "<<" {
                pending_merges.push(first_val);
            } else {
                explicit_keys.insert(first_key.clone());
                map.push((first_key, first_val));
            }
            let rest = parse_block_map(lines, idx, item_indent, state)?;
            for (k, v) in rest {
                if !explicit_keys.insert(k.clone()) {
                    return Err(YamlErr::Invalid);
                }
                map.push((k, v));
            }
            for merge_val in pending_merges {
                merge_map_entries(&mut map, merge_val)?;
            }
            items.push(YamlVal::Map(map));
        } else {
            items.push(parse_value_after_colon(
                lines, idx, indent, item_text, state,
            )?);
        }
    }
    Ok(items)
}

fn parse_compact_nested_seq(
    lines: &[&str],
    idx: &mut usize,
    indent: usize,
    first_item_line: &str,
    state: &mut YamlState,
) -> Result<Vec<YamlVal>, YamlErr> {
    let mut inner = Vec::new();
    let after_dash = if first_item_line == "-" {
        ""
    } else if let Some(rest) = first_item_line.strip_prefix("- ") {
        rest
    } else {
        return Err(YamlErr::Invalid);
    };
    let extra = after_dash.bytes().take_while(|&b| b == b' ').count();
    let sub_indent = indent + 2 + extra;
    let sub_text = &after_dash[extra..];
    if sub_text.trim().is_empty() || sub_text.trim_start().starts_with('#') {
        inner.push(YamlVal::Null);
    } else if sub_text == "-" || sub_text.starts_with("- ") {
        inner.push(YamlVal::Seq(parse_compact_nested_seq(
            lines, idx, sub_indent, sub_text, state,
        )?));
    } else if looks_like_mapping_line(sub_text) {
        let (k, raw_v) = split_key_value(sub_text)?;
        let v = parse_value_after_colon(lines, idx, sub_indent, raw_v, state)?;
        let mut map = vec![(k, v)];
        for (rk, rv) in parse_block_map(lines, idx, sub_indent, state)? {
            if map.iter().any(|(ek, _)| ek == &rk) {
                return Err(YamlErr::Invalid);
            }
            map.push((rk, rv));
        }
        inner.push(YamlVal::Map(map));
    } else {
        inner.push(parse_value_after_colon(
            lines, idx, indent, sub_text, state,
        )?);
    }
    inner.extend(parse_block_seq(lines, idx, indent, state)?);
    Ok(inner)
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
                return Err(YamlErr::Invalid);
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
        return Err(YamlErr::Invalid);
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
            return Err(YamlErr::Invalid);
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

fn parse_inline_value(raw: &str, state: &mut YamlState) -> Result<YamlVal, YamlErr> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(YamlVal::Null);
    }
    if let Some(alias_name) = text.strip_prefix('*') {
        let name = alias_name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(YamlErr::Invalid);
        }
        return state.resolve_alias(name);
    }
    let (anchor, tag, text) = parse_node_props(text)?;
    let val = if text.is_empty() {
        YamlVal::Null
    } else if let Some(alias_name) = text.strip_prefix('*') {
        let name = alias_name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(YamlErr::Invalid);
        }
        state.resolve_alias(name)?
    } else if text.starts_with('[') {
        let inner = text
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or(YamlErr::Invalid)?;
        if inner.trim().is_empty() {
            YamlVal::Seq(Vec::new())
        } else {
            let parts = split_flow_items(inner)?;
            let mut out = Vec::with_capacity(parts.len());
            for part in parts {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    return Err(YamlErr::Invalid);
                }
                out.push(parse_inline_value(trimmed, state)?);
            }
            YamlVal::Seq(out)
        }
    } else if text.starts_with('{') {
        let inner = text
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .ok_or(YamlErr::Invalid)?;
        if inner.trim().is_empty() {
            YamlVal::Map(Vec::new())
        } else {
            let parts = split_flow_items(inner)?;
            let mut out: Vec<(String, YamlVal)> = Vec::with_capacity(parts.len());
            let mut explicit_keys = HashSet::new();
            let mut pending_merges = Vec::new();
            for part in parts {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    return Err(YamlErr::Invalid);
                }
                let (key, val_str) = split_key_value(trimmed)?;
                let val = parse_inline_value(val_str, state)?;
                if key == "<<" {
                    pending_merges.push(val);
                    continue;
                }
                if !explicit_keys.insert(key.clone()) {
                    return Err(YamlErr::Invalid);
                }
                out.push((key, val));
            }
            for merge_val in pending_merges {
                merge_map_entries(&mut out, merge_val)?;
            }
            YamlVal::Map(out)
        }
    } else if text.starts_with('"') || text.starts_with('\'') {
        let (s, rest) = parse_quoted_prefix(text)?;
        if !rest.trim().is_empty() {
            return Err(YamlErr::Invalid);
        }
        YamlVal::Str(s)
    } else {
        parse_plain_scalar(text)?
    };
    let tagged = apply_yaml_tag(tag, text, val)?;
    if let Some(name) = anchor {
        state.anchors.insert(name, tagged.clone());
    }
    Ok(tagged)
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
        return Err(YamlErr::Invalid);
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
        return Err(YamlErr::Invalid);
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
        return Err(YamlErr::Invalid);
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
        return Err(YamlErr::Invalid);
    }
    if quote == '"' {
        while let Some((idx, ch)) = chars.next() {
            if ch == '"' {
                return Ok((out, &text[idx + 1..]));
            }
            if ch == '\\' {
                let Some((_, esc)) = chars.next() else {
                    return Err(YamlErr::Invalid);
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
                    _ => return Err(YamlErr::Invalid),
                }
            } else {
                out.push(ch);
            }
        }
        return Err(YamlErr::Invalid);
    }
    Err(YamlErr::Invalid)
}

fn parse_hex_escape(chars: &mut std::str::CharIndices<'_>, digits: usize) -> Result<char, YamlErr> {
    let mut code = 0u32;
    for _ in 0..digits {
        let Some((_, ch)) = chars.next() else {
            return Err(YamlErr::Invalid);
        };
        let val = ch.to_digit(16).ok_or(YamlErr::Invalid)?;
        code = (code << 4) | val;
    }
    char::from_u32(code).ok_or(YamlErr::Invalid)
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
