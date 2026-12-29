use super::*;
use crate::inbox_live::{InboxStatus, SenderAction};
use gpui_component::scroll::ScrollableElement as _;

#[derive(Clone)]
enum Line {
    Head(Group, usize),
    Message(usize),
}

impl Dashboard {
    fn reconcile_mail(&mut self, rows: &[&Mail]) {
        if let Some(row) = rows.iter().find(|m| Some(&m.key) == self.mail_key.as_ref())
            && (!self.was_waiting || row.group == Group::Waiting)
        {
            self.was_waiting = row.group == Group::Waiting;
            if row.group != Group::News {
                self.held_news = None;
            }
            return;
        }
        let last_waiting = self.was_waiting;
        if self.mail_key.is_some() {
            self.clear_mail();
        }
        if last_waiting {
            if let Some(next) = rows.iter().find(|m| m.group == Group::Waiting) {
                self.select_mail(next.key.clone(), next.group, None, true);
            } else {
                self.all_clear = !self.narrow;
            }
        } else if !self.narrow
            && !self.all_clear
            && let Some(first) = rows.first()
        {
            self.select_mail(first.key.clone(), first.group, None, false);
        }
    }
}

impl Workbench {
    pub(super) fn dashboard_inbox(
        &mut self,
        model: Rc<Model>,
        width: f32,
        now: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ui = &mut self.pages.overview.live.dashboard;
        let rows = model.filtered_mail(ui.project.as_deref());
        if self.live_inbox.focus_item_id.is_none() {
            ui.reconcile_mail(&rows);
        }
        let selected = rows
            .iter()
            .copied()
            .find(|m| Some(&m.key) == ui.mail_key.as_ref());
        let show_reader = !ui.narrow || ui.mail_open && selected.is_some();
        let show_list = !ui.narrow || !show_reader;
        let mut body = row()
            .items_start()
            .min_h_0()
            .w_full()
            .flex_1()
            .overflow_hidden();
        let rail = if ui.narrow {
            width
        } else {
            (width * 0.34).clamp(286., 380.)
        };
        if show_list {
            let mut lines = Vec::new();
            let mut anchors = Vec::new();
            for group in [Group::Waiting, Group::News, Group::Seen] {
                let count = rows.iter().filter(|m| m.group == group).count();
                if count == 0 {
                    continue;
                }
                lines.push(Line::Head(group, count));
                anchors.push(Anchor::Group(group));
                if group == Group::Seen && ui.seen_folded {
                    continue;
                }
                for (ix, m) in model.mail.iter().enumerate().filter(|(_, m)| {
                    m.group == group && ui.project.as_ref().is_none_or(|p| p == &m.project.path)
                }) {
                    lines.push(Line::Message(ix));
                    anchors.push(Anchor::Message(m.key.clone()));
                }
            }
            let state = ui.mail_rows.prepare(anchors, rail);
            if let Some(m) = selected
                && ui.mail_open
                && ui.reveal_mail
            {
                ui.mail_rows.reveal(&Anchor::Message(m.key.clone()));
                ui.reveal_mail = false;
            }
            let view = model.clone();
            let empty = lines.is_empty();
            let list = gpui::list(
                state.clone(),
                cx.processor(move |this, ix: usize, _, cx| {
                    this.mail_line(&view, &lines[ix], ix, now, cx)
                }),
            )
            .size_full();
            let mut left = div()
                .relative()
                .h_full()
                .flex_none()
                .w(px(rail))
                .border_r_1()
                .border_color(t.c("border-subtle"));
            if empty && !show_reader {
                left = left.child(self.mail_empty(cx));
            } else {
                left = left
                    .child(list)
                    .child(scrollbar("ov-mail-scroll", &state, t));
            }
            body = body.child(left);
        }
        if show_reader {
            let reader_width = if show_list { width - rail } else { width };
            let reader = if let Some(mail) = selected {
                self.mail_reader(&model, mail, reader_width, now, window, cx)
            } else if self.pages.overview.live.dashboard.all_clear {
                self.all_clear_reader(&rows, cx)
            } else {
                self.mail_empty(cx).into_any_element()
            };
            body = body.child(
                col()
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .bg(t.c("bg-surface"))
                    .child(reader),
            );
        }
        let mut root = col().w_full().min_h_0().flex_1().child(body);
        if let Some((sender, until)) = self.live_inbox.removed_sender.clone()
            && until > now
        {
            root = root.child(
                row()
                    .flex_none()
                    .justify_center()
                    .gap(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .py(px(8.))
                    .text_size(px(12.5))
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Removed from Inbox", "已从收件箱移除"))
                    .child(
                        action_btn(
                            "ov-undo-sender",
                            Some("ArrowTurnBackwardIcon"),
                            t.tr("Undo", "撤销"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_inbox_sender(sender.clone(), SenderAction::Restore, cx)
                        })),
                    ),
            );
        }
        root.into_any_element()
    }

    fn mail_empty(&self, _cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let loading = self.live_inbox.loading();
        let failed = !self.services_ready() || self.live_inbox.error().is_some();
        let card = if failed {
            empty_card(
                "Alert02Icon",
                t.tr("Couldn’t load Inbox", "收件箱加载失败"),
                t.tr("Check the connection and retry.", "检查连接后重试。"),
                t,
            )
        } else if loading || !self.live_inbox.loaded() {
            empty_card(
                "Clock01Icon",
                t.tr("Loading messages…", "正在读取消息…"),
                t.tr("Checking for updates.", "正在检查更新。"),
                t,
            )
        } else {
            empty_card(
                "Mail01Icon",
                t.tr("No messages yet", "还没有消息"),
                t.tr(
                    "Decisions and summaries from your agents appear here.",
                    "智能体有事要你定，或者做完了给你发总结，都会到这里。",
                ),
                t,
            )
        };
        col()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .p(px(20.))
            .child(div().max_w(px(440.)).w_full().child(card))
    }

    fn all_clear_reader(&self, rows: &[&Mail], cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let next = rows
            .iter()
            .find(|m| m.group == Group::News && m.unread)
            .map(|m| m.key.clone());
        col()
            .flex_1()
            .items_center()
            .justify_center()
            .p(px(20.))
            .gap(px(12.))
            .child(empty_card(
                "CheckmarkCircle02Icon",
                t.tr("All caught up", "待办都处理完了"),
                if next.is_some() {
                    t.tr(
                        "There are still new messages to read.",
                        "还有新消息，看不看都不影响智能体干活。",
                    )
                } else {
                    t.tr(
                        "New requests will appear on the left.",
                        "智能体有事找你时，会出现在左边。",
                    )
                },
                t,
            ))
            .when_some(next, |el, key| {
                el.child(
                    action_btn(
                        "ov-next-news",
                        None,
                        t.tr("Read new messages", "看新消息"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages.overview.live.dashboard.select_mail(
                            key.clone(),
                            Group::News,
                            None,
                            true,
                        );
                        cx.notify();
                    })),
                )
            })
            .into_any_element()
    }

    fn mail_line(
        &self,
        model: &Model,
        line: &Line,
        ix: usize,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ui = &self.pages.overview.live.dashboard;
        match line {
            Line::Head(group, count) => {
                let mut head = row()
                    .h(px(39.))
                    .gap(px(7.))
                    .px(px(14.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if *group == Group::Waiting {
                        t.c("warning")
                    } else {
                        t.c("text-secondary")
                    })
                    .child(group.label(t))
                    .child(
                        div()
                            .text_color(t.c("text-tertiary"))
                            .child(count.to_string()),
                    );
                if *group == Group::Seen {
                    return head
                        .id("ov-seen")
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(icon(
                            if ui.seen_folded {
                                "ArrowRight01Icon"
                            } else {
                                "ArrowDown01Icon"
                            },
                            12.,
                            t.c("icon-default"),
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let ui = &mut this.pages.overview.live.dashboard;
                            ui.seen_folded = !ui.seen_folded;
                            cx.notify();
                        }))
                        .into_any_element();
                }
                if *group == Group::News
                    && model
                        .filtered_mail(ui.project.as_deref())
                        .iter()
                        .any(|m| m.group == Group::News && m.unread)
                {
                    head = head.child(div().flex_1()).child(
                        row()
                            .id("ov-mark-news")
                            .cursor_pointer()
                            .h(px(25.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .child(t.tr("Mark all read", "全部已读"))
                            .on_click(cx.listener(|this, _, _, cx| this.mark_overview_news(cx))),
                    );
                }
                head.into_any_element()
            }
            Line::Message(i) => {
                let m = &model.mail[*i];
                let key = m.key.clone();
                let group = m.group;
                let active = ui.mail_key.as_ref() == Some(&key);
                let label = if let Some(at) = m.later {
                    format!(
                        "{} · {}",
                        t.tr("Later", "稍后"),
                        format_reminder_time(at, now, local_offset_at, t.zh)
                    )
                } else if m.muted {
                    t.tr("Muted", "已静音").to_owned()
                } else if m.at > 0 {
                    format_relative_ago(m.at, now, t.zh)
                } else {
                    String::new()
                };
                let source = if m.project.path.is_empty() || m.source == m.project.name {
                    m.source.clone()
                } else {
                    format!("{} · {}", m.source, m.project.name)
                };
                let mark = if m.later.is_some() {
                    "Clock01Icon"
                } else {
                    m.agent
                };
                let dot = if group == Group::Waiting {
                    t.c("warning")
                } else {
                    t.c("attention-dot")
                };
                div()
                    .w_full()
                    .px(px(7.))
                    .py(px(1.))
                    .child(
                        row()
                            .id(("ov-mail", ix))
                            .w_full()
                            .gap(px(9.))
                            .px(px(10.))
                            .py(px(12.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(active, |el| el.bg(t.c("bg-selected")))
                            .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                            .child(icon(mark, 17., agent_mark_color(mark, t)))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_size(px(13. * t.ui_scale()))
                                                    .font_weight(if m.unread {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(t.c("text-primary"))
                                                    .child(m.title.clone()),
                                            )
                                            .when(m.unread, |r| r.child(status_dot(dot, 6.))),
                                    )
                                    .child(
                                        row()
                                            .gap(px(5.))
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(
                                                div().min_w_0().flex_1().truncate().child(source),
                                            )
                                            .child(div().max_w(px(148.)).truncate().child(label)),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pages.overview.live.dashboard.select_mail(
                                    key.clone(),
                                    group,
                                    None,
                                    true,
                                );
                                this.pages.overview.drawer_open = false;
                                this.focus.focus(window, cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
        }
    }

    fn linked_mail_row(&self, id: &str, unread: bool) -> Option<usize> {
        let item = self.live_inbox.item(id)?;
        let row = self.session_index_by_key(&item.session_id)?;
        let s = &self.sessions[row];
        (s.session_available() && !s.live.changing() && s.unread != unread).then_some(row)
    }

    pub(in crate::pages::overview::live) fn mark_overview_message(
        &mut self,
        id: String,
        unread: bool,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.overview.live.dashboard;
        ui.hold_unread = unread;
        ui.tried_reads.insert(id.clone());
        if !ui.review_tools
            && let Some(row) = self.linked_mail_row(&id, unread)
        {
            self.toggle_session_unread(row, cx);
        }
        self.mark_live_inbox_read(id, unread, cx);
    }

    fn mark_overview_news(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        let ui = &mut self.pages.overview.live.dashboard;
        ui.hold_unread = false;
        ui.held_news = None;
        let project = ui.project.clone();
        let model = Model::build(self, now_millis());
        let mut sessions = HashSet::new();
        if project.is_none() {
            self.mark_all_live_inbox_read(cx);
        }
        for mail in model.filtered_mail(project.as_deref()) {
            if mail.group != Group::News || !mail.unread {
                continue;
            }
            if let Some(id) = mail.messages().next()
                && let Some(row) = self.linked_mail_row(id, false)
            {
                sessions.insert(row);
            }
            if project.is_some() {
                for id in mail.messages() {
                    self.mark_live_inbox_read(id.to_owned(), false, cx);
                }
            }
        }
        if !sessions.is_empty() {
            self.batch_mark_unread_sessions(&sessions.into_iter().collect::<Vec<_>>(), false, cx);
        }
        cx.notify();
    }

    fn mail_reader(
        &mut self,
        model: &Model,
        mail: &Mail,
        width: f32,
        now: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ui = &mut self.pages.overview.live.dashboard;
        let target = ui
            .mail_target
            .as_ref()
            .filter(|k| mail.targets.contains(k))
            .or_else(|| mail.targets.first())
            .cloned();
        ui.mail_target = target.clone();
        let narrow = ui.narrow;
        let compact = width < 680.;
        let current = target
            .as_ref()
            .and_then(|k| mail.targets.iter().position(|v| v == k))
            .unwrap_or_default();
        let total = mail.targets.len();
        let mut head = row()
            .flex_none()
            .gap(px(7.))
            .px(px(12.))
            .h(px(46.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(12.5))
            .text_color(t.c("text-secondary"));
        if narrow {
            head = head.child(
                action_btn(
                    "ov-mail-back",
                    Some("ArrowLeft01Icon"),
                    t.tr("Back", "返回"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pages.overview.live.dashboard.clear_mail();
                    this.pages.overview.drawer_open = false;
                    this.focus.focus(window, cx);
                    cx.notify();
                })),
            );
        }
        head = head.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(mail.source.clone()),
        );
        if total > 1 {
            head = head.child(
                div()
                    .text_size(px(11.5))
                    .child(format!("{} / {total}", current + 1)),
            );
            for (ix, (name, idx)) in [
                ("ArrowLeft01Icon", current.checked_sub(1)),
                (
                    "ArrowRight01Icon",
                    (current + 1 < total).then_some(current + 1),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let next = idx.and_then(|i| mail.targets.get(i)).cloned();
                head = head.child(
                    row()
                        .id(("ov-message-page", ix))
                        .size(px(26.))
                        .rounded(px(6.))
                        .justify_center()
                        .child(icon(name, 14., t.c("icon-default")))
                        .when(next.is_none(), |el| el.opacity(0.35))
                        .when_some(next, |el, key| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pages.overview.live.dashboard.mail_target =
                                        Some(key.clone());
                                    this.pages.overview.live.dashboard.snooze = None;
                                    this.pages.overview.live.dashboard.custom_time = None;
                                    this.pages.overview.drawer_open = false;
                                    this.focus.focus(window, cx);
                                    cx.notify();
                                }))
                        }),
                );
            }
        }
        if matches!(target, Some(LiveQueueKey::Inbox(_))) {
            head = head.child(
                row()
                    .id("ov-sender-menu")
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon("MoreHorizontalIcon", 15., t.c("icon-default")))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.toggle_dashboard_menu(Menu::Sender, cx)),
                    ),
            );
        }
        if window.is_window_active()
            && window.is_visible()
            && self.overlay.is_none()
            && self.services_ready()
            && !self.pages.overview.live.dashboard.hold_unread
        {
            let mut fresh = Vec::new();
            for id in mail.messages() {
                if self.live_inbox.item(id).is_some_and(|item| item.unread)
                    && self
                        .pages
                        .overview
                        .live
                        .dashboard
                        .tried_reads
                        .insert(id.to_owned())
                {
                    fresh.push(id.to_owned());
                }
            }
            if !fresh.is_empty()
                && let Some(id) = mail.messages().next()
                && let Some(row) = self.linked_mail_row(id, false)
            {
                self.toggle_session_unread(row, cx);
            }
            for id in fresh {
                self.mark_live_inbox_read(id, false, cx);
            }
        }
        let drawer = self.pages.overview.drawer_open;
        self.pages.overview.live.selected = target.clone();
        let stage = match &target {
            Some(LiveQueueKey::Permission(key)) => {
                model.permissions.iter().find(|p| &p.key == key).map(|p| {
                    self.pages.overview.visible = vec![key.clone()];
                    self.pages.overview.selected_idx = 0;
                    self.render_review_stage(p, drawer, drawer, compact, cx)
                })
            }
            Some(LiveQueueKey::Reminder(id)) => {
                self.live_reminders.reminder(id).cloned().map(|rem| {
                    self.ensure_reminder_last_reply(&rem.session_id, cx);
                    self.render_live_reminder_stage(&rem, now, compact, cx)
                })
            }
            Some(LiveQueueKey::Task(id)) => self
                .collect_live_running_tasks()
                .into_iter()
                .find(|v| v.id == *id)
                .map(|task| self.render_live_task_stage(&task, drawer, drawer, compact, cx)),
            Some(LiveQueueKey::Bot(id)) => model
                .bots
                .iter()
                .find(|v| v.key == *id)
                .map(|att| self.render_live_bot_attention_stage(att, compact, cx)),
            Some(LiveQueueKey::Routine(id)) => model
                .routines
                .iter()
                .find(|v| v.key == *id)
                .map(|rt| self.render_live_routine_attention_stage(rt, compact, cx)),
            Some(LiveQueueKey::Inbox(id)) => self.live_inbox.item(id).cloned().map(|item| {
                self.ensure_live_inbox_input(&item.id, item.view_mode(), window, cx);
                if item.status == InboxStatus::Open {
                    self.ensure_decision_inputs(&item, window, cx);
                }
                self.render_live_inbox_stage(&item, now, drawer, drawer, compact, cx)
            }),
            None => None,
        };
        let stage = stage.unwrap_or_else(|| self.mail_fallback(mail, target.as_ref(), cx));
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(head)
            .child(stage)
            .into_any_element()
    }
    fn mail_fallback(
        &self,
        mail: &Mail,
        target: Option<&LiveQueueKey>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let key = mail.key.clone();
        let delivery = target.and_then(|v| match v {
            LiveQueueKey::Bot(s) => s.strip_prefix("delivery:").map(str::to_owned),
            _ => None,
        });
        let mut content = col()
            .gap(px(12.))
            .p(px(22.))
            .text_color(t.c("text-primary"))
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(mail.title.clone()),
            );
        if let Some(bot) = delivery {
            content = content.child(
                action_btn(
                    "ov-bot-delivery",
                    Some("ArrowUpRight01Icon"),
                    t.tr("Review changes", "查看改动"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_space_section(
                        &bot,
                        crate::bots_live::space::SpaceSection::Tasks,
                        window,
                        cx,
                    );
                })),
            );
        } else {
            if let Key::Session(id) = &mail.key
                && let Some(ix) = self.session_index_by_key(id)
            {
                let s = &self.sessions[ix];
                if s.live.error.is_some() {
                    content = content
                        .child(div().text_color(t.c("danger")).child(
                            t.tr("Couldn’t load request details.", "暂时无法读取请求详情。"),
                        ))
                        .child(
                            action_btn(
                                "ov-retry-request",
                                Some("RefreshIcon"),
                                t.tr("Retry", "重试"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.retry_live(ix, window, cx),
                            )),
                        );
                } else if s.waiting && !s.live.current() {
                    content = content.child(
                        row()
                            .gap(px(7.))
                            .child(super::super::super::refresh_mark(true, t))
                            .child(t.tr("Loading request…", "正在读取请求…")),
                    );
                }
            }
            let label = match &key {
                Key::Task(_) => t.tr("Open task", "打开需求"),
                Key::Routine(_) => t.tr("Open routine", "打开定时任务"),
                Key::Bot(_) => t.tr("Open Bot", "打开 Bot"),
                _ => t.tr("Open session", "打开会话"),
            };
            content = content.child(
                action_btn(
                    "ov-open-request",
                    Some("ArrowUpRight01Icon"),
                    label,
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_dashboard_work(&key, window, cx)
                })),
            );
        }
        div()
            .id("ov-request-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, group: Group) -> Mail {
        Mail {
            key: Key::Session(id.to_string()),
            group,
            title: id.to_string(),
            source: "Agent".into(),
            project: model::Project {
                path: "a".into(),
                name: "A".into(),
            },
            agent: "Layers01Icon",
            at: 42,
            unread: false,
            muted: false,
            later: None,
            targets: vec![LiveQueueKey::Inbox(id.to_owned())],
        }
    }

    #[test]
    fn sidebar_focus_waits_for_exact_message_and_opens_nested_history_on_narrow_screens() {
        let mut ui = Dashboard {
            narrow: true,
            seen_folded: true,
            project: Some("b".into()),
            ..Dashboard::default()
        };
        let mut first = row("first", Group::Seen);
        assert!(!ui.focus_message(std::slice::from_ref(&first), "item"));
        assert!(ui.inbox && ui.mail_key.is_none());
        first.targets.push(LiveQueueKey::Inbox("item".into()));
        assert!(ui.focus_message(std::slice::from_ref(&first), "item"));
        assert!(ui.mail_open && !ui.seen_folded && ui.project.is_none());
        assert_eq!(ui.mail_key.as_ref(), Some(&first.key));
        assert!(matches!(&ui.mail_target, Some(LiveQueueKey::Inbox(id)) if id=="item"));
    }

    #[test]
    fn waiting_auto_advances_then_stops_at_all_clear_without_reading_news() {
        let mut ui = Dashboard::default();
        let mut first = row("first", Group::Waiting);
        let second = row("second", Group::Waiting);
        ui.reconcile_mail(&[&first, &second]);
        assert_eq!(ui.mail_key.as_ref(), Some(&first.key));
        first.group = Group::News;
        ui.reconcile_mail(&[&second, &first]);
        assert_eq!(ui.mail_key.as_ref(), Some(&second.key));
        ui.reconcile_mail(&[&first]);
        assert!(ui.mail_key.is_none() && ui.all_clear);
    }
}
