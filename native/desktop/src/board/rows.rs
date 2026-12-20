use super::{
    model::{
        BoardSectionId as Section, Command, Entry, GitHubRefKind, GitHubReference, ROOMY_LIVE_ROWS,
        RunState, artifact_icon, last_line, strip_ansi, title_for_command,
    },
    state::{LiveBgTask, bg_command_kind, bg_run_state},
    widgets::*,
};
use crate::{
    Message, Page, Pane, Workbench,
    board_live::{StopCapability, TaskStatus},
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, Stateful, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

fn artifact_mark(glyph: &'static str, t: Theme) -> Div {
    let (bg, fg) = match glyph {
        "Presentation01Icon" => (t.c("kind-slides-tint"), t.c("kind-slides")),
        "GridTableIcon" => (t.c("kind-sheet-tint"), t.c("kind-sheet")),
        "BrowserIcon" => (t.c("kind-web-tint"), t.c("kind-web")),
        "PaintBoardIcon" => (t.c("kind-canvas-tint"), t.c("kind-canvas")),
        _ => (t.c("kind-document-tint"), t.c("kind-document")),
    };
    mark(glyph, bg, fg)
}

impl Workbench {
    pub(super) fn locate_board_message(
        &mut self,
        id: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != id || index >= self.sessions[id].messages.len() {
            return;
        }
        self.layout.maximized = false;
        let size = window.viewport_size();
        if self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane)
            .content
            == 0.
        {
            self.show_pane(None, cx);
        }
        let session = &self.sessions[id];
        if self.settings.collapse_after_turn
            && matches!(session.messages[index], Message::Tool { .. })
        {
            let mut start = index;
            while start > 0 && matches!(session.messages[start - 1], Message::Tool { .. }) {
                start -= 1;
            }
            let mut end = index + 1;
            while matches!(session.messages.get(end), Some(Message::Tool { .. })) {
                end += 1;
            }
            if end > start + 1 && self.thread.open_groups.insert((id, start), true) != Some(true) {
                session.list.remeasure_items(start..end);
            }
        }
        session.reveal(index);
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn locate_button(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = self.active;
        icon_button(
            ("board-locate", index),
            "ArrowUpRight01Icon",
            self.theme.tr("Locate in chat", "定位到对话"),
            self.theme,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.locate_board_message(id, index, window, cx);
        }))
    }

    pub(super) fn board_demo_row(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let item = &self.board.demo[index];
        let deck = item.is_deck;
        let t = self.theme;
        let tip = item.title.clone();
        div().w_full().child(
            trigger(("board-artifact", index), item.title.clone(), t)
                .w_full()
                .min_w_0()
                .p(px(8.))
                .gap(px(10.))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .child(artifact_mark(item.icon, t))
                .child(title(item.title.clone(), t))
                .child(hint(item.version, t))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if deck {
                        this.show_pane(Some(Pane::Deck), cx)
                    } else {
                        this.navigate(Page::Artifacts, window, cx)
                    }
                })),
        )
    }

    pub(super) fn board_item(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let entry = &self.board.items[ix];
        let msg = entry.msg_ix;
        let active = self.active;
        let open = self.board.expanded == Some(ix);
        let compact = self.board.section_shown_len(Section::Agents)
            + self.board.section_shown_len(Section::Terminals)
            > ROOMY_LIVE_ROWS;
        let mut body = col().w_full().min_w_0().gap(px(3.));
        let toggle = cx.listener(move |this: &mut Workbench, _: &gpui::ClickEvent, _, cx| {
            if this.active != active {
                return;
            }
            this.board.expanded_bg = None;
            this.board.expanded = (this.board.expanded != Some(ix)).then_some(ix);
            this.board.list.remeasure();
            cx.notify();
        });
        match &entry.item {
            Entry::Agent(item) => {
                let waiting = item.state == RunState::Waiting;
                let agent = self.sessions[active].agent;
                let label = if waiting {
                    t.tr("Review", "查看")
                } else {
                    t.tr("Locate in chat", "定位到对话")
                };
                let row_title = item.title.clone();
                let mut line = trigger(("board-agent", ix), format!("{} · {label}", item.title), t)
                    .w_full()
                    .min_w_0()
                    .gap(px(10.))
                    .relative()
                    .p(px(8.))
                    .items_start()
                    .rounded(px(8.))
                    .when(waiting, |d| {
                        d.bg(t.c("attention-dot").opacity(0.065)).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(8.))
                                .bottom(px(8.))
                                .w(px(2.5))
                                .rounded_full()
                                .bg(t.c("attention-dot")),
                        )
                    })
                    .child(mark(agent, t.c("bg-hover"), agent_mark_color(agent, t)))
                    .tooltip(move |w, cx| Tooltip::new(row_title.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.locate_board_message(active, msg, window, cx)
                    }));
                let mut info = col().flex_1().min_w_0().gap(px(2.)).child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(6.))
                        .child(title(item.title.clone(), t))
                        .child(state_pill(item.state, t)),
                );
                if waiting || (!compact && item.state.live()) {
                    let subtitle = if item.subtitle.is_empty() && waiting {
                        t.tr("Waiting for your answer", "等你回答").to_owned()
                    } else if item.subtitle.is_empty() {
                        t.tr("Starting", "正在开始").to_owned()
                    } else {
                        title_for_command(&item.subtitle)
                    };
                    info = info.child(
                        row()
                            .min_w_0()
                            .w_full()
                            .gap(px(6.))
                            .child(hint(subtitle, t).flex_1().truncate())
                            .when(waiting, |d| {
                                d.child(pill(label, t.c("bg-surface"), t.c("attention"), t))
                            })
                            .when(!item.permission, |d| {
                                d.child(working_dots(t.c("success"), t))
                            }),
                    );
                }
                line = line.child(info);
                body = body.child(line);
            }
            Entry::Command(cmd) => {
                let label = title_for_command(&cmd.command);
                let mut info = col().flex_1().min_w_0().gap(px(2.)).child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(5.))
                        .child(title(label.clone(), t).font_family(self.settings.code_family()))
                        .when(cmd.state != RunState::Recorded, |d| {
                            d.child(state_pill(cmd.state, t))
                        }),
                );
                if cmd.state.live() && !compact {
                    let subtitle = last_line(&cmd.output)
                        .unwrap_or_else(|| t.tr("Starting", "正在开始").to_owned());
                    info = info.child(hint(title_for_command(&subtitle), t).truncate());
                }
                let detail_toggle = trigger(("board-cmd", ix), label.clone(), t)
                    .w_full()
                    .min_w_0()
                    .aria_expanded(open)
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(if cmd.state.live() { 8. } else { 5. }))
                    .when(open, |d| d.bg(t.c("bg-selected")))
                    .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                    .child(mark(
                        command_icon(cmd.kind),
                        t.c("bg-hover"),
                        t.c("text-tertiary"),
                    ))
                    .child(info)
                    .child(crate::ui::chevron_down_up(
                        ("board-cmd-chev", ix),
                        open,
                        12.,
                        t.c("text-tertiary"),
                        t,
                    ))
                    .on_click(toggle);
                body = body
                    .child(detail_toggle)
                    .children(crate::ui::disclosure_opt(
                        ("board-cmd-detail", ix),
                        open,
                        t,
                        window,
                        cx,
                        |_, cx| {
                            self.board_command_detail(ix, msg, cmd, cx)
                                .into_any_element()
                        },
                    ));
            }
            Entry::Reference(reference) => {
                let (glyph, kind) = match reference.kind {
                    GitHubRefKind::Pull => ("GitPullRequestIcon", "PR"),
                    GitHubRefKind::Issue => ("RadioButtonIcon", "Issue"),
                    GitHubRefKind::Stack => ("Layers01Icon", "Stack"),
                };
                let name = format!(
                    "{}/{} {}",
                    reference.owner,
                    reference.repo,
                    reference.display_num()
                );
                let tip = reference.url.clone();
                body = body
                    .child(
                        trigger(("board-ref", ix), name.clone(), t)
                            .w_full()
                            .min_w_0()
                            .p(px(8.))
                            .gap(px(10.))
                            .aria_expanded(open)
                            .when(open, |d| d.bg(t.c("bg-selected")))
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .child(mark(glyph, t.c("kind-document-tint"), t.c("kind-document")))
                            .child(title(name, t))
                            .child(pill(kind, t.c("bg-hover"), t.c("text-secondary"), t))
                            .on_click(toggle),
                    )
                    .when(open, |d| d.child(self.reference_detail(msg, reference, cx)));
            }
            Entry::Artifact { name, .. } => {
                body = body.child(
                    trigger(("board-tool-artifact", ix), name.clone(), t)
                        .w_full()
                        .p(px(8.))
                        .gap(px(10.))
                        .child(artifact_mark(artifact_icon(name), t))
                        .child(title(name.clone(), t))
                        .child(icon("ArrowUpRight01Icon", 12., t.c("text-tertiary")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.locate_board_message(active, msg, window, cx)
                        })),
                );
            }
            _ => {}
        }
        body
    }

    fn reference_detail(
        &self,
        msg: usize,
        reference: &GitHubReference,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let url = reference.url.clone();
        let external = url.clone();
        detail(t)
            .child(hint(
                t.tr(
                    "GitHub status is unavailable in this preview.",
                    "预览模式下无法获取 GitHub 状态。",
                ),
                t,
            ))
            .child(
                hint(url.clone(), t)
                    .truncate()
                    .font_family(self.settings.code_family()),
            )
            .child(
                detail_actions()
                    .child(
                        action(
                            ("board-external", msg),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open in browser", "在浏览器打开"),
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.request_link(&external, window, cx);
                            },
                        )),
                    )
                    .child(copy_button(
                        ("board-url", msg),
                        t.tr("Copy link", "复制链接"),
                        url.clone(),
                        t,
                        cx,
                    ))
                    .child(
                        action(
                            ("board-draft", msg),
                            Some("Message01Icon"),
                            t.tr("Add to draft", "加入草稿"),
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.composer.is_composing(cx) {
                                    this.notice(
                                        t.tr("Finish composition first.", "请先完成输入法组词。"),
                                        cx,
                                    );
                                    return;
                                }
                                let mut draft = this.composer.value(cx);
                                if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
                                    draft.push(' ');
                                }
                                draft.push_str(&url);
                                this.composer.focus(window, cx);
                                this.composer.set_value(draft, window, cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(self.locate_button(msg, cx)),
            )
    }

    fn board_command_detail(
        &self,
        ix: usize,
        msg: usize,
        cmd: &Command,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let code = self.settings.code_family();
        let start = cmd
            .output
            .ceil_char_boundary(cmd.output.len().saturating_sub(8192));
        let output = strip_ansi(&cmd.output[start..]);
        let preview = output
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        detail(t)
            .child(hint(t.tr("Command", "命令"), t))
            .child(
                div()
                    .font_family(code)
                    .line_clamp(4)
                    .child(cmd.command.clone()),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(hint(t.tr("Output", "输出"), t))
                    .when(cmd.state.live(), |d| {
                        d.child(working_dots(t.c("success"), t))
                    }),
            )
            .child(
                div()
                    .p(px(7.))
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(6.))
                    .bg(t.c("bg-code-block"))
                    .font_family(code)
                    .line_clamp(8)
                    .child(if preview.is_empty() {
                        t.tr("No output yet.", "还没有输出。").to_owned()
                    } else {
                        preview
                    }),
            )
            .when(cmd.state.live(), |d| {
                d.child(hint(
                    t.tr(
                        "This preview cannot stop individual tasks.",
                        "当前预览无法单独停止此任务。",
                    ),
                    t,
                ))
            })
            .child(
                detail_actions()
                    .child(
                        action(
                            ("board-full-log", ix),
                            Some("ArrowExpand01Icon"),
                            t.tr("Full log", "完整运行记录"),
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.open_board_logs(ix, window, cx),
                        )),
                    )
                    .child(copy_button(
                        ("board-command", ix),
                        t.tr("Copy command", "复制命令"),
                        cmd.command.clone(),
                        t,
                        cx,
                    ))
                    .child(self.locate_button(msg, cx)),
            )
    }

    pub(super) fn board_bg_task(
        &self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(item) = self.board.bg_tasks.get(ix) else {
            return div();
        };
        let t = self.theme;
        let active = self.active;
        let task = &item.task;
        let state = bg_run_state(task);
        let open = self.board.expanded_bg.as_deref() == Some(task.id.as_str());
        let compact = self.board.section_shown_len(Section::Agents)
            + self.board.section_shown_len(Section::Terminals)
            > ROOMY_LIVE_ROWS;
        let label = title_for_command(&task.title);
        let row_key = self.live_board_row_key(active);
        let live_output = row_key
            .as_ref()
            .and_then(|key| self.live_board.output_for(active, key, &task.id));
        let subtitle_source = live_output
            .filter(|out| !out.text.is_empty())
            .map(|out| out.text.as_ref())
            .or_else(|| {
                (!item.fallback_output.is_empty()).then_some(item.fallback_output.as_ref())
            });

        let mut info = col().flex_1().min_w_0().gap(px(2.)).child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .child(title(label.clone(), t).font_family(self.settings.code_family()))
                .when(task.daemon && state.live(), |d| {
                    d.child(pill(
                        t.tr("Daemon", "常驻"),
                        t.c("bg-selected"),
                        t.c("text-tertiary"),
                        t,
                    ))
                })
                .child(state_pill(state, t)),
        );
        if state.live() && !compact {
            let subtitle = subtitle_source
                .and_then(last_line)
                .unwrap_or_else(|| t.tr("Running", "运行中").to_owned());
            info = info.child(hint(title_for_command(&subtitle), t).truncate());
        }

        let toggle_id = task.id.clone();
        let readable = task.output_readable;
        let detail_toggle = trigger(("board-bg-task", ix), label.clone(), t)
            .w_full()
            .min_w_0()
            .aria_expanded(open)
            .gap(px(8.))
            .px(px(8.))
            .py(px(if state.live() { 8. } else { 5. }))
            .when(open, |d| d.bg(t.c("bg-selected")))
            .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
            .child(mark(
                command_icon(bg_command_kind(task.kind)),
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ))
            .child(info)
            .child(crate::ui::chevron_down_up(
                ("board-bg-chev", ix),
                open,
                12.,
                t.c("text-tertiary"),
                t,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.active != active {
                    return;
                }
                this.board.expanded = None;
                let opening = this.board.expanded_bg.as_deref() != Some(toggle_id.as_str());
                this.board.expanded_bg = opening.then(|| toggle_id.clone());
                if opening && readable {
                    this.request_board_task_output(active, toggle_id.clone(), None, false, cx);
                }
                this.board.list.remeasure();
                cx.notify();
            }));

        col()
            .w_full()
            .min_w_0()
            .gap(px(3.))
            .child(detail_toggle)
            .children(crate::ui::disclosure_opt(
                ("board-bg-detail", ix),
                open,
                t,
                window,
                cx,
                |_, cx| self.board_bg_task_detail(ix, item, cx).into_any_element(),
            ))
    }

    fn board_bg_task_detail(&self, ix: usize, item: &LiveBgTask, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let active = self.active;
        let code = self.settings.code_family();
        let task = &item.task;
        let live = task.status == TaskStatus::Running;
        let command_text = task.command.as_deref().unwrap_or(&task.title);
        let row_key = self.live_board_row_key(active);
        let row_state = row_key
            .as_ref()
            .and_then(|key| self.live_board.row_for(active, key));
        let live_output = row_state.and_then(|r| r.outputs.get(&task.id));
        let confirming =
            row_state.and_then(|r| r.confirm_stop.as_deref()) == Some(task.id.as_str());
        let stopping = row_state.is_some_and(|r| r.stopping.contains(&task.id));
        let stop_requested = row_state.is_some_and(|r| r.stop_requested.contains(&task.id));
        let stop_error = row_state
            .and_then(|r| r.stop_errors.get(&task.id))
            .map(|code| crate::host::live::label(code, t));

        let output_raw = live_output
            .filter(|out| out.loaded || !out.text.is_empty())
            .map(|out| out.text.as_ref())
            .unwrap_or(item.fallback_output.as_ref());
        let start = output_raw.ceil_char_boundary(output_raw.len().saturating_sub(8192));
        let output = strip_ansi(&output_raw[start..]);
        let preview = output
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");

        let output_loading = live_output.is_some_and(|o| o.loading);
        let loading_earlier = live_output.is_some_and(|o| o.loading_earlier);
        let earlier_offset = live_output
            .filter(|o| o.has_earlier && o.start_offset > 0)
            .map(|o| o.start_offset);
        let output_error = live_output
            .and_then(|o| o.error.as_deref())
            .map(|code| crate::host::live::label(code, t));

        let mut box_el = detail(t).child(hint(t.tr("Command", "命令"), t)).child(
            div()
                .font_family(code)
                .line_clamp(4)
                .child(command_text.to_owned()),
        );

        if let Some(summary) = task.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            box_el = box_el.child(hint(summary.to_owned(), t));
        }

        let output_heading = row()
            .w_full()
            .gap(px(6.))
            .child(hint(t.tr("Output", "输出"), t))
            .when(live || output_loading, |d| {
                d.child(working_dots(t.c("success"), t))
            });

        let preview_text = if !preview.is_empty() {
            preview
        } else if output_loading {
            t.tr("Loading output…", "正在读取输出…").to_owned()
        } else if task.output_readable {
            t.tr("No output yet.", "还没有输出。").to_owned()
        } else {
            t.tr(
                "Live output is unavailable for this task.",
                "此任务不支持读取实时输出。",
            )
            .to_owned()
        };

        box_el = box_el.child(output_heading).child(
            div()
                .p(px(7.))
                .w_full()
                .overflow_hidden()
                .rounded(px(6.))
                .bg(t.c("bg-code-block"))
                .font_family(code)
                .line_clamp(8)
                .child(preview_text),
        );

        if let Some(err) = output_error {
            let retry_id = task.id.clone();
            box_el = box_el.child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(hint(err, t).flex_1().text_color(t.c("danger")))
                    .child(
                        action(
                            ("board-bg-output-retry", ix),
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.request_board_task_output(
                                active,
                                retry_id.clone(),
                                None,
                                true,
                                cx,
                            );
                        })),
                    ),
            );
        }

        if live && task.stop_capability == StopCapability::None {
            box_el = box_el.child(hint(
                t.tr(
                    "This task cannot be stopped from the board.",
                    "此任务不支持在看板中停止。",
                ),
                t,
            ));
        } else if stop_requested && live {
            box_el = box_el.child(hint(
                t.tr(
                    "Stop requested — waiting for host update…",
                    "已请求停止，等待主机更新状态…",
                ),
                t,
            ));
        }
        if let Some(err) = stop_error {
            box_el = box_el.child(hint(err, t).text_color(t.c("danger")));
        }

        let mut acts = detail_actions();
        if live || task.output_readable {
            let refresh_id = task.id.clone();
            let readable = task.output_readable;
            acts = acts.child(
                action(
                    ("board-bg-refresh-row", ix),
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if readable {
                        this.request_board_task_output(active, refresh_id.clone(), None, true, cx);
                    }
                    if live {
                        this.refresh_live_board(active, cx);
                    }
                })),
            );
        }
        if let Some(offset) = earlier_offset {
            let earlier_id = task.id.clone();
            acts = acts.child(
                action(
                    ("board-bg-earlier", ix),
                    Some("ArrowUp01Icon"),
                    if loading_earlier {
                        t.tr("Loading…", "加载中…")
                    } else {
                        t.tr("Load earlier", "加载更早")
                    },
                    t,
                )
                .when(!loading_earlier, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.request_board_task_output(
                            active,
                            earlier_id.clone(),
                            Some(offset),
                            true,
                            cx,
                        );
                    }))
                }),
            );
        }
        let log_id = task.id.clone();
        acts = acts.child(
            action(
                ("board-bg-full-log", ix),
                Some("ArrowExpand01Icon"),
                t.tr("Full log", "完整运行记录"),
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_board_bg_logs(log_id.clone(), window, cx);
            })),
        );

        if live && task.stop_capability != StopCapability::None {
            let is_ask = task.stop_capability == StopCapability::AskAgent;
            let stop_id = task.id.clone();
            if confirming {
                let confirm_id = stop_id.clone();
                acts = acts
                    .child(
                        action(
                            ("board-bg-stop-confirm", ix),
                            Some("StopCircleIcon"),
                            if is_ask {
                                t.tr("Confirm cancel", "确认请求取消")
                            } else {
                                t.tr("Confirm stop", "确认停止")
                            },
                            t,
                        )
                        .bg(t.c("danger-tint"))
                        .border_color(t.c("danger-border"))
                        .text_color(t.c("danger"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.confirm_stop_board_task(active, confirm_id.clone(), cx);
                        })),
                    )
                    .child(
                        action(
                            ("board-bg-stop-dismiss", ix),
                            None,
                            t.tr("Cancel", "取消"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_stop_board_task(active, cx);
                        })),
                    );
            } else if stopping {
                acts = acts.child(pill(
                    t.tr("Stopping…", "正在停止…"),
                    t.c("danger-tint"),
                    t.c("danger"),
                    t,
                ));
            } else {
                acts = acts.child(
                    action(
                        ("board-bg-stop", ix),
                        Some(if is_ask {
                            "Message01Icon"
                        } else {
                            "StopCircleIcon"
                        }),
                        if is_ask {
                            t.tr("Request cancel", "请求取消")
                        } else {
                            t.tr("Stop", "停止")
                        },
                        t,
                    )
                    .when(!is_ask, |b| {
                        b.bg(t.c("danger-tint"))
                            .border_color(t.c("danger-border"))
                            .text_color(t.c("danger"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.arm_stop_board_task(active, stop_id.clone(), cx);
                    })),
                );
            }
        }

        acts = acts.child(copy_button(
            ("board-bg-copy", ix),
            t.tr("Copy command", "复制命令"),
            command_text.to_owned(),
            t,
            cx,
        ));
        if let Some(msg) = item.msg_ix {
            acts = acts.child(self.locate_button(msg, cx));
        }

        box_el.child(acts)
    }
}
