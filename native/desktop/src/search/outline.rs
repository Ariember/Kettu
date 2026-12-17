use std::rc::Rc;

use gpui::{
    AnyElement, BoxShadow, ClipboardItem, Context, Entity, FontWeight, MouseButton, ScrollStrategy,
    SharedString, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    input::{Input, InputState},
    tooltip::Tooltip,
};

use crate::{
    Page, Workbench,
    layout::{BAND, GAP, HEADER},
    ui::{Theme, col, icon, row},
};

use super::index::{IndexStore, SessionStamp, marked_text, query_words, snippet_around};

#[derive(Clone, Debug)]
pub(super) struct OutlineItem {
    pub(super) turn_number: usize,
    pub(super) msg_ix: usize,
    pub(super) label: String,
    pub(super) snippet: Option<String>,
    pub(super) is_latest: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct OutlineCacheKey {
    session_ix: usize,
    stamp: SessionStamp,
    query: String,
    zh: bool,
}

#[derive(Default)]
pub(super) struct OutlineState {
    pub(super) selected: usize,
    pub(super) scroll: UniformListScrollHandle,
    cache_key: Option<OutlineCacheKey>,
    pub(super) words: Vec<String>,
    pub(super) total_turns: usize,
    pub(super) has_snippets: bool,
    pub(super) rows: Rc<Vec<OutlineItem>>,
}

impl OutlineState {
    pub(super) fn invalidate(&mut self) {
        self.cache_key = None;
    }

    pub(super) fn sync(
        &mut self,
        session_ix: usize,
        session: &crate::session::Session,
        raw_query: &str,
        t: Theme,
        store: &mut IndexStore,
    ) -> bool {
        let stamp = SessionStamp::of(session);
        let trimmed = raw_query.trim().to_owned();
        let key = OutlineCacheKey {
            session_ix,
            stamp,
            query: trimmed.clone(),
            zh: t.zh,
        };
        if self.cache_key.as_ref() == Some(&key) {
            return false;
        }
        let query_changed = self
            .cache_key
            .as_ref()
            .is_none_or(|prev| prev.query != trimmed || prev.session_ix != session_ix);
        self.cache_key = Some(key);
        self.words = query_words(&trimmed);

        let indexed = store.session(session_ix, session);
        self.total_turns = indexed.user_slots.len();
        let mut out = Vec::with_capacity(self.total_turns);
        let mut any_snippet = false;
        let no_text = t.tr("No text", "没有文字");

        for (turn_idx, &slot) in indexed.user_slots.iter().enumerate() {
            let entry = &indexed.entries[slot];
            let label = if entry.first_line.is_empty() {
                no_text.to_owned()
            } else {
                entry.first_line.clone()
            };
            let is_latest = turn_idx + 1 == self.total_turns;

            if self.words.is_empty() {
                out.push(OutlineItem {
                    turn_number: turn_idx + 1,
                    msg_ix: entry.msg_ix,
                    label,
                    snippet: None,
                    is_latest,
                });
            } else {
                let title_folded = entry.first_line.to_lowercase();
                let matches_all = self.words.iter().all(|w| {
                    title_folded.contains(w.as_str()) || entry.folded.contains(w.as_str())
                });
                if !matches_all {
                    continue;
                }
                let missing_in_title = self
                    .words
                    .iter()
                    .find(|w| !title_folded.contains(w.as_str()));
                let snippet = missing_in_title.map(|missing| {
                    any_snippet = true;
                    snippet_around(&entry.plain, std::slice::from_ref(missing), 0, 68).0
                });
                out.push(OutlineItem {
                    turn_number: turn_idx + 1,
                    msg_ix: entry.msg_ix,
                    label,
                    snippet,
                    is_latest,
                });
            }
        }

        self.has_snippets = any_snippet;
        self.rows = Rc::new(out);
        if self.rows.is_empty() {
            self.selected = 0;
        } else if query_changed {
            self.selected = 0;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        } else if self.selected >= self.rows.len() {
            self.selected = self.rows.len() - 1;
        }
        true
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.rows.len();
        if len == 0 {
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.selected = next;
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
    }

    pub(super) fn align_to_reading(&mut self, reading_msg_ix: Option<usize>) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        if let Some(target_msg) = reading_msg_ix
            && let Some(pos) = self.rows.iter().position(|r| r.msg_ix == target_msg)
        {
            self.selected = pos;
            self.scroll.scroll_to_item(pos, ScrollStrategy::Center);
            return;
        }
        self.selected = self.selected.min(self.rows.len() - 1);
    }
}

fn outline_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = t
        .c("border-default")
        .opacity(if t.dark { 0.85 } else { 0.65 });
    vec![
        BoxShadow::new(px(0.), px(1.), edge).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(14.), t.c("shell-scrim")).blur_radius(px(30.)),
    ]
}

impl Workbench {
    /// Determines the active user turn currently at or above the conversation scroll top.
    pub(super) fn current_reading_user_msg(&mut self, session_ix: usize) -> Option<usize> {
        let session = self.sessions.get(session_ix)?;
        let top_ix = session.list.logical_scroll_top().item_ix;
        let indexed = self.finder.index.session(session_ix, session);
        let mut current = indexed
            .user_slots
            .first()
            .map(|&slot| indexed.entries[slot].msg_ix);
        for &slot in &indexed.user_slots {
            let msg_ix = indexed.entries[slot].msg_ix;
            if msg_ix <= top_ix {
                current = Some(msg_ix);
            } else {
                break;
            }
        }
        current
    }

    pub(super) fn copy_outline_prompt(&mut self, msg_ix: usize, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get(self.active) else {
            return;
        };
        if let Some(crate::session::Message::User(text)) = session.messages.get(msg_ix)
            && !text.trim().is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            self.notice(self.theme.tr("Prompt copied", "已复制提示词"), cx);
        }
    }

    pub(super) fn accept_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.finder.outline.selected;
        if let Some(item) = self.finder.outline.rows.get(sel) {
            let msg_ix = item.msg_ix;
            self.jump_to_message(self.active, msg_ix, window, cx);
        }
    }

    pub(super) fn render_outline_panel(
        &mut self,
        w: f32,
        h: f32,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let active = self.active;
        let query_raw = input.read(cx).value().to_string();
        let trimmed = query_raw.trim().to_owned();
        let running = self.sessions.get(active).is_some_and(|s| s.running);

        if let Some(session) = self.sessions.get(active) {
            self.finder
                .outline
                .sync(active, session, &query_raw, t, &mut self.finder.index);
        }
        let reading_msg_ix = self.current_reading_user_msg(active);

        let pane = if self.page == Page::Chat {
            self.pane
        } else {
            None
        };
        let frame = self.layout.geometry(w, h, pane);
        let cell = self
            .split
            .pane_box(self.active, frame.content, frame.height);
        let card_w = (cell.map_or(w, |r| r.size.width.as_f32()) - 32.).clamp(260., 316.);
        let raw_left = if self.page == Page::Chat && frame.content > 0. {
            frame.left + cell.map_or(0., |r| r.left().as_f32()) + 24.
        } else {
            ((w - card_w) * 0.5).max(16.)
        };
        let left = raw_left.clamp(16., (w - card_w - 16.).max(16.));
        let top = if self.page == Page::Chat && frame.content > 0. {
            BAND + GAP + cell.map_or(0., |r| r.top().as_f32()) + HEADER + 10.
        } else {
            (h * 0.14).clamp(16., 100.)
        };

        let total_turns = self.finder.outline.total_turns;
        let matched_count = self.finder.outline.rows.len();
        let filtering = !self.finder.outline.words.is_empty();
        let count_text = if filtering {
            format!("{matched_count}/{total_turns}")
        } else if total_turns > 0 {
            total_turns.to_string()
        } else {
            String::new()
        };

        let field = Input::new(input)
            .appearance(false)
            .aria_label(t.tr("Filter messages", "筛选消息"));
        let clear_input = input.clone();
        let close_tip = t.tr("Close (Esc)", "关闭（Esc）");

        let header = row()
            .w_full()
            .h(px(42.))
            .flex_shrink_0()
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(7.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Search01Icon", 14., t.c("thread-muted")))
            .child(div().flex_1().min_w_0().child(field))
            .when(!query_raw.is_empty(), |el| {
                let clear_tip = t.tr("Clear", "清空");
                el.child(
                    row()
                        .id("outline-clear")
                        .role(gpui::Role::Button)
                        .aria_label(clear_tip)
                        .size(px(22.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| Tooltip::new(clear_tip).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            clear_input.update(cx, |state, cx| {
                                state.set_value(String::new(), window, cx);
                                state.focus(window, cx);
                            });
                            this.finder.outline.selected = 0;
                            cx.notify();
                        }))
                        .child(icon("CancelCircleIcon", 13., t.c("text-disabled"))),
                )
            })
            .when(!count_text.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(t.c("thread-faint"))
                        .child(count_text),
                )
            })
            .child(
                row()
                    .id("outline-close")
                    .role(gpui::Role::Button)
                    .aria_label(close_tip)
                    .size(px(24.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(close_tip).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))
                    .child(icon("Cancel01Icon", 13., t.c("thread-muted"))),
            );

        let bottom = cell.map_or(h, |r| BAND + GAP + r.bottom().as_f32());
        let max_body_h = (bottom - top - 88.).clamp(80., 400.);

        let body: AnyElement = if total_turns == 0 {
            col()
                .w_full()
                .py(px(26.))
                .px(px(16.))
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(t.tr("No messages in this session yet.", "当前会话还没有消息。")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("thread-faint"))
                        .text_center()
                        .child(t.tr(
                            "Your prompts appear here for quick jumping.",
                            "发送过的提示词会列在这里，方便快速跳转。",
                        )),
                )
                .into_any_element()
        } else if matched_count == 0 {
            let msg = if t.zh {
                format!("没有消息包含“{trimmed}”")
            } else {
                format!("No messages match “{trimmed}”")
            };
            div()
                .w_full()
                .py(px(26.))
                .px(px(14.))
                .text_center()
                .text_size(px(12.5))
                .text_color(t.c("thread-muted"))
                .child(msg)
                .into_any_element()
        } else {
            let rows = self.finder.outline.rows.clone();
            let words = Rc::new(self.finder.outline.words.clone());
            let selected = self.finder.outline.selected.min(rows.len() - 1);
            let two_line = self.finder.outline.has_snippets;
            let row_h = if two_line { 48.0f32 } else { 32.0f32 };
            let list_h = (rows.len() as f32 * row_h).min(max_body_h);
            let weak = cx.weak_entity();
            let mark_bg = t.c("match");
            let copy_tip = t.tr("Copy prompt", "复制提示词");

            let list_el = uniform_list("outline-items-list", rows.len(), move |range, _, _| {
                let mut out = Vec::with_capacity(range.len());
                for ix in range {
                    let item = &rows[ix];
                    let is_selected = ix == selected;
                    let is_reading = reading_msg_ix == Some(item.msg_ix);
                    let show_running = running && item.is_latest;
                    let msg_ix = item.msg_ix;
                    let weak_click = weak.clone();
                    let weak_hover = weak.clone();
                    let weak_copy = weak.clone();

                    let title_el = marked_text(&item.label, &words, mark_bg, None, None);

                    let text_col = if two_line {
                        let sub = item.snippet.as_deref().unwrap_or("");
                        let sub_el = marked_text(sub, &words, mark_bg, None, None);
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(div().w_full().truncate().child(title_el))
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(t.c("thread-faint"))
                                    .child(sub_el),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title_el)
                            .into_any_element()
                    };

                    let trailing = row()
                        .flex_shrink_0()
                        .gap(px(5.))
                        .when(show_running, |r| {
                            r.child(div().size(px(6.)).rounded(px(999.)).bg(t.c("send")))
                        })
                        .when(is_selected, |r| {
                            r.child(
                                row()
                                    .id(("outline-copy", ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(copy_tip)
                                    .size(px(20.))
                                    .justify_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(copy_tip).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = weak_copy.update(cx, |this, cx| {
                                            this.copy_outline_prompt(msg_ix, cx);
                                        });
                                    })
                                    .child(icon("Copy01Icon", 12., t.c("thread-muted"))),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(if is_selected || is_reading {
                                    t.c("thread-muted")
                                } else {
                                    t.c("thread-faint")
                                })
                                .child(SharedString::from(format!("#{}", item.turn_number))),
                        );

                    out.push(
                        row()
                            .id(("outline-row", ix))
                            .w_full()
                            .h(px(row_h))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(if is_reading {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_selected || is_reading {
                                t.c("thread-ink")
                            } else {
                                t.c("thread-muted")
                            })
                            .when(is_selected, |s| s.bg(t.c("bg-selected")))
                            .when(!is_selected, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                            .on_mouse_move(move |_, _, cx| {
                                let _ = weak_hover.update(cx, |this, cx| {
                                    if this.finder.outline.selected != ix {
                                        this.finder.outline.selected = ix;
                                        cx.notify();
                                    }
                                });
                            })
                            .on_click(move |_, window, cx| {
                                let _ = weak_click.update(cx, |this, cx| {
                                    this.finder.outline.selected = ix;
                                    this.jump_to_message(active, msg_ix, window, cx);
                                });
                            })
                            .when(is_reading, |r| {
                                r.child(
                                    div()
                                        .w(px(3.))
                                        .h(px(12.))
                                        .flex_shrink_0()
                                        .rounded(px(2.))
                                        .bg(t.c("attention-dot")),
                                )
                            })
                            .child(text_col)
                            .child(trailing),
                    );
                }
                out
            })
            .track_scroll(&self.finder.outline.scroll)
            .h(px(list_h));

            div()
                .w_full()
                .px(px(6.))
                .pt(px(4.))
                .pb(px(6.))
                .child(list_el)
                .into_any_element()
        };

        col()
            .id("finder-outline-card")
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.overlay = None;
                cx.notify();
            }))
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(card_w))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(outline_shadow(t))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .into_any_element()
    }
}
