//! Bridge between Kettu's workbench theme/settings and `kettu-markdown`.
//!
//! Caches parsed [`MarkdownDocument`] trees on the UI thread so scrolling, hover,
//! and resize repaints do not re-parse Markdown, LaTeX, or Mermaid blocks.

use super::widgets::MONO_FONT;
use crate::{
    Workbench,
    settings::themes::syntax_style,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, Hsla, MouseButton, Role, SharedString,
    div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use kettu_markdown::{
    MarkdownDocument, MarkdownTheme, MarkdownView, MermaidBlockView, MermaidDiagramView,
    MermaidTheme,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
};

const PARSE_CACHE_CAPACITY: usize = 16;

struct CachedDocument {
    hash: u64,
    source: String,
    document: Arc<MarkdownDocument>,
}

thread_local! {
    static PARSE_CACHE: RefCell<VecDeque<CachedDocument>> = const { RefCell::new(VecDeque::new()) };
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn preview_scope(project_index: usize, path: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    project_index.hash(&mut hasher);
    path.hash(&mut hasher);
    hasher.finish()
}

fn parse_cached(markdown: &str) -> Arc<MarkdownDocument> {
    let hash = hash_bytes(markdown.as_bytes());
    PARSE_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|entry| entry.hash == hash && entry.source == markdown)
            && let Some(entry) = entries.remove(pos)
        {
            let doc = entry.document.clone();
            entries.push_back(entry);
            return doc;
        }
        let document = Arc::new(MarkdownDocument::parse(markdown));
        if entries.len() >= PARSE_CACHE_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(CachedDocument {
            hash,
            source: markdown.to_owned(),
            document: document.clone(),
        });
        document
    })
}

/// Maps Kettu's active `--diagram-*` and surface tokens onto [`MermaidTheme`].
pub(crate) fn build_mermaid_theme(
    t: Theme,
    body_font: &str,
    mono_font: &str,
    canvas_bg: Hsla,
) -> MermaidTheme {
    kettu_markdown::i18n::set_language(t.zh);
    let mut m = if t.dark {
        MermaidTheme::dark()
    } else {
        MermaidTheme::light()
    };
    m.font_family = body_font.to_owned().into();
    m.mono_font_family = mono_font.to_owned().into();
    m.canvas_bg = canvas_bg;
    m.title_text = t.c("text-primary");
    m.node_bg = t.c("diagram-primary-bg");
    m.node_border = t.c("diagram-primary-border");
    m.node_text = t.c("text-primary");
    m.decision_bg = t.c("diagram-amber-fill");
    m.decision_border = t.c("diagram-amber-line");
    m.cylinder_bg = t.c("diagram-green-fill");
    m.cylinder_border = t.c("diagram-green-line");
    m.subgraph_bg = t.c("diagram-cluster-bg");
    m.subgraph_border = t.c("diagram-node-border");
    m.subgraph_title = t.c("text-secondary");
    m.header_accent_bg = t.c("diagram-blue-fill");
    m.edge_stroke = t.c("diagram-edge");
    m.edge_label_bg = canvas_bg;
    m.edge_label_border = t.c("diagram-node-border");
    m.edge_label_text = t.c("text-secondary");
    m.note_bg = t.c("diagram-amber-fill");
    m.note_border = t.c("diagram-amber-line");
    m.note_text = t.c("text-primary");
    m.seq_lifeline = t.c("diagram-edge");
    m.seq_activation_bg = t.c("diagram-primary-bg");
    m.seq_activation_border = t.c("diagram-primary-border");
    m.seq_block_bg = t.c("diagram-cluster-bg");
    m.seq_block_border = t.c("diagram-node-border");
    m.seq_block_badge_bg = t.c("diagram-blue-fill");
    m.seq_block_badge_text = t.c("diagram-primary-ink");
    m.start_end_fill = t.c("text-primary");
    m.grid_line = t.c("border-subtle");
    m.palette = [
        t.c("diagram-blue-line"),
        t.c("diagram-green-line"),
        t.c("diagram-violet-line"),
        t.c("diagram-amber-line"),
        t.c("diagram-red-line"),
        t.c("control-on"),
        t.c("merged"),
        t.c("diagram-gray-line"),
    ];
    m
}

pub(crate) fn base_theme(t: Theme, body_font: &str, mono_font: &str) -> MarkdownTheme {
    kettu_markdown::i18n::set_language(t.zh);
    let mut theme = MarkdownTheme::for_dark(t.dark)
        .with_bg(t.c("bg-surface"))
        .with_base_font_size(t.prose)
        .with_body_font_family(body_font.to_owned())
        .with_mono_font_family(mono_font.to_owned());

    #[cfg(not(target_os = "windows"))]
    {
        theme.math.math_font_family = gpui::SharedString::from("Source Serif 4");
    }

    theme.math.color = t.c("text-primary");
    theme.math.error_color = t.c("danger");
    theme.math.box_border = t.c("border-strong");
    theme
}

pub(crate) fn build_theme(t: Theme, body_font: &str, mono_font: &str) -> MarkdownTheme {
    let mut theme = base_theme(t, body_font, mono_font);
    theme.mermaid = build_mermaid_theme(t, body_font, mono_font, t.c("bg-surface"));

    theme.text_primary = t.c("text-primary");
    theme.text_heading = t.c("text-primary");
    theme.text_secondary = t.c("text-secondary");
    theme.text_muted = t.c("text-tertiary");
    theme.border = t.c("border-subtle");
    theme.border_subtle = t.c("border-subtle");
    theme.code_bg = t.c("bg-code-block");
    theme.code_border = t.c("border-subtle");
    theme.inline_code_bg = t.c("bg-subtle");
    theme.inline_code_border = t.c("border-subtle");
    theme.inline_code_text = t.c("text-primary");
    theme.blockquote_bg = t.c("bg-subtle");
    theme.blockquote_bar = t.c("border-strong");
    theme.blockquote_text = t.c("text-secondary");
    theme.table_header_bg = t.c("bg-subtle");
    theme.table_border = t.c("border-subtle");
    theme.checkbox_checked_bg = t.c("control-on");
    theme.checkbox_checked_fg = t.c("on-fill");
    theme.checkbox_border = t.c("border-strong");

    if let Some(color) = syntax_style(t, "editor").and_then(|s| s.color) {
        theme.syntax.plain = color;
    }
    if let Some(color) = syntax_style(t, "keyword").and_then(|s| s.color) {
        theme.syntax.keyword = color;
    }
    if let Some(color) = syntax_style(t, "type").and_then(|s| s.color) {
        theme.syntax.ty = color;
    }
    if let Some(color) = syntax_style(t, "function").and_then(|s| s.color) {
        theme.syntax.function = color;
    }
    if let Some(color) = syntax_style(t, "string").and_then(|s| s.color) {
        theme.syntax.string = color;
    }
    if let Some(color) = syntax_style(t, "number").and_then(|s| s.color) {
        theme.syntax.number = color;
    }
    if let Some(color) = syntax_style(t, "comment").and_then(|s| s.color) {
        theme.syntax.comment = color;
    }

    theme
}

pub(crate) struct FilePreviewOptions<'a> {
    pub scope: u64,
    pub body_font: &'a str,
    pub mono_font: &'a str,
    pub image_directory: Option<&'a Path>,
    pub image_root: Option<&'a Path>,
}

/// Renders a Markdown document for the sidebar Files preview with LaTeX, code highlighting,
/// tables, callouts, and Mermaid diagrams.
pub(crate) fn render_file_preview(
    markdown: &str,
    opts: FilePreviewOptions<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    render_file_preview_inner(markdown, opts, None, t, cx)
}

/// Renders a scrollable Markdown preview bound to a [`kettu_markdown::MarkdownScrollController`]
/// so in-file search (`Mod+F`) can scroll directly to the matching line/block.
pub(crate) fn render_file_preview_scrollable(
    markdown: &str,
    opts: FilePreviewOptions<'_>,
    scroll: &kettu_markdown::MarkdownScrollController,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    render_file_preview_inner(markdown, opts, Some(scroll.clone()), t, cx)
}

fn render_file_preview_inner(
    markdown: &str,
    opts: FilePreviewOptions<'_>,
    scroll: Option<kettu_markdown::MarkdownScrollController>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let doc = parse_cached(markdown);
    let theme = build_theme(t, opts.body_font, opts.mono_font);
    let workbench_link = cx.entity().downgrade();
    let workbench_copy = cx.entity().downgrade();

    let mut view = MarkdownView::new(("file-md-preview", opts.scope), &doc, &theme)
        .compact_padding(true)
        .scrollable(scroll.is_some())
        .mermaid_scope(opts.scope)
        .image_directory(opts.image_directory)
        .image_root(opts.image_root)
        .on_link(move |url, is_external, window, cx| {
            if is_external && let Some(entity) = workbench_link.upgrade() {
                entity.update(cx, |this, cx| {
                    this.request_link(&url, window, cx);
                });
            }
        })
        .on_copy_code(move |_, _, cx| {
            if let Some(entity) = workbench_copy.upgrade() {
                entity.update(cx, |this, cx| {
                    this.notice(this.theme.tr("Code copied", "已复制代码"), cx);
                });
            }
        });
    if let Some(ctrl) = scroll {
        view = view.scroll_controller(ctrl);
    }
    view.into_any_element()
}

/// Renders compact inline Markdown (with LaTeX, syntax highlighting, tables, and Mermaid)
/// for embedded surfaces such as side-chat answers and memory entries.
pub(crate) fn render_embedded(markdown: &str, t: Theme) -> Div {
    let doc = parse_cached(markdown);
    let theme = build_theme(t, "Inter", MONO_FONT);
    let scope = hash_bytes(markdown.as_bytes());
    let view = MarkdownView::new(("side-md", scope), &doc, &theme)
        .embedded(true)
        .mermaid_scope(scope)
        .into_any_element();
    div().w_full().min_w_0().child(view)
}

/// Renders a standalone `.mmd` / `.mermaid` file preview with native vector rendering,
/// fullscreen lightbox expansion, copy, and honest syntax-error fallback.
pub(crate) fn render_mermaid_file_preview(
    source: &str,
    scope: u64,
    file_title: &str,
    body_font: &str,
    mono_font: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (source_hash, parsed) =
        crate::thread::markdown::mermaid::parse_mermaid_cached(source, t.zh);
    match parsed {
        Ok(diagram) => {
            let mermaid_theme = build_mermaid_theme(t, body_font, mono_font, t.c("bg-surface"));
            let kind_label =
                crate::thread::markdown::mermaid::diagram_kind_label(diagram.kind(), t);
            let lightbox_title = if file_title.trim().is_empty() {
                crate::thread::markdown::mermaid::diagram_display_title(&diagram, t)
            } else {
                file_title.to_owned()
            };
            let source_shared: SharedString = source.to_owned().into();
            let expand_source = source_shared.clone();
            let expand_diagram = diagram.clone();
            let copy_source = source_shared.clone();
            let expand_label = t.tr("Open larger", "放大查看");
            let copy_label = t.tr("Copy Mermaid", "复制 Mermaid");

            let tool_btn = |id: &'static str, glyph: &'static str, label: &'static str| {
                row()
                    .id((id, scope))
                    .role(Role::Button)
                    .aria_label(label)
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon(glyph, 13.5, t.c("text-secondary")))
            };

            let top_bar = row()
                .w_full()
                .px(px(16.))
                .pt(px(12.))
                .pb(px(4.))
                .justify_between()
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("Flowchart01Icon", 13.5, t.c("text-secondary")))
                        .child(
                            div()
                                .px(px(7.))
                                .py(px(1.5))
                                .rounded(px(5.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(kind_label),
                        ),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(
                            tool_btn("file-mmd-expand", "ArrowExpand01Icon", expand_label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_mermaid_lightbox(
                                        lightbox_title.clone(),
                                        source_hash,
                                        expand_source.clone(),
                                        expand_diagram.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            tool_btn("file-mmd-copy", "Copy01Icon", copy_label).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_source.to_string(),
                                    ));
                                    this.notice(
                                        this.theme.tr("Mermaid copied", "已复制 Mermaid"),
                                        cx,
                                    );
                                }),
                            ),
                        ),
                );

            col()
                .w_full()
                .min_w_0()
                .child(top_bar)
                .child(
                    MermaidDiagramView::from_parsed(
                        ("file-mmd-diagram", scope),
                        source_hash,
                        diagram,
                        mermaid_theme,
                    )
                    .center_when_fits(true)
                    .padding(px(16.), px(10.), px(20.)),
                )
                .into_any_element()
        }
        Err(_) => {
            let theme = build_theme(t, body_font, mono_font);
            let wb_copy = cx.entity().downgrade();
            div()
                .w_full()
                .min_w_0()
                .p(px(16.))
                .child(
                    MermaidBlockView::new(("file-mmd-fallback", scope), source.to_owned(), &theme)
                        .state_scope(scope)
                        .on_copy(std::rc::Rc::new(move |_, _, cx| {
                            if let Some(entity) = wb_copy.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.notice(
                                        this.theme.tr("Mermaid copied", "已复制 Mermaid"),
                                        cx,
                                    );
                                });
                            }
                        })),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettu_markdown::{Block, Inline};

    #[test]
    fn parses_and_caches_latex_and_code_blocks() {
        let src = "# Formula\n\nInline $E = mc^2$ and display:\n\n$$\\int_0^1 x^2 \\, dx = \\frac{1}{3}$$\n\n```rust\nfn main() {}\n```\n";
        let first = parse_cached(src);
        let second = parse_cached(src);
        assert!(Arc::ptr_eq(&first, &second));

        assert!(first.blocks.iter().any(|block| matches!(
            block,
            Block::Paragraph { inlines, .. }
                if inlines.iter().any(|inline| matches!(inline, Inline::Math(tex) if tex == "E = mc^2"))
        )));
        assert!(first.blocks.iter().any(|block| matches!(
            block,
            Block::DisplayMath { latex, .. } if latex.contains("\\frac{1}{3}")
        )));
        assert!(first.blocks.iter().any(|block| matches!(
            block,
            Block::CodeBlock { language: Some(lang), .. } if lang == "rust"
        )));
    }
}
