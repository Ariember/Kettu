use super::{
    model::{
        BoardSectionId as Section, Command, Entry, GitHubRefKind, GitHubReference, ROOMY_LIVE_ROWS,
        RunState, artifact_icon, last_line, strip_ansi, title_for_command,
    },
    widgets::*,
};
use crate::{
    Message, Page, Pane, Workbench,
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
            if end > start + 1 && self.thread.open_groups.insert((id, start)) {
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

    pub(super) fn board_item(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let entry = &self.board.items[ix];
        let msg = entry.msg_ix;
        let active = self.active;
        let open = self.board.expanded == Some(ix);
        let compact = [Section::Agents, Section::Terminals]
            .iter()
            .map(|id| self.board.groups[id.index()].shown.len())
            .sum::<usize>()
            > ROOMY_LIVE_ROWS;
        let mut body = col().w_full().min_w_0().gap(px(3.));
        let toggle = cx.listener(move |this: &mut Workbench, _: &gpui::ClickEvent, _, cx| {
            if this.active != active {
                return;
            }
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
                    .child(icon(
                        if open {
                            "ArrowUp01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        12.,
                        t.c("text-tertiary"),
                    ))
                    .on_click(toggle);
                body = body.child(detail_toggle).when(open, |d| {
                    d.child(self.board_command_detail(ix, msg, cmd, cx))
                });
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
}
