use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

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

use super::{
    history_hits::{LocatorStatus, SessionNotice, SessionOutlineEntry, bound_session_key},
    index::{IndexStore, SessionStamp, marked_text, query_words, snippet_around},
};

#[derive(Clone, Debug)]
pub(super) struct OutlineItem {
    pub(super) turn_number: usize,
    pub(super) msg_ix: Option<usize>,
    pub(super) anchor: Option<String>,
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
    outline_summaries: bool,
    remote_revision: u64,
}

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
    label: String,
    plain: String,
    folded: String,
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

    pub(super) fn sync(&mut self, input: OutlineSyncInput<'_>, store: &mut IndexStore) -> bool {
        let OutlineSyncInput {
            session_ix,
            session,
            raw_query,
            theme: t,
            outline_summaries,
            host,
            remote,
            remote_revision,
        } = input;
        let stamp = SessionStamp::of(session);
        let trimmed = raw_query.trim().to_owned();
        let key = OutlineCacheKey {
            session_ix,
            stamp,
            query: trimmed.clone(),
            zh: t.zh,
            outline_summaries,
            remote_revision,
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
        let no_text = t.tr("No text", "没有文字");

        let turns: Vec<OutlineTurn> = if let Some(remote_entries) = remote {
            let mut local_by_anchor: HashMap<&str, usize> =
                HashMap::with_capacity(indexed.user_slots.len());
            if let Some(host) = host {
                for &slot in &indexed.user_slots {
                    let msg_ix = indexed.entries[slot].msg_ix;
                    if let Some(anchor) = host.message_anchor(session_ix, msg_ix) {
                        local_by_anchor.entry(anchor).or_insert(slot);
                    }
                }
            }
            let mut used_local = HashSet::with_capacity(local_by_anchor.len());
            let mut merged = Vec::with_capacity(remote_entries.len().max(indexed.user_slots.len()));

            for entry in remote_entries {
                let local_slot = local_by_anchor.get(entry.anchor.as_str()).copied();
                if let Some(slot) = local_slot {
                    used_local.insert(slot);
                }
                let msg_ix = local_slot
                    .map(|slot| indexed.entries[slot].msg_ix)
                    .or_else(|| host.and_then(|h| h.message_index(session_ix, &entry.anchor)));

                // Only use already-stored summary titles when the setting is enabled.
                let stored_title = if outline_summaries {
                    entry.title.as_deref().filter(|s| !s.trim().is_empty())
                } else {
                    None
                };
                let label = if let Some(title) = stored_title {
                    title.to_owned()
                } else if let Some(slot) = local_slot
                    && !indexed.entries[slot].first_line.is_empty()
                {
                    indexed.entries[slot].first_line.clone()
                } else if !entry.text.is_empty() {
                    entry.text.clone()
                } else {
                    no_text.to_owned()
                };

                let (plain, folded) = if let Some(slot) = local_slot {
                    let local = &indexed.entries[slot];
                    (local.plain.clone(), local.folded.clone())
                } else {
                    let text = entry
                        .body
                        .as_deref()
                        .filter(|b| !b.is_empty())
                        .unwrap_or(entry.text.as_str());
                    let plain = text.to_owned();
                    let folded = plain.to_lowercase();
                    (plain, folded)
                };

                merged.push(OutlineTurn {
                    msg_ix,
                    anchor: Some(entry.anchor.clone()),
                    label,
                    plain,
                    folded,
                });
            }

            // Append any newly sent local turns that are not yet in the host outline.
            for &slot in &indexed.user_slots {
                if used_local.contains(&slot) {
                    continue;
                }
                let local = &indexed.entries[slot];
                let label = if local.first_line.is_empty() {
                    no_text.to_owned()
                } else {
                    local.first_line.clone()
                };
                let anchor = host
                    .and_then(|h| h.message_anchor(session_ix, local.msg_ix))
                    .map(str::to_owned);
                merged.push(OutlineTurn {
                    msg_ix: Some(local.msg_ix),
                    anchor,
                    label,
                    plain: local.plain.clone(),
                    folded: local.folded.clone(),
                });
            }
            merged
        } else {
            indexed
                .user_slots
                .iter()
                .map(|&slot| {
                    let entry = &indexed.entries[slot];
                    let label = if entry.first_line.is_empty() {
                        no_text.to_owned()
                    } else {
                        entry.first_line.clone()
                    };
                    let anchor = host
                        .and_then(|h| h.message_anchor(session_ix, entry.msg_ix))
                        .map(str::to_owned);
                    OutlineTurn {
                        msg_ix: Some(entry.msg_ix),
                        anchor,
                        label,
                        plain: entry.plain.clone(),
                        folded: entry.folded.clone(),
                    }
                })
                .collect()
        };

        self.total_turns = turns.len();
        let mut out = Vec::with_capacity(self.total_turns);
        let mut any_snippet = false;

        for (turn_idx, turn) in turns.into_iter().enumerate() {
            let is_latest = turn_idx + 1 == self.total_turns;
            if self.words.is_empty() {
                out.push(OutlineItem {
                    turn_number: turn_idx + 1,
                    msg_ix: turn.msg_ix,
                    anchor: turn.anchor,
                    label: turn.label,
                    snippet: None,
                    is_latest,
                });
            } else {
                let title_folded = turn.label.to_lowercase();
                let matches_all = self
                    .words
                    .iter()
                    .all(|w| title_folded.contains(w.as_str()) || turn.folded.contains(w.as_str()));
                if !matches_all {
                    continue;
                }
                let missing_in_title = self
                    .words
                    .iter()
                    .find(|w| !title_folded.contains(w.as_str()));
                let snippet = missing_in_title.map(|missing| {
                    any_snippet = true;
                    snippet_around(&turn.plain, std::slice::from_ref(missing), 0, 68).0
                });
                out.push(OutlineItem {
                    turn_number: turn_idx + 1,
                    msg_ix: turn.msg_ix,
                    anchor: turn.anchor,
                    label: turn.label,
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
            && let Some(pos) = self.rows.iter().position(|r| r.msg_ix == Some(target_msg))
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
        self.finder.outline.sync(input, &mut self.finder.index);
    }

    pub(super) fn accept_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.finder.outline.selected;
        let Some(item) = self.finder.outline.rows.get(sel).cloned() else {
            return;
        };
        if let Some(msg_ix) = item.msg_ix {
            self.jump_to_message(self.active, msg_ix, window, cx);
        } else if let Some(anchor) = item.anchor {
            self.locate_session_outline_anchor(self.active, anchor, window, cx);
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

        let status_strip =
            self.build_outline_status_strip(active, &locator, live_notice, truncated, cx);
        let bottom = cell.map_or(h, |r| BAND + GAP + r.bottom().as_f32());
        let chrome_h = if status_strip.is_some() { 122. } else { 88. };
        let max_body_h = (bottom - top - chrome_h).clamp(80., 400.);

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
                        .text_size(px(12.5))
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
                            .text_size(px(12.))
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
            let earlier_tip = t.tr("Earlier message (click to load)", "更早消息（点击加载）");
            let locating_anchor = match &locator {
                LocatorStatus::Loading { anchor } => Some(anchor.clone()),
                _ => None,
            };

            let list_el = uniform_list("outline-items-list", rows.len(), move |range, _, _| {
                let mut out = Vec::with_capacity(range.len());
                for ix in range {
                    let item = &rows[ix];
                    let is_selected = ix == selected;
                    let is_reading = item.msg_ix.is_some() && reading_msg_ix == item.msg_ix;
                    let is_locating = locating_anchor.is_some()
                        && item.anchor.as_deref() == locating_anchor.as_deref();
                    let show_running = running && item.is_latest;
                    let msg_ix = item.msg_ix;
                    let anchor_click = item.anchor.clone();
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
                        .when_some(is_selected.then_some(msg_ix).flatten(), |r, loaded_ix| {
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
                                            this.copy_outline_prompt(loaded_ix, cx);
                                        });
                                    })
                                    .child(icon("Copy01Icon", 12., t.c("thread-muted"))),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(if is_selected || is_reading || is_locating {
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
                            .when(is_selected || is_locating, |s| s.bg(t.c("bg-selected")))
                            .when(!is_selected && !is_locating, |s| {
                                s.hover(|h| h.bg(t.c("bg-hover")))
                            })
                            .on_mouse_move(move |_, _, cx| {
                                let _ = weak_hover.update(cx, |this, cx| {
                                    if this.finder.outline.selected != ix {
                                        this.finder.outline.selected = ix;
                                        cx.notify();
                                    }
                                });
                            })
                            .on_click(move |_, window, cx| {
                                let anchor_click = anchor_click.clone();
                                let _ = weak_click.update(cx, |this, cx| {
                                    this.finder.outline.selected = ix;
                                    if let Some(loaded_ix) = msg_ix {
                                        this.jump_to_message(active, loaded_ix, window, cx);
                                    } else if let Some(anchor) = anchor_click {
                                        this.locate_session_outline_anchor(
                                            active, anchor, window, cx,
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
                .pt(px(4.))
                .pb(px(6.))
                .child(list_el)
                .into_any_element()
        };

        let mut card = col()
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
            .child(header);
        if let Some(strip) = status_strip {
            card = card.child(strip);
        }
        card.child(body).into_any_element()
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
                .text_size(px(11.5))
        };

        match locator {
            LocatorStatus::Loading { .. } => {
                let msg = t.tr("Locating earlier turn…", "正在定位更早轮次…");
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
                                .h(px(20.))
                                .px(px(6.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5))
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
                                .h(px(20.))
                                .px(px(7.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .text_size(px(11.5))
                                .text_color(t.c("control-on"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.locate_session_outline_anchor(
                                        active,
                                        anchor_continue.clone(),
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
                                .h(px(20.))
                                .px(px(6.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5))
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
                                .h(px(20.))
                                .px(px(7.))
                                .rounded(px(5.))
                                .flex_shrink_0()
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.locate_session_outline_anchor(
                                        active,
                                        anchor_retry.clone(),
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
                                .size(px(20.))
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
                        .h(px(20.))
                        .px(px(7.))
                        .rounded(px(5.))
                        .flex_shrink_0()
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(11.5))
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
            let msg = t.tr("Showing the first 1,000 turns.", "仅显示前 1,000 轮消息。");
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
    use crate::session::{FAKE_AGENT, Message, Session};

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
                text: "Earlier raw first line".into(),
                title: Some("Stored summary title".into()),
                body: Some("Earlier raw first line with hidden needle".into()),
            },
            SessionOutlineEntry {
                anchor: "b".repeat(64),
                text: "Untiled turn".into(),
                title: None,
                body: None,
            },
        ];
        let mut store = IndexStore::default();
        let mut outline = OutlineState::default();
        let theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };

        // When outline_summaries is true, stored title is displayed.
        assert!(outline.sync(
            OutlineSyncInput {
                session_ix: 0,
                session: &session,
                raw_query: "",
                theme,
                outline_summaries: true,
                host: None,
                remote: Some(&remote),
                remote_revision: 1,
            },
            &mut store,
        ));
        assert_eq!(outline.total_turns, 3);
        assert_eq!(outline.rows[0].label, "Stored summary title");
        assert_eq!(outline.rows[0].msg_ix, None);
        assert_eq!(
            outline.rows[0].anchor.as_deref(),
            Some(remote[0].anchor.as_str())
        );
        assert_eq!(outline.rows[1].label, "Untiled turn");
        assert_eq!(outline.rows[2].label, "Recent local prompt");
        assert_eq!(outline.rows[2].msg_ix, Some(0));

        // When outline_summaries is false, stored title is ignored in favor of first line.
        assert!(outline.sync(
            OutlineSyncInput {
                session_ix: 0,
                session: &session,
                raw_query: "",
                theme,
                outline_summaries: false,
                host: None,
                remote: Some(&remote),
                remote_revision: 1,
            },
            &mut store,
        ));
        assert_eq!(outline.rows[0].label, "Earlier raw first line");

        // Filtering matches unloaded entry body and produces a snippet.
        assert!(outline.sync(
            OutlineSyncInput {
                session_ix: 0,
                session: &session,
                raw_query: "needle",
                theme,
                outline_summaries: true,
                host: None,
                remote: Some(&remote),
                remote_revision: 1,
            },
            &mut store,
        ));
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
