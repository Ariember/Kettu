use super::super::flow::{self, Mode};
use super::*;
use crate::{pages::overview::plugin_cards::CardSlotKind, tasks_live::StepState};
use gpui_component::scroll::ScrollableElement as _;

enum Row {
    Project {
        path: String,
        name: String,
        waiting: usize,
        running: usize,
        total: usize,
    },
    Item(Key),
    Child(Key, usize, String),
    Idle(usize),
    Empty,
    Away,
    Plugins,
}

impl Row {
    fn anchor(&self) -> Anchor {
        match self {
            Self::Project { path, .. } => Anchor::Project(path.clone()),
            Self::Item(key) => Anchor::Work(key.clone()),
            Self::Child(_, _, id) => Anchor::Child(id.clone()),
            Self::Idle(_) => Anchor::Idle,
            Self::Empty => Anchor::Empty,
            Self::Away => Anchor::Away,
            Self::Plugins => Anchor::Plugins,
        }
    }
}

pub(super) fn phase_color(phase: Phase, t: Theme) -> Hsla {
    t.c(match phase {
        Phase::Wait => "warning",
        Phase::Cut => "danger",
        Phase::Run => "info",
        Phase::Done => "success",
        Phase::Idle => "text-tertiary",
    })
}

fn lines(model: &Model, ui: &Dashboard) -> Vec<Row> {
    let mut rows = Vec::new();
    if ui.away.is_some() {
        rows.push(Row::Away);
    }
    let groups = model.groups(ui.kind);
    let mut idle = if ui.kind == Kind::Chat {
        model
            .work
            .values()
            .filter(|w| w.phase == Phase::Idle)
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    if groups.is_empty() && idle.is_empty() {
        rows.push(Row::Empty);
    }
    for section in groups {
        rows.push(Row::Project {
            path: section.project.path.clone(),
            name: section.project.name.clone(),
            waiting: section.waiting,
            running: section.running,
            total: section.rows.len(),
        });
        if ui.folded.contains(&section.project.path) {
            continue;
        }
        for item in section.rows {
            rows.push(Row::Item(item.key.clone()));
            if ui.expanded.contains(&item.key) {
                rows.extend(
                    item.children
                        .iter()
                        .enumerate()
                        .map(|(ix, child)| Row::Child(item.key.clone(), ix, child.id.clone())),
                );
            }
        }
    }
    if !idle.is_empty() {
        rows.push(Row::Idle(idle.len()));
        if ui.idle_open {
            idle.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.key.cmp(&b.key)));
            for item in idle {
                rows.push(Row::Item(item.key.clone()));
                if ui.expanded.contains(&item.key) {
                    rows.extend(
                        item.children
                            .iter()
                            .enumerate()
                            .map(|(ix, child)| Row::Child(item.key.clone(), ix, child.id.clone())),
                    );
                }
            }
        }
    }
    rows.push(Row::Plugins);
    rows
}

impl Workbench {
    pub(super) fn dashboard_work(
        &mut self,
        model: Rc<Model>,
        width: f32,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ui = &mut self.pages.overview.live.dashboard;
        let selected = ui
            .selected
            .as_ref()
            .and_then(|k| model.work.get(k))
            .filter(|_| !ui.pick);
        let detail_width = if ui.narrow {
            width
        } else if selected.is_some_and(|s| s.kind == Kind::Flow) {
            440.
        } else {
            392.
        };
        let show_list = selected.is_none() || !ui.narrow;
        let list_width = (width - if selected.is_some() { detail_width } else { 0. }).max(0.);
        let mut body = row()
            .items_start()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden();
        if show_list {
            let rows = lines(&model, ui);
            let list = ui
                .work_rows
                .prepare(rows.iter().map(Row::anchor).collect(), list_width);
            let rendered = model.clone();
            let list_body = gpui::list(
                list.clone(),
                cx.processor(move |this, ix: usize, _, cx| {
                    this.dashboard_work_line(&rendered, &rows[ix], ix, list_width, now, cx)
                }),
            )
            .size_full();
            body = body.child(
                col()
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(list_body)
                            .child(scrollbar("ov-work-scroll", &list, t)),
                    )
                    .children(self.work_batch_bar(&model, cx)),
            );
        }
        if let Some(w) = selected {
            body = body.child(self.work_detail(w, detail_width, now, cx));
        }
        body.into_any_element()
    }

    fn dashboard_work_line(
        &self,
        model: &Model,
        line: &Row,
        ix: usize,
        width: f32,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ui = &self.pages.overview.live.dashboard;
        let pad = if width < 570. { 12. } else { 24. };
        let inner = (width - pad * 2.).clamp(80., 1040.);
        let frame = col().w_full().max_w(px(inner)).mx_auto();
        let content = match line {
            Row::Project {
                path,
                name,
                waiting,
                running,
                total,
            } => {
                let path = path.clone();
                let folded = ui.folded.contains(&path);
                let count = if *waiting > 0 {
                    if t.zh {
                        format!("{waiting} 件等你")
                    } else {
                        format!("{waiting} waiting")
                    }
                } else if *running > 0 {
                    if t.zh {
                        format!("{running} 件在跑")
                    } else {
                        format!("{running} running")
                    }
                } else {
                    total.to_string()
                };
                frame.pt(px(14.)).child(
                    row()
                        .id(("ov-project-head", ix))
                        .h(px(34.))
                        .gap(px(7.))
                        .px(px(8.))
                        .cursor_pointer()
                        .rounded(px(7.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(icon(
                            if folded {
                                "ArrowRight01Icon"
                            } else {
                                "ArrowDown01Icon"
                            },
                            13.,
                            t.c("text-tertiary"),
                        ))
                        .child(icon("Folder01Icon", 15., t.c("text-secondary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13. * t.ui_scale()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(if *waiting > 0 {
                                    t.c("warning")
                                } else {
                                    t.c("text-tertiary")
                                })
                                .child(count),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let folded = &mut this.pages.overview.live.dashboard.folded;
                            if !folded.remove(&path) {
                                folded.insert(path.clone());
                            }
                            cx.notify();
                        })),
                )
            }
            Row::Idle(count) => frame.pt(px(14.)).child(
                row()
                    .id("ov-idle")
                    .px(px(10.))
                    .gap(px(8.))
                    .h(px(36.))
                    .cursor_pointer()
                    .rounded(px(7.))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_color(t.c("text-secondary"))
                    .text_size(px(12.5))
                    .child(icon(
                        if ui.idle_open {
                            "ArrowDown01Icon"
                        } else {
                            "ArrowRight01Icon"
                        },
                        13.,
                        t.c("text-tertiary"),
                    ))
                    .child(format!(
                        "{}  {count}",
                        t.tr("Idle sessions", "没有动静的会话")
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ui = &mut this.pages.overview.live.dashboard;
                        ui.idle_open = !ui.idle_open;
                        cx.notify();
                    })),
            ),
            Row::Item(k) => frame.child(self.work_row(&model.work[k], ix, inner, now, cx)),
            Row::Child(k, n, sid) => {
                let child = &model.work[k].children[*n];
                let sid = sid.clone();
                let tint = phase_color(child.phase, t);
                frame.pl(px(34.)).child(
                    row()
                        .id(("ov-subsession", ix))
                        .h(px(32.))
                        .gap(px(7.))
                        .px(px(8.))
                        .cursor_pointer()
                        .rounded(px(6.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(icon(child.agent, 14., agent_mark_color(child.agent, t)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(t.c("text-secondary"))
                                .child(child.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(tint)
                                .child(child.phase.label(t)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_dashboard_work(&Key::Session(sid.clone()), window, cx)
                        })),
                )
            }
            Row::Away => frame.children(self.away_card(model, cx)),
            Row::Plugins => frame.py(px(12.)).children(self.render_plugin_card_slot(
                CardSlotKind::Overview,
                inner,
                cx,
            )),
            Row::Empty => {
                let loading = !self.live_inbox.loaded() && self.live_inbox.loading()
                    || self.live_tasks.is_list_loading();
                let failed = !self.services_ready()
                    || self.live_inbox.error().is_some()
                    || self.live_tasks.list_error_code().is_some();
                if loading || failed {
                    frame.pt(px(48.)).child(empty_card(
                        if loading {
                            "Clock01Icon"
                        } else {
                            "Alert02Icon"
                        },
                        if loading {
                            t.tr("Loading work…", "正在载入工作…")
                        } else {
                            t.tr("Overview unavailable", "总览暂不可用")
                        },
                        if loading {
                            t.tr("Checking sessions and workflows.", "正在读取会话和工作流。")
                        } else {
                            t.tr("Check your connection and retry.", "请检查连接后重试。")
                        },
                        t,
                    ))
                } else {
                    frame
                        .pt(px(48.))
                        .items_center()
                        .gap(px(10.))
                        .child(empty_card(
                            "CheckmarkCircle02Icon",
                            t.tr("All quiet", "现在都很安静"),
                            t.tr(
                                "Nothing running, waiting for you or unread.",
                                "没有在跑、等你或没看的事。",
                            ),
                            t,
                        ))
                        .when(model.quiet > 0, |el| {
                            el.child(
                                div()
                                    .text_color(t.c("text-tertiary"))
                                    .text_size(px(12.))
                                    .child(if t.zh {
                                        format!("另外 {} 个项目没有动静", model.quiet)
                                    } else {
                                        format!("{} other quiet projects", model.quiet)
                                    }),
                            )
                        })
                }
            }
        };
        div().w_full().px(px(pad)).child(content).into_any_element()
    }

    fn work_row(
        &self,
        w: &Work,
        ix: usize,
        width: f32,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = &self.pages.overview.live.dashboard;
        let selected = ui.selected.as_ref() == Some(&w.key);
        let picked = ui.picked.contains(&w.key);
        let t = self.theme;
        let tone = phase_color(w.phase, t);
        let mut title = row().min_w_0().gap(px(7.)).child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(13.5 * t.ui_scale()))
                .text_color(t.c("text-primary"))
                .font_weight(if w.unread || selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .child(w.title.clone()),
        );
        if w.unread {
            title = title.child(status_dot(t.c("attention-dot"), 6.));
        }
        if w.phase == Phase::Wait || w.phase == Phase::Cut {
            title = title.child(pill_badge(
                if w.phase == Phase::Wait {
                    t.tr("Needs you", "等你")
                } else {
                    t.tr("Stopped", "已停止")
                },
                tone.opacity(0.12),
                tone,
            ));
        }
        if w.updated > 0 && width > 300. {
            title = title.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(format_relative_ago(w.updated, now, t.zh)),
            );
        }
        let mut sub = row()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(t.c("text-secondary"));
        if w.kind != Kind::Chat {
            sub = sub.child(
                div()
                    .text_color(t.c("text-tertiary"))
                    .child(w.kind.label(t)),
            );
        }
        if w.phase == Phase::Run {
            sub = sub.child(crate::pages::kit::running_dot(tone, 6., t));
        }
        sub = sub.child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(w.subtitle.clone()),
        );
        if let Some((done, total)) = w.progress.filter(|(_, n)| *n > 0) {
            sub = sub.child(
                div()
                    .text_color(t.c("text-tertiary"))
                    .child(format!("{done}/{total}")),
            );
        }
        if !w.children.is_empty() {
            let key = w.key.clone();
            let open = ui.expanded.contains(&key);
            let n = w.children.len();
            sub = sub.child(
                row()
                    .id(("ov-sub-toggle", ix))
                    .cursor_pointer()
                    .gap(px(3.))
                    .text_color(t.c("text-secondary"))
                    .child(icon(
                        if open {
                            "ArrowDown01Icon"
                        } else {
                            "ArrowRight01Icon"
                        },
                        11.,
                        t.c("icon-default"),
                    ))
                    .child(if t.zh {
                        format!("{n} 个子会话")
                    } else {
                        format!("{n} subsessions")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let expanded = &mut this.pages.overview.live.dashboard.expanded;
                        if !expanded.remove(&key) {
                            expanded.insert(key.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        let mut header = row()
            .gap(px(10.))
            .when(ui.pick, |r| r.child(kettu_checkbox(picked, t)));
        if let Key::Task(id) = &w.key
            && let Some(task) = self.live_tasks.summary_by_id(id)
        {
            header = header.child(flow::ring(task, t));
        } else {
            header = header.child(icon(w.agent, 18., agent_mark_color(w.agent, t)));
        }
        header = header.child(col().flex_1().min_w_0().gap(px(4.)).child(title).child(sub));
        let key = w.key.clone();
        let mut block = col()
            .id(("ov-work", ix))
            .py(px(10.))
            .px(px(10.))
            .gap(px(8.))
            .w_full()
            .rounded(px(9.))
            .cursor_pointer()
            .when(selected || picked, |el| el.bg(t.c("bg-selected")))
            .when(!selected && !picked, |el| {
                el.hover(|s| s.bg(t.c("bg-hover")))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose_work(key.clone(), None, window, cx)
            }))
            .child(header);
        if let Key::Task(id) = &w.key
            && let Some(task) = self.live_tasks.summary_by_id(id)
            && !task.steps.is_empty()
        {
            let mode = if ui.kind == Kind::Flow {
                Mode::Expanded
            } else {
                Mode::Compact
            };
            let step = if selected { ui.step.as_deref() } else { None };
            block = block.child(self.overview_flow(task, mode, width - 24., step, now, cx));
        }
        block.into_any_element()
    }

    fn overview_prompt(&self, text: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let expanded = self.pages.overview.live.dashboard.prompt_open;
        let (lead, more) = prompt_lead(text);
        let content = if expanded {
            text.trim().to_owned()
        } else {
            lead
        };
        let mut body = col().gap(px(5.)).child(
            div()
                .whitespace_normal()
                .line_height(px(19.))
                .child(content),
        );
        if more {
            let label = if expanded {
                t.tr("Show less", "收起")
            } else {
                t.tr("Show full prompt", "展开原始请求")
            };
            body = body.child(row().child(
                action_btn("ov-prompt-more", None, label, false, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        let ui = &mut this.pages.overview.live.dashboard;
                        ui.prompt_open = !ui.prompt_open;
                        cx.notify();
                    },
                )),
            ));
        }
        body
    }

    fn work_detail(&self, w: &Work, width: f32, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let key = w.key.clone();
        let tone = phase_color(w.phase, t);
        let header = row()
            .flex_none()
            .justify_between()
            .px(px(14.))
            .h(px(44.))
            .gap(px(8.))
            .child(icon(w.agent, 16., agent_mark_color(w.agent, t)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(w.project.name.clone()),
            )
            .child(
                row()
                    .id("ov-detail-close")
                    .size(px(25.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .justify_center()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon("Cancel01Icon", 14., t.c("icon-default")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let ui = &mut this.pages.overview.live.dashboard;
                        ui.selected = None;
                        ui.step = None;
                        this.focus.focus(window, cx);
                        cx.notify();
                    })),
            );
        let mut body = col()
            .gap(px(12.))
            .w_full()
            .p(px(16.))
            .pt(px(2.))
            .text_size(px(12.5 * t.ui_scale()))
            .text_color(t.c("text-primary"))
            .child(
                div()
                    .text_size(px(17. * t.ui_scale()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_normal()
                    .child(w.title.clone()),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(pill_badge(w.phase.label(t), tone.opacity(0.12), tone))
                    .when_some(w.started.filter(|n| *n > 0), |el, at| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!(
                                    "{} {}",
                                    t.tr("Started", "开始于"),
                                    format_inbox_timestamp(at, t.zh)
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_color(t.c("text-secondary"))
                    .child(w.subtitle.clone()),
            );
        if w.phase == Phase::Wait {
            let k = key.clone();
            body = body.child(
                action_btn(
                    "ov-handle",
                    Some("Mail01Icon"),
                    t.tr("Handle in Inbox", "去收件箱处理"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.switch_dashboard(true, window, cx);
                    let ui = &mut this.pages.overview.live.dashboard;
                    ui.project = None;
                    ui.select_mail(k.clone(), Group::Waiting, None, true);
                })),
            );
        }
        match &w.key {
            Key::Task(id) => {
                if let Some(task) = self.live_tasks.summary_by_id(id) {
                    let detail = self.pages.overview.live.dashboard.inspector.detail(task);
                    body = body.children(self.overview_inspector_status(task, cx));
                    if let Some(d) = detail.filter(|d| !d.text.trim().is_empty()) {
                        body = body.child(self.overview_prompt(&d.text, cx));
                    }
                    let task = detail.map(|d| &d.task).unwrap_or(task);
                    let selected = self
                        .pages
                        .overview
                        .live
                        .dashboard
                        .step
                        .as_deref()
                        .and_then(|sid| task.steps.iter().find(|s| s.id == sid))
                        .or_else(|| flow::default_step(task));
                    body = body
                        .child(section_title(t.tr("Workflow", "工作流"), t))
                        .child(div().whitespace_normal().child(task.workflow_name.clone()))
                        .child(section_title(t.tr("Step progress", "做到哪一步"), t))
                        .child(self.overview_flow(
                            task,
                            Mode::Vertical,
                            width - 36.,
                            selected.map(|s| s.id.as_str()),
                            now,
                            cx,
                        ));
                    if let Some(step) = selected {
                        let mut card = surface_card(t)
                            .p(px(12.))
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .whitespace_normal()
                                    .child(flow::label(step).to_owned()),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_color(t.c("text-secondary"))
                                    .child(
                                        step.question
                                            .clone()
                                            .unwrap_or_else(|| flow::description(step, task, t)),
                                    ),
                            );
                        if let Some(agent) = &step.activity.agent_id {
                            card = card.child(
                                row()
                                    .gap(px(6.))
                                    .child(icon(mark(agent), 14., agent_mark_color(mark(agent), t)))
                                    .child(agent.clone()),
                            );
                        }
                        if let Some(round) =
                            detail.and_then(|d| d.steps.iter().find(|s| s.id == step.id))
                        {
                            for text in [&round.outcome, &round.note, &round.problem]
                                .into_iter()
                                .flatten()
                            {
                                card =
                                    card.child(div().whitespace_normal().child(preview(text, 520)));
                            }
                            if let Some(doc) = &round.document {
                                card = card.child(self.inspector_output(doc, 0, cx));
                            }
                        }
                        if matches!(step.state, StepState::NotReached | StepState::Waiting) {
                            let upstream = task
                                .edges
                                .iter()
                                .flatten()
                                .filter(|edge| {
                                    edge.back != Some(true) && edge.to.contains(&step.id)
                                })
                                .filter_map(|edge| {
                                    task.steps
                                        .iter()
                                        .find(|s| s.id == edge.from && s.state != StepState::Done)
                                })
                                .map(flow::label)
                                .collect::<Vec<_>>()
                                .join(t.tr(", ", "、"));
                            if !upstream.is_empty() {
                                card = card.child(
                                    div()
                                        .whitespace_normal()
                                        .text_color(t.c("text-secondary"))
                                        .child(if t.zh {
                                            format!("等待{upstream}完成")
                                        } else {
                                            format!("Waiting for {upstream}")
                                        }),
                                );
                            }
                        }
                        let task_id = id.clone();
                        let step_id = step.id.clone();
                        card = card.child(
                            action_btn(
                                "ov-open-step",
                                Some("ArrowUpRight01Icon"),
                                if step.state == StepState::NeedsYou
                                    || step.state == StepState::Error
                                {
                                    t.tr("Review step", "处理这一步")
                                } else {
                                    t.tr("Open step", "打开步骤")
                                },
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_overview_task_step(
                                        task_id.clone(),
                                        step_id.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        );
                        if let Some(sid) = step.activity.session_id.clone() {
                            card = card.child(
                                action_btn(
                                    "ov-open-step-session",
                                    Some("ArrowUpRight01Icon"),
                                    t.tr("Open step session", "打开这一步的会话"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if !this.open_linked_session(&sid, window, cx) {
                                            this.open_inbox_session(&sid, window, cx);
                                        }
                                    },
                                )),
                            );
                        }
                        body = body.child(card);
                    }
                    if let Some(detail) = detail.filter(|d| !d.outputs.is_empty()) {
                        body = body.child(section_title(t.tr("Outputs", "产出"), t));
                        for (ix, out) in detail.outputs.iter().enumerate() {
                            body = body.child(self.inspector_output(out, ix + 1, cx));
                        }
                    }
                }
            }
            Key::Session(sid) => {
                if let Some(idx) = self.session_index_by_key(sid) {
                    let s = &self.sessions[idx];
                    let first = s.messages.iter().enumerate().find_map(|(ix, m)| match m {
                        Message::User(text) if !text.trim().is_empty() => Some((ix, text.as_str())),
                        _ => None,
                    });
                    if let Some((_, prompt)) = first {
                        body = body.child(self.overview_prompt(prompt, cx));
                    } else if !s.live.current() && s.live.error.is_none() {
                        body = body.child(
                            row()
                                .gap(px(8.))
                                .child(super::super::super::refresh_mark(true, t))
                                .child(t.tr("Loading conversation…", "正在读取会话…")),
                        );
                    }
                    if let Some(plan) = s
                        .host_info
                        .task_plan
                        .as_ref()
                        .and_then(|p| p.progress.as_deref())
                    {
                        use crate::board::PlanStepState;
                        body = body
                            .child(section_title(t.tr("Step progress", "做到哪一步"), t))
                            .child(div().child(format!("{} / {}", plan.done, plan.total)));
                        for step in &plan.steps {
                            let (glyph, tint) = match step.state {
                                PlanStepState::Pending => ("Clock01Icon", t.c("text-tertiary")),
                                PlanStepState::InProgress => ("Clock01Icon", t.c("info")),
                                PlanStepState::Completed => ("Tick02Icon", t.c("success")),
                            };
                            body = body.child(
                                row()
                                    .gap(px(8.))
                                    .items_start()
                                    .child(icon(glyph, 14., tint))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .child(step.text.clone()),
                                    ),
                            );
                        }
                    } else if let Some((done, total)) = s.progress {
                        body = body
                            .child(section_title(t.tr("Step progress", "做到哪一步"), t))
                            .child(div().child(format!("{done} / {total}")));
                    }
                    if s.host_info.interruption.is_some() {
                        body = body.child(
                            div()
                                .whitespace_normal()
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                "The last run was interrupted. You can resume it in the session.",
                                "上次运行中断了，可在会话中接着做。",
                            )),
                        );
                    }
                    if !w.children.is_empty() {
                        body = body.child(section_title(t.tr("Subsessions", "子会话"), t));
                        for (ix, child) in w.children.iter().enumerate() {
                            let key = Key::Session(child.id.clone());
                            body = body.child(
                                row()
                                    .id(("ov-detail-child", ix))
                                    .cursor_pointer()
                                    .px(px(8.))
                                    .py(px(6.))
                                    .gap(px(7.))
                                    .rounded(px(6.))
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .child(status_dot(phase_color(child.phase, t), 6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(child.title.clone()),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_dashboard_work(&key, window, cx)
                                    })),
                            );
                        }
                    }
                    let recent = s
                        .messages
                        .iter()
                        .enumerate()
                        .rev()
                        .filter_map(|(ix, m)| match m {
                            Message::User(text) if first.is_none_or(|(n, _)| n != ix) => {
                                Some((true, text))
                            }
                            Message::Assistant(text) => Some((false, text)),
                            _ => None,
                        })
                        .take(4)
                        .collect::<Vec<_>>();
                    for (you, content) in recent.into_iter().rev() {
                        body = body
                            .child(section_title(
                                if you {
                                    t.tr("You", "你")
                                } else {
                                    agent_display_name(s.agent)
                                },
                                t,
                            ))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .line_height(px(19.))
                                    .child(preview(content, 700)),
                            );
                    }
                    let mut artifacts = self
                        .live_artifacts
                        .items
                        .iter()
                        .filter(|artifact| {
                            artifact.session_id.as_deref() == Some(sid.as_str())
                                && artifact.deleted_at.is_none()
                                && !self.live_artifacts.hidden_ids.contains(&artifact.id)
                        })
                        .peekable();
                    if !s.live.prs().is_empty() || artifacts.peek().is_some() {
                        body = body.child(section_title(t.tr("Outputs", "产出"), t));
                    }
                    for (ix, pr) in s.live.prs().iter().enumerate() {
                        let url = pr.url.clone();
                        let label = format!("{}/{} #{}", pr.owner, pr.repo, pr.number);
                        body = body.child(
                            action_btn(
                                ("ov-session-pr", ix),
                                Some("ArrowUpRight01Icon"),
                                label,
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.request_link(&url, window, cx),
                            )),
                        );
                    }
                    for (ix, artifact) in artifacts.take(8).enumerate() {
                        let id = artifact.id.clone();
                        body = body.child(
                            action_btn(
                                ("ov-session-art", ix),
                                Some("File01Icon"),
                                artifact.title.clone(),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_artifact_from_panel(id.clone(), window, cx)
                                },
                            )),
                        );
                    }
                    let mut history = s
                        .messages
                        .iter()
                        .rev()
                        .filter_map(answered_decision)
                        .take(4)
                        .peekable();
                    if history.peek().is_some() {
                        body = body.child(section_title(t.tr("Past decisions", "之前的决定"), t));
                    }
                    for (title, choice) in history {
                        body = body.child(
                            row()
                                .gap(px(8.))
                                .items_start()
                                .child(icon("Tick02Icon", 14., t.c("success")))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(3.))
                                        .child(div().whitespace_normal().child(choice.to_owned()))
                                        .child(
                                            div()
                                                .whitespace_normal()
                                                .text_color(t.c("text-tertiary"))
                                                .child(title.to_owned()),
                                        ),
                                ),
                        );
                    }
                }
            }
            Key::Routine(id) => {
                if let Some(rt) = self.live_routines.routines.iter().find(|rt| &rt.id == id) {
                    body = body
                        .child(self.overview_prompt(&rt.prompt, cx))
                        .child(section_title(t.tr("Recent runs", "最近运行"), t));
                    let cache = self.live_routines.runs_by_id.get(id);
                    if cache.is_some_and(|c| c.error.is_some()) {
                        let id = id.clone();
                        body = body.child(
                            action_btn(
                                "ov-retry-runs",
                                None,
                                t.tr("Retry loading runs", "重新加载运行记录"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.request_live_routine_runs(&id, None, cx),
                            )),
                        );
                    }
                    let mut run_ids = HashSet::new();
                    for (ix, run) in rt
                        .active_run
                        .iter()
                        .chain(&rt.last_run)
                        .chain(cache.into_iter().flat_map(|c| c.runs.iter()))
                        .filter(|r| run_ids.insert(r.id.as_str()))
                        .take(6)
                        .enumerate()
                    {
                        let Some(sid) = run.session_id.clone() else {
                            body =
                                body.child(div().whitespace_normal().child(
                                    run.reason.clone().unwrap_or_else(|| run.status.clone()),
                                ));
                            continue;
                        };
                        let target = super::super::facts::OverviewOpenTarget::RoutineRun {
                            routine_id: id.clone(),
                            run_id: run.id.clone(),
                            session_id: sid,
                            archived: run.session_archived,
                            bot_id: rt.bot_id.clone(),
                        };
                        body = body.child(
                            col()
                                .id(("ov-run", ix))
                                .p(px(10.))
                                .rounded(px(7.))
                                .bg(t.c("bg-subtle"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .gap(px(5.))
                                .child(div().truncate().child(
                                    run.session_title.clone().unwrap_or_else(|| rt.name.clone()),
                                ))
                                .child(
                                    div()
                                        .text_color(t.c("text-secondary"))
                                        .whitespace_normal()
                                        .child(
                                            run.summary
                                                .clone()
                                                .unwrap_or_else(|| run.status.clone()),
                                        ),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_overview_target(target.clone(), window, cx)
                                })),
                        );
                    }
                }
            }
            _ => {}
        }
        if !w.messages.is_empty() {
            body = body.child(section_title(t.tr("Messages & outputs", "消息和产出"), t));
            for (ix, id) in w.messages.iter().take(8).enumerate() {
                if let Some(item) = self.live_inbox.item(id) {
                    let id = id.clone();
                    body = body.child(
                        col()
                            .id(("ov-output", ix))
                            .p(px(10.))
                            .rounded(px(7.))
                            .bg(t.c("bg-subtle"))
                            .gap(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .child(div().whitespace_normal().child(item.title.clone()))
                            .when_some(item.context.as_ref(), |el, context| {
                                el.child(
                                    div()
                                        .text_color(t.c("text-secondary"))
                                        .whitespace_normal()
                                        .child(preview(context, 250)),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.live_inbox.focus_item_id = Some(id.clone());
                                this.switch_dashboard(true, window, cx);
                            })),
                    );
                }
            }
        }
        let footer = self.overview_work_actions(w, cx);
        col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(t.c("bg-surface"))
            .border_l_1()
            .border_color(t.c("border-subtle"))
            .child(header)
            .child(
                div()
                    .id("ov-work-detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(body),
            )
            .children(self.overview_composer(cx))
            .child(footer)
            .into_any_element()
    }

    fn inspector_output(
        &self,
        out: &super::compose::Output,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let label = out
            .title
            .as_ref()
            .or(out.url.as_ref())
            .cloned()
            .unwrap_or_default();
        let mut row = col().gap(px(4.)).w_full().min_w_0();
        if let Some(id) = out.artifact_id.clone() {
            row = row.child(
                action_btn(("ov-file-output", ix), Some("File01Icon"), label, false, t).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.open_live_artifact_from_panel(id.clone(), window, cx)
                    }),
                ),
            );
        } else if let Some(url) = out.url.clone() {
            row = row.child(
                action_btn(
                    ("ov-link-output", ix),
                    Some("ArrowUpRight01Icon"),
                    label,
                    false,
                    t,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.request_link(&url, window, cx)),
                ),
            );
        } else {
            row = row.child(div().whitespace_normal().child(label));
        }
        if let Some(note) = &out.detail {
            row = row.child(
                div()
                    .whitespace_normal()
                    .text_color(t.c("text-secondary"))
                    .child(note.clone()),
            );
        }
        row
    }

    fn away_card(&self, model: &Model, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let ui = &self.pages.overview.live.dashboard;
        let (left, returned) = ui.away?;
        let since = left.max(ui.preferences.watermark);
        let dismissed = &ui.preferences.dismissed;
        let waiting = model
            .mail
            .iter()
            .filter(|m| {
                m.group == Group::Waiting && !dismissed.contains(&preferences::wait_key(&m.key))
            })
            .collect::<Vec<_>>();
        let mut news = model
            .mail
            .iter()
            .filter(|m| {
                m.group != Group::Waiting
                    && !m.muted
                    && m.at >= since
                    && m.messages()
                        .next()
                        .is_some_and(|id| !dismissed.contains(&format!("sum:{id}")))
            })
            .collect::<Vec<_>>();
        news.sort_by_key(|m| std::cmp::Reverse(m.at));
        if waiting.is_empty() && news.is_empty() {
            return None;
        }
        let ids = waiting
            .iter()
            .map(|m| preferences::wait_key(&m.key))
            .chain(
                news.iter()
                    .filter_map(|m| m.messages().next().map(|id| format!("sum:{id}"))),
            )
            .collect::<Vec<_>>();
        let mins = (returned - left) / 60_000;
        let mut card = surface_card(t)
            .mt(px(16.))
            .p(px(14.))
            .gap(px(9.))
            .text_size(px(12.5))
            .text_color(t.c("text-secondary"))
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(icon("Clock01Icon", 15., t.c("text-secondary")))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("While you were away", "你不在的时候")),
                    )
                    .child(if t.zh {
                        format!("离开 {mins} 分钟")
                    } else {
                        format!("{mins} min away")
                    })
                    .child(div().flex_1())
                    .child(
                        chip_btn("ov-away-dismiss", t.tr("Got it", "知道了"), false, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let ui = &mut this.pages.overview.live.dashboard;
                                ui.away = None;
                                ui.preferences.dismiss(&ids, now_millis());
                                this.sync_overview_layout(cx);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        if let Some(first) = waiting.first() {
            let n = waiting.len();
            let titles = waiting
                .iter()
                .take(3)
                .map(|m| m.source.as_str())
                .collect::<Vec<_>>()
                .join(t.tr(", ", "、"));
            let key = first.key.clone();
            card = card.child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(div().flex_1().min_w_0().truncate().child(if t.zh {
                        format!("{n} 件等你定 · {titles}")
                    } else {
                        format!("{n} waiting · {titles}")
                    }))
                    .child(
                        action_btn(
                            "ov-away-inbox",
                            None,
                            t.tr("Handle one by one", "一件件处理"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.switch_dashboard(true, window, cx);
                                let ui = &mut this.pages.overview.live.dashboard;
                                ui.project = None;
                                ui.select_mail(key.clone(), Group::Waiting, None, true);
                            },
                        )),
                    ),
            );
        }
        for (ix, m) in news.into_iter().take(4).enumerate() {
            let Some(id) = m.messages().next().map(str::to_owned) else {
                continue;
            };
            card = card.child(
                row()
                    .id(("ov-away-summary", ix))
                    .cursor_pointer()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .px(px(5.))
                    .py(px(5.))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(div().flex_1().min_w_0().truncate().child(m.title.clone()))
                    .child(t.tr("Read summary", "看总结"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_inbox.focus_item_id = Some(id.clone());
                        this.switch_dashboard(true, window, cx);
                    })),
            );
        }
        Some(card)
    }
}

fn answered_decision(message: &Message) -> Option<(&str, &str)> {
    use crate::review_live::{ReviewKind, ReviewStatus};
    let Message::Tool {
        title,
        info: Some(info),
        ..
    } = message
    else {
        return None;
    };
    let review = info.review.as_ref()?;
    if review.kind != ReviewKind::Decision || review.status != ReviewStatus::Applied {
        return None;
    }
    // The live review adapter uses stable row keys for the selected option and free-form answer.
    let answer = ["Chosen", "Note"].into_iter().find_map(|name| {
        review
            .rows
            .iter()
            .find(|r| r.label == name && !r.value.is_empty())
    })?;
    Some((title.as_str(), answer.value.as_str()))
}

fn prompt_lead(text: &str) -> (String, bool) {
    let text = text.trim();
    let mut chars = text.chars().peekable();
    let mut lead = String::new();
    for _ in 0..110 {
        let Some(ch) = chars.next() else { break };
        if matches!(ch, '\n' | '\r') {
            break;
        }
        lead.push(ch);
        if matches!(ch, '。' | '！' | '？' | '!' | '?')
            || ch == '.' && chars.peek().is_none_or(|c| c.is_whitespace())
        {
            break;
        }
    }
    let mut lead = lead.trim_end().to_owned();
    let more = lead.len() < text.len();
    if more && lead.chars().count() == 110 {
        lead.push('…');
    }
    (lead, more)
}

fn section_title(title: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(t.c("text-tertiary"))
        .font_weight(FontWeight::MEDIUM)
        .child(title)
}

fn preview(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut out = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        out.push('…')
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_intro_keeps_versions_and_folds_long_or_multiline_requests() {
        assert_eq!(
            prompt_lead("Build v0.2.0. Then publish."),
            ("Build v0.2.0.".into(), true)
        );
        assert_eq!(prompt_lead("第一句！第二句"), ("第一句！".into(), true));
        assert_eq!(prompt_lead("One\nTwo"), ("One".into(), true));
        assert_eq!(prompt_lead("One"), ("One".into(), false));
        assert_eq!(
            prompt_lead(&"流".repeat(111)),
            (format!("{}…", "流".repeat(110)), true)
        );
    }
}
