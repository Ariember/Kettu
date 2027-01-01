//! Recognize LaTeX delimiters in prose without rewriting the Markdown source.

use std::ops::Range;

use kettu_markdown::CjkEmphasisPrepared;
use pulldown_cmark::{CowStr, Event, Options, Tag, TagEnd};

pub(super) fn events<'a>(
    source: &'a str,
    prepared: &'a CjkEmphasisPrepared<'_>,
    options: Options,
) -> impl Iterator<Item = (Event<'a>, Range<usize>)> {
    let mut parser = prepared.events(options);
    let mut output = Vec::new();
    if options.contains(Options::ENABLE_MATH) && (source.contains(r"\(") || source.contains(r"\["))
    {
        let mut open = None;
        let mut protected = 0;
        let mut quotes = 0;
        let mut emphasis = 0;
        for (event, range) in parser.by_ref() {
            match &event {
                Event::Start(Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. }) => {
                    protected += 1;
                    open = None;
                }
                Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image) => protected -= 1,
                Event::Start(Tag::BlockQuote(_)) => quotes += 1,
                Event::End(TagEnd::BlockQuote(_)) => quotes -= 1,
                Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough) => emphasis += 1,
                Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough) => {
                    emphasis -= 1;
                    if open.is_some_and(|(_, _, _, depth)| depth > emphasis) {
                        open = None;
                    }
                }
                // CommonMark starts a fresh text event just after an escaping backslash.
                // Its text may include the rest of the line after the closing delimiter.
                Event::Text(text) if protected == 0 && is_delimiter(source, range.start) => {
                    let marker = source.as_bytes()[range.start];
                    if matches!(marker, b'(' | b'[') {
                        let close = if marker == b'(' { b')' } else { b']' };
                        open = Some((output.len(), range.start - 1, close, emphasis));
                    } else if let Some((index, start, close, depth)) = open
                        && marker == close
                        && depth == emphasis
                    {
                        open = None;
                        let body = &source[start + 2..range.start - 1];
                        if !body.trim().is_empty() {
                            let latex = strip_quotes(body, quotes);
                            let math = if close == b')' {
                                Event::InlineMath(latex)
                            } else {
                                Event::DisplayMath(latex)
                            };
                            output.truncate(index);
                            output.push((math, start..range.start + 1));
                            if text.len() > 1 {
                                let suffix = range.start + 1..range.end;
                                output.push((Event::Text(source[suffix.clone()].into()), suffix));
                            }
                            continue;
                        }
                    }
                }
                Event::Text(_) | Event::InlineHtml(_) | Event::SoftBreak | Event::HardBreak => {}
                _ => open = None,
            }
            output.push((event, range));
        }
    }
    output.into_iter().chain(parser)
}

fn is_delimiter(source: &str, at: usize) -> bool {
    let bytes = source.as_bytes();
    matches!(bytes.get(at), Some(b'(' | b')' | b'[' | b']'))
        && bytes[..at]
            .iter()
            .rev()
            .take_while(|&&c| c == b'\\')
            .count()
            % 2
            == 1
}

fn strip_quotes(body: &str, depth: usize) -> CowStr<'_> {
    if depth == 0 || !body.contains('\n') {
        return body.into();
    }
    let mut lines = body.split_inclusive('\n');
    let mut result = lines.next().unwrap_or_default().to_owned();
    for mut line in lines {
        for _ in 0..depth {
            let Some(rest) = line.trim_start_matches([' ', '\t']).strip_prefix('>') else {
                break;
            };
            line = rest.strip_prefix(' ').unwrap_or(rest);
        }
        result.push_str(line);
    }
    result.into()
}

#[cfg(test)]
mod tests {
    use super::super::md_options;
    use super::*;

    #[test]
    fn keeps_original_math_ranges_and_following_prose() {
        let source = "用**（例）**说明：\\(\\omega=0\\) 处，\n\\[\n2\\omega_c<B\n\\]\n结束。";
        let prepared = CjkEmphasisPrepared::prepare(source);
        let items: Vec<_> = events(source, &prepared, md_options()).collect();
        assert!(items.iter().any(|(event, span)| {
            matches!(event, Event::InlineMath(s) if s.as_ref() == r"\omega=0")
                && &source[span.clone()] == r"\(\omega=0\)"
        }));
        assert!(items.iter().any(|(event, span)| {
            matches!(event, Event::Text(s) if s.as_ref() == " 处，")
                && &source[span.clone()] == " 处，"
        }));
        assert!(items.iter().any(|(event, span)| {
            matches!(event, Event::DisplayMath(s) if s.trim() == r"2\omega_c<B")
                && &source[span.clone()] == "\\[\n2\\omega_c<B\n\\]"
        }));
    }

    #[test]
    fn leaves_code_links_escapes_and_incomplete_input_untouched() {
        for source in [
            "$x$ and `\\(x\\)`",
            r"`\(a<B>c\)`",
            "~~~latex\n\\[x\\]\n~~~",
            "    \\[x\\]\n",
            r"[label](https://example.org/\(x\))",
            r"\\(x\\) and \\[y\\]",
            r"\(x + y",
            r"\(a `b` c\)",
            "\\[a\n\nb\\]",
            r"\[ \] and \(\)",
        ] {
            let prepared = CjkEmphasisPrepared::prepare(source);
            let expected = prepared.events(md_options());
            assert!(
                events(source, &prepared, md_options()).eq(expected),
                "{source}"
            );
        }
    }

    #[test]
    fn adjacent_formulas_retain_tex_subscripts_and_comparisons() {
        let source = r"\(a_{ij} + b_{ij}\)\(a<B>c\) and $x$";
        let prepared = CjkEmphasisPrepared::prepare(source);
        let formulas = events(source, &prepared, md_options())
            .filter_map(|(event, _)| match event {
                Event::InlineMath(body) => Some(body.into_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(formulas, ["a_{ij} + b_{ij}", "a<B>c", "x"]);
    }

    #[test]
    fn preserves_latex_escapes_and_strips_markdown_quote_prefixes() {
        let source = "> \\[\n> \\begin{aligned}\n> x &= 1 \\\\\n> y &= 2\n> \\end{aligned}\n> \\]";
        let prepared = CjkEmphasisPrepared::prepare(source);
        let latex = events(source, &prepared, md_options()).find_map(|(event, _)| match event {
            Event::DisplayMath(body) => Some(body),
            _ => None,
        });
        assert_eq!(
            latex.as_deref().map(str::trim),
            Some("\\begin{aligned}\nx &= 1 \\\\\ny &= 2\n\\end{aligned}"),
        );
    }
}
