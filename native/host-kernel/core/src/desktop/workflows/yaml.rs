//! Strict pure-Rust YAML 1.2 Core parser for Kettu workflow files.
//!
//! Supports the complete YAML surface used by Kettu `format: 1` and `format: 2`
//! workflows (block/flow mappings & sequences, literal/folded block scalars,
//! single/double-quoted strings, plain scalars, comments, unique string keys,
//! and `%YAML` directives) while rejecting YAML aliases (matching
//! `workflowFile.noAliases`) and reporting syntax errors on unsupported YAML
//! constructs (explicit tags, anchors, complex `?` keys, merge keys `<<`, or
//! multi-document streams).

use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum YamlValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Seq(Vec<YamlValue>),
    Map(Vec<(String, YamlValue)>),
}

impl YamlValue {
    pub(super) fn as_map(&self) -> Option<&[(String, YamlValue)]> {
        match self {
            Self::Map(entries) => Some(entries),
            _ => None,
        }
    }

    pub(super) fn map_get(&self, key: &str) -> Option<&YamlValue> {
        self.as_map()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Float(f) if f.is_finite() && f.fract() == 0.0 => {
                if *f >= i64::MIN as f64 && *f <= i64::MAX as f64 {
                    Some(*f as i64)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub(super) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(super) fn as_seq(&self) -> Option<&[YamlValue]> {
        match self {
            Self::Seq(items) => Some(items),
            _ => None,
        }
    }

    pub(super) fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

#[derive(Clone, Debug)]
pub(super) struct YamlDoc {
    pub(super) value: YamlValue,
    pub(super) has_comments: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum YamlError {
    Syntax(String),
    AliasNotAllowed,
}

pub(super) fn parse_yaml_core(source: &str) -> Result<YamlDoc, YamlError> {
    let stripped = source.strip_prefix('\u{feff}').unwrap_or(source);
    let normalized = if stripped.contains('\r') {
        stripped.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        stripped.to_owned()
    };
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut parser = Parser {
        lines,
        idx: 0,
        has_comments: false,
    };
    parser.parse_document()
}

struct Parser<'a> {
    lines: Vec<&'a str>,
    idx: usize,
    has_comments: bool,
}

impl<'a> Parser<'a> {
    fn parse_document(&mut self) -> Result<YamlDoc, YamlError> {
        self.skip_empty_and_comments(true)?;
        if self.idx >= self.lines.len() {
            return Ok(YamlDoc {
                value: YamlValue::Null,
                has_comments: self.has_comments,
            });
        }

        let mut saw_directive = false;
        while self.idx < self.lines.len() && self.lines[self.idx].starts_with('%') {
            let directive = self.lines[self.idx].trim();
            let valid_yaml_directive = directive.strip_prefix("%YAML").is_some_and(|rest| {
                let body = rest.split('#').next().unwrap_or("").trim();
                matches!(body, "1.1" | "1.2")
            });
            if !valid_yaml_directive {
                return Err(YamlError::Syntax(format!(
                    "Unsupported YAML directive on line {}",
                    self.idx + 1
                )));
            }
            if directive.contains('#') {
                self.has_comments = true;
            }
            saw_directive = true;
            self.idx += 1;
            self.skip_empty_and_comments(false)?;
        }
        if self.idx >= self.lines.len() {
            return Ok(YamlDoc {
                value: YamlValue::Null,
                has_comments: self.has_comments,
            });
        }

        let first = self.lines[self.idx];
        if is_doc_start(first) {
            let after = first[3..].trim();
            if after.starts_with('#') {
                self.has_comments = true;
                self.idx += 1;
            } else if after.is_empty() {
                self.idx += 1;
            } else {
                return Err(YamlError::Syntax(format!(
                    "Unsupported inline content on document start marker at line {}",
                    self.idx + 1
                )));
            }
            self.skip_empty_and_comments(false)?;
        } else if saw_directive {
            return Err(YamlError::Syntax(format!(
                "Expected document start marker `---` after directive at line {}",
                self.idx + 1
            )));
        }

        if self.idx >= self.lines.len() || is_doc_end(self.lines[self.idx]) {
            if self.idx < self.lines.len() && is_doc_end(self.lines[self.idx]) {
                self.consume_doc_end()?;
            }
            return Ok(YamlDoc {
                value: YamlValue::Null,
                has_comments: self.has_comments,
            });
        }

        let indent = line_indent(self.lines[self.idx])?;
        let value = self.parse_block(indent)?;

        self.skip_empty_and_comments(false)?;
        if self.idx < self.lines.len() {
            if is_doc_end(self.lines[self.idx]) {
                self.consume_doc_end()?;
            } else if is_doc_start(self.lines[self.idx]) {
                return Err(YamlError::Syntax(format!(
                    "Multi-document YAML streams are not supported (line {})",
                    self.idx + 1
                )));
            } else {
                return Err(YamlError::Syntax(format!(
                    "Unexpected trailing content on line {}",
                    self.idx + 1
                )));
            }
        }

        Ok(YamlDoc {
            value,
            has_comments: self.has_comments,
        })
    }

    fn consume_doc_end(&mut self) -> Result<(), YamlError> {
        let line = self.lines[self.idx];
        let rest = line[3..].trim();
        if rest.starts_with('#') {
            self.has_comments = true;
        } else if !rest.is_empty() {
            return Err(YamlError::Syntax(format!(
                "Unexpected content after document end on line {}",
                self.idx + 1
            )));
        }
        self.idx += 1;
        self.skip_empty_and_comments(false)?;
        if self.idx < self.lines.len() {
            return Err(YamlError::Syntax(format!(
                "Multi-document YAML streams are not supported (line {})",
                self.idx + 1
            )));
        }
        Ok(())
    }

    fn skip_empty_and_comments(&mut self, check_directives: bool) -> Result<(), YamlError> {
        while self.idx < self.lines.len() {
            let line = self.lines[self.idx];
            let trimmed = line.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() {
                self.idx += 1;
                continue;
            }
            if trimmed.starts_with('#') {
                self.has_comments = true;
                self.idx += 1;
                continue;
            }
            if check_directives && line.starts_with('%') {
                break;
            }
            break;
        }
        Ok(())
    }

    fn peek_next_content(&self) -> Result<Option<(usize, usize)>, YamlError> {
        let mut i = self.idx;
        while i < self.lines.len() {
            let line = self.lines[i];
            let trimmed = line.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() || trimmed.starts_with('#') {
                i += 1;
                continue;
            }
            if is_doc_start(line) || is_doc_end(line) {
                return Ok(None);
            }
            let indent = line_indent(line)?;
            return Ok(Some((i, indent)));
        }
        Ok(None)
    }

    fn parse_block(&mut self, min_indent: usize) -> Result<YamlValue, YamlError> {
        self.skip_empty_and_comments(false)?;
        if self.idx >= self.lines.len() {
            return Ok(YamlValue::Null);
        }
        let line = self.lines[self.idx];
        if is_doc_start(line) || is_doc_end(line) {
            return Ok(YamlValue::Null);
        }
        let indent = line_indent(line)?;
        if indent < min_indent {
            return Ok(YamlValue::Null);
        }
        let rest = &line[indent..];
        if rest.starts_with("? ") || rest == "?" {
            return Err(YamlError::Syntax(format!(
                "Complex mapping keys are not supported (line {})",
                self.idx + 1
            )));
        }
        if is_seq_item(rest) {
            return self.parse_block_seq(indent);
        }
        if rest.starts_with('[') || rest.starts_with('{') {
            return self.parse_flow_from_current_line(indent);
        }
        if rest.starts_with('*') {
            return Err(YamlError::AliasNotAllowed);
        }
        if rest.starts_with('&') || rest.starts_with('!') {
            return Err(YamlError::Syntax(format!(
                "YAML anchors and explicit tags are not supported (line {})",
                self.idx + 1
            )));
        }
        if split_mapping_entry(rest)?.is_some() {
            return self.parse_block_map(indent, None);
        }
        if is_block_scalar_header(rest) {
            self.idx += 1;
            return self.parse_block_scalar(rest, indent.saturating_sub(1));
        }
        self.parse_scalar_value(rest, indent, false)
    }

    fn parse_block_seq(&mut self, seq_indent: usize) -> Result<YamlValue, YamlError> {
        let mut items = Vec::new();
        loop {
            self.skip_empty_and_comments(false)?;
            if self.idx >= self.lines.len() {
                break;
            }
            let line = self.lines[self.idx];
            if is_doc_start(line) || is_doc_end(line) {
                break;
            }
            let indent = line_indent(line)?;
            if indent < seq_indent {
                break;
            }
            if indent > seq_indent {
                return Err(YamlError::Syntax(format!(
                    "Unexpected indentation on line {}",
                    self.idx + 1
                )));
            }
            let rest = &line[indent..];
            if !is_seq_item(rest) {
                break;
            }

            let after_dash = &rest[1..];
            let spaces = after_dash
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let content = &after_dash[spaces..];

            if content.is_empty() || content.starts_with('#') {
                if content.starts_with('#') {
                    self.has_comments = true;
                }
                self.idx += 1;
                match self.peek_next_content()? {
                    Some((_, next_indent)) if next_indent > seq_indent => {
                        items.push(self.parse_block(next_indent)?);
                    }
                    _ => items.push(YamlValue::Null),
                }
                continue;
            }

            let content_col = indent + 1 + spaces;
            if content.starts_with("? ") || content == "?" {
                return Err(YamlError::Syntax(format!(
                    "Complex mapping keys are not supported (line {})",
                    self.idx + 1
                )));
            }
            if content.starts_with('*') {
                return Err(YamlError::AliasNotAllowed);
            }
            if content.starts_with('&') || content.starts_with('!') {
                return Err(YamlError::Syntax(format!(
                    "YAML anchors and explicit tags are not supported (line {})",
                    self.idx + 1
                )));
            }

            if is_seq_item(content) {
                return Err(YamlError::Syntax(format!(
                    "Compact nested sequences are not supported (line {})",
                    self.idx + 1
                )));
            }

            if is_block_scalar_header(content) {
                self.idx += 1;
                items.push(self.parse_block_scalar(content, seq_indent)?);
                continue;
            }

            if content.starts_with('[') || content.starts_with('{') {
                items.push(self.parse_flow_from_slice(content, seq_indent)?);
                continue;
            }

            if let Some((key, val_rest)) = split_mapping_entry(content)? {
                let first_entry = (key, val_rest.to_owned());
                items.push(self.parse_block_map(content_col, Some(first_entry))?);
                continue;
            }

            items.push(self.parse_scalar_value(content, seq_indent, true)?);
        }
        Ok(YamlValue::Seq(items))
    }

    fn parse_block_map(
        &mut self,
        map_indent: usize,
        mut first_inline: Option<(String, String)>,
    ) -> Result<YamlValue, YamlError> {
        let mut entries: Vec<(String, YamlValue)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        loop {
            let (key, val_str) = if let Some((k, v)) = first_inline.take() {
                (k, v)
            } else {
                self.skip_empty_and_comments(false)?;
                if self.idx >= self.lines.len() {
                    break;
                }
                let line = self.lines[self.idx];
                if is_doc_start(line) || is_doc_end(line) {
                    break;
                }
                let indent = line_indent(line)?;
                if indent < map_indent {
                    break;
                }
                if indent > map_indent {
                    return Err(YamlError::Syntax(format!(
                        "Unexpected indentation on line {}",
                        self.idx + 1
                    )));
                }
                let rest = &line[indent..];
                if rest.starts_with("? ") || rest == "?" {
                    return Err(YamlError::Syntax(format!(
                        "Complex mapping keys are not supported (line {})",
                        self.idx + 1
                    )));
                }
                if is_seq_item(rest) {
                    break;
                }
                let Some((k, v)) = split_mapping_entry(rest)? else {
                    return Err(YamlError::Syntax(format!(
                        "Expected mapping key on line {}",
                        self.idx + 1
                    )));
                };
                (k, v.to_owned())
            };

            if key == "<<" {
                return Err(YamlError::Syntax(
                    "YAML merge keys (`<<`) are not supported".to_owned(),
                ));
            }
            if !seen.insert(key.clone()) {
                return Err(YamlError::Syntax(format!("Map keys must be unique: {key}")));
            }

            let val_trimmed = val_str.trim_start_matches([' ', '\t']);

            let value = if val_trimmed.is_empty() || val_trimmed.starts_with('#') {
                if val_trimmed.starts_with('#') {
                    self.has_comments = true;
                }
                self.idx += 1;
                match self.peek_next_content()? {
                    Some((next_idx, next_indent)) if next_indent > map_indent => {
                        let _ = next_idx;
                        self.parse_block(next_indent)?
                    }
                    Some((next_idx, next_indent))
                        if next_indent == map_indent
                            && is_seq_item(&self.lines[next_idx][next_indent..]) =>
                    {
                        self.parse_block_seq(next_indent)?
                    }
                    _ => YamlValue::Null,
                }
            } else if val_trimmed.starts_with('*') {
                return Err(YamlError::AliasNotAllowed);
            } else if val_trimmed.starts_with('&') || val_trimmed.starts_with('!') {
                return Err(YamlError::Syntax(format!(
                    "YAML anchors and explicit tags are not supported (line {})",
                    self.idx + 1
                )));
            } else if is_block_scalar_header(val_trimmed) {
                self.idx += 1;
                self.parse_block_scalar(val_trimmed, map_indent)?
            } else if val_trimmed.starts_with('[') || val_trimmed.starts_with('{') {
                self.parse_flow_from_slice(val_trimmed, map_indent)?
            } else {
                self.parse_scalar_value(val_trimmed, map_indent, true)?
            };

            entries.push((key, value));
        }

        Ok(YamlValue::Map(entries))
    }

    fn parse_scalar_value(
        &mut self,
        raw: &str,
        parent_indent: usize,
        allow_multiline_plain: bool,
    ) -> Result<YamlValue, YamlError> {
        if raw.starts_with('"') {
            return self.parse_double_quoted(raw);
        }
        if raw.starts_with('\'') {
            return self.parse_single_quoted(raw);
        }
        if raw.starts_with('*') {
            return Err(YamlError::AliasNotAllowed);
        }
        if raw.starts_with('&') || raw.starts_with('!') {
            return Err(YamlError::Syntax(format!(
                "YAML anchors and explicit tags are not supported (line {})",
                self.idx + 1
            )));
        }

        let (first_part, had_comment) = strip_plain_comment(raw);
        if had_comment {
            self.has_comments = true;
        }
        self.idx += 1;

        let mut text = first_part.trim_end_matches([' ', '\t']).to_owned();
        if allow_multiline_plain && !had_comment {
            let mut pending_blanks = 0usize;
            while self.idx < self.lines.len() {
                let next_line = self.lines[self.idx];
                if is_doc_start(next_line) || is_doc_end(next_line) {
                    break;
                }
                let trimmed = next_line.trim_start_matches([' ', '\t']);
                if trimmed.is_empty() {
                    pending_blanks += 1;
                    self.idx += 1;
                    continue;
                }
                if trimmed.starts_with('#') {
                    self.has_comments = true;
                    break;
                }
                let next_indent = line_indent(next_line)?;
                if next_indent <= parent_indent {
                    break;
                }
                let next_rest = &next_line[next_indent..];
                if is_seq_item(next_rest) || split_mapping_entry(next_rest)?.is_some() {
                    return Err(YamlError::Syntax(format!(
                        "Unexpected nested block on line {}",
                        self.idx + 1
                    )));
                }
                let (part, c) = strip_plain_comment(next_rest);
                if c {
                    self.has_comments = true;
                }
                let part = part.trim_end_matches([' ', '\t']);
                if pending_blanks > 0 {
                    for _ in 0..pending_blanks {
                        text.push('\n');
                    }
                    pending_blanks = 0;
                } else {
                    text.push(' ');
                }
                text.push_str(part);
                self.idx += 1;
                if c {
                    break;
                }
            }
        }

        Ok(resolve_plain_scalar(&text))
    }

    fn parse_double_quoted(&mut self, first_slice: &str) -> Result<YamlValue, YamlError> {
        let mut combined = first_slice.to_owned();
        self.idx += 1;
        loop {
            match decode_double_quoted(&combined) {
                Ok((value, trailing)) => {
                    check_trailing_comment(trailing, &mut self.has_comments)?;
                    return Ok(YamlValue::String(value));
                }
                Err(QuoteErr::Unterminated) => {
                    if self.idx >= self.lines.len() {
                        return Err(YamlError::Syntax(
                            "Unterminated double-quoted string".to_owned(),
                        ));
                    }
                    combined.push('\n');
                    combined.push_str(self.lines[self.idx]);
                    self.idx += 1;
                }
                Err(QuoteErr::Syntax(msg)) => return Err(YamlError::Syntax(msg)),
            }
        }
    }

    fn parse_single_quoted(&mut self, first_slice: &str) -> Result<YamlValue, YamlError> {
        let mut combined = first_slice.to_owned();
        self.idx += 1;
        loop {
            match decode_single_quoted(&combined) {
                Ok((value, trailing)) => {
                    check_trailing_comment(trailing, &mut self.has_comments)?;
                    return Ok(YamlValue::String(value));
                }
                Err(QuoteErr::Unterminated) => {
                    if self.idx >= self.lines.len() {
                        return Err(YamlError::Syntax(
                            "Unterminated single-quoted string".to_owned(),
                        ));
                    }
                    combined.push('\n');
                    combined.push_str(self.lines[self.idx]);
                    self.idx += 1;
                }
                Err(QuoteErr::Syntax(msg)) => return Err(YamlError::Syntax(msg)),
            }
        }
    }

    fn parse_block_scalar(
        &mut self,
        header: &str,
        parent_indent: usize,
    ) -> Result<YamlValue, YamlError> {
        let mut chars = header.chars();
        let style = chars
            .next()
            .ok_or_else(|| YamlError::Syntax("Empty block scalar header".to_owned()))?;
        let folded = style == '>';
        let mut chomp = Chomp::Clip;
        let mut explicit_indent: Option<usize> = None;

        let rest = chars.as_str();
        let mut idx = 0usize;
        let bytes = rest.as_bytes();
        while idx < bytes.len() {
            match bytes[idx] {
                b'-' if chomp == Chomp::Clip => {
                    chomp = Chomp::Strip;
                    idx += 1;
                }
                b'+' if chomp == Chomp::Clip => {
                    chomp = Chomp::Keep;
                    idx += 1;
                }
                b'1'..=b'9' if explicit_indent.is_none() => {
                    explicit_indent = Some((bytes[idx] - b'0') as usize);
                    idx += 1;
                }
                b' ' | b'\t' => {
                    idx += 1;
                    break;
                }
                b'#' => {
                    return Err(YamlError::Syntax(
                        "Block scalar comment must be preceded by whitespace".to_owned(),
                    ));
                }
                _ => {
                    return Err(YamlError::Syntax(format!(
                        "Invalid block scalar header: {header}"
                    )));
                }
            }
        }
        let trailing = rest[idx..].trim();
        if trailing.starts_with('#') {
            self.has_comments = true;
        } else if !trailing.is_empty() {
            return Err(YamlError::Syntax(format!(
                "Invalid trailing text in block scalar header: {header}"
            )));
        }

        // Collect all lines belonging to the block scalar.
        let mut raw_lines: Vec<&str> = Vec::new();
        let mut detected_indent: Option<usize> =
            explicit_indent.map(|d| parent_indent.saturating_add(d));
        let mut max_blank_spaces = 0usize;

        while self.idx < self.lines.len() {
            let line = self.lines[self.idx];
            if line.bytes().all(|b| b == b' ') {
                max_blank_spaces = max_blank_spaces.max(line.len());
                raw_lines.push(line);
                self.idx += 1;
                continue;
            }
            let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
            if let Some(content_indent) = detected_indent {
                if leading_spaces < content_indent {
                    break;
                }
                raw_lines.push(line);
                self.idx += 1;
            } else {
                if leading_spaces <= parent_indent {
                    break;
                }
                if max_blank_spaces > leading_spaces {
                    return Err(YamlError::Syntax(
                        "Leading empty line in block scalar is more indented than content"
                            .to_owned(),
                    ));
                }
                detected_indent = Some(leading_spaces);
                raw_lines.push(line);
                self.idx += 1;
            }
        }

        let Some(content_indent) = detected_indent else {
            let trailing_newlines = if chomp == Chomp::Keep {
                "\n".repeat(raw_lines.len())
            } else {
                String::new()
            };
            return Ok(YamlValue::String(trailing_newlines));
        };

        // Separate trailing blank lines from content lines.
        let mut last_content = raw_lines.len();
        while last_content > 0 && raw_lines[last_content - 1].bytes().all(|b| b == b' ') {
            last_content -= 1;
        }
        let trailing_blanks = raw_lines.len() - last_content;
        let content_lines = &raw_lines[..last_content];

        if content_lines.is_empty() {
            let out = if chomp == Chomp::Keep {
                "\n".repeat(trailing_blanks)
            } else {
                String::new()
            };
            return Ok(YamlValue::String(out));
        }

        let mut out = String::new();
        if !folded {
            for (i, line) in content_lines.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                if line.len() >= content_indent {
                    out.push_str(&line[content_indent..]);
                }
            }
        } else {
            // YAML 1.2 folded scalar rules.
            let stripped_lines: Vec<&str> = content_lines
                .iter()
                .map(|line| {
                    if line.len() >= content_indent {
                        &line[content_indent..]
                    } else {
                        ""
                    }
                })
                .collect();

            let mut i = 0usize;
            while i < stripped_lines.len() {
                let line = stripped_lines[i];
                let more_indented = line.starts_with(' ') || line.starts_with('\t');
                if i > 0 {
                    let prev = stripped_lines[i - 1];
                    let prev_empty = prev.is_empty();
                    let prev_more = prev.starts_with(' ') || prev.starts_with('\t');
                    if line.is_empty() {
                        // Count consecutive empty lines.
                        let mut empty_count = 0usize;
                        while i + empty_count < stripped_lines.len()
                            && stripped_lines[i + empty_count].is_empty()
                        {
                            empty_count += 1;
                        }
                        let next_is_more = stripped_lines
                            .get(i + empty_count)
                            .is_some_and(|s| s.starts_with(' ') || s.starts_with('\t'));
                        if prev_more || next_is_more {
                            for _ in 0..=empty_count {
                                out.push('\n');
                            }
                        } else {
                            for _ in 0..empty_count {
                                out.push('\n');
                            }
                        }
                        i += empty_count;
                        if i < stripped_lines.len() {
                            out.push_str(stripped_lines[i]);
                            i += 1;
                        }
                        continue;
                    } else if prev_empty || prev_more || more_indented {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                }
                out.push_str(line);
                i += 1;
            }
        }

        match chomp {
            Chomp::Strip => {}
            Chomp::Clip => out.push('\n'),
            Chomp::Keep => {
                out.push('\n');
                for _ in 0..trailing_blanks {
                    out.push('\n');
                }
            }
        }

        Ok(YamlValue::String(out))
    }

    fn parse_flow_from_current_line(&mut self, indent: usize) -> Result<YamlValue, YamlError> {
        let slice = self.lines[self.idx][indent..].to_owned();
        self.parse_flow_from_slice(&slice, indent)
    }

    fn parse_flow_from_slice(
        &mut self,
        first_slice: &str,
        _parent_indent: usize,
    ) -> Result<YamlValue, YamlError> {
        let mut buf = first_slice.to_owned();
        self.idx += 1;
        loop {
            let mut cursor = FlowCursor::new(&buf);
            match cursor.parse_value() {
                Ok(val) => {
                    cursor.skip_ws_and_comments();
                    if cursor.has_comments {
                        self.has_comments = true;
                    }
                    if cursor.pos < cursor.src.len() {
                        return Err(YamlError::Syntax(format!(
                            "Unexpected trailing content after flow collection on line {}",
                            self.idx
                        )));
                    }
                    return Ok(val);
                }
                Err(FlowErr::Eof) => {
                    if self.idx >= self.lines.len() {
                        return Err(YamlError::Syntax("Unterminated flow collection".to_owned()));
                    }
                    buf.push('\n');
                    buf.push_str(self.lines[self.idx]);
                    self.idx += 1;
                }
                Err(FlowErr::Alias) => return Err(YamlError::AliasNotAllowed),
                Err(FlowErr::Syntax(msg)) => return Err(YamlError::Syntax(msg)),
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chomp {
    Clip,
    Strip,
    Keep,
}

fn is_doc_start(line: &str) -> bool {
    line == "---"
        || line.starts_with("--- ")
        || line.starts_with("---\t")
        || line.starts_with("---#")
}

fn is_doc_end(line: &str) -> bool {
    line == "..."
        || line.starts_with("... ")
        || line.starts_with("...\t")
        || line.starts_with("...#")
}

fn line_indent(line: &str) -> Result<usize, YamlError> {
    let mut count = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => count += 1,
            b'\t' => {
                return Err(YamlError::Syntax(
                    "Tabs cannot be used as YAML indentation".to_owned(),
                ));
            }
            _ => break,
        }
    }
    Ok(count)
}

fn is_seq_item(s: &str) -> bool {
    s == "-" || s.starts_with("- ") || s.starts_with("-\t")
}

fn is_block_scalar_header(s: &str) -> bool {
    let Some(first) = s.bytes().next() else {
        return false;
    };
    if first != b'|' && first != b'>' {
        return false;
    }
    let rest = &s[1..];
    if rest.is_empty() {
        return true;
    }
    let mut idx = 0usize;
    let bytes = rest.as_bytes();
    while idx < bytes.len() && matches!(bytes[idx], b'-' | b'+' | b'1'..=b'9') {
        idx += 1;
    }
    let tail = &rest[idx..];
    tail.is_empty()
        || ((tail.starts_with(' ') || tail.starts_with('\t'))
            && (tail.trim().is_empty() || tail.trim().starts_with('#')))
}

/// Splits a block mapping line `key: value` into `(key, value_after_colon)`.
/// Returns `Ok(None)` when the line is not a mapping entry.
fn split_mapping_entry(rest: &str) -> Result<Option<(String, &str)>, YamlError> {
    if rest.starts_with('"') {
        let Ok((key, after)) = decode_double_quoted(rest) else {
            return Ok(None);
        };
        let trimmed = after.trim_start_matches(' ');
        if let Some(val) = trimmed.strip_prefix(':')
            && (val.is_empty() || val.starts_with(' ') || val.starts_with('\t'))
        {
            return Ok(Some((key, val)));
        }
        return Ok(None);
    }
    if rest.starts_with('\'') {
        let Ok((key, after)) = decode_single_quoted(rest) else {
            return Ok(None);
        };
        let trimmed = after.trim_start_matches(' ');
        if let Some(val) = trimmed.strip_prefix(':')
            && (val.is_empty() || val.starts_with(' ') || val.starts_with('\t'))
        {
            return Ok(Some((key, val)));
        }
        return Ok(None);
    }

    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b':' => {
                if i + 1 == bytes.len() || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t' {
                    let key_raw = rest[..i].trim_end_matches([' ', '\t']);
                    if key_raw.is_empty() {
                        return Ok(None);
                    }
                    if key_raw.starts_with('*') {
                        return Err(YamlError::AliasNotAllowed);
                    }
                    if key_raw.starts_with('&') || key_raw.starts_with('!') {
                        return Err(YamlError::Syntax(
                            "YAML anchors and explicit tags are not supported".to_owned(),
                        ));
                    }
                    return Ok(Some((key_raw.to_owned(), &rest[i + 1..])));
                }
                i += 1;
            }
            b'#' if i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') => {
                return Ok(None);
            }
            b'[' | b'{' => return Ok(None),
            _ => i += 1,
        }
    }
    Ok(None)
}

fn strip_plain_comment(s: &str) -> (&str, bool) {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'#' && (i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            return (&s[..i], true);
        }
    }
    (s, false)
}

fn check_trailing_comment(trailing: &str, has_comments: &mut bool) -> Result<(), YamlError> {
    let trimmed = trailing.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('#') {
        *has_comments = true;
        return Ok(());
    }
    Err(YamlError::Syntax(format!(
        "Unexpected trailing characters after quoted string: {trimmed}"
    )))
}

enum QuoteErr {
    Unterminated,
    Syntax(String),
}

fn decode_single_quoted(src: &str) -> Result<(String, &str), QuoteErr> {
    let rest = src
        .strip_prefix('\'')
        .ok_or_else(|| QuoteErr::Syntax("Expected single quote".to_owned()))?;
    let mut out = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if let Some(&(_, '\'')) = chars.peek() {
                chars.next();
                out.push('\'');
            } else {
                return Ok((out, &rest[idx + 1..]));
            }
        } else if ch == '\n' {
            // YAML 1.2 line folding inside single-quoted string.
            let mut blanks = 0usize;
            while let Some(&(_, next_ch)) = chars.peek() {
                if next_ch == ' ' || next_ch == '\t' {
                    chars.next();
                } else if next_ch == '\n' {
                    chars.next();
                    blanks += 1;
                } else {
                    break;
                }
            }
            if blanks == 0 {
                out.push(' ');
            } else {
                for _ in 0..blanks {
                    out.push('\n');
                }
            }
        } else {
            out.push(ch);
        }
    }
    Err(QuoteErr::Unterminated)
}

fn decode_double_quoted(src: &str) -> Result<(String, &str), QuoteErr> {
    let rest = src
        .strip_prefix('"')
        .ok_or_else(|| QuoteErr::Syntax("Expected double quote".to_owned()))?;
    let mut out = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, &rest[idx + 1..])),
            '\\' => {
                let Some((_, esc)) = chars.next() else {
                    return Err(QuoteErr::Unterminated);
                };
                match esc {
                    '0' => out.push('\0'),
                    'a' => out.push('\x07'),
                    'b' => out.push('\x08'),
                    't' | '\t' => out.push('\t'),
                    'n' => out.push('\n'),
                    'v' => out.push('\x0B'),
                    'f' => out.push('\x0C'),
                    'r' => out.push('\r'),
                    'e' => out.push('\x1B'),
                    ' ' => out.push(' '),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    '\\' => out.push('\\'),
                    'N' => out.push('\u{0085}'),
                    '_' => out.push('\u{00A0}'),
                    'L' => out.push('\u{2028}'),
                    'P' => out.push('\u{2029}'),
                    '\n' => {
                        while let Some(&(_, next_ch)) = chars.peek() {
                            if next_ch == ' ' || next_ch == '\t' {
                                chars.next();
                            } else {
                                break;
                            }
                        }
                    }
                    'x' => {
                        let code = read_hex_escape(&mut chars, 2)?;
                        out.push(char::from_u32(code).ok_or_else(|| {
                            QuoteErr::Syntax("Invalid \\x escape code".to_owned())
                        })?);
                    }
                    'u' => {
                        let code = read_hex_escape(&mut chars, 4)?;
                        out.push(char::from_u32(code).ok_or_else(|| {
                            QuoteErr::Syntax("Invalid \\u escape code".to_owned())
                        })?);
                    }
                    'U' => {
                        let code = read_hex_escape(&mut chars, 8)?;
                        out.push(char::from_u32(code).ok_or_else(|| {
                            QuoteErr::Syntax("Invalid \\U escape code".to_owned())
                        })?);
                    }
                    other => {
                        return Err(QuoteErr::Syntax(format!(
                            "Invalid escape sequence \\{other}"
                        )));
                    }
                }
            }
            '\n' => {
                // Trim trailing spaces before folded newline.
                while out.ends_with([' ', '\t']) {
                    out.pop();
                }
                let mut blanks = 0usize;
                while let Some(&(_, next_ch)) = chars.peek() {
                    if next_ch == ' ' || next_ch == '\t' {
                        chars.next();
                    } else if next_ch == '\n' {
                        chars.next();
                        blanks += 1;
                    } else {
                        break;
                    }
                }
                if blanks == 0 {
                    out.push(' ');
                } else {
                    for _ in 0..blanks {
                        out.push('\n');
                    }
                }
            }
            other => out.push(other),
        }
    }
    Err(QuoteErr::Unterminated)
}

fn read_hex_escape(
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    digits: usize,
) -> Result<u32, QuoteErr> {
    let mut val = 0u32;
    for _ in 0..digits {
        let Some((_, c)) = chars.next() else {
            return Err(QuoteErr::Syntax("Incomplete hex escape".to_owned()));
        };
        let d = c
            .to_digit(16)
            .ok_or_else(|| QuoteErr::Syntax("Invalid hex digit in escape".to_owned()))?;
        val = (val << 4) | d;
    }
    Ok(val)
}

fn resolve_plain_scalar(text: &str) -> YamlValue {
    if text.is_empty() || matches!(text, "~" | "null" | "Null" | "NULL") {
        return YamlValue::Null;
    }
    if matches!(text, "true" | "True" | "TRUE") {
        return YamlValue::Bool(true);
    }
    if matches!(text, "false" | "False" | "FALSE") {
        return YamlValue::Bool(false);
    }
    if let Some(oct) = text.strip_prefix("0o")
        && !oct.is_empty()
        && oct.bytes().all(|b| (b'0'..=b'7').contains(&b))
        && let Ok(n) = i64::from_str_radix(oct, 8)
    {
        return YamlValue::Int(n);
    }
    if let Some(hex) = text.strip_prefix("0x")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(n) = i64::from_str_radix(hex, 16)
    {
        return YamlValue::Int(n);
    }
    if is_yaml_int(text)
        && let Ok(n) = text.parse::<i64>()
    {
        return YamlValue::Int(n);
    }
    if is_yaml_float(text) {
        if matches!(text, ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF") {
            return YamlValue::Float(f64::INFINITY);
        }
        if matches!(text, "-.inf" | "-.Inf" | "-.INF") {
            return YamlValue::Float(f64::NEG_INFINITY);
        }
        if matches!(text, ".nan" | ".NaN" | ".NAN") {
            return YamlValue::Float(f64::NAN);
        }
        if let Ok(f) = text.parse::<f64>() {
            return YamlValue::Float(f);
        }
    }
    YamlValue::String(text.to_owned())
}

fn is_yaml_int(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_yaml_float(s: &str) -> bool {
    if matches!(
        s,
        ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | ".nan"
            | ".NaN"
            | ".NAN"
    ) {
        return true;
    }
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if body.is_empty() || (!body.contains('.') && !body.contains(['e', 'E'])) {
        return false;
    }
    let mut parts = body.split(['e', 'E']);
    let Some(mantissa) = parts.next() else {
        return false;
    };
    let exponent = parts.next();
    if parts.next().is_some() {
        return false;
    }
    let mantissa_ok = if let Some((left, right)) = mantissa.split_once('.') {
        (!left.is_empty() || !right.is_empty())
            && left.bytes().all(|b| b.is_ascii_digit())
            && right.bytes().all(|b| b.is_ascii_digit())
    } else {
        !mantissa.is_empty() && mantissa.bytes().all(|b| b.is_ascii_digit())
    };
    if !mantissa_ok {
        return false;
    }
    if let Some(exp) = exponent {
        let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

enum FlowErr {
    Eof,
    Alias,
    Syntax(String),
}

struct FlowCursor<'a> {
    src: &'a str,
    pos: usize,
    has_comments: bool,
}

impl<'a> FlowCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            has_comments: false,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_ws_and_comments(&mut self) {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            match bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                b'#' => {
                    self.has_comments = true;
                    while self.pos < bytes.len() && bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn parse_value(&mut self) -> Result<YamlValue, FlowErr> {
        self.skip_ws_and_comments();
        let Some(b) = self.peek() else {
            return Err(FlowErr::Eof);
        };
        match b {
            b'[' => self.parse_seq(),
            b'{' => self.parse_map(),
            b'"' => self.parse_double_quoted(),
            b'\'' => self.parse_single_quoted(),
            b'*' => Err(FlowErr::Alias),
            b'&' | b'!' => Err(FlowErr::Syntax(
                "YAML anchors and explicit tags are not supported".to_owned(),
            )),
            _ => self.parse_plain(false),
        }
    }

    fn parse_seq(&mut self) -> Result<YamlValue, FlowErr> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                return Err(FlowErr::Eof);
            };
            if b == b']' {
                self.pos += 1;
                return Ok(YamlValue::Seq(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(YamlValue::Seq(items));
                }
                None => return Err(FlowErr::Eof),
                Some(_) => {
                    return Err(FlowErr::Syntax(
                        "Expected ',' or ']' in flow sequence".to_owned(),
                    ));
                }
            }
        }
    }

    fn parse_map(&mut self) -> Result<YamlValue, FlowErr> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                return Err(FlowErr::Eof);
            };
            if b == b'}' {
                self.pos += 1;
                return Ok(YamlValue::Map(entries));
            }
            if b == b'?' {
                return Err(FlowErr::Syntax(
                    "Complex mapping keys are not supported".to_owned(),
                ));
            }
            let key = match b {
                b'"' => match self.parse_double_quoted()? {
                    YamlValue::String(s) => s,
                    _ => unreachable!(),
                },
                b'\'' => match self.parse_single_quoted()? {
                    YamlValue::String(s) => s,
                    _ => unreachable!(),
                },
                b'*' => return Err(FlowErr::Alias),
                b'&' | b'!' => {
                    return Err(FlowErr::Syntax(
                        "YAML anchors and explicit tags are not supported".to_owned(),
                    ));
                }
                _ => match self.parse_plain(true)? {
                    YamlValue::String(s) => s,
                    YamlValue::Int(n) => n.to_string(),
                    YamlValue::Float(f) => f.to_string(),
                    YamlValue::Bool(b) => b.to_string(),
                    YamlValue::Null => "null".to_owned(),
                    _ => {
                        return Err(FlowErr::Syntax(
                            "Flow mapping keys must be scalar strings".to_owned(),
                        ));
                    }
                },
            };
            if key == "<<" {
                return Err(FlowErr::Syntax(
                    "YAML merge keys (`<<`) are not supported".to_owned(),
                ));
            }
            if !seen.insert(key.clone()) {
                return Err(FlowErr::Syntax(format!("Map keys must be unique: {key}")));
            }
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b':') => {
                    self.pos += 1;
                }
                None => return Err(FlowErr::Eof),
                Some(_) => {
                    return Err(FlowErr::Syntax("Expected ':' in flow mapping".to_owned()));
                }
            }
            self.skip_ws_and_comments();
            let val = match self.peek() {
                Some(b',' | b'}') => YamlValue::Null,
                None => return Err(FlowErr::Eof),
                Some(_) => self.parse_value()?,
            };
            entries.push((key, val));
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(YamlValue::Map(entries));
                }
                None => return Err(FlowErr::Eof),
                Some(_) => {
                    return Err(FlowErr::Syntax(
                        "Expected ',' or '}' in flow mapping".to_owned(),
                    ));
                }
            }
        }
    }

    fn parse_double_quoted(&mut self) -> Result<YamlValue, FlowErr> {
        let slice = &self.src[self.pos..];
        match decode_double_quoted(slice) {
            Ok((val, trailing)) => {
                self.pos = self.src.len() - trailing.len();
                Ok(YamlValue::String(val))
            }
            Err(QuoteErr::Unterminated) => Err(FlowErr::Eof),
            Err(QuoteErr::Syntax(msg)) => Err(FlowErr::Syntax(msg)),
        }
    }

    fn parse_single_quoted(&mut self) -> Result<YamlValue, FlowErr> {
        let slice = &self.src[self.pos..];
        match decode_single_quoted(slice) {
            Ok((val, trailing)) => {
                self.pos = self.src.len() - trailing.len();
                Ok(YamlValue::String(val))
            }
            Err(QuoteErr::Unterminated) => Err(FlowErr::Eof),
            Err(QuoteErr::Syntax(msg)) => Err(FlowErr::Syntax(msg)),
        }
    }

    fn parse_plain(&mut self, is_key: bool) -> Result<YamlValue, FlowErr> {
        let start = self.pos;
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            if matches!(b, b',' | b'[' | b']' | b'{' | b'}') {
                break;
            }
            if b == b':'
                && (is_key
                    || self.pos + 1 == bytes.len()
                    || matches!(
                        bytes[self.pos + 1],
                        b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}'
                    ))
            {
                break;
            }
            if b == b'#'
                && self.pos > start
                && matches!(bytes[self.pos - 1], b' ' | b'\t' | b'\n' | b'\r')
            {
                break;
            }
            self.pos += 1;
        }
        let raw = self.src[start..self.pos].trim();
        if raw.contains('\n') {
            let folded = raw
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            return Ok(resolve_plain_scalar(&folded));
        }
        Ok(resolve_plain_scalar(raw))
    }
}
