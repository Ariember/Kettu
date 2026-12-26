use std::rc::Rc;

use gpui::{
    AnyElement, BoxShadow, Context, Entity, FontWeight, MouseButton, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    input::{Input, InputState},
    tooltip::Tooltip,
};

use crate::{
    Page, Workbench,
    actions::Overlay,
    layout::HEADER,
    ui::{Theme, col, icon, motion, row, test_target},
};

use super::{
    Mode,
    history_hits::{LocatorStatus, SessionFindHit, SessionFindRole, SessionNotice},
    index::{
        IndexStore, MAX_FIND_OCCURRENCES, MAX_SPANS_PER_ENTRY, MsgRole, SessionStamp,
        count_folded_spans, long_enough, marked_text, matches_all_words, query_words,
        snippet_around,
    },
};

#[derive(Clone, Copy, Debug)]
pub(super) struct FindEntryMatch {
    pub(super) msg_ix: usize,
    pub(super) occurrences: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FindCursor {
    pub(super) match_slot: usize,
    pub(super) occurrence: usize,
}

#[derive(Clone, Debug)]
pub(super) struct FindRowItem {
    pub(super) match_slot: usize,
    pub(super) msg_ix: usize,
    pub(super) role: MsgRole,
    pub(super) occurrence_ix: usize,
    pub(super) entry_occurrences: usize,
    pub(super) snippet: String,
    pub(super) active_span_in_snippet: Option<usize>,
}

#[derive(Clone, PartialEq, Eq)]
struct FindCacheKey {
    session_ix: usize,
    stamp: SessionStamp,
    query: String,
}

#[derive(Default)]
pub(super) struct FindState {
    pub(super) session_ix: Option<usize>,
    pub(super) cursor: Option<FindCursor>,
    pub(super) scroll: UniformListScrollHandle,
    cache_key: Option<FindCacheKey>,
    pub(super) words: Vec<String>,
    pub(super) ready: bool,
    pub(super) capped: bool,
    pub(super) total_occurrences: usize,
    pub(super) matches: Vec<FindEntryMatch>,
    pub(super) rows: Rc<Vec<FindRowItem>>,
}

impl FindState {
    pub(super) fn invalidate(&mut self) {
        self.cache_key = None;
    }

    pub(super) fn shift_for_prepended(&mut self, session_ix: usize, prepended: usize) {
        if prepended == 0 || self.session_ix != Some(session_ix) {
            return;
        }
        // Keep cache_key so the next sync treats the query as unchanged and
        // preserves the active match cursor on the shifted message index.
        for entry in &mut self.matches {
            entry.msg_ix += prepended;
        }
        if let Some(rows) = Rc::get_mut(&mut self.rows) {
            for row in rows {
                row.msg_ix += prepended;
            }
        }
    }

    pub(super) fn resolved_global_index(&self) -> Option<usize> {
        let cur = self.cursor?;
        if cur.match_slot >= self.matches.len() {
            return None;
        }
        let mut offset = 0usize;
        for m in self.matches.iter().take(cur.match_slot) {
            offset += m.occurrences;
        }
        let clamped = cur
            .occurrence
            .min(self.matches[cur.match_slot].occurrences.saturating_sub(1));
        Some(offset + clamped)
    }

    pub(super) fn sync(
        &mut self,
        session_ix: usize,
        session: &crate::session::Session,
        raw_query: &str,
        store: &mut IndexStore,
    ) -> bool {
        let stamp = SessionStamp::of(session);
        let trimmed = raw_query.trim().to_owned();
        let key = FindCacheKey {
            session_ix,
            stamp,
            query: trimmed.clone(),
        };
        if self.cache_key.as_ref() == Some(&key) {
            return false;
        }
        let same_query = self
            .cache_key
            .as_ref()
            .is_some_and(|prev| prev.session_ix == session_ix && prev.query == trimmed);
        let prev_msg_ix = self.cursor.and_then(|c| {
            self.matches
                .get(c.match_slot)
                .map(|m| (m.msg_ix, c.occurrence))
        });

        self.cache_key = Some(key);
        self.words = query_words(&trimmed);
        self.ready = long_enough(&self.words);
        self.matches.clear();
        self.total_occurrences = 0;
        self.capped = false;

        if !self.ready {
            self.cursor = None;
            self.rows = Rc::new(Vec::new());
            return true;
        }

        let indexed = store.session(session_ix, session);
        let mut rows = Vec::new();
        for entry in &indexed.entries {
            if !matches_all_words(&entry.folded, &self.words) {
                continue;
            }
            let remaining = MAX_FIND_OCCURRENCES.saturating_sub(self.total_occurrences);
            if remaining == 0 {
                self.capped = true;
                break;
            }
            let occ = count_folded_spans(
                &entry.folded,
                &self.words,
                remaining.min(MAX_SPANS_PER_ENTRY),
            )
            .max(1);
            let slot = self.matches.len();
            self.matches.push(FindEntryMatch {
                msg_ix: entry.msg_ix,
                occurrences: occ,
            });

            for occ_ix in 0..occ {
                self.total_occurrences += 1;
                let (snippet, active_span_in_snippet) =
                    snippet_around(&entry.plain, &self.words, occ_ix, 66);
                rows.push(FindRowItem {
                    match_slot: slot,
                    msg_ix: entry.msg_ix,
                    role: entry.role,
                    occurrence_ix: occ_ix,
                    entry_occurrences: occ,
                    snippet,
                    active_span_in_snippet,
                });
            }
            if self.total_occurrences >= MAX_FIND_OCCURRENCES {
                self.capped = true;
                break;
            }
        }
        self.rows = Rc::new(rows);

        if self.matches.is_empty() {
            self.cursor = None;
        } else if same_query
            && let Some((msg_ix, occ)) = prev_msg_ix
            && let Some(slot) = self.matches.iter().position(|m| m.msg_ix == msg_ix)
        {
            let clamped = occ.min(self.matches[slot].occurrences - 1);
            self.cursor = Some(FindCursor {
                match_slot: slot,
                occurrence: clamped,
            });
        } else {
            // Position at the newest matching message (first occurrence) on a new search.
            let newest = self.matches.len() - 1;
            self.cursor = Some(FindCursor {
                match_slot: newest,
                occurrence: 0,
            });
        }

        if let Some(global_ix) = self.resolved_global_index() {
            self.scroll
                .scroll_to_item(global_ix, ScrollStrategy::Nearest);
        }
        true
    }

    pub(super) fn select_message_index(&mut self, msg_ix: usize) -> bool {
        let Some(slot) = self.matches.iter().position(|m| m.msg_ix == msg_ix) else {
            return false;
        };
        self.cursor = Some(FindCursor {
            match_slot: slot,
            occurrence: 0,
        });
        if let Some(global_ix) = self.resolved_global_index() {
            self.scroll
                .scroll_to_item(global_ix, ScrollStrategy::Nearest);
        }
        true
    }

    pub(super) fn step(&mut self, direction: isize) -> Option<(usize, usize)> {
        if self.matches.is_empty() {
            return None;
        }
        let next = match self.cursor {
            None => {
                if direction >= 0 {
                    FindCursor {
                        match_slot: 0,
                        occurrence: 0,
                    }
                } else {
                    let last = self.matches.len() - 1;
                    FindCursor {
                        match_slot: last,
                        occurrence: self.matches[last].occurrences - 1,
                    }
                }
            }
            Some(cur) => {
                let slot = cur.match_slot.min(self.matches.len() - 1);
                let count = self.matches[slot].occurrences;
                let occ = cur.occurrence.min(count - 1);
                if direction >= 0 {
                    if occ + 1 < count {
                        FindCursor {
                            match_slot: slot,
                            occurrence: occ + 1,
                        }
                    } else {
                        FindCursor {
                            match_slot: (slot + 1) % self.matches.len(),
                            occurrence: 0,
                        }
                    }
                } else if occ > 0 {
                    FindCursor {
                        match_slot: slot,
                        occurrence: occ - 1,
                    }
                } else {
                    let prev_slot = (slot + self.matches.len() - 1) % self.matches.len();
                    FindCursor {
                        match_slot: prev_slot,
                        occurrence: self.matches[prev_slot].occurrences - 1,
                    }
                }
            }
        };
        self.cursor = Some(next);
        if let Some(global_ix) = self.resolved_global_index() {
            self.scroll
                .scroll_to_item(global_ix, ScrollStrategy::Nearest);
        }
        Some((self.matches[next.match_slot].msg_ix, next.occurrence))
    }
}

struct FindStatusArgs<'a> {
    active: usize,
    empty_session: bool,
    ready: bool,
    total: usize,
    page: &'a crate::host::OlderPageState,
    locator: &'a LocatorStatus,
    live_notice: Option<SessionNotice>,
    live_indexing: bool,
    live_capped: bool,
    has_live_results: bool,
    input: &'a Entity<InputState>,
}

fn find_icon_btn(
    id: &'static str,
    glyph: &'static str,
    tip: &'static str,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(tip)
        .size(px(26. * t.ui_scale()))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(7.))
        .when(enabled, |s| {
            s.cursor_pointer()
                .hover(|h| h.bg(t.c("bg-hover")))
                .active(|a| a.bg(t.c("bg-selected")))
        })
        .when(!enabled, |s| s.opacity(0.38))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icon(glyph, 14., t.c("text-secondary")))
}

fn role_meta(role: MsgRole, t: Theme) -> (&'static str, &'static str) {
    match role {
        MsgRole::User => ("Message01Icon", t.tr("You", "用户")),
        MsgRole::Assistant => ("BubbleChatIcon", t.tr("Reply", "回复")),
        MsgRole::Tool => ("FlowIcon", t.tr("Tool", "工具")),
        MsgRole::Permission => ("Clock01Icon", t.tr("Approval", "审批")),
    }
}

fn floating_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = t
        .c("border-default")
        .opacity(if t.dark { 0.85 } else { 0.65 });
    vec![
        BoxShadow::new(px(0.), px(1.), edge).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(12.), t.c("shell-scrim")).blur_radius(px(28.)),
    ]
}

impl Workbench {
    pub(crate) fn find_messages_prepended(&mut self, session_ix: usize, prepended: usize) {
        self.finder.find.shift_for_prepended(session_ix, prepended);
    }

    pub(super) fn on_find_query_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.finder.find_input.clone() else {
            return;
        };
        self.finder.session_find.clear_locator();
        self.cancel_session_reveal_for(Mode::Find);
        let query = input.read(cx).value().to_string();
        let active = self.active;
        let changed = if let Some(session) = self.sessions.get(active) {
            self.finder
                .find
                .sync(active, session, &query, &mut self.finder.index)
        } else {
            false
        };
        if changed
            && self.overlay == Some(Overlay::Find(Mode::Find))
            && let Some(cur) = self.finder.find.cursor
            && let Some(m) = self.finder.find.matches.get(cur.match_slot)
        {
            let msg_ix = m.msg_ix;
            self.reveal_find_message(active, msg_ix, true, window, cx);
            return;
        }
        cx.notify();
    }

    pub(super) fn step_find(
        &mut self,
        direction: isize,
        keep_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        if let Some((msg_ix, _)) = self.finder.find.step(direction) {
            self.reveal_find_message(active, msg_ix, keep_focus, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn pick_find_row(
        &mut self,
        global_ix: usize,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row_item) = self.finder.find.rows.get(global_ix).cloned() else {
            return;
        };
        self.finder.find.cursor = Some(FindCursor {
            match_slot: row_item.match_slot,
            occurrence: row_item.occurrence_ix,
        });
        let active = self.active;
        if close_after {
            self.jump_to_message(active, row_item.msg_ix, window, cx);
        } else {
            self.reveal_find_message(active, row_item.msg_ix, true, window, cx);
        }
    }

    /// Scrolls the active conversation list to `msg_ix` via `jump_to_message` while keeping the Find bar open.
    pub(super) fn reveal_find_message(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        keep_input_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.finder.find_input.clone();
        self.jump_to_message(session_ix, msg_ix, window, cx);
        self.overlay = Some(Overlay::Find(Mode::Find));
        if keep_input_focus && let Some(inp) = input {
            inp.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn render_find_panel(
        &mut self,
        w: f32,
        h: f32,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let active = self.active;
        let (query_raw, composing) = {
            let state = input.read(cx);
            (state.value().to_string(), state.is_composing())
        };
        let trimmed = query_raw.trim();
        let empty_session = self
            .sessions
            .get(active)
            .is_none_or(|s| s.messages.is_empty());

        if let Some(session) = self.sessions.get(active) {
            self.finder
                .find
                .sync(active, session, &query_raw, &mut self.finder.index);
        }

        let live_notice = self.sync_session_find(trimmed, composing, cx);
        let (unloaded_hits, live_indexing, live_capped, has_live_results) =
            if let Some(results) = self.finder.session_find.results() {
                let hits: Vec<SessionFindHit> = results
                    .matches
                    .iter()
                    .filter(|hit| {
                        self.host
                            .as_ref()
                            .and_then(|host| host.message_index(active, &hit.anchor))
                            .is_none()
                    })
                    .cloned()
                    .collect();
                (hits, results.indexing, results.capped, true)
            } else {
                (Vec::new(), false, false, false)
            };
        let locator = self.finder.session_find.locator.clone();
        let unloaded_count = unloaded_hits.len();
        let searching_history = matches!(live_notice, Some(SessionNotice::Loading));

        let pane = if self.page == Page::Chat {
            self.pane
        } else {
            None
        };
        let frame = self.layout.geometry(w, h, pane);
        let cell = self
            .split
            .pane_box(self.active, frame.content, frame.height);
        let scale = t.ui_scale();
        let card_w = (cell.map_or(w, |r| r.size.width.as_f32()) - 32.)
            .clamp(300. * scale, 384. * scale)
            .min((w - 32.).max(0.));
        let right_anchor = if self.page == Page::Chat && frame.content > 0. {
            frame.left + cell.map_or(frame.content, |r| r.right().as_f32()) - 20.
        } else {
            w - 24.
        };
        let left = (right_anchor - card_w).clamp(16., (w - card_w - 16.).max(16.));
        let top = if self.page == Page::Chat && frame.content > 0. {
            cell.map_or(0., |r| r.top().as_f32()) + HEADER + 10.
        } else {
            HEADER + 10.
        };

        let total = self.finder.find.total_occurrences;
        let ready = self.finder.find.ready;
        let capped = self.finder.find.capped;
        let current_num = self
            .finder
            .find
            .resolved_global_index()
            .map_or(0, |ix| ix + 1);

        let (count_label, is_none_state) = if !ready {
            (String::new(), false)
        } else if total > 0 {
            let plus = if capped { "+" } else { "" };
            if unloaded_count > 0 {
                let hist_plus = if live_capped { "+" } else { "" };
                (
                    format!("{current_num} / {total}{plus} (+{unloaded_count}{hist_plus})"),
                    false,
                )
            } else {
                (format!("{current_num} / {total}{plus}"), false)
            }
        } else if unloaded_count > 0 {
            let hist_plus = if live_capped { "+" } else { "" };
            (format!("+{unloaded_count}{hist_plus}"), false)
        } else if searching_history {
            ("…".to_owned(), false)
        } else {
            (t.tr("No results", "无结果").to_owned(), true)
        };

        let note: Option<&'static str> = if empty_session {
            Some(t.tr("No messages in this session yet.", "当前会话还没有消息。"))
        } else if !trimmed.is_empty() && !ready {
            Some(t.tr("Type at least 2 characters", "至少输入 2 个字"))
        } else {
            None
        };

        let field = Input::new(input)
            .appearance(false)
            .aria_label(t.tr("Find in this session", "在会话中查找"));

        let clear_input = input.clone();
        let bar = row()
            .w_full()
            .h(px(38. * scale))
            .pl(px(11.))
            .pr(px(6.))
            .gap(px(4.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(floating_shadow(t))
            .child(div().mr(px(4.)).flex_shrink_0().child(icon(
                "Search01Icon",
                14.,
                t.c("text-tertiary"),
            )))
            .child(super::finder_field(field, cx))
            .when(!query_raw.is_empty(), |el| {
                let clear_tip = t.tr("Clear", "清空");
                el.child(
                    row()
                        .id("find-clear")
                        .role(gpui::Role::Button)
                        .aria_label(clear_tip)
                        .size(px(22. * scale))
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
                            this.finder.find.cursor = None;
                            this.finder.session_find.reset();
                            this.cancel_session_reveal_for(Mode::Find);
                            cx.notify();
                        }))
                        .child(icon("CancelCircleIcon", 13., t.c("text-disabled"))),
                )
            })
            .when(!count_label.is_empty(), |el| {
                el.child(
                    div()
                        .min_w(px(46.))
                        .pr(px(4.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(12. * scale))
                        .text_color(if is_none_state {
                            t.c("danger")
                        } else {
                            t.c("text-tertiary")
                        })
                        .child(count_label),
                )
            })
            .child(
                find_icon_btn(
                    "find-prev",
                    "ArrowUp01Icon",
                    t.tr("Previous match (Shift+Enter)", "上一条（Shift+Enter）"),
                    total > 0,
                    t,
                )
                .when(total > 0, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.step_find(-1, true, window, cx);
                    }))
                }),
            )
            .child(
                find_icon_btn(
                    "find-next",
                    "ArrowDown01Icon",
                    t.tr("Next match (Enter)", "下一条（Enter）"),
                    total > 0,
                    t,
                )
                .when(total > 0, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.step_find(1, true, window, cx);
                    }))
                }),
            )
            .child(
                find_icon_btn(
                    "find-close",
                    "Cancel01Icon",
                    t.tr("Close (Esc)", "关闭（Esc）"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_finder(Mode::Find, window, cx);
                })),
            );

        let page = self.older_page_state(active);
        let status_strip = self.build_find_status_strip(
            FindStatusArgs {
                active,
                empty_session,
                ready,
                total,
                page: &page,
                locator: &locator,
                live_notice,
                live_indexing,
                live_capped,
                has_live_results,
                input,
            },
            cx,
        );
        let show_scope_banner = status_strip.is_some();

        let mut container = test_target(col(), "session-find-dialog")
            .id("finder-find-panel")
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.dismiss_finder(Mode::Find, window, cx);
            }))
            .relative()
            .w_full()
            .text_size(px(t.ui))
            .line_height(px(18. * scale))
            .gap(px(6.))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(bar);

        if let Some(scope_strip) = status_strip {
            container = container.child(scope_strip);
        }

        if let Some(note_text) = note {
            container = container.child(
                row().justify_end().child(
                    div()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(8.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .shadow(floating_shadow(t))
                        .text_size(px(12. * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(note_text),
                ),
            );
        } else {
            let list_offset = (if show_scope_banner { 126. } else { 88. }) * scale;
            let avail_h = (h - top - list_offset).clamp(132. * scale, 340. * scale);
            let has_earlier = ready && !unloaded_hits.is_empty();
            let local_budget = if has_earlier {
                (avail_h * 0.56).clamp(96. * scale, 210. * scale)
            } else {
                avail_h.min(286. * scale)
            };

            if ready && total > 0 {
                let rows = self.finder.find.rows.clone();
                let words = Rc::new(self.finder.find.words.clone());
                let active_global = self.finder.find.resolved_global_index();
                let row_h = 44. * scale;
                let list_h = (rows.len() as f32 * row_h).min(local_budget);
                let weak = cx.weak_entity();
                let passive_mark = t.c("match");
                let active_mark = t
                    .c("attention-dot")
                    .opacity(if t.dark { 0.36 } else { 0.28 });

                let list_el = uniform_list("find-matches-list", rows.len(), move |range, _, _| {
                    let mut out = Vec::with_capacity(range.len());
                    for ix in range {
                        let item = &rows[ix];
                        let is_active = active_global == Some(ix);
                        let (role_icon, role_label) = role_meta(item.role, t);
                        let weak_click = weak.clone();
                        let snippet_el = marked_text(
                            &item.snippet,
                            &words,
                            passive_mark,
                            is_active.then_some(item.active_span_in_snippet).flatten(),
                            Some(active_mark),
                        );
                        let occ_tag = if item.entry_occurrences > 1 {
                            format!(
                                "#{} · {}/{}",
                                item.msg_ix + 1,
                                item.occurrence_ix + 1,
                                item.entry_occurrences
                            )
                        } else {
                            format!("#{}", item.msg_ix + 1)
                        };

                        out.push(
                            col()
                                .id(("find-hit", ix))
                                .w_full()
                                .h(px(row_h))
                                .px(px(10.))
                                .justify_center()
                                .gap(px(2.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .when(is_active, |s| s.bg(t.c("bg-selected")))
                                .when(!is_active, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                                .on_click(move |ev: &gpui::ClickEvent, window, cx| {
                                    let close_after = ev.click_count() >= 2;
                                    let _ = weak_click.update(cx, |this, cx| {
                                        this.pick_find_row(ix, close_after, window, cx);
                                    });
                                })
                                .child(
                                    row()
                                        .w_full()
                                        .justify_between()
                                        .gap(px(6.))
                                        .child(
                                            row()
                                                .gap(px(5.))
                                                .child(icon(
                                                    role_icon,
                                                    12.,
                                                    if is_active {
                                                        t.c("attention")
                                                    } else {
                                                        t.c("text-tertiary")
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(px(11. * scale))
                                                        .font_weight(if is_active {
                                                            FontWeight::MEDIUM
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_active {
                                                            t.c("shell-ink")
                                                        } else {
                                                            t.c("text-tertiary")
                                                        })
                                                        .child(role_label),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11. * scale))
                                                .text_color(t.c("text-disabled"))
                                                .child(SharedString::from(occ_tag)),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(px(12. * scale))
                                        .text_color(if is_active {
                                            t.c("shell-ink")
                                        } else {
                                            t.c("text-secondary")
                                        })
                                        .child(snippet_el),
                                ),
                        );
                    }
                    out
                })
                .track_scroll(&self.finder.find.scroll)
                .h(px(list_h));

                container = container.child(
                    col()
                        .w_full()
                        .p(px(4.))
                        .rounded(px(12.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .shadow(floating_shadow(t))
                        .overflow_hidden()
                        .child(div().relative().child(list_el).child(crate::ui::scrollbar(
                            "find-matches-scrollbar",
                            &self.finder.find.scroll,
                            t,
                        ))),
                );
            }

            if has_earlier {
                let earlier_budget = if total > 0 {
                    (avail_h - local_budget - 34. * scale).clamp(68. * scale, 150. * scale)
                } else {
                    avail_h.min(240. * scale)
                };
                let hits = Rc::new(unloaded_hits);
                let row_h = 34. * scale;
                let list_h = (hits.len() as f32 * row_h).min(earlier_budget);
                let locating_anchor = match &locator {
                    LocatorStatus::Loading { anchor } => Some(anchor.clone()),
                    _ => None,
                };
                let header_label = if t.zh {
                    format!("更早历史中的匹配（{}）", hits.len())
                } else {
                    format!("Earlier in history ({})", hits.len())
                };
                let weak = cx.weak_entity();
                let list_el =
                    uniform_list("find-history-hits-list", hits.len(), move |range, _, _| {
                        let mut out = Vec::with_capacity(range.len());
                        for ix in range {
                            let hit = &hits[ix];
                            let is_locating =
                                locating_anchor.as_deref() == Some(hit.anchor.as_str());
                            let (role_icon, role_label) = match hit.role {
                                SessionFindRole::User => ("Message01Icon", t.tr("You", "用户")),
                                SessionFindRole::Agent => ("BubbleChatIcon", t.tr("Reply", "回复")),
                            };
                            let status_text = if is_locating {
                                t.tr("Locating…", "正在定位…")
                            } else {
                                t.tr("Earlier message", "更早消息")
                            };
                            let occ_label =
                                hit.occurrences.filter(|&n| n > 1).map(|n| format!("×{n}"));
                            let anchor = hit.anchor.clone();
                            let weak_click = weak.clone();

                            out.push(
                                row()
                                    .id(("find-history-hit", ix))
                                    .w_full()
                                    .h(px(row_h))
                                    .px(px(10.))
                                    .gap(px(6.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .when(is_locating, |s| s.bg(t.c("bg-selected")))
                                    .when(!is_locating, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                                    .on_click(move |ev: &gpui::ClickEvent, window, cx| {
                                        let keep_overlay = ev.click_count() < 2;
                                        let anchor = anchor.clone();
                                        let _ = weak_click.update(cx, |this, cx| {
                                            this.locate_session_find_anchor(
                                                active,
                                                anchor,
                                                keep_overlay,
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .child(icon(
                                        role_icon,
                                        12.,
                                        if is_locating {
                                            t.c("attention")
                                        } else {
                                            t.c("text-tertiary")
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5 * scale))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_locating {
                                                t.c("shell-ink")
                                            } else {
                                                t.c("text-secondary")
                                            })
                                            .child(role_label),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5 * scale))
                                            .text_color(t.c("text-tertiary"))
                                            .child(status_text),
                                    )
                                    .when_some(occ_label, |el, badge| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(11. * scale))
                                                .text_color(t.c("text-disabled"))
                                                .child(SharedString::from(badge)),
                                        )
                                    }),
                            );
                        }
                        out
                    })
                    .track_scroll(&self.finder.session_find.scroll)
                    .h(px(list_h));

                container = container.child(
                    col()
                        .w_full()
                        .p(px(4.))
                        .gap(px(2.))
                        .rounded(px(12.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .shadow(floating_shadow(t))
                        .overflow_hidden()
                        .child(
                            row()
                                .w_full()
                                .px(px(8.))
                                .pt(px(3.))
                                .pb(px(2.))
                                .gap(px(5.))
                                .child(icon("Clock01Icon", 11., t.c("text-tertiary")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11. * scale))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-tertiary"))
                                        .child(SharedString::from(header_label)),
                                ),
                        )
                        .child(div().relative().child(list_el).child(crate::ui::scrollbar(
                            "find-history-scrollbar",
                            &self.finder.session_find.scroll,
                            t,
                        ))),
                );
            }
        }

        div()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(card_w))
            .child(motion::enter(
                container,
                "session-find-enter",
                (0., -4.),
                150,
                t,
            ))
            .into_any_element()
    }

    fn build_find_status_strip(
        &self,
        args: FindStatusArgs<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let FindStatusArgs {
            active,
            empty_session,
            ready,
            total,
            page,
            locator,
            live_notice,
            live_indexing,
            live_capped,
            has_live_results,
            input,
        } = args;
        let t = self.theme;
        let scale = t.ui_scale();
        let strip_base = |id: &'static str, is_alert: bool, label: SharedString| {
            row()
                .id(id)
                .role(if is_alert {
                    gpui::Role::Alert
                } else {
                    gpui::Role::Status
                })
                .aria_label(label)
                .w_full()
                .px(px(10.))
                .py(px(5.))
                .gap(px(6.))
                .rounded(px(9.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(floating_shadow(t))
                .text_size(px(11.5 * scale))
        };

        match locator {
            LocatorStatus::Loading { .. } => {
                let label = t.tr("Locating earlier match…", "正在定位更早匹配…");
                let cancel = t.tr("Cancel", "取消");
                return Some(
                    strip_base("find-scope-strip", false, SharedString::from(label))
                        .child(icon("Clock01Icon", 12., t.c("text-tertiary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("text-tertiary"))
                                .child(label),
                        )
                        .child(
                            row()
                                .id("find-locator-cancel")
                                .role(gpui::Role::Button)
                                .aria_label(cancel)
                                .h(px(20. * scale))
                                .px(px(6.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5 * scale))
                                .text_color(t.c("text-secondary"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_find_locator(cx);
                                }))
                                .child(cancel),
                        )
                        .into_any_element(),
                );
            }
            LocatorStatus::Paused {
                anchor,
                pages_loaded,
            } => {
                let msg = if t.zh {
                    format!("已加载 {pages_loaded} 页更早消息，匹配更靠前")
                } else {
                    format!("Loaded {pages_loaded} earlier pages; match is further back")
                };
                let cont = t.tr("Continue loading", "继续加载");
                let cancel = t.tr("Cancel", "取消");
                let anchor_continue = anchor.clone();
                return Some(
                    strip_base("find-scope-strip", false, SharedString::from(msg.clone()))
                        .child(icon("Clock01Icon", 12., t.c("text-tertiary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("text-tertiary"))
                                .child(SharedString::from(msg)),
                        )
                        .child(
                            row()
                                .id("find-locator-continue")
                                .role(gpui::Role::Button)
                                .aria_label(cont)
                                .h(px(20. * scale))
                                .px(px(7.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .text_size(px(11.5 * scale))
                                .text_color(t.c("control-on"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.locate_session_find_anchor(
                                        active,
                                        anchor_continue.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(cont),
                        )
                        .child(
                            row()
                                .id("find-locator-cancel")
                                .role(gpui::Role::Button)
                                .aria_label(cancel)
                                .h(px(20. * scale))
                                .px(px(6.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5 * scale))
                                .text_color(t.c("text-secondary"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_find_locator(cx);
                                }))
                                .child(cancel),
                        )
                        .into_any_element(),
                );
            }
            LocatorStatus::Failed { anchor, code } => {
                let msg = code
                    .as_deref()
                    .map(|c| crate::host::page_error_label(c, t))
                    .unwrap_or_else(|| {
                        t.tr("Could not load earlier messages.", "无法加载更早的消息。")
                    });
                let retry = t.tr("Retry", "重试");
                let anchor_retry = anchor.clone();
                return Some(
                    strip_base("find-scope-strip", true, SharedString::from(msg))
                        .child(icon("AlertCircleIcon", 12., t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("danger"))
                                .child(msg),
                        )
                        .child(
                            row()
                                .id("find-locator-retry")
                                .role(gpui::Role::Button)
                                .aria_label(retry)
                                .h(px(20. * scale))
                                .px(px(7.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5 * scale))
                                .text_color(t.c("text-primary"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.locate_session_find_anchor(
                                        active,
                                        anchor_retry.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(retry),
                        )
                        .into_any_element(),
                );
            }
            LocatorStatus::NotFound => {
                let msg = t.tr(
                    "Could not locate that message in history.",
                    "未能在会话历史中定位该消息。",
                );
                let dismiss_tip = t.tr("Dismiss", "关闭提示");
                return Some(
                    strip_base("find-scope-strip", false, SharedString::from(msg))
                        .child(icon("InformationCircleIcon", 12., t.c("text-tertiary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("text-tertiary"))
                                .child(msg),
                        )
                        .child(
                            row()
                                .id("find-locator-dismiss")
                                .role(gpui::Role::Button)
                                .aria_label(dismiss_tip)
                                .size(px(20. * scale))
                                .justify_center()
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_find_locator(cx);
                                }))
                                .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                        )
                        .into_any_element(),
                );
            }
            LocatorStatus::Idle => {}
        }

        let load_input = input.clone();
        if !empty_session && page.loading {
            let label = t.tr("Loading earlier messages…", "正在加载更早的消息…");
            return Some(
                strip_base("find-scope-strip", false, SharedString::from(label))
                    .py(px(6.))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("Clock01Icon", 12., t.c("text-tertiary")))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .into_any_element(),
            );
        }
        if !empty_session && let Some(err) = page.error.as_deref() {
            let msg = crate::host::page_error_label(err, t);
            let retry = t.tr("Retry", "重试");
            return Some(
                strip_base("find-scope-strip", true, SharedString::from(msg))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c("danger"))
                            .child(msg),
                    )
                    .child(
                        row()
                            .id("find-load-older")
                            .role(gpui::Role::Button)
                            .aria_label(retry)
                            .h(px(20. * scale))
                            .px(px(7.))
                            .rounded(px(5.))
                            .flex_shrink_0()
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .text_size(px(11.5 * scale))
                            .text_color(t.c("text-primary"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.load_older_page(active, cx);
                                load_input.update(cx, |state, cx| state.focus(window, cx));
                            }))
                            .child(retry),
                    )
                    .into_any_element(),
            );
        }

        if let Some(notice) = live_notice {
            let msg = notice.find_label_for(t, self.is_remote_workspace());
            let is_err = notice.is_error();
            let mut strip = strip_base("find-scope-strip", is_err, SharedString::from(msg))
                .child(icon(
                    if is_err {
                        "AlertCircleIcon"
                    } else {
                        "Clock01Icon"
                    },
                    12.,
                    if is_err {
                        t.c("danger")
                    } else {
                        t.c("text-tertiary")
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if is_err {
                            t.c("danger")
                        } else {
                            t.c("text-tertiary")
                        })
                        .child(msg),
                );
            if notice.retryable() {
                let retry = t.tr("Retry", "重试");
                let focus_input = input.clone();
                strip = strip.child(
                    row()
                        .id("find-history-retry")
                        .role(gpui::Role::Button)
                        .aria_label(retry)
                        .h(px(20. * scale))
                        .px(px(7.))
                        .rounded(px(5.))
                        .flex_shrink_0()
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(11.5 * scale))
                        .text_color(t.c("text-primary"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.retry_session_find(cx);
                            focus_input.update(cx, |state, cx| state.focus(window, cx));
                        }))
                        .child(retry),
                );
            } else if matches!(
                notice,
                SessionNotice::Unsupported | SessionNotice::Restricted | SessionNotice::Offline
            ) && page.has_more
            {
                let action = t.tr("Load earlier", "加载更早");
                strip = strip.child(
                    row()
                        .id("find-load-older")
                        .role(gpui::Role::Button)
                        .aria_label(action)
                        .h(px(20. * scale))
                        .px(px(7.))
                        .rounded(px(5.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(11.5 * scale))
                        .text_color(t.c("control-on"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.load_older_page(active, cx);
                            load_input.update(cx, |state, cx| state.focus(window, cx));
                        }))
                        .child(action),
                );
            }
            return Some(strip.into_any_element());
        }

        if live_indexing {
            let msg = t.tr(
                "History index is updating; results may be incomplete.",
                "历史索引正在更新，结果可能不完整。",
            );
            let refresh = t.tr("Refresh", "刷新");
            let focus_input = input.clone();
            return Some(
                strip_base("find-scope-strip", false, SharedString::from(msg))
                    .child(icon("Clock01Icon", 12., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c("text-tertiary"))
                            .child(msg),
                    )
                    .child(
                        row()
                            .id("find-history-refresh")
                            .role(gpui::Role::Button)
                            .aria_label(refresh)
                            .h(px(20. * scale))
                            .px(px(7.))
                            .rounded(px(5.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(11.5 * scale))
                            .text_color(t.c("control-on"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.retry_session_find(cx);
                                focus_input.update(cx, |state, cx| state.focus(window, cx));
                            }))
                            .child(refresh),
                    )
                    .into_any_element(),
            );
        }

        if live_capped {
            let msg = t.tr(
                "Showing the first 500 earlier matches.",
                "仅显示前 500 条更早匹配。",
            );
            return Some(
                strip_base("find-scope-strip", false, SharedString::from(msg))
                    .child(icon("InformationCircleIcon", 12., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c("text-tertiary"))
                            .child(msg),
                    )
                    .into_any_element(),
            );
        }

        if !empty_session && page.has_more && !has_live_results {
            let hint = if ready && total == 0 {
                t.tr("Not found in loaded messages", "已加载消息中无匹配")
            } else {
                t.tr("Searching loaded messages only", "仅在已加载消息中查找")
            };
            let action = t.tr("Load earlier", "加载更早");
            return Some(
                strip_base("find-scope-strip", false, SharedString::from(hint))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c("text-tertiary"))
                            .child(hint),
                    )
                    .child(
                        row()
                            .id("find-load-older")
                            .role(gpui::Role::Button)
                            .aria_label(action)
                            .h(px(20. * scale))
                            .px(px(7.))
                            .rounded(px(5.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .text_size(px(11.5 * scale))
                            .text_color(t.c("control-on"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.load_older_page(active, cx);
                                load_input.update(cx, |state, cx| state.focus(window, cx));
                            }))
                            .child(action),
                    )
                    .into_any_element(),
            );
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message, Session};

    #[test]
    fn prepending_older_page_preserves_current_match_cursor_and_discovers_older_matches() {
        let mut session = Session::new(
            "/repo".into(),
            "Long thread",
            FAKE_AGENT,
            vec![
                Message::User("recent alpha one".into()),
                Message::Assistant("recent alpha two".into()),
            ],
        );
        let mut store = IndexStore::default();
        let mut find = FindState {
            session_ix: Some(0),
            ..Default::default()
        };

        assert!(find.sync(0, &session, "alpha", &mut store));
        assert_eq!(find.matches.len(), 2);
        // Step back from newest (msg 1) to msg 0.
        assert_eq!(find.step(-1), Some((0, 0)));

        // Simulate prepending 2 older messages, one of which also matches "alpha".
        session.invalidate_messages(0);
        session.messages.splice(
            0..0,
            vec![
                Message::User("earlier alpha zero".into()),
                Message::Assistant("unrelated older reply".into()),
            ],
        );
        find.shift_for_prepended(0, 2);

        assert!(find.sync(0, &session, "alpha", &mut store));
        assert_eq!(find.matches.len(), 3);
        // Cursor stays on the same message ("recent alpha one"), now at msg_ix 2 (slot 1).
        assert_eq!(
            find.cursor,
            Some(FindCursor {
                match_slot: 1,
                occurrence: 0,
            })
        );
        assert_eq!(find.matches[1].msg_ix, 2);
        assert_eq!(find.matches[0].msg_ix, 0);
    }
}
