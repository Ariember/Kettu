use std::{cell::OnceCell, collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, BoxShadow, ClipboardItem, Context, Entity, FontWeight, MouseButton, ScrollStrategy,
    SharedString, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    input::{Input, InputState},
    tooltip::Tooltip,
};
use time::{OffsetDateTime, UtcOffset};

use crate::{
    Page, Pane, Workbench,
    actions::Overlay,
    layout::HEADER,
    session::Message,
    shell::terminal_dock,
    ui::{Theme, col, icon, motion, row, test_target},
};

use super::{
    Mode,
    history_hits::{
        LocatorStatus, OutlineAction, SessionNotice, SessionOutlineEntry, bound_session_key,
    },
    index::{fold_str, index_message, marked_text, query_words},
};

#[derive(Clone, Debug)]
pub(super) struct OutlineItem {
    pub(super) turn_number: usize,
    pub(super) msg_ix: Option<usize>,
    pub(super) anchor: Option<String>,
    at: Option<u64>,
    local_time: OnceCell<Option<OffsetDateTime>>,
    pub(super) label: String,
    pub(super) snippet: Option<String>,
    pub(super) is_latest: bool,
}

impl OutlineItem {
    fn trailing_label(&self, now: OffsetDateTime, zh: bool) -> String {
        // Only resolve the local zone for rows the virtual list actually displays.
        self.local_time
            .get_or_init(|| self.at.and_then(outline_local_time))
            .map(|at| format_outline_time(at, now, zh))
            .unwrap_or_else(|| format!("#{}", self.turn_number))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct OutlineCacheKey {
    session_ix: usize,
    len: usize,
    history_revision: u64,
    user_tail_revision: Option<u64>,
    zh: bool,
    outline_summaries: bool,
    remote_revision: u64,
}

#[derive(Clone, Copy)]
pub(super) struct OutlineSyncInput<'a> {
    pub(super) session_ix: usize,
    pub(super) session: &'a crate::session::Session,
    pub(super) raw_query: &'a str,
    pub(super) theme: Theme,
    pub(super) outline_summaries: bool,
    pub(super) host: Option<&'a crate::host::Host>,
    pub(super) remote: Option<&'a [SessionOutlineEntry]>,
    pub(super) remote_revision: u64,
}

struct OutlineTurn {
    msg_ix: Option<usize>,
    anchor: Option<String>,
    at: Option<u64>,
    label: String,
    folded_label: String,
    plain: String,
    folded: String,
}

impl OutlineSyncInput<'_> {
    fn key(&self) -> OutlineCacheKey {
        OutlineCacheKey {
            session_ix: self.session_ix,
            len: self.session.messages.len(),
            history_revision: self.session.history_revision,
            // Streaming assistant and tool text cannot change a prompt.
            user_tail_revision: matches!(self.session.messages.last(), Some(Message::User(_)))
                .then_some(self.session.tail_revision),
            zh: self.theme.zh,
            outline_summaries: self.outline_summaries,
            remote_revision: self.remote_revision,
        }
    }

    fn turns(&self, loaded: &mut Vec<usize>) -> Vec<OutlineTurn> {
        loaded.clear();
        let mut by_anchor = HashMap::new();
        let mut local = Vec::new();
        for (msg_ix, msg) in self.session.messages.iter().enumerate() {
            if !matches!(msg, Message::User(_)) {
                continue;
            }
            let Some(prompt) = index_message(msg_ix, msg) else {
                continue;
            };
            loaded.push(msg_ix);
            let anchor = self
                .host
                .and_then(|h| h.message_anchor(self.session_ix, msg_ix));
            if self.remote.is_some()
                && let Some(anchor) = anchor
            {
                by_anchor.entry(anchor).or_insert(local.len());
            }
            local.push(Some(OutlineTurn {
                msg_ix: Some(msg_ix),
                anchor: anchor.map(str::to_owned),
                at: None,
                label: prompt.first_line.chars().take(120).collect(),
                folded_label: String::new(),
                plain: prompt.plain,
                folded: prompt.folded,
            }));
        }

        let remote = self.remote.unwrap_or_default();
        let mut turns = Vec::with_capacity(remote.len().max(local.len()));
        for entry in remote {
            let mut turn = by_anchor
                .get(entry.anchor.as_str())
                .and_then(|&slot| local[slot].take())
                .unwrap_or_else(|| {
                    let text = entry
                        .body
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&entry.text);
                    OutlineTurn {
                        msg_ix: None,
                        anchor: Some(entry.anchor.clone()),
                        at: None,
                        label: String::new(),
                        folded_label: String::new(),
                        plain: text.to_owned(),
                        folded: fold_str(text),
                    }
                });
            turn.at = entry.at;
            if self.outline_summaries
                && let Some(title) = &entry.title
            {
                turn.label.clone_from(title);
            } else if turn.label.is_empty() {
                turn.label.clone_from(&entry.text);
            }
            turns.push(turn);
        }

        // A newly sent prompt may predate the next stored outline snapshot.
        turns.extend(local.into_iter().flatten());
        for turn in &mut turns {
            if turn.label.is_empty() {
                turn.label = self.theme.tr("No text", "没有文字").to_owned();
            }
            turn.folded_label = fold_str(&turn.label);
        }
        turns
    }
}

// The host bounds previews. Local prompts can be much longer, so slice only the visible context.
fn outline_snippet(plain: &str, folded_start: usize) -> String {
    let mut offset = 0;
    let at = if plain.is_ascii() {
        folded_start
    } else {
        plain
            .char_indices()
            .find_map(|(pos, ch)| {
                offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                (offset > folded_start).then_some(pos)
            })
            .unwrap_or(plain.len())
    };
    let mut from = plain[..at]
        .char_indices()
        .rev()
        .nth(11)
        .map_or(0, |(pos, _)| pos);
    if from > 0
        && let Some(space) = plain[from..at].find(' ')
    {
        from += space + 1;
    }
    let mut line = String::new();
    if from > 0 {
        line.push('…');
    }
    line.extend(plain[from..].chars().take(80));
    line
}

#[derive(Default)]
pub(super) struct OutlineState {
    pub(super) selected: usize,
    pub(super) scroll: UniformListScrollHandle,
    cache_key: Option<OutlineCacheKey>,
    query: String,
    turns: Vec<OutlineTurn>,
    loaded: Vec<usize>,
    pub(super) words: Rc<Vec<String>>,
    pub(super) has_snippets: bool,
    pub(super) rows: Rc<Vec<OutlineItem>>,
}

impl OutlineState {
    pub(super) fn invalidate(&mut self) {
        self.cache_key = None;
        self.turns.clear();
    }

    pub(super) fn sync(&mut self, input: OutlineSyncInput<'_>) -> bool {
        let key = input.key();
        let query = input.raw_query.trim();
        let new_query = self.query != query
            || self
                .cache_key
                .is_none_or(|prev| prev.session_ix != key.session_ix);
        if self.cache_key != Some(key) {
            self.turns = input.turns(&mut self.loaded);
            self.cache_key = Some(key);
        } else if !new_query {
            return false;
        }
        if new_query {
            self.query = query.to_owned();
            self.words = Rc::new(query_words(query));
        }

        let mut out = Vec::with_capacity(self.turns.len());
        self.has_snippets = false;
        'turns: for (turn_idx, turn) in self.turns.iter().enumerate() {
            let mut first_match = None;
            for word in self.words.iter() {
                if !turn.folded_label.contains(word) {
                    let Some(at) = turn.folded.find(word) else {
                        continue 'turns;
                    };
                    first_match.get_or_insert(at);
                }
            }
            self.has_snippets |= first_match.is_some();
            out.push(OutlineItem {
                turn_number: turn_idx + 1,
                msg_ix: turn.msg_ix,
                anchor: turn.anchor.clone(),
                at: turn.at,
                local_time: OnceCell::new(),
                label: turn.label.clone(),
                snippet: first_match.map(|at| outline_snippet(&turn.plain, at)),
                is_latest: turn_idx + 1 == self.turns.len(),
            });
        }

        if out.is_empty() || new_query {
            self.selected = 0;
            if !out.is_empty() {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        } else {
            let selected = self
                .rows
                .get(self.selected)
                .and_then(|old| {
                    out.iter().position(|row| match &old.anchor {
                        Some(anchor) => row.anchor.as_ref() == Some(anchor),
                        None => old.msg_ix.is_some() && row.msg_ix == old.msg_ix,
                    })
                })
                .unwrap_or_else(|| self.selected.min(out.len() - 1));
            if selected != self.selected {
                self.scroll
                    .scroll_to_item(selected, ScrollStrategy::Nearest);
            }
            self.selected = selected;
        }
        self.rows = Rc::new(out);
        true
    }

    fn reading_user_msg(&self, top_ix: usize) -> Option<usize> {
        let after = self.loaded.partition_point(|&msg_ix| msg_ix <= top_ix);
        self.loaded.get(after.saturating_sub(1)).copied()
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
            && let Some(pos) = self.rows.iter().position(|r| r.msg_ix == Some(target_msg))
        {
            self.selected = pos;
            self.scroll.scroll_to_item(pos, ScrollStrategy::Center);
            return;
        }
        self.selected = self.selected.min(self.rows.len() - 1);
    }
}

pub(super) fn outline_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = t
        .c("border-default")
        .opacity(if t.dark { 0.85 } else { 0.65 });
    vec![
        BoxShadow::new(px(0.), px(1.), edge).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(14.), t.c("shell-scrim")).blur_radius(px(30.)),
    ]
}

pub(super) fn outline_count(total: usize, filtered: Option<usize>, zh: bool) -> String {
    match filtered {
        Some(matched) => format!("{matched} / {total}"),
        None if total == 0 => String::new(),
        None if zh => format!("共 {total} 轮"),
        None if total == 1 => "1 turn".into(),
        None => format!("{total} turns"),
    }
}

fn outline_session_height(height: f32, dock: Option<f32>) -> f32 {
    dock.and_then(|preferred| terminal_dock::compute_split(height, preferred))
        .map_or(height, |split| split.top_height)
}

fn outline_local_time(ms: u64) -> Option<OffsetDateTime> {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()?;
    utc.checked_to_offset(UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC))
}

fn format_outline_time(at: OffsetDateTime, now: OffsetDateTime, zh: bool) -> String {
    if at.date() == now.date() {
        if zh {
            return format!("{:02}:{:02}", at.hour(), at.minute());
        }
        let hour = (at.hour() + 11) % 12 + 1;
        let period = if at.hour() < 12 { "AM" } else { "PM" };
        format!("{hour}:{:02} {period}", at.minute())
    } else if zh {
        format!("{}月{}日", at.month() as u8, at.day())
    } else {
        format!("{} {}", &at.month().to_string()[..3], at.day())
    }
}

fn outline_prompt(messages: &[Message], msg_ix: usize) -> Option<&str> {
    match messages.get(msg_ix)? {
        Message::User(text) if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

impl Workbench {
    /// Determines the active user turn currently at or above the conversation scroll top.
    pub(super) fn current_reading_user_msg(&self, session_ix: usize) -> Option<usize> {
        let session = self.sessions.get(session_ix)?;
        self.finder
            .outline
            .reading_user_msg(session.list.logical_scroll_top().item_ix)
    }

    pub(super) fn copy_outline_prompt(&mut self, msg_ix: usize, cx: &mut Context<Self>) {
        if self.overlay != Some(Overlay::Find(Mode::Outline)) {
            return;
        }
        if let Some(text) = self
            .sessions
            .get(self.active)
            .and_then(|session| outline_prompt(&session.messages, msg_ix))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            self.notice(self.theme.tr("Prompt copied", "已复制提示词"), cx);
        } else {
            self.notice(
                self.theme
                    .tr("No prompt text to copy", "没有可复制的提示词"),
                cx,
            );
        }
    }

    pub(super) fn sync_outline_state(&mut self, session_ix: usize, raw_query: &str) {
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        let remote = bound_session_key(session)
            .and_then(|key| self.finder.session_outline.entries_for(session_ix, key));
        let remote_revision = self.finder.session_outline.revision();
        let input = OutlineSyncInput {
            session_ix,
            session,
            raw_query,
            theme: self.theme,
            outline_summaries: self.settings.outline_summaries,
            host: self.host.as_ref(),
            remote,
            remote_revision,
        };
        self.finder.outline.sync(input);
    }

    pub(super) fn activate_outline(
        &mut self,
        action: OutlineAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.finder.outline_input.as_ref() else {
            return;
        };
        let query = input.read(cx).value().to_string();
        self.sync_outline_state(self.active, &query);
        self.activate_outline_row(
            self.active,
            self.finder.outline.selected,
            action,
            window,
            cx,
        );
    }

    fn activate_outline_row(
        &mut self,
        row: usize,
        ix: usize,
        action: OutlineAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row != self.active || self.overlay != Some(Overlay::Find(Mode::Outline)) {
            return;
        }
        let Some(item) = self.finder.outline.rows.get(ix) else {
            return;
        };
        self.finder.outline.selected = ix;
        if let Some(anchor) = &item.anchor {
            self.locate_session_outline_anchor(row, anchor.clone(), action, window, cx);
            return;
        }
        // Local-only rows have no host anchor. Never apply an old offset after a rewrite.
        let Some(session) = self.sessions.get(row) else {
            return;
        };
        if self.finder.outline.cache_key.is_none_or(|key| {
            key.session_ix != row
                || key.history_revision != session.history_revision
                || key.len != session.messages.len()
                || key
                    .user_tail_revision
                    .is_some_and(|rev| rev != session.tail_revision)
        }) {
            return;
        }
        if let Some(msg_ix) = item.msg_ix {
            self.cancel_outline_locator(cx);
            match action {
                OutlineAction::Jump => self.jump_to_message(row, msg_ix, window, cx),
                OutlineAction::Copy => self.copy_outline_prompt(msg_ix, cx),
            }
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

        let live_notice = self.sync_session_outline(cx);
        self.sync_outline_state(active, &query_raw);
        let truncated = self
            .sessions
            .get(active)
            .and_then(bound_session_key)
            .is_some_and(|key| self.finder.session_outline.truncated_for(active, key));
        let locator = self.finder.session_outline.locator.clone();
        let reading_msg_ix = self.current_reading_user_msg(active);

        let pane = if self.page == Page::Chat {
            self.pane
        } else {
            None
        };
        let frame = self.layout.geometry(w, h, pane);
        let session_height = outline_session_height(
            frame.height,
            (pane != Some(Pane::Terminal) && self.terminal_bottom_open())
                .then_some(self.layout.bottom_terminal_height),
        );
        let cell = self
            .split
            .pane_box(self.active, frame.content, session_height);
        let scale = t.ui_scale();
        let card_w = (cell.map_or(w, |r| r.size.width.as_f32()) - 32.)
            .clamp(240. * scale, 280. * scale)
            .min((w - 32.).max(0.));
        let raw_left = if self.page == Page::Chat && frame.content > 0. {
            frame.left + cell.map_or(0., |r| r.left().as_f32()) + 24.
        } else {
            ((w - card_w) * 0.5).max(16.)
        };
        let left = raw_left.clamp(16., (w - card_w - 16.).max(16.));
        let top = if self.page == Page::Chat && frame.content > 0. {
            cell.map_or(0., |r| r.top().as_f32()) + HEADER + 10.
        } else {
            (h * 0.14).clamp(16., 100.)
        };

        let total_turns = self.finder.outline.turns.len();
        let matched_count = self.finder.outline.rows.len();
        let filtering = !self.finder.outline.words.is_empty();
        let count_text = outline_count(total_turns, filtering.then_some(matched_count), t.zh);

        let field = Input::new(input)
            .appearance(false)
            .aria_label(t.tr("Filter messages", "筛选消息"));
        let clear_input = input.clone();
        let close_tip = t.tr("Close (Esc)", "关闭（Esc）");

        let header = row()
            .w_full()
            .h(px(42. * scale))
            .flex_shrink_0()
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(7.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Search01Icon", 14., t.c("thread-muted")))
            .child(super::finder_field(field, cx))
            .when(!query_raw.is_empty(), |el| {
                let clear_tip = t.tr("Clear", "清空");
                el.child(
                    test_target(row(), "outline-filter-clear")
                        .id("outline-clear")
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
                            this.cancel_outline_locator(cx);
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
                        .id("outline-filter-count")
                        .role(gpui::Role::Status)
                        .flex_shrink_0()
                        .text_size(px(11.5 * scale))
                        .text_color(t.c("thread-faint"))
                        .child(count_text),
                )
            })
            .child(
                test_target(row(), "outline-filter-close")
                    .id("outline-close")
                    .role(gpui::Role::Button)
                    .aria_label(close_tip)
                    .size(px(24. * scale))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(close_tip).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss_finder(Mode::Outline, window, cx)
                    }))
                    .child(icon("Cancel01Icon", 13., t.c("thread-muted"))),
            );

        let status_strip =
            self.build_outline_status_strip(active, &locator, live_notice, truncated, cx);
        let bottom = cell.map_or(session_height, |r| r.bottom().as_f32());
        let chrome_h = (if status_strip.is_some() { 84. } else { 50. }) * scale;
        let max_body_h = (bottom - top - chrome_h - 8.).clamp(96. * scale, 400. * scale);

        let body: AnyElement = if total_turns == 0 {
            let loading_outline = matches!(live_notice, Some(SessionNotice::Loading));
            col()
                .w_full()
                .py(px(26.))
                .px(px(16.))
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(12.5 * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(if loading_outline {
                            t.tr("Loading outline…", "正在读取大纲…")
                        } else {
                            t.tr("No messages in this session yet.", "当前会话还没有消息。")
                        }),
                )
                .when(!loading_outline, |el| {
                    el.child(
                        div()
                            .text_size(px(12. * scale))
                            .text_color(t.c("thread-faint"))
                            .text_center()
                            .child(t.tr(
                                "Your prompts appear here for quick jumping.",
                                "发送过的提示词会列在这里，方便快速跳转。",
                            )),
                    )
                })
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
                .text_size(px(12.5 * scale))
                .text_color(t.c("thread-muted"))
                .child(msg)
                .into_any_element()
        } else {
            let rows = self.finder.outline.rows.clone();
            let words = self.finder.outline.words.clone();
            let selected = self.finder.outline.selected.min(rows.len() - 1);
            let two_line = self.finder.outline.has_snippets;
            let row_h = (if two_line { 49. } else { 32. }) * scale;
            let list_h = (rows.len() as f32 * row_h).min(max_body_h);
            let weak = cx.weak_entity();
            let mark_bg = t.c("match");
            let copy_tip = t.tr("Copy prompt (Ctrl+Shift+C)", "复制提示词（Ctrl+Shift+C）");
            let earlier_tip = t.tr("Earlier message (click to load)", "更早消息（点击加载）");
            let now = OffsetDateTime::now_utc();
            let now = now.to_offset(UtcOffset::local_offset_at(now).unwrap_or(UtcOffset::UTC));
            let locating_anchor = match &locator {
                LocatorStatus::Loading { anchor } => Some(anchor.clone()),
                _ => None,
            };

            let fill = Rc::new(motion::GlideFill::default());
            let highlight = fill.layer(motion::Fill::Rail, t);
            let list_el = uniform_list("outline-items-list", rows.len(), move |range, _, _| {
                let mut out = Vec::with_capacity(range.len());
                for ix in range {
                    let item = &rows[ix];
                    let is_selected = ix == selected;
                    let is_reading = item.msg_ix.is_some() && reading_msg_ix == item.msg_ix;
                    let is_locating = locating_anchor.is_some()
                        && item.anchor.as_deref() == locating_anchor.as_deref();
                    let show_running = running && item.is_latest && !is_locating;
                    let msg_ix = item.msg_ix;
                    let click_rows = rows.clone();
                    let copy_rows = rows.clone();
                    let weak_click = weak.clone();
                    let weak_hover = weak.clone();
                    let weak_copy = weak.clone();

                    let title_el = marked_text(&item.label, &words, mark_bg, None, None);

                    let text_col = if let Some(sub) = item.snippet.as_deref() {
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
                                    .text_size(px(11.5 * scale))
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
                        .when(msg_ix.is_none(), |r| {
                            r.child(
                                row()
                                    .id(("outline-earlier", ix))
                                    .aria_label(earlier_tip)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(earlier_tip).build(window, cx)
                                    })
                                    .child(icon(
                                        "Clock01Icon",
                                        11.,
                                        if is_locating {
                                            t.c("attention")
                                        } else {
                                            t.c("thread-faint")
                                        },
                                    )),
                            )
                        })
                        .when(is_selected && !is_locating, |r| {
                            r.child(
                                row()
                                    .id(("outline-copy", ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(copy_tip)
                                    .size(px(20. * scale))
                                    .justify_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(copy_tip).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = weak_copy.update(cx, |this, cx| {
                                            if Rc::ptr_eq(&copy_rows, &this.finder.outline.rows) {
                                                this.activate_outline_row(
                                                    active,
                                                    ix,
                                                    OutlineAction::Copy,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    })
                                    .child(icon("Copy01Icon", 12., t.c("thread-muted"))),
                            )
                        })
                        .when(!show_running && !is_locating, |r| {
                            r.child(
                                div()
                                    .text_size(px(11. * scale))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(if is_selected || is_reading || is_locating {
                                        t.c("thread-muted")
                                    } else {
                                        t.c("thread-faint")
                                    })
                                    .child(SharedString::from(item.trailing_label(now, t.zh))),
                            )
                        });

                    out.push(
                        row()
                            .id(("outline-row", ix))
                            .relative()
                            .role(gpui::Role::Button)
                            .aria_label(item.label.clone())
                            .w_full()
                            .h(px(row_h))
                            .px(px(8.))
                            .gap(px(10.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .text_size(px(12.5 * scale))
                            .line_height(px(18. * scale))
                            .font_weight(if is_reading || is_locating {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_selected || is_reading || is_locating {
                                t.c("thread-ink")
                            } else {
                                t.c("thread-muted")
                            })
                            .when(is_locating, |s| s.bg(t.c("bg-selected")))
                            .when(is_selected && !is_locating, |s| s.child(fill.target()))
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
                                    if Rc::ptr_eq(&click_rows, &this.finder.outline.rows) {
                                        this.activate_outline_row(
                                            active,
                                            ix,
                                            OutlineAction::Jump,
                                            window,
                                            cx,
                                        );
                                    }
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
                .pt(px(2. * scale))
                .pb(px(6. * scale))
                .child(div().relative().child(highlight).child(list_el).child(
                    crate::ui::scrollbar("outline-scrollbar", &self.finder.outline.scroll, t),
                ))
                .into_any_element()
        };

        let mut card = test_target(col(), "outline-dialog")
            .id("finder-outline-card")
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.dismiss_finder(Mode::Outline, window, cx);
            }))
            .relative()
            .w_full()
            .text_size(px(t.ui))
            .line_height(px(20. * scale))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(outline_shadow(t))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header);
        if let Some(strip) = status_strip {
            card = card.child(strip);
        }
        div()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(card_w))
            .child(motion::enter(
                card.child(body),
                "outline-dialog-enter",
                (-4., 0.),
                150,
                t,
            ))
            .into_any_element()
    }

    fn build_outline_status_strip(
        &self,
        active: usize,
        locator: &LocatorStatus,
        live_notice: Option<SessionNotice>,
        truncated: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let scale = t.ui_scale();
        let strip_base = |is_alert: bool, label: SharedString| {
            row()
                .id("outline-status-strip")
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
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.5 * scale))
                .line_height(px(16. * scale))
        };

        let action = self.finder.session_outline.action;
        match locator {
            LocatorStatus::Loading { .. } => {
                let msg = match action {
                    OutlineAction::Copy => {
                        t.tr("Loading prompt to copy…", "正在载入要复制的提示词…")
                    }
                    OutlineAction::Jump => t.tr("Locating earlier turn…", "正在定位更早轮次…"),
                };
                let cancel = t.tr("Cancel", "取消");
                return Some(
                    strip_base(false, SharedString::from(msg))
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
                                .id("outline-locator-cancel")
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
                                    this.cancel_outline_locator(cx);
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
                    format!("已加载 {pages_loaded} 页更早消息，目标轮次更靠前")
                } else {
                    format!("Loaded {pages_loaded} earlier pages; turn is further back")
                };
                let cont = t.tr("Continue loading", "继续加载");
                let cancel = t.tr("Cancel", "取消");
                let anchor_continue = anchor.clone();
                return Some(
                    strip_base(false, SharedString::from(msg.clone()))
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
                                .id("outline-locator-continue")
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
                                    this.locate_session_outline_anchor(
                                        active,
                                        anchor_continue.clone(),
                                        action,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(cont),
                        )
                        .child(
                            row()
                                .id("outline-locator-cancel")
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
                                    this.cancel_outline_locator(cx);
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
                    strip_base(true, SharedString::from(msg))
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
                                .id("outline-locator-retry")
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
                                    this.locate_session_outline_anchor(
                                        active,
                                        anchor_retry.clone(),
                                        action,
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
                    "Could not locate that turn in history.",
                    "未能在会话历史中定位该轮次。",
                );
                let dismiss_tip = t.tr("Dismiss", "关闭提示");
                return Some(
                    strip_base(false, SharedString::from(msg))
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
                                .id("outline-locator-dismiss")
                                .role(gpui::Role::Button)
                                .aria_label(dismiss_tip)
                                .size(px(20. * scale))
                                .justify_center()
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_outline_locator(cx);
                                }))
                                .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                        )
                        .into_any_element(),
                );
            }
            LocatorStatus::Idle => {}
        }

        if let Some(notice) = live_notice {
            let msg = notice.outline_label_for(t, self.is_remote_workspace());
            let is_err = notice.is_error();
            let mut strip = strip_base(is_err, SharedString::from(msg))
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
                strip = strip.child(
                    row()
                        .id("outline-retry")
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.retry_session_outline(cx);
                        }))
                        .child(retry),
                );
            }
            return Some(strip.into_any_element());
        }

        if truncated {
            let msg = t.tr(
                "First 1,000 turns plus loaded prompts.",
                "前 1,000 轮和已加载的提示词。",
            );
            return Some(
                strip_base(false, SharedString::from(msg))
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

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Session};

    fn input(session: &Session) -> OutlineSyncInput<'_> {
        OutlineSyncInput {
            session_ix: 0,
            session,
            raw_query: "",
            theme: Theme {
                dark: false,
                zh: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            },
            outline_summaries: true,
            host: None,
            remote: None,
            remote_revision: 0,
        }
    }

    #[test]
    fn outline_uses_the_chat_area_above_the_bottom_terminal() {
        assert_eq!(outline_session_height(792., None), 792.);
        assert_eq!(outline_session_height(792., Some(260.)), 524.);
        assert_eq!(outline_session_height(320., Some(260.)), 200.);
        assert_eq!(outline_session_height(260., Some(260.)), 260.);
    }

    #[test]
    fn outline_clock_and_count_use_local_day_and_language() {
        let now = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let yesterday = now - time::Duration::days(1);
        assert_eq!(format_outline_time(now, now, false), "10:13 PM");
        assert_eq!(format_outline_time(now, now, true), "22:13");
        let midnight = now.date().midnight().assume_utc();
        assert_eq!(format_outline_time(midnight, now, false), "12:00 AM");
        assert_eq!(format_outline_time(yesterday, now, false), "Nov 13");
        assert_eq!(format_outline_time(yesterday, now, true), "11月13日");
        assert!(outline_local_time(u64::MAX).is_none());
        assert_eq!(outline_count(1, None, false), "1 turn");
        assert_eq!(outline_count(3, None, false), "3 turns");
        assert_eq!(outline_count(3, None, true), "共 3 轮");
        assert_eq!(outline_count(3, Some(0), true), "0 / 3");
    }

    #[test]
    fn outline_copy_uses_only_complete_loaded_prompts() {
        let text = format!("  # Heading\n{}\n", "正文🌏".repeat(300));
        let messages = [
            Message::User(text.clone()),
            Message::Assistant("Response".into()),
            Message::User(" \n".into()),
        ];
        assert_eq!(outline_prompt(&messages, 0), Some(text.as_str()));
        for ix in 1..=3 {
            assert_eq!(outline_prompt(&messages, ix), None);
        }
    }

    #[test]
    fn outline_reuses_prompts_while_filtering_and_streaming() {
        let mut session = Session::new(
            "/repo".into(),
            "Thread",
            FAKE_AGENT,
            vec![
                Message::User("Setup\nLong introductory text İ🌏   Needle 正文".into()),
                Message::Assistant("Response".into()),
                Message::User("Second".into()),
                Message::Assistant("Streaming".into()),
            ],
        );
        let mut outline = OutlineState::default();
        assert!(outline.sync(input(&session)));
        assert_eq!(outline.reading_user_msg(1), Some(0));
        assert_eq!(outline.reading_user_msg(3), Some(2));
        outline.align_to_reading(Some(2));
        assert_eq!(outline.selected, 1);
        outline.move_selection(1);
        assert_eq!(outline.selected, 0);
        outline.move_selection(-1);
        assert_eq!(outline.selected, 1);

        let rows = outline.rows.clone();
        let prompts = outline.turns.as_ptr();
        session.invalidate_messages(3);
        session.messages[3] = Message::Assistant("Streaming more".into());
        assert!(!outline.sync(input(&session)));
        assert!(Rc::ptr_eq(&outline.rows, &rows));
        assert!(outline.sync(OutlineSyncInput {
            raw_query: "SETUP needle 正文",
            ..input(&session)
        }));
        assert_eq!(outline.turns.as_ptr(), prompts);
        assert_eq!(outline.selected, 0);
        assert_eq!(outline.rows.len(), 1);
        let snippet = outline.rows[0].snippet.as_deref().unwrap();
        assert!(snippet.starts_with('…') && snippet.ends_with("İ🌏 Needle 正文"));
        assert!(outline.sync(OutlineSyncInput {
            raw_query: "streaming",
            ..input(&session)
        }));
        assert!(outline.rows.is_empty());

        session.invalidate_messages(3);
        session.messages[3] = Message::User("Streaming query".into());
        assert!(outline.sync(OutlineSyncInput {
            raw_query: "streaming",
            ..input(&session)
        }));
        assert_eq!(outline.rows[0].msg_ix, Some(3));
        assert_eq!(outline.rows[0].snippet, None);
    }

    #[test]
    fn outline_respects_stored_titles_setting_and_preserves_unloaded_anchors() {
        let session = Session::new(
            "/repo".into(),
            "Long thread",
            FAKE_AGENT,
            vec![Message::User("Recent local prompt".into())],
        );
        let remote = vec![
            SessionOutlineEntry {
                anchor: "a".repeat(64),
                at: Some(1_700_000_000_000),
                text: "Earlier raw first line".into(),
                title: Some("Stored summary title".into()),
                body: Some("Earlier raw first line with hidden needle".into()),
            },
            SessionOutlineEntry {
                anchor: "b".repeat(64),
                at: None,
                text: "Untiled turn".into(),
                title: None,
                body: None,
            },
        ];
        let mut outline = OutlineState::default();
        assert!(outline.sync(input(&session)));
        let sync = OutlineSyncInput {
            remote: Some(&remote),
            remote_revision: 1,
            ..input(&session)
        };
        // An earlier page arriving asynchronously keeps the current prompt selected.
        assert!(outline.sync(sync));
        assert_eq!(outline.selected, 2);
        assert_eq!(outline.turns.len(), 3);
        assert_eq!(outline.rows[0].label, "Stored summary title");
        assert_eq!(outline.rows[0].msg_ix, None);
        assert_eq!(outline.rows[0].at, Some(1_700_000_000_000));
        assert_eq!(
            outline.rows[0].anchor.as_deref(),
            Some(remote[0].anchor.as_str())
        );
        assert_eq!(outline.rows[1].label, "Untiled turn");
        assert_eq!(
            outline.rows[1].trailing_label(OffsetDateTime::UNIX_EPOCH, false),
            "#2"
        );
        assert!(outline.rows[0].local_time.get().is_none());
        assert_eq!(outline.rows[2].label, "Recent local prompt");
        assert_eq!(outline.rows[2].msg_ix, Some(0));

        // When outline_summaries is false, stored title is ignored in favor of first line.
        assert!(outline.sync(OutlineSyncInput {
            outline_summaries: false,
            ..sync
        }));
        assert_eq!(outline.rows[0].label, "Earlier raw first line");

        // Filtering matches unloaded entry body and produces a snippet.
        assert!(outline.sync(OutlineSyncInput {
            raw_query: "stored needle",
            ..sync
        }));
        assert_eq!(outline.selected, 0);
        assert_eq!(outline.rows.len(), 1);
        assert_eq!(outline.rows[0].label, "Stored summary title");
        assert!(
            outline.rows[0]
                .snippet
                .as_deref()
                .is_some_and(|s| s.contains("needle"))
        );
    }
}
