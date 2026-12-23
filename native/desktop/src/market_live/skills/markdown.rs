//! Cached Markdown parser and safe documentation link renderer for Marketplace Skills.
//! Parses `SKILL.md` and community `about` off the GPUI render path, preserves multilingual text
//! and emoji, strips embedded credentials/tokens from URLs without logging them, and renders
//! blocks in progressive batches so large 256 KiB documents never stall layout.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, FontStyle, FontWeight, HighlightStyle, SharedString, StrikethroughStyle,
    StyledText, div, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use url::Url;

use crate::ui::{Theme, col, icon, row};

pub(crate) const INITIAL_VISIBLE_BLOCKS: usize = 60;
pub(crate) const BLOCK_BATCH_STEP: usize = 80;
const SCROLLABLE_CODE_BLOCK_LINES: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MdSpanStyle {
    pub(crate) range: Range<usize>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) strike: bool,
    pub(crate) code: bool,
    pub(crate) link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SafeDocLink {
    pub(crate) label: String,
    pub(crate) url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MdRichText {
    pub(crate) text: String,
    pub(crate) spans: Vec<MdSpanStyle>,
    pub(crate) links: Vec<SafeDocLink>,
}

impl MdRichText {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    fn push_segment(
        &mut self,
        segment: &str,
        bold: bool,
        italic: bool,
        strike: bool,
        code: bool,
        link: bool,
    ) {
        if segment.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(segment);
        let end = self.text.len();
        if bold || italic || strike || code || link {
            self.spans.push(MdSpanStyle {
                range: start..end,
                bold,
                italic,
                strike,
                code,
                link,
            });
        }
    }

    fn push_link(&mut self, label: String, url: String) {
        if self.links.iter().any(|existing| existing.url == url) {
            return;
        }
        let clean_label = if label.trim().is_empty() {
            url.clone()
        } else {
            label.trim().to_owned()
        };
        self.links.push(SafeDocLink {
            label: clean_label,
            url,
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SkillMdBlock {
    Heading {
        level: u8,
        content: MdRichText,
    },
    Paragraph {
        content: MdRichText,
    },
    Quote {
        content: MdRichText,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    ListItem {
        depth: u8,
        ordered: Option<u64>,
        checked: Option<bool>,
        content: MdRichText,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Rule,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CachedSkillMarkdown {
    pub(crate) blocks: Vec<SkillMdBlock>,
    pub(crate) visible_blocks: usize,
}

impl CachedSkillMarkdown {
    pub(crate) fn parse(markdown: &str) -> Self {
        let blocks = parse_skill_markdown(markdown);
        Self {
            visible_blocks: INITIAL_VISIBLE_BLOCKS.min(blocks.len()),
            blocks,
        }
    }

    pub(crate) fn reparse_preserving_visible(&mut self, markdown: &str, reveal_more: bool) {
        let prev_visible = self.visible_blocks.max(INITIAL_VISIBLE_BLOCKS);
        let blocks = parse_skill_markdown(markdown);
        let target = if reveal_more {
            prev_visible.saturating_add(BLOCK_BATCH_STEP)
        } else {
            prev_visible
        };
        self.visible_blocks = target.min(blocks.len());
        self.blocks = blocks;
    }

    pub(crate) fn show_more(&mut self) {
        self.visible_blocks = self
            .visible_blocks
            .saturating_add(BLOCK_BATCH_STEP)
            .min(self.blocks.len());
    }

    pub(crate) fn remaining_blocks(&self) -> usize {
        self.blocks.len().saturating_sub(self.visible_blocks)
    }
}

fn is_sensitive_param_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "access_token"
            | "access-token"
            | "id_token"
            | "id-token"
            | "refresh_token"
            | "refresh-token"
            | "auth"
            | "auth_token"
            | "auth-token"
            | "api_key"
            | "api-key"
            | "apikey"
            | "key"
            | "secret"
            | "client_secret"
            | "client-secret"
            | "password"
            | "passwd"
            | "pwd"
            | "sig"
            | "signature"
            | "x-amz-security-token"
            | "x-amz-signature"
            | "x-amz-credential"
            | "sas"
            | "private_token"
            | "private-token"
            | "oauth_token"
            | "oauth-token"
            | "gh_token"
            | "gh-token"
            | "pat"
            | "jwt"
            | "bearer"
            | "session_id"
            | "session-id"
            | "credential"
    )
}

fn looks_like_secret_value(value: &str) -> bool {
    if value.starts_with("ghp_")
        || value.starts_with("gho_")
        || value.starts_with("ghu_")
        || value.starts_with("ghs_")
        || value.starts_with("ghr_")
    {
        return value.len() >= 20;
    }
    if value.starts_with("github_pat_") {
        return value.len() >= 24;
    }
    if value.starts_with("sk-") {
        return value.len() >= 19;
    }
    if (value.starts_with("AKIA") || value.starts_with("ASIA")) && value.len() == 20 {
        return value.bytes().all(|b| b.is_ascii_alphanumeric());
    }
    if value.starts_with("eyJ") {
        let mut parts = value.split('.');
        return matches!(
            (parts.next(), parts.next(), parts.next(), parts.next()),
            (Some(a), Some(b), Some(c), None)
                if a.len() >= 11 && b.len() >= 11 && c.len() >= 8 && b.starts_with("eyJ")
        );
    }
    false
}

/// Validates and scrubs a documentation link from Markdown.
/// Allows only `http://` and `https://`, strips userinfo credentials and sensitive query/fragment
/// parameters, and preserves normal documentation paths, benign query params, and section anchors.
pub(crate) fn sanitize_doc_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2_048 {
        return None;
    }
    let mut parsed = Url::parse(trimmed).ok()?;
    match parsed.scheme() {
        "https" | "http" => {}
        _ => return None,
    }
    parsed.host_str()?;
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);

    if parsed.query().is_some() {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, v)| !is_sensitive_param_key(k) && !looks_like_secret_value(v))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept.is_empty() {
            parsed.set_query(None);
        } else {
            let mut pairs = parsed.query_pairs_mut();
            pairs.clear();
            for (k, v) in kept {
                pairs.append_pair(&k, &v);
            }
        }
    }

    if let Some(frag) = parsed.fragment().map(str::to_owned) {
        if frag.contains('=') {
            let kept: Vec<&str> = frag
                .split('&')
                .filter(|part| {
                    let mut kv = part.splitn(2, '=');
                    let k = kv.next().unwrap_or("");
                    let v = kv.next().unwrap_or("");
                    !is_sensitive_param_key(k) && !looks_like_secret_value(v)
                })
                .collect();
            if kept.is_empty() {
                parsed.set_fragment(None);
            } else {
                parsed.set_fragment(Some(&kept.join("&")));
            }
        } else if looks_like_secret_value(&frag) {
            parsed.set_fragment(None);
        }
    }

    Some(parsed.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Paragraph,
    Heading(u8),
    Quote,
    ListItem {
        depth: u8,
        ordered: Option<u64>,
        checked: Option<bool>,
    },
}

pub(crate) fn parse_skill_markdown(markdown: &str) -> Vec<SkillMdBlock> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let mut blocks: Vec<SkillMdBlock> = Vec::new();
    let mut active_kind: Option<ContainerKind> = None;
    let mut active_text = MdRichText::default();

    let mut quote_depth: usize = 0;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut in_code_block = false;
    let mut code_lang: Option<String> = None;
    let mut code_buf = String::new();

    let mut in_table = false;
    let mut in_table_head = false;
    let mut in_table_cell = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut link_url: Option<String> = None;
    let mut link_label = String::new();

    let flush_active = |blocks: &mut Vec<SkillMdBlock>,
                        active_kind: &mut Option<ContainerKind>,
                        active_text: &mut MdRichText| {
        let Some(kind) = active_kind.take() else {
            return;
        };
        let content = std::mem::take(active_text);
        if content.is_empty() {
            return;
        }
        match kind {
            ContainerKind::Heading(level) => blocks.push(SkillMdBlock::Heading { level, content }),
            ContainerKind::Paragraph => blocks.push(SkillMdBlock::Paragraph { content }),
            ContainerKind::Quote => blocks.push(SkillMdBlock::Quote { content }),
            ContainerKind::ListItem {
                depth,
                ordered,
                checked,
            } => blocks.push(SkillMdBlock::ListItem {
                depth,
                ordered,
                checked,
                content,
            }),
        }
    };

    for event in Parser::new_ext(markdown, opts) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                let lvl = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                active_kind = Some(ContainerKind::Heading(lvl));
            }
            Event::End(TagEnd::Heading(_)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
            }
            Event::Start(Tag::Paragraph) => {
                if active_kind.is_none() {
                    active_kind = Some(if quote_depth > 0 {
                        ContainerKind::Quote
                    } else {
                        ContainerKind::Paragraph
                    });
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if matches!(
                    active_kind,
                    Some(ContainerKind::Paragraph | ContainerKind::Quote)
                ) {
                    flush_active(&mut blocks, &mut active_kind, &mut active_text);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                quote_depth = quote_depth.saturating_sub(1);
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                in_code_block = true;
                code_buf.clear();
                code_lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let lang = info.split_whitespace().next().unwrap_or("").trim();
                        (!lang.is_empty()).then(|| lang.to_owned())
                    }
                    CodeBlockKind::Indented => None,
                };
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                let code = std::mem::take(&mut code_buf)
                    .trim_end_matches('\n')
                    .to_owned();
                if !code.is_empty() {
                    blocks.push(SkillMdBlock::CodeBlock {
                        lang: code_lang.take(),
                        code,
                    });
                } else {
                    code_lang = None;
                }
            }
            Event::Start(Tag::List(start)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                list_stack.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                let depth = list_stack.len().saturating_sub(1).min(6) as u8;
                let ordered = list_stack.last_mut().and_then(|slot| {
                    let current = *slot;
                    *slot = current.map(|n| n.saturating_add(1));
                    current
                });
                active_kind = Some(ContainerKind::ListItem {
                    depth,
                    ordered,
                    checked: None,
                });
            }
            Event::End(TagEnd::Item) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
            }
            Event::TaskListMarker(done) => {
                if let Some(ContainerKind::ListItem { checked, .. }) = active_kind.as_mut() {
                    *checked = Some(done);
                }
            }
            Event::Start(Tag::Table(_)) => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                in_table = true;
                table_headers.clear();
                table_rows.clear();
            }
            Event::End(TagEnd::Table) => {
                in_table = false;
                if !table_headers.is_empty() || !table_rows.is_empty() {
                    blocks.push(SkillMdBlock::Table {
                        headers: std::mem::take(&mut table_headers),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
            }
            Event::Start(Tag::TableHead) => {
                in_table_head = true;
                current_row.clear();
            }
            Event::End(TagEnd::TableHead) => {
                in_table_head = false;
                table_headers = std::mem::take(&mut current_row);
            }
            Event::Start(Tag::TableRow) => {
                current_row.clear();
            }
            Event::End(TagEnd::TableRow) => {
                if !in_table_head {
                    table_rows.push(std::mem::take(&mut current_row));
                }
            }
            Event::Start(Tag::TableCell) => {
                in_table_cell = true;
                current_cell.clear();
            }
            Event::End(TagEnd::TableCell) => {
                in_table_cell = false;
                current_row.push(std::mem::take(&mut current_cell).trim().to_owned());
            }
            Event::Start(Tag::Strong) => bold = true,
            Event::End(TagEnd::Strong) => bold = false,
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Start(Tag::Strikethrough) => strike = true,
            Event::End(TagEnd::Strikethrough) => strike = false,
            Event::Start(Tag::Link { dest_url, .. }) => {
                link_url = sanitize_doc_url(&dest_url);
                link_label.clear();
            }
            Event::End(TagEnd::Link) => {
                if let Some(url) = link_url.take() {
                    active_text.push_link(std::mem::take(&mut link_label), url);
                } else {
                    link_label.clear();
                }
            }
            Event::Rule => {
                flush_active(&mut blocks, &mut active_kind, &mut active_text);
                blocks.push(SkillMdBlock::Rule);
            }
            Event::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else if in_table && in_table_cell {
                    current_cell.push_str(&t);
                } else {
                    if active_kind.is_none() {
                        active_kind = Some(if quote_depth > 0 {
                            ContainerKind::Quote
                        } else {
                            ContainerKind::Paragraph
                        });
                    }
                    let is_safe_link = link_url.is_some();
                    if is_safe_link {
                        link_label.push_str(&t);
                    }
                    active_text.push_segment(&t, bold, italic, strike, false, is_safe_link);
                }
            }
            Event::Code(c) => {
                if in_table && in_table_cell {
                    current_cell.push_str(&c);
                } else {
                    if active_kind.is_none() {
                        active_kind = Some(ContainerKind::Paragraph);
                    }
                    let is_safe_link = link_url.is_some();
                    if is_safe_link {
                        link_label.push_str(&c);
                    }
                    active_text.push_segment(&c, bold, italic, strike, true, is_safe_link);
                }
            }
            Event::SoftBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else if in_table && in_table_cell {
                    current_cell.push(' ');
                } else if active_kind.is_some() {
                    active_text.push_segment(" ", false, false, false, false, false);
                }
            }
            Event::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else if in_table && in_table_cell {
                    current_cell.push(' ');
                } else if active_kind.is_some() {
                    active_text.push_segment("\n", false, false, false, false, false);
                }
            }
            _ => {}
        }
    }

    flush_active(&mut blocks, &mut active_kind, &mut active_text);
    blocks
}

fn build_styled_text(content: &MdRichText, base_bold: Option<FontWeight>, t: Theme) -> StyledText {
    if content.spans.is_empty() && base_bold.is_none() {
        return StyledText::new(content.text.clone());
    }
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> =
        Vec::with_capacity(content.spans.len());
    for span in &content.spans {
        if span.range.start >= span.range.end || span.range.end > content.text.len() {
            continue;
        }
        let mut hs = HighlightStyle::default();
        if span.code {
            hs.color = Some(t.c("code-inline"));
            hs.background_color = Some(t.c("bg-code-inline"));
        } else if span.link {
            hs.color = Some(t.c("link"));
        } else if span.bold {
            hs.color = Some(t.c("shell-strong"));
        }
        if span.bold {
            hs.font_weight = Some(FontWeight::SEMIBOLD);
        } else if let Some(w) = base_bold {
            hs.font_weight = Some(w);
        }
        if span.italic {
            hs.font_style = Some(FontStyle::Italic);
        }
        if span.strike {
            hs.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(t.c("shell-muted")),
            });
        }
        if hs != HighlightStyle::default() {
            highlights.push((span.range.clone(), hs));
        }
    }
    StyledText::new(content.text.clone()).with_highlights(highlights)
}

fn render_link_bar(id_prefix: &str, block_idx: usize, links: &[SafeDocLink], t: Theme) -> Div {
    let mut bar = row().w_full().flex_wrap().gap(px(6.)).pt(px(2.));
    for (lidx, link) in links.iter().enumerate() {
        let target_url = link.url.clone();
        let display_label = link.label.clone();
        bar = bar.child(
            row()
                .id(SharedString::from(format!(
                    "{id_prefix}-link-{block_idx}-{lidx}"
                )))
                .max_w_full()
                .px(px(8.))
                .py(px(3.))
                .gap(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .hover(move |s| s.bg(t.c("bg-hover")))
                .child(icon("Link01Icon", 12., t.c("link")))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("link"))
                        .truncate()
                        .child(display_label),
                )
                .on_click(move |_, _, cx| {
                    cx.open_url(&target_url);
                }),
        );
    }
    bar
}

/// Renders a cached Markdown document's visible slice into GPUI elements.
pub(crate) fn render_cached_markdown(
    id_prefix: &'static str,
    doc: &CachedSkillMarkdown,
    t: Theme,
) -> Div {
    let shown = doc.visible_blocks.min(doc.blocks.len());
    let mut out = col().w_full().min_w_0().gap(px(8.));

    for (bidx, block) in doc.blocks[..shown].iter().enumerate() {
        let el: AnyElement = match block {
            SkillMdBlock::Heading { level, content } => {
                let size = match level {
                    1 => 17.5,
                    2 => 15.5,
                    3 => 14.0,
                    _ => 13.0,
                };
                let mut wrap = col().w_full().min_w_0().gap(px(4.)).mt(px(4.)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(size))
                        .line_height(px(size + 7.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-strong"))
                        .child(build_styled_text(content, Some(FontWeight::SEMIBOLD), t)),
                );
                if !content.links.is_empty() {
                    wrap = wrap.child(render_link_bar(id_prefix, bidx, &content.links, t));
                }
                wrap.into_any_element()
            }
            SkillMdBlock::Paragraph { content } => {
                let mut wrap = col().w_full().min_w_0().gap(px(4.)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(t.c("shell-text"))
                        .child(build_styled_text(content, None, t)),
                );
                if !content.links.is_empty() {
                    wrap = wrap.child(render_link_bar(id_prefix, bidx, &content.links, t));
                }
                wrap.into_any_element()
            }
            SkillMdBlock::Quote { content } => {
                let mut wrap = col()
                    .w_full()
                    .min_w_0()
                    .gap(px(4.))
                    .pl(px(12.))
                    .py(px(3.))
                    .border_l_2()
                    .border_color(t.c("border-strong"))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(19.5))
                            .text_color(t.c("shell-muted"))
                            .child(build_styled_text(content, None, t)),
                    );
                if !content.links.is_empty() {
                    wrap = wrap.child(render_link_bar(id_prefix, bidx, &content.links, t));
                }
                wrap.into_any_element()
            }
            SkillMdBlock::CodeBlock { lang, code } => {
                let line_count = code.lines().count();
                let mut block_col = col()
                    .w_full()
                    .min_w_0()
                    .p(px(10.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-subtle"));
                if let Some(language) = lang {
                    block_col = block_col.child(
                        div()
                            .text_size(px(10.5))
                            .font_family("JetBrains Mono")
                            .text_color(t.c("shell-faint"))
                            .child(language.clone()),
                    );
                }
                let code_el = div()
                    .id(SharedString::from(format!("{id_prefix}-code-{bidx}")))
                    .w_full()
                    .min_w_0()
                    .when(line_count > SCROLLABLE_CODE_BLOCK_LINES, |d| {
                        d.max_h(px(380.)).overflow_y_scroll()
                    })
                    .whitespace_normal()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-ink"))
                    .child(code.clone());
                block_col.child(code_el).into_any_element()
            }
            SkillMdBlock::ListItem {
                depth,
                ordered,
                checked,
                content,
            } => {
                let marker = if let Some(done) = checked {
                    if *done {
                        "[x]".to_owned()
                    } else {
                        "[ ]".to_owned()
                    }
                } else if let Some(num) = ordered {
                    format!("{num}.")
                } else {
                    "•".to_owned()
                };
                let mut body = col().flex_1().min_w_0().gap(px(4.)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(13.))
                        .line_height(px(19.5))
                        .text_color(t.c("shell-text"))
                        .child(build_styled_text(content, None, t)),
                );
                if !content.links.is_empty() {
                    body = body.child(render_link_bar(id_prefix, bidx, &content.links, t));
                }
                row()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .pl(px((*depth as f32) * 14.0))
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(marker),
                    )
                    .child(body)
                    .into_any_element()
            }
            SkillMdBlock::Table { headers, rows } => {
                let mut table = col()
                    .w_full()
                    .min_w_0()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .overflow_hidden();
                if !headers.is_empty() {
                    let mut hrow = row()
                        .w_full()
                        .bg(t.c("bg-subtle"))
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(10.));
                    for cell in headers {
                        hrow = hrow.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(cell.clone()),
                        );
                    }
                    table = table.child(hrow);
                }
                for r in rows {
                    let mut drow = row()
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"));
                    for cell in r {
                        drow = drow.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.))
                                .text_color(t.c("shell-text"))
                                .child(cell.clone()),
                        );
                    }
                    table = table.child(drow);
                }
                table.into_any_element()
            }
            SkillMdBlock::Rule => div()
                .w_full()
                .h(px(1.))
                .my(px(4.))
                .bg(t.c("border-subtle"))
                .into_any_element(),
        };
        out = out.child(el);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_multilingual_emoji_and_safe_doc_links() {
        let md = r#"
# 🦊 中文技能指南 🚀

支持 **日本語**、한국어 与 `code_snippet`。查看 [官方文档](https://docs.anthropic.com/guide?lang=zh-CN#usage)。

- [x] 已完成步骤
- [ ] 待办步骤
"#;
        let parsed = CachedSkillMarkdown::parse(md);
        assert!(parsed.blocks.len() >= 4);
        match &parsed.blocks[0] {
            SkillMdBlock::Heading { level, content } => {
                assert_eq!(*level, 1);
                assert!(content.text.contains("🦊 中文技能指南 🚀"));
            }
            other => panic!("expected heading, got {other:?}"),
        }
        match &parsed.blocks[1] {
            SkillMdBlock::Paragraph { content } => {
                assert!(content.text.contains("日本語"));
                assert!(content.text.contains("한국어"));
                assert_eq!(content.links.len(), 1);
                assert_eq!(
                    content.links[0].url,
                    "https://docs.anthropic.com/guide?lang=zh-CN#usage"
                );
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn scrubs_url_credentials_and_rejects_unsafe_schemes() {
        assert_eq!(
            sanitize_doc_url(
                "https://alice:s3cr3t@docs.example.com/ref?lang=en&access_token=tok_123&api_key=sk-12345678901234567890#section-1"
            ),
            Some("https://docs.example.com/ref?lang=en#section-1".to_owned())
        );
        assert_eq!(
            sanitize_doc_url("https://github.com/org/repo#access_token=abc&tab=readme"),
            Some("https://github.com/org/repo#tab=readme".to_owned())
        );
        assert_eq!(sanitize_doc_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_doc_url("file:///etc/passwd"), None);
        assert_eq!(sanitize_doc_url("data:text/html,hi"), None);

        let md = "[Bad](javascript:alert(1)) and [Secret](https://user:pw@example.com/docs?token=xyz&page=2)";
        let parsed = CachedSkillMarkdown::parse(md);
        match &parsed.blocks[0] {
            SkillMdBlock::Paragraph { content } => {
                assert_eq!(content.links.len(), 1);
                assert_eq!(content.links[0].url, "https://example.com/docs?page=2");
                assert!(!content.links[0].url.contains("pw"));
                assert!(!content.links[0].url.contains("xyz"));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn large_markdown_batches_visible_blocks_without_truncating() {
        let mut big = String::new();
        for i in 0..150 {
            big.push_str(&format!("Paragraph {i} with 🚀 emoji.\n\n"));
        }
        let mut doc = CachedSkillMarkdown::parse(&big);
        assert_eq!(doc.blocks.len(), 150);
        assert_eq!(doc.visible_blocks, INITIAL_VISIBLE_BLOCKS);
        assert_eq!(doc.remaining_blocks(), 150 - INITIAL_VISIBLE_BLOCKS);
        doc.show_more();
        assert_eq!(
            doc.visible_blocks,
            (INITIAL_VISIBLE_BLOCKS + BLOCK_BATCH_STEP).min(150)
        );
        doc.show_more();
        assert_eq!(doc.visible_blocks, 150);
        assert_eq!(doc.remaining_blocks(), 0);
    }
}
