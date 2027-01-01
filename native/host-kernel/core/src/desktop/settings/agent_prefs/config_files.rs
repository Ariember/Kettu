//! Bounded readers and surgical in-place writers for external harness
//! configuration files in JSON/JSONC, TOML, YAML, and DeepSeek Harness
//! `cordis.patch.yml` formats.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};

use super::super::is_regular_single_link_file;
use super::super::persist::{REQUEST_FAILED, write_file_atomic};

const MAX_CONFIG_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoredScale {
    Raw,
    Fraction,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum HeldValue {
    Number(f64),
    Other(String),
}

pub(super) fn config_write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(super) fn read_config_text(path: &Path) -> Result<String, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

pub(super) fn format_fraction_percent(percent: i64) -> String {
    if percent == 100 {
        return "1".to_owned();
    }
    if percent % 10 == 0 {
        format!("0.{}", percent / 10)
    } else {
        format!("0.{percent:02}")
    }
}

fn held_from_f64(numeric: f64, scale: StoredScale) -> Option<HeldValue> {
    if !numeric.is_finite() {
        return None;
    }
    let value = match scale {
        StoredScale::Raw => numeric,
        StoredScale::Fraction => (numeric * 1000.0).round() / 10.0,
    };
    Some(HeldValue::Number(value))
}

fn held_from_json(raw: &Value, scale: StoredScale) -> Option<HeldValue> {
    if let Some(n) = raw.as_f64() {
        return held_from_f64(n, scale);
    }
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(HeldValue::Other(trimmed.to_owned()));
        }
    }
    None
}

fn stored_json_number(value: i64, scale: StoredScale) -> Result<Value, &'static str> {
    match scale {
        StoredScale::Raw => Ok(Value::from(value)),
        StoredScale::Fraction => {
            if value == 100 {
                Ok(Value::from(1))
            } else {
                let f = (value as f64) / 100.0;
                Number::from_f64(f).map(Value::Number).ok_or(REQUEST_FAILED)
            }
        }
    }
}

fn same_stored_json(current: Option<&Value>, next: Option<i64>, scale: StoredScale) -> bool {
    match (current, next) {
        (None, None) => true,
        (Some(cur), Some(val)) => match scale {
            StoredScale::Raw => cur
                .as_i64()
                .map(|n| n == val)
                .or_else(|| cur.as_f64().map(|f| f == val as f64))
                .unwrap_or(false),
            StoredScale::Fraction => cur
                .as_f64()
                .map(|f| (f - (val as f64) / 100.0).abs() < 1e-12)
                .unwrap_or(false),
        },
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// JSON / JSONC
// ---------------------------------------------------------------------------

/// Strips `//` line comments, `/* ... */` block comments, and trailing commas
/// outside JSON string literals so JSONC config files parse with `serde_json`.
pub(super) fn strip_jsonc(input: &str) -> Result<String, &'static str> {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(REQUEST_FAILED);
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Remove trailing commas immediately before `}` or `]`.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_string = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8(out).map_err(|_| REQUEST_FAILED)
}

pub(super) fn read_json_object(
    path: &Path,
    allow_jsonc: bool,
) -> Result<Map<String, Value>, &'static str> {
    let text = read_config_text(path)?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = if allow_jsonc {
        let stripped = strip_jsonc(&text)?;
        if stripped.trim().is_empty() {
            return Ok(Map::new());
        }
        serde_json::from_str(&stripped).map_err(|_| REQUEST_FAILED)?
    } else {
        serde_json::from_str(&text).map_err(|_| REQUEST_FAILED)?
    };
    parsed.as_object().cloned().ok_or(REQUEST_FAILED)
}

pub(super) fn write_json_object(path: &Path, obj: &Map<String, Value>) -> Result<(), &'static str> {
    let mut text =
        serde_json::to_string_pretty(&Value::Object(obj.clone())).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    write_file_atomic(path, text.as_bytes())
}

pub(super) fn json_value_at<'a>(root: &'a Map<String, Value>, key: &[&str]) -> Option<&'a Value> {
    let (&first, rest) = key.split_first()?;
    let mut current = root.get(first)?;
    for &seg in rest {
        current = current.as_object()?.get(seg)?;
    }
    Some(current)
}

fn check_json_parents(root: &Map<String, Value>, key: &[&str]) -> Result<(), &'static str> {
    if key.len() <= 1 {
        return Ok(());
    }
    let mut current = root;
    for &seg in &key[..key.len() - 1] {
        match current.get(seg) {
            None => return Ok(()),
            Some(Value::Object(next)) => current = next,
            Some(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(())
}

fn delete_json_key_pruning(map: &mut Map<String, Value>, key: &[&str]) -> bool {
    let Some((&first, rest)) = key.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return map.remove(first).is_some();
    }
    let Some(Value::Object(child)) = map.get_mut(first) else {
        return false;
    };
    let removed = delete_json_key_pruning(child, rest);
    if removed && child.is_empty() {
        map.remove(first);
    }
    removed
}

fn set_json_key(
    map: &mut Map<String, Value>,
    key: &[&str],
    value: Value,
) -> Result<(), &'static str> {
    let Some((&first, rest)) = key.split_first() else {
        return Err(REQUEST_FAILED);
    };
    if rest.is_empty() {
        map.insert(first.to_owned(), value);
        return Ok(());
    }
    let child = map
        .entry(first.to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(REQUEST_FAILED)?;
    set_json_key(child, rest, value)
}

// ---------------------------------------------------------------------------
// TOML
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum TomlVal {
    Bool,
    Int(i64),
    Float(f64),
    Str(String),
    Array,
    Table(Vec<(String, TomlVal)>),
    Other,
}

impl<'de> Deserialize<'de> for TomlVal {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ValVisitor;

        impl<'de> Visitor<'de> for ValVisitor {
            type Value = TomlVal;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a TOML value")
            }

            fn visit_bool<E>(self, _v: bool) -> Result<Self::Value, E> {
                Ok(TomlVal::Bool)
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(TomlVal::Int(v))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                match i64::try_from(v) {
                    Ok(n) => Ok(TomlVal::Int(n)),
                    Err(_) => Ok(TomlVal::Float(v as f64)),
                }
            }

            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
                Ok(TomlVal::Float(v))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TomlVal::Str(v.to_owned()))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(TomlVal::Str(v))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(TomlVal::Array)
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, TomlVal>()? {
                    entries.push((k, v));
                }
                if entries.len() == 1 && entries[0].0 == "$__toml_private_datetime" {
                    return Ok(TomlVal::Other);
                }
                Ok(TomlVal::Table(entries))
            }
        }

        deserializer.deserialize_any(ValVisitor)
    }
}

fn parse_toml_root(text: &str) -> Result<Vec<(String, TomlVal)>, &'static str> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match toml::from_str::<TomlVal>(text) {
        Ok(TomlVal::Table(entries)) => Ok(entries),
        _ => Err(REQUEST_FAILED),
    }
}

fn toml_value_at<'a>(entries: &'a [(String, TomlVal)], key: &[&str]) -> Option<&'a TomlVal> {
    let (&first, rest) = key.split_first()?;
    let (_, val) = entries.iter().find(|(k, _)| k == first)?;
    let mut cur = val;
    for &seg in rest {
        match cur {
            TomlVal::Table(sub) => {
                let (_, next) = sub.iter().find(|(k, _)| k == seg)?;
                cur = next;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn check_toml_parents(entries: &[(String, TomlVal)], key: &[&str]) -> Result<(), &'static str> {
    if key.len() <= 1 {
        return Ok(());
    }
    let mut cur = entries;
    for &seg in &key[..key.len() - 1] {
        match cur.iter().find(|(k, _)| k == seg) {
            None => return Ok(()),
            Some((_, TomlVal::Table(sub))) => cur = sub,
            Some(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(())
}

fn held_from_toml(val: &TomlVal, scale: StoredScale) -> Option<HeldValue> {
    match val {
        TomlVal::Int(n) => held_from_f64(*n as f64, scale),
        TomlVal::Float(f) => held_from_f64(*f, scale),
        TomlVal::Str(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| HeldValue::Other(trimmed.to_owned()))
        }
        _ => None,
    }
}

fn same_stored_toml(current: Option<&TomlVal>, next: Option<i64>, scale: StoredScale) -> bool {
    match (current, next) {
        (None, None) => true,
        (Some(cur), Some(val)) => match (cur, scale) {
            (TomlVal::Int(n), StoredScale::Raw) => *n == val,
            (TomlVal::Float(f), StoredScale::Raw) => *f == val as f64,
            (TomlVal::Int(n), StoredScale::Fraction) => {
                (*n as f64 - (val as f64) / 100.0).abs() < 1e-12
            }
            (TomlVal::Float(f), StoredScale::Fraction) => (*f - (val as f64) / 100.0).abs() < 1e-12,
            _ => false,
        },
        _ => false,
    }
}

fn parse_toml_key_path(raw: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut chars = raw.trim().chars().peekable();
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&ch) = chars.peek() else {
            break;
        };
        let segment = if ch == '"' || ch == '\'' {
            let quote = chars.next()?;
            let mut s = String::new();
            let mut esc = false;
            let mut closed = false;
            for c in chars.by_ref() {
                if quote == '"' && esc {
                    s.push(c);
                    esc = false;
                } else if quote == '"' && c == '\\' {
                    esc = true;
                } else if c == quote {
                    closed = true;
                    break;
                } else {
                    s.push(c);
                }
            }
            if !closed {
                return None;
            }
            s
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    s.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if s.is_empty() {
                return None;
            }
            s
        };
        parts.push(segment);
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            None => break,
            Some('.') => {
                chars.next();
            }
            Some(_) => return None,
        }
    }
    (!parts.is_empty()).then_some(parts)
}

fn strip_toml_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn update_multiline_state(line: &str, state: &mut Option<&'static str>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(delim) = *state {
            let d = delim.as_bytes();
            if delim == "\"\"\"" && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i..].starts_with(d) {
                *state = None;
                i += 3;
                continue;
            }
            i += 1;
        } else {
            if bytes[i] == b'#' {
                break;
            }
            if bytes[i..].starts_with(b"\"\"\"") {
                *state = Some("\"\"\"");
                i += 3;
                continue;
            }
            if bytes[i..].starts_with(b"'''") {
                *state = Some("'''");
                i += 3;
                continue;
            }
            if bytes[i] == b'"' {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            if bytes[i] == b'\'' {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
    }
}

fn split_toml_assignment(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return None;
        } else if b == b'=' {
            return Some((&line[..i], &line[i + 1..]));
        }
    }
    None
}

fn edit_toml_text(
    text: &str,
    key: &[&str],
    formatted_val: Option<&str>,
) -> Result<String, &'static str> {
    let table_path: Vec<String> = key[..key.len() - 1]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let leaf = key[key.len() - 1];
    let full_target: Vec<String> = key.iter().map(|s| (*s).to_owned()).collect();

    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(ToOwned::to_owned).collect()
    };

    let mut cur_table: Option<Vec<String>> = Some(Vec::new());
    let mut multiline: Option<&'static str> = None;
    let mut first_table_line: Option<usize> = None;
    let mut matching_key_line: Option<usize> = None;
    let mut matching_key_in_header = false;
    let mut matching_table_header: Option<usize> = None;
    let mut matching_table_end: Option<usize> = None;
    let mut matching_table_other_entries = 0usize;

    for (idx, line) in lines.iter().enumerate() {
        let was_multiline = multiline.is_some();
        update_multiline_state(line, &mut multiline);
        if was_multiline {
            continue;
        }

        let code = strip_toml_inline_comment(line).trim();
        if code.is_empty() {
            continue;
        }

        if code.starts_with("[[") && code.ends_with("]]") {
            if first_table_line.is_none() {
                first_table_line = Some(idx);
            }
            cur_table = None;
            continue;
        }
        if code.starts_with('[') && code.ends_with(']') {
            if first_table_line.is_none() {
                first_table_line = Some(idx);
            }
            let inner = &code[1..code.len() - 1];
            cur_table = parse_toml_key_path(inner);
            if !table_path.is_empty() && cur_table.as_deref() == Some(table_path.as_slice()) {
                matching_table_header = Some(idx);
                matching_table_end = Some(idx + 1);
                matching_table_other_entries = 0;
            }
            continue;
        }

        if let Some((lhs, _rhs)) = split_toml_assignment(line)
            && let Some(lhs_parts) = parse_toml_key_path(lhs)
            && let Some(ref active) = cur_table
        {
            let mut full = active.clone();
            full.extend(lhs_parts);
            if full == full_target {
                matching_key_line = Some(idx);
                matching_key_in_header = !table_path.is_empty()
                    && active == &table_path
                    && matching_table_header.is_some();
            } else if !table_path.is_empty() && active == &table_path {
                matching_table_other_entries += 1;
            }
            if !table_path.is_empty() && active == &table_path {
                matching_table_end = Some(idx + 1);
            }
        }
    }

    match formatted_val {
        Some(val) => {
            if let Some(idx) = matching_key_line {
                let (lhs, _) = split_toml_assignment(&lines[idx]).ok_or(REQUEST_FAILED)?;
                let trimmed_lhs = lhs.trim_end();
                lines[idx] = format!("{trimmed_lhs} = {val}");
            } else if table_path.is_empty() {
                let insert_at = first_table_line.unwrap_or(lines.len());
                lines.insert(insert_at, format!("{leaf} = {val}"));
            } else if let Some(end_idx) = matching_table_end {
                lines.insert(end_idx, format!("{leaf} = {val}"));
            } else {
                if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(format!("[{}]", table_path.join(".")));
                lines.push(format!("{leaf} = {val}"));
            }
        }
        None => {
            if let Some(idx) = matching_key_line {
                lines.remove(idx);
                if matching_key_in_header
                    && let Some(hdr) = matching_table_header
                    && matching_table_other_entries == 0
                {
                    let adjusted_hdr = if hdr > idx { hdr - 1 } else { hdr };
                    if adjusted_hdr < lines.len() {
                        lines.remove(adjusted_hdr);
                    }
                }
            }
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// YAML (depth 1 and 2 mappings + DSH cordis.patch.yml sequence)
// ---------------------------------------------------------------------------

fn strip_yaml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return &raw[..i];
        }
    }
    raw
}

fn leading_spaces(line: &str) -> Result<usize, &'static str> {
    let mut count = 0usize;
    for b in line.bytes() {
        if b == b' ' {
            count += 1;
        } else if b == b'\t' {
            return Err(REQUEST_FAILED);
        } else {
            break;
        }
    }
    Ok(count)
}

fn unquote_yaml_scalar(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"') {
        let Some(body) = inner.strip_suffix('"') else {
            return Err(REQUEST_FAILED);
        };
        let mut out = String::with_capacity(body.len());
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                let next = chars.next().ok_or(REQUEST_FAILED)?;
                out.push(match next {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '\\' => '\\',
                    '"' => '"',
                    other => other,
                });
            } else {
                out.push(c);
            }
        }
        return Ok(out);
    }
    if let Some(inner) = trimmed.strip_prefix('\'') {
        let Some(body) = inner.strip_suffix('\'') else {
            return Err(REQUEST_FAILED);
        };
        return Ok(body.replace("''", "'"));
    }
    Ok(trimmed.to_owned())
}

fn split_yaml_kv(line: &str) -> Result<Option<(String, String)>, &'static str> {
    let code = strip_yaml_comment(line).trim();
    if code.is_empty() {
        return Ok(None);
    }
    let bytes = code.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            let key = unquote_yaml_scalar(&code[..i])?;
            let val = code[i + 1..].trim().to_owned();
            return Ok(Some((key, val)));
        }
    }
    Ok(None)
}

fn held_from_yaml_scalar(raw: &str, scale: StoredScale) -> Result<Option<HeldValue>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || matches!(trimmed, "null" | "Null" | "NULL" | "~") {
        return Ok(None);
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let s = unquote_yaml_scalar(trimmed)?;
        let st = s.trim();
        return Ok((!st.is_empty()).then(|| HeldValue::Other(st.to_owned())));
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return Ok(held_from_f64(n as f64, scale));
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        return Ok(held_from_f64(f, scale));
    }
    if matches!(
        trimmed,
        "true" | "false" | "True" | "False" | "TRUE" | "FALSE"
    ) {
        return Ok(None);
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Ok(None);
    }
    Ok(Some(HeldValue::Other(trimmed.to_owned())))
}

fn parse_yaml_flow_map(raw: &str) -> Result<Vec<(String, String)>, &'static str> {
    let inner = raw
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or(REQUEST_FAILED)?
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = inner.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut esc = false;
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if matches!(b, b'{' | b'[') {
            depth += 1;
        } else if matches!(b, b'}' | b']') {
            depth = depth.saturating_sub(1);
        } else if b == b',' && depth == 0 {
            parts.push(&inner[start..i]);
            start = i + 1;
        }
    }
    parts.push(&inner[start..]);

    let mut out = Vec::new();
    for part in parts {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = split_yaml_kv(trimmed)? else {
            return Err(REQUEST_FAILED);
        };
        out.push((k, v));
    }
    Ok(out)
}

fn format_yaml_flow_map(entries: &[(String, String)]) -> String {
    let inner: Vec<String> = entries.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    format!("{{ {} }}", inner.join(", "))
}

fn validate_yaml_mapping_root(lines: &[String]) -> Result<(), &'static str> {
    for line in lines {
        let code = strip_yaml_comment(line);
        let trimmed = code.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = leading_spaces(line)?;
        if indent == 0 {
            if trimmed.starts_with('-')
                && (trimmed.len() == 1 || trimmed.as_bytes()[1].is_ascii_whitespace())
            {
                return Err(REQUEST_FAILED);
            }
            if split_yaml_kv(line)?.is_none() {
                return Err(REQUEST_FAILED);
            }
        }
    }
    Ok(())
}

fn read_yaml_key(
    text: &str,
    key: &[&str],
    scale: StoredScale,
) -> Result<Option<HeldValue>, &'static str> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    validate_yaml_mapping_root(&lines)?;

    if key.len() == 1 {
        for line in &lines {
            let code = strip_yaml_comment(line).trim();
            if code.is_empty() || code == "---" || code == "..." {
                continue;
            }
            if leading_spaces(line)? == 0
                && let Some((k, v)) = split_yaml_kv(line)?
                && k == key[0]
            {
                return held_from_yaml_scalar(&v, scale);
            }
        }
        return Ok(None);
    }

    if key.len() == 2 {
        let mut idx = 0usize;
        while idx < lines.len() {
            let code = strip_yaml_comment(&lines[idx]).trim();
            if code.is_empty() || code == "---" || code == "..." {
                idx += 1;
                continue;
            }
            if leading_spaces(&lines[idx])? == 0
                && let Some((k, v)) = split_yaml_kv(&lines[idx])?
                && k == key[0]
            {
                if v.starts_with('{') && v.ends_with('}') {
                    let entries = parse_yaml_flow_map(&v)?;
                    if let Some((_, val)) = entries.iter().find(|(ek, _)| ek == key[1]) {
                        return held_from_yaml_scalar(val, scale);
                    }
                    return Ok(None);
                }
                if !v.is_empty() {
                    return Ok(None);
                }
                idx += 1;
                let mut child_indent: Option<usize> = None;
                while idx < lines.len() {
                    let child_code = strip_yaml_comment(&lines[idx]).trim();
                    if child_code.is_empty() {
                        idx += 1;
                        continue;
                    }
                    let ind = leading_spaces(&lines[idx])?;
                    if ind == 0 {
                        break;
                    }
                    let expected = *child_indent.get_or_insert(ind);
                    if ind == expected
                        && let Some((ck, cv)) = split_yaml_kv(&lines[idx])?
                        && ck == key[1]
                    {
                        return held_from_yaml_scalar(&cv, scale);
                    }
                    idx += 1;
                }
                return Ok(None);
            }
            idx += 1;
        }
        return Ok(None);
    }

    Err(REQUEST_FAILED)
}

fn edit_yaml_key(
    text: &str,
    key: &[&str],
    next_val: Option<i64>,
    scale: StoredScale,
) -> Result<Option<String>, &'static str> {
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(ToOwned::to_owned).collect()
    };
    if !text.trim().is_empty() {
        validate_yaml_mapping_root(&lines)?;
    }

    let formatted = next_val.map(|v| match scale {
        StoredScale::Raw => v.to_string(),
        StoredScale::Fraction => format_fraction_percent(v),
    });

    if key.len() == 1 {
        let mut found: Option<usize> = None;
        for (idx, line) in lines.iter().enumerate() {
            let code = strip_yaml_comment(line).trim();
            if code.is_empty() || code == "---" || code == "..." {
                continue;
            }
            if leading_spaces(line)? == 0
                && let Some((k, v)) = split_yaml_kv(line)?
                && k == key[0]
            {
                found = Some(idx);
                let matches_number = |want: i64| matches!(held_from_yaml_scalar(&v, scale), Ok(Some(HeldValue::Number(n))) if (n - want as f64).abs() < 1e-6);
                if let Some(ref f) = formatted
                    && (v == *f || next_val.is_some_and(matches_number))
                {
                    return Ok(None);
                }
                break;
            }
        }
        match (found, formatted) {
            (None, None) => return Ok(None),
            (Some(idx), None) => {
                lines.remove(idx);
            }
            (Some(idx), Some(val)) => {
                lines[idx] = format!("{}: {val}", key[0]);
            }
            (None, Some(val)) => {
                lines.push(format!("{}: {val}", key[0]));
            }
        }
        let mut out = lines.join("\n");
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return Ok(Some(out));
    }

    if key.len() == 2 {
        let mut parent_idx: Option<usize> = None;
        let mut parent_inline_val = String::new();
        for (idx, line) in lines.iter().enumerate() {
            let code = strip_yaml_comment(line).trim();
            if code.is_empty() || code == "---" || code == "..." {
                continue;
            }
            if leading_spaces(line)? == 0
                && let Some((k, v)) = split_yaml_kv(line)?
                && k == key[0]
            {
                parent_idx = Some(idx);
                parent_inline_val = v;
                break;
            }
        }

        if let Some(p_idx) = parent_idx {
            if parent_inline_val.starts_with('{') && parent_inline_val.ends_with('}') {
                let mut entries = parse_yaml_flow_map(&parent_inline_val)?;
                let pos = entries.iter().position(|(k, _)| k == key[1]);
                match (pos, formatted) {
                    (None, None) => return Ok(None),
                    (Some(i), Some(ref val)) if entries[i].1 == *val => return Ok(None),
                    (Some(i), Some(val)) => {
                        entries[i].1 = val;
                        lines[p_idx] = format!("{}: {}", key[0], format_yaml_flow_map(&entries));
                    }
                    (None, Some(val)) => {
                        entries.push((key[1].to_owned(), val));
                        lines[p_idx] = format!("{}: {}", key[0], format_yaml_flow_map(&entries));
                    }
                    (Some(i), None) => {
                        entries.remove(i);
                        if entries.is_empty() {
                            lines.remove(p_idx);
                        } else {
                            lines[p_idx] =
                                format!("{}: {}", key[0], format_yaml_flow_map(&entries));
                        }
                    }
                }
            } else if !parent_inline_val.is_empty() {
                return Err(REQUEST_FAILED);
            } else {
                let mut block_end = p_idx + 1;
                let mut child_indent: Option<usize> = None;
                let mut child_idx: Option<usize> = None;
                let mut other_children = 0usize;
                let mut scan = p_idx + 1;
                while scan < lines.len() {
                    let code = strip_yaml_comment(&lines[scan]).trim();
                    if code.is_empty() {
                        scan += 1;
                        continue;
                    }
                    let ind = leading_spaces(&lines[scan])?;
                    if ind == 0 {
                        break;
                    }
                    block_end = scan + 1;
                    let expected = *child_indent.get_or_insert(ind);
                    if ind == expected
                        && let Some((ck, cv)) = split_yaml_kv(&lines[scan])?
                    {
                        if ck == key[1] {
                            child_idx = Some(scan);
                            if let Some(ref f) = formatted
                                && cv == *f
                            {
                                return Ok(None);
                            }
                        } else {
                            other_children += 1;
                        }
                    }
                    scan += 1;
                }
                let indent_str = " ".repeat(child_indent.unwrap_or(2));
                match (child_idx, formatted) {
                    (None, None) => return Ok(None),
                    (Some(ci), Some(val)) => {
                        lines[ci] = format!("{indent_str}{}: {val}", key[1]);
                    }
                    (None, Some(val)) => {
                        lines.insert(block_end, format!("{indent_str}{}: {val}", key[1]));
                    }
                    (Some(ci), None) => {
                        lines.remove(ci);
                        if other_children == 0 {
                            lines.remove(p_idx);
                        }
                    }
                }
            }
        } else {
            let Some(val) = formatted else {
                return Ok(None);
            };
            lines.push(format!("{}:", key[0]));
            lines.push(format!("  {}: {val}", key[1]));
        }

        let mut out = lines.join("\n");
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return Ok(Some(out));
    }

    Err(REQUEST_FAILED)
}

// ---------------------------------------------------------------------------
// Public unified config target operations
// ---------------------------------------------------------------------------

pub(super) fn read_file_key(
    path: &Path,
    format: ConfigFormat,
    key: &[&str],
    scale: StoredScale,
) -> Result<Option<HeldValue>, &'static str> {
    match format {
        ConfigFormat::Json => {
            let root = read_json_object(path, true)?;
            Ok(json_value_at(&root, key).and_then(|v| held_from_json(v, scale)))
        }
        ConfigFormat::Toml => {
            let text = read_config_text(path)?;
            let root = parse_toml_root(&text)?;
            Ok(toml_value_at(&root, key).and_then(|v| held_from_toml(v, scale)))
        }
        ConfigFormat::Yaml => {
            let text = read_config_text(path)?;
            read_yaml_key(&text, key, scale)
        }
    }
}

pub(super) fn write_file_key(
    path: &Path,
    format: ConfigFormat,
    key: &[&str],
    value: Option<i64>,
    scale: StoredScale,
) -> Result<(), &'static str> {
    let _guard = config_write_lock().lock().map_err(|_| REQUEST_FAILED)?;
    match format {
        ConfigFormat::Json => {
            let mut root = read_json_object(path, true)?;
            check_json_parents(&root, key)?;
            let current = json_value_at(&root, key);
            if same_stored_json(current, value, scale) {
                return Ok(());
            }
            match value {
                None => {
                    delete_json_key_pruning(&mut root, key);
                }
                Some(v) => {
                    let stored = stored_json_number(v, scale)?;
                    set_json_key(&mut root, key, stored)?;
                }
            }
            write_json_object(path, &root)
        }
        ConfigFormat::Toml => {
            let text = read_config_text(path)?;
            let root = parse_toml_root(&text)?;
            check_toml_parents(&root, key)?;
            let current = toml_value_at(&root, key);
            if same_stored_toml(current, value, scale) {
                return Ok(());
            }
            let formatted = value.map(|v| match scale {
                StoredScale::Raw => v.to_string(),
                StoredScale::Fraction => format_fraction_percent(v),
            });
            let next_text = edit_toml_text(&text, key, formatted.as_deref())?;
            let reparsed = parse_toml_root(&next_text)?;
            if !same_stored_toml(toml_value_at(&reparsed, key), value, scale) {
                return Err(REQUEST_FAILED);
            }
            write_file_atomic(path, next_text.as_bytes())
        }
        ConfigFormat::Yaml => {
            let text = read_config_text(path)?;
            if let Some(next_text) = edit_yaml_key(&text, key, value, scale)? {
                write_file_atomic(path, next_text.as_bytes())?;
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// DeepSeek Harness `cordis.patch.yml` (`id: compaction-basic`)
// ---------------------------------------------------------------------------

const DSH_ROW_ID: &str = "compaction-basic";

struct DshRowSpan {
    start: usize,
    end: usize,
    item_indent: usize,
    field_indent: usize,
    other_top_keys: usize,
    config_idx: Option<usize>,
    config_inline_val: String,
    config_block_end: usize,
    config_child_indent: Option<usize>,
    ratio_idx: Option<usize>,
    ratio_raw: Option<String>,
    config_other_keys: usize,
}

fn validate_dsh_sequence(lines: &[String]) -> Result<Vec<(usize, usize, usize)>, &'static str> {
    let mut items: Vec<(usize, usize, usize)> = Vec::new();
    let mut seq_indent: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate() {
        let code = strip_yaml_comment(line).trim();
        if code.is_empty() || code == "---" || code == "..." {
            continue;
        }
        let indent = leading_spaces(line)?;
        if let Some(expected) = seq_indent {
            if indent < expected {
                return Err(REQUEST_FAILED);
            }
            if indent == expected {
                if !code.starts_with('-')
                    || (code.len() > 1 && !code.as_bytes()[1].is_ascii_whitespace())
                {
                    return Err(REQUEST_FAILED);
                }
                if let Some(last) = items.last_mut() {
                    last.1 = idx;
                }
                items.push((idx, lines.len(), expected));
            }
        } else {
            if !code.starts_with('-')
                || (code.len() > 1 && !code.as_bytes()[1].is_ascii_whitespace())
            {
                return Err(REQUEST_FAILED);
            }
            seq_indent = Some(indent);
            items.push((idx, lines.len(), indent));
        }
    }
    Ok(items)
}

fn find_dsh_compaction_row(lines: &[String]) -> Result<Option<DshRowSpan>, &'static str> {
    let items = validate_dsh_sequence(lines)?;
    for (start, end, item_indent) in items {
        let mut is_target = false;
        let mut field_indent = item_indent + 2;
        let mut other_top_keys = 0usize;
        let mut config_idx: Option<usize> = None;
        let mut config_inline_val = String::new();

        // Parse first line `- ...`
        let first_after_dash = strip_yaml_comment(&lines[start])
            .get(item_indent + 1..)
            .unwrap_or("")
            .trim();
        if !first_after_dash.is_empty()
            && let Some((k, v)) = split_yaml_kv(first_after_dash)?
        {
            if k == "id" && unquote_yaml_scalar(&v)? == DSH_ROW_ID {
                is_target = true;
            } else if k == "config" {
                config_idx = Some(start);
                config_inline_val = v;
            } else if k != "id" {
                other_top_keys += 1;
            }
        }

        // Scan remaining lines in this item at top field indent.
        let mut detected_field_indent: Option<usize> = None;
        let mut scan = start + 1;
        while scan < end {
            let code = strip_yaml_comment(&lines[scan]).trim();
            if code.is_empty() {
                scan += 1;
                continue;
            }
            let ind = leading_spaces(&lines[scan])?;
            if ind <= item_indent {
                break;
            }
            let expected = *detected_field_indent.get_or_insert(ind);
            field_indent = expected;
            if ind == expected
                && let Some((k, v)) = split_yaml_kv(&lines[scan])?
            {
                if k == "id" && unquote_yaml_scalar(&v)? == DSH_ROW_ID {
                    is_target = true;
                } else if k == "config" {
                    config_idx = Some(scan);
                    config_inline_val = v;
                } else if k != "id" {
                    other_top_keys += 1;
                }
            }
            scan += 1;
        }

        if !is_target {
            continue;
        }

        let mut config_block_end = config_idx.map(|i| i + 1).unwrap_or(end);
        let mut config_child_indent: Option<usize> = None;
        let mut ratio_idx: Option<usize> = None;
        let mut ratio_raw: Option<String> = None;
        let mut config_other_keys = 0usize;

        if let Some(c_idx) = config_idx {
            if config_inline_val.starts_with('{') && config_inline_val.ends_with('}') {
                let entries = parse_yaml_flow_map(&config_inline_val)?;
                for (ck, cv) in entries {
                    if ck == "thresholdRatio" {
                        ratio_raw = Some(cv);
                    } else {
                        config_other_keys += 1;
                    }
                }
            } else if !config_inline_val.is_empty() {
                return Err(REQUEST_FAILED);
            } else {
                let mut c_scan = c_idx + 1;
                while c_scan < end {
                    let code = strip_yaml_comment(&lines[c_scan]).trim();
                    if code.is_empty() {
                        c_scan += 1;
                        continue;
                    }
                    let ind = leading_spaces(&lines[c_scan])?;
                    if ind <= field_indent {
                        break;
                    }
                    config_block_end = c_scan + 1;
                    let expected = *config_child_indent.get_or_insert(ind);
                    if ind == expected
                        && let Some((ck, cv)) = split_yaml_kv(&lines[c_scan])?
                    {
                        if ck == "thresholdRatio" {
                            ratio_idx = Some(c_scan);
                            ratio_raw = Some(cv);
                        } else {
                            config_other_keys += 1;
                        }
                    }
                    c_scan += 1;
                }
            }
        }

        return Ok(Some(DshRowSpan {
            start,
            end,
            item_indent,
            field_indent,
            other_top_keys,
            config_idx,
            config_inline_val,
            config_block_end,
            config_child_indent,
            ratio_idx,
            ratio_raw,
            config_other_keys,
        }));
    }
    Ok(None)
}

pub(super) fn read_dsh_threshold(path: &Path) -> Result<Option<HeldValue>, &'static str> {
    let text = read_config_text(path)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
    let Some(row) = find_dsh_compaction_row(&lines)? else {
        return Ok(None);
    };
    let Some(raw) = row.ratio_raw else {
        return Ok(None);
    };
    held_from_yaml_scalar(&raw, StoredScale::Fraction)
}

pub(super) fn write_dsh_threshold(path: &Path, value: Option<i64>) -> Result<(), &'static str> {
    let _guard = config_write_lock().lock().map_err(|_| REQUEST_FAILED)?;
    let text = read_config_text(path)?;
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(ToOwned::to_owned).collect()
    };

    let row_opt = if text.trim().is_empty() {
        None
    } else {
        find_dsh_compaction_row(&lines)?
    };

    match (row_opt, value) {
        (None, None) => return Ok(()),
        (None, Some(v)) => {
            let formatted = format_fraction_percent(v);
            lines.push(format!("- id: {DSH_ROW_ID}"));
            lines.push("  config:".to_owned());
            lines.push(format!("    thresholdRatio: {formatted}"));
        }
        (Some(row), None) => {
            if row.ratio_raw.is_none() {
                return Ok(());
            }
            if let Some(c_idx) = row.config_idx {
                if row.config_inline_val.starts_with('{') && row.config_inline_val.ends_with('}') {
                    let mut entries = parse_yaml_flow_map(&row.config_inline_val)?;
                    entries.retain(|(k, _)| k != "thresholdRatio");
                    if entries.is_empty() {
                        if row.other_top_keys == 0 {
                            lines.drain(row.start..row.end);
                        } else {
                            lines.remove(c_idx);
                        }
                    } else {
                        let indent = " ".repeat(row.field_indent);
                        lines[c_idx] =
                            format!("{indent}config: {}", format_yaml_flow_map(&entries));
                    }
                } else if let Some(r_idx) = row.ratio_idx {
                    lines.remove(r_idx);
                    if row.config_other_keys == 0 {
                        let adj_c = if c_idx > r_idx { c_idx - 1 } else { c_idx };
                        if row.other_top_keys == 0 {
                            lines.remove(adj_c);
                            let adj_end = row.end.saturating_sub(2);
                            lines.drain(row.start..adj_end);
                        } else if c_idx == row.start {
                            lines[adj_c] = format!("{}-", " ".repeat(row.item_indent));
                        } else {
                            lines.remove(adj_c);
                        }
                    }
                }
            }
        }
        (Some(row), Some(v)) => {
            let formatted = format_fraction_percent(v);
            if let Some(ref cur) = row.ratio_raw
                && let Ok(Some(HeldValue::Number(pct))) =
                    held_from_yaml_scalar(cur, StoredScale::Fraction)
                && (pct - v as f64).abs() < 1e-6
            {
                return Ok(());
            }
            if let Some(c_idx) = row.config_idx {
                if row.config_inline_val.starts_with('{') && row.config_inline_val.ends_with('}') {
                    let mut entries = parse_yaml_flow_map(&row.config_inline_val)?;
                    if let Some(entry) = entries.iter_mut().find(|(k, _)| k == "thresholdRatio") {
                        entry.1 = formatted;
                    } else {
                        entries.push(("thresholdRatio".to_owned(), formatted));
                    }
                    let indent = " ".repeat(row.field_indent);
                    lines[c_idx] = format!("{indent}config: {}", format_yaml_flow_map(&entries));
                } else if let Some(r_idx) = row.ratio_idx {
                    let child_indent =
                        " ".repeat(row.config_child_indent.unwrap_or(row.field_indent + 2));
                    lines[r_idx] = format!("{child_indent}thresholdRatio: {formatted}");
                } else {
                    let child_indent =
                        " ".repeat(row.config_child_indent.unwrap_or(row.field_indent + 2));
                    lines.insert(
                        row.config_block_end,
                        format!("{child_indent}thresholdRatio: {formatted}"),
                    );
                }
            } else {
                let f_indent = " ".repeat(row.field_indent);
                let c_indent = " ".repeat(row.field_indent + 2);
                let mut insert_at = row.end;
                while insert_at > row.start && lines[insert_at - 1].trim().is_empty() {
                    insert_at -= 1;
                }
                lines.insert(insert_at, format!("{f_indent}config:"));
                lines.insert(
                    insert_at + 1,
                    format!("{c_indent}thresholdRatio: {formatted}"),
                );
            }
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    write_file_atomic(path, out.as_bytes())
}
