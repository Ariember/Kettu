//! Markdown boundaries shared by conversation and side chat exports.
use crate::ui::Theme;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
use std::collections::{HashMap, HashSet};

pub(crate) fn one_line(text: &str) -> String {
    let mut words = text.split_whitespace();
    let first = words.next().unwrap_or_default();
    let mut chars = first
        .chars()
        .chain(words.flat_map(|word| std::iter::once(' ').chain(word.chars())));
    let mut line: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        line.pop();
        line.push('…');
    }
    line
}

pub(crate) fn code_span(text: &str) -> String {
    let line = text.replace("\r\n", " ").replace(
        [
            '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ],
        " ",
    );
    let runs: HashSet<_> = line
        .split(|ch| ch != '`')
        .filter(|run| !run.is_empty())
        .map(str::len)
        .collect();
    let ticks = "`".repeat((1..).find(|n| !runs.contains(n)).unwrap());
    let pad = if line.starts_with('`')
        || line.ends_with('`')
        || (line.starts_with(' ') && line.ends_with(' ') && !line.trim().is_empty())
    {
        " "
    } else {
        ""
    };
    format!("{ticks}{pad}{line}{pad}{ticks}")
}

pub(crate) fn attachment_line(names: &[String], t: Theme) -> String {
    let mut seen = HashMap::new();
    let mut line = String::new();
    for name in names.iter().filter(|name| !name.trim().is_empty()) {
        line.push_str(if line.is_empty() {
            t.tr("Attachments: ", "附件：")
        } else {
            ", "
        });
        let label = code_span(name);
        line.push_str(&label);
        let count = seen.entry(label).or_insert(0);
        *count += 1;
        if *count > 1 {
            line.push_str(&format!(" ({count})"));
        }
    }
    line
}

fn without_outer_blank_lines(text: &str) -> &str {
    let before = text.len() - text.trim_start().len();
    if before == text.len() {
        return "";
    }
    let first = text[..before].rfind(['\r', '\n']).map_or(0, |i| i + 1);
    let end = text.trim_end().len();
    let last = text[end..]
        .find(['\r', '\n'])
        .map_or(text.len(), |i| end + i);
    &text[first..last]
}

fn html_closer(block: &str) -> Option<String> {
    for (start, end) in [
        ("<!--", "-->"),
        ("<?", "?>"),
        ("<![CDATA[", "]]>"),
        ("<!", ">"),
    ] {
        if block.starts_with(start) {
            return (!block.contains(end)).then(|| end.to_owned());
        }
    }
    let tag = block
        .strip_prefix('<')?
        .split([' ', '\t', '\n', '>'])
        .next()?;
    let raw = ["script", "pre", "style", "textarea"];
    if !raw.iter().any(|name| tag.eq_ignore_ascii_case(name)) {
        return None;
    }
    let closed = block.split("</").skip(1).any(|end| {
        end.split_once('>')
            .is_some_and(|(tag, _)| raw.iter().any(|name| tag.eq_ignore_ascii_case(name)))
    });
    (!closed).then(|| format!("</{tag}>"))
}

fn trailing_closer(text: &str) -> Option<String> {
    let mut inside_item = false;
    for (event, range) in Parser::new(text).into_offset_iter() {
        if range.end != text.len() {
            continue;
        }
        let block = &text[range.start..];
        let marker = match event {
            Event::Start(Tag::Item) => {
                inside_item = true;
                continue;
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                let mark = block.as_bytes()[0];
                let width = block.bytes().take_while(|&b| b == mark).count();
                &block[..width]
            }
            Event::Start(Tag::HtmlBlock) => &html_closer(block)?,
            _ => continue,
        };
        // Preserve quote markers and the indentation of list items on the closing line.
        let line = text[..range.start].rsplit('\n').next().unwrap_or_default();
        let prefix = if !inside_item && line.trim().is_empty() {
            String::new()
        } else {
            line.replace(|ch| !matches!(ch, '>' | '\t' | ' '), " ")
        };
        return Some(format!("{prefix}{marker}"));
    }
    None
}

pub(crate) fn message_markdown(text: &str) -> String {
    let mut body = without_outer_blank_lines(text).to_owned();
    if !body.contains("```") && !body.contains("~~~") && !body.contains('<') {
        return body;
    }
    // A closed fence ends before its final newline. An open one consumes it at EOF.
    body.push('\n');
    let close = if body.contains('\r') {
        trailing_closer(&body.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        trailing_closer(&body)
    };
    if let Some(close) = close {
        body.push_str(&close);
    } else {
        body.pop();
    }
    body
}

pub(crate) fn append_block(out: &mut String, block: &str) {
    if block.is_empty() {
        return;
    }
    if !out.is_empty() {
        let separate = block.starts_with([' ', '\t']) && {
            let previous = out.rsplit("\n\n").next().unwrap_or_default();
            Parser::new(previous)
                .into_offset_iter()
                .any(|(event, range)| {
                    range.end == previous.len()
                        && matches!(
                            event,
                            Event::Start(Tag::Item | Tag::CodeBlock(CodeBlockKind::Indented))
                        )
                })
        };
        out.push_str(if separate { "\n\n<!-- -->\n\n" } else { "\n\n" });
    }
    out.push_str(block);
}

fn without_thinking(mut text: &str) -> &str {
    const OPEN: &str = "<thinking>";
    const CLOSE: &str = "</thinking>";
    loop {
        let body = without_outer_blank_lines(text);
        let tag = body.trim_start_matches(' ');
        if body.len() - tag.len() > 3
            || !tag
                .get(..OPEN.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(OPEN))
        {
            return body;
        }
        let Some((at, _)) = tag.match_indices('<').find(|(at, _)| {
            tag.get(*at..*at + CLOSE.len())
                .is_some_and(|end| end.eq_ignore_ascii_case(CLOSE))
        }) else {
            return "";
        };
        text = tag[at + CLOSE.len()..].trim_start_matches([' ', '\t']);
    }
}

pub(crate) fn assistant_markdown(text: &str) -> String {
    message_markdown(&super::reply_cards::as_markdown(without_thinking(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_spans_hold_backticks_and_unicode_line_breaks() {
        assert_eq!(code_span("`a``\r\nb\u{2028}c"), "``` `a`` b c ```");
        assert_eq!(code_span(" file "), "`  file  `");
        assert_eq!(
            one_line(&"图".repeat(201)),
            format!("{}…", "图".repeat(199))
        );
    }

    #[test]
    fn message_boundaries_close_only_unfinished_blocks() {
        for (source, expected) in [
            (" \r\n    code  \n\n", "    code  "),
            ("````rs\n```", "````rs\n```\n````"),
            ("~~~\ncode\n~~~~", "~~~\ncode\n~~~~"),
            ("> - ```rs\n>   code", "> - ```rs\n>   code\n>   ```"),
            ("<!-- hide", "<!-- hide\n-->"),
            ("<?php\necho", "<?php\necho\n?>"),
            ("<![CDATA[\ntext", "<![CDATA[\ntext\n]]>"),
            ("<pre>\r\nraw", "<pre>\r\nraw\n</pre>"),
            ("<pre>done</pre>", "<pre>done</pre>"),
            ("<div>\n```\n</div>", "<div>\n```\n</div>"),
            ("- ```\n  a\n\nafter", "- ```\n  a\n\nafter"),
            ("  ```\n  a", "  ```\n  a\n```"),
            ("- item\n\n  ```\n  a", "- item\n\n  ```\n  a\n  ```"),
            ("> 1. ~~~\n>    a", "> 1. ~~~\n>    a\n>    ~~~"),
            ("```\r\na", "```\r\na\n```"),
            ("``` not `a` fence", "``` not `a` fence"),
            ("    ```rs", "    ```rs"),
            ("paragraph ```", "paragraph ```"),
            ("   ", ""),
        ] {
            assert_eq!(message_markdown(source), expected, "{source:?}");
        }
        let mut blocks = "- First".to_owned();
        append_block(&mut blocks, "    second");
        append_block(&mut blocks, "    third");
        assert_eq!(
            blocks,
            "- First\n\n<!-- -->\n\n    second\n\n<!-- -->\n\n    third"
        );
    }

    #[test]
    fn private_thinking_stays_out_of_replies_including_streaming_tails() {
        assert_eq!(
            assistant_markdown(" <ThInKiNg>private</thinking>\n\n    code"),
            "    code"
        );
        assert_eq!(assistant_markdown("<thinking>private"), "");
        assert_eq!(
            assistant_markdown("<thinking>one</thinking><thinking>two"),
            ""
        );
        let example = "```xml\n<thinking>example</thinking>\n```";
        assert_eq!(assistant_markdown(example), example);
        assert_eq!(message_markdown("<thinking>question"), "<thinking>question");
    }
}
