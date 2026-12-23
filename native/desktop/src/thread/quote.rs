//! Blockquote formatting and draft merging for quoting thread passages into the
//! active composer without overwriting existing drafts or attachments.

/// Normalize line endings, collapse excessive blank lines, and trim outer
/// whitespace while preserving internal indentation and non-ASCII text.
pub(crate) fn normalize_quote_text(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut consecutive_newlines = 0usize;

    while let Some(ch) = chars.next() {
        let ch = if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            '\n'
        } else {
            ch
        };

        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                normalized.push('\n');
            }
        } else {
            consecutive_newlines = 0;
            normalized.push(ch);
        }
    }

    normalized.trim().to_owned()
}

/// Single-line collapsed summary shown inside a compact quote chip.
pub(crate) fn quote_summary(raw: &str) -> String {
    let normalized = normalize_quote_text(raw);
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Number of non-empty normalized lines in a quoted passage (`0` when blank).
pub(crate) fn quote_line_count(raw: &str) -> usize {
    let normalized = normalize_quote_text(raw);
    if normalized.is_empty() {
        0
    } else {
        normalized.split('\n').count()
    }
}

/// Format a passage as a standard Markdown blockquote without trailing blank
/// lines, returning `None` when the input is blank.
pub(crate) fn format_quote_block(raw: &str) -> Option<String> {
    let normalized = normalize_quote_text(raw);
    if normalized.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(normalized.len() + 16);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            out.push('>');
        } else {
            out.push_str("> ");
            out.push_str(line);
        }
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuoteDraftResult {
    Empty,
    TooLong,
    Merged(String),
}

/// Append a formatted blockquote to `existing` while preserving the existing
/// draft (including leading indentation and non-ASCII content) and leaving a
/// trailing blank line so the user can type immediately beneath the quote.
/// Counts UTF-16 code units before allocating when `max_utf16_units` is set.
pub(crate) fn merge_quote_into_draft(
    existing: &str,
    passage: &str,
    max_utf16_units: Option<usize>,
) -> QuoteDraftResult {
    let Some(block) = format_quote_block(passage) else {
        return QuoteDraftResult::Empty;
    };

    let (prefix, separator) = if existing.trim().is_empty() {
        ("", "")
    } else {
        (existing.trim_end_matches(['\r', '\n']), "\n\n")
    };
    let suffix = "\n\n";

    if let Some(limit) = max_utf16_units {
        let units = prefix.encode_utf16().count()
            + separator.len()
            + block.encode_utf16().count()
            + suffix.len();
        if units > limit {
            return QuoteDraftResult::TooLong;
        }
    }

    let mut merged =
        String::with_capacity(prefix.len() + separator.len() + block.len() + suffix.len());
    merged.push_str(prefix);
    merged.push_str(separator);
    merged.push_str(&block);
    merged.push_str(suffix);
    QuoteDraftResult::Merged(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_summary_collapses_multiline_whitespace_and_counts_lines() {
        assert_eq!(quote_summary("  \r\n\t "), "");
        assert_eq!(quote_line_count("  \r\n\t "), 0);

        let passage = "  第一行 🦊\r\n\r\n\r\n  second   line\n\tthird line  ";
        assert_eq!(quote_summary(passage), "第一行 🦊 second line third line");
        assert_eq!(quote_line_count(passage), 4);
    }
}
