use std::{cell::Cell, ops::Range, rc::Rc};

use gpui::{
    Bounds, ClipboardItem, Context, Div, FocusHandle, Focusable, HighlightStyle, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString,
    StyledText, TextLayout, Window, canvas, div, point, prelude::*, px,
};

use super::TermSide;
use crate::{
    Workbench,
    keys::matches_binding,
    pages::kit::agent_display_name,
    panes::Panes,
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Owner {
    window: u64,
    session: usize,
    project: usize,
    tab: usize,
}

impl Owner {
    fn current(panes: &Panes, window: u64, session: usize, key: &str) -> Option<Self> {
        let project = panes.projects.iter().position(|p| p.key == key.trim())?;
        let tab = panes.terminal.per_project.get(project)?.focused_tab()?;
        Some(Self {
            window,
            session,
            project,
            tab,
        })
    }
}

fn selection_range(anchor: usize, head: usize) -> Range<usize> {
    anchor.min(head)..anchor.max(head)
}

pub(super) struct OutputSelection {
    owner: Owner,
    focus: FocusHandle,
    source: SharedString,
    anchor: usize,
    head: usize,
    dragging: bool,
    actions: Option<(Point<Pixels>, Pixels)>,
}

impl OutputSelection {
    fn range(&self) -> Range<usize> {
        selection_range(self.anchor, self.head)
    }

    fn text(&self) -> Option<&str> {
        self.source.get(self.range()).filter(|s| !s.is_empty())
    }
}

fn append_terminal_block(draft: &str, output: &str) -> Option<String> {
    let text = output.trim_end();
    if text.is_empty() {
        return None;
    }
    let draft = draft.trim_end();
    let gap = if draft.is_empty() { "" } else { "\n\n" };
    let fence = if text.contains("```") { "````" } else { "```" };
    Some(format!("{draft}{gap}{fence}\n{text}\n{fence}\n"))
}

fn merge_style(base: HighlightStyle, top: HighlightStyle) -> HighlightStyle {
    HighlightStyle {
        color: top.color.or(base.color),
        background_color: top.background_color.or(base.background_color),
        font_weight: top.font_weight.or(base.font_weight),
        ..base
    }
}

pub(super) fn overlay_highlights(
    base: Vec<(Range<usize>, HighlightStyle)>,
    overlays: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    if overlays.is_empty() {
        return base;
    }
    let mut points = Vec::with_capacity((base.len() + overlays.len()) * 2);
    for (range, _) in &base {
        if range.start < range.end {
            points.push(range.start);
            points.push(range.end);
        }
    }
    for (range, _) in overlays {
        if range.start < range.end {
            points.push(range.start);
            points.push(range.end);
        }
    }
    points.sort_unstable();
    points.dedup();
    let mut merged: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let mut style: Option<HighlightStyle> = None;
        for (range, s) in &base {
            if range.start <= start && range.end >= end {
                style = Some(*s);
                break;
            }
        }
        for (range, s) in overlays {
            if range.start <= start && range.end >= end {
                style = Some(match style {
                    Some(prev) => merge_style(prev, *s),
                    None => *s,
                });
            }
        }
        if let Some(style) = style {
            if let Some(last) = merged.last_mut()
                && last.0.end == start
                && last.1 == style
            {
                last.0.end = end;
            } else {
                merged.push((start..end, style));
            }
        }
    }
    merged
}

impl Workbench {
    fn terminal_owner(&self, window: &Window) -> Option<Owner> {
        if !self.terminal_visible() || self.overlay.is_some() {
            return None;
        }
        if self.live.is_some() {
            let id = self.terminal_row()?;
            let row = self.sessions.get(id)?;
            let workspace = row.workspace_folder()?;
            let panel = self.current_terminal_panel()?;
            if !panel.matches(workspace, row.live.is_draft()) {
                return None;
            }
            return Some(Owner {
                window: window.window_handle().window_id().as_u64(),
                session: id,
                project: self.terminal_project_index().unwrap_or(usize::MAX),
                tab: panel.focused()?,
            });
        }
        Owner::current(
            &self.panes,
            window.window_handle().window_id().as_u64(),
            self.active,
            &self.sessions.get(self.active)?.project,
        )
    }

    fn active_terminal_selection(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<&OutputSelection> {
        let selection = self.panes.terminal.selection.as_ref()?;
        if selection.owner != self.terminal_owner(window)? {
            return None;
        }
        if self.live.is_some() {
            let panel = self.current_terminal_panel()?;
            if panel.confirm.is_some()
                || panel.search_focused(window, cx)
                || panel.rename_focused(window, cx)
            {
                return None;
            }
        } else {
            let ui = &self.panes.terminal.per_project[selection.owner.project];
            if ui
                .prompt_input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
                || ui
                    .search_input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
                || ui
                    .rename_input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
            {
                return None;
            }
        }
        (selection.focus.is_focused(window) || selection.focus.contains_focused(window, cx))
            .then_some(selection)
    }

    pub(super) fn has_terminal_selection(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.active_terminal_selection(window, cx)
            .and_then(OutputSelection::text)
            .is_some()
    }

    pub(super) fn terminal_selection_text(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<String> {
        self.active_terminal_selection(window, cx)
            .and_then(OutputSelection::text)
            .map(str::to_owned)
    }

    pub(crate) fn clear_terminal_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.panes.terminal.selection.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn select_all_live_terminal(
        &mut self,
        id: usize,
        tab: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || self.terminal_row() != Some(id) {
            return false;
        }
        let Some(owner) = self.terminal_owner(window).filter(|o| o.tab == tab) else {
            return false;
        };
        let Some(target) = self
            .live_terminal
            .panels
            .get(&id)
            .and_then(|panel| panel.tab(tab))
        else {
            return false;
        };
        let Some(focus) = target.focus.clone() else {
            return false;
        };
        let source = target.screen.lines.join("\n");
        let end = source.trim_end_matches('\n').len();
        if end == 0 {
            return false;
        }
        focus.focus(window, cx);
        self.panes.terminal.selection = Some(OutputSelection {
            owner,
            focus,
            source: source.into(),
            anchor: 0,
            head: end,
            dragging: false,
            actions: None,
        });
        cx.notify();
        true
    }

    pub(super) fn sync_terminal_selection(&mut self, window: &Window, cx: &Context<Self>) {
        if self.active_terminal_selection(window, cx).is_none() {
            self.panes.terminal.selection = None;
        }
    }

    pub(crate) fn copy_terminal_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(text) = self
            .active_terminal_selection(window, cx)
            .and_then(OutputSelection::text)
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        if self.live.is_some() {
            self.panes.terminal.selection = None;
            cx.notify();
        }
        true
    }

    pub(crate) fn ask_terminal_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page != crate::Page::Chat || self.composer.is_composing(cx) {
            return false;
        }
        let Some(text) = self
            .active_terminal_selection(window, cx)
            .and_then(OutputSelection::text)
        else {
            return false;
        };
        let Some(next) = append_terminal_block(&self.composer.value(cx), text) else {
            return false;
        };
        self.panes.terminal.selection = None;
        self.layout.maximized = false;
        self.sessions[self.active].draft = next.clone();
        self.composer.focus(window, cx);
        self.composer.set_value(next, window, cx);
        cx.notify();
        true
    }
}

// A soft wrap changes the visual position of a glyph, never the copied bytes.
// Each row keeps its actual GPUI layout and its byte range in the joined output.
struct OutputLine {
    range: Range<usize>,
    layout: TextLayout,
}

pub(super) struct Output {
    source: SharedString,
    lines: Vec<OutputLine>,
    bounds: Cell<Bounds<Pixels>>,
    live_focus: Option<FocusHandle>,
}

impl Output {
    pub(super) fn new(lines: Vec<String>) -> Self {
        Self::build(&lines, None)
    }

    pub(super) fn live(lines: &[String], focus: FocusHandle) -> Self {
        Self::build(lines, Some(focus))
    }

    fn build(lines: &[String], live_focus: Option<FocusHandle>) -> Self {
        let mut source = String::new();
        let mut rows = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                source.push('\n');
            }
            let start = source.len();
            if live_focus.is_none() {
                source.push_str(if idx == 0 { "# " } else { "  " });
            }
            source.push_str(line);
            rows.push(OutputLine {
                range: start..source.len(),
                layout: TextLayout::default(),
            });
        }
        Self {
            source: source.into(),
            lines: rows,
            bounds: Cell::default(),
            live_focus,
        }
    }

    pub(super) fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn render_line(
        &mut self,
        idx: usize,
        selection: Option<&OutputSelection>,
        t: Theme,
    ) -> StyledText {
        self.render_styled_line(idx, selection, t, Vec::new())
    }

    pub(super) fn render_styled_line(
        &mut self,
        idx: usize,
        selection: Option<&OutputSelection>,
        t: Theme,
        mut styles: Vec<(Range<usize>, HighlightStyle)>,
    ) -> StyledText {
        let row = &mut self.lines[idx];
        let mut text = StyledText::new(self.source[row.range.clone()].to_owned());
        if let Some(sel) = selection.filter(|s| s.source == self.source) {
            let range = sel.range();
            let start = range.start.max(row.range.start);
            let end = range.end.min(row.range.end);
            if start < end {
                styles = overlay_highlights(
                    styles,
                    &[(
                        start - row.range.start..end - row.range.start,
                        HighlightStyle {
                            background_color: Some(t.c("terminal-selection-tint")),
                            ..Default::default()
                        },
                    )],
                );
            }
        }
        if !styles.is_empty() {
            text = text.with_highlights(styles);
        }
        row.layout = text.layout().clone();
        text
    }

    fn byte_at(&self, pos: Point<Pixels>) -> usize {
        for line in &self.lines {
            let bounds = line.layout.bounds();
            if pos.y < bounds.top() {
                return line.range.start;
            }
            if pos.y <= bounds.bottom() {
                let local = line.layout.index_for_position(pos).unwrap_or_else(|i| i);
                return self
                    .source
                    .floor_char_boundary(line.range.start + local.min(line.range.len()));
            }
        }
        self.source.len()
    }

    fn actions_at(&self, end: usize) -> Option<(Point<Pixels>, Pixels)> {
        let line = self.lines.iter().find(|line| line.range.end >= end)?;
        let position = line
            .layout
            .position_for_index(end.checked_sub(line.range.start)?)?;
        let bounds = self.bounds.get();
        let width = (bounds.size.width - px(8.)).clamp(px(0.), px(206.));
        let x = (position.x - bounds.left())
            .clamp(px(4.), (bounds.size.width - width - px(4.)).max(px(4.)));
        let y = position.y - bounds.top();
        let below = y + line.layout.line_height() + px(6.);
        let top = if below + px(26.) > bounds.size.height {
            (y - px(32.)).max(px(0.))
        } else {
            below
        };
        Some((point(x, top), width))
    }

    fn initial_range(&self, index: usize, clicks: usize) -> Range<usize> {
        let Some(line) = self.lines.iter().find(|l| l.range.end >= index) else {
            return index..index;
        };
        match clicks {
            0 | 1 => index..index,
            2 => {
                let text = &self.source[line.range.clone()];
                let local = index.saturating_sub(line.range.start);
                let Some(c) = text[local..].chars().next() else {
                    return index..index;
                };
                let kind = |ch: char| (ch.is_whitespace(), ch.is_alphanumeric() || ch == '_');
                let is_same = |ch: &char| kind(*ch) == kind(c);
                let before: usize = text[..local]
                    .chars()
                    .rev()
                    .take_while(is_same)
                    .map(char::len_utf8)
                    .sum();
                let after: usize = text[local..]
                    .chars()
                    .take_while(is_same)
                    .map(char::len_utf8)
                    .sum();
                index - before..index + after
            }
            _ => line.range.clone(),
        }
    }

    fn drag(
        &self,
        this: &mut Workbench,
        tab: usize,
        point: Point<Pixels>,
        done: bool,
        cx: &mut Context<Workbench>,
    ) {
        let Some(selected) = this
            .panes
            .terminal
            .selection
            .as_mut()
            .filter(|s| s.dragging && s.owner.tab == tab && s.source == self.source)
        else {
            return;
        };
        let next = self.byte_at(point);
        if selected.head == next && !done {
            return;
        }
        selected.head = next;
        if done {
            selected.dragging = false;
            selected.actions = selected
                .text()
                .and_then(|_| self.actions_at(selected.range().end));
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn interactive(
        self,
        buffer: Div,
        prompt: Div,
        project: usize,
        tab: usize,
        side: TermSide,
        this: &mut Workbench,
        cx: &mut Context<Workbench>,
    ) -> Div {
        if this
            .panes
            .terminal
            .selection
            .as_ref()
            .is_some_and(|s| s.owner.tab == tab && s.source != self.source)
        {
            this.panes.terminal.selection = None;
        }

        let live_focus = self.live_focus.clone();
        let live = live_focus.is_some();
        let output = Rc::new(self);
        let down = output.clone();
        let moving = output.clone();
        let up = output.clone();
        let outside = output.clone();
        let measure = output.clone();
        let buffer = buffer
            .id(("term-output", tab))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if live {
                        let Some(panel) = this.current_terminal_panel_mut() else {
                            return;
                        };
                        panel.right = side == TermSide::Right && panel.split.is_some();
                    } else {
                        this.panes.terminal.per_project[project].focused_side = side;
                    }
                    let Some(owner) = this
                        .terminal_owner(window)
                        .filter(|o| (live || o.project == project) && o.tab == tab)
                    else {
                        return;
                    };
                    let index = down.byte_at(event.position);
                    let range = down.initial_range(index, event.click_count);
                    let focus = live_focus.clone().unwrap_or_else(|| cx.focus_handle());
                    focus.focus(window, cx);
                    this.panes.terminal.selection = Some(OutputSelection {
                        owner,
                        focus,
                        source: down.source.clone(),
                        anchor: range.start,
                        head: range.end,
                        dragging: event.click_count < 2,
                        actions: if range.is_empty() {
                            None
                        } else {
                            down.actions_at(range.end)
                        },
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    moving.drag(this, tab, event.position, false, cx);
                }
            }))
            // The buffer consumes clicks to keep the prompt from taking
            // focus. Finish the drag before those bubble listeners run.
            .capture_any_mouse_up(cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                if event.button == MouseButton::Left {
                    up.drag(this, tab, event.position, true, cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                    outside.drag(this, tab, event.position, true, cx);
                }),
            )
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));

        let selected = this
            .panes
            .terminal
            .selection
            .as_ref()
            .filter(|s| s.owner.tab == tab);
        let actions = selected.and_then(|s| {
            s.actions.map(|(at, width)| {
                selection_actions(
                    at,
                    width,
                    !s.text().unwrap_or_default().trim().is_empty(),
                    this,
                    cx,
                )
            })
        });

        col()
            .relative()
            .w_full()
            .when(live, |d| d.h_full().min_h_0())
            .when(
                live && selected.and_then(OutputSelection::text).is_some(),
                |d| {
                    d.on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                        if this
                            .panes
                            .terminal
                            .selection
                            .as_ref()
                            .is_some_and(|s| s.owner.tab == tab)
                        {
                            this.panes.terminal.selection = None;
                            cx.notify();
                        }
                    }))
                },
            )
            .when_some(selected.filter(|_| !live), |d, selection| {
                d.track_focus(&selection.focus)
                    .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                        if this
                            .panes
                            .terminal
                            .selection
                            .as_ref()
                            .is_some_and(|s| s.owner.tab == tab)
                        {
                            this.panes.terminal.selection = None;
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if this.active_terminal_selection(window, cx).is_none() {
                            return;
                        }
                        if matches_binding(&event.keystroke, "Esc") {
                            this.panes.terminal.selection = None;
                        } else if matches_binding(&event.keystroke, "Mod+A") {
                            if let Some(sel) = this.panes.terminal.selection.as_mut() {
                                sel.anchor = 0;
                                sel.head = output.source.len();
                                sel.dragging = false;
                                sel.actions = output.actions_at(sel.head);
                            }
                        } else {
                            return;
                        }
                        cx.stop_propagation();
                        window.prevent_default();
                        cx.notify();
                    }))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        measure.bounds.set(bounds);
                        #[cfg(feature = "visual-tests")]
                        crate::visual_tests::record_terminal(bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(buffer)
            .child(prompt)
            .when_some(actions, |d, a| d.child(a))
    }
}

fn selection_actions(
    at: Point<Pixels>,
    width: Pixels,
    can_ask: bool,
    this: &Workbench,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let can_ask = can_ask && this.page == crate::Page::Chat;
    let agent = this.sessions[this.active].agent;
    let label = format!("{} {}", t.tr("Ask", "询问"), agent_display_name(agent));
    let shortcut = if cfg!(target_os = "macos") {
        "⌘L"
    } else {
        "Ctrl+L"
    };
    let mut actions = row()
        .absolute()
        .top(at.y)
        .left(at.x)
        .occlude()
        .w(if can_ask { width } else { px(30.) })
        .h(px(26.))
        .rounded(px(8.))
        .border(px(0.5))
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        });

    if can_ask {
        actions = actions.child(
            row()
                .id("term-ask-selection")
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .focusable()
                .tab_stop(true)
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(8.))
                .gap(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(t.c("text-primary"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.ask_terminal_selection(window, cx);
                }))
                .child(icon(agent, 13., t.c("text-primary")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(label),
                )
                .when(width >= px(194.), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(t.c("text-disabled"))
                            .child(shortcut),
                    )
                }),
        );
    }
    #[cfg(feature = "visual-tests")]
    let actions = actions.on_children_prepainted(move |bounds, _, _| {
        if can_ask && let Some(&bounds) = bounds.first() {
            crate::visual_tests::record_terminal_action(bounds);
        }
    });
    actions.child(
        row()
            .id("term-copy-selection")
            .role(gpui::Role::Button)
            .aria_label(t.tr("Copy selection", "复制所选文本"))
            .focusable()
            .tab_stop(true)
            .flex_none()
            .w(px(28.))
            .h_full()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.border_1().border_color(t.c("focus")))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                if this.copy_terminal_selection(window, cx) {
                    this.notice(this.theme.tr("Copied", "已复制"), cx);
                }
            }))
            .child(icon("Copy01Icon", 13., t.c("text-secondary"))),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{TerminalTab, close_terminal_tab, line_matches_query};
    use super::*;

    #[test]
    fn asking_preserves_the_draft_and_indentation_and_escapes_inner_fences() {
        assert_eq!(
            append_terminal_block("已有草稿  \n", "  终端输出\n```\r\n"),
            Some("已有草稿\n\n````\n  终端输出\n```\n````\n".into()),
        );
        assert_eq!(
            append_terminal_block("", "output"),
            Some("```\noutput\n```\n".into()),
        );
        assert_eq!(append_terminal_block("keep", " \n\t"), None);
        assert_eq!(append_terminal_block("keep", ""), None);
    }

    #[test]
    fn forward_and_backward_drag_keep_unicode_and_only_real_line_breaks() {
        let output = Output::new(vec!["工作区 · ~/repo".into(), "行二 🎯 tail".into()]);
        let left = output.source.find("区").unwrap();
        let right = output.source.find(" tail").unwrap();
        for range in [selection_range(left, right), selection_range(right, left)] {
            assert_eq!(&output.source[range], "区 · ~/repo\n  行二 🎯");
        }
        assert!(selection_range(right, right).is_empty());
        assert_eq!(&output.source[output.initial_range(left, 2)], "工作区");
        assert_eq!(
            &output.source[output.initial_range(left, 3)],
            "# 工作区 · ~/repo"
        );
        assert_eq!(
            &output.source[output.initial_range(right - '🎯'.len_utf8(), 2)],
            "🎯"
        );
    }

    #[test]
    fn the_current_window_session_project_and_focused_tab_own_the_selection() {
        let mut panes = Panes::new(true);
        let idx = panes.ensure_project("habit-tracker");
        panes.ensure_project("notes-api");
        let original = Owner::current(&panes, 1, 0, "habit-tracker").unwrap();
        assert_ne!(
            Some(original),
            Owner::current(&panes, 2, 0, "habit-tracker")
        );
        assert_ne!(
            Some(original),
            Owner::current(&panes, 1, 1, "habit-tracker")
        );
        assert_ne!(Some(original), Owner::current(&panes, 1, 0, "notes-api"));
        assert_eq!(None, Owner::current(&panes, 1, 0, "unknown"));
        let ui = &mut panes.terminal.per_project[idx];
        ui.tabs.push(TerminalTab {
            id: 2,
            name: "right".into(),
            cwd: "repo".into(),
            linked_session: false,
        });
        ui.split_id = Some(2);
        ui.focused_side = TermSide::Right;
        let right = Owner::current(&panes, 1, 0, "habit-tracker").unwrap();
        assert_eq!(right.tab, 2);
        assert_ne!(right, original);
        close_terminal_tab(&mut panes.terminal.per_project[idx], 2);
        assert_eq!(
            Some(original),
            Owner::current(&panes, 1, 0, "habit-tracker")
        );
        close_terminal_tab(&mut panes.terminal.per_project[idx], original.tab);
        assert_eq!(None, Owner::current(&panes, 1, 0, "habit-tracker"));
    }

    #[test]
    fn whole_word_search_skips_partial_utf8_matches() {
        assert!(!line_matches_query("终端预览", "终端", false, true));
        assert!(line_matches_query("终端预览 终端", "终端", false, true));
    }

    #[test]
    fn overlay_highlights_preserves_ansi_around_search_and_selection() {
        let red: gpui::Hsla = gpui::rgb(0xff0000).into();
        let match_bg: gpui::Hsla = gpui::rgb(0xfde68a).into();
        let match_fg: gpui::Hsla = gpui::rgb(0x1c1917).into();
        let sel_bg: gpui::Hsla = gpui::rgb(0xf2581b).into();
        let ansi = vec![(
            0..12,
            HighlightStyle {
                color: Some(red),
                font_weight: Some(gpui::FontWeight::SEMIBOLD),
                ..Default::default()
            },
        )];
        let search = vec![(
            3..9,
            HighlightStyle {
                color: Some(match_fg),
                background_color: Some(match_bg),
                ..Default::default()
            },
        )];
        let with_search = overlay_highlights(ansi, &search);
        assert_eq!(with_search.len(), 3);
        assert_eq!(with_search[0].0, 0..3);
        assert_eq!(with_search[0].1.color, Some(red));
        assert_eq!(with_search[1].0, 3..9);
        assert_eq!(with_search[1].1.color, Some(match_fg));
        assert_eq!(with_search[1].1.background_color, Some(match_bg));
        assert_eq!(
            with_search[1].1.font_weight,
            Some(gpui::FontWeight::SEMIBOLD)
        );
        assert_eq!(with_search[2].0, 9..12);
        assert_eq!(with_search[2].1.color, Some(red));

        let with_selection = overlay_highlights(
            with_search,
            &[(
                6..11,
                HighlightStyle {
                    background_color: Some(sel_bg),
                    ..Default::default()
                },
            )],
        );
        assert_eq!(with_selection.len(), 5);
        assert_eq!(with_selection[2].0, 6..9);
        assert_eq!(with_selection[2].1.color, Some(match_fg));
        assert_eq!(with_selection[2].1.background_color, Some(sel_bg));
        assert_eq!(with_selection[3].0, 9..11);
        assert_eq!(with_selection[3].1.color, Some(red));
        assert_eq!(with_selection[3].1.background_color, Some(sel_bg));
    }
}
