use super::super::facts::OverviewOpenTarget;
use super::*;

impl Workbench {
    pub(in crate::pages::overview::live) fn choose_work(
        &mut self,
        key: Key,
        step: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.overview.live.dashboard;
        self.focus.focus(window, cx);
        if ui.pick {
            if !ui.picked.remove(&key) {
                ui.picked.insert(key);
            }
            cx.notify();
            return;
        }
        if ui.selected.as_ref() == Some(&key) && step.is_none() {
            ui.selected = None;
            ui.step = None;
            cx.notify();
            return;
        }
        if ui.selected.as_ref() != Some(&key) {
            ui.prompt_open = false;
        }
        ui.selected = Some(key.clone());
        ui.step = step;
        if let Key::Routine(id) = &key {
            self.ensure_live_routine_runs_loaded(id, cx);
        }
        let model = Model::build(self, now_millis());
        if let Some(w) = model.work.get(&key) {
            if w.phase == Phase::Done || w.unread {
                self.pages
                    .overview
                    .live
                    .dashboard
                    .visited
                    .insert(key.clone());
            }
            if w.unread && window.is_window_active() {
                for id in &w.messages {
                    if self
                        .live_inbox
                        .item(id)
                        .is_some_and(|i| i.unread && !i.is_deferred(now_millis()))
                    {
                        self.mark_live_inbox_read(id.clone(), false, cx);
                    }
                }
                match &key {
                    Key::Task(id) => self.mark_live_task_read_if_unread(id, cx),
                    Key::Routine(id) => self.mark_live_routine_seen(id, cx),
                    Key::Session(sid) => {
                        if let Some(i) = self.session_index_by_key(sid)
                            && self.sessions[i].unread
                            && !self.sessions[i].live.changing()
                        {
                            self.toggle_session_unread(i, cx);
                        }
                    }
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    pub(super) fn open_dashboard_work(
        &mut self,
        key: &Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            Key::Task(id) => self.open_live_tasks(Some(id.clone()), window, cx),
            Key::Routine(id) => {
                let bot_id = self
                    .live_routines
                    .routines
                    .iter()
                    .find(|r| &r.id == id)
                    .and_then(|r| r.bot_id.clone());
                self.open_overview_target(
                    OverviewOpenTarget::RoutineDetail {
                        routine_id: id.clone(),
                        bot_id,
                    },
                    window,
                    cx,
                );
            }
            Key::Session(sid) => {
                if let Some(ix) = self.session_index_by_key(sid) {
                    self.open_overview_session_row(ix, window, cx);
                } else if let Some(req) = self
                    .live_bots
                    .requests
                    .iter()
                    .find(|r| r.session_id.as_ref() == Some(sid))
                {
                    self.open_overview_target(
                        OverviewOpenTarget::BotWork {
                            bot_id: req.bot_id.clone(),
                            session_id: Some(sid.clone()),
                        },
                        window,
                        cx,
                    );
                } else if !self.open_linked_session(sid, window, cx) {
                    self.open_inbox_session(sid, window, cx);
                }
            }
            Key::Bot(id) => self.open_overview_target(
                OverviewOpenTarget::BotChat {
                    bot_id: id.clone(),
                    chat_id: None,
                },
                window,
                cx,
            ),
            Key::Sender(sender) => {
                let item = self
                    .live_inbox
                    .visible_items()
                    .filter(|i| &i.sender() == sender)
                    .max_by_key(|i| i.created_at)
                    .cloned();
                if let Some(item) = item {
                    self.open_overview_inbox_item(&item, window, cx);
                }
            }
        }
    }

    pub(super) fn overview_work_actions(&self, w: &Work, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let label = match w.kind {
            Kind::Flow => t.tr("Open task", "打开需求"),
            Kind::Routine => t.tr("Open routine", "打开定时任务"),
            _ => t.tr("Open session", "打开会话"),
        };
        let key = w.key.clone();
        let mut buttons = row()
            .flex_none()
            .flex_wrap()
            .gap(px(8.))
            .p(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                action_btn(
                    "ov-open-work",
                    Some("ArrowUpRight01Icon"),
                    label,
                    w.phase != Phase::Wait,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_dashboard_work(&key, window, cx)
                })),
            );
        if w.stop || w.archive {
            let key = w.key.clone();
            let stop = w.stop;
            buttons = buttons.child(
                action_btn(
                    "ov-work-action",
                    Some(if stop {
                        "StopCircleIcon"
                    } else {
                        "Archive01Icon"
                    }),
                    if stop {
                        t.tr("Stop", "停止")
                    } else {
                        t.tr("Archive", "归档")
                    },
                    false,
                    t,
                )
                .when(!self.services_ready(), |el| el.opacity(0.45))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.stage_work_actions(vec![key.clone()], stop, window, cx)
                })),
            );
        }
        if let Key::Session(id) = &w.key
            && let Some(idx) = self.session_index_by_key(id)
        {
            let s = &self.sessions[idx];
            if s.host_info.interruption.is_some()
                && !s.subagent_read_only()
                && s.live.source.origin.as_deref() != Some("bot_work")
            {
                let sid = id.clone();
                buttons = buttons.child(
                    action_btn("ov-resume", None, t.tr("Continue", "继续"), false, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            if let Some(ix) = this.session_index_by_key(&sid) {
                                this.open_session(ix, window, cx);
                                if this.page == Page::Chat && this.active == ix {
                                    this.confirm_overview_recovery(ix, cx);
                                }
                            }
                        }),
                    ),
                );
            }
            if w.archive {
                let sid = id.clone();
                buttons = buttons.child(
                    action_btn(
                        "ov-delete-session",
                        None,
                        t.tr("Delete…", "删除…"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(ix) = this.session_index_by_key(&sid) {
                            this.request_delete_sessions(vec![ix], false, window, cx);
                        }
                    })),
                );
            }
        } else if let Key::Task(id) = &w.key
            && w.archive
        {
            let id = id.clone();
            buttons = buttons.child(
                action_btn("ov-delete-task", None, t.tr("Delete…", "删除…"), false, t).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.open_live_tasks(Some(id.clone()), window, cx);
                        if this.live_tasks.visible
                            && this.live_tasks.selected_task_id() == Some(id.as_str())
                        {
                            this.stage_delete_task(id.clone(), cx);
                        }
                    }),
                ),
            );
        }
        buttons
    }

    pub(super) fn work_batch_bar(&self, model: &Model, cx: &mut Context<Self>) -> Option<Div> {
        let ui = &self.pages.overview.live.dashboard;
        if !ui.pick {
            return None;
        }
        let t = self.theme;
        let visible = ui
            .work_rows
            .keys
            .iter()
            .filter_map(|a| {
                if let Anchor::Work(k) = a {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let all = !visible.is_empty() && visible.iter().all(|k| ui.picked.contains(k));
        let n = ui.picked.len();
        let mut bar = row()
            .flex_none()
            .flex_wrap()
            .w_full()
            .gap(px(8.))
            .p(px(10.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .text_size(px(12.5))
            .text_color(t.c("text-secondary"))
            .child(
                action_btn(
                    "ov-select-all",
                    None,
                    if all {
                        t.tr("Clear all", "取消全选")
                    } else {
                        t.tr("Select all", "全选")
                    },
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.pages.overview.live.dashboard;
                    if all {
                        ui.picked.clear();
                    } else {
                        ui.picked.extend(visible.iter().cloned());
                    }
                    cx.notify();
                })),
            )
            .child(if n == 0 {
                t.tr("Select a row", "点一行选中它").to_owned()
            } else if t.zh {
                format!("选了 {n} 件")
            } else {
                format!("{n} selected")
            })
            .child(div().flex_1());
        for stop in [true, false] {
            let keys = model
                .work
                .values()
                .filter(|w| ui.picked.contains(&w.key) && if stop { w.stop } else { w.archive })
                .map(|w| w.key.clone())
                .collect::<Vec<_>>();
            let count = keys.len();
            let label = if stop {
                t.tr("Stop", "停止")
            } else {
                t.tr("Archive", "归档")
            };
            let label = if t.zh {
                format!("{label} {count} 件")
            } else {
                format!("{label} {count}")
            };
            let enabled = count != 0 && self.services_ready() && !self.live_tasks.action_busy();
            bar = bar.child(
                action_btn(
                    if stop {
                        "ov-stop-batch"
                    } else {
                        "ov-archive-batch"
                    },
                    None,
                    label,
                    false,
                    t,
                )
                .when(!enabled, |el| el.opacity(0.45))
                .when(enabled, |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        this.stage_work_actions(keys.clone(), stop, window, cx);
                    }))
                }),
            );
        }
        Some(bar)
    }

    fn stage_work_actions(
        &mut self,
        keys: Vec<Key>,
        stop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        if stop {
            self.pages.overview.live.dashboard.confirm_stop = keys;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.apply_work_actions(&keys, false, window, cx);
        }
    }

    fn apply_work_actions(
        &mut self,
        keys: &[Key],
        stop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = Model::build(self, now_millis());
        let mut sessions = Vec::new();
        let mut tasks = Vec::new();
        for key in keys {
            let Some(w) = model.work.get(key) else {
                continue;
            };
            if !(if stop { w.stop } else { w.archive }) {
                continue;
            }
            match key {
                Key::Task(id) => tasks.push(id.clone()),
                Key::Session(id) => {
                    if let Some(ix) = self.session_index_by_key(id) {
                        sessions.push(ix)
                    }
                }
                _ => {}
            }
        }
        self.pages.overview.live.dashboard.confirm_stop.clear();
        if !self.services_ready()
            || sessions.len() + tasks.len() != keys.len()
            || (!tasks.is_empty() && self.live_tasks.action_busy())
        {
            self.notice(
                self.theme.tr(
                    "Work changed. Check your selection and try again.",
                    "工作状态已变化，请核对选择后重试。",
                ),
                cx,
            );
            cx.notify();
            return;
        }
        if !sessions.is_empty() {
            if stop {
                self.batch_stop_sessions(&sessions, window, cx);
            } else {
                self.batch_archive_sessions(&sessions, false, window, cx);
            }
        }
        self.batch_overview_tasks(tasks, stop, cx);
        let ui = &mut self.pages.overview.live.dashboard;
        ui.pick = false;
        ui.picked.clear();
        cx.notify();
    }

    pub(super) fn overview_stop_dialog(
        &self,
        model: &Model,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let keys = &self.pages.overview.live.dashboard.confirm_stop;
        if keys.is_empty() {
            return None;
        }
        let t = self.theme;
        let n = keys.len();
        let title = if n == 1 {
            let name = model
                .work
                .get(&keys[0])
                .map(|w| w.title.as_str())
                .unwrap_or_default();
            if t.zh {
                format!("停止「{name}」？")
            } else {
                format!("Stop “{name}”?")
            }
        } else if t.zh {
            format!("停止这 {n} 件？")
        } else {
            format!("Stop these {n} items?")
        };
        let hint = if keys.iter().any(|k| matches!(k, Key::Task(_))) {
            t.tr("Running steps will stop and stopped tasks cannot resume. Sessions, worktrees and branches are kept.","正在做的步骤会停下，需求停下后不能恢复。各步骤的会话、工作树和分支都留着。")
        } else {
            t.tr(
                "The current turns will stop. You can continue the sessions later.",
                "正在跑的回合会停下，之后可以继续会话。",
            )
        };
        let keys = keys.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(px(18.))
                .bg(gpui::black().opacity(0.3))
                .child(
                    surface_card(t)
                        .w_full()
                        .max_w(px(420.))
                        .p(px(20.))
                        .gap(px(14.))
                        .shadow_lg()
                        .child(
                            div()
                                .whitespace_normal()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_color(t.c("text-secondary"))
                                .text_size(px(13.))
                                .child(hint),
                        )
                        .child(
                            row()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    action_btn(
                                        "ov-stop-dismiss",
                                        None,
                                        t.tr("Keep going", "继续做"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.pages.overview.live.dashboard.confirm_stop.clear();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "ov-stop-confirm",
                                        Some("StopCircleIcon"),
                                        t.tr("Stop", "停止"),
                                        true,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            if this.pages.overview.live.dashboard.confirm_stop
                                                == keys
                                            {
                                                this.apply_work_actions(&keys, true, window, cx);
                                            }
                                        },
                                    )),
                                ),
                        ),
                ),
        )
    }
}
