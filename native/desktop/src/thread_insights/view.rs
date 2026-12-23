//! GPUI views for in-session thread insights: tabbed drawer (`render_thread_insights`)
//! and live thought translation card (`render_live_thought_translations_bar`).
use gpui::{Context, Div, FontWeight, Role, Stateful, div, prelude::*, px, relative};

use super::model::{
    ContextEstimates, DiffOp, EntryKind, FamilyUsageRollup, FullEntry, InsightEntry, InsightsTab,
    ModelRequestsOverview, OutlineEntry, SessionInsights, SessionOutputs, ThoughtViewMode,
    format_currency, format_duration, format_thought_attribution, word_diff,
};
use crate::{
    Workbench,
    composer::usage::token_count,
    host::live,
    settings::TokenUnit,
    ui::{Theme, col, icon, row, scrollbar},
};

const NARROW_WIDTH: f32 = 460.;

fn tab_label(tab: InsightsTab, t: Theme) -> &'static str {
    match tab {
        InsightsTab::Outline => t.tr("Outline", "大纲"),
        InsightsTab::Entries => t.tr("Entries", "条目"),
        InsightsTab::Outputs => t.tr("Outputs", "产物"),
        InsightsTab::Context => t.tr("Context", "上下文"),
        InsightsTab::Requests => t.tr("Requests", "请求"),
        InsightsTab::Family => t.tr("Family", "会话组"),
    }
}

fn tab_icon(tab: InsightsTab) -> &'static str {
    match tab {
        InsightsTab::Outline => "Search01Icon",
        InsightsTab::Entries => "Message01Icon",
        InsightsTab::Outputs => "StackStarIcon",
        InsightsTab::Context => "Layers01Icon",
        InsightsTab::Requests => "Activity01Icon",
        InsightsTab::Family => "PieChartIcon",
    }
}

fn pill_button(
    id: (&'static str, usize),
    glyph: Option<&'static str>,
    label: impl Into<String>,
    active: bool,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if !enabled {
        t.c("shell-faint")
    } else if active {
        t.c("shell-accent")
    } else {
        t.c("shell-ink")
    };
    row()
        .id(id)
        .role(Role::Button)
        .h(px(24.))
        .px(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(if active {
            t.c("border-strong")
        } else {
            t.c("border-default")
        })
        .bg(if active {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
        })
        .when_some(glyph, |d, name| d.child(icon(name, 12., fg)))
        .child(label.into())
}

fn card_box(t: Theme) -> Div {
    col()
        .min_w_0()
        .w_full()
        .p(px(10.))
        .gap(px(6.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
}

fn skeleton_rows(t: Theme, count: usize) -> Div {
    let mut box_col = col().w_full().gap(px(6.)).py(px(4.));
    for i in 0..count {
        let w = if i % 2 == 0 { 0.85 } else { 0.62 };
        box_col = box_col.child(
            div()
                .h(px(14.))
                .w(relative(w))
                .rounded(px(4.))
                .bg(t.c("bg-subtle")),
        );
    }
    box_col
}

fn error_row(
    id: (&'static str, usize),
    code: &str,
    t: Theme,
    on_retry: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> Div {
    row()
        .w_full()
        .gap(px(8.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(t.c("tone-amber-fill"))
        .border_1()
        .border_color(t.c("tone-amber-edge"))
        .child(icon("AlertCircleIcon", 14., t.c("tone-amber")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(t.c("composer-ink"))
                .child(live::label(code, t)),
        )
        .child(
            pill_button(
                id,
                Some("RefreshIcon"),
                t.tr("Retry", "重试"),
                false,
                true,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                on_retry(this, cx);
            })),
        )
}

fn empty_notice(glyph: &'static str, title: &str, detail: &str, t: Theme) -> Div {
    col()
        .w_full()
        .py(px(16.))
        .px(px(12.))
        .gap(px(4.))
        .items_center()
        .text_center()
        .child(icon(glyph, 16., t.c("text-disabled")))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(detail.to_owned()),
        )
}

fn format_tok(n: Option<u64>, zh: bool, unit: TokenUnit) -> String {
    match n {
        Some(v) => token_count(v, zh, unit),
        None => "—".to_owned(),
    }
}

fn entry_kind_label(kind: EntryKind, t: Theme) -> (&'static str, &'static str) {
    match kind {
        EntryKind::User => ("Message01Icon", t.tr("You", "用户")),
        EntryKind::Agent => ("BubbleChatIcon", t.tr("Reply", "回复")),
        EntryKind::Thought => ("InformationCircleIcon", t.tr("Thinking", "思考")),
        EntryKind::Tool => ("FlowIcon", t.tr("Tool", "工具")),
        EntryKind::Plan => ("CheckmarkCircle02Icon", t.tr("Plan", "计划")),
        EntryKind::Notice => ("AlertCircleIcon", t.tr("Notice", "提示")),
        EntryKind::Other => ("Activity01Icon", t.tr("Event", "事件")),
    }
}

impl Workbench {
    /// Compact inline card rendered in the live session stage when thought translation
    /// is active (loading or translated for the current UI language), exposing Original /
    /// Translation switching, attribution, and the in-session Auto-translate toggle.
    pub(crate) fn render_live_thought_translations_bar(
        &self,
        id: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.live.as_ref()?;
        let row_state = self.thread_insights.rows.get(&id)?;
        let current_lang = self.current_thought_language();

        // Pick the newest translated or in-flight thought matching the current UI language.
        let latest = row_state
            .thought_order
            .iter()
            .rev()
            .find_map(|eid| {
                let tr = row_state.thoughts.get(eid)?;
                (tr.language == current_lang && (tr.loading || tr.translation.is_some()))
                    .then_some((eid, tr))
            })
            .or_else(|| {
                row_state.thoughts.iter().rev().find(|(_, tr)| {
                    tr.language == current_lang && (tr.loading || tr.translation.is_some())
                })
            })?;

        let (entry_id, tr) = latest;
        let t = self.theme;
        let narrow = width < NARROW_WIDTH;
        let auto_on = self.settings.auto_translate_thoughts;
        let showing_translation =
            tr.view == ThoughtViewMode::Translation && tr.translation.is_some();

        let body_text = if tr.loading {
            t.tr("Translating thinking summary…", "正在翻译思考摘要…")
                .to_owned()
        } else if showing_translation {
            tr.translation.clone().unwrap_or_default()
        } else {
            tr.source_text.clone()
        };

        let eid_orig = entry_id.clone();
        let eid_tr = entry_id.clone();

        let mut actions = row().gap(px(5.)).flex_wrap();
        if tr.translation.is_some() {
            actions = actions
                .child(
                    pill_button(
                        ("live-tr-orig", id),
                        None,
                        t.tr("Original", "原文"),
                        !showing_translation,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_thought_view(id, &eid_orig, ThoughtViewMode::Original, cx);
                    })),
                )
                .child(
                    pill_button(
                        ("live-tr-view", id),
                        None,
                        t.tr("Translation", "译文"),
                        showing_translation,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_thought_view(id, &eid_tr, ThoughtViewMode::Translation, cx);
                    })),
                );
        }
        actions = actions
            .child(
                pill_button(
                    ("live-tr-auto", id),
                    Some("Globe02Icon"),
                    if auto_on {
                        t.tr("Auto: On", "自动翻译：开")
                    } else {
                        t.tr("Auto: Off", "自动翻译：关")
                    },
                    auto_on,
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_auto_translate_thoughts(cx);
                })),
            )
            .child(
                pill_button(
                    ("live-tr-all", id),
                    None,
                    t.tr("Entries", "全部条目"),
                    false,
                    self.services_ready(),
                    t,
                )
                .when(self.services_ready(), |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_thread_insights_tab(id, InsightsTab::Entries, cx);
                    }))
                }),
            );

        let head = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(6.))
            .flex_wrap()
            .child(
                row()
                    .min_w_0()
                    .gap(px(5.))
                    .child(icon("Globe02Icon", 12.5, t.c("shell-accent")))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(if tr.loading {
                                t.tr("Translating thinking…", "正在翻译思考…")
                            } else {
                                t.tr("Thinking translation", "思考译文")
                            }),
                    ),
            )
            .child(actions);

        let mut card = col()
            .id(("live-thought-translation", id))
            .w_full()
            .min_w_0()
            .px(px(if narrow { 8. } else { 10. }))
            .py(px(7.))
            .gap(px(5.))
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(head);

        if !body_text.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(17.5))
                    .text_color(t.c("text-secondary"))
                    .child(body_text),
            );
        }

        if showing_translation
            && let Some(meta) = format_thought_attribution(
                tr.agent.as_deref(),
                tr.model.as_deref(),
                tr.fallback_from.as_deref(),
                t.zh,
            )
        {
            card = card.child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(meta),
            );
        }

        Some(div().w_full().child(card))
    }

    /// Main native GPUI Thread Insights panel/drawer covering all 9 upstream
    /// capabilities (`pageWindow`, `entry`, `modelRequestsOverview`, `outputs`,
    /// `outline` + `outlineTitles`, `translateThought`, `usages`,
    /// `contextEstimates`, `sendOriginal`). Returns `None` when closed or not live.
    pub(crate) fn render_thread_insights(
        &self,
        id: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.live.as_ref()?;
        if !self.thread_insights.open {
            return None;
        }
        let session = self.sessions.get(id)?;
        if !session.session_available() {
            return None;
        }
        let t = self.theme;
        let narrow = width < NARROW_WIDTH;
        let ready = self.services_ready();
        let tab = self.thread_insights.active_tab;
        let row_state = self.thread_insights.rows.get(&id);

        let mut header_tabs = row().min_w_0().flex_1().flex_wrap().gap(px(4.));
        for (ix, item) in InsightsTab::ALL.iter().copied().enumerate() {
            let active = item == tab;
            header_tabs = header_tabs.child(
                pill_button(
                    ("insights-tab", id * 16 + ix),
                    Some(tab_icon(item)),
                    tab_label(item, t),
                    active,
                    ready,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_thread_insights_tab(id, item, cx);
                })),
            );
        }

        let header = row()
            .min_w_0()
            .w_full()
            .justify_between()
            .gap(px(8.))
            .pb(px(6.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(header_tabs)
            .child(
                row()
                    .id(("insights-close", id))
                    .role(Role::Button)
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| this.close_thread_insights(cx)))
                    .child(icon("Cancel01Icon", 12., t.c("shell-muted"))),
            );

        let body = match tab {
            InsightsTab::Outline => self.render_outline_tab(id, row_state, narrow, ready, cx),
            InsightsTab::Entries => self.render_entries_tab(id, row_state, narrow, ready, cx),
            InsightsTab::Outputs => self.render_outputs_tab(id, row_state, narrow, ready, cx),
            InsightsTab::Context => self.render_context_tab(id, row_state, ready, cx),
            InsightsTab::Requests => self.render_requests_tab(id, row_state, narrow, ready, cx),
            InsightsTab::Family => self.render_family_tab(id, row_state, narrow, ready, cx),
        };

        let content_area = if let Some(state) = row_state {
            div()
                .relative()
                .w_full()
                .max_h(px(420.))
                .overflow_hidden()
                .child(
                    div()
                        .id(("insights-scroll", id))
                        .w_full()
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .track_scroll(&state.scroll)
                        .pr(px(6.))
                        .child(body),
                )
                .child(scrollbar("insights-scrollbar", &state.scroll, t))
        } else {
            body
        };

        Some(
            col()
                .id(("thread-insights-panel", id))
                .min_w_0()
                .w_full()
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(header)
                .child(content_area),
        )
    }

    fn render_outline_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let outline = state.map(|s| &s.outline);
        let loading = outline.is_some_and(|o| o.loading);
        let titling = outline.is_some_and(|o| o.titling);

        let actions = row()
            .w_full()
            .justify_between()
            .gap(px(6.))
            .flex_wrap()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if let Some(o) = outline {
                        if t.zh {
                            format!("{} 条消息", o.entries.len())
                        } else {
                            format!("{} messages", o.entries.len())
                        }
                    } else {
                        t.tr("Message outline", "消息大纲").to_owned()
                    }),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        pill_button(
                            ("insights-outline-titles", id),
                            Some("InformationCircleIcon"),
                            if titling {
                                t.tr("Summarizing…", "正在生成标题…")
                            } else {
                                t.tr("Generate titles", "生成标题")
                            },
                            false,
                            ready && !titling,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_outline_titles(id, cx);
                        })),
                    )
                    .child(
                        pill_button(
                            ("insights-outline-refresh", id),
                            Some("RefreshIcon"),
                            t.tr("Refresh", "刷新"),
                            false,
                            ready && !loading,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_thread_outline(id, false, cx);
                        })),
                    ),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(actions);

        if let Some(err) = outline.and_then(|o| o.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-outline-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_thread_outline(id, false, cx);
                },
                cx,
            ));
        }

        if loading && outline.is_none_or(|o| o.entries.is_empty()) {
            return stack.child(skeleton_rows(t, 4));
        }

        let entries = outline.map(|o| o.entries.as_slice()).unwrap_or(&[]);
        if entries.is_empty() {
            return stack.child(empty_notice(
                "Search01Icon",
                t.tr("No messages in outline", "大纲为空"),
                t.tr(
                    "User messages in this session appear here for quick jumping.",
                    "此会话中的用户消息会显示在这里，便于快速跳转。",
                ),
                t,
            ));
        }

        for (ix, entry) in entries.iter().enumerate() {
            stack = stack.child(self.render_outline_row(id, ix, entry, narrow, cx));
        }

        if outline.is_some_and(|o| o.truncated) {
            stack = stack.child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Showing the first 1,000 outline entries.",
                        "仅展示前 1,000 条大纲记录。",
                    )),
            );
        }
        stack
    }

    fn render_outline_row(
        &self,
        id: usize,
        ix: usize,
        entry: &OutlineEntry,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let label = entry.title.as_deref().unwrap_or(&entry.text);
        let cloned = entry.clone();
        row()
            .id(("insights-outline-row", id * 4096 + ix))
            .role(Role::Button)
            .w_full()
            .min_w_0()
            .px(px(8.))
            .py(px(6.))
            .gap(px(8.))
            .rounded(px(7.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.jump_to_outline_entry(id, &cloned, window, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(t.c("text-disabled"))
                    .child(format!("#{}", entry.pos + 1)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(if entry.title.is_some() {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("shell-ink"))
                            .child(label.to_owned()),
                    )
                    .when(!narrow && entry.title.is_some(), |c| {
                        c.child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(entry.text.clone()),
                        )
                    }),
            )
            .child(icon("ArrowRight01Icon", 12., t.c("text-disabled")))
    }

    fn render_entries_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let window = state.map(|s| &s.window);
        let loading = window.is_some_and(|w| w.loading);
        let has_older = window.and_then(|w| w.older).is_some_and(|o| o > 0);

        let auto_translate = self.settings.auto_translate_thoughts;
        let controls = row()
            .w_full()
            .justify_between()
            .gap(px(6.))
            .flex_wrap()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "History window · Thoughts · Digested tools · Rewritten messages",
                        "历史窗口 · 思考翻译 · 完整条目 · 插件改写还原",
                    )),
            )
            .child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        pill_button(
                            ("insights-auto-translate", id),
                            Some("Globe02Icon"),
                            if auto_translate {
                                t.tr("Auto-translate: On", "自动翻译思考：开")
                            } else {
                                t.tr("Auto-translate: Off", "自动翻译思考：关")
                            },
                            auto_translate,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_auto_translate_thoughts(cx);
                        })),
                    )
                    .when(has_older, |r| {
                        r.child(
                            pill_button(
                                ("insights-window-older", id),
                                Some("ArrowUp01Icon"),
                                t.tr("Load older window", "加载更早窗口"),
                                false,
                                ready && !loading,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.step_window_older(id, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        pill_button(
                            ("insights-window-latest", id),
                            Some("RefreshIcon"),
                            t.tr("Latest", "最新"),
                            false,
                            ready && !loading,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_latest_window(id, cx);
                        })),
                    ),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(controls);

        if let Some(err) = window.and_then(|w| w.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-window-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_latest_window(id, cx);
                },
                cx,
            ));
        }

        if let Some(s) = state
            && (s.loading_entry || s.full_entry.is_some() || s.full_entry_error.is_some())
        {
            stack = stack.child(self.render_full_entry_inspector(id, s, cx));
        }

        if loading && window.is_none_or(|w| w.entries.is_empty()) {
            return stack.child(skeleton_rows(t, 4));
        }

        let entries = window.map(|w| w.entries.as_slice()).unwrap_or(&[]);
        if entries.is_empty() {
            return stack.child(empty_notice(
                "Message01Icon",
                t.tr("No entries loaded", "暂无已加载条目"),
                t.tr(
                    "Load the current or an earlier history window to inspect full tool output, translate thoughts, or restore rewritten prompts.",
                    "加载当前或更早的历史窗口，以查看完整工具输出、翻译思考摘要或按原消息重发。",
                ),
                t,
            ));
        }

        for (ix, entry) in entries.iter().enumerate() {
            stack = stack.child(self.render_insight_entry_card(id, ix, entry, narrow, ready, cx));
        }
        stack
    }

    fn render_insight_entry_card(
        &self,
        id: usize,
        ix: usize,
        entry: &InsightEntry,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = self.thread_insights.rows.get(&id);
        let t = self.theme;
        let current_lang = self.current_thought_language();
        let (glyph, kind_name) = entry_kind_label(entry.kind, t);
        let eid = entry.entry_id.clone();

        let thought_state = state
            .and_then(|s| s.thoughts.get(&entry.entry_id))
            .filter(|tr| tr.matches(&entry.text, &current_lang));
        let can_translate = entry.kind == EntryKind::Thought
            && entry.translatable
            && !entry.streaming
            && !entry.text.trim().is_empty();
        let showing_translation = can_translate
            && thought_state.is_some_and(|tr| {
                tr.view == ThoughtViewMode::Translation && tr.translation.is_some()
            });

        let mut header_actions = row().gap(px(5.)).flex_wrap();
        if can_translate {
            let translating = thought_state.is_some_and(|tr| tr.loading);
            let has_translation = thought_state.is_some_and(|tr| tr.translation.is_some());
            if has_translation {
                let eid_orig = eid.clone();
                let eid_tr = eid.clone();
                header_actions = header_actions
                    .child(
                        pill_button(
                            ("insights-tr-orig", id * 4096 + ix),
                            None,
                            t.tr("Original", "原文"),
                            !showing_translation,
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_thought_view(id, &eid_orig, ThoughtViewMode::Original, cx);
                        })),
                    )
                    .child(
                        pill_button(
                            ("insights-tr-view", id * 4096 + ix),
                            None,
                            t.tr("Translation", "译文"),
                            showing_translation,
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_thought_view(id, &eid_tr, ThoughtViewMode::Translation, cx);
                        })),
                    );
            } else if translating {
                header_actions = header_actions.child(pill_button(
                    ("insights-translate", id * 4096 + ix),
                    Some("Globe02Icon"),
                    t.tr("Translating…", "翻译中…"),
                    false,
                    false,
                    t,
                ));
            } else {
                let eid_tr = eid.clone();
                let text_tr = entry.text.clone();
                let failed = thought_state.is_some_and(|tr| tr.error.is_some());
                header_actions = header_actions.child(
                    pill_button(
                        ("insights-translate", id * 4096 + ix),
                        Some("Globe02Icon"),
                        if failed {
                            t.tr("Retry translation", "重试翻译")
                        } else {
                            t.tr("Translate", "翻译思考")
                        },
                        false,
                        ready,
                        t,
                    )
                    .when(ready, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.translate_thought(
                                id,
                                eid_tr.clone(),
                                text_tr.clone(),
                                None,
                                false,
                                cx,
                            );
                        }))
                    }),
                );
            }
        }

        if entry.has_digest || entry.kind == EntryKind::Tool {
            let eid_full = eid.clone();
            let label = if entry.has_digest {
                t.tr("Load full output", "加载完整输出")
            } else {
                t.tr("Inspect entry", "查看完整条目")
            };
            header_actions = header_actions.child(
                pill_button(
                    ("insights-entry-open", id * 4096 + ix),
                    Some("FlowIcon"),
                    label,
                    false,
                    ready,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_full_entry(id, eid_full.clone(), cx);
                })),
            );
        }

        let head = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(8.))
            .flex_wrap()
            .child(
                row()
                    .min_w_0()
                    .gap(px(5.))
                    .child(icon(glyph, 12.5, t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(entry.title.clone().unwrap_or_else(|| kind_name.to_owned())),
                    )
                    .when_some(entry.duration_ms, |r, ms| {
                        r.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(format_duration(ms, t.zh)),
                        )
                    })
                    .when(entry.has_digest, |r| {
                        r.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.c("tone-amber-fill"))
                                .text_size(px(10.5))
                                .text_color(t.c("tone-amber"))
                                .child(t.tr("Digested", "已摘要")),
                        )
                    }),
            )
            .child(header_actions);

        let displayed_body = if showing_translation {
            thought_state
                .and_then(|tr| tr.translation.clone())
                .unwrap_or_else(|| entry.text.clone())
        } else {
            entry.text.clone()
        };

        let mut card = card_box(t).child(head);
        if !displayed_body.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(displayed_body),
            );
        }

        if let Some(tr) = thought_state {
            if let Some(err) = tr.error.as_deref() {
                card = card.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("danger"))
                        .child(live::label(err, t)),
                );
            } else if showing_translation
                && let Some(meta) = format_thought_attribution(
                    tr.agent.as_deref(),
                    tr.model.as_deref(),
                    tr.fallback_from.as_deref(),
                    t.zh,
                )
            {
                card = card.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(meta),
                );
            }
        }

        if let Some(rewritten) = entry.rewritten.as_ref() {
            let expanded = state.is_some_and(|s| s.expanded_rewritten.contains(&entry.entry_id));
            let sending = state.is_some_and(|s| s.sending_original.contains(&entry.entry_id));
            let sent_ok = state.is_some_and(|s| s.sent_original.contains(&entry.entry_id));
            let names: Vec<&str> = rewritten.by.iter().map(|b| b.plugin.as_str()).collect();
            let plugins = names.join(", ");
            let note_text = if t.zh {
                format!("由插件 {plugins} 改写")
            } else {
                format!("Changed by {plugins}")
            };
            let eid_toggle = entry.entry_id.clone();
            let eid_send = entry.entry_id.clone();

            let mut note_bar = col()
                .w_full()
                .gap(px(6.))
                .pt(px(4.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(note_text),
                        )
                        .child(
                            row()
                                .gap(px(5.))
                                .child(
                                    pill_button(
                                        ("insights-rewrite-diff", id * 4096 + ix),
                                        None,
                                        if expanded {
                                            t.tr("Hide changes", "收起改动")
                                        } else {
                                            t.tr("Show changes", "查看改动")
                                        },
                                        expanded,
                                        true,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.toggle_rewritten_diff(id, &eid_toggle, cx);
                                        },
                                    )),
                                )
                                .child(
                                    pill_button(
                                        ("insights-send-original", id * 4096 + ix),
                                        Some("ArrowUpRight01Icon"),
                                        if sending {
                                            t.tr("Sending…", "发送中…")
                                        } else if sent_ok {
                                            t.tr("Sent original", "已按原文发送")
                                        } else {
                                            t.tr("Send original", "按原文发送")
                                        },
                                        sent_ok,
                                        ready && !sending,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.send_original_message(id, eid_send.clone(), cx);
                                        },
                                    )),
                                ),
                        ),
                );

            if expanded {
                let parts = word_diff(&rewritten.original, &rewritten.sent_text);
                let mut diff_wrap = row()
                    .w_full()
                    .flex_wrap()
                    .p(px(6.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .gap(px(2.));
                for part in parts {
                    let chip = match part.op {
                        DiffOp::Equal => div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(part.text),
                        DiffOp::Removed => div()
                            .px(px(2.))
                            .rounded(px(3.))
                            .bg(t.c("diff-del-word"))
                            .text_size(px(11.5))
                            .text_color(t.c("code-danger"))
                            .child(part.text),
                        DiffOp::Added => div()
                            .px(px(2.))
                            .rounded(px(3.))
                            .bg(t.c("diff-add-word"))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(part.text),
                    };
                    diff_wrap = diff_wrap.child(chip);
                }
                if !narrow {
                    note_bar = note_bar.child(diff_wrap);
                } else {
                    note_bar = note_bar.child(
                        col()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!(
                                        "{}: {}",
                                        t.tr("Original", "原文"),
                                        rewritten.original
                                    )),
                            )
                            .child(diff_wrap),
                    );
                }
            }
            card = card.child(note_bar);
        }

        card
    }

    fn render_full_entry_inspector(
        &self,
        id: usize,
        state: &SessionInsights,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let header = row()
            .w_full()
            .justify_between()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(
                        state
                            .full_entry
                            .as_ref()
                            .and_then(|e| e.title.clone())
                            .unwrap_or_else(|| t.tr("Full entry", "完整条目").to_owned()),
                    ),
            )
            .child(
                pill_button(
                    ("insights-entry-close", id),
                    Some("Cancel01Icon"),
                    t.tr("Close", "关闭"),
                    false,
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.close_full_entry(id, cx))),
            );

        let mut box_div = card_box(t).bg(t.c("bg-subtle")).child(header);
        if state.loading_entry {
            return box_div.child(skeleton_rows(t, 3));
        }
        if let Some(err) = state.full_entry_error.as_deref() {
            return box_div.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(live::label(err, t)),
            );
        }
        if let Some(entry) = state.full_entry.as_ref() {
            box_div = box_div.child(render_full_entry_body(entry, t));
        }
        box_div
    }

    fn render_outputs_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let out_state = state.map(|s| &s.outputs);
        let loading = out_state.is_some_and(|o| o.loading);

        let header = row()
            .w_full()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Session outputs", "会话产物与摘要")),
            )
            .child(
                pill_button(
                    ("insights-outputs-refresh", id),
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    false,
                    ready && !loading,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_session_outputs(id, cx);
                })),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(header);
        if let Some(err) = out_state.and_then(|o| o.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-outputs-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_session_outputs(id, cx);
                },
                cx,
            ));
        }
        if loading && out_state.and_then(|o| o.outputs.as_ref()).is_none() {
            return stack.child(skeleton_rows(t, 4));
        }
        if let Some(outputs) = out_state.and_then(|o| o.outputs.as_ref()) {
            stack = stack.child(render_outputs_body(outputs, narrow, t));
        } else {
            stack = stack.child(empty_notice(
                "StackStarIcon",
                t.tr("No outputs yet", "暂无会话产物"),
                t.tr(
                    "Artifacts, PR/issue links, plans, and the last reply appear here.",
                    "产物、PR/Issue 链接、计划进度和最近回复会显示在这里。",
                ),
                t,
            ));
        }
        stack
    }

    fn render_context_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let est = state.map(|s| &s.estimates);
        let loading = est.is_some_and(|e| e.loading);

        let header = row()
            .w_full()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Context definition estimates", "上下文定义占用估算")),
            )
            .child(
                pill_button(
                    ("insights-est-refresh", id),
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    false,
                    ready && !loading,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_context_estimates(id, cx);
                })),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(header);
        if let Some(err) = est.and_then(|e| e.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-est-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_context_estimates(id, cx);
                },
                cx,
            ));
        }
        if loading && est.is_none_or(|e| !e.loaded) {
            return stack.child(skeleton_rows(t, 4));
        }
        if let Some(estimates) = est.and_then(|e| e.estimates.as_ref()) {
            stack = stack.child(render_context_estimates_body(
                estimates,
                self.settings.usage_token_unit,
                t,
            ));
        } else {
            stack = stack.child(empty_notice(
                "Layers01Icon",
                t.tr("No context estimates available", "暂无上下文估算"),
                t.tr(
                    "This session has no skills or MCP definition token estimates to report.",
                    "当前会话没有可报告的技能或 MCP 定义 Token 估算。",
                ),
                t,
            ));
        }
        stack
    }

    fn render_requests_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ov = state.map(|s| &s.overview);
        let loading = ov.is_some_and(|o| o.loading);

        let header = row()
            .w_full()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Model requests overview", "模型请求总览")),
            )
            .child(
                pill_button(
                    ("insights-overview-refresh", id),
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    false,
                    ready && !loading,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_model_requests_overview(id, cx);
                })),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(header);
        if let Some(err) = ov.and_then(|o| o.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-overview-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_model_requests_overview(id, cx);
                },
                cx,
            ));
        }
        if loading && ov.is_none_or(|o| !o.loaded) {
            return stack.child(skeleton_rows(t, 4));
        }
        if let Some(overview) = ov.and_then(|o| o.overview.as_ref()) {
            stack = stack.child(render_overview_body(
                overview,
                narrow,
                self.settings.usage_token_unit,
                t,
            ));
        } else {
            stack = stack.child(empty_notice(
                "Activity01Icon",
                t.tr("No request log overview", "暂无请求总览"),
                t.tr(
                    "This agent does not expose a readable request log for overview totals.",
                    "该智能体未提供可读的请求总览记录。",
                ),
                t,
            ));
        }
        stack
    }

    fn render_family_tab(
        &self,
        id: usize,
        state: Option<&SessionInsights>,
        narrow: bool,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let usages = state.map(|s| &s.usages);
        let loading = usages.is_some_and(|u| u.loading);

        let header = row()
            .w_full()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Session family usage", "会话组用量汇总")),
            )
            .child(
                pill_button(
                    ("insights-family-refresh", id),
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    false,
                    ready && !loading,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_family_usages(id, cx);
                })),
            );

        let mut stack = col().w_full().min_w_0().gap(px(6.)).child(header);
        if let Some(err) = usages.and_then(|u| u.error.as_deref()) {
            stack = stack.child(error_row(
                ("insights-family-retry", id),
                err,
                t,
                move |this, cx| {
                    this.load_family_usages(id, cx);
                },
                cx,
            ));
        }
        if loading && usages.is_none_or(|u| !u.loaded) {
            return stack.child(skeleton_rows(t, 4));
        }

        let Some(rollup) = usages.and_then(|u| u.rollup.as_ref()) else {
            return stack.child(empty_notice(
                "PieChartIcon",
                t.tr("No family usage loaded", "暂无会话组用量"),
                t.tr(
                    "Refresh to aggregate token totals and cost across this session and its sub-sessions.",
                    "刷新以汇总当前会话及其子会话的 Token 与费用。",
                ),
                t,
            ));
        };

        stack = stack.child(render_rollup_summary(
            rollup,
            narrow,
            self.settings.usage_token_unit,
            t,
        ));

        let items = usages.map(|u| u.items.as_slice()).unwrap_or(&[]);
        for (ix, item) in items.iter().enumerate() {
            let member_idx = self.session_index_by_handle(&item.handle);
            let title = member_idx
                .and_then(|mi| self.sessions.get(mi))
                .map(|s| {
                    if s.title.trim().is_empty() {
                        t.tr("Untitled session", "未命名会话").to_owned()
                    } else {
                        s.title.clone()
                    }
                })
                .unwrap_or_else(|| item.handle.clone());
            let tok_text = format_tok(
                item.usage
                    .as_ref()
                    .and_then(|u| u.tokens.as_ref().map(|tk| tk.total)),
                t.zh,
                self.settings.usage_token_unit,
            );
            let cost_text = item
                .usage
                .as_ref()
                .and_then(|u| u.cost.as_ref())
                .map(|c| format_currency(c.amount, &c.currency))
                .unwrap_or_else(|| "—".to_owned());

            let row_el = row()
                .id(("insights-family-member", id * 512 + ix))
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(7.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .when_some(member_idx, |r, target_idx| {
                    r.role(Role::Button)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(target_idx, window, cx);
                        }))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(8.))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(tok_text)
                        .child(cost_text),
                );
            stack = stack.child(row_el);
        }
        stack
    }
}

fn render_full_entry_body(entry: &FullEntry, t: Theme) -> Div {
    let mut out = col().w_full().min_w_0().gap(px(6.));
    if let Some(desc) = entry.description.as_deref().filter(|d| !d.is_empty()) {
        out = out.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(desc.to_owned()),
        );
    }
    if let Some(raw_input) = entry.raw_input.as_deref().filter(|s| !s.is_empty()) {
        out = out.child(
            col()
                .w_full()
                .p(px(6.))
                .rounded(px(6.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Input", "输入")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-ink"))
                        .child(raw_input.to_owned()),
                ),
        );
    }
    if !entry.text.is_empty() && entry.content_items.is_empty() {
        out = out.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-ink"))
                .child(entry.text.clone()),
        );
    }
    for item in &entry.content_items {
        let mut item_box = col()
            .w_full()
            .p(px(6.))
            .rounded(px(6.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .gap(px(3.));
        if let Some(path) = item.path.as_deref() {
            item_box = item_box.child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-accent"))
                    .child(path.to_owned()),
            );
        }
        if let Some(text) = item.text.as_deref().filter(|s| !s.is_empty()) {
            item_box = item_box.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(text.to_owned()),
            );
        } else if item.kind == "diff" {
            if let Some(old_text) = item.old_text.as_deref().filter(|s| !s.is_empty()) {
                item_box = item_box.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("danger"))
                        .child(format!("- {old_text}")),
                );
            }
            if let Some(new_text) = item.new_text.as_deref().filter(|s| !s.is_empty()) {
                item_box = item_box.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("shell-ink"))
                        .child(format!("+ {new_text}")),
                );
            }
        }
        out = out.child(item_box);
    }
    if !entry.locations.is_empty() {
        let locs: Vec<String> = entry
            .locations
            .iter()
            .map(|l| match l.line {
                Some(line) => format!("{}:{line}", l.path),
                None => l.path.clone(),
            })
            .collect();
        out = out.child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(locs.join(" · ")),
        );
    }
    if entry.truncated {
        out = out.child(
            div()
                .text_size(px(10.5))
                .text_color(t.c("text-disabled"))
                .child(t.tr("Long output truncated for display.", "长输出已截断展示。")),
        );
    }
    out
}

fn render_outputs_body(outputs: &SessionOutputs, narrow: bool, t: Theme) -> Div {
    let mut card = card_box(t);
    let mut empty = true;

    if let Some(ms) = outputs.turn_ms {
        empty = false;
        card = card.child(
            row()
                .gap(px(6.))
                .child(icon("Clock01Icon", 12., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(format!(
                            "{}: {}",
                            t.tr("Last turn", "上一轮耗时"),
                            format_duration(ms, t.zh)
                        )),
                ),
        );
    }

    if !outputs.artifacts.is_empty() {
        empty = false;
        let mut arts = col().w_full().gap(px(4.)).child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-secondary"))
                .child(t.tr("Artifacts", "产物")),
        );
        for art in &outputs.artifacts {
            arts = arts.child(
                row()
                    .gap(px(5.))
                    .child(icon("StackStarIcon", 12., t.c("shell-accent")))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-ink"))
                            .child(art.title.clone()),
                    ),
            );
        }
        card = card.child(arts);
    }

    if !outputs.references.is_empty() {
        empty = false;
        let mut refs = col().w_full().gap(px(3.)).child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-secondary"))
                .child(t.tr("References", "关联链接")),
        );
        for url in &outputs.references {
            refs = refs.child(
                div()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-accent"))
                    .child(url.clone()),
            );
        }
        card = card.child(refs);
    }

    if let Some(plan) = outputs.plan.as_ref().filter(|p| !p.is_empty()) {
        empty = false;
        let done = plan.iter().filter(|p| p.status == "completed").count();
        let mut plan_col = col().w_full().gap(px(3.)).child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-secondary"))
                .child(if t.zh {
                    format!("计划进度 ({done}/{})", plan.len())
                } else {
                    format!("Plan ({done}/{})", plan.len())
                }),
        );
        for item in plan.iter().take(if narrow { 4 } else { 8 }) {
            let mark = match item.status.as_str() {
                "completed" => "✓",
                "in_progress" => "›",
                _ => "·",
            };
            plan_col = plan_col.child(
                div()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(if item.status == "completed" {
                        t.c("text-tertiary")
                    } else {
                        t.c("shell-ink")
                    })
                    .child(format!("{mark} {}", item.content)),
            );
        }
        card = card.child(plan_col);
    }

    if let Some(reply) = outputs.reply.as_deref() {
        empty = false;
        card = card.child(
            col()
                .w_full()
                .gap(px(3.))
                .pt(px(4.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Latest reply", "最新回复摘要")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(reply.to_owned()),
                ),
        );
    }

    if empty {
        return empty_notice(
            "StackStarIcon",
            t.tr("Nothing produced yet", "尚无产物记录"),
            t.tr(
                "This session has no artifacts, PR links, or replies yet.",
                "此会话目前没有产物、PR 链接或回复。",
            ),
            t,
        );
    }
    card
}

fn render_context_estimates_body(estimates: &ContextEstimates, unit: TokenUnit, t: Theme) -> Div {
    let mut stack = col().w_full().min_w_0().gap(px(6.));
    let mut any = false;

    for (title, list) in [
        (t.tr("Skills", "技能定义"), estimates.skills.as_deref()),
        (
            t.tr("MCP servers", "MCP 服务工具定义"),
            estimates.mcp_servers.as_deref(),
        ),
    ] {
        let Some(items) = list else { continue };
        any = true;
        let known_total: u64 = items.iter().filter_map(|i| i.tokens).sum();
        let mut card = card_box(t).child(
            row()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(format!("{title} ({})", items.len())),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(token_count(known_total, t.zh, unit)),
                ),
        );
        for item in items {
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(item.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(format_tok(item.tokens, t.zh, unit)),
                    ),
            );
        }
        stack = stack.child(card);
    }

    if !any {
        return empty_notice(
            "Layers01Icon",
            t.tr("No definition estimates", "暂无定义估算"),
            t.tr(
                "No skills or MCP server definitions were estimated for this session.",
                "此会话未估算到技能或 MCP 工具定义占用。",
            ),
            t,
        );
    }
    stack
}

fn metric_tile(label: &str, value: String, t: Theme) -> Div {
    col()
        .min_w(px(90.))
        .flex_1()
        .p(px(7.))
        .rounded(px(7.))
        .bg(t.c("bg-subtle"))
        .gap(px(2.))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(value),
        )
}

fn render_overview_body(
    overview: &ModelRequestsOverview,
    narrow: bool,
    unit: TokenUnit,
    t: Theme,
) -> Div {
    let mut stack = col().w_full().min_w_0().gap(px(6.));
    let metrics_row = if narrow {
        col().w_full().gap(px(5.))
    } else {
        row().w_full().gap(px(6.)).flex_wrap()
    };

    let reqs = overview
        .requests
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".to_owned());
    let cost = overview
        .cost_usd
        .map(|c| format_currency(c, "USD"))
        .unwrap_or_else(|| "—".to_owned());
    let turns = overview
        .turn_count
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".to_owned());

    let summary_card = card_box(t)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Session request totals", "请求总计")),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(overview.source.clone()),
                ),
        )
        .child(
            metrics_row
                .child(metric_tile(t.tr("Requests", "请求数"), reqs, t))
                .child(metric_tile(t.tr("Turns", "轮次"), turns, t))
                .child(metric_tile(t.tr("API cost", "API 费用"), cost, t)),
        );
    stack = stack.child(summary_card);

    if let Some(tokens) = overview.tokens.as_ref() {
        let mut tok_card = card_box(t).child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(t.tr("Tokens across all requests", "全部请求 Token 分布")),
        );
        for (label, val) in [
            (t.tr("Input", "输入"), tokens.input),
            (t.tr("Cache read", "缓存命中"), tokens.cache_read),
            (t.tr("Cache write", "缓存写入"), tokens.cache_write),
            (
                t.tr("Cache write (1h)", "1 小时缓存写入"),
                tokens.cache_write_1h,
            ),
            (t.tr("Output", "输出"), tokens.output),
            (t.tr("Reasoning", "推理"), tokens.reasoning),
        ] {
            if val.is_none() {
                continue;
            }
            tok_card = tok_card.child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .child(format_tok(val, t.zh, unit)),
                    ),
            );
        }
        stack = stack.child(tok_card);
    }

    if let Some(system) = overview.system.as_ref() {
        let heading = if system.kind == "instructions" {
            t.tr("Instructions & tools", "指令与工具")
        } else {
            t.tr("System prompt & tools", "系统提示词与工具")
        };
        let mut sys_card = card_box(t).child(
            row()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(heading),
                )
                .when_some(system.tool_count, |r, count| {
                    r.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!("{count} 个工具")
                            } else {
                                format!("{count} tools")
                            }),
                    )
                }),
        );
        for block in system.blocks.iter().take(4) {
            sys_card = sys_card.child(
                div()
                    .w_full()
                    .p(px(6.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .child(format!("{} ({} chars)", block.preview, block.chars)),
            );
        }
        for group in system.groups.iter().take(8) {
            sys_card = sys_card.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .child(format!("{} · {}", group.kind, group.name)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("{}", group.tools.len())),
                    ),
            );
        }
        stack = stack.child(sys_card);
    }

    stack
}

fn render_rollup_summary(
    rollup: &FamilyUsageRollup,
    narrow: bool,
    unit: TokenUnit,
    t: Theme,
) -> Div {
    let cost_summary = if rollup.costs.is_empty() {
        "—".to_owned()
    } else {
        rollup
            .costs
            .iter()
            .map(|c| {
                let base = format_currency(c.amount, &c.currency);
                if c.estimated {
                    format!("~{base}")
                } else {
                    base
                }
            })
            .collect::<Vec<_>>()
            .join(" + ")
    };

    let grid = if narrow {
        col().w_full().gap(px(5.))
    } else {
        row().w_full().gap(px(6.)).flex_wrap()
    };

    let mut card = card_box(t)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(if t.zh {
                            format!("共 {} 个会话", rollup.member_count)
                        } else {
                            format!("{} sessions", rollup.member_count)
                        }),
                )
                .when(rollup.tokens_partial || rollup.cost_partial, |r| {
                    r.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(t.c("tone-amber"))
                            .child(t.tr("Partial data", "部分数据缺失")),
                    )
                }),
        )
        .child(
            grid.child(metric_tile(
                t.tr("Total tokens", "总 Token"),
                format_tok(rollup.total_tokens, t.zh, unit),
                t,
            ))
            .child(metric_tile(
                t.tr("Input / Output", "输入 / 输出"),
                format!(
                    "{} / {}",
                    format_tok(rollup.input_tokens, t.zh, unit),
                    format_tok(rollup.output_tokens, t.zh, unit)
                ),
                t,
            ))
            .child(metric_tile(t.tr("Cost", "费用"), cost_summary, t)),
        );

    if rollup.cache_read_tokens.is_some() || rollup.cache_write_tokens.is_some() {
        card = card.child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(format!(
                    "{}: {} · {}: {}",
                    t.tr("Cache read", "缓存命中"),
                    format_tok(rollup.cache_read_tokens, t.zh, unit),
                    t.tr("Cache write", "缓存写入"),
                    format_tok(rollup.cache_write_tokens, t.zh, unit),
                )),
        );
    }
    card
}
