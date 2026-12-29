mod bot_routine_views;
mod context;
mod dashboard;
mod facts;
mod flow;
mod model;
mod reader;

use std::collections::HashSet;

use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Hsla, KeyDownEvent, Window, div,
    prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};

use self::context::step_state_visual;
use self::facts::{
    OverviewBotAttention, OverviewBotAttentionKind, OverviewRoutineAttention, OverviewRowSource,
    bot_name_by_id, collect_bot_attention_items, collect_panorama_live_jobs,
    collect_routine_attention_items, format_overview_source_label, resolve_session_source,
    should_hide_session_in_overview,
};
use super::{LiveReviewItem, OverviewTab, PulseSpec, ReviewKey, fact_chip, pulse_card};
use crate::{
    Page, Pane, Workbench,
    host::live::mark,
    inbox_live::{
        InboxAnswer, InboxAnswerAction, InboxItem, InboxKind, InboxPreviewKind, MessageViewMode,
        PrimaryActionKind, error_label, format_inbox_timestamp, now_millis,
    },
    keys::matches_binding,
    pages::kit::{
        action_btn, agent_display_name, chip_btn, empty_card, is_live_session, kbd_cap,
        kettu_checkbox, mix, pill_badge, status_dot, surface_card,
    },
    reminders_live::{
        LastReplyState, ReminderHow, SessionReminder, available_presets, format_relative_ago,
        format_reminder_time, format_short_clock, local_offset_at,
    },
    session::Message,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverviewTaskCard {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) workflow_name: String,
    pub(super) project_name: String,
    pub(super) branch: Option<String>,
    pub(super) step_done: usize,
    pub(super) step_total: usize,
    pub(super) needs_you: bool,
    pub(super) error: bool,
    pub(super) pinned: bool,
    pub(super) unread: bool,
    pub(super) updated_at: i64,
    pub(super) active_step: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LiveFilter {
    #[default]
    All,
    Approval,
    Decision,
    Report,
    Failure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LiveQueueKey {
    Permission(ReviewKey),
    Reminder(String),
    Task(String),
    Bot(String),
    Routine(String),
    Inbox(String),
}

enum LiveQueueEntry<'a> {
    Permission(LiveReviewItem),
    Reminder(&'a SessionReminder),
    Task(&'a OverviewTaskCard),
    Bot(&'a OverviewBotAttention),
    Routine(&'a OverviewRoutineAttention),
    Inbox(&'a InboxItem),
}

impl LiveQueueEntry<'_> {
    fn key(&self) -> LiveQueueKey {
        match self {
            Self::Permission(item) => LiveQueueKey::Permission(item.key.clone()),
            Self::Reminder(rem) => LiveQueueKey::Reminder(rem.id.clone()),
            Self::Task(task) => LiveQueueKey::Task(task.id.clone()),
            Self::Bot(att) => LiveQueueKey::Bot(att.key.clone()),
            Self::Routine(rt) => LiveQueueKey::Routine(rt.key.clone()),
            Self::Inbox(item) => LiveQueueKey::Inbox(item.id.clone()),
        }
    }

    fn matches(&self, filter: LiveFilter) -> bool {
        if filter == LiveFilter::All {
            return true;
        }
        match self {
            Self::Permission(_) => filter == LiveFilter::Approval,
            Self::Reminder(_) => filter == LiveFilter::Decision,
            Self::Task(task) => task_filter_bucket(task) == filter,
            Self::Bot(att) => att.filter_bucket() == filter,
            Self::Routine(_) => filter == LiveFilter::Approval,
            Self::Inbox(item) => item_filter_bucket(item) == filter,
        }
    }
}

fn task_filter_bucket(task: &OverviewTaskCard) -> LiveFilter {
    if task.error {
        LiveFilter::Failure
    } else {
        LiveFilter::Decision
    }
}

fn dedup_attention_tasks(
    running_tasks: &[OverviewTaskCard],
    open_inbox: &[InboxItem],
) -> Vec<OverviewTaskCard> {
    let covered: HashSet<&str> = open_inbox
        .iter()
        .filter_map(|item| item.task_id.as_deref())
        .collect();
    running_tasks
        .iter()
        .filter(|task| (task.needs_you || task.error) && !covered.contains(task.id.as_str()))
        .cloned()
        .collect()
}

fn resolve_live_default_tab(
    pending_count: usize,
    loading_initial: bool,
    has_initial_error: bool,
) -> OverviewTab {
    if pending_count > 0 || loading_initial || has_initial_error {
        OverviewTab::Review
    } else {
        OverviewTab::Panorama
    }
}

fn item_filter_bucket(item: &InboxItem) -> LiveFilter {
    if item.kind == InboxKind::Failed {
        return LiveFilter::Failure;
    }
    match item.view_mode() {
        MessageViewMode::Approval => LiveFilter::Approval,
        MessageViewMode::Report => LiveFilter::Report,
        MessageViewMode::Question | MessageViewMode::Pick | MessageViewMode::Decision => {
            LiveFilter::Decision
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopbarMode {
    CenteredRow,
    CompactRow,
    Stacked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TopbarLayout {
    mode: TopbarMode,
    bulk_in_topbar: bool,
}

impl TopbarLayout {
    fn height(self) -> f32 {
        match self.mode {
            TopbarMode::CenteredRow | TopbarMode::CompactRow => 44.0,
            TopbarMode::Stacked => 78.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DeskViewport {
    width: f32,
    body_height: f32,
    show_queue_bulk: bool,
}

fn resolve_topbar_layout(
    width: f32,
    zh: bool,
    review_tab: bool,
    bulk_count: usize,
) -> TopbarLayout {
    let tabs_w: f32 = if zh { 228.0 } else { 316.0 };
    let title_w: f32 = if zh { 38.0 } else { 74.0 };
    let base_right_w: f32 = if zh { 98.0 } else { 116.0 };
    let bulk_w: f32 = bulk_count as f32 * if zh { 94.0 } else { 126.0 };
    let chrome: f32 = 68.0;

    let centered_need = |right_w: f32| -> f32 { 2.0 * title_w.max(right_w) + tabs_w + chrome };
    let compact_need = |right_w: f32| -> f32 { title_w + tabs_w + right_w + chrome };

    if review_tab && bulk_count > 0 {
        let full_right_w = base_right_w + bulk_w;
        if width >= centered_need(full_right_w) {
            return TopbarLayout {
                mode: TopbarMode::CenteredRow,
                bulk_in_topbar: true,
            };
        }
        if width >= compact_need(full_right_w) {
            return TopbarLayout {
                mode: TopbarMode::CompactRow,
                bulk_in_topbar: true,
            };
        }
    }

    if width >= centered_need(base_right_w) {
        TopbarLayout {
            mode: TopbarMode::CenteredRow,
            bulk_in_topbar: false,
        }
    } else if width >= compact_need(base_right_w) {
        TopbarLayout {
            mode: TopbarMode::CompactRow,
            bulk_in_topbar: false,
        }
    } else {
        TopbarLayout {
            mode: TopbarMode::Stacked,
            bulk_in_topbar: false,
        }
    }
}

fn compact_queue_max_h(body_height: f32) -> f32 {
    (body_height * 0.42).clamp(168.0, 252.0)
}

#[derive(Default)]
pub(super) struct LiveOverviewUi {
    dashboard: dashboard::Dashboard,
    filter: LiveFilter,
    selected: Option<LiveQueueKey>,
    visible: Vec<LiveQueueKey>,
    scroll: gpui::ScrollHandle,
    reply_inputs: Vec<(String, Entity<InputState>)>,
    panorama_show_all_recent: bool,
}

impl LiveOverviewUi {
    fn reply_input(&self, item_id: &str) -> Option<&Entity<InputState>> {
        self.reply_inputs
            .iter()
            .find(|(id, _)| id == item_id)
            .map(|(_, input)| input)
    }

    fn selected_index(&self) -> usize {
        self.selected
            .as_ref()
            .and_then(|sel| self.visible.iter().position(|k| k == sel))
            .unwrap_or(0)
    }
}

fn inbox_agent_mark(item: &InboxItem) -> &'static str {
    if let Some(agent_id) = item.agent_id.as_deref() {
        return mark(agent_id);
    }
    if let Some(harness) = item.harness.as_deref() {
        return mark(harness);
    }
    "Layers01Icon"
}

fn reply_placeholder(t: Theme, mode: MessageViewMode) -> &'static str {
    if mode == MessageViewMode::Question {
        t.tr("Write your reply…", "输入回复内容…")
    } else {
        t.tr("Optional follow-up note…", "可选补充说明…")
    }
}

fn inbox_agent_label(item: &InboxItem, t: Theme) -> &str {
    if let Some(name) = item.agent_name.as_deref().filter(|s| !s.trim().is_empty()) {
        return name;
    }
    if let Some(agent_id) = item.agent_id.as_deref() {
        return agent_display_name(mark(agent_id));
    }
    t.tr("Agent", "智能体")
}

fn inbox_kind_badge(kind: InboxKind, t: Theme) -> (&'static str, Hsla, Hsla) {
    match kind {
        InboxKind::HandOff => (t.tr("Hand-off", "交接"), t.c("info-tint"), t.c("info")),
        InboxKind::DefaultChosen => (
            t.tr("Default chosen", "按默认继续"),
            t.c("info-tint"),
            t.c("info"),
        ),
        InboxKind::Report => (t.tr("Report", "汇报"), t.c("success-tint"), t.c("success")),
        InboxKind::Failed => (t.tr("Failed", "失败"), t.c("danger-tint"), t.c("danger")),
    }
}

fn preview_kind_hint(kind: InboxPreviewKind, t: Theme) -> &'static str {
    match kind {
        InboxPreviewKind::Artifact => t.tr("Artifact preview in session", "可在会话中查看产物预览"),
        InboxPreviewKind::Image => t.tr("Image preview in session", "可在会话中查看图片预览"),
        InboxPreviewKind::Html => t.tr("HTML preview in session", "可在会话中查看 HTML 预览"),
    }
}

fn primary_button_label(mode: MessageViewMode, kind: PrimaryActionKind, t: Theme) -> &'static str {
    match kind {
        PrimaryActionKind::Archive => t.tr("Archive", "归档"),
        PrimaryActionKind::Approve => t.tr("Approve", "批准"),
        PrimaryActionKind::KeepDefault => t.tr("Keep default", "保留默认"),
        PrimaryActionKind::Send => match mode {
            MessageViewMode::Pick | MessageViewMode::Decision => t.tr("Send choice", "发送选择"),
            MessageViewMode::Question | MessageViewMode::Approval | MessageViewMode::Report => {
                t.tr("Send reply", "发送回复")
            }
        },
    }
}

fn live_filter_chip(
    id: &'static str,
    label: &'static str,
    target: LiveFilter,
    current: LiveFilter,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    chip_btn(id, label, current == target, t).on_click(cx.listener(move |this, _, _, cx| {
        this.pages.overview.live.filter = target;
        this.pages.overview.live.selected = None;
        this.pages.overview.live.scroll.scroll_to_item(0);
        cx.notify();
    }))
}

impl Workbench {
    fn collect_live_permissions(&self) -> Vec<LiveReviewItem> {
        let t = self.theme;
        let mut items = Vec::new();
        for (s_idx, s) in self.sessions.iter().enumerate() {
            if !is_live_session(s) || !s.waiting || !s.live.current() {
                continue;
            }
            if s.live.session_key().is_some_and(|sid| {
                should_hide_session_in_overview(
                    sid,
                    true,
                    &self.live_bots.bots,
                    &self.live_bots.requests,
                )
            }) {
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
        }
        items
    }

    fn inbox_project_label(&self, item: &InboxItem) -> String {
        let t = self.theme;
        if let Some(path) = item
            .project_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            && let Some(live) = &self.live
        {
            let name = live.project_name(path);
            if !name.is_empty() && name != path {
                return name.to_owned();
            }
        }
        if let Some(name) = item
            .project_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return name.to_owned();
        }
        t.tr("No project", "无项目").to_owned()
    }

    fn ensure_live_inbox_input(
        &mut self,
        item_id: &str,
        mode: MessageViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pages.overview.live.reply_input(item_id).is_some() {
            return;
        }
        let ph = reply_placeholder(self.theme, mode);
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let key = LiveQueueKey::Inbox(item_id.to_owned());
        cx.subscribe_in(
            &entity,
            window,
            move |this, state, event: &InputEvent, window, cx| {
                if this.page != Page::Overview
                    || this.live_tasks.visible
                    || this.pages.overview.live.selected.as_ref() != Some(&key)
                {
                    return;
                }
                match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter {
                        secondary: false, ..
                    } if !state.read(cx).is_composing()
                        && !state.read(cx).value().trim().is_empty() =>
                    {
                        if let LiveQueueKey::Inbox(id) = &key {
                            this.submit_live_inbox_primary(id, window, cx);
                        }
                    }
                    _ => {}
                }
            },
        )
        .detach();
        self.pages
            .overview
            .live
            .reply_inputs
            .push((item_id.to_owned(), entity));
    }

    fn submit_live_inbox_primary(
        &mut self,
        item_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.live_inbox.item(item_id).cloned() else {
            return;
        };
        if self.live_inbox.busy_item(item_id)
            || self
                .pages
                .overview
                .live
                .reply_input(item_id)
                .is_some_and(|input| input.read(cx).is_composing())
        {
            return;
        }
        if item.status == crate::inbox_live::InboxStatus::Done {
            let text = self
                .pages
                .overview
                .live
                .reply_input(&item.id)
                .map(|input| input.read(cx).value().to_string())
                .unwrap_or_default();
            let unarchive = self.inbox_restore_on_send(&item);
            self.send_completed_inbox_note(item.id, text, unarchive, cx);
            return;
        }
        if !item.details.items.is_empty() {
            self.submit_inbox_decisions(&item, cx);
            return;
        }
        let drafted_opt = self.live_inbox.drafted_option(item_id).map(str::to_owned);
        let drafted_text = self
            .pages
            .overview
            .live
            .reply_input(item_id)
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let resolved = item.resolve_primary(drafted_opt.as_deref(), &drafted_text);
        let Some(answer) = resolved.answer else {
            let t = self.theme;
            let nudge = if item.view_mode() == MessageViewMode::Question {
                t.tr("Write a reply before sending.", "发送前请先输入回复内容。")
            } else {
                t.tr(
                    "Choose an option before sending.",
                    "发送前请先选择一个方案。",
                )
            };
            self.notice(nudge, cx);
            if let Some(input) = self.pages.overview.live.reply_input(item_id).cloned() {
                let handle = input.read(cx).focus_handle(cx);
                handle.focus(window, cx);
            }
            return;
        };
        if matches!(answer, InboxAnswer::Action(InboxAnswerAction::Archive)) {
            self.archive_live_inbox(item.id, cx);
        } else {
            self.answer_live_inbox(item.id, answer, cx);
        }
    }

    fn collect_live_running_tasks(&self) -> Vec<OverviewTaskCard> {
        let t = self.theme;
        self.live_tasks
            .active_task_ids()
            .into_iter()
            .map(|id| {
                let workflow_name = self
                    .live_tasks
                    .task_workflow_name(id)
                    .unwrap_or("")
                    .to_owned();
                let title = self
                    .live_tasks
                    .task_title(id)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .or_else(|| (!workflow_name.is_empty()).then(|| workflow_name.clone()))
                    .unwrap_or_else(|| id.to_owned());
                let project_name = self
                    .live_tasks
                    .task_project_name(id)
                    .unwrap_or_else(|| t.tr("No project", "无项目"))
                    .to_owned();
                let (step_done, step_total) = self.live_tasks.task_progress(id).unwrap_or((0, 0));
                OverviewTaskCard {
                    id: id.to_owned(),
                    title,
                    workflow_name,
                    project_name,
                    branch: self.live_tasks.task_branch(id).map(str::to_owned),
                    step_done,
                    step_total,
                    needs_you: self.live_tasks.task_is_needs_you(id),
                    error: self.live_tasks.task_is_error(id),
                    pinned: self.live_tasks.task_is_pinned(id),
                    unread: self.live_tasks.task_is_unread(id),
                    updated_at: self.live_tasks.task_updated_at(id).unwrap_or(0),
                    active_step: self.live_tasks.task_active_step_name(id).map(str::to_owned),
                }
            })
            .collect()
    }

    fn refresh_live_overview_sources(&mut self, cx: &mut Context<Self>) {
        self.refresh_live_inbox(cx);
        if self.services_ready() {
            self.refresh_live_reminders(cx);
            self.refresh_live_tasks(cx);
            self.refresh_live_bots(cx);
            self.request_live_routines_list(cx);
        }
    }

    fn retry_failed_live_overview_sources(&mut self, cx: &mut Context<Self>) {
        let retry_inbox = self.live_inbox.error().is_some() || !self.live_inbox.loaded();
        let retry_reminders =
            self.live_reminders.error().is_some() || !self.live_reminders.loaded();
        let retry_tasks =
            self.live_tasks.list_error_code().is_some() || !self.live_tasks.is_loaded();
        let retry_bots =
            self.live_bots.error.is_some() || !self.live_bots.is_loaded_for(self.active);
        let retry_routines = self.live_routines.load_error.is_some() || !self.live_routines.loaded;
        if retry_inbox {
            self.refresh_live_inbox(cx);
        }
        if retry_reminders && self.services_ready() {
            self.refresh_live_reminders(cx);
        }
        if retry_tasks && self.services_ready() {
            self.refresh_live_tasks(cx);
        }
        if retry_bots && self.services_ready() {
            self.refresh_live_bots(cx);
        }
        if retry_routines && self.services_ready() {
            self.request_live_routines_list(cx);
        }
    }

    pub(super) fn render_live_overview_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_live_inbox_loaded(cx);
        self.ensure_live_reminders_loaded(cx);
        self.ensure_live_tasks_loaded(cx);
        self.ensure_live_bots_list(cx);
        self.ensure_live_routines_loaded(cx);

        if !self.live_inbox.cleared_draft_ids.is_empty() {
            let cleared = std::mem::take(&mut self.live_inbox.cleared_draft_ids);
            self.pages
                .overview
                .live
                .reply_inputs
                .retain(|(id, _)| !cleared.iter().any(|c| c == id));
            self.pages.overview.live.dashboard.clear_drafts(&cleared);
        }

        if self.live_inbox.focus_item_id.is_some() {
            self.pages.overview.live.dashboard.review_tools = false;
        }
        if !self.pages.overview.live.dashboard.review_tools {
            return self.render_dashboard(width, height, window, cx);
        }
        self.sync_overview_viewer(None, cx);

        let t = self.theme;
        let now_ms = now_millis();
        let permissions = self.collect_live_permissions();
        let open_inbox: Vec<InboxItem> = self
            .live_inbox
            .open_items(now_ms)
            .into_iter()
            .cloned()
            .collect();
        let done_inbox: Vec<InboxItem> =
            self.live_inbox.done_items().into_iter().cloned().collect();
        let due_reminders: Vec<SessionReminder> = self
            .live_reminders
            .due_reminders()
            .into_iter()
            .cloned()
            .collect();
        let pending_reminders: Vec<SessionReminder> = self
            .live_reminders
            .pending_reminders()
            .into_iter()
            .cloned()
            .collect();
        let done_reminders: Vec<SessionReminder> = self
            .live_reminders
            .done_reminders()
            .into_iter()
            .cloned()
            .collect();
        let resolved_perms = self.collect_resolved_records();
        let running_tasks = self.collect_live_running_tasks();
        let attention_tasks = dedup_attention_tasks(&running_tasks, &open_inbox);

        let covered_sessions: HashSet<&str> = permissions
            .iter()
            .filter_map(|p| self.sessions.get(p.session_idx)?.live.session_key())
            .chain(open_inbox.iter().map(|i| i.session_id.as_str()))
            .collect();
        let bot_attention = collect_bot_attention_items(
            &self.live_bots.bots,
            &self.live_bots.requests,
            &covered_sessions,
            t,
        );
        let routine_attention = collect_routine_attention_items(
            &self.live_routines.routines,
            &self.live_bots.bots,
            &covered_sessions,
            t,
        );

        let pending_count = permissions.len()
            + due_reminders.len()
            + attention_tasks.len()
            + bot_attention.len()
            + routine_attention.len()
            + open_inbox.len();
        let resolved_count = done_inbox.len() + done_reminders.len() + resolved_perms.len();
        let loading_initial = (!self.live_inbox.loaded() && self.live_inbox.loading())
            || (!self.live_tasks.is_loaded() && self.live_tasks.is_list_loading());
        let has_initial_error = (!self.live_inbox.loaded() && self.live_inbox.error().is_some())
            || (!self.live_tasks.is_loaded() && self.live_tasks.list_error_code().is_some());

        let active_tab = self.pages.overview.tab.unwrap_or_else(|| {
            resolve_live_default_tab(pending_count, loading_initial, has_initial_error)
        });

        let entries: Vec<LiveQueueEntry<'_>> = permissions
            .iter()
            .cloned()
            .map(LiveQueueEntry::Permission)
            .chain(due_reminders.iter().map(LiveQueueEntry::Reminder))
            .chain(attention_tasks.iter().map(LiveQueueEntry::Task))
            .chain(bot_attention.iter().map(LiveQueueEntry::Bot))
            .chain(routine_attention.iter().map(LiveQueueEntry::Routine))
            .chain(open_inbox.iter().map(LiveQueueEntry::Inbox))
            .collect();

        let filter = self.pages.overview.live.filter;
        let visible_keys: Vec<LiveQueueKey> = if active_tab == OverviewTab::Review {
            entries
                .iter()
                .filter(|entry| entry.matches(filter))
                .map(LiveQueueEntry::key)
                .collect()
        } else {
            Vec::new()
        };

        let visible_perm_keys: Vec<ReviewKey> = visible_keys
            .iter()
            .filter_map(|k| match k {
                LiveQueueKey::Permission(rk) => Some(rk.clone()),
                LiveQueueKey::Reminder(_)
                | LiveQueueKey::Task(_)
                | LiveQueueKey::Bot(_)
                | LiveQueueKey::Routine(_)
                | LiveQueueKey::Inbox(_) => None,
            })
            .collect();

        self.pages.overview.visible = visible_perm_keys;
        self.pages
            .overview
            .batch_selected
            .retain(|k| k.batch_eligible(true) && self.pages.overview.visible.contains(k));
        self.pages.overview.live.visible = visible_keys;

        let current_selected = self
            .pages
            .overview
            .live
            .selected
            .clone()
            .filter(|key| self.pages.overview.live.visible.contains(key))
            .or_else(|| self.pages.overview.live.visible.first().cloned());
        self.pages.overview.live.selected = current_selected.clone();

        // Prune reply inputs for items no longer open.
        self.pages
            .overview
            .live
            .reply_inputs
            .retain(|(id, _)| open_inbox.iter().any(|item| &item.id == id));

        if active_tab == OverviewTab::Review && self.pages.overview.batch_selected.is_empty() {
            if let Some(LiveQueueKey::Inbox(item_id)) = &current_selected
                && let Some(item) = open_inbox.iter().find(|i| &i.id == item_id)
            {
                self.ensure_live_inbox_input(&item.id, item.view_mode(), window, cx);
                self.ensure_decision_inputs(item, window, cx);
            } else if let Some(LiveQueueKey::Reminder(rem_id)) = &current_selected
                && let Some(rem) = due_reminders.iter().find(|r| &r.id == rem_id)
            {
                self.ensure_reminder_last_reply(&rem.session_id, cx);
            }
        }

        let ready = self.services_ready();
        let busy = self.live_inbox.bulk_busy();
        let bulk_count = if ready && !busy {
            usize::from(self.live_inbox.unread_open_count() > 0)
                + usize::from(self.live_inbox.archivable_reports_count() > 0)
        } else {
            0
        };
        let topbar_layout = resolve_topbar_layout(
            width / t.ui_scale().max(1.),
            t.zh,
            active_tab == OverviewTab::Review,
            bulk_count,
        );
        let body_height = (height - topbar_layout.height()).max(0.0);

        let topbar = self.render_live_overview_topbar(
            active_tab,
            pending_count,
            resolved_count,
            topbar_layout,
            cx,
        );

        let viewport = DeskViewport {
            width,
            body_height,
            show_queue_bulk: !topbar_layout.bulk_in_topbar,
        };

        if active_tab == OverviewTab::Panorama {
            self.sync_overview_plugin_cards(cx);
        }

        let body = match active_tab {
            OverviewTab::Review => self.render_live_review_desk(
                &permissions,
                &due_reminders,
                &attention_tasks,
                &bot_attention,
                &routine_attention,
                &open_inbox,
                now_ms,
                viewport,
                cx,
            ),
            OverviewTab::Panorama => self.render_live_panorama(
                pending_count,
                &running_tasks,
                &pending_reminders,
                &routine_attention,
                &open_inbox,
                &done_inbox,
                width,
                cx,
            ),
            OverviewTab::Done => {
                self.render_live_resolved(&done_inbox, &done_reminders, &resolved_perms, width, cx)
            }
        };

        col()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_hidden()
            .child(self.overview_return_bar(cx))
            .child(topbar)
            .child(body)
            .children(self.render_reminder_modal(window, cx))
            .children(self.render_reminder_undo_toast(window, cx))
            .into_any_element()
    }

    fn render_live_overview_topbar(
        &self,
        active_tab: OverviewTab,
        pending_count: usize,
        resolved_count: usize,
        layout: TopbarLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ready = self.services_ready();
        let unread_count = self.live_inbox.unread_open_count();
        let reports_count = self.live_inbox.archivable_reports_count();
        let busy = self.live_inbox.bulk_busy();

        let tabs = self.render_overview_tabs(
            active_tab,
            pending_count,
            resolved_count,
            layout.mode == TopbarMode::Stacked,
            cx,
        );

        let title = div()
            .truncate()
            .text_size(px(14. * t.ui_scale()))
            .line_height(px(20. * t.ui_scale()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("fill-ink"))
            .child(t.tr("Overview", "总览"));

        let mut right = match layout.mode {
            TopbarMode::CenteredRow => row().flex_1().min_w_0().justify_end().gap(px(6.0)),
            TopbarMode::CompactRow | TopbarMode::Stacked => {
                row().flex_none().justify_end().gap(px(6.0))
            }
        };
        right = right.child(
            action_btn(
                "ov-live-open-tasks",
                Some("Layers01Icon"),
                t.tr("Tasks", "任务"),
                false,
                t,
            )
            .flex_none()
            .h(px(26.0))
            .text_size(px(11.5))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_live_tasks(None, window, cx);
            })),
        );
        if active_tab == OverviewTab::Review && layout.bulk_in_topbar && ready && !busy {
            if unread_count > 0 {
                right = right.child(
                    action_btn(
                        "ov-live-mark-all-read",
                        Some("TickDouble02Icon"),
                        t.tr("Mark all read", "全部已读"),
                        false,
                        t,
                    )
                    .flex_none()
                    .h(px(26.0))
                    .text_size(px(11.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mark_all_live_inbox_read(cx);
                    })),
                );
            }
            if reports_count > 0 {
                right = right.child(
                    action_btn(
                        "ov-live-archive-reports",
                        Some("Archive01Icon"),
                        t.tr("Archive reports", "归档汇报"),
                        false,
                        t,
                    )
                    .flex_none()
                    .h(px(26.0))
                    .text_size(px(11.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.archive_live_inbox_reports(cx);
                    })),
                );
            }
        }

        let refreshing = self.live_inbox.loading()
            || self.live_reminders.loading()
            || self.live_tasks.is_list_loading()
            || self.live_bots.is_loading()
            || self.live_routines.is_list_loading();
        right = right.child(
            row()
                .id("ov-refresh-btn")
                .role(gpui::Role::Button)
                .aria_label(t.tr("Refresh", "刷新"))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("bg-selected")))
                .flex_none()
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_live_overview_sources(cx);
                }))
                .child(super::refresh_mark(refreshing, t)),
        );

        match layout.mode {
            TopbarMode::CenteredRow => row()
                .flex_none()
                .justify_between()
                .w_full()
                .h(px(44.0))
                .px(px(16.0))
                .gap(px(8.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(row().flex_1().min_w_0().child(title))
                .child(tabs)
                .child(right),
            TopbarMode::CompactRow => row()
                .flex_none()
                .justify_between()
                .w_full()
                .h(px(44.0))
                .px(px(16.0))
                .gap(px(8.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(row().flex_none().child(title))
                .child(tabs)
                .child(right),
            TopbarMode::Stacked => col()
                .flex_none()
                .w_full()
                .px(px(12.0))
                .py(px(7.0))
                .gap(px(6.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.0))
                        .child(row().flex_1().min_w_0().child(title))
                        .child(right),
                )
                .child(row().w_full().justify_center().child(tabs)),
        }
    }

    fn render_live_status_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        if !self.services_ready() {
            return Some(
                row()
                    .flex_none()
                    .flex_wrap()
                    .justify_between()
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("warning-tint"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("Alert02Icon", 14.0, t.c("warning")))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("warning"))
                                    .child(t.tr(
                                        "Local host is disconnected. Inbox and task actions are unavailable until reconnected.",
                                        "本机主机已断开，恢复连接后可继续操作收件箱与任务。",
                                    )),
                            ),
                    ),
            );
        }
        let inbox_err = self.live_inbox.error().map(|code| error_label(code, t));
        let tasks_err = self.live_tasks.list_error_label(t);
        let msg = match (inbox_err, tasks_err) {
            (Some(a), Some(b)) => {
                if t.zh {
                    format!("收件箱：{a} · 任务：{b}")
                } else {
                    format!("Inbox: {a} · Tasks: {b}")
                }
            }
            (Some(a), None) => a.to_owned(),
            (None, Some(b)) => {
                if t.zh {
                    format!("任务列表加载失败：{b}")
                } else {
                    format!("Could not load tasks: {b}")
                }
            }
            (None, None) => return None,
        };
        let can_dismiss_inbox = inbox_err.is_some() && tasks_err.is_none();
        Some(
            row()
                .flex_none()
                .flex_wrap()
                .justify_between()
                .w_full()
                .px(px(14.0))
                .py(px(8.0))
                .gap(px(8.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("danger-tint"))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(8.0))
                        .child(icon("Alert02Icon", 14.0, t.c("danger")))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("danger"))
                                .child(msg),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "ov-live-err-retry",
                                Some("RefreshIcon"),
                                t.tr("Retry", "重试"),
                                false,
                                t,
                            )
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.retry_failed_live_overview_sources(cx);
                            })),
                        )
                        .when(can_dismiss_inbox, |el| {
                            el.child(
                                row()
                                    .id("ov-live-err-dismiss")
                                    .justify_center()
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.live_inbox.clear_error();
                                        cx.notify();
                                    }))
                                    .child(icon("Cancel01Icon", 13.0, t.c("danger"))),
                            )
                        }),
                ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_review_desk(
        &self,
        permissions: &[LiveReviewItem],
        due_reminders: &[SessionReminder],
        attention_tasks: &[OverviewTaskCard],
        bot_attention: &[OverviewBotAttention],
        routine_attention: &[OverviewRoutineAttention],
        open_inbox: &[InboxItem],
        now_ms: i64,
        viewport: DeskViewport,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let banner = self.render_live_status_banner(cx);
        let total = permissions.len()
            + due_reminders.len()
            + attention_tasks.len()
            + bot_attention.len()
            + routine_attention.len()
            + open_inbox.len();
        let loading_initial = (!self.live_inbox.loaded() && self.live_inbox.loading())
            || (!self.live_tasks.is_loaded() && self.live_tasks.is_list_loading());
        let inbox_init_err = (!self.live_inbox.loaded())
            .then(|| self.live_inbox.error().map(|code| error_label(code, t)))
            .flatten();
        let tasks_init_err = (!self.live_tasks.is_loaded())
            .then(|| self.live_tasks.list_error_label(t))
            .flatten();

        if total == 0 {
            let empty_body = if loading_initial {
                col()
                    .max_w(px(540.0))
                    .mx_auto()
                    .gap(px(14.0))
                    .items_center()
                    .child(empty_card(
                        "Clock01Icon",
                        t.tr("Loading review queue…", "正在加载待评审队列…"),
                        t.tr(
                            "Syncing pending approvals, workflow tasks, and agent inbox items from the local host.",
                            "正在从本机主机同步待审批请求、工作流任务与智能体收件箱。",
                        ),
                        t,
                    ))
            } else if inbox_init_err.is_some() || tasks_init_err.is_some() {
                let (empty_desc, err_detail) = match (inbox_init_err, tasks_init_err) {
                    (Some(a), Some(b)) => (
                        t.tr(
                            "Could not load agent inbox or workflow tasks from the local host.",
                            "未能从本机主机加载收件箱与工作流任务。",
                        ),
                        if t.zh {
                            format!("收件箱：{a} · 任务：{b}")
                        } else {
                            format!("Inbox: {a} · Tasks: {b}")
                        },
                    ),
                    (Some(a), None) => (
                        t.tr(
                            "Could not load agent inbox items from the local host.",
                            "未能从本机主机加载智能体收件箱。",
                        ),
                        a.to_owned(),
                    ),
                    (None, Some(b)) => (
                        t.tr(
                            "Could not load workflow tasks from the local host.",
                            "未能从本机主机加载工作流任务列表。",
                        ),
                        b.to_owned(),
                    ),
                    (None, None) => (
                        t.tr(
                            "Could not load review items from the local host.",
                            "未能从本机主机加载待评审数据。",
                        ),
                        String::new(),
                    ),
                };
                col()
                    .max_w(px(540.0))
                    .mx_auto()
                    .gap(px(14.0))
                    .items_center()
                    .child(empty_card(
                        "Alert02Icon",
                        t.tr("Couldn’t load review queue", "待评审数据加载失败"),
                        empty_desc,
                        t,
                    ))
                    .when(!err_detail.is_empty(), |el| {
                        el.child(
                            div()
                                .max_w(px(460.0))
                                .whitespace_normal()
                                .text_center()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("danger"))
                                .child(err_detail),
                        )
                    })
                    .child(
                        action_btn(
                            "ov-live-empty-retry",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.retry_failed_live_overview_sources(cx);
                        })),
                    )
            } else {
                col()
                    .max_w(px(540.0))
                    .mx_auto()
                    .gap(px(14.0))
                    .items_center()
                    .child(empty_card(
                        "CheckmarkCircle02Icon",
                        t.tr("All clear, staying quiet", "已全部清空，保持安静"),
                        t.tr(
                            "Pending tool approvals, workflow task gates, hand-offs, and agent reports across active sessions appear here.",
                            "活跃会话中的待审批请求、待处理任务节点、交接事项与智能体汇报会汇总在这里。",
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
                    )
            };

            return col()
                .flex_1()
                .w_full()
                .min_h_0()
                .when_some(banner, |el, b| el.child(b))
                .child(
                    div()
                        .id("ov-review-empty")
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .px(px(28.0))
                        .py(px(44.0))
                        .child(empty_body),
                )
                .into_any_element();
        }

        let entries: Vec<LiveQueueEntry<'_>> = permissions
            .iter()
            .cloned()
            .map(LiveQueueEntry::Permission)
            .chain(due_reminders.iter().map(LiveQueueEntry::Reminder))
            .chain(attention_tasks.iter().map(LiveQueueEntry::Task))
            .chain(bot_attention.iter().map(LiveQueueEntry::Bot))
            .chain(routine_attention.iter().map(LiveQueueEntry::Routine))
            .chain(open_inbox.iter().map(LiveQueueEntry::Inbox))
            .collect();

        let filter = self.pages.overview.live.filter;
        let filtered: Vec<&LiveQueueEntry<'_>> =
            entries.iter().filter(|e| e.matches(filter)).collect();

        let sel_idx = self.pages.overview.live.selected_index();
        let compact = viewport.width < 820.0;
        let drawer_open = self.pages.overview.drawer_open;
        let side_drawer = drawer_open && viewport.width >= 960.0;
        let inline_drawer = drawer_open && !side_drawer;

        let queue_col = self.render_live_queue(&filtered, sel_idx, now_ms, viewport, cx);

        let batch_perm_refs: Vec<&LiveReviewItem> = permissions.iter().collect();
        let selected_entry = filtered.get(sel_idx).copied();

        let stage_col = if !self.pages.overview.batch_selected.is_empty() {
            self.render_batch(&batch_perm_refs, cx)
        } else if let Some(entry) = selected_entry {
            match entry {
                LiveQueueEntry::Permission(perm) => {
                    self.render_review_stage(perm, drawer_open, inline_drawer, compact, cx)
                }
                LiveQueueEntry::Reminder(rem) => {
                    self.render_live_reminder_stage(rem, now_ms, compact, cx)
                }
                LiveQueueEntry::Task(task) => {
                    self.render_live_task_stage(task, drawer_open, inline_drawer, compact, cx)
                }
                LiveQueueEntry::Bot(att) => self.render_live_bot_attention_stage(att, compact, cx),
                LiveQueueEntry::Routine(rt) => {
                    self.render_live_routine_attention_stage(rt, compact, cx)
                }
                LiveQueueEntry::Inbox(item) => self.render_live_inbox_stage(
                    item,
                    now_ms,
                    drawer_open,
                    inline_drawer,
                    compact,
                    cx,
                ),
            }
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

        let desk_content = if compact {
            col()
                .flex_1()
                .w_full()
                .min_h_0()
                .overflow_hidden()
                .child(queue_col)
                .child(stage_col)
                .into_any_element()
        } else {
            let mut desk = row()
                .flex_1()
                .w_full()
                .min_h_0()
                .items_stretch()
                .overflow_hidden()
                .child(queue_col)
                .child(stage_col);

            if side_drawer && self.pages.overview.batch_selected.is_empty() {
                match selected_entry {
                    Some(LiveQueueEntry::Permission(perm)) => {
                        desk = desk.child(self.render_overview_drawer(perm, false, cx));
                    }
                    Some(LiveQueueEntry::Task(task)) => {
                        desk = desk.child(self.render_live_task_context_drawer(task, false, cx));
                    }
                    Some(LiveQueueEntry::Inbox(item)) => {
                        desk = desk.child(self.render_live_inbox_context_drawer(item, false, cx));
                    }
                    Some(
                        LiveQueueEntry::Reminder(_)
                        | LiveQueueEntry::Bot(_)
                        | LiveQueueEntry::Routine(_),
                    )
                    | None => {}
                }
            }
            desk.into_any_element()
        };

        col()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .when_some(banner, |el, b| el.child(b))
            .child(desk_content)
            .into_any_element()
    }

    fn render_live_queue(
        &self,
        filtered: &[&LiveQueueEntry<'_>],
        sel_idx: usize,
        now_ms: i64,
        viewport: DeskViewport,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let compact = viewport.width < 820.0;
        let filter = self.pages.overview.live.filter;
        let batch_count = self
            .pages
            .overview
            .batch_selected
            .iter()
            .filter(|k| matches!(k, ReviewKey::Permission { .. }))
            .count();

        let filter_row = row()
            .flex_wrap()
            .px(px(if compact { 12.0 } else { 14.0 }))
            .py(px(if compact { 7.0 } else { 10.0 }))
            .gap(px(6.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(live_filter_chip(
                "ov-flt-all",
                t.tr("All", "全部"),
                LiveFilter::All,
                filter,
                t,
                cx,
            ))
            .child(live_filter_chip(
                "ov-flt-approval",
                t.tr("Approvals", "审批"),
                LiveFilter::Approval,
                filter,
                t,
                cx,
            ))
            .child(live_filter_chip(
                "ov-flt-decision",
                t.tr("Decisions", "拍板"),
                LiveFilter::Decision,
                filter,
                t,
                cx,
            ))
            .child(live_filter_chip(
                "ov-flt-report",
                t.tr("Reports", "汇报"),
                LiveFilter::Report,
                filter,
                t,
                cx,
            ))
            .child(live_filter_chip(
                "ov-flt-failure",
                t.tr("Failures", "失败"),
                LiveFilter::Failure,
                filter,
                t,
                cx,
            ));

        let mut list = col()
            .id("ov-live-queue-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.pages.overview.live.scroll)
            .p(px(10.0))
            .gap(px(6.0));

        for (i, entry) in filtered.iter().enumerate() {
            let selected = i == sel_idx;
            match entry {
                LiveQueueEntry::Permission(item) => {
                    let key = item.key.clone();
                    let select_key = LiveQueueKey::Permission(key.clone());
                    let batchable = key.batch_eligible(true);
                    let checked = self.pages.overview.batch_selected.contains(&key);
                    let perm_meta = self
                        .sessions
                        .get(item.session_idx)
                        .and_then(|s| s.live.session_key())
                        .and_then(|sid| {
                            resolve_session_source(
                                sid,
                                &self.live_bots.bots,
                                &self.live_bots.requests,
                                &self.live_routines.routines,
                            )
                        })
                        .map(|src| format_overview_source_label(&src, &item.session_title, t))
                        .map(|src_lbl| format!("{src_lbl} · {}", item.project))
                        .unwrap_or_else(|| item.project.clone());
                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected = Some(select_key.clone());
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
                                                let chk_key = key.clone();
                                                el.child(
                                                    div()
                                                        .id(("ov-batch-chk", i))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                if let Some(pos) = this
                                                                    .pages
                                                                    .overview
                                                                    .batch_selected
                                                                    .iter()
                                                                    .position(|k| *k == chk_key)
                                                                {
                                                                    this.pages
                                                                        .overview
                                                                        .batch_selected
                                                                        .remove(pos);
                                                                } else {
                                                                    this.pages
                                                                        .overview
                                                                        .batch_selected
                                                                        .push(chk_key.clone());
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(kettu_checkbox(checked, t)),
                                                )
                                            })
                                            .child(icon(
                                                item.agent,
                                                14.0,
                                                agent_mark_color(item.agent, t),
                                            ))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(perm_meta),
                                            ),
                                    )
                                    .child(pill_badge(
                                        t.tr("Approval", "审批"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    )),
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
                LiveQueueEntry::Task(task) => {
                    let task_id = task.id.clone();
                    let (badge_lbl, badge_bg, badge_fg) = if task.error {
                        (t.tr("Error", "异常"), t.c("danger-tint"), t.c("danger"))
                    } else {
                        (
                            t.tr("Needs you", "等你处理"),
                            t.c("warning-tint"),
                            t.c("warning"),
                        )
                    };
                    let subtitle = match task.active_step.as_deref() {
                        Some(step) if !task.workflow_name.is_empty() => {
                            format!("{} · {step}", task.workflow_name)
                        }
                        Some(step) => step.to_owned(),
                        None if !task.workflow_name.is_empty() => task.workflow_name.clone(),
                        None => format_inbox_timestamp(task.updated_at, t.zh),
                    };
                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Task(task_id.clone()));
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        row()
                                            .min_w_0()
                                            .gap(px(6.0))
                                            .when(task.unread, |el| {
                                                el.child(status_dot(t.c("attention-dot"), 6.0))
                                            })
                                            .child(icon("FlowIcon", 14.0, badge_fg))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(task.project_name.clone()),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .flex_none()
                                            .gap(px(4.0))
                                            .when(task.step_total > 0, |el| {
                                                el.child(pill_badge(
                                                    format!(
                                                        "{}/{}",
                                                        task.step_done, task.step_total
                                                    ),
                                                    t.c("bg-subtle"),
                                                    t.c("text-tertiary"),
                                                ))
                                            })
                                            .child(pill_badge(badge_lbl, badge_bg, badge_fg)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(if task.unread {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(task.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(subtitle),
                            ),
                    );
                }
                LiveQueueEntry::Bot(att) => {
                    let bot_key = att.key.clone();
                    let agent_ic = mark(&att.agent_id);
                    let (badge_lbl, badge_bg, badge_fg, sub) = match &att.kind {
                        OverviewBotAttentionKind::WorkApproval {
                            status,
                            project_name,
                            workspace,
                            ..
                        } => {
                            let is_timeout = status == "approval_timeout";
                            let place = if *workspace {
                                t.tr("Bot workspace", "Bot 工作区").to_owned()
                            } else if !project_name.trim().is_empty() {
                                project_name.clone()
                            } else {
                                t.tr("No project", "无项目").to_owned()
                            };
                            if is_timeout {
                                (
                                    t.tr("Timed out", "超时"),
                                    t.c("danger-tint"),
                                    t.c("danger"),
                                    place,
                                )
                            } else {
                                (
                                    t.tr("Approval", "审批"),
                                    t.c("warning-tint"),
                                    t.c("warning"),
                                    place,
                                )
                            }
                        }
                        OverviewBotAttentionKind::AuthReview { first_label, .. } => (
                            t.tr("Auth", "授权"),
                            t.c("warning-tint"),
                            t.c("warning"),
                            first_label.clone(),
                        ),
                    };
                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Bot(bot_key.clone()));
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        row()
                                            .min_w_0()
                                            .gap(px(6.0))
                                            .child(icon(
                                                agent_ic,
                                                14.0,
                                                agent_mark_color(agent_ic, t),
                                            ))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(format!("Bot · {}", att.bot_name)),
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
                                    .child(att.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(sub),
                            ),
                    );
                }
                LiveQueueEntry::Reminder(rem) => {
                    let rem_id = rem.id.clone();
                    let session_title = self
                        .sessions
                        .iter()
                        .find(|s| s.live.session_key() == Some(rem.session_id.as_str()))
                        .map(|s| s.title.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned());
                    let due_ts = rem.due_at.unwrap_or(rem.at);
                    let ago = format_relative_ago(due_ts, now_ms, t.zh);
                    let came_due = if t.zh {
                        format!("{ago}到点")
                    } else {
                        format!("due {ago}")
                    };
                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Reminder(rem_id.clone()));
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        row()
                                            .min_w_0()
                                            .gap(px(6.0))
                                            .child(icon("Clock01Icon", 14.0, t.c("attention-dot")))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(came_due),
                                            ),
                                    )
                                    .child(pill_badge(
                                        t.tr("Remind me later", "稍后提醒"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(session_title),
                            )
                            .when_some(rem.note.as_ref(), |el, note| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .truncate()
                                        .child(note.clone()),
                                )
                            }),
                    );
                }
                LiveQueueEntry::Routine(rt) => {
                    let rt_key = rt.key.clone();
                    let src_lbl = format_overview_source_label(
                        &OverviewRowSource::Routine {
                            routine_id: rt.routine_id.clone(),
                            routine_name: rt.routine_name.clone(),
                            bot_id: rt.bot_id.clone(),
                            bot_name: rt.bot_name.clone(),
                        },
                        &rt.routine_name,
                        t,
                    );
                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Routine(rt_key.clone()));
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        row()
                                            .min_w_0()
                                            .gap(px(6.0))
                                            .child(icon("Clock01Icon", 14.0, t.c("warning")))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(src_lbl),
                                            ),
                                    )
                                    .child(pill_badge(
                                        t.tr("Waiting", "待审批"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(rt.routine_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(rt.project_name.clone()),
                            ),
                    );
                }
                LiveQueueEntry::Inbox(item) => {
                    let item_id = item.id.clone();
                    let unread = item.unread;
                    let deferred = item.is_deferred(now_ms);
                    let agent_ic = inbox_agent_mark(item);
                    let project = self.inbox_project_label(item);
                    let project_or_bot = item
                        .bot_id
                        .as_deref()
                        .and_then(|bid| bot_name_by_id(&self.live_bots.bots, bid))
                        .map(|name| format!("Bot · {name} · {project}"))
                        .unwrap_or(project);
                    let (badge_lbl, badge_bg, badge_fg) = inbox_kind_badge(item.kind, t);
                    let subtitle = if item.task_title.trim().is_empty() {
                        format_inbox_timestamp(item.created_at, t.zh)
                    } else {
                        item.task_title.clone()
                    };

                    list = list.child(
                        col()
                            .id(("ov-live-q-item", i))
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
                                this.pages.overview.batch_selected.clear();
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Inbox(item_id.clone()));
                                if unread {
                                    this.mark_live_inbox_read(item_id.clone(), false, cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        row()
                                            .min_w_0()
                                            .gap(px(6.0))
                                            .when(unread, |el| {
                                                el.child(status_dot(t.c("attention-dot"), 6.0))
                                            })
                                            .child(icon(
                                                agent_ic,
                                                14.0,
                                                agent_mark_color(agent_ic, t),
                                            ))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(project_or_bot),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .flex_none()
                                            .gap(px(4.0))
                                            .when(deferred, |el| {
                                                el.child(pill_badge(
                                                    t.tr("Later", "稍后"),
                                                    t.c("bg-subtle"),
                                                    t.c("text-tertiary"),
                                                ))
                                            })
                                            .child(pill_badge(badge_lbl, badge_bg, badge_fg)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(if unread {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(subtitle),
                            ),
                    );
                }
            }
        }

        let unread_count = self.live_inbox.unread_open_count();
        let reports_count = self.live_inbox.archivable_reports_count();
        let ready = self.services_ready();
        let busy = self.live_inbox.bulk_busy();

        let mut rail =
            col()
                .flex_none()
                .when(!compact, |el| {
                    el.w(px(308.0))
                        .h_full()
                        .border_r_1()
                        .border_color(t.c("border-subtle"))
                })
                .when(compact, |el| {
                    el.w_full()
                        .max_h(px(compact_queue_max_h(viewport.body_height)))
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                })
                .bg(mix(t.c("bg-app"), t.c("bg-subtle"), 0.45))
                .child(filter_row)
                .when(
                    viewport.show_queue_bulk
                        && ready
                        && !busy
                        && (unread_count > 0 || reports_count > 0),
                    |el| {
                        el.child(
                            row()
                                .flex_wrap()
                                .px(px(if compact { 12.0 } else { 14.0 }))
                                .py(px(5.0))
                                .gap(px(6.0))
                                .border_b_1()
                                .border_color(t.c("border-subtle"))
                                .when(unread_count > 0, |r| {
                                    r.child(
                                        action_btn(
                                            "ov-live-narrow-mark-all-read",
                                            Some("TickDouble02Icon"),
                                            t.tr("Mark all read", "全部已读"),
                                            false,
                                            t,
                                        )
                                        .flex_none()
                                        .h(px(24.0))
                                        .text_size(px(11.5))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.mark_all_live_inbox_read(cx);
                                            }),
                                        ),
                                    )
                                })
                                .when(reports_count > 0, |r| {
                                    r.child(
                                        action_btn(
                                            "ov-live-narrow-archive-reports",
                                            Some("Archive01Icon"),
                                            t.tr("Archive reports", "归档汇报"),
                                            false,
                                            t,
                                        )
                                        .flex_none()
                                        .h(px(24.0))
                                        .text_size(px(11.5))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.archive_live_inbox_reports(cx);
                                            }),
                                        ),
                                    )
                                }),
                        )
                    },
                )
                .child(col().relative().min_h_0().flex_1().child(list).child(
                    crate::ui::scrollbar("overview-live-bar", &self.pages.overview.live.scroll, t),
                ));

        if batch_count > 0 {
            let keys = self.pages.overview.batch_selected.clone();
            rail = rail.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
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
                        .flex_none()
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

    fn render_live_task_stage(
        &self,
        task: &OverviewTaskCard,
        drawer_open: bool,
        inline_drawer: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ready = self.services_ready();
        let (badge_lbl, badge_bg, badge_fg) = if task.error {
            (
                t.tr("Task error", "任务异常"),
                t.c("danger-tint"),
                t.c("danger"),
            )
        } else {
            (
                t.tr("Task needs you", "任务等你处理"),
                t.c("warning-tint"),
                t.c("warning"),
            )
        };
        let time_lbl = format_inbox_timestamp(task.updated_at, t.zh);
        let mut meta_parts = Vec::with_capacity(4);
        if !task.workflow_name.is_empty() {
            meta_parts.push(task.workflow_name.clone());
        }
        meta_parts.push(task.project_name.clone());
        if let Some(branch) = task.branch.as_deref() {
            meta_parts.push(branch.to_owned());
        }
        meta_parts.push(time_lbl);

        let open_id_top = task.id.clone();
        let open_id_primary = task.id.clone();
        let header_actions = row()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                action_btn(
                    "ov-task-drawer-toggle",
                    Some("SidebarRightIcon"),
                    t.tr("Steps", "步骤"),
                    drawer_open,
                    t,
                )
                .flex_none()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.drawer_open = !this.pages.overview.drawer_open;
                    cx.notify();
                })),
            )
            .child(
                action_btn(
                    "ov-task-open-top",
                    Some("ArrowUpRight01Icon"),
                    t.tr("Open task", "打开任务"),
                    false,
                    t,
                )
                .flex_none()
                .when(!ready, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_tasks(Some(open_id_top.clone()), window, cx);
                })),
            );

        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(8.0))
                    .child(icon("FlowIcon", 16.0, badge_fg))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(meta_parts.join(" · ")),
                    ),
            )
            .child(header_actions);

        let title_row = row()
            .flex_wrap()
            .gap(px(8.0))
            .child(pill_badge(badge_lbl, badge_bg, badge_fg))
            .when(task.pinned, |el| {
                el.child(pill_badge(
                    t.tr("Pinned", "已置顶"),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ))
            })
            .when(task.step_total > 0, |el| {
                let prog = if t.zh {
                    format!("进度 {}/{} 步", task.step_done, task.step_total)
                } else {
                    format!("Progress {}/{} steps", task.step_done, task.step_total)
                };
                el.child(pill_badge(prog, t.c("bg-subtle"), t.c("text-secondary")))
            });

        let summary_text = if task.error {
            match task.active_step.as_deref() {
                Some(step) if t.zh => format!("步骤“{step}”执行出错，请进入任务详情查看报错并处理。"),
                Some(step) => format!(
                    "Step “{step}” hit an error. Open the task detail to inspect and recover."
                ),
                None => t
                    .tr(
                        "This workflow task encountered an error. Open the task detail to inspect and retry.",
                        "该工作流任务遇到异常，请打开任务详情查看原因并处理。",
                    )
                    .to_owned(),
            }
        } else {
            match task.active_step.as_deref() {
                Some(step) if t.zh => format!("步骤“{step}”正等待你的评审或人工输入。"),
                Some(step) => format!("Step “{step}” is waiting for your review or input."),
                None => t
                    .tr(
                        "This workflow task is waiting for your decision or input.",
                        "该工作流任务正等待你的评审或人工输入。",
                    )
                    .to_owned(),
            }
        };

        let mut content = col()
            .max_w(px(680.0))
            .w_full()
            .mx_auto()
            .gap(px(14.0))
            .child(header)
            .child(title_row)
            .child(
                div()
                    .whitespace_normal()
                    .font_family("Manrope")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(task.title.clone()),
            )
            .child(
                surface_card(t).p(px(15.0)).child(
                    div()
                        .whitespace_normal()
                        .text_size(px(t.ui))
                        .line_height(px(21.0))
                        .text_color(t.c("text-secondary"))
                        .child(summary_text),
                ),
            );

        let steps = self.live_tasks.task_steps_summary(&task.id);
        if !steps.is_empty() {
            let mut steps_card = surface_card(t).p(px(12.0)).gap(px(6.0));
            for (name, state, rounds) in steps {
                let (lbl, bg, fg) = step_state_visual(state, t);
                steps_card = steps_card.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .py(px(3.0))
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(6.0))
                                .child(status_dot(fg, 6.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .child(name.to_owned()),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(6.0))
                                .when(rounds > 1, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("×{rounds}")),
                                    )
                                })
                                .child(pill_badge(lbl, bg, fg)),
                        ),
                );
            }
            content = content.child(steps_card);
        }

        content = content.child(
            row()
                .flex_wrap()
                .justify_end()
                .gap(px(8.0))
                .pt(px(4.0))
                .when(!compact, |el| el.child(kbd_cap("Enter", t)))
                .child(
                    action_btn(
                        "ov-task-open-primary",
                        Some("Layers01Icon"),
                        t.tr("Open task detail", "打开任务详情"),
                        true,
                        t,
                    )
                    .flex_none()
                    .when(!ready, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_tasks(Some(open_id_primary.clone()), window, cx);
                    })),
                ),
        );

        if inline_drawer {
            content = content.child(self.render_live_task_context_drawer(task, true, cx));
        }

        div()
            .id("ov-live-task-stage-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(if compact { 16.0 } else { 28.0 }))
            .py(px(if compact { 14.0 } else { 24.0 }))
            .child(content)
            .into_any_element()
    }

    fn render_live_reminder_stage(
        &self,
        rem: &SessionReminder,
        now_ms: i64,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let offset = local_offset_at;
        let ready = self.services_ready();
        let busy = self.live_reminders.busy();
        let sess = self
            .sessions
            .iter()
            .find(|s| s.live.session_key() == Some(rem.session_id.as_str()));
        let session_title = sess
            .map(|s| s.title.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned());
        let agent_mark = sess.map_or("CodexMark", |s| s.agent);
        let project_name = sess
            .map(|s| {
                if let Some(live) = &self.live {
                    live.project_name(&s.project).to_owned()
                } else {
                    s.project.clone()
                }
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.tr("No project", "无项目").to_owned());
        let state_label = match sess {
            Some(s) if s.waiting => t.tr("Waiting for your answer", "等你回答"),
            Some(s) if s.running => t.tr("Working", "正在工作"),
            Some(s) if s.live.error.is_some() => t.tr("Something went wrong", "出错了"),
            _ => t.tr(
                "Idle. The reminder did not start any work",
                "空闲，提醒没有让它开始工作",
            ),
        };

        let due_ts = rem.due_at.unwrap_or(rem.at);
        let ago = format_relative_ago(due_ts, now_ms, t.zh);
        let came_due = if t.zh {
            format!("{ago}到点")
        } else {
            format!("due {ago}")
        };
        let when_lbl = format_reminder_time(rem.at, now_ms, offset, t.zh);
        let set_lbl = format_relative_ago(rem.set_at, now_ms, t.zh);
        let time_set_lbl = if t.zh {
            format!("{when_lbl}，{set_lbl} 设的")
        } else {
            format!("{when_lbl}, set {set_lbl}")
        };

        let last_reply = self.live_reminders.last_reply_state(&rem.session_id);
        let presets = available_presets(now_ms, offset);
        let open_sid = rem.session_id.clone();
        let open_rid = rem.id.clone();
        let done_sid = rem.session_id.clone();
        let done_rid = rem.id.clone();
        let custom_sid = rem.session_id.clone();
        let custom_rid = rem.id.clone();

        let card = surface_card(t)
            .p(px(if compact { 16.0 } else { 22.0 }))
            .gap(px(16.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Remind me later", "稍后提醒"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(came_due),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(time_set_lbl),
                    ),
            )
            .child(
                row()
                    .gap(px(10.0))
                    .child(icon(agent_mark, 18.0, agent_mark_color(agent_mark, t)))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("fill-ink"))
                                    .whitespace_normal()
                                    .child(session_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!("{project_name} · {state_label}")),
                            ),
                    ),
            )
            .when_some(rem.note.as_ref(), |el, note| {
                el.child(
                    col()
                        .p(px(12.0))
                        .gap(px(4.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Your note", "你的备注")),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(13.0))
                                .line_height(px(19.0))
                                .text_color(t.c("text-primary"))
                                .child(note.clone()),
                        ),
                )
            })
            .child(
                col()
                    .p(px(12.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("It last said", "它最后说")),
                    )
                    .child(match last_reply {
                        Some(LastReplyState::Loaded(Some(text))) => div()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("text-secondary"))
                            .child(text.clone()),
                        Some(LastReplyState::Loaded(None)) => div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(
                                t.tr("No assistant reply recorded yet.", "暂无智能体回复记录。"),
                            ),
                        Some(LastReplyState::Failed) => div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Could not load last reply.", "未能加载最后一条回复。")),
                        Some(LastReplyState::Loading) | None => div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Loading last reply…", "正在加载最后一条回复…")),
                    }),
            )
            .child(
                col()
                    .gap(px(10.0))
                    .pt(px(6.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                action_btn(
                                    "ov-rem-open",
                                    Some("ArrowUpRight01Icon"),
                                    t.tr("Open", "打开"),
                                    true,
                                    t,
                                )
                                .when(!ready || busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_reminder_session(
                                            &open_sid,
                                            Some(&open_rid),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "ov-rem-done",
                                    Some("Tick02Icon"),
                                    t.tr("Done", "完成"),
                                    false,
                                    t,
                                )
                                .when(!ready || busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.complete_session_reminder(
                                            done_sid.clone(),
                                            done_rid.clone(),
                                            ReminderHow::Done,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "ov-rem-snooze-custom",
                                    Some("Clock01Icon"),
                                    t.tr("Snooze…", "再推迟…"),
                                    false,
                                    t,
                                )
                                .when(!ready || busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_reminder_modal(
                                            custom_sid.clone(),
                                            Some(custom_rid.clone()),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .child(row().flex_wrap().gap(px(6.0)).children(
                        presets.into_iter().enumerate().map(|(idx, target)| {
                            let snooze_sid = rem.session_id.clone();
                            let snooze_rid = rem.id.clone();
                            let preset = target.preset;
                            let clock = format_short_clock(target.at, offset);
                            let lbl = format!(
                                "{} · {} ({clock})",
                                t.tr("Snooze", "再推迟"),
                                preset.label(t)
                            );
                            action_btn(("ov-rem-snooze-preset", idx), None, lbl, false, t)
                                .h(px(26.0))
                                .text_size(px(11.5))
                                .when(!ready || busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_session_reminder_preset(
                                        snooze_sid.clone(),
                                        preset,
                                        Some(snooze_rid.clone()),
                                        cx,
                                    );
                                }))
                        }),
                    )),
            );

        div()
            .id("ov-live-reminder-stage")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .p(px(if compact { 14.0 } else { 24.0 }))
            .child(col().w_full().max_w(px(760.0)).mx_auto().child(card))
            .into_any_element()
    }

    fn render_live_inbox_stage(
        &self,
        item: &InboxItem,
        now_ms: i64,
        drawer_open: bool,
        inline_drawer: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ready = self.services_ready();
        let busy = self.live_inbox.bulk_busy();
        let item_busy = self.live_inbox.busy_item(&item.id);
        let mark_busy = self.live_inbox.mark_read_busy(&item.id);
        let mode = item.view_mode();
        let resolved = item.status == crate::inbox_live::InboxStatus::Done;
        let multi = !item.details.items.is_empty();
        let agent_ic = inbox_agent_mark(item);
        let agent_lbl = inbox_agent_label(item, t);
        let project = self.inbox_project_label(item);
        let time_lbl = format_inbox_timestamp(item.created_at, t.zh);
        let (badge_lbl, badge_bg, badge_fg) = inbox_kind_badge(item.kind, t);

        let drafted_opt = self.live_inbox.drafted_option(&item.id);
        let active_opt = item.effective_option_id(drafted_opt).map(str::to_owned);
        let reply_input = self.pages.overview.live.reply_input(&item.id);
        let reply_text = reply_input
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let primary = item.resolve_primary(active_opt.as_deref(), &reply_text);

        let meta_line = if item.task_title.trim().is_empty() {
            format!("{agent_lbl} · {project} · {time_lbl}")
        } else {
            format!("{agent_lbl} · {project} · {} · {time_lbl}", item.task_title)
        };

        let read_id = item.id.clone();
        let next_unread = !item.unread;
        let item_open_top = item.clone();
        let item_bot_badge = item.bot_id.as_deref().map(|bid| {
            bot_name_by_id(&self.live_bots.bots, bid)
                .map(|name| format!("Bot · {name}"))
                .unwrap_or_else(|| t.tr("Bot", "机器人").to_owned())
        });
        let linked_split_idx = self
            .sessions
            .iter()
            .position(|s| !s.archived && s.live.session_key() == Some(item.session_id.as_str()))
            .filter(|&idx| idx != self.active && !self.split.contains(idx));

        let mut header_actions = row().flex_wrap().gap(px(8.0));
        if let Some(task_id) = item.task_id.clone() {
            let task_session = item.session_id.clone();
            header_actions = header_actions.child(
                action_btn(
                    "ov-inbox-open-task",
                    Some("Layers01Icon"),
                    t.tr("Task", "任务"),
                    false,
                    t,
                )
                .flex_none()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_inbox_task(&task_id, &task_session, window, cx);
                })),
            );
        }
        header_actions = header_actions
            .child(
                action_btn(
                    "ov-inbox-drawer-toggle",
                    Some("SidebarRightIcon"),
                    t.tr("Context", "上下文"),
                    drawer_open,
                    t,
                )
                .flex_none()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.overview.drawer_open = !this.pages.overview.drawer_open;
                    cx.notify();
                })),
            )
            .child(
                action_btn(
                    "ov-inbox-toggle-read",
                    Some("Mail01Icon"),
                    if item.unread {
                        t.tr("Mark read", "标为已读")
                    } else {
                        t.tr("Mark unread", "标为未读")
                    },
                    false,
                    t,
                )
                .flex_none()
                .when(!ready || mark_busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.services_ready() && !this.live_inbox.mark_read_busy(&read_id) {
                        this.mark_overview_message(read_id.clone(), next_unread, cx);
                    }
                })),
            )
            .when_some(linked_split_idx, |r, s_idx| {
                r.child(
                    action_btn(
                        "ov-inbox-open-split",
                        Some("Layout2ColumnIcon"),
                        t.tr("Split", "分屏"),
                        false,
                        t,
                    )
                    .flex_none()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session_in_split(s_idx, false, window, cx);
                    })),
                )
            })
            .child(
                action_btn(
                    "ov-inbox-open-session",
                    Some("ArrowUpRight01Icon"),
                    if item.bot_id.is_some() {
                        t.tr("Open Bot", "打开 Bot")
                    } else {
                        t.tr("Open session", "打开会话")
                    },
                    false,
                    t,
                )
                .flex_none()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_overview_inbox_item(&item_open_top, window, cx);
                })),
            );

        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(8.0))
                    .child(icon(agent_ic, 16.0, agent_mark_color(agent_ic, t)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(meta_line),
                    ),
            )
            .child(header_actions);

        let title_row = row()
            .flex_wrap()
            .gap(px(8.0))
            .child(pill_badge(badge_lbl, badge_bg, badge_fg))
            .when_some(item_bot_badge, |el, bot_lbl| {
                el.child(pill_badge(bot_lbl, t.c("bg-subtle"), t.c("text-secondary")))
            })
            .when(item.is_deferred(now_ms), |el| {
                el.child(pill_badge(
                    t.tr("Snoozed", "已稍后"),
                    t.c("warning-tint"),
                    t.c("warning"),
                ))
            });

        let mut content = col()
            .max_w(px(680.0))
            .w_full()
            .mx_auto()
            .gap(px(14.0))
            .child(header)
            .child(title_row)
            .child(
                div()
                    .whitespace_normal()
                    .font_family("Manrope")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(item.title.clone()),
            );

        if item.details.finished.is_some()
            || item.details.auto_archive_summary
            || item.details.not_done.is_some()
            || item.details.times.is_some_and(|n| n > 1)
            || item.is_deferred(now_ms)
        {
            content = content.child(self.message_details(item, now_ms, cx));
        }
        let context = if multi {
            item.details.intro.as_deref()
        } else {
            item.context.as_deref()
        };
        if let Some(context) = context {
            content = content.child(
                surface_card(t).p(px(15.0)).child(
                    div()
                        .whitespace_normal()
                        .text_size(px(t.ui))
                        .line_height(px(21.0))
                        .text_color(t.c("text-secondary"))
                        .child(context.to_owned()),
                ),
            );
        }

        if item.kind == InboxKind::DefaultChosen {
            content = content.child(
                row()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("info-tint"))
                    .child(icon("Clock01Icon", 14.0, t.c("info")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("info"))
                            .child(t.tr(
                                "The agent continued with the recommended default. Confirming keeps it silently; choosing another option or adding a note sends a follow-up.",
                                "智能体已按推荐默认继续执行。确认默认会静默归档；改选其他方案或添加说明会通知会话调整。",
                            )),
                    ),
            );
        }

        if let Some(link) = &item.link {
            let url = link.url.clone();
            let sub = link.subtitle.clone().unwrap_or_else(|| link.url.clone());
            content = content.child(
                row()
                    .id("ov-inbox-link-card")
                    .justify_between()
                    .px(px(14.0))
                    .py(px(11.0))
                    .gap(px(10.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_link(&url, window, cx);
                    }))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(10.0))
                            .child(icon("Link01Icon", 15.0, t.c("info")))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(link.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(sub),
                                    ),
                            ),
                    )
                    .child(icon("ArrowUpRight01Icon", 14.0, t.c("text-tertiary"))),
            );
        }

        if self.live_inbox.has_pending_change(&item.id) {
            return Self::reader_scroll(
                content.child(
                    surface_card(t)
                        .p(px(14.))
                        .text_color(t.c("text-secondary"))
                        .text_size(px(13.))
                        .child(t.tr(
                            "Pending for 6 seconds. Undo to keep editing.",
                            "操作会在 6 秒后提交，可撤销后继续编辑。",
                        )),
                ),
                compact,
            );
        }
        if multi {
            content = content.child(self.decision_list(item, cx));
        }
        if !resolved
            && !multi
            && !item.options.is_empty()
            && matches!(mode, MessageViewMode::Pick | MessageViewMode::Decision)
        {
            let mut opts_col = col().gap(px(8.0));
            for (idx, opt) in item.options.iter().enumerate() {
                let checked = active_opt.as_deref() == Some(opt.id.as_str());
                let pick_item_id = item.id.clone();
                let pick_opt_id = opt.id.clone();

                let mut opt_card = col()
                    .id(("ov-inbox-opt", idx))
                    .p(px(12.0))
                    .gap(px(6.0))
                    .rounded(px(10.0))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if checked {
                        t.c("focus")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if checked {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-surface")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_inbox
                            .set_draft_option(pick_item_id.clone(), pick_opt_id.clone());
                        cx.notify();
                    }))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(8.0))
                                    .child(
                                        row()
                                            .flex_none()
                                            .justify_center()
                                            .w(px(20.0))
                                            .h(px(20.0))
                                            .rounded(px(999.0))
                                            .bg(if checked {
                                                t.c("primary-from")
                                            } else {
                                                t.c("bg-subtle")
                                            })
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if checked {
                                                t.c("primary-foreground")
                                            } else {
                                                t.c("text-secondary")
                                            })
                                            .child((idx + 1).to_string()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .whitespace_normal()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(opt.title.clone()),
                                    ),
                            )
                            .when(opt.recommended, |el| {
                                el.child(pill_badge(
                                    t.tr("Recommended", "推荐"),
                                    t.c("success-tint"),
                                    t.c("success"),
                                ))
                            }),
                    );

                if let Some(summary) = &opt.summary {
                    opt_card = opt_card.child(
                        div()
                            .pl(px(28.0))
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(summary.clone()),
                    );
                }

                if !opt.pros.is_empty() || !opt.cons.is_empty() {
                    let mut notes = col().pl(px(28.0)).gap(px(3.0));
                    for pro in opt.pros.iter().take(3) {
                        notes = notes.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(11.5))
                                .text_color(t.c("success"))
                                .child(format!("+ {pro}")),
                        );
                    }
                    for con in opt.cons.iter().take(3) {
                        notes = notes.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(11.5))
                                .text_color(t.c("danger"))
                                .child(format!("- {con}")),
                        );
                    }
                    opt_card = opt_card.child(notes);
                }

                if let Some(preview_kind) = opt.preview_kind {
                    let preview_item = item.clone();
                    let preview_sess = item.session_id.clone();
                    let matched_art_id = (preview_kind == InboxPreviewKind::Artifact)
                        .then(|| {
                            item.artifacts
                                .get(idx)
                                .or_else(|| item.artifacts.first())
                                .map(|a| a.id.clone())
                        })
                        .flatten();
                    opt_card = opt_card.child(
                        row().pl(px(28.0)).child(
                            action_btn(
                                ("ov-inbox-opt-preview", idx),
                                Some("ArrowUpRight01Icon"),
                                preview_kind_hint(preview_kind, t),
                                false,
                                t,
                            )
                            .h(px(24.0))
                            .text_size(px(11.0))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(art_id) = matched_art_id.clone() {
                                        this.open_overview_live_artifact(
                                            art_id,
                                            preview_sess.clone(),
                                            window,
                                            cx,
                                        );
                                    } else {
                                        this.open_overview_inbox_item(&preview_item, window, cx);
                                    }
                                },
                            )),
                        ),
                    );
                }

                opts_col = opts_col.child(opt_card);
            }
            content = content.child(opts_col);
        }

        if !item.facts.is_empty() {
            let mut facts_card = surface_card(t).p(px(12.0)).gap(px(8.0));
            for (idx, fact) in item.facts.iter().enumerate() {
                let mut val = div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-primary"))
                    .child(fact.value.clone());
                if fact.mono {
                    val = val.font_family("JetBrains Mono");
                }
                facts_card = facts_card.child(
                    row()
                        .gap(px(10.0))
                        .items_start()
                        .child(
                            div()
                                .flex_none()
                                .w(px(if compact { 88.0 } else { 120.0 }))
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(fact.label.clone()),
                        )
                        .child(val)
                        .when_some(fact.url.clone(), |r, url| {
                            r.child(
                                action_btn(
                                    ("ov-inbox-fact", idx),
                                    Some("ArrowUpRight01Icon"),
                                    t.tr("Open", "打开"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| this.request_link(&url, window, cx),
                                )),
                            )
                        }),
                );
            }
            content = content.child(facts_card);
        }

        let artifacts = item
            .artifacts
            .iter()
            .chain(item.done.iter().flat_map(|d| &d.artifacts));
        if !item.artifacts.is_empty() || item.done.as_ref().is_some_and(|d| !d.artifacts.is_empty())
        {
            let mut chips = row().flex_wrap().gap(px(6.0));
            for (idx, art) in artifacts.enumerate() {
                let art_id = art.id.clone();
                let art_sess = item.session_id.clone();
                let mut label = art.title.clone();
                if let Some(ver) = art.version {
                    label = format!("{label} v{ver}");
                }
                if let Some(kind) = &art.kind {
                    label = format!("{label} · {kind}");
                }
                chips = chips.child(
                    action_btn(("ov-inbox-art", idx), Some("File01Icon"), label, false, t)
                        .h(px(26.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_overview_live_artifact(
                                art_id.clone(),
                                art_sess.clone(),
                                window,
                                cx,
                            );
                        })),
                );
            }
            content = content.child(chips);
        }

        if resolved {
            content = content.child(self.resolved_reader_footer(item, cx));
            if inline_drawer {
                content = content.child(self.render_live_inbox_context_drawer(item, true, cx));
            }
            return Self::reader_scroll(content, compact);
        }

        if !multi && mode == MessageViewMode::Question && !item.suggestions.is_empty() {
            let mut sugg_row = row().flex_wrap().gap(px(6.0));
            for (idx, suggestion) in item.suggestions.iter().enumerate() {
                let text = suggestion.clone();
                let target_id = item.id.clone();
                let active = reply_text.trim() == suggestion;
                sugg_row = sugg_row.child(
                    chip_btn(("ov-inbox-sugg", idx), suggestion.clone(), active, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            if let Some(inp) =
                                this.pages.overview.live.reply_input(&target_id).cloned()
                            {
                                inp.update(cx, |state, cx| {
                                    state.set_value(text.clone(), window, cx);
                                });
                                let handle = inp.read(cx).focus_handle(cx);
                                handle.focus(window, cx);
                                cx.notify();
                            }
                        }),
                    ),
                );
            }
            content = content.child(sugg_row);
        }

        if let Some(inp) = reply_input {
            let input_wrap = row()
                .min_h(px(if mode == MessageViewMode::Question {
                    44.0
                } else {
                    36.0
                }))
                .px(px(11.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(
                    Input::new(inp)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .w_full()
                        .text_size(px(12.5))
                        .text_color(t.c("text-primary"))
                        .px_0()
                        .py_0(),
                );
            content = content.child(input_wrap);
        }

        let later_id = item.id.clone();
        let archive_id = item.id.clone();
        let decline_id = item.id.clone();
        let submit_item = item.clone();

        let mut left_actions = row().flex_wrap().gap(px(8.0)).child(
            action_btn(
                "ov-inbox-later",
                Some("Clock01Icon"),
                t.tr("Later", "稍后"),
                false,
                t,
            )
            .flex_none()
            .when(!ready || busy, |el| el.opacity(0.5))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_inbox_later(&later_id, window, cx);
            })),
        );

        if !multi && mode == MessageViewMode::Approval {
            left_actions = left_actions.child(
                action_btn(
                    "ov-inbox-decline",
                    Some("Cancel01Icon"),
                    t.tr("Decline", "拒绝"),
                    false,
                    t,
                )
                .flex_none()
                .when(!ready || busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_live_inbox(
                        decline_id.clone(),
                        InboxAnswer::Action(InboxAnswerAction::Decline),
                        cx,
                    );
                })),
            );
        } else if !multi && mode != MessageViewMode::Report {
            if item.kind == InboxKind::HandOff && mode == MessageViewMode::Question {
                let request = item.clone();
                left_actions = left_actions.child(
                    action_btn(
                        "ov-inbox-done",
                        Some("Tick02Icon"),
                        t.tr("Done", "完成"),
                        false,
                        t,
                    )
                    .when(!ready || busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if ready && !busy && this.live_inbox.matches_inbox_snapshot(&request) {
                            this.answer_live_inbox(
                                request.id.clone(),
                                InboxAnswer::Action(InboxAnswerAction::Approve),
                                cx,
                            );
                        }
                    })),
                );
            }
            left_actions = left_actions.child(
                action_btn(
                    "ov-inbox-archive",
                    Some("Archive01Icon"),
                    t.tr("Archive", "归档"),
                    false,
                    t,
                )
                .flex_none()
                .when(!ready || busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.archive_live_inbox(archive_id.clone(), cx);
                })),
            );
        }

        let (primary_label, can_submit) = if item_busy {
            (t.tr("Submitting…", "正在提交…").to_owned(), false)
        } else if multi {
            self.decision_button(item, !reply_text.trim().is_empty(), cx)
        } else {
            (
                primary_button_label(mode, primary.kind, t).to_owned(),
                primary.answer.is_some(),
            )
        };
        let primary_ready = ready && !busy && can_submit;

        let right_actions = row()
            .flex_none()
            .gap(px(8.0))
            .when(!compact, |el| {
                el.child(kbd_cap(
                    if cfg!(target_os = "macos") {
                        "⌘ Enter"
                    } else {
                        "Ctrl Enter"
                    },
                    t,
                ))
            })
            .child(
                action_btn(
                    "ov-inbox-primary",
                    Some("Tick02Icon"),
                    primary_label,
                    true,
                    t,
                )
                .flex_none()
                .when(!primary_ready, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if primary_ready && this.live_inbox.matches_inbox_snapshot(&submit_item) {
                        this.submit_live_inbox_primary(&submit_item.id, window, cx);
                    }
                })),
            );

        if self.pages.overview.live.dashboard.snooze.as_deref() == Some(item.id.as_str()) {
            content = content.child(self.later_choices(item, now_ms, cx));
        }
        content = content.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .pt(px(4.0))
                .child(left_actions)
                .child(right_actions),
        );

        if inline_drawer {
            content = content.child(self.render_live_inbox_context_drawer(item, true, cx));
        }

        Self::reader_scroll(content, compact)
    }

    fn reader_scroll(content: Div, compact: bool) -> AnyElement {
        div()
            .id("ov-live-stage-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(if compact { 16.0 } else { 28.0 }))
            .py(px(if compact { 14.0 } else { 24.0 }))
            .child(content)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_panorama(
        &self,
        pending_count: usize,
        running_tasks: &[OverviewTaskCard],
        pending_reminders: &[SessionReminder],
        routine_attention: &[OverviewRoutineAttention],
        open_inbox: &[InboxItem],
        done_inbox: &[InboxItem],
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 720.0;
        let card_w = super::pulse_width(width, narrow, t);
        let banner = self.render_live_status_banner(cx);
        let live_indices = self.live_session_indices();
        let waiting_sessions: HashSet<&str> = live_indices
            .iter()
            .copied()
            .filter(|&i| self.sessions[i].waiting)
            .filter_map(|i| self.sessions[i].live.session_key())
            .chain(
                routine_attention
                    .iter()
                    .filter_map(|r| r.session_id.as_deref()),
            )
            .collect();
        let (running_bot_jobs, running_routines, claimed_sessions) = collect_panorama_live_jobs(
            &self.live_bots.bots,
            &self.live_bots.requests,
            &self.live_routines.routines,
            &waiting_sessions,
            t,
        );
        let running_indices: Vec<usize> = live_indices
            .iter()
            .copied()
            .filter(|&i| {
                if !self.sessions[i].running {
                    return false;
                }
                if let Some(sid) = self.sessions[i].live.session_key()
                    && (claimed_sessions.contains(sid)
                        || should_hide_session_in_overview(
                            sid,
                            false,
                            &self.live_bots.bots,
                            &self.live_bots.requests,
                        ))
                {
                    return false;
                }
                true
            })
            .collect();
        let active_swarms: Vec<usize> = live_indices
            .iter()
            .copied()
            .filter(|&i| {
                self.sessions[i]
                    .host_info
                    .swarm
                    .as_ref()
                    .is_some_and(|sw| sw.is_active())
            })
            .collect();
        let running_total = running_tasks.len()
            + running_bot_jobs.len()
            + running_routines.len()
            + running_indices.len();
        let unread_count = self.live_inbox.unread_open_count();
        let tasks_loading_init = !self.live_tasks.is_loaded() && self.live_tasks.is_list_loading();
        let tasks_init_err = (!self.live_tasks.is_loaded())
            .then(|| self.live_tasks.list_error_label(t))
            .flatten();

        let max_quota: Option<f64> = self
            .live_usage
            .plan_cards()
            .iter()
            .flat_map(|card| card.limits.iter())
            .filter_map(|limit| limit.used_percent)
            .filter(|pct| pct.is_finite())
            .fold(None, |acc, pct| Some(acc.map_or(pct, |a| a.max(pct))));

        let inbox_card = if !self.services_ready() {
            pulse_card(
                PulseSpec {
                    id: "ov-pulse-inbox",
                    interactive: false,
                    label: t.tr("Agent inbox", "收件箱"),
                    figure: "—".to_owned(),
                    unit: None,
                    hint: t.tr("Host disconnected", "主机已断开"),
                    dot: Some(t.c("danger")),
                },
                card_w,
                t,
            )
        } else if !self.live_inbox.loaded() && self.live_inbox.error().is_some() {
            pulse_card(
                PulseSpec {
                    id: "ov-pulse-inbox",
                    interactive: true,
                    label: t.tr("Agent inbox", "收件箱"),
                    figure: "!".to_owned(),
                    unit: None,
                    hint: t.tr("Load failed · Click to retry", "加载失败 · 点击重试"),
                    dot: Some(t.c("danger")),
                },
                card_w,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_live_inbox(cx);
            }))
        } else if !self.live_inbox.loaded() && self.live_inbox.loading() {
            pulse_card(
                PulseSpec {
                    id: "ov-pulse-inbox",
                    interactive: false,
                    label: t.tr("Agent inbox", "收件箱"),
                    figure: "…".to_owned(),
                    unit: None,
                    hint: t.tr("Syncing local host…", "正在同步本机主机…"),
                    dot: Some(t.c("info")),
                },
                card_w,
                t,
            )
        } else {
            pulse_card(
                PulseSpec {
                    id: "ov-pulse-inbox",
                    interactive: true,
                    label: t.tr("Agent inbox", "收件箱"),
                    figure: open_inbox.len().to_string(),
                    unit: Some(t.tr("open items", "条待处理")),
                    hint: if unread_count > 0 {
                        t.tr("Has unread agent messages ›", "有未读智能体消息 ›")
                    } else if open_inbox.is_empty() {
                        t.tr("No open inbox items", "收件箱已清空")
                    } else {
                        t.tr("All open items read ›", "待处理条目均已阅读 ›")
                    },
                    dot: Some(if unread_count > 0 {
                        t.c("attention-dot")
                    } else {
                        t.c("thread-done")
                    }),
                },
                card_w,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.overview.tab = Some(OverviewTab::Review);
                cx.notify();
            }))
        };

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
                        figure: pending_count.to_string(),
                        unit: Some(t.tr("items waiting", "项待拍板")),
                        hint: if pending_count == 0 {
                            t.tr("All clear, staying quiet", "已全部清空，保持安静")
                        } else {
                            t.tr("Open decision desk ›", "前往待评审拍板 ›")
                        },
                        dot: Some(if pending_count == 0 {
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
                        figure: if running_total == 0 && tasks_loading_init {
                            "…".to_owned()
                        } else {
                            running_total.to_string()
                        },
                        unit: Some(t.tr("active jobs", "个作业")),
                        hint: if running_total == 0 && tasks_loading_init {
                            t.tr("Syncing running tasks…", "正在同步运行中的任务…")
                        } else if running_total == 0 && tasks_init_err.is_some() {
                            t.tr(
                                "Tasks unavailable · Retry above",
                                "任务加载失败 · 请在上方重试",
                            )
                        } else if running_total == 0 {
                            t.tr(
                                "All agents, Bots, and tasks are idle",
                                "智能体、Bot 与任务当前均空闲",
                            )
                        } else if !running_bot_jobs.is_empty() && !running_routines.is_empty() {
                            t.tr("Bots and routines running", "Bot 与定时任务正在并行")
                        } else if !running_bot_jobs.is_empty() {
                            t.tr("Bot work jobs in progress", "Bot 工作任务正在执行")
                        } else if !running_routines.is_empty() {
                            t.tr("Scheduled routines in progress", "定时任务正在运行")
                        } else if !running_tasks.is_empty() && !running_indices.is_empty() {
                            t.tr(
                                "Sessions and workflow tasks active",
                                "会话与工作流任务正在并行",
                            )
                        } else if !running_tasks.is_empty() {
                            t.tr("Workflow tasks in progress", "工作流任务正在运行")
                        } else {
                            t.tr("Streaming turns in progress", "后台对话轮次正在运行")
                        },
                        dot: (running_total > 0).then_some(t.c("info")),
                    },
                    card_w,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pages.overview.panorama.reveal(window, cx, this.theme);
                })),
            )
            .child(inbox_card)
            .child(
                pulse_card(
                    PulseSpec {
                        id: "ov-pulse-quota",
                        interactive: true,
                        label: t.tr("Quota level", "额度水位"),
                        figure: max_quota.map_or_else(
                            || "—".to_owned(),
                            |pct| format!("{}%", pct.round().clamp(0.0, 100.0) as i64),
                        ),
                        unit: None,
                        hint: if max_quota.is_some() {
                            t.tr(
                                "Peak active window · View usage ›",
                                "最高活跃窗口 · 查看用量 ›",
                            )
                        } else {
                            t.tr(
                                "No plan window readings · View usage ›",
                                "暂无套餐窗口读数 · 查看用量 ›",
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
                        .child(running_total.to_string()),
                ),
        );

        if running_total == 0 {
            if tasks_loading_init {
                running_section = running_section.child(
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
                        .child(t.tr("Syncing running tasks…", "正在同步运行中的任务…")),
                );
            } else if let Some(err_lbl) = tasks_init_err {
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
                                .text_color(t.c("danger"))
                                .child(err_lbl),
                        )
                        .child(
                            action_btn(
                                "ov-pano-tasks-retry",
                                Some("RefreshIcon"),
                                t.tr("Retry", "重试"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_live_tasks(cx);
                            })),
                        ),
                );
            } else {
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
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    let proj = this.live_projects().into_iter().next();
                                    this.new_session(proj, window, cx);
                                },
                            )),
                        ),
                );
            }
        } else {
            let mut list_card = col()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            let mut row_pos = 0usize;
            for (idx, task) in running_tasks.iter().enumerate() {
                let open_id = task.id.clone();
                let (badge_lbl, badge_bg, badge_fg) = if task.error {
                    (t.tr("Error", "异常"), t.c("danger-tint"), t.c("danger"))
                } else if task.needs_you {
                    (
                        t.tr("Needs you", "等你处理"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )
                } else {
                    (t.tr("Running", "运行中"), t.c("info-tint"), t.c("info"))
                };
                let mut sub = Vec::with_capacity(3);
                sub.push(task.project_name.clone());
                if !task.workflow_name.is_empty() {
                    sub.push(task.workflow_name.clone());
                }
                if let Some(step) = task.active_step.as_deref() {
                    sub.push(step.to_owned());
                }
                list_card = list_card.child(
                    row()
                        .id(("ov-pano-task", idx))
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .when(row_pos > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_live_tasks(Some(open_id.clone()), window, cx);
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon("FlowIcon", 16.0, badge_fg))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(task.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub.join(" · ")),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(6.0))
                                .when(task.step_total > 0, |el| {
                                    el.child(pill_badge(
                                        format!("{}/{}", task.step_done, task.step_total),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    ))
                                })
                                .child(pill_badge(badge_lbl, badge_bg, badge_fg)),
                        ),
                );
                row_pos += 1;
            }
            for (idx, job) in running_bot_jobs.iter().enumerate() {
                let target = job.open_target();
                let agent_ic = mark(&job.agent_id);
                let (badge_lbl, badge_bg, badge_fg) = match job.status.as_str() {
                    "queued" | "received" => (
                        t.tr("Queued", "排队中"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ),
                    "waiting_host" => (
                        t.tr("Waiting for computer", "等待电脑上线"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    ),
                    _ => (t.tr("Running", "运行中"), t.c("info-tint"), t.c("info")),
                };
                let sub = format!("Bot · {} · {}", job.bot_name, job.project_name);
                list_card = list_card.child(
                    row()
                        .id(("ov-pano-bot-job", idx))
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .when(row_pos > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_overview_target(target.clone(), window, cx);
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon(agent_ic, 16.0, agent_mark_color(agent_ic, t)))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(job.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(pill_badge(badge_lbl, badge_bg, badge_fg)),
                );
                row_pos += 1;
            }
            for (idx, rt) in running_routines.iter().enumerate() {
                let target = rt.open_target();
                let src_lbl = format_overview_source_label(
                    &OverviewRowSource::Routine {
                        routine_id: rt.routine_id.clone(),
                        routine_name: rt.routine_name.clone(),
                        bot_id: rt.bot_id.clone(),
                        bot_name: rt.bot_name.clone(),
                    },
                    &rt.routine_name,
                    t,
                );
                let agent_lbl = agent_display_name(mark(&rt.agent_id));
                let sub = format!("{src_lbl} · {} · {agent_lbl}", rt.project_name);
                let badge_lbl = if rt.status == "starting" {
                    t.tr("Starting", "启动中")
                } else {
                    t.tr("Running", "运行中")
                };
                list_card = list_card.child(
                    row()
                        .id(("ov-pano-routine", idx))
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .when(row_pos > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_overview_target(target.clone(), window, cx);
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon("Clock01Icon", 16.0, t.c("info")))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(rt.routine_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(pill_badge(badge_lbl, t.c("info-tint"), t.c("info"))),
                );
                row_pos += 1;
            }
            for &s_idx in &running_indices {
                let s = &self.sessions[s_idx];
                list_card =
                    list_card.child(self.render_live_pano_session_row(s_idx, s, row_pos > 0, cx));
                row_pos += 1;
            }
            running_section = running_section.child(list_card);
        }

        let swarm_section = (!active_swarms.is_empty()).then(|| {
            let mut swarm_card = col()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            for (pos, &s_idx) in active_swarms.iter().enumerate() {
                let s = &self.sessions[s_idx];
                let Some(sw) = s.host_info.swarm.as_ref() else {
                    continue;
                };
                let sw_title = if sw.title.trim().is_empty() {
                    s.title.clone()
                } else {
                    sw.title.clone()
                };
                let live_members = sw.live_member_count().max(sw.total_members);
                let working = sw.active_count();
                let proj = if s.project.trim().is_empty() {
                    t.tr("No project", "无项目").to_owned()
                } else if let Some(live) = &self.live {
                    live.project_name(&s.project).to_owned()
                } else {
                    s.project.clone()
                };
                let sub = if t.zh {
                    format!("{proj} · {live_members} 名成员 · {} 条动态", sw.total_posts)
                } else {
                    format!("{proj} · {live_members} members · {} posts", sw.total_posts)
                };
                let badge_lbl = if working > 0 {
                    if t.zh {
                        format!("{working} 运行中")
                    } else {
                        format!("{working} running")
                    }
                } else {
                    t.tr("Active", "活跃").to_owned()
                };
                swarm_card = swarm_card.child(
                    row()
                        .id(("ov-pano-swarm", pos))
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .when(pos > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(s_idx, window, cx);
                            this.show_pane(Some(Pane::Swarm), cx);
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon("UserMultiple02Icon", 16.0, t.c("success")))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(sw_title),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(pill_badge(badge_lbl, t.c("success-tint"), t.c("success"))),
                );
            }
            col()
                .gap(px(10.0))
                .child(
                    row()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .line_height(px(18.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("fill-ink"))
                                .child(t.tr("Active swarms", "协作群")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-tertiary"))
                                .child(active_swarms.len().to_string()),
                        ),
                )
                .child(swarm_card)
        });

        let mut recent_inbox: Vec<&InboxItem> =
            open_inbox.iter().chain(done_inbox.iter()).collect();
        recent_inbox.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });

        let idle_sessions: Vec<usize> = live_indices
            .iter()
            .copied()
            .filter(|&i| {
                if self.sessions[i].running || self.sessions[i].waiting {
                    return false;
                }
                if let Some(sid) = self.sessions[i].live.session_key()
                    && should_hide_session_in_overview(
                        sid,
                        false,
                        &self.live_bots.bots,
                        &self.live_bots.requests,
                    )
                {
                    return false;
                }
                true
            })
            .collect();

        let show_all_recent = self.pages.overview.live.panorama_show_all_recent;
        let total_recent = recent_inbox.len() + idle_sessions.len();
        const INITIAL_RECENT_VISIBLE: usize = 12;
        let visible_inbox_len = if show_all_recent {
            recent_inbox.len()
        } else {
            recent_inbox.len().min(INITIAL_RECENT_VISIBLE)
        };
        let remaining_slots = if show_all_recent {
            idle_sessions.len()
        } else {
            INITIAL_RECENT_VISIBLE.saturating_sub(visible_inbox_len)
        };
        let visible_idle_len = idle_sessions.len().min(remaining_slots);
        let hidden_recent = total_recent.saturating_sub(visible_inbox_len + visible_idle_len);

        let mut recent_section = col().gap(px(10.0)).child(
            row()
                .flex_wrap()
                .justify_between()
                .items_baseline()
                .gap(px(8.0))
                .child(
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
                                .child(t.tr("Recent inbox & sessions", "近期收件与会话")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Live host updates from active sessions",
                                    "来自本机活跃会话的真实动态",
                                )),
                        ),
                )
                .when(total_recent > INITIAL_RECENT_VISIBLE, |r| {
                    let toggle_lbl = if show_all_recent {
                        t.tr("Show fewer", "收起部分").to_owned()
                    } else if t.zh {
                        format!("展开全部 ({total_recent})")
                    } else {
                        format!("Show all ({total_recent})")
                    };
                    r.child(
                        action_btn("ov-pano-toggle-recent", None, toggle_lbl, false, t)
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.overview.live.panorama_show_all_recent =
                                    !this.pages.overview.live.panorama_show_all_recent;
                                cx.notify();
                            })),
                    )
                }),
        );

        if recent_inbox.is_empty() && idle_sessions.is_empty() {
            recent_section = recent_section.child(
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
                        "No recent inbox items or completed sessions yet.",
                        "暂无近期收件记录或已完成会话。",
                    )),
            );
        } else {
            let mut list_card = col()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            let mut row_count = 0usize;
            for (idx, item) in recent_inbox.iter().take(visible_inbox_len).enumerate() {
                let agent_ic = inbox_agent_mark(item);
                let project = self.inbox_project_label(item);
                let time_lbl = format_inbox_timestamp(item.updated_at, t.zh);
                let sub = match item
                    .bot_id
                    .as_deref()
                    .and_then(|bid| bot_name_by_id(&self.live_bots.bots, bid))
                {
                    Some(bname) => format!("Bot · {bname} · {project} · {time_lbl}"),
                    None => format!("{project} · {time_lbl}"),
                };
                let (lbl, bg, fg) = inbox_kind_badge(item.kind, t);
                let is_open = item.status == crate::inbox_live::InboxStatus::Open;
                let item_id = item.id.clone();
                let item_open = (*item).clone();

                list_card = list_card.child(
                    row()
                        .id(("ov-pano-inbox", idx))
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .when(row_count > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if is_open {
                                this.pages.overview.tab = Some(OverviewTab::Review);
                                this.pages.overview.live.filter = LiveFilter::All;
                                this.pages.overview.live.selected =
                                    Some(LiveQueueKey::Inbox(item_id.clone()));
                                cx.notify();
                            } else {
                                this.open_overview_inbox_item(&item_open, window, cx);
                            }
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(10.0))
                                .child(icon(agent_ic, 16.0, agent_mark_color(agent_ic, t)))
                                .child(
                                    col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(pill_badge(lbl, bg, fg)),
                );
                row_count += 1;
            }
            for &s_idx in idle_sessions.iter().take(visible_idle_len) {
                let s = &self.sessions[s_idx];
                list_card =
                    list_card.child(self.render_live_pano_session_row(s_idx, s, row_count > 0, cx));
                row_count += 1;
            }
            if hidden_recent > 0 {
                let more_lbl = if t.zh {
                    format!("展开其余 {hidden_recent} 条记录")
                } else {
                    format!("Show {hidden_recent} more")
                };
                list_card = list_card.child(
                    row()
                        .id("ov-pano-show-more-recent")
                        .justify_center()
                        .px(px(16.0))
                        .py(px(10.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .cursor_pointer()
                        .hover(|st| st.bg(t.c("bg-hover")))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.live.panorama_show_all_recent = true;
                            cx.notify();
                        }))
                        .child(more_lbl),
                );
            }
            recent_section = recent_section.child(list_card);
        }

        let upcoming_reminders_section = (!pending_reminders.is_empty()).then(|| {
            let now_ms = now_millis();
            let offset = local_offset_at;
            let ready = self.services_ready();
            let busy = self.live_reminders.busy();
            let count_lbl = if t.zh {
                format!("{} 个还没到点", pending_reminders.len())
            } else {
                format!("{} ahead", pending_reminders.len())
            };
            let mut card = surface_card(t).overflow_hidden();
            for (idx, rem) in pending_reminders.iter().enumerate() {
                let session_title = self
                    .sessions
                    .iter()
                    .find(|s| s.live.session_key() == Some(rem.session_id.as_str()))
                    .map(|s| s.title.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned());
                let when_lbl = format_reminder_time(rem.at, now_ms, offset, t.zh);
                let sub = match rem.note.as_deref() {
                    Some(note) if !note.is_empty() => format!("{when_lbl} · {note}"),
                    _ => when_lbl,
                };
                let change_sid = rem.session_id.clone();
                let revision = rem.revision();
                let open_sid = rem.session_id.clone();
                card = card.child(
                    row()
                        .id(("ov-pano-rem", idx))
                        .flex_wrap()
                        .justify_between()
                        .px(px(16.0))
                        .py(px(11.0))
                        .gap(px(10.0))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .id(("ov-pano-rem-open", idx))
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_inbox_session(&open_sid, window, cx);
                                }))
                                .child(icon("Clock01Icon", 15.0, t.c("text-secondary")))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(session_title),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        ("ov-pano-rem-change", idx),
                                        None,
                                        t.tr("Change time", "改时间"),
                                        false,
                                        t,
                                    )
                                    .h(px(26.0))
                                    .text_size(px(11.5))
                                    .when(!ready || busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_reminder_modal(
                                                change_sid.clone(),
                                                None,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        ("ov-pano-rem-cancel", idx),
                                        None,
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .h(px(26.0))
                                    .text_size(px(11.5))
                                    .when(!ready || busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.cancel_session_reminder(revision.clone(), cx);
                                        },
                                    )),
                                ),
                        ),
                );
            }
            col()
                .gap(px(10.0))
                .child(
                    row()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .line_height(px(18.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("fill-ink"))
                                .child(t.tr("Remind me later", "稍后提醒")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-tertiary"))
                                .child(count_lbl),
                        ),
                )
                .child(card)
        });

        let bots_section = self.render_panorama_bots_section(cx);
        let plugin_cards = self.render_plugin_card_slot(
            super::plugin_cards::CardSlotKind::Overview,
            (width - if narrow { 32.0 } else { 64.0 }).min(1040.0),
            cx,
        );

        col()
            .flex_1()
            .w_full()
            .min_h_0()
            .when_some(banner, |el, b| el.child(b))
            .child(
                self.pages.overview.panorama.body(
                    col()
                        .w_full()
                        .max_w(px(1040.0))
                        .mx_auto()
                        .gap(px(24.0))
                        .child(pulse_row)
                        .child(running_section)
                        .when_some(upcoming_reminders_section, |el, sec| el.child(sec))
                        .when_some(bots_section, |el, sec| el.child(sec))
                        .when_some(swarm_section, |el, sec| el.child(sec))
                        .child(recent_section)
                        .when_some(plugin_cards, |el, cards| el.child(cards)),
                    narrow,
                    t,
                ),
            )
            .into_any_element()
    }

    fn render_live_resolved(
        &self,
        done_inbox: &[InboxItem],
        done_reminders: &[SessionReminder],
        resolved_perms: &[super::ResolvedRecord],
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 720.0;
        let ready = self.services_ready();
        let busy = self.live_inbox.bulk_busy();
        let banner = self.render_live_status_banner(cx);

        let inner = if done_inbox.is_empty()
            && done_reminders.is_empty()
            && resolved_perms.is_empty()
        {
            if !self.live_inbox.loaded() && self.live_inbox.loading() {
                col()
                    .max_w(px(540.0))
                    .mx_auto()
                    .pt(px(24.0))
                    .child(empty_card(
                        "Clock01Icon",
                        t.tr("Loading resolved history…", "正在加载已处理记录…"),
                        t.tr(
                            "Reading completed inbox records from the local host.",
                            "正在从本机主机读取已处理的收件箱记录。",
                        ),
                        t,
                    ))
            } else {
                col()
                    .max_w(px(540.0))
                    .mx_auto()
                    .pt(px(24.0))
                    .child(empty_card(
                        "CheckmarkCircle02Icon",
                        t.tr("No resolved decisions yet", "还没有已处理的记录"),
                        t.tr(
                            "Answered inbox items, archived reports, and resolved tool approvals appear here.",
                            "已作答的收件条目、归档的汇报与已处理的工具审批会记录在这里。",
                        ),
                        t,
                    ))
            }
        } else {
            let mut card = surface_card(t).overflow_hidden();
            let mut row_count = 0usize;

            for (i, item) in done_inbox.iter().enumerate() {
                let agent_ic = inbox_agent_mark(item);
                let agent_lbl = inbox_agent_label(item, t);
                let project = self.inbox_project_label(item);
                let outcome_lbl = item.done_summary_label(t);
                let declined = item.done_declined();
                let (bg, fg) = if declined {
                    (t.c("danger-tint"), t.c("danger"))
                } else {
                    (t.c("success-tint"), t.c("success"))
                };
                let at = item.done.as_ref().map_or(item.updated_at, |d| d.at);
                let time_lbl = format_inbox_timestamp(at, t.zh);
                let mut meta = format!("{agent_lbl} · {project} · {time_lbl}");
                if let Some(outcome) = item
                    .done
                    .as_ref()
                    .and_then(|d| d.outcome.as_deref())
                    .filter(|s| !s.trim().is_empty() && *s != outcome_lbl)
                {
                    meta = format!("{meta} · {outcome}");
                }
                if let Some(note) = item.done_note() {
                    meta = format!("{meta} · “{note}”");
                }
                let done_arts = item.done.as_ref().map_or(0, |d| d.artifacts.len());

                let reopen_id = item.id.clone();
                let item_open = item.clone();
                let item_busy = self.live_inbox.busy_item(&item.id);

                card = card.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .px(px(16.0))
                        .py(px(12.0))
                        .gap(px(12.0))
                        .when(row_count > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon(agent_ic, 16.0, agent_mark_color(agent_ic, t)))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(3.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(meta),
                                        )
                                        .when(done_arts > 0, |el| {
                                            el.child(fact_chip(
                                                t.tr("Artifacts", "产物"),
                                                &done_arts.to_string(),
                                                t,
                                            ))
                                        }),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(pill_badge(outcome_lbl, bg, fg))
                                .child(
                                    action_btn(
                                        ("ov-res-reopen", i),
                                        Some("ArrowTurnBackwardIcon"),
                                        if item_busy {
                                            t.tr("Reopening…", "重开中…")
                                        } else {
                                            t.tr("Reopen", "重开")
                                        },
                                        false,
                                        t,
                                    )
                                    .flex_none()
                                    .when(!ready || busy, |el| el.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.reopen_live_inbox(reopen_id.clone(), cx);
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        ("ov-res-inbox-open", i),
                                        None,
                                        if item.bot_id.is_some() {
                                            t.tr("Open Bot", "打开 Bot")
                                        } else {
                                            t.tr("View session", "查看会话")
                                        },
                                        false,
                                        t,
                                    )
                                    .flex_none()
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_overview_inbox_item(&item_open, window, cx);
                                        },
                                    )),
                                ),
                        ),
                );
                row_count += 1;
            }

            for (i, rem) in done_reminders.iter().enumerate() {
                let session_title = self
                    .sessions
                    .iter()
                    .find(|s| s.live.session_key() == Some(rem.session_id.as_str()))
                    .map(|s| s.title.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned());
                let how_lbl = match rem.how {
                    Some(ReminderHow::Opened) => t.tr("Opened", "已打开"),
                    Some(ReminderHow::Done) | None => t.tr("Done", "已完成"),
                };
                let at = rem.done_at.unwrap_or(rem.updated_at);
                let time_lbl = format_inbox_timestamp(at, t.zh);
                let mut meta = format!("{} · {time_lbl}", t.tr("Remind me later", "稍后提醒"));
                if let Some(note) = rem.note.as_deref().filter(|s| !s.is_empty()) {
                    meta = format!("{meta} · “{note}”");
                }
                let open_sid = rem.session_id.clone();

                card = card.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .px(px(16.0))
                        .py(px(12.0))
                        .gap(px(12.0))
                        .when(row_count > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon("Clock01Icon", 16.0, t.c("text-secondary")))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(3.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(session_title),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(meta),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(pill_badge(how_lbl, t.c("success-tint"), t.c("success")))
                                .child(
                                    action_btn(
                                        ("ov-res-rem-open", i),
                                        None,
                                        t.tr("View session", "查看会话"),
                                        false,
                                        t,
                                    )
                                    .flex_none()
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_inbox_session(&open_sid, window, cx);
                                        },
                                    )),
                                ),
                        ),
                );
                row_count += 1;
            }

            for (i, rec) in resolved_perms.iter().enumerate() {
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
                let project = if let Some(live) = &self.live {
                    live.project_name(&rec.project).to_owned()
                } else {
                    rec.project.clone()
                };
                card = card.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .px(px(16.0))
                        .py(px(12.0))
                        .gap(px(12.0))
                        .when(row_count > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(10.0))
                                .child(icon(rec.agent, 16.0, agent_mark_color(rec.agent, t)))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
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
                                                .child(format!(
                                                    "{project} · {}",
                                                    rec.session_title
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(pill_badge(lbl, bg, fg))
                                .child(
                                    action_btn(
                                        ("ov-res-perm-open", i),
                                        None,
                                        t.tr("View session", "查看会话"),
                                        false,
                                        t,
                                    )
                                    .flex_none()
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_session(s_idx, window, cx);
                                        },
                                    )),
                                ),
                        ),
                );
                row_count += 1;
            }

            col()
                .w_full()
                .max_w(px(960.0))
                .mx_auto()
                .gap(px(12.0))
                .child(card)
        };

        col()
            .flex_1()
            .w_full()
            .min_h_0()
            .when_some(banner, |el, b| el.child(b))
            .child(
                div()
                    .id("ov-resolved-scroll")
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .px(if narrow { px(16.0) } else { px(28.0) })
                    .pt(px(24.0))
                    .pb(px(48.0))
                    .child(inner),
            )
            .into_any_element()
    }

    pub(super) fn live_overview_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.pages.overview.live.dashboard.review_tools {
            if let Some(handled) = self.dashboard_key(event, window, cx) {
                return handled;
            }
        }
        let Some(selected) = self.pages.overview.live.selected.clone() else {
            return false;
        };
        let matches = |name| matches_binding(&event.keystroke, name);
        let batch = !self.pages.overview.batch_selected.is_empty();

        match selected {
            LiveQueueKey::Permission(key) => {
                if !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter")
                    || (matches("Enter") && !batch && !key.requires_modifier());
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else if batch {
                        self.pages.overview.batch_selected.clear();
                    } else if !key.needs_card() {
                        self.resolve_review_key(&key, false, window, cx);
                    } else {
                        return false;
                    }
                } else if submit && batch {
                    let keys = self.pages.overview.batch_selected.clone();
                    self.resolve_batch(&keys, true, window, cx);
                } else if submit && !key.needs_card() {
                    self.resolve_review_key(&key, true, window, cx);
                    self.focus.focus(window, cx);
                } else if (matches("E") || (submit && key.needs_card()))
                    && let ReviewKey::Permission {
                        session_idx,
                        msg_idx,
                        ..
                    } = key
                {
                    self.open_overview_session_row(session_idx, window, cx);
                    if self.page == Page::Chat
                        && self.active == session_idx
                        && let Some(session) = self.sessions.get_mut(session_idx)
                    {
                        session.reveal(msg_idx);
                    }
                } else if matches("I") && !batch {
                    if !event.is_held {
                        self.pages.overview.drawer_open = !self.pages.overview.drawer_open;
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else {
                    return false;
                }
                cx.notify();
                true
            }
            LiveQueueKey::Reminder(rem_id) => {
                if !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter") || matches("Enter");
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else {
                        return false;
                    }
                } else if submit || matches("E") {
                    if let Some(rem) = self.live_reminders.reminder(&rem_id).cloned() {
                        self.open_reminder_session(&rem.session_id, Some(&rem.id), window, cx);
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else {
                    return false;
                }
                cx.notify();
                true
            }
            LiveQueueKey::Task(task_id) => {
                if !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter") || matches("Enter");
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else {
                        return false;
                    }
                } else if submit || matches("E") {
                    self.open_live_tasks(Some(task_id), window, cx);
                } else if matches("I") {
                    if !event.is_held {
                        self.pages.overview.drawer_open = !self.pages.overview.drawer_open;
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else {
                    return false;
                }
                cx.notify();
                true
            }
            LiveQueueKey::Bot(bot_key) => {
                if !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter") || matches("Enter");
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else {
                        return false;
                    }
                } else if submit || matches("E") {
                    let covered = HashSet::new();
                    let items = collect_bot_attention_items(
                        &self.live_bots.bots,
                        &self.live_bots.requests,
                        &covered,
                        self.theme,
                    );
                    if let Some(att) = items.into_iter().find(|i| i.key == bot_key) {
                        self.open_overview_target(att.open_target(), window, cx);
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else {
                    return false;
                }
                cx.notify();
                true
            }
            LiveQueueKey::Routine(rt_key) => {
                if !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter") || matches("Enter");
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else {
                        return false;
                    }
                } else if submit || matches("E") {
                    let covered = HashSet::new();
                    let items = collect_routine_attention_items(
                        &self.live_routines.routines,
                        &self.live_bots.bots,
                        &covered,
                        self.theme,
                    );
                    if let Some(rt) = items.into_iter().find(|i| i.key == rt_key) {
                        self.open_overview_target(rt.open_target(), window, cx);
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else {
                    return false;
                }
                cx.notify();
                true
            }
            LiveQueueKey::Inbox(item_id) => {
                let input = self.pages.overview.live.reply_input(&item_id).cloned();
                let typing = input
                    .as_ref()
                    .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window));
                if typing
                    && input
                        .as_ref()
                        .is_some_and(|inp| inp.read(cx).is_composing())
                {
                    return false;
                }
                if !typing && !self.focus.is_focused(window) {
                    return false;
                }
                let submit = matches("Mod+Enter");
                let cancel = matches("Esc");
                if (submit || cancel) && event.is_held {
                    return true;
                }
                if cancel {
                    if typing {
                        self.focus.focus(window, cx);
                    } else if self.pages.overview.drawer_open {
                        self.pages.overview.drawer_open = false;
                    } else {
                        return false;
                    }
                } else if submit {
                    self.submit_live_inbox_primary(&item_id, window, cx);
                } else if typing {
                    return false;
                } else if matches("I") {
                    if !event.is_held {
                        self.pages.overview.drawer_open = !self.pages.overview.drawer_open;
                    }
                } else if matches("J") || matches("Down") {
                    self.move_live_overview_selection(1);
                } else if matches("K") || matches("Up") {
                    self.move_live_overview_selection(-1);
                } else if matches("L") {
                    self.later_live_inbox(item_id, cx);
                } else if matches("E")
                    && let Some(item) = self.live_inbox.item(&item_id).cloned()
                {
                    self.open_overview_inbox_item(&item, window, cx);
                } else if (matches("R") || matches("/"))
                    && let Some(inp) = input
                {
                    let handle = inp.read(cx).focus_handle(cx);
                    handle.focus(window, cx);
                } else if let Some(digit) = if matches("1") {
                    Some(0usize)
                } else if matches("2") {
                    Some(1)
                } else if matches("3") {
                    Some(2)
                } else if matches("4") {
                    Some(3)
                } else {
                    None
                } {
                    if let Some(opt_id) = self
                        .live_inbox
                        .item(&item_id)
                        .and_then(|item| item.options.get(digit))
                        .map(|opt| opt.id.clone())
                    {
                        self.live_inbox.set_draft_option(item_id, opt_id);
                    } else {
                        return false;
                    }
                } else {
                    return false;
                }
                cx.notify();
                true
            }
        }
    }

    fn move_live_overview_selection(&mut self, delta: isize) {
        let len = self.pages.overview.live.visible.len();
        if len == 0 {
            return;
        }
        let current = self.pages.overview.live.selected_index();
        let next = if delta > 0 {
            (current + 1).min(len - 1)
        } else {
            current.saturating_sub(1)
        };
        self.pages.overview.live.selected = self.pages.overview.live.visible.get(next).cloned();
        self.pages.overview.live.scroll.scroll_to_item(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox_live::{InboxRenderKind, InboxStatus};

    fn make_inbox_item(
        kind: InboxKind,
        render_kind: InboxRenderKind,
        auto_generated: bool,
    ) -> InboxItem {
        InboxItem {
            id: "ibx-test".into(),
            session_id: "sess-1".into(),
            routine_id: None,
            details: Default::default(),
            task_id: None,
            project_path: None,
            project_name: None,
            agent_id: Some("codex".into()),
            agent_name: Some("Codex".into()),
            harness: Some("codex".into()),
            bot_id: None,
            kind,
            render_kind,
            title: "Test".into(),
            context: None,
            task_title: String::new(),
            created_at: 1,
            updated_at: 2,
            unread: true,
            later_at: None,
            status: InboxStatus::Open,
            options: Vec::new(),
            facts: Vec::new(),
            suggestions: Vec::new(),
            link: None,
            artifacts: Vec::new(),
            done: None,
            auto_generated,
        }
    }

    #[test]
    fn filter_buckets_partition_inbox_kinds_cleanly() {
        let failed = make_inbox_item(InboxKind::Failed, InboxRenderKind::Question, false);
        assert_eq!(item_filter_bucket(&failed), LiveFilter::Failure);

        let report = make_inbox_item(InboxKind::Report, InboxRenderKind::Report, false);
        assert_eq!(item_filter_bucket(&report), LiveFilter::Report);

        let auto_rep = make_inbox_item(InboxKind::Report, InboxRenderKind::Approval, true);
        assert_eq!(item_filter_bucket(&auto_rep), LiveFilter::Report);

        let approval = make_inbox_item(InboxKind::Report, InboxRenderKind::Approval, false);
        assert_eq!(item_filter_bucket(&approval), LiveFilter::Approval);

        let hand_off = make_inbox_item(InboxKind::HandOff, InboxRenderKind::Question, false);
        assert_eq!(item_filter_bucket(&hand_off), LiveFilter::Decision);
    }

    #[test]
    fn topbar_layout_stacks_on_narrow_and_preserves_centered_wide_without_overlap() {
        // 760x680 EN (~478px content) and 640x600 EN (~358px content) must stack so Tasks
        // never crowds or overlaps Resolved, moving bulk actions into the queue rail.
        assert_eq!(
            resolve_topbar_layout(478.0, false, true, 2),
            TopbarLayout {
                mode: TopbarMode::Stacked,
                bulk_in_topbar: false,
            }
        );
        assert_eq!(
            resolve_topbar_layout(358.0, false, true, 2),
            TopbarLayout {
                mode: TopbarMode::Stacked,
                bulk_in_topbar: false,
            }
        );
        // 640x600 ZH (~358px content) also stacks cleanly without clipping.
        assert_eq!(
            resolve_topbar_layout(358.0, true, true, 2),
            TopbarLayout {
                mode: TopbarMode::Stacked,
                bulk_in_topbar: false,
            }
        );
        // Wide ZH (~1020px content, 1280x820 window) stays on a single centered 44px row
        // with both bulk actions in the topbar.
        assert_eq!(
            resolve_topbar_layout(1020.0, true, true, 2),
            TopbarLayout {
                mode: TopbarMode::CenteredRow,
                bulk_in_topbar: true,
            }
        );
        // Wide EN (~1020px content) with both bulk actions stays on a single 44px row using
        // natural-width wings instead of squeezing flex_1 into the segmented control.
        assert_eq!(
            resolve_topbar_layout(1020.0, false, true, 2),
            TopbarLayout {
                mode: TopbarMode::CompactRow,
                bulk_in_topbar: true,
            }
        );
        // Mid-width EN (~700px content) keeps the topbar centered with Tasks + Refresh and
        // hands bulk actions exclusively to the queue rail.
        assert_eq!(
            resolve_topbar_layout(700.0, false, true, 2),
            TopbarLayout {
                mode: TopbarMode::CenteredRow,
                bulk_in_topbar: false,
            }
        );
        // Compact queue height stays bounded so both queue list and detail stage remain usable.
        assert!((compact_queue_max_h(484.0) - 203.28).abs() < 0.05);
        assert_eq!(compact_queue_max_h(200.0), 168.0);
        assert_eq!(compact_queue_max_h(900.0), 252.0);
    }

    #[test]
    fn dedup_attention_tasks_excludes_open_inbox_covered_and_healthy_running_tasks() {
        let mk_task = |id: &str, needs_you: bool, error: bool| OverviewTaskCard {
            id: id.into(),
            title: format!("Task {id}"),
            workflow_name: "Delivery".into(),
            project_name: "Orbit".into(),
            branch: Some("main".into()),
            step_done: 1,
            step_total: 2,
            needs_you,
            error,
            pinned: false,
            unread: true,
            updated_at: 100,
            active_step: Some("Review".into()),
        };
        let running = vec![
            mk_task("task-covered", true, false),
            mk_task("task-need", true, false),
            mk_task("task-err", false, true),
            mk_task("task-plain", false, false),
        ];
        let mut covered_inbox =
            make_inbox_item(InboxKind::HandOff, InboxRenderKind::Decision, false);
        covered_inbox.task_id = Some("task-covered".into());

        let deduped = dedup_attention_tasks(&running, &[covered_inbox]);
        let ids: Vec<&str> = deduped.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["task-need", "task-err"]);
        assert_eq!(task_filter_bucket(&deduped[0]), LiveFilter::Decision);
        assert_eq!(task_filter_bucket(&deduped[1]), LiveFilter::Failure);
    }

    #[test]
    fn default_overview_tab_keeps_review_visible_during_loading_error_or_pending() {
        assert_eq!(
            resolve_live_default_tab(0, false, false),
            OverviewTab::Panorama
        );
        assert_eq!(
            resolve_live_default_tab(1, false, false),
            OverviewTab::Review
        );
        assert_eq!(
            resolve_live_default_tab(0, true, false),
            OverviewTab::Review
        );
        assert_eq!(
            resolve_live_default_tab(0, false, true),
            OverviewTab::Review
        );
    }
}
