//! The Overview and Inbox tabs share the same main surface and navigation history.
mod compose;
mod controls;
mod inbox;
mod preferences;
mod work;

use super::model::{Group, Key, Kind, Mail, Model, Phase, Work};
use super::*;
use crate::pages::kit::{seg_btn, seg_track};
use crate::ui::scrollbar;
use gpui::{ListAlignment, ListState};
use gpui_component::scroll::ScrollableElement as _;
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Filters,
    Projects,
    Tools,
    Sender,
}

#[derive(Default)]
struct VirtualRows {
    list: Option<ListState>,
    keys: Vec<Anchor>,
    width: u32,
}

#[derive(Clone, PartialEq, Eq)]
enum Anchor {
    Project(String),
    Work(Key),
    Child(String),
    Group(Group),
    Message(Key),
    Idle,
    Away,
    Empty,
    Plugins,
}

impl VirtualRows {
    fn prepare(&mut self, keys: Vec<Anchor>, width: f32) -> ListState {
        let list = self
            .list
            .get_or_insert_with(|| ListState::new(0, ListAlignment::Top, px(200.)));
        if self.keys != keys || self.width != width as u32 {
            let mut top = list.logical_scroll_top();
            if let Some(key) = self.keys.get(top.item_ix)
                && let Some(ix) = keys.iter().position(|k| k == key)
            {
                top.item_ix = ix;
            }
            list.reset(keys.len());
            top.item_ix = top.item_ix.min(keys.len().saturating_sub(1));
            list.scroll_to(top);
            self.keys = keys;
            self.width = width as u32;
        }
        list.clone()
    }

    fn reveal(&self, key: &Anchor) {
        if let Some(list) = &self.list
            && let Some(ix) = self.keys.iter().position(|k| k == key)
        {
            list.scroll_to_reveal_item(ix);
        }
    }
}

#[derive(Default)]
pub(super) struct Dashboard {
    pub(super) review_tools: bool,
    inbox: bool,
    menu: Option<Menu>,
    kind: Kind,
    folded: HashSet<String>,
    expanded: HashSet<Key>,
    idle_open: bool,
    pub(super) visited: HashSet<Key>,
    selected: Option<Key>,
    viewer: Option<String>,
    prompt_open: bool,
    step: Option<String>,
    inspector: compose::Inspector,
    pick: bool,
    picked: HashSet<Key>,
    confirm_stop: Vec<Key>,
    work_rows: VirtualRows,
    mail_rows: VirtualRows,
    mail_key: Option<Key>,
    mail_target: Option<LiveQueueKey>,
    mail_open: bool,
    reveal_mail: bool,
    seen_folded: bool,
    project: Option<String>,
    pub(super) held_news: Option<Key>,
    pub(super) tried_reads: HashSet<String>,
    hold_unread: bool,
    all_clear: bool,
    was_waiting: bool,
    pub(super) drafts: HashMap<(String, String), super::reader::DecisionDraft>,
    pub(super) snooze: Option<String>,
    pub(super) custom_time: Option<Entity<InputState>>,
    left: Option<i64>,
    away: Option<(i64, i64)>,
    preferences: preferences::Preferences,
    narrow: bool,
    wake: Option<(i64, gpui::Task<()>)>,
}

impl Dashboard {
    pub(super) fn clear_drafts(&mut self, cleared: &[String]) {
        self.drafts.retain(|(id, _), _| !cleared.contains(id));
        if matches!(&self.mail_target,Some(LiveQueueKey::Inbox(id)) if cleared.contains(id)) {
            self.mail_target = None;
        }
        if self.snooze.as_ref().is_some_and(|id| cleared.contains(id)) {
            self.snooze = None;
            self.custom_time = None;
        }
    }

    fn switch(&mut self, inbox: bool) {
        self.preferences.touched |= inbox != self.inbox;
        self.inbox = inbox;
        self.review_tools = false;
        self.menu = None;
        self.pick = false;
        self.picked.clear();
        self.confirm_stop.clear();
        self.snooze = None;
        self.custom_time = None;
        if !inbox {
            self.tried_reads.clear();
            self.hold_unread = false;
        }
    }

    fn focus_message(&mut self, rows: &[Mail], id: &str) -> bool {
        self.switch(true);
        self.project = None;
        self.seen_folded = false;
        let target = LiveQueueKey::Inbox(id.to_owned());
        if let Some(row) = rows.iter().find(|m| m.targets.contains(&target)) {
            self.select_mail(row.key.clone(), row.group, Some(target), true);
            true
        } else {
            self.clear_mail();
            false
        }
    }

    fn select_mail(&mut self, key: Key, group: Group, target: Option<LiveQueueKey>, open: bool) {
        self.held_news = (group == Group::News).then(|| key.clone());
        self.was_waiting = group == Group::Waiting;
        self.all_clear = false;
        self.mail_key = Some(key);
        self.mail_target = target;
        self.mail_open = open;
        self.reveal_mail = open;
        self.tried_reads.clear();
        self.hold_unread = false;
        self.menu = None;
        self.snooze = None;
        self.custom_time = None;
    }

    fn clear_mail(&mut self) {
        self.mail_key = None;
        self.mail_target = None;
        self.mail_open = false;
        self.held_news = None;
        self.tried_reads.clear();
        self.hold_unread = false;
        self.was_waiting = false;
        self.all_clear = false;
        self.menu = None;
        self.snooze = None;
        self.custom_time = None;
    }

    fn presence(&mut self, visible: bool, now: i64) {
        if !visible {
            self.left.get_or_insert(now);
        } else if let Some(left) = self.left.take()
            && now.saturating_sub(left) >= 15 * 60_000
        {
            self.away = Some((left, now));
        }
    }
}

impl Workbench {
    pub(crate) fn inbox_undo_enabled(&self) -> bool {
        self.page == Page::Overview && !self.pages.overview.live.dashboard.review_tools
    }

    fn inbox_undo_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (id, title, later) = self.live_inbox.undoable_inbox_change()?;
        let t = self.theme;
        let id = id.to_owned();
        let label = if later {
            t.tr("Snoozing", "即将移至稍后")
        } else {
            t.tr("Sending reply", "即将发送回复")
        };
        Some(
            row()
                .flex_none()
                .gap(px(10.))
                .px(px(14.))
                .py(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .child(icon("Clock01Icon", 14., t.c("icon-default")))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-primary"))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{label} · {title}")),
                )
                .child(
                    action_btn(
                        "ov-cancel-pending",
                        Some("ArrowTurnBackwardIcon"),
                        t.tr("Undo", "撤销"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.live_inbox.undo_inbox_change(&id) {
                            this.live_inbox.focus_item_id = Some(id.clone());
                            this.focus.focus(window, cx);
                            cx.notify();
                        }
                    })),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn reset_overview_connection(&mut self) {
        self.pages.overview.live = Default::default();
        self.pages.overview.batch_selected.clear();
        self.pages.overview.visible.clear();
        self.pages.overview.drawer_open = false;
    }

    pub(crate) fn overview_presence(&mut self, visible: bool) {
        if self.page == Page::Overview && !self.live_tasks.visible && self.live.is_some() {
            self.pages
                .overview
                .live
                .dashboard
                .presence(visible, now_millis());
        }
    }

    pub(crate) fn leave_overview(&mut self) {
        let ui = &mut self.pages.overview.live.dashboard;
        ui.menu = None;
        ui.confirm_stop.clear();
        ui.pick = false;
        ui.picked.clear();
        ui.visited.clear();
        ui.tried_reads.clear();
        ui.hold_unread = false;
        ui.review_tools = false;
        ui.left = None;
        ui.wake = None;
        ui.viewer = None;
        self.pages.overview.batch_selected.clear();
        self.pages.overview.drawer_open = false;
    }

    pub(super) fn overview_return_bar(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        row().flex_none().h(px(36.)).px(px(12.)).child(
            action_btn(
                "overview-back",
                Some("ArrowLeft01Icon"),
                t.tr("Back to Overview", "返回总览"),
                false,
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.pages.overview.live.dashboard.switch(false);
                this.pages.overview.batch_selected.clear();
                this.pages.overview.drawer_open = false;
                this.focus.focus(window, cx);
                cx.notify();
            })),
        )
    }

    fn switch_dashboard(&mut self, inbox: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.overview.live.dashboard.switch(inbox);
        self.pages.overview.batch_selected.clear();
        self.pages.overview.drawer_open = false;
        self.pages.overview.live.selected = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn overview_viewer_id(&self) -> Option<&str> {
        if self.page == Page::Overview && !self.live_tasks.visible {
            self.pages.overview.live.dashboard.viewer.as_deref()
        } else {
            None
        }
    }

    pub(super) fn sync_overview_viewer(&mut self, model: Option<&Model>, cx: &mut Context<Self>) {
        let ui = &mut self.pages.overview.live.dashboard;
        let next = match &ui.selected {
            Some(key @ Key::Session(id))
                if !ui.inbox && !ui.pick && model.is_some_and(|m| m.work.contains_key(key)) =>
            {
                Some(id.as_str())
            }
            _ => None,
        };
        if ui.viewer.as_deref() != next {
            ui.viewer = next.map(str::to_owned);
            self.sync_live_sessions(cx);
            if self.overview_viewer_id().is_some() {
                self.ensure_live_artifacts_loaded(cx);
            }
        }
    }

    fn schedule_dashboard_wake(&mut self, now: i64, cx: &mut Context<Self>) {
        // A snooze can expire while the host is idle. Relative labels also age every minute.
        let due = self
            .live_inbox
            .visible_items()
            .filter(|i| i.is_deferred(now))
            .filter_map(|i| i.later_at)
            .chain(
                self.live_inbox
                    .removed_sender
                    .as_ref()
                    .map(|(_, until)| *until),
            )
            .filter(|at| *at > now)
            .fold(now + 60_000, i64::min);
        let ui = &mut self.pages.overview.live.dashboard;
        if ui
            .wake
            .as_ref()
            .is_some_and(|(at, _)| *at > now && *at <= due)
        {
            return;
        }
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis((due - now) as u64))
                .await;
            let _ = weak.update(cx, |_, cx| cx.notify());
        });
        ui.wake = Some((due, task));
    }

    pub(super) fn render_dashboard(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let now = now_millis();
        if window.is_window_active() {
            self.schedule_dashboard_wake(now, cx);
        }
        let model = Rc::new(Model::build(self, now));
        let narrow = width < 790. * t.ui_scale().max(1.);
        let ui = &mut self.pages.overview.live.dashboard;
        ui.narrow = narrow;
        ui.picked.retain(|k| model.work.contains_key(k));
        if !model.kinds().contains(&ui.kind) {
            ui.kind = Kind::All;
        }
        if ui
            .project
            .as_ref()
            .is_some_and(|p| !model.mail.iter().any(|m| &m.project.path == p))
            && self.live_inbox.loaded()
        {
            ui.project = None;
        }
        if let Some(id) = self.live_inbox.focus_item_id.as_ref() {
            if ui.focus_message(&model.mail, id) {
                self.live_inbox.focus_item_id = None;
            } else if self.live_inbox.loaded()
                && !self.live_inbox.loading()
                && self.live_inbox.error().is_none()
            {
                self.live_inbox.focus_item_id = None;
                self.notice(
                    t.tr("Message no longer available.", "这条消息已不可用。"),
                    cx,
                );
            }
        }
        let state = &mut self.pages.overview;
        state.batch_selected.clear();
        state.visible.clear();
        state.live.visible.clear();
        state.live.selected = None;
        let inbox = state.live.dashboard.inbox;
        self.sync_overview_viewer(Some(&model), cx);
        self.sync_overview_layout(cx);
        if !inbox {
            self.sync_overview_plugin_cards(cx);
            self.prepare_overview_inspector(&model, window, cx);
        }
        let top = self.dashboard_bar(&model, width, cx);
        let menu = self.dashboard_menu(&model, width, height, cx);
        let mut root = col()
            .relative()
            .w(px(width.max(0.)))
            .h(px(height.max(0.)))
            .bg(t.c("bg-app"))
            .overflow_hidden()
            .child(top)
            .children(self.render_live_status_banner(cx));
        if self.live_inbox.loading() && !self.live_inbox.loaded() {
            root = root.child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(super::super::refresh_mark(true, t))
                    .child(t.tr("Loading messages…", "正在读取消息…")),
            );
        }
        let body = if inbox {
            self.dashboard_inbox(model.clone(), width, now, window, cx)
        } else {
            self.dashboard_work(model.clone(), width, now, cx)
        };
        root.child(body)
            .children(self.inbox_undo_bar(cx))
            .children(menu)
            .children(self.overview_stop_dialog(&model, cx))
            .children(self.render_reminder_modal(window, cx))
            .children(self.render_reminder_undo_toast(window, cx))
            .into_any_element()
    }

    fn toggle_dashboard_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let ui = &mut self.pages.overview.live.dashboard;
        ui.menu = (ui.menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    fn dashboard_bar(&self, model: &Model, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let ui = &self.pages.overview.live.dashboard;
        let (waiting, unread) = self.sidebar_overview_counts();
        let count = model
            .mail
            .iter()
            .filter(|m| m.group == Group::Waiting)
            .count();
        let badge = if self.live_inbox.loaded() {
            count
        } else {
            waiting
        };
        let tabs = seg_track(t)
            .flex_none()
            .child(
                seg_btn(
                    "ov-tab-overview",
                    t.tr("Overview", "总览"),
                    None,
                    !ui.inbox,
                    t,
                )
                .on_click(
                    cx.listener(|this, _, window, cx| this.switch_dashboard(false, window, cx)),
                ),
            )
            .child(
                seg_btn(
                    "ov-tab-inbox",
                    t.tr("Inbox", "收件箱"),
                    (badge > 0).then_some(badge),
                    ui.inbox,
                    t,
                )
                .when(
                    badge == 0
                        && (unread > 0
                            || model
                                .mail
                                .iter()
                                .any(|m| m.group == Group::News && m.unread)),
                    |el| el.child(status_dot(t.c("attention-dot"), 6.)),
                )
                .on_click(
                    cx.listener(|this, _, window, cx| this.switch_dashboard(true, window, cx)),
                ),
            );
        let mut tools = row().flex_wrap().gap(px(6.)).min_w_0();
        if ui.inbox && !model.mail.is_empty() {
            let label = ui
                .project
                .as_ref()
                .and_then(|path| model.mail.iter().find(|m| &m.project.path == path))
                .map(|m| m.project.name.as_str())
                .unwrap_or_else(|| t.tr("All projects", "全部项目"));
            tools =
                tools.child(
                    row()
                        .id("ov-projects")
                        .rounded(px(6.))
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(t.c("text-primary"))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(div().max_w(px(154.)).truncate().child(label.to_owned()))
                        .child(icon("ArrowDown01Icon", 13., t.c("icon-default")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_dashboard_menu(Menu::Projects, cx)
                        })),
                );
        } else if !ui.inbox {
            let kinds = model.kinds();
            if kinds.len() > 1 && (width / t.ui_scale()) < 360. + kinds.len() as f32 * 104. {
                tools = tools.child(
                    action_btn(
                        "ov-filter-menu",
                        Some("ArrowDown01Icon"),
                        ui.kind.label(t),
                        false,
                        t,
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.toggle_dashboard_menu(Menu::Filters, cx)),
                    ),
                );
            } else if kinds.len() > 1 {
                for (ix, kind) in kinds.into_iter().enumerate() {
                    tools = tools.child(self.kind_button(kind, ix, model.count(kind), cx));
                }
            }
            if !model.work.is_empty() || ui.pick {
                tools = tools.child(
                    action_btn(
                        "ov-pick",
                        None,
                        if ui.pick {
                            t.tr("Cancel", "取消")
                        } else {
                            t.tr("Select", "选择")
                        },
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ui = &mut this.pages.overview.live.dashboard;
                        ui.pick = !ui.pick;
                        ui.picked.clear();
                        ui.selected = None;
                        ui.step = None;
                        cx.notify();
                    })),
                );
            }
        }
        tools = tools.child(
            row()
                .id("ov-tools")
                .size(px(28.))
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .child(icon("MoreHorizontalIcon", 16., t.c("icon-default")))
                .on_click(
                    cx.listener(|this, _, _, cx| this.toggle_dashboard_menu(Menu::Tools, cx)),
                ),
        );
        row()
            .flex_none()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .py(px(9.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(tabs)
            .child(tools)
    }

    fn kind_button(
        &self,
        kind: Kind,
        ix: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        chip_btn(
            ("ov-kind", ix),
            format!("{}  {count}", kind.label(t)),
            self.pages.overview.live.dashboard.kind == kind,
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let ui = &mut this.pages.overview.live.dashboard;
            ui.kind = kind;
            ui.menu = None;
            ui.work_rows = Default::default();
            cx.notify();
        }))
    }
    fn dashboard_menu(
        &self,
        model: &Model,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ui = &self.pages.overview.live.dashboard;
        let menu = ui.menu?;
        let t = self.theme;
        let mut items = col().gap(px(5.)).p(px(6.));
        match menu {
            Menu::Projects => {
                let options = std::iter::once((
                    None,
                    t.tr("All projects", "全部项目").to_owned(),
                    model.mail.len(),
                ))
                .chain(
                    model
                        .projects()
                        .into_iter()
                        .map(|(p, n)| (Some(p.path.clone()), p.name.clone(), n)),
                );
                for (ix, (path, name, count)) in options.enumerate() {
                    let on = path == ui.project;
                    items = items.child(
                        row()
                            .id(("ov-project", ix))
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .child(
                                div()
                                    .text_color(t.c("text-tertiary"))
                                    .child(count.to_string()),
                            )
                            .when(on, |el| {
                                el.child(icon("Tick02Icon", 14., t.c("text-primary")))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let ui = &mut this.pages.overview.live.dashboard;
                                ui.project = path.clone();
                                ui.clear_mail();
                                ui.mail_rows = Default::default();
                                cx.notify();
                            })),
                    );
                }
            }
            Menu::Filters => {
                for (ix, kind) in model.kinds().into_iter().enumerate() {
                    items = items.child(self.kind_button(kind, ix, model.count(kind), cx));
                }
            }
            Menu::Tools => {
                items =
                    items
                        .child(
                            action_btn(
                                "ov-refresh",
                                Some("RefreshIcon"),
                                t.tr("Refresh", "刷新"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.overview.live.dashboard.menu = None;
                                this.refresh_live_overview_sources(cx);
                            })),
                        )
                        .child(
                            action_btn(
                                "ov-all-tasks",
                                Some("Layers01Icon"),
                                t.tr("Tasks", "需求列表"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| this.open_live_tasks(None, window, cx),
                            )),
                        );
                for (ix, (tab, label)) in [
                    (OverviewTab::Review, t.tr("Batch review", "批量评审")),
                    (
                        OverviewTab::Panorama,
                        t.tr("Activity & reminders", "动态和提醒"),
                    ),
                    (OverviewTab::Done, t.tr("Review history", "评审历史")),
                ]
                .into_iter()
                .enumerate()
                {
                    items = items.child(
                        action_btn(("ov-review-tools", ix), None, label, false, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                let ov = &mut this.pages.overview;
                                ov.live.dashboard.review_tools = true;
                                ov.live.dashboard.menu = None;
                                ov.tab = Some(tab);
                                ov.live.filter = LiveFilter::All;
                                ov.drawer_open = false;
                                this.focus.focus(window, cx);
                                cx.notify();
                            }),
                        ),
                    );
                }
            }
            Menu::Sender => {
                let mail = model
                    .mail
                    .iter()
                    .find(|m| Some(&m.key) == ui.mail_key.as_ref())?;
                let item = match &ui.mail_target {
                    Some(LiveQueueKey::Inbox(id)) => self.live_inbox.item(id)?,
                    _ => self.live_inbox.item(mail.messages().next()?)?,
                };
                let id = item.id.clone();
                let sender = item.sender();
                let muted = self.live_inbox.is_muted(&sender);
                items = items.child(
                    action_btn(
                        "ov-sender-unread",
                        Some("Mail01Icon"),
                        t.tr("Mark unread", "标为未读"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = &mut this.pages.overview.live.dashboard;
                        ui.menu = None;
                        this.mark_overview_message(id.clone(), true, cx);
                        cx.notify();
                    })),
                );
                for (ix, (action, label)) in [
                    (
                        crate::inbox_live::SenderAction::Mute(!muted),
                        if muted {
                            t.tr("Unmute", "恢复提醒")
                        } else {
                            t.tr("Mute sender", "不再提醒")
                        },
                    ),
                    (
                        crate::inbox_live::SenderAction::Remove,
                        t.tr("Remove from Inbox", "从收件箱移除"),
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let sender = sender.clone();
                    items = items.child(
                        action_btn(("ov-sender-action", ix), None, label, false, t)
                            .when(
                                self.live_inbox.bulk_busy() || !self.services_ready(),
                                |el| el.opacity(0.45),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages.overview.live.dashboard.menu = None;
                                this.update_inbox_sender(sender.clone(), action.clone(), cx);
                                cx.notify();
                            })),
                    );
                }
            }
        }
        let top = if menu == Menu::Sender {
            94.
        } else if width < 460. {
            85.
        } else {
            46.
        };
        Some(
            div()
                .id("ov-menu")
                .absolute()
                .right(px(12.))
                .top(px(top))
                .w(px((width - 24.).clamp(120., 250.)))
                .max_h(px((height - top - 8.).max(55.)))
                .rounded(px(9.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .shadow(crate::pages::kit::card_shadow(t))
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.pages.overview.live.dashboard.menu = None;
                    cx.notify();
                }))
                .overflow_y_scrollbar()
                .child(items)
                .into_any_element(),
        )
    }

    // Return None only when the existing reader can safely handle the keystroke.
    pub(super) fn dashboard_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let matches = |name| matches_binding(&event.keystroke, name);
        let focused = self.focus.is_focused(window);
        if !focused
            && !self.pages.overview.live.dashboard.inbox
            && let Some(handled) = self.inspector_key(event, window, cx)
        {
            return Some(handled);
        }
        let ui = &mut self.pages.overview.live.dashboard;
        if !ui.confirm_stop.is_empty() {
            if matches("Esc") {
                ui.confirm_stop.clear();
                cx.notify();
            }
            return Some(true);
        }
        if matches("Esc") && ui.menu.take().is_some() {
            cx.notify();
            return Some(true);
        }
        if !focused {
            if ui.inbox
                && ui.drafts.values().any(|d| {
                    d.input
                        .as_ref()
                        .is_some_and(|e| e.read(cx).focus_handle(cx).is_focused(window))
                })
            {
                if matches("Mod+Enter")
                    && !event.is_held
                    && !ui
                        .drafts
                        .values()
                        .any(|d| d.input.as_ref().is_some_and(|e| e.read(cx).is_composing()))
                    && let Some(LiveQueueKey::Inbox(id)) = self.pages.overview.live.selected.clone()
                {
                    self.submit_live_inbox_primary(&id, window, cx);
                    return Some(true);
                }
                return Some(false);
            }
            return if ui.inbox { None } else { Some(false) };
        }
        if matches("Esc") {
            if self.pages.overview.drawer_open {
                self.pages.overview.drawer_open = false;
            } else if ui.snooze.take().is_some() {
                ui.custom_time = None;
            } else if ui.pick {
                ui.pick = false;
                ui.picked.clear();
            } else if !ui.inbox && ui.selected.take().is_some() {
                ui.step = None;
            } else if ui.inbox && ui.narrow && ui.mail_open {
                ui.clear_mail();
            } else {
                return Some(false);
            }
            cx.notify();
            return Some(true);
        }
        let down = matches("Down") || matches("J");
        if down || matches("Up") || matches("K") {
            if ui.inbox {
                let keys = ui
                    .mail_rows
                    .keys
                    .iter()
                    .filter_map(|a| {
                        if let Anchor::Message(k) = a {
                            Some(k)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                if let Some(next) = adjacent(&keys, ui.mail_key.as_ref(), down) {
                    let key = next.clone();
                    let open = ui.mail_open;
                    let model = Model::build(self, now_millis());
                    if let Some(m) = model.mail.iter().find(|m| m.key == key) {
                        let ui = &mut self.pages.overview.live.dashboard;
                        ui.select_mail(key.clone(), m.group, None, open);
                        ui.mail_rows.reveal(&Anchor::Message(key));
                        self.pages.overview.drawer_open = false;
                    }
                }
            } else if !ui.pick {
                let keys = ui
                    .work_rows
                    .keys
                    .iter()
                    .filter_map(|a| {
                        if let Anchor::Work(k) = a {
                            Some(k)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                if let Some(next) = adjacent(&keys, ui.selected.as_ref(), down) {
                    let key = next.clone();
                    if ui.selected.as_ref() != Some(&key) {
                        ui.work_rows.reveal(&Anchor::Work(key.clone()));
                        self.choose_work(key, None, window, cx);
                    }
                }
            }
            cx.notify();
            return Some(true);
        }
        if ui.inbox {
            if matches("Enter") && ui.narrow && !ui.mail_open && ui.mail_key.is_some() {
                ui.mail_open = true;
                cx.notify();
                return Some(true);
            }
            if ui.narrow && !ui.mail_open {
                return Some(false);
            }
            if let Some(LiveQueueKey::Inbox(id)) = &self.pages.overview.live.selected
                && let Some(item) = self.live_inbox.item(id)
                && item.status == crate::inbox_live::InboxStatus::Done
                && !matches("E")
                && !matches("I")
                && !matches("Mod+Enter")
                && !matches("R")
                && !matches("/")
            {
                return Some(false);
            }
            return None;
        }
        if let Some(key) = ui.selected.clone()
            && (matches("E") || matches("Enter"))
            && !event.is_held
        {
            self.open_dashboard_work(&key, window, cx);
            return Some(true);
        }
        Some(false)
    }
}

fn adjacent<'a>(keys: &[&'a Key], current: Option<&Key>, down: bool) -> Option<&'a Key> {
    let index = current.and_then(|k| keys.iter().position(|v| *v == k));
    let ix = match index {
        Some(i) if down => (i + 1).min(keys.len().saturating_sub(1)),
        Some(i) => i.saturating_sub(1),
        None => 0,
    };
    keys.get(ix).copied()
}
