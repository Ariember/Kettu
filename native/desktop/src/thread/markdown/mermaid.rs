//! Native GPUI Mermaid diagram rendering for conversation thread messages.
//!
//! Renders completed ```mermaid / ```mmd fences framelessly directly in the prose with
//! hover/focus-revealed Expand, Source, and Copy actions, while showing a quiet drawing
//! strip during streaming and an honest fallback when parsing fails.

use std::{
    cell::RefCell,
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use gpui::{
    App, ClipboardItem, Context, Div, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use kettu_markdown::{
    MermaidDiagram, MermaidDiagramKind, MermaidDiagramView, MermaidParseError, TokenKind,
    highlight_code, parse_mermaid,
};

use crate::{
    Workbench,
    panes::markdown::build_mermaid_theme,
    ui::{Theme, col, icon, row, test_target},
};

use super::{CodeBlockData, CopiedTarget, MarkdownRenderCtx, SynKind};

const MERMAID_PARSE_CACHE_CAPACITY: usize = 64;

struct CachedMermaid {
    hash: u64,
    zh: bool,
    source: String,
    result: Result<Arc<MermaidDiagram>, MermaidParseError>,
}

thread_local! {
    static MERMAID_PARSE_CACHE: RefCell<VecDeque<CachedMermaid>> =
        const { RefCell::new(VecDeque::new()) };
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.as_bytes().hash(&mut hasher);
    hasher.finish()
}

/// Returns `true` when a fenced code block declares Mermaid syntax.
pub(super) fn is_mermaid_fence(code: &CodeBlockData) -> bool {
    code.is_fenced && matches!(code.lang.as_str(), "mermaid" | "mmd")
}

/// Parses a Mermaid source string with a bounded thread-local LRU cache so frame repaints,
/// scrolling, and session switches avoid redundant parsing.
pub(crate) fn parse_mermaid_cached(
    code: &str,
    zh: bool,
) -> (u64, Result<Arc<MermaidDiagram>, MermaidParseError>) {
    kettu_markdown::i18n::set_language(zh);
    let hash = hash_str(code);
    MERMAID_PARSE_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|entry| entry.hash == hash && entry.zh == zh && entry.source == code)
            && let Some(entry) = entries.remove(pos)
        {
            let result = entry.result.clone();
            entries.push_back(entry);
            return (hash, result);
        }

        let result = parse_mermaid(code).map(Arc::new);
        if entries.len() >= MERMAID_PARSE_CACHE_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(CachedMermaid {
            hash,
            zh,
            source: code.to_owned(),
            result: result.clone(),
        });
        (hash, result)
    })
}

/// Localized concise name for a Mermaid diagram family.
pub(crate) fn diagram_kind_label(kind: MermaidDiagramKind, t: Theme) -> &'static str {
    match kind {
        MermaidDiagramKind::Flowchart => t.tr("Flowchart", "流程图"),
        MermaidDiagramKind::Sequence => t.tr("Sequence", "时序图"),
        MermaidDiagramKind::State => t.tr("State", "状态图"),
        MermaidDiagramKind::Class => t.tr("Class", "类图"),
        MermaidDiagramKind::Er => t.tr("ER Diagram", "ER 图"),
        MermaidDiagramKind::Pie => t.tr("Pie Chart", "饼图"),
        MermaidDiagramKind::Mindmap => t.tr("Mindmap", "思维导图"),
        MermaidDiagramKind::Gantt => t.tr("Gantt", "甘特图"),
    }
}

/// Human-friendly title for lightbox headers and save dialogs.
pub(crate) fn diagram_display_title(diagram: &MermaidDiagram, t: Theme) -> String {
    diagram
        .title()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| diagram_kind_label(diagram.kind(), t).to_owned())
}

/// Highlights Mermaid source lines using `kettu-markdown`'s Mermaid lexer so Source mode
/// renders with accurate keyword, string, comment, and arrow colors.
pub(super) fn highlight_mermaid_tokens(code: &str) -> Vec<(Range<usize>, SynKind)> {
    let lines = highlight_code(Some("mermaid"), code);
    let mut out = Vec::new();
    let mut line_start = 0usize;

    for (raw_line, hl_line) in code.split('\n').zip(lines.iter()) {
        let line_len = raw_line.len();
        for (range, token) in &hl_line.spans {
            let Some(kind) = map_token_kind(*token) else {
                continue;
            };
            let start = range.start.min(line_len);
            let end = range.end.min(line_len);
            if start < end {
                out.push(((line_start + start)..(line_start + end), kind));
            }
        }
        line_start = line_start.saturating_add(line_len + 1);
    }
    out
}

fn map_token_kind(kind: TokenKind) -> Option<SynKind> {
    match kind {
        TokenKind::Keyword => Some(SynKind::Keyword),
        TokenKind::Type | TokenKind::Tag | TokenKind::Property => Some(SynKind::TypeName),
        TokenKind::Function | TokenKind::MacroAttr | TokenKind::Operator => Some(SynKind::Function),
        TokenKind::String => Some(SynKind::StringLit),
        TokenKind::Number | TokenKind::Lifetime => Some(SynKind::Number),
        TokenKind::Comment => Some(SynKind::Comment),
        TokenKind::DiffAdd => Some(SynKind::DiffAdd),
        TokenKind::DiffDel => Some(SynKind::DiffDel),
        TokenKind::DiffHunk => Some(SynKind::DiffHunk),
        TokenKind::Plain | TokenKind::Punctuation => None,
    }
}

fn block_scope(key: (usize, usize, usize)) -> u64 {
    ((key.0 as u64) << 44) ^ ((key.1 as u64) << 16) ^ key.2 as u64
}

fn block_id_suffix(key: (usize, usize, usize)) -> u64 {
    ((key.1 as u64) << 16) | key.2 as u64
}

struct MermaidHoverState {
    hovered: bool,
    focus: FocusHandle,
}

#[derive(IntoElement)]
struct MermaidStageFrame {
    scope: u64,
    diagram: Div,
    tools: Div,
    pinned: bool,
    theme: Theme,
}

impl RenderOnce for MermaidStageFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.theme;
        let state = window.use_keyed_state(("mermaid-stage-hover", self.scope), cx, |_, cx| {
            MermaidHoverState {
                hovered: false,
                focus: cx.focus_handle().tab_stop(false),
            }
        });
        let (hovered, focus) = {
            let guard = state.read(cx);
            (guard.hovered, guard.focus.clone())
        };
        let shown = self.pinned
            || hovered
            || window.last_input_was_touch()
            || window.viewport_size().width < px(720.)
            || focus.contains_focused(window, cx);

        let tools = self
            .tools
            .track_focus(&focus)
            .opacity(if shown { 1.0 } else { 0.0 });

        let state_for_hover = state.clone();
        test_target(div(), "mermaid-diagram")
            .id(("mermaid-stage-area", self.scope))
            .relative()
            .w_full()
            .min_w_0()
            .on_hover(move |&over, _, cx| {
                state_for_hover.update(cx, |s, cx| {
                    if s.hovered != over {
                        s.hovered = over;
                        cx.notify();
                    }
                });
            })
            .child(self.diagram)
            .child(
                tools
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .p(px(2.))
                    .rounded(px(7.))
                    .bg(t.c("bg-app").opacity(0.92))
                    .border(px(0.5))
                    .border_color(t.c("border-subtle")),
            )
    }
}

/// Renders a quiet compact placeholder while a Mermaid fence is still streaming.
pub(super) fn render_mermaid_streaming_placeholder(
    key: (usize, usize, usize),
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    div().w_full().min_w_0().child(
        test_target(row(), "mermaid-drawing")
            .id(("mermaid-drawing", block_id_suffix(key)))
            .role(Role::Status)
            .w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(icon("Flowchart01Icon", 14.0, t.c("attention")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Drawing diagram…", "正在绘制流程图…")),
            )
            .child(render_mermaid_source_toggle_button(key, false, t, cx)),
    )
}

/// Renders a compact inline error bar when a completed Mermaid block fails to parse.
pub(super) fn render_mermaid_error_bar(
    key: (usize, usize, usize),
    error_message: &str,
    copy_btn: impl IntoElement,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let summary = t.tr("Could not draw this diagram.", "无法绘制这个图表。");
    let detail = error_message.trim();
    let label = if detail.is_empty() {
        summary.to_owned()
    } else {
        format!("{summary} {detail}")
    };

    div().w_full().min_w_0().child(
        test_target(row(), "mermaid-error")
            .id(("mermaid-error", block_id_suffix(key)))
            .role(Role::Status)
            .w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(icon("Alert02Icon", 14.0, t.c("warning")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(label),
            )
            .child(render_mermaid_source_toggle_button(key, false, t, cx))
            .child(copy_btn),
    )
}

/// Renders a quiet text button to toggle Source visibility during streaming or error fallback.
pub(super) fn render_mermaid_source_toggle_button(
    key: (usize, usize, usize),
    showing_source: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let label = if showing_source {
        t.tr("Hide source", "收起源码")
    } else {
        t.tr("Show source", "查看源码")
    };
    test_target(row(), "mermaid-source-toggle")
        .id(("mermaid-src-toggle", block_id_suffix(key)))
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .flex_none()
        .h(px(22. * t.ui_scale()))
        .px(px(8.))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-secondary"))
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_mermaid_source(key, cx);
        }))
        .child(label)
}

/// Renders the segmented Diagram / Source switch in a Mermaid block's Source-mode header.
pub(super) fn render_mermaid_source_switch(
    key: (usize, usize, usize),
    source_mode: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let id_base = block_id_suffix(key);
    let diagram_btn = div()
        .id(("mermaid-mode-diagram", id_base))
        .role(Role::Button)
        .aria_label(t.tr("Diagram", "图表"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .when(!source_mode, |d| {
            d.bg(t.c("bg-surface"))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(source_mode, |d| {
            d.text_color(t.c("text-secondary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.set_mermaid_source(key, false, cx);
        }))
        .child(t.tr("Diagram", "图表"));

    let source_btn = div()
        .id(("mermaid-mode-source", id_base))
        .role(Role::Button)
        .aria_label(t.tr("Source", "源码"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .when(source_mode, |d| {
            d.bg(t.c("bg-surface"))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!source_mode, |d| {
            d.text_color(t.c("text-secondary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.set_mermaid_source(key, true, cx);
        }))
        .child(t.tr("Source", "源码"));

    row()
        .flex_none()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(6.0))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(diagram_btn)
        .child(source_btn)
}

/// Renders an honest diagnostic footer beneath expanded Mermaid source after a parse error.
pub(super) fn render_mermaid_error_banner(error_message: &str, t: Theme) -> Div {
    let summary = t.tr("Could not draw this diagram.", "无法绘制这个图表。");
    let detail = error_message.trim();
    let text = if detail.is_empty() {
        summary.to_owned()
    } else {
        format!("{summary} {detail}")
    };
    row()
        .w_full()
        .min_w_0()
        .px(px(14.))
        .py(px(7.))
        .gap(px(6.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .child(icon("Alert02Icon", 13.0, t.c("warning")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(11.5))
                .line_height(px(16.5))
                .text_color(t.c("text-secondary"))
                .child(text),
        )
}

/// Renders a parsed Mermaid diagram framelessly inside the conversation thread with
/// hover/focus-revealed Expand, Source, and Copy actions.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_mermaid_diagram_stage(
    key: (usize, usize, usize),
    source_hash: u64,
    diagram: Arc<MermaidDiagram>,
    source: SharedString,
    is_copied: bool,
    rctx: &MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = rctx.theme;
    let scope = block_scope(key);
    let id_base = block_id_suffix(key);
    let mermaid_theme = build_mermaid_theme(
        t,
        rctx.settings.prose_family(),
        rctx.settings.code_family(),
        t.c("bg-app"),
    );

    let mut diagram_view = MermaidDiagramView::from_parsed(
        ("thread-mermaid", scope),
        source_hash,
        diagram.clone(),
        mermaid_theme,
    )
    .min_fit_scale(0.75)
    .center_when_fits(true)
    .padding(px(8.), px(10.), px(14.));
    if rctx.stage_width > 0.0 {
        diagram_view = diagram_view.fit_width(rctx.stage_width);
    }

    let action_btn = |id: &'static str, label: &'static str| {
        test_target(row(), id)
            .id((id, id_base))
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("thread-hover")))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .size(px(26. * t.ui_scale()))
            .flex_none()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("thread-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    };

    let title_for_lightbox = diagram_display_title(&diagram, t);
    let source_for_lightbox = source.clone();
    let diagram_for_lightbox = diagram.clone();
    let expand_btn = action_btn("mermaid-expand", t.tr("Open larger", "放大查看"))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_mermaid_lightbox(
                title_for_lightbox.clone(),
                source_hash,
                source_for_lightbox.clone(),
                diagram_for_lightbox.clone(),
                window,
                cx,
            );
        }))
        .child(icon("ArrowExpand01Icon", 13.5, t.c("text-secondary")));

    let source_btn = action_btn("mermaid-source", t.tr("Source", "源码"))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_mermaid_source(key, cx);
        }))
        .child(icon("CodeIcon", 13.5, t.c("text-secondary")));

    let copy_label = if is_copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy code", "复制代码")
    };
    let copy_source = source.clone();
    let copy_btn = action_btn("mermaid-copy", copy_label)
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(copy_source.to_string()));
            this.thread.mark_copied(CopiedTarget::CodeBlock(key), cx);
        }))
        .child(super::super::motion::CopyGlyph {
            copied: is_copied,
            t,
        });

    let tools = row()
        .flex_none()
        .gap(px(2.))
        .child(expand_btn)
        .child(source_btn)
        .child(copy_btn);

    let diagram_host = col().w_full().min_w_0().child(diagram_view);
    div().w_full().min_w_0().child(MermaidStageFrame {
        scope,
        diagram: diagram_host,
        tools,
        pinned: is_copied,
        theme: t,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::markdown::build_code_block_data;

    #[test]
    fn detects_fenced_mermaid_and_mmd_blocks_only() {
        let m1 = build_code_block_data("mermaid", "flowchart TD\nA-->B");
        assert!(is_mermaid_fence(&m1));
        let m2 = build_code_block_data("Mermaid", "sequenceDiagram\nA->>B: hi");
        assert!(is_mermaid_fence(&m2));
        let m3 = build_code_block_data("mmd", "graph LR\nX-->Y");
        assert!(is_mermaid_fence(&m3));
        let rust = build_code_block_data("rust", "fn main() {}");
        assert!(!is_mermaid_fence(&rust));

        let mut indented = m1;
        indented.is_fenced = false;
        assert!(!is_mermaid_fence(&indented));
    }

    #[test]
    fn caches_parsed_mermaid_diagrams_and_separates_languages_for_errors() {
        let src = "flowchart LR\n  A[Start] --> B[End]";
        let (h1, r1) = parse_mermaid_cached(src, false);
        let (h2, r2) = parse_mermaid_cached(src, false);
        assert_eq!(h1, h2);
        let d1 = r1.expect("valid mermaid");
        let d2 = r2.expect("cached mermaid");
        assert!(Arc::ptr_eq(&d1, &d2));

        let (_, err_en) = parse_mermaid_cached("not_a_diagram\nA-->B", false);
        let (_, err_zh) = parse_mermaid_cached("not_a_diagram\nA-->B", true);
        assert!(err_en.is_err());
        assert!(err_zh.is_err());
        assert_ne!(
            err_en.unwrap_err().to_string(),
            err_zh.unwrap_err().to_string()
        );
    }

    #[test]
    fn highlights_mermaid_source_tokens_within_valid_utf8_bounds() {
        let src = "%% 中文注释\nflowchart TD\n  A[\"开始\"] -->|通过| B[完成]";
        let spans = highlight_mermaid_tokens(src);
        assert!(!spans.is_empty());
        for (range, _) in &spans {
            assert!(range.start < range.end);
            assert!(range.end <= src.len());
            assert!(src.is_char_boundary(range.start));
            assert!(src.is_char_boundary(range.end));
        }
        assert!(spans.iter().any(|(_, k)| *k == SynKind::Comment));
        assert!(spans.iter().any(|(_, k)| *k == SynKind::Keyword));
    }

    #[test]
    fn find_matches_mermaid_blocks_for_auto_source_reveal() {
        let mut doc = crate::thread::markdown::CachedMarkdown::default();
        doc.sync(concat!(
            "```rust\nfn needle() {}\n```\n\n",
            "```mermaid\nflowchart TD\n  NeedleNode --> Done\n```\n\n",
            "> ```mmd\n> sequenceDiagram\n>   Alice->>Bob: needle_msg\n> ```\n"
        ));
        assert_eq!(
            doc.mermaid_code_indices_matching(&["needle".to_owned()]),
            vec![1, 2]
        );
        assert!(
            doc.mermaid_code_indices_matching(&["absent".to_owned()])
                .is_empty()
        );
    }
}
