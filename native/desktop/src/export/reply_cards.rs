//! Project reply cards as text and Markdown without exporting interactive app sources.
use super::markdown::{append_block, code_span};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use std::{borrow::Cow, collections::HashMap};

pub(super) fn as_markdown(text: &str) -> Cow<'_, str> {
    if (!text.contains("```") && !text.contains("~~~"))
        || !text.split(['\n', '\r']).any(|line| {
            let line = line.trim_start_matches(' ');
            (line.starts_with("```") || line.starts_with("~~~"))
                && line
                    .trim_start_matches(['`', '~'])
                    .split_whitespace()
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("ui"))
        })
    {
        return Cow::Borrowed(text);
    }
    if text.contains('\r') {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        return Cow::Owned(as_markdown(&normalized).into_owned());
    }
    let mut events = Parser::new(text).into_offset_iter();
    let mut copied = 0;
    let mut result = String::new();
    while let Some((event, range)) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
            continue;
        };
        let mut words = info.split_whitespace();
        if !words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("ui"))
        {
            continue;
        }
        let indent = text[..range.start].rsplit('\n').next().unwrap_or_default();
        if !indent.trim().is_empty() || indent.len() > 3 {
            continue;
        }
        let mut source = String::new();
        for (event, _) in events.by_ref() {
            match event {
                Event::Text(chunk) => source.push_str(&chunk),
                Event::End(TagEnd::CodeBlock) => break,
                _ => (),
            }
        }
        let kind = words
            .next()
            .unwrap_or_default()
            .trim_start_matches('@')
            .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-' | '/'))
            .next()
            .unwrap_or_default();
        result.push_str(&text[copied..range.start - indent.len()]);
        result.push_str(&card(&kind.to_ascii_lowercase(), &source));
        copied = range.end;
    }
    if copied == 0 {
        Cow::Borrowed(text)
    } else {
        result.push_str(&text[copied..]);
        Cow::Owned(result)
    }
}

fn table_or_text(lines: &[&str]) -> String {
    let mut rows = lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| line.starts_with('|') || line.contains(" | "))
        .filter(|line| !line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')));
    let Some(header) = rows.next() else {
        return lines.join("\n");
    };
    let mut table = String::from(header);
    let columns = header
        .trim_matches('|')
        .replace("\\|", "")
        .split('|')
        .count();
    table.push_str("\n|");
    table.push_str(&"---|".repeat(columns));
    for row in rows {
        table.push('\n');
        table.push_str(row);
    }
    table
}

fn card(kind: &str, source: &str) -> String {
    let raw = matches!(kind, "code" | "draft" | "app");
    let mut fields = HashMap::new();
    let mut content = Vec::new();
    let mut in_header = true;
    for line in source.lines() {
        if (!raw || in_header)
            && let Some((name, value)) = line.split_once(':')
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphabetic())
        {
            let key = name.to_ascii_lowercase();
            if !raw
                || matches!(
                    key.as_str(),
                    "title"
                        | "note"
                        | "file"
                        | "lang"
                        | "language"
                        | "to"
                        | "cc"
                        | "subject"
                        | "kind"
                        | "submit"
                        | "tone"
                        | "height"
                        | "src"
                )
            {
                fields.insert(key, value.trim().trim_matches('"'));
                continue;
            }
        }
        if kind == "app" {
            break;
        }
        if raw
            && in_header
            && (line.trim().is_empty()
                || (line.trim().len() >= 3 && line.trim().bytes().all(|b| b == b'-')))
        {
            in_header = false;
            continue;
        }
        in_header = false;
        content.push(line);
    }
    let mut result = String::new();
    if let Some(title) = fields.get("title").or_else(|| fields.get("question"))
        && !title.is_empty()
    {
        result.push_str(&format!("**{title}**"));
    }
    match kind {
        "app" => (),
        "code" => {
            let notes = content
                .iter()
                .position(|line| line.starts_with('|'))
                .unwrap_or(content.len());
            let source = content[..notes].join("\n");
            let body = source.trim_start_matches('\n').trim_end();
            if !body.is_empty() {
                if let Some(file) = fields.get("file") {
                    append_block(&mut result, &code_span(file));
                }
                let lang = fields
                    .get("lang")
                    .or_else(|| fields.get("language"))
                    .copied()
                    .filter(|lang| !lang.contains('`'))
                    .unwrap_or_default();
                let longest = body.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(3.max(longest + 1));
                append_block(&mut result, &format!("{fence}{lang}\n{body}\n{fence}"));
            }
            append_block(&mut result, &table_or_text(&content[notes..]));
        }
        "draft" => {
            let recipients = ["To", "Cc", "Subject"]
                .into_iter()
                .filter_map(|label| {
                    fields
                        .get(&label.to_ascii_lowercase())
                        .map(|value| format!("{label}: {value}"))
                })
                .collect::<Vec<_>>()
                .join("  \n");
            append_block(&mut result, &recipients);
            append_block(&mut result, content.join("\n").trim());
        }
        _ => append_block(&mut result, &table_or_text(&content)),
    }
    if let Some(note) = fields.get("note") {
        append_block(&mut result, note);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::assistant_markdown;

    #[test]
    fn keeps_visible_card_content_and_omits_settings_and_app_source() {
        let text = "Before\n\n```ui stats\ntitle: Report\nkind: bar\n| Key | Value |\n| a | 2 |\n```\n\n~~~UI app\ntitle: Preview\nsrc: local\n---\n<script>private()";
        assert_eq!(
            assistant_markdown(text),
            "Before\n\n**Report**\n\n| Key | Value |\n|---|---|\n| a | 2 |\n\n**Preview**"
        );
        assert_eq!(assistant_markdown("```ui app\n<html>hidden"), "");
        assert_eq!(
            assistant_markdown("```UI @app:\rtitle: Demo\r---\r<script>hidden"),
            "**Demo**"
        );
        assert_eq!(
            assistant_markdown("  ```ui app\r\nsrc: hidden\r\n---\r\ntitle: hidden"),
            ""
        );
        assert_eq!(
            assistant_markdown("~~~ui steps\n- [x] Done\n- [ ] Next"),
            "- [x] Done\n- [ ] Next"
        );
    }

    #[test]
    fn code_and_draft_cards_preserve_text_and_leave_fenced_examples_alone() {
        let code = "~~~~ui code\nfile: main.rs\nlang: rs\n---\n    let s = \"```\";\n~~~~";
        assert_eq!(
            assistant_markdown(code),
            "`main.rs`\n\n````rs\n    let s = \"```\";\n````"
        );
        let draft = "```ui draft\nto: Team\nsubject: Update\n\nHello\n```";
        assert_eq!(
            assistant_markdown(draft),
            "To: Team  \nSubject: Update\n\nHello"
        );
        let example = format!("````markdown\n{draft}\n````");
        assert_eq!(assistant_markdown(&example), example);
    }
}
