//! Project reply cards as text and Markdown without exporting interactive app sources.
use super::markdown::{append_block, code_span};
use crate::reply_cards::{ReplyCard, meta, parse};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use std::borrow::Cow;

pub(crate) fn as_markdown(text: &str) -> Cow<'_, str> {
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
        let Some(name) = meta(&info) else { continue };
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
        result.push_str(&text[copied..range.start - indent.len()]);
        result.push_str(&markdown(&parse(name, &source, true)));
        copied = range.end;
    }
    if copied == 0 {
        Cow::Borrowed(text)
    } else {
        result.push_str(&text[copied..]);
        Cow::Owned(result)
    }
}

fn row(cells: &[String]) -> String {
    format!(
        "| {} |",
        cells
            .iter()
            .map(|s| s.replace('|', "\\|"))
            .collect::<Vec<_>>()
            .join(" | ")
    )
}

pub(crate) fn markdown(card: &ReplyCard) -> String {
    let mut result = String::new();
    if !card.title().is_empty() {
        result = format!("**{}**", card.title());
    }
    if card.kind == "code" && !card.raw.is_empty() {
        let file = card.option("file");
        if !file.is_empty() {
            append_block(&mut result, &code_span(file));
        }
        let lang = card
            .set
            .get("lang")
            .or_else(|| card.set.get("language"))
            .filter(|l| !l.contains('`'))
            .map_or("", String::as_str);
        let longest = card
            .raw
            .split(|ch| ch != '`')
            .map(str::len)
            .max()
            .unwrap_or_default();
        let fence = "`".repeat(3.max(longest + 1));
        append_block(
            &mut result,
            &format!("{fence}{lang}\n{}\n{fence}", card.raw),
        );
    }
    if card.kind == "draft" {
        let recipients = ["To", "Cc", "Subject"]
            .into_iter()
            .filter_map(|name| {
                card.set
                    .get(&name.to_lowercase())
                    .map(|val| format!("{name}: {val}"))
            })
            .collect::<Vec<_>>()
            .join("  \n");
        append_block(&mut result, &recipients);
        append_block(&mut result, card.raw.trim());
    }
    if matches!(card.kind.as_str(), "compare" | "gallery") {
        let paths = card
            .images()
            .map(code_span)
            .collect::<Vec<_>>()
            .join("  \n");
        if !paths.is_empty() {
            append_block(&mut result, &paths);
        }
    }
    if !card.rows.is_empty() {
        let mut lines = Vec::new();
        if card.head.iter().all(String::is_empty) {
            for (i, _) in card.rows.iter().enumerate() {
                let state = match card.cell(i, 1) {
                    "done" => "[x] ",
                    "waiting" => "[ ] ",
                    _ => "",
                };
                lines.push(format!("- {state}{}", card.cell(i, 0)));
            }
        } else {
            lines.push(row(&card.head));
            lines.push(format!("|{}", "---|".repeat(card.head.len())));
            lines.extend(card.rows.iter().map(|r| row(r)));
        }
        append_block(&mut result, &lines.join("\n"));
    } else if !card.text.is_empty() {
        append_block(&mut result, &card.text.join("\n"));
    }
    append_block(&mut result, card.option("note"));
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
    fn image_only_reply_cards_keep_their_paths_when_read_as_text() {
        for kind in ["compare", "gallery"] {
            let text = format!("```ui {kind}\ntitle: Update\nimages: old.png、 new.png\n```");
            assert_eq!(
                assistant_markdown(&text),
                "**Update**\n\n`old.png`  \n`new.png`"
            );
        }
        assert_eq!(assistant_markdown("```ui app\nimages: secret.png\n```"), "");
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
