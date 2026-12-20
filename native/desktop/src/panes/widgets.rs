use super::data::{ChangeKind, DiffHunk, DiffLineKind};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, SharedString, Stateful, Window,
    div, prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const MONO_FONT: &str = "JetBrains Mono";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckState {
    None,
    Some,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DiffLayout {
    #[default]
    Unified,
    Split,
}

pub(super) fn parent_folder(path: &str) -> &str {
    path.rfind('/').map_or("", |pos| &path[..pos])
}

pub(super) fn file_name(path: &str) -> &str {
    path.rfind('/').map_or(path, |pos| &path[pos + 1..])
}

pub(super) fn toggle_keyed_index(
    map: &mut BTreeMap<String, BTreeSet<usize>>,
    key: &str,
    idx: usize,
) {
    let set = map.entry(key.to_string()).or_default();
    if !set.remove(&idx) {
        set.insert(idx);
    }
}

/// Subtle pill indicating isolated synthetic preview without real FS, Git, or PTY side effects.
pub(super) fn isolation_badge(t: Theme) -> Div {
    row()
        .flex_none()
        .h(px(20.))
        .px(px(7.))
        .gap(px(4.))
        .rounded(px(999.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .w(px(5.))
                .h(px(5.))
                .rounded(px(999.))
                .bg(t.c("pane-fox")),
        )
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Isolated preview", "隔离预览")),
        )
}

/// Subtle pill indicating read-only local disk browsing mode.
pub(super) fn readonly_badge(t: Theme) -> Div {
    row()
        .flex_none()
        .h(px(20.))
        .px(px(7.))
        .gap(px(4.))
        .rounded(px(999.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .w(px(5.))
                .h(px(5.))
                .rounded(px(999.))
                .bg(t.c("control-on")),
        )
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Read-only", "本地只读")),
        )
}

/// 16x16 mono status tile matching `.kp-badge` in `affect.css`.
pub(super) fn change_badge(status: ChangeKind, t: Theme) -> Div {
    let (letter, fg) = match status {
        ChangeKind::Added => ("A", t.c("pane-added")),
        ChangeKind::Modified => ("M", t.c("pane-modified")),
        ChangeKind::Renamed => ("R", t.c("pane-modified")),
        ChangeKind::Deleted => ("D", t.c("danger")),
    };
    row()
        .flex_none()
        .w(px(16.))
        .h(px(16.))
        .justify_center()
        .rounded(px(4.))
        .bg(fg.opacity(0.13))
        .font_family(MONO_FONT)
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(letter)
}

/// Monospace `+insertions −deletions` counter matching `LineCounts` in `rows.tsx`.
pub(super) fn line_counts(insertions: usize, deletions: usize, t: Theme) -> Div {
    row()
        .flex_none()
        .gap(px(4.))
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .when(insertions > 0 || deletions == 0, |d| {
            d.child(
                div()
                    .text_color(t.c("code-success"))
                    .child(format!("+{insertions}")),
            )
        })
        .when(deletions > 0 || insertions == 0, |d| {
            d.child(
                div()
                    .text_color(t.c("code-danger"))
                    .child(format!("−{deletions}")),
            )
        })
}

/// Five proportional add/delete squares matching `LineBar` in `rows.tsx`.
pub(super) fn line_bar(insertions: usize, deletions: usize, t: Theme) -> Div {
    let total = insertions + deletions;
    if total == 0 {
        return row();
    }
    let mut added = ((5.0 * insertions as f32) / total as f32).round() as usize;
    if insertions > 0 && added == 0 {
        added = 1;
    }
    if deletions > 0 && added == 5 {
        added = 4;
    }
    let mut container = row().flex_none().gap(px(1.5));
    for idx in 0..5 {
        let color = if idx < added {
            t.c("code-success")
        } else {
            t.c("code-danger")
        };
        container = container.child(div().w(px(4.)).h(px(10.)).rounded(px(1.5)).bg(color));
    }
    container
}

/// Checkbox matching Kettu's `control-on` checked/indeterminate tile.
pub(super) fn checkbox(
    id: impl Into<ElementId>,
    state: CheckState,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let filled = !matches!(state, CheckState::None);
    let base = div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(15.))
        .h(px(15.))
        .rounded(px(4.))
        .when(!disabled, |d| d.cursor_pointer())
        .when(disabled, |d| d.opacity(0.42))
        .when(filled, |d| {
            d.bg(t.c("control-on"))
                .border_1()
                .border_color(t.c("control-on"))
        })
        .when(!filled, |d| {
            d.bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-strong"))
                .when(!disabled, |h| {
                    h.hover(|s| s.border_color(t.c("text-secondary")))
                })
        });

    match state {
        CheckState::All => base.child(icon("Tick02Icon", 11., t.c("on-fill"))),
        CheckState::Some => base.child(
            div()
                .w(px(7.))
                .h(px(1.8))
                .rounded(px(1.))
                .bg(t.c("on-fill")),
        ),
        CheckState::None => base,
    }
}

/// Quiet 24x24 icon tool button for `.kp-ctx` and pane headers.
pub(super) fn icon_tool_btn(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    active: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if active {
        t.c("text-primary")
    } else {
        t.c("pane-muted")
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.))
        .h(px(24.))
        .rounded(px(6.))
        .when(active, |d| d.bg(t.c("bg-selected")))
        .when(disabled, |d| d.opacity(0.38))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        })
        .child(icon(icon_name, 14., fg))
}

/// Compact outline / primary action button matching `.kp-btn` in `affect.css`.
pub(super) fn pane_btn(
    id: impl Into<ElementId>,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    primary: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let (bg, hover_bg, fg, border) = if primary {
        (
            t.c("primary-from"),
            t.c("primary-hover-from"),
            t.c("primary-foreground"),
            t.c("primary-from"),
        )
    } else {
        (
            t.c("bg-surface"),
            t.c("bg-hover"),
            t.c("text-primary"),
            t.c("border-default"),
        )
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(26.))
        .px(px(9.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.42))
        .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(hover_bg)))
        .when_some(icon_name, |d, ic| d.child(icon(ic, 13., fg)))
        .child(label.into())
}

/// Recessed two-option segmented control matching `SegmentedControl` tokens.
#[allow(clippy::too_many_arguments)]
pub(super) fn segmented_pair(
    left_id: impl Into<ElementId>,
    left_label: impl Into<SharedString>,
    left_count: Option<usize>,
    right_id: impl Into<ElementId>,
    right_label: impl Into<SharedString>,
    right_count: Option<usize>,
    choose_right: bool,
    t: Theme,
    on_left: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_right: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    let seg_item =
        |id: ElementId, label: SharedString, count: Option<usize>, active: bool| -> Stateful<Div> {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .h(px(22.))
                .px(px(8.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .when(active, |d| {
                    d.bg(t.c("segment-thumb"))
                        .border_1()
                        .border_color(t.c("segment-thumb-border"))
                        .text_color(t.c("segment-text-active"))
                })
                .when(!active, |d| {
                    d.text_color(t.c("segment-text"))
                        .hover(|s| s.text_color(t.c("segment-text-hover")))
                })
                .child(label)
                .when_some(count, |d, n| {
                    d.child(
                        div()
                            .px(px(4.))
                            .rounded(px(999.))
                            .bg(t.c("bg-selected"))
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .text_color(t.c("text-tertiary"))
                            .child(n.to_string()),
                    )
                })
        };

    row()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(7.))
        .bg(t.c("segment-track"))
        .border_1()
        .border_color(t.c("segment-track-border"))
        .child(
            seg_item(left_id.into(), left_label.into(), left_count, !choose_right)
                .on_click(on_left),
        )
        .child(
            seg_item(
                right_id.into(),
                right_label.into(),
                right_count,
                choose_right,
            )
            .on_click(on_right),
        )
}

pub(super) fn file_kind_icon(path: &str, t: Theme) -> crate::ui::Glyph {
    let lower = path.to_ascii_lowercase();
    let (glyph, color) = if lower.ends_with(".rs") {
        ("CodeIcon", t.c("syntax-number"))
    } else if lower.ends_with(".ts") || lower.ends_with(".tsx") {
        ("CodeIcon", t.c("syntax-function"))
    } else if lower.ends_with(".md") {
        ("Book02Icon", t.c("kind-document"))
    } else if lower.ends_with(".json") || lower.ends_with(".toml") {
        ("Layers01Icon", t.c("syntax-type"))
    } else if lower.ends_with(".css") {
        ("SparklesIcon", t.c("syntax-keyword"))
    } else {
        ("File01Icon", t.c("icon-default"))
    };
    icon(glyph, 14., color).for_path(path, false, false)
}

pub(super) fn is_double_click(ev: &ClickEvent) -> bool {
    match ev {
        ClickEvent::Mouse(m) => m.up.click_count >= 2,
        ClickEvent::Touch(tc) => tc.tap_count >= 2,
        ClickEvent::Keyboard(_) => false,
    }
}

/// Interactive unified / side-by-side diff surface with per-hunk folding and
/// expandable unchanged-context gaps.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_diff_hunks(
    id_prefix: &str,
    hunks: &[DiffHunk],
    layout: DiffLayout,
    folded_hunks: &BTreeSet<usize>,
    expanded_contexts: &BTreeSet<usize>,
    t: Theme,
    cx: &mut Context<Workbench>,
    on_toggle_hunk: impl Fn(&mut Workbench, usize, &mut Context<Workbench>) + Clone + 'static,
    on_toggle_context: impl Fn(&mut Workbench, usize, &mut Context<Workbench>) + Clone + 'static,
) -> Div {
    let code = gpui_component::Theme::global(cx);
    let mut out = col()
        .w_full()
        .bg(t.c("bg-code-block"))
        .font_family(code.mono_font_family.clone())
        .text_size(code.mono_font_size)
        .line_height(code.mono_font_size * 1.65);

    if hunks.is_empty() {
        return out.p(px(12.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No text difference to show.", "没有可显示的文本差异。")),
        );
    }

    for (h_idx, hunk) in hunks.iter().enumerate() {
        if !hunk.hidden_context.is_empty() {
            let ctx_open = expanded_contexts.contains(&h_idx);
            let toggle_ctx = on_toggle_context.clone();
            let hidden_len = hunk.hidden_context.len();
            let pill_id: SharedString = format!("{id_prefix}-ctx-{h_idx}").into();
            out = out.child(
                row()
                    .w_full()
                    .justify_center()
                    .py(px(4.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-subtle").opacity(0.65))
                    .child(
                        crate::ui::test_target(div(), &pill_id)
                            .id(pill_id)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .h(px(22.))
                            .px(px(10.))
                            .rounded(px(999.))
                            .cursor_pointer()
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .hover(|s| s.bg(t.c("bg-surface")).text_color(t.c("text-primary")))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                toggle_ctx(this, h_idx, cx);
                            }))
                            .child(crate::ui::chevron_down_up(
                                SharedString::from(format!("{id_prefix}-ctx-chev-{h_idx}")),
                                ctx_open,
                                11.,
                                t.c("text-tertiary"),
                                t,
                            ))
                            .child(if ctx_open {
                                if t.zh {
                                    format!("收起 {hidden_len} 行未改动上下文")
                                } else {
                                    format!("Hide {hidden_len} unchanged lines")
                                }
                            } else if t.zh {
                                format!("展开 {hidden_len} 行未改动上下文")
                            } else {
                                format!("Expand {hidden_len} unchanged lines")
                            }),
                    ),
            );

            let ctx_body = ctx_open.then(|| {
                let mut block = col().w_full();
                for &(line_no, text) in hunk.hidden_context {
                    block = block.child(render_context_line(line_no, text, layout, t));
                }
                block.into_any_element()
            });
            out = out.child(crate::ui::disclosure_enter(
                SharedString::from(format!("{id_prefix}-ctx-body-{h_idx}")),
                ctx_open,
                t,
                ctx_body,
            ));
        }

        let is_folded = folded_hunks.contains(&h_idx);
        let toggle_hunk = on_toggle_hunk.clone();
        let header_id: SharedString = format!("{id_prefix}-hunk-{h_idx}").into();
        let line_count = hunk.lines.len();

        out = out.child(
            crate::ui::test_target(div(), &header_id)
                .id(header_id)
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .h(px(26.))
                .px(px(10.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle_hunk(this, h_idx, cx);
                }))
                .child(crate::ui::chevron(
                    SharedString::from(format!("{id_prefix}-hunk-chev-{h_idx}")),
                    !is_folded,
                    12.,
                    t.c("text-tertiary"),
                    t,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_color(t.c("syntax-function"))
                        .child(hunk.header),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(if is_folded {
                            if t.zh {
                                format!("已折叠 · {line_count} 行")
                            } else {
                                format!("Folded · {line_count} lines")
                            }
                        } else {
                            t.tr("Fold", "折叠").to_string()
                        }),
                ),
        );

        let hunk_body = (!is_folded).then(|| {
            let mut block = col().w_full();
            match layout {
                DiffLayout::Unified => {
                    for line in hunk.lines {
                        block = block.child(render_unified_diff_line(
                            line.kind,
                            line.old_line,
                            line.new_line,
                            line.text,
                            line.emphasis,
                            t,
                        ));
                    }
                }
                DiffLayout::Split => {
                    block = block.child(render_split_hunk_lines(hunk, t));
                }
            }
            block.into_any_element()
        });
        out = out.child(crate::ui::disclosure_enter(
            SharedString::from(format!("{id_prefix}-hunk-body-{h_idx}")),
            !is_folded,
            t,
            hunk_body,
        ));
    }

    out
}

fn render_context_line(line_no: u32, text: &'static str, layout: DiffLayout, t: Theme) -> Div {
    match layout {
        DiffLayout::Unified => render_unified_diff_line(
            DiffLineKind::Context,
            Some(line_no),
            Some(line_no),
            text,
            None,
            t,
        ),
        DiffLayout::Split => row()
            .w_full()
            .min_h(px(20.))
            .child(render_split_cell(
                DiffLineKind::Context,
                Some(line_no),
                text,
                None,
                t,
            ))
            .child(div().w(px(1.)).self_stretch().bg(t.c("border-subtle")))
            .child(render_split_cell(
                DiffLineKind::Context,
                Some(line_no),
                text,
                None,
                t,
            )),
    }
}

fn render_unified_diff_line(
    kind: DiffLineKind,
    old_no: Option<u32>,
    new_no: Option<u32>,
    text: &'static str,
    emphasis: Option<&'static str>,
    t: Theme,
) -> Div {
    let (bg, bar_color, sign, sign_color) = match kind {
        DiffLineKind::Add => (
            t.c("diff-add"),
            t.c("code-success"),
            "+",
            t.c("code-success"),
        ),
        DiffLineKind::Del => (t.c("diff-del"), t.c("code-danger"), "−", t.c("code-danger")),
        DiffLineKind::Context => (
            gpui::Hsla::transparent_black(),
            gpui::Hsla::transparent_black(),
            " ",
            t.c("syntax-comment"),
        ),
    };

    row()
        .w_full()
        .min_h(px(20.))
        .bg(bg)
        .child(div().flex_none().w(px(3.)).self_stretch().bg(bar_color))
        .child(
            div()
                .flex_none()
                .w(px(32.))
                .pr(px(4.))
                .text_color(t.c("syntax-comment"))
                .child(old_no.map(|n| format!("{n:>3}")).unwrap_or_default()),
        )
        .child(
            div()
                .flex_none()
                .w(px(32.))
                .pr(px(6.))
                .text_color(t.c("syntax-comment"))
                .child(new_no.map(|n| format!("{n:>3}")).unwrap_or_default()),
        )
        .child(
            div()
                .flex_none()
                .w(px(14.))
                .text_color(sign_color)
                .child(sign),
        )
        .child(render_emphasized_code(kind, text, emphasis, t))
}

fn render_split_hunk_lines(hunk: &DiffHunk, t: Theme) -> Div {
    let mut out = col().w_full();
    let lines = hunk.lines;
    let mut idx = 0;
    while idx < lines.len() {
        match lines[idx].kind {
            DiffLineKind::Context => {
                let l = &lines[idx];
                out = out.child(
                    row()
                        .w_full()
                        .min_h(px(20.))
                        .child(render_split_cell(
                            DiffLineKind::Context,
                            l.old_line,
                            l.text,
                            None,
                            t,
                        ))
                        .child(div().w(px(1.)).self_stretch().bg(t.c("border-subtle")))
                        .child(render_split_cell(
                            DiffLineKind::Context,
                            l.new_line,
                            l.text,
                            None,
                            t,
                        )),
                );
                idx += 1;
            }
            DiffLineKind::Del | DiffLineKind::Add => {
                let del_start = idx;
                while idx < lines.len() && matches!(lines[idx].kind, DiffLineKind::Del) {
                    idx += 1;
                }
                let del_end = idx;
                let add_start = idx;
                while idx < lines.len() && matches!(lines[idx].kind, DiffLineKind::Add) {
                    idx += 1;
                }
                let add_end = idx;
                let dels = &lines[del_start..del_end];
                let adds = &lines[add_start..add_end];
                let pairs = dels.len().max(adds.len());
                for p in 0..pairs {
                    let left = dels.get(p);
                    let right = adds.get(p);
                    out = out.child(
                        row()
                            .w_full()
                            .min_h(px(20.))
                            .child(if let Some(d) = left {
                                render_split_cell(
                                    DiffLineKind::Del,
                                    d.old_line,
                                    d.text,
                                    d.emphasis,
                                    t,
                                )
                            } else {
                                empty_split_cell(t)
                            })
                            .child(div().w(px(1.)).self_stretch().bg(t.c("border-subtle")))
                            .child(if let Some(a) = right {
                                render_split_cell(
                                    DiffLineKind::Add,
                                    a.new_line,
                                    a.text,
                                    a.emphasis,
                                    t,
                                )
                            } else {
                                empty_split_cell(t)
                            }),
                    );
                }
            }
        }
    }
    out
}

fn empty_split_cell(t: Theme) -> Div {
    row()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(20.))
        .bg(t.c("bg-subtle").opacity(0.45))
}

fn render_split_cell(
    kind: DiffLineKind,
    line_no: Option<u32>,
    text: &'static str,
    emphasis: Option<&'static str>,
    t: Theme,
) -> Div {
    let (bg, sign, sign_color) = match kind {
        DiffLineKind::Add => (t.c("diff-add"), "+", t.c("code-success")),
        DiffLineKind::Del => (t.c("diff-del"), "−", t.c("code-danger")),
        DiffLineKind::Context => (gpui::Hsla::transparent_black(), " ", t.c("syntax-comment")),
    };

    row()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(20.))
        .bg(bg)
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .w(px(30.))
                .pr(px(4.))
                .text_color(t.c("syntax-comment"))
                .child(line_no.map(|n| format!("{n:>3}")).unwrap_or_default()),
        )
        .child(
            div()
                .flex_none()
                .w(px(12.))
                .text_color(sign_color)
                .child(sign),
        )
        .child(render_emphasized_code(kind, text, emphasis, t))
}

fn render_emphasized_code(
    kind: DiffLineKind,
    text: &'static str,
    emphasis: Option<&'static str>,
    t: Theme,
) -> Div {
    let word_bg = match kind {
        DiffLineKind::Add => t.c("diff-add-word"),
        DiffLineKind::Del => t.c("diff-del-word"),
        DiffLineKind::Context => gpui::Hsla::transparent_black(),
    };
    if let Some(needle) = emphasis
        && !needle.is_empty()
        && let Some((before, rest)) = text.split_once(needle)
    {
        return row()
            .flex_1()
            .min_w(px(0.))
            .pr(px(8.))
            .overflow_hidden()
            .text_color(t.c("text-primary"))
            .when(!before.is_empty(), |d| d.child(before))
            .child(div().px(px(2.)).rounded(px(3.)).bg(word_bg).child(needle))
            .when(!rest.is_empty(), |d| d.child(rest));
    }

    div()
        .flex_1()
        .min_w(px(0.))
        .pr(px(8.))
        .truncate()
        .text_color(t.c("text-primary"))
        .child(text)
}

/// Native Markdown preview built on `pulldown-cmark` for `.md` files in Preview mode.
pub(crate) fn render_markdown_document(markdown: &str, t: Theme) -> Div {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_TABLES);

    let parser = Parser::new_ext(markdown, opts);
    let mut blocks: Vec<AnyElement> = Vec::new();

    let mut current_text = String::new();
    let mut in_heading: Option<HeadingLevel> = None;
    let mut in_code_block: Option<String> = None;
    let mut in_blockquote = false;
    let mut list_depth: usize = 0;
    let mut in_item = false;
    let mut task_checked: Option<bool> = None;

    let flush_paragraph = |buf: &mut String, quote: bool, out: &mut Vec<AnyElement>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            let para = div()
                .text_size(px(t.prose))
                .line_height(px(22.))
                .text_color(if quote {
                    t.c("text-secondary")
                } else {
                    t.c("text-primary")
                })
                .when(quote, |d| {
                    d.pl(px(12.))
                        .py(px(2.))
                        .border_l_2()
                        .border_color(t.c("border-strong"))
                })
                .child(trimmed.to_string());
            out.push(para.into_any_element());
        }
        buf.clear();
    };

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                    in_heading = Some(level);
                }
                Tag::Paragraph => {
                    if !in_item {
                        current_text.clear();
                    }
                }
                Tag::CodeBlock(kind) => {
                    flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                    let lang = match kind {
                        CodeBlockKind::Indented => String::new(),
                        CodeBlockKind::Fenced(l) => l.to_string(),
                    };
                    in_code_block = Some(lang);
                }
                Tag::BlockQuote(_) => {
                    flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                    in_blockquote = true;
                }
                Tag::List(_) => {
                    flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                    list_depth += 1;
                }
                Tag::Item => {
                    current_text.clear();
                    in_item = true;
                    task_checked = None;
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Heading(_) => {
                    let lvl = in_heading.take().unwrap_or(HeadingLevel::H2);
                    let (sz, weight) = match lvl {
                        HeadingLevel::H1 => (20., FontWeight::BOLD),
                        HeadingLevel::H2 => (16.5, FontWeight::SEMIBOLD),
                        HeadingLevel::H3 => (14.5, FontWeight::SEMIBOLD),
                        _ => (13.5, FontWeight::MEDIUM),
                    };
                    let title = current_text.trim().to_string();
                    current_text.clear();
                    if !title.is_empty() {
                        blocks.push(
                            div()
                                .pt(px(6.))
                                .pb(px(2.))
                                .text_size(px(sz))
                                .font_weight(weight)
                                .text_color(t.c("text-primary"))
                                .child(title)
                                .into_any_element(),
                        );
                    }
                }
                TagEnd::Paragraph => {
                    if !in_item {
                        flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                    }
                }
                TagEnd::CodeBlock => {
                    let lang = in_code_block.take().unwrap_or_default();
                    let code = current_text.trim_end_matches('\n').to_string();
                    current_text.clear();
                    blocks.push(
                        col()
                            .w_full()
                            .rounded(px(10.))
                            .bg(t.c("bg-code-block"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .p(px(11.))
                            .gap(px(6.))
                            .when(!lang.is_empty(), |d| {
                                d.child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(lang),
                                )
                            })
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .line_height(px(18.5))
                                    .text_color(t.c("text-primary"))
                                    .child(code),
                            )
                            .into_any_element(),
                    );
                }
                TagEnd::BlockQuote(_) => {
                    flush_paragraph(&mut current_text, true, &mut blocks);
                    in_blockquote = false;
                }
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                }
                TagEnd::Item => {
                    let item_text = current_text.trim().to_string();
                    current_text.clear();
                    in_item = false;
                    let checked = task_checked.take();
                    if !item_text.is_empty() {
                        let indent = ((list_depth.saturating_sub(1)) as f32) * 14.0;
                        blocks.push(
                            row()
                                .items_start()
                                .gap(px(8.))
                                .pl(px(indent))
                                .child(if let Some(done) = checked {
                                    div()
                                        .mt(px(3.))
                                        .w(px(14.))
                                        .h(px(14.))
                                        .rounded(px(3.5))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(if done {
                                            t.c("control-on")
                                        } else {
                                            t.c("bg-surface")
                                        })
                                        .border_1()
                                        .border_color(if done {
                                            t.c("control-on")
                                        } else {
                                            t.c("border-strong")
                                        })
                                        .when(done, |d| {
                                            d.child(icon("Tick02Icon", 10., t.c("on-fill")))
                                        })
                                        .into_any_element()
                                } else {
                                    div()
                                        .mt(px(8.))
                                        .w(px(5.))
                                        .h(px(5.))
                                        .rounded(px(999.))
                                        .bg(t.c("text-tertiary"))
                                        .into_any_element()
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_size(px(t.prose))
                                        .line_height(px(21.))
                                        .text_color(t.c("text-primary"))
                                        .child(item_text),
                                )
                                .into_any_element(),
                        );
                    }
                }
                _ => {}
            },
            Event::Text(txt) => {
                current_text.push_str(&txt);
            }
            Event::Code(inline) => {
                if !current_text.is_empty() && !current_text.ends_with(' ') {
                    current_text.push(' ');
                }
                current_text.push('`');
                current_text.push_str(&inline);
                current_text.push('`');
            }
            Event::SoftBreak | Event::HardBreak => {
                if in_code_block.is_some() {
                    current_text.push('\n');
                } else {
                    current_text.push(' ');
                }
            }
            Event::TaskListMarker(done) => {
                task_checked = Some(done);
            }
            Event::Rule => {
                flush_paragraph(&mut current_text, in_blockquote, &mut blocks);
                blocks.push(
                    div()
                        .w_full()
                        .h(px(1.))
                        .my(px(4.))
                        .bg(t.c("border-subtle"))
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }

    flush_paragraph(&mut current_text, in_blockquote, &mut blocks);

    col().w_full().p(px(18.)).gap(px(10.)).children(blocks)
}
