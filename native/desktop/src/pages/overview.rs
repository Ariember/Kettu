mod live;
mod panorama;
pub(super) mod plugin_cards;
mod review;
use std::sync::Arc;

use crate::host::review::Review;
use gpui::{AnyElement, Div, Entity, FontWeight, Hsla, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputState},
    scroll::ScrollableElement as _,
};

use super::kit::{
    action_btn, agent_display_name, chip_btn, empty_card, is_live_session, kbd_cap, kettu_checkbox,
    mix, pill_badge, seg_btn, seg_track, status_dot, surface_card,
};
use crate::{
    Page, Pane, Workbench,
    session::{ExampleArtifact, Message},
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};

fn refresh_mark(refreshing: bool, t: Theme) -> AnyElement {
    use gpui::{Animation, AnimationExt as _, Transformation, percentage};
    let glyph = icon(
        "ArrowReloadHorizontalIcon",
        14.5 * t.ui_scale(),
        t.c(if refreshing { "info" } else { "text-secondary" }),
    );
    if !refreshing || t.reduce_motion {
        return glyph.into_any_element();
    }
    glyph
        .with_animation(
            "overview-refresh",
            Animation::new(std::time::Duration::from_secs(1)).repeat_synced(),
            |glyph, p| glyph.with_transformation(Transformation::rotate(percentage(p))),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverviewTab {
    Review,
    Panorama,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReviewFilter {
    #[default]
    All,
    Permission,
    Delivery,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DrawerTab {
    #[default]
    Thread,
    Target,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReviewKey {
    Permission {
        session_idx: usize,
        msg_idx: usize,
        painted: Option<Arc<Review>>,
    },
    Deck {
        session_idx: usize,
    },
}

#[derive(Clone)]
struct LiveReviewItem {
    key: ReviewKey,
    session_idx: usize,
    project: String,
    session_title: String,
    agent: &'static str,
    prompt: String,
    target: String,
    is_delivery: bool,
}

#[derive(Clone)]
pub(crate) struct ResolvedRecord {
    session_idx: usize,
    project: String,
    session_title: String,
    agent: &'static str,
    summary: String,
    note: Option<String>,
    approved: bool,
}

#[derive(Default)]
pub(crate) struct OverviewState {
    tab: Option<OverviewTab>,
    filter: ReviewFilter,
    selected_idx: usize,
    // Keyboard actions and checkboxes must address the same requests as the rendered rows.
    visible: Vec<ReviewKey>,
    scroll: gpui::ScrollHandle,
    panorama: panorama::Panorama,
    batch_selected: Vec<ReviewKey>,
    drawer_open: bool,
    drawer_tab: DrawerTab,
    drawer_show_all_messages: bool,
    dismissed_decks: Vec<usize>,
    resolved_log: Vec<ResolvedRecord>,
    notes: Vec<(ReviewKey, Entity<InputState>)>,
    live: live::LiveOverviewUi,
    pub(super) plugin_cards: plugin_cards::PluginCardsState,
    pub(super) inline_plugins: plugin_cards::PluginCardsState,
}

impl OverviewState {
    fn note_input(&self) -> Option<&Entity<InputState>> {
        if !self.batch_selected.is_empty() {
            return None;
        }
        let selected = self.visible.get(self.selected_idx)?;
        self.notes
            .iter()
            .find(|(key, _)| key == selected)
            .map(|(_, input)| input)
    }

    pub(super) fn note_inputs(&self) -> impl Iterator<Item = &Entity<InputState>> {
        self.notes
            .iter()
            .map(|(_, input)| input)
            .chain(self.live.reply_inputs())
    }
}

impl Workbench {
    fn ensure_overview_input(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let state = &mut self.pages.overview;
        let Some(key) = state.visible.get(state.selected_idx) else {
            return;
        };
        if !state.batch_selected.is_empty() || state.note_input().is_some() {
            return;
        }
        let ph = self
            .theme
            .tr("Optional note before continuing…", "继续前的可选备注…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        state.notes.push((key.clone(), entity));
    }

    fn collect_live_review_items(&self) -> Vec<LiveReviewItem> {
        let t = self.theme;
        let mut items = Vec::new();
        for (s_idx, s) in self.sessions.iter().enumerate() {
            if !is_live_session(s) || (self.live.is_some() && (!s.waiting || !s.live.current())) {
                continue;
            }
            let project = if s.project.trim().is_empty() {
                t.tr("No project", "无项目").to_string()
            } else if let Some(live) = &self.live {
                live.project_name(&s.project).to_owned()
            } else {
                s.project.clone()
            };
            for (m_idx, msg) in s.messages.iter().enumerate() {
                if let Message::Permission {
                    title,
                    detail,
                    approved: None,
                } = msg
                {
                    items.push(LiveReviewItem {
                        key: ReviewKey::Permission {
                            session_idx: s_idx,
                            msg_idx: m_idx,
                            painted: self
                                .host
                                .as_ref()
                                .and_then(|host| host.review(s_idx, m_idx))
                                .cloned(),
                        },
                        session_idx: s_idx,
                        project: project.clone(),
                        session_title: s.title.clone(),
                        agent: s.agent,
                        prompt: title.clone(),
                        target: detail.clone(),
                        is_delivery: false,
                    });
                }
            }
            let has_deck = self.live_example_artifact(s) == Some(ExampleArtifact::RetentionDeck);
            if has_deck && !self.pages.overview.dismissed_decks.contains(&s_idx) {
                items.push(LiveReviewItem {
                    key: ReviewKey::Deck { session_idx: s_idx },
                    session_idx: s_idx,
                    project,
                    session_title: s.title.clone(),
                    agent: s.agent,
                    prompt: t
                        .tr(
                            "Q4 Retention Deck ready for review",
                            "第四季度留存率演示文稿待评审",
                        )
                        .to_string(),
                    target: t
                        .tr("7 slides · Deck artifact", "7 页幻灯片 · 演示文稿产物")
                        .to_string(),
                    is_delivery: true,
                });
            }
        }
        items
    }

    fn collect_resolved_records(&self) -> Vec<ResolvedRecord> {
        let t = self.theme;
        let mut out = self.pages.overview.resolved_log.clone();
        for (s_idx, s) in self.sessions.iter().enumerate() {
            if !is_live_session(s) {
                continue;
            }
            for msg in &s.messages {
                if let Message::Permission {
                    title,
                    detail,
                    approved: Some(ok),
                } = msg
                {
                    let summary = format!("{title} ({detail})");
                    let already_logged = out
                        .iter()
                        .any(|r| r.session_idx == s_idx && r.summary == summary);
                    if !already_logged {
                        out.push(ResolvedRecord {
                            session_idx: s_idx,
                            project: if s.project.trim().is_empty() {
                                t.tr("No project", "无项目").to_string()
                            } else {
                                s.project.clone()
                            },
                            session_title: s.title.clone(),
                            agent: s.agent,
                            summary,
                            note: None,
                            approved: *ok,
                        });
                    }
                }
            }
        }
        out
    }

    fn resolve_review_key(
        &mut self,
        key: &ReviewKey,
        approve: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let t = self.theme;
        let note_val = self
            .pages
            .overview
            .notes
            .iter()
            .find(|(target, _)| target == key)
            .map(|(_, inp)| inp.read(cx).value().trim().to_string())
            .filter(|s| !s.is_empty());

        match *key {
            ReviewKey::Permission {
                session_idx,
                msg_idx,
                ref painted,
            } => {
                // An overview row may belong to a background session. Wait for
                // the host's update before moving the row to Resolved.
                if self.host.is_some() || painted.is_some() {
                    self.answer_review(session_idx, msg_idx, painted.as_ref(), approve, None, cx);
                    cx.notify();
                    return;
                }
                let meta = self.sessions.get(session_idx).and_then(|s| {
                    if let Some(Message::Permission { title, detail, .. }) = s.messages.get(msg_idx)
                    {
                        Some((
                            if s.project.trim().is_empty() {
                                t.tr("No project", "无项目").to_string()
                            } else {
                                s.project.clone()
                            },
                            s.title.clone(),
                            s.agent,
                            format!("{title} ({detail})"),
                        ))
                    } else {
                        None
                    }
                });
                if let Some(s) = self.sessions.get_mut(session_idx)
                    && s.answer(msg_idx, approve)
                {
                    if let Some((project, session_title, agent, summary)) = meta {
                        self.pages.overview.resolved_log.insert(
                            0,
                            ResolvedRecord {
                                session_idx,
                                project,
                                session_title,
                                agent,
                                summary,
                                note: note_val,
                                approved: approve,
                            },
                        );
                    }
                    self.notice(
                        if approve {
                            t.tr(
                                "Approved in local preview. No command was run.",
                                "已在本地预览中批准，未实际执行命令。",
                            )
                        } else {
                            t.tr("Declined request.", "已拒绝该请求。")
                        },
                        cx,
                    );
                }
            }
            ReviewKey::Deck { session_idx } => {
                if !self.pages.overview.dismissed_decks.contains(&session_idx) {
                    self.pages.overview.dismissed_decks.push(session_idx);
                }
                if let Some(s) = self.sessions.get(session_idx) {
                    self.pages.overview.resolved_log.insert(
                        0,
                        ResolvedRecord {
                            session_idx,
                            project: if s.project.trim().is_empty() {
                                t.tr("No project", "无项目").to_string()
                            } else {
                                s.project.clone()
                            },
                            session_title: s.title.clone(),
                            agent: s.agent,
                            summary: t
                                .tr("Reviewed Q4 Retention Deck", "已评审第四季度留存率演示文稿")
                                .to_string(),
                            note: note_val,
                            approved: approve,
                        },
                    );
                }
            }
        }

        self.pages.overview.batch_selected.retain(|k| k != key);
        self.pages
            .overview
            .notes
            .retain(|(target, _)| target != key);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn render_overview_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_overview_page(width, height, window, cx);
        }
        let t = self.theme;
        let all_items = self.collect_live_review_items();
        let resolved = self.collect_resolved_records();
        let pending_count = all_items.len();

        let active_tab = self.pages.overview.tab.unwrap_or(if pending_count == 0 {
            OverviewTab::Panorama
        } else {
            OverviewTab::Review
        });

        self.pages
            .overview
            .sync_rows(&all_items, active_tab, self.host.is_some());
        if self.host.is_none() {
            self.ensure_overview_input(window, cx);
        }
        if active_tab == OverviewTab::Panorama {
            self.sync_overview_plugin_cards(cx);
        }
        let topbar =
            self.render_overview_topbar(active_tab, pending_count, resolved.len(), width, cx);
        let body = match active_tab {
            OverviewTab::Review => self.render_overview_review_desk(&all_items, width, cx),
            OverviewTab::Panorama => self.render_overview_panorama(&all_items, width, cx),
            OverviewTab::Done => self.render_overview_resolved(&resolved, width, cx),
        };

        col()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_hidden()
            .child(topbar)
            .child(body)
            .into_any_element()
    }

    fn render_overview_tabs(
        &self,
        active: OverviewTab,
        pending: usize,
        resolved: usize,
        compact: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let count = |n: usize, blocking: bool| {
            (n != 0 && (blocking || !compact)).then(|| {
                div()
                    .flex_none()
                    .text_size(px(11. * t.ui_scale()))
                    .line_height(px(11. * t.ui_scale()))
                    .text_color(t.c("text-tertiary"))
                    .when(blocking, |d| {
                        d.px(px(5.))
                            .py(px(2.))
                            .rounded(px(8.))
                            .bg(t.c("attention-dot").opacity(0.12))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("attention"))
                    })
                    .child(n.to_string())
            })
        };
        crate::settings::controls::segments::with_suffixes::<true, _>(
            t,
            "ov-tabs",
            active,
            vec![
                (
                    OverviewTab::Review,
                    t.tr("Needs review", "待评审"),
                    count(pending, true),
                ),
                (OverviewTab::Panorama, t.tr("Panorama", "全景"), None),
                (
                    OverviewTab::Done,
                    t.tr("Resolved", "已处理"),
                    count(resolved, false),
                ),
            ],
            |_| true,
            cx,
            |this, tab, _, cx| {
                this.pages.overview.tab = Some(tab);
                cx.notify();
            },
        )
    }

    fn render_overview_topbar(
        &self,
        active_tab: OverviewTab,
        pending_count: usize,
        resolved_count: usize,
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let tight = width / t.ui_scale() < 560.0;

        let tabs = self.render_overview_tabs(active_tab, pending_count, resolved_count, tight, cx);

        row()
            .flex_none()
            .justify_between()
            .w_full()
            .h(px(44.0_f32.max(28. * t.ui_scale() + 12.)))
            .px(px(if tight { 12.0 } else { 16.0 }))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .when(!tight, |bar| bar.child(
                row().flex_1().min_w_0().child(
                    div()
                        .truncate()
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(px(20. * t.ui_scale()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("fill-ink"))
                        .child(t.tr("Overview", "总览")),
                ),
            ))
            .child(tabs)
            .child(
                row().when(!tight, |d| d.flex_1()).min_w(px(28.)).justify_end().child(
                    row()
                        .id("ov-refresh-btn")
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Refresh", "刷新"))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("bg-selected")))
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Local preview: synced with in-memory sessions (no host daemon connected).",
                                    "本地预览：已与内存会话状态同步（未接入后台主机）。",
                                ),
                                cx,
                            );
                        }))
                        .child(refresh_mark(false, t)),
                ),
            )
    }

    fn render_overview_review_desk(
        &self,
        all_items: &[LiveReviewItem],
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let filter = self.pages.overview.filter;
        let filtered: Vec<&LiveReviewItem> = all_items
            .iter()
            .filter(|item| filter.includes(item))
            .collect();

        if all_items.is_empty() {
            return div()
                .id("ov-review-empty")
                .flex_1()
                .w_full()
                .min_h_0()
                .overflow_y_scrollbar()
                .px(px(28.0))
                .py(px(44.0))
                .child(
                    col()
                        .max_w(px(540.0))
                        .mx_auto()
                        .gap(px(14.0))
                        .items_center()
                        .child(empty_card(
                            "CheckmarkCircle02Icon",
                            t.tr("All clear, staying quiet", "已全部清空，保持安静"),
                            t.tr(
                                "Pending tool approvals and completed deliveries across active sessions appear here.",
                                "活跃会话中的待审批工具请求和已完成交付会汇总在这里。",
                            ),
                            t,
                        ))
                        .child(
                            action_btn(
                                "ov-empty-start",
                                Some("Add01Icon"),
                                t.tr("New session", "新建会话"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                let proj = this.live_projects().into_iter().next();
                                this.new_session(proj, window, cx);
                            })),
                        ),
                )
                .into_any_element();
        }

        let sel_idx = if filtered.is_empty() {
            0
        } else {
            self.pages.overview.selected_idx.min(filtered.len() - 1)
        };
        let compact = width < 820.0;
        let drawer_open = self.pages.overview.drawer_open;
        let side_drawer = drawer_open && width >= 960.0;
        let inline_drawer = drawer_open && !side_drawer;

        let queue_col = self.render_review_queue(&filtered, sel_idx, compact, cx);
        let stage_col = if !self.pages.overview.batch_selected.is_empty() {
            self.render_batch(&filtered, cx)
        } else if let Some(current) = filtered.get(sel_idx) {
            self.render_review_stage(current, drawer_open, inline_drawer, compact, cx)
        } else {
            div()
                .flex_1()
                .p(px(28.0))
                .child(empty_card(
                    "FilterIcon",
                    t.tr("No matching items", "没有匹配的待评审项"),
                    t.tr(
                        "Switch back to All to inspect other pending items.",
                        "切回“全部”查看其他待处理事项。",
                    ),
                    t,
                ))
                .into_any_element()
        };

        if compact {
            return col()
                .flex_1()
                .w_full()
                .min_h_0()
                .overflow_hidden()
                .child(queue_col)
                .child(stage_col)
                .into_any_element();
        }

        let mut desk = row()
            .flex_1()
            .w_full()
            .min_h_0()
            .items_stretch()
            .overflow_hidden()
            .child(queue_col)
            .child(stage_col);

        if side_drawer
            && self.pages.overview.batch_selected.is_empty()
            && let Some(current) = filtered.get(sel_idx)
        {
            desk = desk.child(self.render_overview_drawer(current, false, cx));
        }

        desk.into_any_element()
    }

    fn render_review_queue(
        &self,
        filtered: &[&LiveReviewItem],
        sel_idx: usize,
        compact: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let filter = self.pages.overview.filter;
        let batch_count = self
            .pages
            .overview
            .batch_selected
            .iter()
            .filter(|k| matches!(k, ReviewKey::Permission { .. }))
            .count();

        let filter_row = row()
            .flex_wrap()
            .px(px(14.0))
            .py(px(10.0))
            .gap(px(6.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                chip_btn(
                    "ov-flt-all",
                    t.tr("All", "全部"),
                    filter == ReviewFilter::All,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.filter = ReviewFilter::All;
                    this.pages.overview.visible.clear();
                    this.pages.overview.scroll.scroll_to_item(0);
                    this.pages.overview.selected_idx = 0;
                    cx.notify();
                })),
            )
            .child(
                chip_btn(
                    "ov-flt-perm",
                    t.tr("Approvals", "待审批"),
                    filter == ReviewFilter::Permission,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.filter = ReviewFilter::Permission;
                    this.pages.overview.visible.clear();
                    this.pages.overview.scroll.scroll_to_item(0);
                    this.pages.overview.selected_idx = 0;
                    cx.notify();
                })),
            )
            .child(
                chip_btn(
                    "ov-flt-deliv",
                    t.tr("Deliveries", "交付产物"),
                    filter == ReviewFilter::Delivery,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.filter = ReviewFilter::Delivery;
                    this.pages.overview.visible.clear();
                    this.pages.overview.scroll.scroll_to_item(0);
                    this.pages.overview.selected_idx = 0;
                    cx.notify();
                })),
            );

        let mut list = col()
            .id("ov-queue-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.pages.overview.scroll)
            .p(px(10.0))
            .gap(px(6.0));
        for (i, item) in filtered.iter().enumerate() {
            let selected = i == sel_idx;
            let key = item.key.clone();
            let batchable = key.batch_eligible(self.host.is_some());
            let checked = self.pages.overview.batch_selected.contains(&key);
            let badge_bg = if item.is_delivery {
                t.c("success-tint")
            } else {
                t.c("warning-tint")
            };
            let badge_fg = if item.is_delivery {
                t.c("success")
            } else {
                t.c("warning")
            };
            let badge_lbl = if item.is_delivery {
                t.tr("Delivery", "交付")
            } else {
                t.tr("Approval", "审批")
            };

            list = list.child(
                col()
                    .id(("ov-queue-item", i))
                    .flex_shrink_0()
                    .p(px(11.0))
                    .gap(px(6.0))
                    .rounded(px(10.0))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if selected {
                        t.c("border-strong")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if selected {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-surface")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages.overview.selected_idx = i;
                        cx.notify();
                    }))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(6.0))
                                    .when(batchable, |el| {
                                        el.child(
                                            crate::ui::test_target(
                                                div(),
                                                if i == 0 { "batch-first" } else { "batch-other" },
                                            )
                                            .id(("ov-batch-chk", i))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(pos) = this
                                                    .pages
                                                    .overview
                                                    .batch_selected
                                                    .iter()
                                                    .position(|k| *k == key)
                                                {
                                                    this.pages.overview.batch_selected.remove(pos);
                                                } else {
                                                    this.pages
                                                        .overview
                                                        .batch_selected
                                                        .push(key.clone());
                                                }
                                                cx.notify();
                                            }))
                                            .child(kettu_checkbox(checked, t)),
                                        )
                                    })
                                    .child(icon(item.agent, 14.0, agent_mark_color(item.agent, t)))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(item.project.clone()),
                                    ),
                            )
                            .child(pill_badge(badge_lbl, badge_bg, badge_fg)),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .truncate()
                            .child(item.prompt.clone()),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .truncate()
                            .child(item.target.clone()),
                    ),
            );
        }

        let mut rail =
            col()
                .flex_none()
                .when(!compact, |el| {
                    el.w(px(300.0))
                        .h_full()
                        .border_r_1()
                        .border_color(t.c("border-subtle"))
                })
                .when(compact, |el| {
                    el.w_full()
                        .max_h(px(164.0))
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                })
                .bg(mix(t.c("bg-app"), t.c("bg-subtle"), 0.45))
                .child(filter_row)
                .child(col().relative().min_h_0().flex_1().child(list).child(
                    crate::ui::scrollbar("overview-bar", &self.pages.overview.scroll, t),
                ));

        if batch_count > 0 {
            let keys = self.pages.overview.batch_selected.clone();
            rail = rail.child(
                row()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(format!("{} {}", batch_count, t.tr("selected", "项已选"))),
                    )
                    .child(
                        action_btn(
                            "ov-batch-clear",
                            Some("Cancel01Icon"),
                            t.tr("Clear selection", "取消选择"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.pages.overview.batch_selected == keys {
                                this.pages.overview.batch_selected.clear();
                                cx.notify();
                            }
                        })),
                    ),
            );
        }

        rail.into_any_element()
    }

    fn render_review_stage(
        &self,
        item: &LiveReviewItem,
        drawer_shown: bool,
        inline_drawer: bool,
        compact: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let key = item.key.clone();
        let s_idx = item.session_idx;
        let is_delivery = item.is_delivery;

        let latest_assistant = self.sessions.get(s_idx).and_then(|s| {
            s.messages.iter().rev().find_map(|m| match m {
                Message::Assistant(text) => Some(text.clone()),
                _ => None,
            })
        });

        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(8.0))
                    .child(icon(item.agent, 16.0, agent_mark_color(item.agent, t)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(format!(
                                "{} · {} · {}",
                                agent_display_name(item.agent),
                                item.project,
                                item.session_title
                            )),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .when(s_idx != self.active && !self.split.contains(s_idx), |r| {
                        r.child(
                            action_btn(
                                "ov-open-split",
                                Some("Layout2ColumnIcon"),
                                t.tr("Split", "分屏"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_session_in_split(s_idx, false, window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        action_btn(
                            "ov-open-chat",
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open session", "打开会话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_session(s_idx, window, cx);
                                if is_delivery {
                                    this.show_pane(Some(Pane::Deck), cx);
                                }
                            },
                        )),
                    )
                    .child(
                        action_btn(
                            "ov-toggle-drawer",
                            Some("SidebarRightIcon"),
                            if drawer_shown {
                                t.tr("Hide context", "收起上下文")
                            } else {
                                t.tr("Context", "上下文")
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.drawer_open = !this.pages.overview.drawer_open;
                            cx.notify();
                        })),
                    ),
            );

        let detail_card = if is_delivery {
            surface_card(t)
                .p(px(16.0))
                .gap(px(12.0))
                .child(
                    div()
                        .rounded(px(10.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .cursor_pointer()
                        .id("ov-deck-cover")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(s_idx, window, cx);
                            this.show_pane(Some(Pane::Deck), cx);
                        }))
                        .child(crate::deck::deck_preview(460.0, t)),
                )
                .child(
                    row()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-secondary"))
                                .child(item.target.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("info"))
                                .child(t.tr(
                                    "Click cover to inspect slides ›",
                                    "点击封面在侧栏检视幻灯片 ›",
                                )),
                        ),
                )
        } else {
            surface_card(t)
                .p(px(16.0))
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("REQUESTED TARGET", "请求目标")),
                )
                .child(
                    row()
                        .px(px(12.0))
                        .py(px(10.0))
                        .gap(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-code-block"))
                        .child(icon("CodeIcon", 15.0, t.c("icon-default")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .font_family("JetBrains Mono")
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(item.target.clone()),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(fact_chip(
                            t.tr("Project", "项目"),
                            if self.live.is_some() {
                                &self.sessions[s_idx].project
                            } else {
                                &item.project
                            },
                            t,
                        ))
                        .child(fact_chip(
                            t.tr("Mode", "执行模式"),
                            if self.live.is_some() {
                                if self.is_remote_workspace() {
                                    t.tr("Remote agent", "远端智能体")
                                } else {
                                    t.tr("Local agent", "本机智能体")
                                }
                            } else if self.host.is_some() {
                                t.tr("Test host", "测试主机")
                            } else {
                                t.tr("Local preview", "本地预览")
                            },
                            t,
                        )),
                )
        };

        let mut content = col()
            .max_w(px(660.0))
            .w_full()
            .mx_auto()
            .gap(px(16.0))
            .child(header)
            .child(
                div()
                    .font_family("Manrope")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(item.prompt.clone()),
            )
            .child(detail_card);

        if let Some(summary) = latest_assistant {
            let trimmed = summary.trim();
            if !trimmed.is_empty() {
                content = content.child(
                    surface_card(t)
                        .p(px(14.0))
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("LATEST SESSION CONTEXT", "会话最新上下文")),
                        )
                        .child(
                            div()
                                .id("ov-latest-context-scroll")
                                .max_h(px(220.0))
                                .overflow_y_scrollbar()
                                .whitespace_normal()
                                .text_size(px(t.ui))
                                .line_height(px(20.0))
                                .text_color(t.c("text-secondary"))
                                .child(trimmed.to_owned()),
                        ),
                );
            }
        }

        if self.host.is_none()
            && let Some(note_input) = self.pages.overview.note_input()
        {
            content = content.child(
                row()
                    .h(px(36.0))
                    .px(px(11.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(
                        Input::new(note_input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }

        let denial = key.clone();
        let actions = if key.needs_card() {
            row().justify_end().child(
                action_btn(
                    "ov-answer-card",
                    Some("ArrowUpRight01Icon"),
                    t.tr("Review options in session", "前往会话查看选项"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session(s_idx, window, cx);
                    if let ReviewKey::Permission { msg_idx, .. } = key {
                        this.sessions[s_idx].reveal(msg_idx);
                    }
                })),
            )
        } else if is_delivery {
            row()
                .justify_between()
                .pt(px(4.0))
                .child(
                    action_btn(
                        "ov-mark-reviewed",
                        Some("Tick02Icon"),
                        t.tr("Mark reviewed", "标记已评审"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.resolve_review_key(&key, true, window, cx);
                    })),
                )
                .child(
                    action_btn(
                        "ov-open-deck-primary",
                        Some("Presentation01Icon"),
                        t.tr("Open deck", "打开演示文稿"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(s_idx, window, cx);
                        this.show_pane(Some(Pane::Deck), cx);
                    })),
                )
        } else {
            row()
                .justify_between()
                .pt(px(4.0))
                .child(
                    row().gap(px(8.0)).child(kbd_cap("Esc", t)).child(
                        action_btn(
                            "ov-deny-btn",
                            Some("Cancel01Icon"),
                            t.tr("Deny", "拒绝"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.resolve_review_key(&denial, false, window, cx);
                            },
                        )),
                    ),
                )
                .child(
                    row()
                        .gap(px(8.0))
                        .child(kbd_cap(
                            if key.requires_modifier() {
                                if cfg!(target_os = "macos") {
                                    "⌘ Enter"
                                } else {
                                    "Ctrl Enter"
                                }
                            } else {
                                "Enter"
                            },
                            t,
                        ))
                        .child(
                            action_btn(
                                "ov-allow-btn",
                                Some("Tick02Icon"),
                                t.tr("Allow", "允许"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.resolve_review_key(&key, true, window, cx);
                                },
                            )),
                        ),
                )
        };

        let mut stage_inner = content.child(actions);
        if inline_drawer {
            stage_inner = stage_inner.child(self.render_overview_drawer(item, true, cx));
        }

        div()
            .id("ov-stage-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(if compact { 16.0 } else { 28.0 }))
            .py(px(if compact { 14.0 } else { 24.0 }))
            .child(stage_inner)
            .into_any_element()
    }

    fn render_overview_drawer(
        &self,
        item: &LiveReviewItem,
        inline: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let dtab = self.pages.overview.drawer_tab;
        let session = self.sessions.get(item.session_idx);

        let head = row()
            .justify_between()
            .px(px(14.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "ov-drw-thread",
                            t.tr("Thread", "对话记录"),
                            None,
                            dtab == DrawerTab::Thread,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.drawer_tab = DrawerTab::Thread;
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "ov-drw-target",
                            t.tr("Target", "目标详情"),
                            None,
                            dtab == DrawerTab::Target,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.drawer_tab = DrawerTab::Target;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .id("ov-drw-close")
                    .justify_center()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.overview.drawer_open = false;
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 14.0, t.c("text-tertiary"))),
            );

        let mut body = col().p(px(14.0)).gap(px(10.0));
        if dtab == DrawerTab::Thread {
            if let Some(s) = session {
                for msg in &s.messages {
                    let (role, content) = match msg {
                        Message::User(txt) => (t.tr("User", "用户"), txt.clone()),
                        Message::Assistant(txt) => (t.tr("Agent", "智能体"), txt.clone()),
                        Message::Tool { title, body, .. } => {
                            (t.tr("Tool", "工具"), format!("{title}\n{body}"))
                        }
                        Message::Permission { title, detail, .. } => {
                            (t.tr("Approval", "审批"), format!("{title}: {detail}"))
                        }
                        Message::Marker { .. } | Message::Subagent { .. } => continue,
                        Message::Deck => (
                            t.tr("Artifact", "产物"),
                            t.tr(
                                "Q4 Retention Deck (7 slides)",
                                "第四季度留存率演示文稿（7 页）",
                            )
                            .to_string(),
                        ),
                    };
                    body = body.child(
                        surface_card(t)
                            .p(px(10.0))
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-tertiary"))
                                    .child(role),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(18.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(content),
                            ),
                    );
                }
            }
        } else {
            body = body.child(
                surface_card(t)
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(item.target.clone()),
                    )
                    .when_some(session, |el, s| {
                        let tool_out = s.messages.iter().rev().find_map(|m| match m {
                            Message::Tool { title, body, .. } => {
                                Some(format!("// {title}\n{body}"))
                            }
                            _ => None,
                        });
                        el.when_some(tool_out, |el, snippet| {
                            el.child(
                                div()
                                    .p(px(10.0))
                                    .rounded(px(6.0))
                                    .bg(t.c("bg-code-block"))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(snippet),
                            )
                        })
                    }),
            );
        }

        if inline {
            return surface_card(t)
                .w_full()
                .overflow_hidden()
                .child(head)
                .child(body)
                .into_any_element();
        }

        col()
            .flex_none()
            .w(px(330.0))
            .h_full()
            .border_l_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(head)
            .child(
                div()
                    .id("ov-drawer-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_overview_panorama(
        &self,
        review_items: &[LiveReviewItem],
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 720.0;
        let card_w = pulse_width(width, narrow, t);
        let live_indices = self.live_session_indices();
        let has_live = !live_indices.is_empty();
        let running_indices: Vec<usize> = live_indices
            .iter()
            .copied()
            .filter(|&i| self.sessions[i].running)
            .collect();

        // Four Pulse cards matching overview.css (.k-ov-pulse-grid / .k-ov-pulse-card)
        let pulse_row = row()
            .flex_wrap()
            .w_full()
            .gap(px(10.0))
            .child(
                pulse_card(
                    PulseSpec {
                        id: "ov-pulse-review",
                        interactive: true,
                        label: t.tr("Needs review", "待评审"),
                        figure: review_items.len().to_string(),
                        unit: Some(t.tr("items waiting", "项待拍板")),
                        hint: if review_items.is_empty() {
                            t.tr("All clear, staying quiet", "已全部清空，保持安静")
                        } else {
                            t.tr("Open decision desk ›", "前往待评审拍板 ›")
                        },
                        dot: Some(if review_items.is_empty() {
                            t.c("thread-done")
                        } else {
                            t.c("attention-dot")
                        }),
                    },
                    card_w,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.tab = Some(OverviewTab::Review);
                    cx.notify();
                })),
            )
            .child(
                pulse_card(
                    PulseSpec {
                        id: "ov-pulse-running",
                        interactive: true,
                        label: t.tr("Running now", "正在并行"),
                        figure: running_indices.len().to_string(),
                        unit: Some(t.tr("active jobs", "个作业")),
                        hint: if running_indices.is_empty() {
                            t.tr("All agents are currently idle", "所有智能体当前空闲")
                        } else {
                            t.tr("Streaming turns in progress", "后台对话轮次正在运行")
                        },
                        dot: (running_indices.len() > 0).then_some(t.c("info")),
                    },
                    card_w,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pages.overview.panorama.reveal(window, cx, this.theme);
                })),
            )
            .child(pulse_card(
                PulseSpec {
                    id: "ov-pulse-load",
                    interactive: false,
                    label: t.tr("Host load", "本机负载"),
                    figure: "—".to_string(),
                    unit: None,
                    hint: if has_live {
                        t.tr(
                            "Preview mode · host monitor inactive",
                            "本地预览 · 未接入实时负载采集",
                        )
                    } else {
                        t.tr("Sampling live host load…", "正在采集实时负载...")
                    },
                    dot: Some(t.c("thread-done")),
                },
                card_w,
                t,
            ))
            .child(
                pulse_card(
                    PulseSpec {
                        id: "ov-pulse-quota",
                        interactive: true,
                        label: t.tr("Quota level", "额度水位"),
                        figure: if has_live {
                            "42%".to_string()
                        } else {
                            "—".to_string()
                        },
                        unit: None,
                        hint: if has_live {
                            t.tr("Preview sample · View usage", "预览样例 · 前往用量")
                        } else {
                            t.tr(
                                "No plan window readings · View usage",
                                "暂无套餐窗口读数 · 前往用量",
                            )
                        },
                        dot: None,
                    },
                    card_w,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.navigate(Page::Usage, window, cx);
                })),
            );

        // Section 1: Running now (.k-ov-sec-head + .k-ov-empty-inline)
        let mut running_section = col().gap(px(10.0)).child(
            row()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(t.tr("Running now", "正在进行")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("text-tertiary"))
                        .child(running_indices.len().to_string()),
                ),
        );

        if running_indices.is_empty() {
            running_section = running_section.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .min_h(px(46.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .gap(px(10.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("No jobs running right now", "当前没有正在运行的作业")),
                    )
                    .child(
                        action_btn(
                            "ov-pano-new-session",
                            Some("Add01Icon"),
                            t.tr("New session", "新建会话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let proj = this.live_projects().into_iter().next();
                            this.new_session(proj, window, cx);
                        })),
                    ),
            );
        } else {
            let mut list_card = col()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            for (pos, &s_idx) in running_indices.iter().enumerate() {
                let s = &self.sessions[s_idx];
                list_card = list_card.child(self.render_pano_session_row(s_idx, s, pos > 0, cx));
            }
            running_section = running_section.child(list_card);
        }

        // Section 2: Recent deliveries (.k-ov-sec-head + .k-ov-empty-inline)
        let mut deliveries_section = col().gap(px(10.0)).child(
            row()
                .flex_wrap()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(t.tr("Recent deliveries", "近期交付")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Last 24h · Read-only stream, no archiving needed",
                            "近 24 小时 · 只读脉络，无需逐条归档",
                        )),
                ),
        );

        if !has_live {
            deliveries_section = deliveries_section.child(
                row()
                    .min_h(px(46.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "No PRs, tasks, or artifacts delivered in the last 24 hours",
                        "近 24 小时暂无新交付的 PR、任务或产物",
                    )),
            );
        } else {
            let mut list_card = col()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            let mut row_count = 0_usize;
            if let Some(d_idx) = self.deck_session_idx() {
                let s = &self.sessions[d_idx];
                list_card = list_card.child(
                    row()
                        .id("ov-pano-deck-row")
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(d_idx, window, cx);
                            this.show_pane(Some(Pane::Deck), cx);
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(10.0))
                                .child(
                                    row()
                                        .justify_center()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .rounded(px(7.0))
                                        .bg(t.c("kind-slides-tint"))
                                        .child(icon(
                                            "Presentation01Icon",
                                            14.5,
                                            t.c("kind-slides"),
                                        )),
                                )
                                .child(
                                    col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(t.tr(
                                                    "Q4 Retention Deck",
                                                    "第四季度留存率演示文稿",
                                                )),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!("{} · {}", s.project, s.title)),
                                        ),
                                ),
                        )
                        .child(pill_badge(
                            t.tr("Deck · 7 slides", "文稿 · 7 页"),
                            t.c("kind-slides-tint"),
                            t.c("kind-slides"),
                        )),
                );
                row_count += 1;
            }
            for &s_idx in &live_indices {
                let s = &self.sessions[s_idx];
                if s.running || s.waiting {
                    continue;
                }
                list_card =
                    list_card.child(self.render_pano_session_row(s_idx, s, row_count > 0, cx));
                row_count += 1;
            }
            deliveries_section = deliveries_section.child(list_card);
        }

        let plugin_cards = self.render_plugin_card_slot(
            plugin_cards::CardSlotKind::Overview,
            (width - if narrow { 32.0 } else { 64.0 }).min(1040.0),
            cx,
        );

        self.pages
            .overview
            .panorama
            .body(
                col()
                    .w_full()
                    .max_w(px(1040.0))
                    .mx_auto()
                    .gap(px(24.0))
                    .child(pulse_row)
                    .child(running_section)
                    .child(deliveries_section)
                    .when_some(plugin_cards, |el, cards| el.child(cards)),
                narrow,
                t,
            )
            .into_any_element()
    }

    fn render_pano_session_row(
        &self,
        s_idx: usize,
        s: &crate::session::Session,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let proj = if s.project.trim().is_empty() {
            t.tr("No project", "无项目")
        } else {
            s.project.as_str()
        };
        let (lbl, bg, fg) = if s.running {
            (t.tr("Running", "运行中"), t.c("bg-selected"), t.c("info"))
        } else if s.unread {
            (
                t.tr("New reply", "新回复"),
                t.c("bg-selected"),
                t.c("attention"),
            )
        } else {
            (
                t.tr("Completed", "已完成"),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            )
        };
        row()
            .id(("ov-pano-sess", s_idx))
            .role(gpui::Role::Button)
            .aria_label(s.title.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(|st| st.bg(t.c("bg-selected")))
            .justify_between()
            .px(px(16.0))
            .py(px(11.0))
            .gap(px(12.0))
            .cursor_pointer()
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|st| st.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_session(s_idx, window, cx);
            }))
            .child(
                row()
                    .min_w_0()
                    .gap(px(10.0))
                    .child(icon(s.agent, 16.0, agent_mark_color(s.agent, t)))
                    .child(
                        col()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(s.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!(
                                        "{} · {} {}",
                                        proj,
                                        s.messages.len(),
                                        t.tr("messages", "条消息")
                                    )),
                            ),
                    ),
            )
            .child(pill_badge(lbl, bg, fg))
    }

    fn render_overview_resolved(
        &self,
        records: &[ResolvedRecord],
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 720.0;

        let inner = if records.is_empty() {
            col()
                .max_w(px(540.0))
                .mx_auto()
                .pt(px(24.0))
                .child(empty_card(
                    "CheckmarkCircle02Icon",
                    t.tr("No resolved decisions yet", "还没有已处理的记录"),
                    t.tr(
                        "Tool approvals and delivery reviews you complete in this workspace will appear here.",
                        "你在工作台中完成的工具审批与交付评审会记录在这里。",
                    ),
                    t,
                ))
        } else {
            let mut card = surface_card(t).overflow_hidden();
            for (i, rec) in records.iter().enumerate() {
                let s_idx = rec.session_idx;
                let (lbl, bg, fg) = if rec.approved {
                    (
                        t.tr("Approved", "已批准"),
                        t.c("success-tint"),
                        t.c("success"),
                    )
                } else {
                    (
                        t.tr("Declined", "已拒绝"),
                        t.c("danger-tint"),
                        t.c("danger"),
                    )
                };
                card = card.child(
                    row()
                        .justify_between()
                        .px(px(16.0))
                        .py(px(12.0))
                        .gap(px(12.0))
                        .when(i > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(10.0))
                                .child(icon(rec.agent, 16.0, agent_mark_color(rec.agent, t)))
                                .child(
                                    col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(rec.summary.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(match &rec.note {
                                                    Some(n) => format!(
                                                        "{} · {} · “{}”",
                                                        rec.project, rec.session_title, n
                                                    ),
                                                    None => format!(
                                                        "{} · {}",
                                                        rec.project, rec.session_title
                                                    ),
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            row().gap(px(10.0)).child(pill_badge(lbl, bg, fg)).child(
                                action_btn(
                                    ("ov-res-open", i),
                                    None,
                                    t.tr("View session", "查看会话"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_session(s_idx, window, cx);
                                    },
                                )),
                            ),
                        ),
                );
            }
            col()
                .w_full()
                .max_w(px(960.0))
                .mx_auto()
                .gap(px(12.0))
                .child(card)
        };

        div()
            .id("ov-resolved-scroll")
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(if narrow { px(16.0) } else { px(28.0) })
            .pt(px(24.0))
            .pb(px(48.0))
            .child(inner)
            .into_any_element()
    }
}

fn pulse_width(width: f32, narrow: bool, t: Theme) -> f32 {
    let inner = (width - if narrow { 32. } else { 64. }).clamp(0., 1040.);
    let cols = if width / t.ui_scale().max(1.) <= 1080. {
        2.
    } else {
        4.
    };
    ((inner + 10.) / cols - 10.).floor().max(0.)
}

struct PulseSpec {
    interactive: bool,
    id: &'static str,
    label: &'static str,
    figure: String,
    unit: Option<&'static str>,
    hint: &'static str,
    dot: Option<Hsla>,
}

fn pulse_card(spec: PulseSpec, card_w: f32, t: Theme) -> gpui::Stateful<Div> {
    crate::ui::test_target(col(), spec.id)
        .id(spec.id)
        .min_w_0()
        .flex_grow(1.)
        .flex_basis(px(card_w))
        .px(px(14.0))
        .py(px(12.0))
        .gap(px(6.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-surface"))
        .when(spec.interactive, |card| {
            card.role(gpui::Role::Button)
                .aria_label(format!("{} {}", spec.label, spec.figure))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(t.c("focus")))
                .cursor_pointer()
                .hover(|s| s.border_color(t.c("border-default")))
        })
        .child(
            row()
                .justify_between()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0 * t.ui_scale()))
                        .line_height(px(16.0 * t.ui_scale()))
                        .text_color(t.c("text-tertiary"))
                        .child(spec.label),
                )
                .when_some(spec.dot, |el, c| {
                    el.child(if spec.id == "ov-pulse-running" {
                        super::kit::running_dot(c, 6., t)
                    } else {
                        status_dot(c, 6.)
                    })
                }),
        )
        .child(
            row()
                .items_baseline()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(19.0 * t.ui_scale()))
                        .line_height(px(23.0 * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(spec.figure),
                )
                .when_some(spec.unit, |el, u| {
                    el.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0 * t.ui_scale()))
                            .line_height(px(16.0 * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .child(u),
                    )
                }),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.5 * t.ui_scale()))
                .line_height(px(16.0 * t.ui_scale()))
                .text_color(t.c("text-secondary"))
                .child(spec.hint),
        )
}

fn fact_chip(key: &'static str, val: &str, t: Theme) -> Div {
    row()
        .max_w_full()
        .min_w_0()
        .px(px(8.0))
        .py(px(3.5))
        .gap(px(5.0))
        .rounded(px(6.0))
        .bg(t.c("bg-subtle"))
        .text_size(px(11.5))
        .child(
            div()
                .flex_shrink_0()
                .text_color(t.c("text-tertiary"))
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(val.to_string()),
        )
}
