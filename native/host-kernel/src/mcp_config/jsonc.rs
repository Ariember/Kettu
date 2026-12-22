//! Ordered, zero-dependency JSON and JSONC parser for MCP configuration files.
//!
//! Preserves JavaScript object key order (including in-place updates for duplicate keys) in O(n)
//! time via an index-assisted `JsonObject`, parses and skips nested containers iteratively with
//! O(1) OS call-stack depth, tracks exact 1-based line and UTF-16 column positions matching
//! `jsonLineColumn`, supports selective subtree skipping so multi-megabyte configs such as
//! `.claude.json` validate syntax across the full file without allocating unused sections, and
//! never quotes input contents in error diagnostics.

use std::collections::{HashMap, HashSet};

use crate::js_text::is_js_whitespace;

/// Maximum nested container depth before reporting a syntax error (matches `serde_json`'s default).
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JsoncError {
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseOptions {
    pub allow_comments: bool,
    pub allow_trailing_comma: bool,
    pub allow_empty: bool,
}

impl ParseOptions {
    pub const JSONC: Self = Self {
        allow_comments: true,
        allow_trailing_comma: true,
        allow_empty: true,
    };

    pub const STRICT_JSON: Self = Self {
        allow_comments: false,
        allow_trailing_comma: false,
        allow_empty: false,
    };
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum RootFilter<'a> {
    #[cfg(test)]
    All,
    TopLevel(&'a [&'a str]),
    Claude {
        projects: &'a HashSet<&'a str>,
    },
}

/// Insertion-ordered JSON object with O(1) amortized lookup and duplicate-key overwrite.
#[derive(Debug, Clone)]
pub(crate) struct JsonObject {
    entries: Vec<(String, JsonValue)>,
    index: HashMap<String, usize>,
}

impl PartialEq for JsonObject {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl JsonObject {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            index: HashMap::with_capacity(capacity),
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        let &slot = self.index.get(key)?;
        self.entries.get(slot).map(|(_, value)| value)
    }

    /// Inserts or updates `key` in O(1) amortized time, preserving first-seen JS insertion order
    /// while overwriting duplicate keys with the final value.
    pub fn insert(&mut self, key: String, value: JsonValue) {
        if let Some(&slot) = self.index.get(&key) {
            self.entries[slot].1 = value;
        } else {
            let slot = self.entries.len();
            self.index.insert(key.clone(), slot);
            self.entries.push((key, value));
        }
    }

    pub fn entries(&self) -> &[(String, JsonValue)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns object entries in JavaScript `Object.entries` order: canonical array indices first
    /// (numeric ascending), followed by all remaining string keys in insertion order.
    pub fn entries_js_order(&self) -> Vec<(&str, &JsonValue)> {
        obj_entries_js_order(&self.entries)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    /// Stores whether the number is non-zero under IEEE-754 `f64` for JS truthiness checks.
    Number(bool),
    String(String),
    Array(Vec<JsonValue>),
    Object(JsonObject),
}

impl JsonValue {
    pub fn as_object(&self) -> Option<&JsonObject> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Number(nonzero) => *nonzero,
            Self::String(text) => !text.is_empty(),
            Self::Array(_) | Self::Object(_) => true,
        }
    }
}

fn parse_js_array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() == 1 {
        return bytes[0]
            .is_ascii_digit()
            .then(|| u32::from(bytes[0] - b'0'));
    }
    if bytes[0] == b'0' || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let parsed = key.parse::<u32>().ok()?;
    (parsed < u32::MAX).then_some(parsed)
}

fn obj_entries_js_order<'a>(entries: &'a [(String, JsonValue)]) -> Vec<(&'a str, &'a JsonValue)> {
    let has_digit_key = entries
        .iter()
        .any(|(key, _)| key.as_bytes().first().is_some_and(u8::is_ascii_digit));
    if !has_digit_key {
        return entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect();
    }
    let mut indices: Vec<(u32, &'a str, &'a JsonValue)> = Vec::new();
    let mut others: Vec<(&'a str, &'a JsonValue)> = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        if let Some(index) = parse_js_array_index(key) {
            indices.push((index, key.as_str(), value));
        } else {
            others.push((key.as_str(), value));
        }
    }
    if indices.is_empty() {
        return others;
    }
    indices.sort_by_key(|(index, _, _)| *index);
    let mut ordered = Vec::with_capacity(entries.len());
    for (_, key, value) in indices {
        ordered.push((key, value));
    }
    ordered.extend(others);
    ordered
}

/// Parses `text` as JSON or JSONC. Returns `Ok(None)` when `options.allow_empty` is set and the
/// input contains only an optional UTF-8 BOM, whitespace, and comments.
pub(crate) fn parse_document(
    text: &str,
    options: ParseOptions,
    filter: RootFilter<'_>,
) -> Result<Option<JsonValue>, JsoncError> {
    let content = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut parser = Parser {
        src: content,
        bytes: content.as_bytes(),
        pos: 0,
        line: 1,
        column: 1,
        options,
    };
    parser.skip_ws_and_comments()?;
    if parser.is_eof() {
        if options.allow_empty {
            return Ok(None);
        }
        return Err(parser.err());
    }
    let value = parser.parse_root(filter)?;
    parser.skip_ws_and_comments()?;
    if !parser.is_eof() {
        return Err(parser.err());
    }
    Ok(Some(value))
}

enum ParseFrame {
    Object {
        obj: JsonObject,
        pending_key: String,
    },
    Array {
        items: Vec<JsonValue>,
    },
}

enum SkipFrame {
    Object,
    Array,
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    column: u32,
    options: ParseOptions,
}

impl<'a> Parser<'a> {
    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.pos
            .checked_add(offset)
            .and_then(|idx| self.bytes.get(idx))
            .copied()
    }

    fn err(&self) -> JsoncError {
        JsoncError {
            line: self.line,
            column: self.column,
        }
    }

    fn bump_ascii(&mut self) -> u8 {
        let byte = self.bytes[self.pos];
        self.pos += 1;
        if byte == b'\n' {
            self.line = self.line.saturating_add(1);
            self.column = 1;
        } else {
            self.column = self.column.saturating_add(1);
        }
        byte
    }

    fn bump_char(&mut self) -> Option<char> {
        let byte = self.peek_byte()?;
        if byte < 0x80 {
            return Some(self.bump_ascii() as char);
        }
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        self.column = self.column.saturating_add(ch.len_utf16() as u32);
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), JsoncError> {
        loop {
            while let Some(byte) = self.peek_byte() {
                if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
                    self.bump_ascii();
                } else if byte >= 0x80 {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
                    if is_js_whitespace(ch) {
                        self.bump_char();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if !self.options.allow_comments || self.peek_byte() != Some(b'/') {
                return Ok(());
            }
            match self.peek_byte_at(1) {
                Some(b'/') => {
                    self.bump_ascii();
                    self.bump_ascii();
                    while let Some(byte) = self.peek_byte() {
                        if byte == b'\n' || byte == b'\r' {
                            break;
                        }
                        if byte < 0x80 {
                            self.bump_ascii();
                        } else {
                            let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
                            if ch == '\u{2028}' || ch == '\u{2029}' {
                                break;
                            }
                            self.bump_char();
                        }
                    }
                }
                Some(b'*') => {
                    let start = self.err();
                    self.bump_ascii();
                    self.bump_ascii();
                    let mut closed = false;
                    while !self.is_eof() {
                        if self.peek_byte() == Some(b'*') && self.peek_byte_at(1) == Some(b'/') {
                            self.bump_ascii();
                            self.bump_ascii();
                            closed = true;
                            break;
                        }
                        self.bump_char();
                    }
                    if !closed {
                        return Err(start);
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn parse_root(&mut self, filter: RootFilter<'_>) -> Result<JsonValue, JsoncError> {
        if self.peek_byte() != Some(b'{') {
            return self.parse_value(0);
        }
        match filter {
            #[cfg(test)]
            RootFilter::All => self.parse_value(0),
            RootFilter::TopLevel(keep_keys) => self.parse_filtered_object(0, keep_keys),
            RootFilter::Claude { projects } => self.parse_claude_root(projects),
        }
    }

    fn parse_claude_root(
        &mut self,
        wanted_projects: &HashSet<&str>,
    ) -> Result<JsonValue, JsoncError> {
        self.bump_ascii(); // '{'
        let mut obj = JsonObject::new();
        self.skip_ws_and_comments()?;
        if self.peek_byte() == Some(b'}') {
            self.bump_ascii();
            return Ok(JsonValue::Object(obj));
        }
        loop {
            let key = self.parse_string_collect()?;
            self.skip_ws_and_comments()?;
            if self.peek_byte() != Some(b':') {
                return Err(self.err());
            }
            self.bump_ascii();
            self.skip_ws_and_comments()?;
            match key.as_str() {
                "mcpServers" => {
                    let value = self.parse_value(1)?;
                    obj.insert(key, value);
                }
                "projects" => {
                    let value = if self.peek_byte() == Some(b'{') {
                        self.parse_claude_projects(wanted_projects)?
                    } else {
                        self.skip_value(1)?;
                        JsonValue::Null
                    };
                    obj.insert(key, value);
                }
                _ => {
                    self.skip_value(1)?;
                }
            }
            if !self.consume_object_separator()? {
                break;
            }
        }
        Ok(JsonValue::Object(obj))
    }

    fn parse_claude_projects(
        &mut self,
        wanted_projects: &HashSet<&str>,
    ) -> Result<JsonValue, JsoncError> {
        self.bump_ascii(); // '{'
        let mut obj = JsonObject::new();
        self.skip_ws_and_comments()?;
        if self.peek_byte() == Some(b'}') {
            self.bump_ascii();
            return Ok(JsonValue::Object(obj));
        }
        loop {
            let key = self.parse_string_collect()?;
            self.skip_ws_and_comments()?;
            if self.peek_byte() != Some(b':') {
                return Err(self.err());
            }
            self.bump_ascii();
            self.skip_ws_and_comments()?;
            if wanted_projects.contains(key.as_str()) {
                let value = if self.peek_byte() == Some(b'{') {
                    self.parse_filtered_object(2, &["mcpServers", "disabledMcpServers"])?
                } else {
                    self.skip_value(2)?;
                    JsonValue::Null
                };
                obj.insert(key, value);
            } else {
                self.skip_value(2)?;
            }
            if !self.consume_object_separator()? {
                break;
            }
        }
        Ok(JsonValue::Object(obj))
    }

    fn parse_filtered_object(
        &mut self,
        depth: usize,
        keep_keys: &[&str],
    ) -> Result<JsonValue, JsoncError> {
        if depth > MAX_DEPTH {
            return Err(self.err());
        }
        self.bump_ascii(); // '{'
        let mut obj = JsonObject::new();
        self.skip_ws_and_comments()?;
        if self.peek_byte() == Some(b'}') {
            self.bump_ascii();
            return Ok(JsonValue::Object(obj));
        }
        loop {
            let key = self.parse_string_collect()?;
            self.skip_ws_and_comments()?;
            if self.peek_byte() != Some(b':') {
                return Err(self.err());
            }
            self.bump_ascii();
            self.skip_ws_and_comments()?;
            if keep_keys.contains(&key.as_str()) {
                let value = self.parse_value(depth + 1)?;
                obj.insert(key, value);
            } else {
                self.skip_value(depth + 1)?;
            }
            if !self.consume_object_separator()? {
                break;
            }
        }
        Ok(JsonValue::Object(obj))
    }

    fn consume_object_separator(&mut self) -> Result<bool, JsoncError> {
        self.skip_ws_and_comments()?;
        match self.peek_byte() {
            Some(b',') => {
                self.bump_ascii();
                self.skip_ws_and_comments()?;
                if self.options.allow_trailing_comma && self.peek_byte() == Some(b'}') {
                    self.bump_ascii();
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
            Some(b'}') => {
                self.bump_ascii();
                Ok(false)
            }
            _ => Err(self.err()),
        }
    }

    fn consume_array_separator(&mut self) -> Result<bool, JsoncError> {
        self.skip_ws_and_comments()?;
        match self.peek_byte() {
            Some(b',') => {
                self.bump_ascii();
                self.skip_ws_and_comments()?;
                if self.options.allow_trailing_comma && self.peek_byte() == Some(b']') {
                    self.bump_ascii();
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
            Some(b']') => {
                self.bump_ascii();
                Ok(false)
            }
            _ => Err(self.err()),
        }
    }

    fn parse_object_key_and_colon(&mut self) -> Result<String, JsoncError> {
        let key = self.parse_string_collect()?;
        self.skip_ws_and_comments()?;
        if self.peek_byte() != Some(b':') {
            return Err(self.err());
        }
        self.bump_ascii();
        self.skip_ws_and_comments()?;
        Ok(key)
    }

    fn skip_object_key_and_colon(&mut self) -> Result<(), JsoncError> {
        self.skip_string()?;
        self.skip_ws_and_comments()?;
        if self.peek_byte() != Some(b':') {
            return Err(self.err());
        }
        self.bump_ascii();
        self.skip_ws_and_comments()?;
        Ok(())
    }

    /// Parses any JSON/JSONC value iteratively using an explicit heap stack so OS stack usage
    /// remains O(1) regardless of container nesting depth.
    fn parse_value(&mut self, start_depth: usize) -> Result<JsonValue, JsoncError> {
        let mut stack: Vec<ParseFrame> = Vec::new();
        'parse: loop {
            let depth = start_depth + stack.len();
            if depth > MAX_DEPTH {
                return Err(self.err());
            }
            let mut value = match self.peek_byte() {
                Some(b'{') => {
                    if depth >= MAX_DEPTH {
                        return Err(self.err());
                    }
                    self.bump_ascii();
                    self.skip_ws_and_comments()?;
                    if self.peek_byte() == Some(b'}') {
                        self.bump_ascii();
                        JsonValue::Object(JsonObject::new())
                    } else {
                        let key = self.parse_object_key_and_colon()?;
                        stack.push(ParseFrame::Object {
                            obj: JsonObject::new(),
                            pending_key: key,
                        });
                        continue 'parse;
                    }
                }
                Some(b'[') => {
                    if depth >= MAX_DEPTH {
                        return Err(self.err());
                    }
                    self.bump_ascii();
                    self.skip_ws_and_comments()?;
                    if self.peek_byte() == Some(b']') {
                        self.bump_ascii();
                        JsonValue::Array(Vec::new())
                    } else {
                        stack.push(ParseFrame::Array { items: Vec::new() });
                        continue 'parse;
                    }
                }
                Some(b'"') => JsonValue::String(self.parse_string_collect()?),
                Some(b't') => {
                    self.consume_literal(b"true")?;
                    JsonValue::Bool(true)
                }
                Some(b'f') => {
                    self.consume_literal(b"false")?;
                    JsonValue::Bool(false)
                }
                Some(b'n') => {
                    self.consume_literal(b"null")?;
                    JsonValue::Null
                }
                Some(b'-' | b'0'..=b'9') => JsonValue::Number(self.parse_number(true)?),
                _ => return Err(self.err()),
            };

            while let Some(frame) = stack.pop() {
                match frame {
                    ParseFrame::Object {
                        mut obj,
                        pending_key,
                    } => {
                        obj.insert(pending_key, value);
                        if self.consume_object_separator()? {
                            let key = self.parse_object_key_and_colon()?;
                            stack.push(ParseFrame::Object {
                                obj,
                                pending_key: key,
                            });
                            continue 'parse;
                        }
                        value = JsonValue::Object(obj);
                    }
                    ParseFrame::Array { mut items } => {
                        items.push(value);
                        if self.consume_array_separator()? {
                            stack.push(ParseFrame::Array { items });
                            continue 'parse;
                        }
                        value = JsonValue::Array(items);
                    }
                }
            }
            return Ok(value);
        }
    }

    /// Validates and skips any JSON/JSONC value iteratively without allocating parsed nodes.
    fn skip_value(&mut self, start_depth: usize) -> Result<(), JsoncError> {
        let mut stack: Vec<SkipFrame> = Vec::new();
        'skip: loop {
            let depth = start_depth + stack.len();
            if depth > MAX_DEPTH {
                return Err(self.err());
            }
            match self.peek_byte() {
                Some(b'{') => {
                    if depth >= MAX_DEPTH {
                        return Err(self.err());
                    }
                    self.bump_ascii();
                    self.skip_ws_and_comments()?;
                    if self.peek_byte() == Some(b'}') {
                        self.bump_ascii();
                    } else {
                        self.skip_object_key_and_colon()?;
                        stack.push(SkipFrame::Object);
                        continue 'skip;
                    }
                }
                Some(b'[') => {
                    if depth >= MAX_DEPTH {
                        return Err(self.err());
                    }
                    self.bump_ascii();
                    self.skip_ws_and_comments()?;
                    if self.peek_byte() == Some(b']') {
                        self.bump_ascii();
                    } else {
                        stack.push(SkipFrame::Array);
                        continue 'skip;
                    }
                }
                Some(b'"') => self.skip_string()?,
                Some(b't') => self.consume_literal(b"true")?,
                Some(b'f') => self.consume_literal(b"false")?,
                Some(b'n') => self.consume_literal(b"null")?,
                Some(b'-' | b'0'..=b'9') => {
                    self.parse_number(false)?;
                }
                _ => return Err(self.err()),
            }

            while let Some(frame) = stack.pop() {
                match frame {
                    SkipFrame::Object => {
                        if self.consume_object_separator()? {
                            self.skip_object_key_and_colon()?;
                            stack.push(SkipFrame::Object);
                            continue 'skip;
                        }
                    }
                    SkipFrame::Array => {
                        if self.consume_array_separator()? {
                            stack.push(SkipFrame::Array);
                            continue 'skip;
                        }
                    }
                }
            }
            return Ok(());
        }
    }

    fn consume_literal(&mut self, expected: &[u8]) -> Result<(), JsoncError> {
        let start = self.err();
        for &want in expected {
            if self.peek_byte() != Some(want) {
                return Err(start);
            }
            self.bump_ascii();
        }
        Ok(())
    }

    fn parse_number(&mut self, keep: bool) -> Result<bool, JsoncError> {
        let start = self.pos;
        if self.peek_byte() == Some(b'-') {
            self.bump_ascii();
        }
        match self.peek_byte() {
            Some(b'0') => {
                self.bump_ascii();
                if self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                    return Err(self.err());
                }
            }
            Some(b'1'..=b'9') => {
                self.bump_ascii();
                while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                    self.bump_ascii();
                }
            }
            _ => return Err(self.err()),
        }
        if self.peek_byte() == Some(b'.') {
            self.bump_ascii();
            if !self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err());
            }
            while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                self.bump_ascii();
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            self.bump_ascii();
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                self.bump_ascii();
            }
            if !self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err());
            }
            while self.peek_byte().is_some_and(|b| b.is_ascii_digit()) {
                self.bump_ascii();
            }
        }
        if keep {
            let slice = &self.src[start..self.pos];
            Ok(slice.parse::<f64>().unwrap_or(0.0) != 0.0)
        } else {
            Ok(false)
        }
    }

    fn parse_string_collect(&mut self) -> Result<String, JsoncError> {
        let mut out = String::new();
        self.scan_string(Some(&mut out))?;
        Ok(out)
    }

    fn skip_string(&mut self) -> Result<(), JsoncError> {
        self.scan_string(None)
    }

    fn scan_string(&mut self, mut out: Option<&mut String>) -> Result<(), JsoncError> {
        if self.peek_byte() != Some(b'"') {
            return Err(self.err());
        }
        self.bump_ascii();
        loop {
            let chunk_start = self.pos;
            while let Some(byte) = self.peek_byte() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                if byte < 0x80 {
                    self.bump_ascii();
                } else {
                    self.bump_char();
                }
            }
            if let Some(buf) = out.as_deref_mut()
                && self.pos > chunk_start
            {
                buf.push_str(&self.src[chunk_start..self.pos]);
            }
            match self.peek_byte() {
                Some(b'"') => {
                    self.bump_ascii();
                    return Ok(());
                }
                Some(b'\\') => {
                    self.bump_ascii();
                    let escaped = self.parse_escape()?;
                    if let Some(buf) = out.as_deref_mut() {
                        buf.push(escaped);
                    }
                }
                _ => return Err(self.err()),
            }
        }
    }

    fn parse_escape(&mut self) -> Result<char, JsoncError> {
        match self.peek_byte() {
            Some(b'"') => {
                self.bump_ascii();
                Ok('"')
            }
            Some(b'\\') => {
                self.bump_ascii();
                Ok('\\')
            }
            Some(b'/') => {
                self.bump_ascii();
                Ok('/')
            }
            Some(b'b') => {
                self.bump_ascii();
                Ok('\u{0008}')
            }
            Some(b'f') => {
                self.bump_ascii();
                Ok('\u{000C}')
            }
            Some(b'n') => {
                self.bump_ascii();
                Ok('\n')
            }
            Some(b'r') => {
                self.bump_ascii();
                Ok('\r')
            }
            Some(b't') => {
                self.bump_ascii();
                Ok('\t')
            }
            Some(b'u') => {
                self.bump_ascii();
                let unit = self.parse_hex4()?;
                if (0xD800..=0xDBFF).contains(&unit) {
                    if self.peek_byte() == Some(b'\\') && self.peek_byte_at(1) == Some(b'u') {
                        let saved_pos = self.pos;
                        let saved_line = self.line;
                        let saved_col = self.column;
                        self.bump_ascii();
                        self.bump_ascii();
                        if let Ok(low) = self.parse_hex4()
                            && (0xDC00..=0xDFFF).contains(&low)
                        {
                            let code = 0x10000
                                + ((u32::from(unit) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            return Ok(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                        self.pos = saved_pos;
                        self.line = saved_line;
                        self.column = saved_col;
                    }
                    return Ok('\u{FFFD}');
                }
                if (0xDC00..=0xDFFF).contains(&unit) {
                    return Ok('\u{FFFD}');
                }
                Ok(char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}'))
            }
            _ => Err(self.err()),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, JsoncError> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = match self.peek_byte() {
                Some(b @ b'0'..=b'9') => u16::from(b - b'0'),
                Some(b @ b'a'..=b'f') => u16::from(b - b'a' + 10),
                Some(b @ b'A'..=b'F') => u16::from(b - b'A' + 10),
                _ => return Err(self.err()),
            };
            self.bump_ascii();
            value = (value << 4) | digit;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_bom_and_comment_only_documents() {
        for input in [
            "",
            "   \r\n\t  \n",
            "\u{FEFF}",
            "\u{FEFF}  \r\n\t ",
            "// no servers yet\n",
            "/* block comment */\n",
            "\u{FEFF}// bom comment\n",
        ] {
            assert_eq!(
                parse_document(input, ParseOptions::JSONC, RootFilter::All),
                Ok(None),
                "input: {input:?}"
            );
        }
    }

    #[test]
    fn reports_exact_line_and_column_for_broken_jsonc() {
        assert_eq!(
            parse_document("{", ParseOptions::JSONC, RootFilter::All).unwrap_err(),
            JsoncError { line: 1, column: 2 }
        );
        assert_eq!(
            parse_document("{\"mcpServers\": }", ParseOptions::JSONC, RootFilter::All).unwrap_err(),
            JsoncError {
                line: 1,
                column: 16
            }
        );
        assert_eq!(
            parse_document(
                "// header\n{\n  \"mcpServers\":\n}",
                ParseOptions::JSONC,
                RootFilter::All
            )
            .unwrap_err(),
            JsoncError { line: 4, column: 1 }
        );
        assert_eq!(
            parse_document("\u{FEFF}{\n  bad\n}", ParseOptions::JSONC, RootFilter::All)
                .unwrap_err(),
            JsoncError { line: 2, column: 3 }
        );
        assert_eq!(
            parse_document("/* unterminated", ParseOptions::JSONC, RootFilter::All).unwrap_err(),
            JsoncError { line: 1, column: 1 }
        );
        // Astral emoji is 2 UTF-16 code units, matching JS `jsonLineColumn`.
        assert_eq!(
            parse_document("{\"🚀\": }", ParseOptions::JSONC, RootFilter::All).unwrap_err(),
            JsoncError { line: 1, column: 8 }
        );
    }

    #[test]
    fn preserves_insertion_order_and_duplicate_key_override() {
        let doc = parse_document(
            r#"{"z": 1, "a": 2, "z": 0, "m": 4,}"#,
            ParseOptions::JSONC,
            RootFilter::All,
        )
        .unwrap()
        .unwrap();
        let obj = doc.as_object().unwrap();
        let keys: Vec<&str> = obj.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["z", "a", "m"]);
        assert_eq!(obj.get("z"), Some(&JsonValue::Number(false)));
    }

    #[test]
    fn js_array_index_handles_non_digit_single_chars_without_underflow() {
        assert_eq!(parse_js_array_index("!"), None);
        assert_eq!(parse_js_array_index(" "), None);
        assert_eq!(parse_js_array_index("-"), None);
        assert_eq!(parse_js_array_index("\0"), None);
        assert_eq!(parse_js_array_index("a"), None);
        assert_eq!(parse_js_array_index("0"), Some(0));
        assert_eq!(parse_js_array_index("9"), Some(9));
        assert_eq!(parse_js_array_index("01"), None);
        assert_eq!(parse_js_array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(parse_js_array_index("4294967295"), None);

        let doc = parse_document(
            r#"{"!": 1, "10": 2, "a": 3, "2": 4, "-": 5, "0": 6, "01": 7}"#,
            ParseOptions::STRICT_JSON,
            RootFilter::All,
        )
        .unwrap()
        .unwrap();
        let keys: Vec<&str> = doc
            .as_object()
            .unwrap()
            .entries_js_order()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, vec!["0", "2", "10", "!", "a", "-", "01"]);
    }

    #[test]
    fn large_object_with_duplicates_parses_in_linear_time() {
        let mut raw = String::from("{");
        for i in 0..4_000usize {
            if i > 0 {
                raw.push(',');
            }
            raw.push_str(&format!("\"k{i}\":{i}"));
        }
        raw.push_str(",\"k0\":0,\"k1\":99}");
        let doc = parse_document(&raw, ParseOptions::STRICT_JSON, RootFilter::All)
            .unwrap()
            .unwrap();
        let obj = doc.as_object().unwrap();
        assert_eq!(obj.len(), 4_000);
        assert_eq!(obj.entries()[0].0, "k0");
        assert_eq!(obj.get("k0"), Some(&JsonValue::Number(false)));
        assert_eq!(obj.get("k1"), Some(&JsonValue::Number(true)));
    }

    #[test]
    fn rejects_excessive_nesting_without_stack_overflow() {
        let ok_nested = format!("{}1{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse_document(&ok_nested, ParseOptions::JSONC, RootFilter::All).is_ok());

        let too_deep = format!(
            "{}1{}",
            "[".repeat(MAX_DEPTH + 1),
            "]".repeat(MAX_DEPTH + 1)
        );
        assert!(parse_document(&too_deep, ParseOptions::JSONC, RootFilter::All).is_err());

        let too_deep_empty = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse_document(&too_deep_empty, ParseOptions::JSONC, RootFilter::All).is_err());

        let deep_skipped = format!(
            "{{\"ignored\":{}1{}}}",
            "[".repeat(MAX_DEPTH + 4),
            "]".repeat(MAX_DEPTH + 4)
        );
        assert!(
            parse_document(
                &deep_skipped,
                ParseOptions::JSONC,
                RootFilter::TopLevel(&["mcpServers"])
            )
            .is_err()
        );
    }

    #[test]
    fn handles_unicode_escapes_and_surrogate_pairs() {
        let doc = parse_document(
            r#"{"emoji":"\uD83D\uDE80","text":"a\nb\t\"\\\/"}"#,
            ParseOptions::STRICT_JSON,
            RootFilter::All,
        )
        .unwrap()
        .unwrap();
        let obj = doc.as_object().unwrap();
        assert_eq!(obj.get("emoji").and_then(JsonValue::as_str), Some("🚀"));
        assert_eq!(
            obj.get("text").and_then(JsonValue::as_str),
            Some("a\nb\t\"\\/")
        );
    }

    #[test]
    fn selective_claude_filter_skips_unused_projects_while_validating_syntax() {
        let mut wanted = HashSet::new();
        wanted.insert("/proj/a");
        let valid = r#"{
            "tipsHistory": [1, 2, {"nested": "ignored"}],
            "mcpServers": {"root": {"command": "node"}},
            "projects": {
                "/proj/other": {"history": [{"big": true}], "mcpServers": {"ignored": {"command": "x"}}},
                "/proj/a": {"history": [1, 2, 3], "mcpServers": {"local": {"command": "npx"}}, "disabledMcpServers": ["root"]}
            }
        }"#;
        let parsed = parse_document(
            valid,
            ParseOptions::JSONC,
            RootFilter::Claude { projects: &wanted },
        )
        .unwrap()
        .unwrap();
        let root = parsed.as_object().unwrap();
        assert!(root.get("tipsHistory").is_none());
        let projects = root.get("projects").unwrap().as_object().unwrap();
        assert_eq!(projects.len(), 1);
        assert!(projects.get("/proj/other").is_none());
        let proj_a = projects.get("/proj/a").unwrap().as_object().unwrap();
        assert!(proj_a.get("history").is_none());
        assert!(proj_a.get("mcpServers").is_some());
        assert!(proj_a.get("disabledMcpServers").is_some());

        let broken_ignored = r#"{
            "mcpServers": {},
            "tipsHistory": [1, 2, broken]
        }"#;
        let err = parse_document(
            broken_ignored,
            ParseOptions::JSONC,
            RootFilter::Claude { projects: &wanted },
        )
        .unwrap_err();
        assert_eq!(err.line, 3);
    }

    #[test]
    fn strict_json_rejects_comments_and_trailing_commas() {
        assert!(parse_document("// hi\n{}", ParseOptions::STRICT_JSON, RootFilter::All).is_err());
        assert!(parse_document("{\"a\":1,}", ParseOptions::STRICT_JSON, RootFilter::All).is_err());
        assert!(parse_document("   ", ParseOptions::STRICT_JSON, RootFilter::All).is_err());
    }
}
