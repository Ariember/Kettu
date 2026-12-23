use super::{
    model::{
        BoardSectionId as Section, Command, Entry, GitHubRefKind, GitHubReference, ROOMY_LIVE_ROWS,
        RunState, artifact_icon, format_task_metric, last_line, now_unix_ms, strip_ansi,
        title_for_command,
    },
    state::{LiveBgTask, bg_command_kind, bg_run_state},
    widgets::*,
};
use crate::{
    Message, Page, Pane, Workbench,
    board_live::{
        AutoFixWatchView, GitHubRefStatus, GitHubRefStatusKind, ScheduleMode, StopCapability,
        TaskStatus,
    },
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

    fn board_subagent_row(&self, sub_ix: usize, cx: &mut Context<Self>) -> Div {
        let Some(sub) = self.board.subagents.get(sub_ix) else {
            return div();
        };
        let t = self.theme;
        let active = self.active;
        let waiting = sub.waiting;
        let running = sub.running || waiting;
        let state = if waiting {
            RunState::Waiting
        } else if running {
            RunState::Running
        } else {
            RunState::Recorded
        };
        let row_key = self.live_board_row_key(active);
        let row_state = row_key
            .as_ref()
            .and_then(|key| self.live_board.row_for(active, key));
        let stopping = row_state.is_some_and(|r| r.cancelling_subagents.contains(&sub.session_key));
        let cancel_error = row_state
            .and_then(|r| r.subagent_errors.get(&sub.session_key))
            .map(|code| crate::host::live::label(code, t));
        let child_row_id = sub.row_id;
        let cancel_session_id = sub.session_key.clone();
        let row_title = sub.title.clone();

        let mut info = col().flex_1().min_w_0().gap(px(2.)).child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .child(title(row_title.clone(), t))
                .child(pill(
                    t.tr("subagent", "子智能体"),
                    t.c("bg-hover"),
                    t.c("text-tertiary"),
                    t,
                ))
                .child(state_pill(state, t)),
        );
        if running {
            info = info.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        hint(
                            if waiting {
                                t.tr("Waiting for your answer", "等你回答")
                            } else {
                                t.tr("Working in child session", "子会话运行中")
                            },
                            t,
                        )
                        .flex_1()
                        .truncate(),
                    )
                    .when(!waiting, |r| r.child(working_dots(t.c("success"), t))),
            );
        }

        let stop_btn = running.then(|| {
            action(
                ("board-subagent-stop", sub_ix),
                Some("StopCircleIcon"),
                if stopping {
                    t.tr("Stopping…", "停止中…")
                } else {
                    t.tr("Stop", "停止")
                },
                t,
            )
            .h(px(t.ui + 7.))
            .px(px(6.))
            .bg(t.c("danger-tint"))
            .border_color(t.c("danger-border"))
            .text_color(t.c("danger"))
            .when(stopping, |b| b.opacity(0.6))
            .when(!stopping, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cancel_board_subagent(active, cancel_session_id.clone(), cx);
                }))
            })
        });

        let split_btn = (child_row_id != active && !self.split.contains(child_row_id)).then(|| {
            icon_button(
                ("board-subagent-split", sub_ix),
                "Layout2ColumnIcon",
                t.tr("Open beside in split view", "在分屏右侧并排打开"),
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_session_in_split(child_row_id, false, window, cx);
            }))
        });

        let line = trigger(("board-subagent", sub_ix), row_title.clone(), t)
            .w_full()
            .min_w_0()
            .gap(px(8.))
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
            .child(mark(
                sub.agent,
                t.c("bg-hover"),
                agent_mark_color(sub.agent, t),
            ))
            .child(info)
            .when_some(split_btn, |d, btn| d.child(btn))
            .when_some(stop_btn, |d, btn| d.child(btn))
            .tooltip(move |w, cx| Tooltip::new(row_title.clone()).build(w, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_session(child_row_id, window, cx);
            }));

        col()
            .w_full()
            .min_w_0()
            .gap(px(3.))
            .child(line)
            .when_some(cancel_error, |d, err| {
                d.child(hint(err, t).px(px(10.)).text_color(t.c("danger")))
            })
    }

    pub(super) fn board_item(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if let Some(sub_ix) = super::state::BoardState::decode_subagent_row(ix) {
            return self.board_subagent_row(sub_ix, cx);
        }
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
                let row_key = self.live_board_row_key(active);
                let row_state = row_key
                    .as_ref()
                    .and_then(|key| self.live_board.row_for(active, key));
                let live_ref = row_state.and_then(|r| r.github_refs.get(&reference.url));
                let watch = row_state.and_then(|r| r.autofix.get(&reference.url));
                let af_pending =
                    row_state.is_some_and(|r| r.autofix_pending.contains(&reference.url));
                let af_error = row_state
                    .and_then(|r| r.autofix_errors.get(&reference.url))
                    .map(|code| crate::host::live::label(code, t));

                let (glyph, fallback_kind) = match reference.kind {
                    GitHubRefKind::Pull => ("GitPullRequestIcon", "PR"),
                    GitHubRefKind::Issue => ("RadioButtonIcon", "Issue"),
                    GitHubRefKind::Stack => ("Layers01Icon", "Stack"),
                };
                let display_title = live_ref
                    .and_then(|r| r.title.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        format!(
                            "{}/{} {}",
                            reference.owner,
                            reference.repo,
                            reference.display_num()
                        )
                    });
                let ref_num = live_ref
                    .and_then(|r| r.number)
                    .map(|n| {
                        if reference.kind == GitHubRefKind::Stack {
                            format!("Stack #{n}")
                        } else {
                            format!("#{n}")
                        }
                    })
                    .unwrap_or_else(|| reference.display_num());

                let (status_label, status_bg, status_fg) =
                    github_status_badge(live_ref, fallback_kind, t);
                let active_phase = watch.map(|w| w.phase.as_str()).filter(|p| *p != "idle");
                let show_autofix = self.live.is_some()
                    && live_ref.is_some_and(|r| {
                        r.kind == GitHubRefStatusKind::Pull
                            && (r.auto_fix_eligible
                                || (r.state.as_deref() == Some("open") && active_phase.is_some()))
                    });

                let diff_metric = live_ref.and_then(|r| {
                    (r.kind == GitHubRefStatusKind::Pull && (r.additions > 0 || r.deletions > 0))
                        .then_some((r.additions, r.deletions))
                });
                let subtitle = github_subtitle(live_ref, watch, t);

                let af_btn = show_autofix.then(|| {
                    let url = reference.url.clone();
                    let is_halted = active_phase == Some("halted");
                    let is_active = active_phase.is_some();
                    let af_label = if af_pending {
                        t.tr("…", "…")
                    } else if is_halted {
                        t.tr("Retry", "重试")
                    } else if is_active {
                        match active_phase {
                            Some("fixing") => t.tr("Fixing", "修复中"),
                            Some("pushed") => t.tr("Pushed", "已推送"),
                            _ => t.tr("AutoFix", "自动修"),
                        }
                    } else {
                        t.tr("AutoFix", "自动修")
                    };
                    action(("board-ref-autofix", ix), Some("FlashIcon"), af_label, t)
                        .h(px(t.ui + 6.))
                        .px(px(6.))
                        .when(is_halted, |b| {
                            b.bg(t.c("warning-tint"))
                                .border_color(t.c("warning"))
                                .text_color(t.c("warning"))
                        })
                        .when(is_active && !is_halted, |b| {
                            b.bg(t.c("success-tint"))
                                .border_color(t.c("success"))
                                .text_color(t.c("success"))
                        })
                        .when(af_pending, |b| b.opacity(0.6))
                        .when(!af_pending, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if is_halted {
                                    this.retry_board_autofix(active, url.clone(), cx);
                                } else {
                                    this.toggle_board_autofix(active, url.clone(), !is_active, cx);
                                }
                            }))
                        })
                });

                let tip = reference.url.clone();
                let mut info = col().flex_1().min_w_0().gap(px(2.)).child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(5.))
                        .child(title(display_title, t))
                        .child(
                            hint(ref_num, t)
                                .flex_none()
                                .font_family(self.settings.code_family()),
                        )
                        .when_some(diff_metric, |r, (add, del)| {
                            r.child(
                                row()
                                    .flex_none()
                                    .gap(px(3.))
                                    .font_family(self.settings.code_family())
                                    .text_size(px(10.5))
                                    .child(
                                        div()
                                            .text_color(t.c("code-success"))
                                            .child(format!("+{add}")),
                                    )
                                    .child(
                                        div()
                                            .text_color(t.c("code-danger"))
                                            .child(format!("-{del}")),
                                    ),
                            )
                        })
                        .child(pill(status_label, status_bg, status_fg, t)),
                );
                if let Some(sub_text) = subtitle {
                    info = info.child(
                        hint(sub_text, t)
                            .truncate()
                            .font_family(self.settings.code_family()),
                    );
                }

                body = body
                    .child(
                        trigger(("board-ref", ix), reference.url.clone(), t)
                            .w_full()
                            .min_w_0()
                            .p(px(8.))
                            .gap(px(8.))
                            .aria_expanded(open)
                            .when(open, |d| d.bg(t.c("bg-selected")))
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .child(mark(glyph, status_bg, status_fg))
                            .child(info)
                            .when_some(af_btn, |d, btn| d.child(btn))
                            .on_click(toggle),
                    )
                    .when(!open, |d| {
                        d.when_some(af_error, |d, err| {
                            d.child(hint(err, t).px(px(10.)).text_color(t.c("danger")))
                        })
                    })
                    .when(open, |d| {
                        d.child(self.reference_detail(msg, reference, live_ref, watch, cx))
                    });
            }
            Entry::Artifact { name, .. } => {
                let live_art = self
                    .live
                    .is_some()
                    .then(|| {
                        self.live_artifacts
                            .items
                            .iter()
                            .find(|a| {
                                a.deleted_at.is_none()
                                    && (a.id == *name || a.title.eq_ignore_ascii_case(name))
                            })
                            .map(|a| (a.id.clone(), a.title.clone(), a.version, a.kind.icon_name()))
                    })
                    .flatten();
                let (display_name, glyph, version_lbl, open_art_id) = match live_art {
                    Some((id, title, version, kind_icon)) => {
                        (title, kind_icon, Some(format!("v{version}")), Some(id))
                    }
                    None => (name.clone(), artifact_icon(name), None, None),
                };
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(4.))
                        .child(
                            trigger(("board-tool-artifact", ix), display_name.clone(), t)
                                .flex_1()
                                .min_w_0()
                                .p(px(8.))
                                .gap(px(10.))
                                .child(artifact_mark(glyph, t))
                                .child(title(display_name, t))
                                .when_some(version_lbl, |r, v| r.child(hint(v, t).flex_none()))
                                .child(icon("ArrowUpRight01Icon", 12., t.c("text-tertiary")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(art_id) = open_art_id.clone()
                                        && this.services_ready()
                                    {
                                        this.navigate(Page::Artifacts, window, cx);
                                        this.ensure_live_artifacts_loaded(cx);
                                        this.open_live_artifact(art_id, cx);
                                    } else {
                                        this.locate_board_message(active, msg, window, cx);
                                    }
                                })),
                        )
                        .child(self.locate_button(msg, cx)),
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
        live_ref: Option<&GitHubRefStatus>,
        watch: Option<&AutoFixWatchView>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active = self.active;
        let url = reference.url.clone();
        let external = url.clone();
        let refresh_url = url.clone();
        let row_key = self.live_board_row_key(active);
        let row_state = row_key
            .as_ref()
            .and_then(|key| self.live_board.row_for(active, key));
        let af_error = row_state
            .and_then(|r| r.autofix_errors.get(&reference.url))
            .map(|code| crate::host::live::label(code, t));

        let checks_summary = live_ref.and_then(|r| {
            if r.kind != GitHubRefStatusKind::Pull {
                return None;
            }
            let total = r.checks_passed + r.checks_failed + r.checks_pending;
            if total == 0 {
                return None;
            }
            if t.zh {
                Some(format!(
                    "CI 检查：{} 通过 · {} 失败 · {} 进行中",
                    r.checks_passed, r.checks_failed, r.checks_pending
                ))
            } else {
                Some(format!(
                    "Checks: {} passed · {} failed · {} pending",
                    r.checks_passed, r.checks_failed, r.checks_pending
                ))
            }
        });
        let af_note = watch.and_then(|w| {
            if w.phase == "idle" {
                return None;
            }
            w.halt_reason
                .clone()
                .or_else(|| w.summary.clone())
                .or_else(|| {
                    Some(match w.phase.as_str() {
                        "watching" => t
                            .tr(
                                "AutoFix is watching CI & reviews.",
                                "AutoFix 正在监控 CI 与评审。",
                            )
                            .to_owned(),
                        "fixing" => t
                            .tr("AutoFix is preparing a fix…", "AutoFix 正在修复中…")
                            .to_owned(),
                        "pushed" => t
                            .tr("AutoFix pushed a fix commit.", "AutoFix 已推送修复提交。")
                            .to_owned(),
                        "halted" => t
                            .tr(
                                "AutoFix paused after failures.",
                                "AutoFix 已暂停，可点击重试。",
                            )
                            .to_owned(),
                        _ => String::new(),
                    })
                })
                .filter(|s| !s.is_empty())
        });

        detail(t)
            .when(self.live.is_none(), |d| {
                d.child(hint(
                    t.tr(
                        "GitHub status is unavailable in this preview.",
                        "预览模式下无法获取 GitHub 状态。",
                    ),
                    t,
                ))
            })
            .when_some(checks_summary, |d, line| d.child(hint(line, t)))
            .when_some(af_note, |d, note| {
                let halted = watch.is_some_and(|w| w.phase == "halted");
                d.child(
                    hint(note, t)
                        .when(halted, |h| h.text_color(t.c("warning")))
                        .when(!halted, |h| h.text_color(t.c("success"))),
                )
            })
            .when_some(af_error, |d, err| {
                d.child(hint(err, t).text_color(t.c("danger")))
            })
            .child(
                hint(url.clone(), t)
                    .truncate()
                    .font_family(self.settings.code_family()),
            )
            .child(
                detail_actions()
                    .when(self.live.is_some(), |acts| {
                        acts.child(
                            action(
                                ("board-ref-refresh", msg),
                                Some("RefreshIcon"),
                                t.tr("Refresh", "刷新"),
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.refresh_board_github(
                                        active,
                                        vec![refresh_url.clone()],
                                        true,
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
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
                    if self.live.is_some() {
                        t.tr(
                            "Tracked from conversation transcript; cannot be stopped individually.",
                            "此命令来自对话记录，无法单独停止。",
                        )
                    } else {
                        t.tr(
                            "This preview cannot stop individual tasks.",
                            "当前预览无法单独停止此任务。",
                        )
                    },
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
        let row_state = row_key
            .as_ref()
            .and_then(|key| self.live_board.row_for(active, key));
        let live_output = row_state.and_then(|r| r.outputs.get(&task.id));
        let stopping = row_state.is_some_and(|r| r.stopping.contains(&task.id));
        let stop_requested = row_state.is_some_and(|r| r.stop_requested.contains(&task.id));
        let stop_error = row_state
            .and_then(|r| r.stop_errors.get(&task.id))
            .map(|code| crate::host::live::label(code, t));
        let subtitle_source = live_output
            .filter(|out| !out.text.is_empty())
            .map(|out| out.text.as_ref())
            .or_else(|| {
                (!item.fallback_output.is_empty()).then_some(item.fallback_output.as_ref())
            });
        let fire_at = task
            .schedule
            .as_ref()
            .filter(|s| s.mode == ScheduleMode::Timer)
            .and_then(|s| s.fire_at);
        let metric = format_task_metric(
            task.started_at,
            task.ended_at,
            fire_at,
            state.live(),
            now_unix_ms(),
        );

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
                .when_some(metric, |d, text| d.child(hint(text, t).flex_none()))
                .child(state_pill(state, t)),
        );
        if state.live() && !compact {
            let subtitle = subtitle_source
                .and_then(last_line)
                .or_else(|| task.command.clone())
                .unwrap_or_else(|| t.tr("Running", "运行中").to_owned());
            info = info.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(5.))
                    .when(subtitle_source.is_some(), |r| {
                        r.child(working_dots(t.c("success"), t))
                    })
                    .child(hint(title_for_command(&subtitle), t).flex_1().truncate()),
            );
        }

        // Upstream TaskLive places an explicit direct Stop / Request cancel button right on the row.
        let inline_stop = (task.status == TaskStatus::Running).then(|| {
            let stop_id = task.id.clone();
            match task.stop_capability {
                StopCapability::None => pill(
                    t.tr("Cannot stop", "不可直停"),
                    t.c("bg-hover"),
                    t.c("text-tertiary"),
                    t,
                )
                .into_any_element(),
                StopCapability::AskAgent => action(
                    ("board-bg-row-stop", ix),
                    Some("Message01Icon"),
                    if stopping {
                        t.tr("Requesting…", "请求中…")
                    } else if stop_requested {
                        t.tr("Requested", "已请求")
                    } else {
                        t.tr("Request cancel", "请求取消")
                    },
                    t,
                )
                .h(px(t.ui + 7.))
                .px(px(6.))
                .when(stopping, |b| b.opacity(0.6))
                .when(!stopping, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_board_task(active, stop_id.clone(), cx);
                    }))
                })
                .into_any_element(),
                StopCapability::Native | StopCapability::ProcessTree => action(
                    ("board-bg-row-stop", ix),
                    Some("StopCircleIcon"),
                    if stopping {
                        t.tr("Stopping…", "停止中…")
                    } else {
                        t.tr("Stop", "停止")
                    },
                    t,
                )
                .h(px(t.ui + 7.))
                .px(px(6.))
                .bg(t.c("danger-tint"))
                .border_color(t.c("danger-border"))
                .text_color(t.c("danger"))
                .when(stopping, |b| b.opacity(0.6))
                .when(!stopping, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_board_task(active, stop_id.clone(), cx);
                    }))
                })
                .into_any_element(),
            }
        });

        let toggle_id = task.id.clone();
        let readable = task.output_readable;
        let is_live = task.status == TaskStatus::Running;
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
            .when_some(inline_stop, |d, btn| d.child(btn))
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
                    if is_live {
                        this.ensure_board_task_poll(active, toggle_id.clone(), cx);
                    }
                } else if !opening && this.board.logs.is_none() {
                    this.stop_board_task_poll();
                }
                this.board.list.remeasure();
                cx.notify();
            }));

        col()
            .w_full()
            .min_w_0()
            .gap(px(3.))
            .child(detail_toggle)
            .when(!open, |d| {
                d.when_some(stop_error, |d, err| {
                    d.child(hint(err, t).px(px(10.)).text_color(t.c("danger")))
                })
            })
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
        let line_count = output.lines().count();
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
        let earlier_error = live_output
            .and_then(|o| o.earlier_error.as_deref())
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

        let preview_log_id = task.id.clone();
        let output_heading = row()
            .w_full()
            .gap(px(6.))
            .child(hint(t.tr("Output", "输出"), t))
            .when(live || output_loading, |d| {
                d.child(working_dots(t.c("success"), t))
            })
            .when(live && task.output_readable, |d| d.child(hint("· 2s", t)))
            .child(
                row()
                    .ml_auto()
                    .gap(px(3.))
                    .child(hint(t.tr("Expand", "展开"), t))
                    .child(icon("ArrowUpRight01Icon", 11., t.c("text-tertiary"))),
            );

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

        let preview_foot = if line_count > 0 {
            if t.zh {
                format!("{line_count} 行")
            } else if line_count == 1 {
                "1 line".to_owned()
            } else {
                format!("{line_count} lines")
            }
        } else if live && task.output_readable {
            t.tr("Live output updates automatically", "实时输出自动刷新")
                .to_owned()
        } else {
            String::new()
        };

        box_el = box_el.child(
            col()
                .id(("board-bg-preview", ix))
                .w_full()
                .gap(px(4.))
                .p(px(7.))
                .rounded(px(6.))
                .bg(t.c("bg-code-block"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .cursor_pointer()
                .hover(|s| s.border_color(t.c("border-default")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_board_bg_logs(preview_log_id.clone(), window, cx);
                }))
                .child(output_heading)
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .font_family(code)
                        .line_clamp(8)
                        .child(preview_text),
                )
                .when(!preview_foot.is_empty(), |d| d.child(hint(preview_foot, t))),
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

        if let Some(err) = earlier_error {
            let retry_id = task.id.clone();
            let offset = earlier_offset;
            box_el = box_el.child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(hint(err, t).flex_1().text_color(t.c("danger")))
                    .when_some(offset, |r, off| {
                        r.child(
                            action(
                                ("board-bg-earlier-retry", ix),
                                Some("RefreshIcon"),
                                t.tr("Retry earlier", "重试加载更早"),
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.request_board_task_output(
                                        active,
                                        retry_id.clone(),
                                        Some(off),
                                        true,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            );
        }

        if live && !task.output_readable {
            let note = match task.stop_capability {
                StopCapability::ProcessTree => Some(if self.is_remote_workspace() {
                    t.tr(
                        "Stopping terminates the remote process tree directly.",
                        "停止将直接结束远端进程树。",
                    )
                } else {
                    t.tr(
                        "Stopping terminates the local process tree directly.",
                        "停止将直接结束本机进程树。",
                    )
                }),
                StopCapability::AskAgent => Some(t.tr(
                    "Request cancel asks the agent to cancel this task.",
                    "请求取消会通知智能体取消该任务。",
                )),
                StopCapability::None => Some(t.tr(
                    "This task cannot be stopped from the board.",
                    "此任务不支持在看板中停止。",
                )),
                StopCapability::Native => None,
            };
            if let Some(note) = note {
                box_el = box_el.child(hint(note, t));
            }
        } else if live && task.stop_capability == StopCapability::None {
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
            if stopping {
                acts = acts.child(pill(
                    if is_ask {
                        t.tr("Requesting…", "正在请求取消…")
                    } else {
                        t.tr("Stopping…", "正在停止…")
                    },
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
                            if stop_requested {
                                t.tr("Cancel requested", "已请求取消")
                            } else {
                                t.tr("Request cancel", "请求取消")
                            }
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
                        this.stop_board_task(active, stop_id.clone(), cx);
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

fn github_status_badge(
    live: Option<&GitHubRefStatus>,
    fallback: &'static str,
    t: Theme,
) -> (&'static str, gpui::Hsla, gpui::Hsla) {
    let Some(r) = live else {
        return (fallback, t.c("bg-hover"), t.c("text-secondary"));
    };
    match r.kind {
        GitHubRefStatusKind::Pull => match r.state.as_deref() {
            Some("merged") => (
                t.tr("Merged", "已合并"),
                t.c("kind-document-tint"),
                t.c("kind-document"),
            ),
            Some("closed") => (
                t.tr("Closed", "已关闭"),
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ),
            Some("draft") => (
                t.tr("Draft", "草稿"),
                t.c("bg-hover"),
                t.c("text-secondary"),
            ),
            _ => {
                if r.checks_state.as_deref() == Some("failing") {
                    (
                        t.tr("CI failing", "检查失败"),
                        t.c("danger-tint"),
                        t.c("danger"),
                    )
                } else if r.review.as_deref() == Some("changes_requested") {
                    (
                        t.tr("Changes", "需修改"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )
                } else if r.checks_state.as_deref() == Some("pending") {
                    (
                        t.tr("CI pending", "检查中"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )
                } else if r.review.as_deref() == Some("approved") {
                    (
                        t.tr("Approved", "已通过"),
                        t.c("success-tint"),
                        t.c("success"),
                    )
                } else {
                    (t.tr("Open", "开放"), t.c("success-tint"), t.c("success"))
                }
            }
        },
        GitHubRefStatusKind::Issue => match r.state.as_deref() {
            Some("completed") => (
                t.tr("Done", "已完成"),
                t.c("kind-document-tint"),
                t.c("kind-document"),
            ),
            Some("not_planned") => (
                t.tr("Closed", "未计划"),
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ),
            _ => (t.tr("Open", "开放"), t.c("success-tint"), t.c("success")),
        },
        GitHubRefStatusKind::Stack => match r.state.as_deref() {
            Some("closed") => (
                t.tr("Closed", "已关闭"),
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ),
            _ => (
                t.tr("Stack", "栈"),
                t.c("kind-document-tint"),
                t.c("kind-document"),
            ),
        },
        GitHubRefStatusKind::Unavailable => (fallback, t.c("bg-hover"), t.c("text-tertiary")),
    }
}

fn github_subtitle(
    live: Option<&GitHubRefStatus>,
    watch: Option<&AutoFixWatchView>,
    t: Theme,
) -> Option<String> {
    if let Some(w) = watch
        && matches!(w.phase.as_str(), "fixing" | "pushed" | "halted")
        && let Some(note) = w.halt_reason.as_deref().or(w.summary.as_deref())
        && !note.trim().is_empty()
    {
        return Some(note.to_owned());
    }
    let r = live?;
    match r.kind {
        GitHubRefStatusKind::Pull => {
            let head = r.head.as_deref().unwrap_or("");
            let base = r.base.as_deref().unwrap_or("");
            if !head.is_empty() && !base.is_empty() {
                Some(format!("{head} → {base}"))
            } else {
                None
            }
        }
        GitHubRefStatusKind::Issue => {
            if let Some(pr_num) = r.closed_by_number {
                Some(if t.zh {
                    format!("由 #{pr_num} 关闭")
                } else {
                    format!("Closed by #{pr_num}")
                })
            } else if !r.labels.is_empty() {
                Some(r.labels.join(" · "))
            } else if r.comments > 0 {
                Some(if t.zh {
                    format!("{} 条评论", r.comments)
                } else if r.comments == 1 {
                    "1 comment".to_owned()
                } else {
                    format!("{} comments", r.comments)
                })
            } else {
                None
            }
        }
        GitHubRefStatusKind::Stack => {
            let mut parts = Vec::new();
            if let Some(base) = r.base.as_deref().filter(|s| !s.is_empty()) {
                parts.push(format!("→ {base}"));
            }
            if r.item_count > 0 {
                parts.push(format!("{} PRs", r.item_count));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        GitHubRefStatusKind::Unavailable => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn github_subtitle_prefers_active_watch_note_and_falls_back_to_ref_metadata() {
        let pr: GitHubRefStatus = serde_json::from_value(json!({
            "kind": "pull",
            "url": "https://github.com/Fox/Kettu/pull/7",
            "head": "feat/remote",
            "base": "main",
            "state": "open"
        }))
        .expect("pr status");
        let watch_halted: AutoFixWatchView = serde_json::from_value(json!({
            "prUrl": "https://github.com/Fox/Kettu/pull/7",
            "phase": "halted",
            "summary": "Summary fallback",
            "haltReason": "Tests failed twice"
        }))
        .expect("halted watch");
        assert_eq!(
            github_subtitle(Some(&pr), Some(&watch_halted), test_theme(false)).as_deref(),
            Some("Tests failed twice")
        );

        let watch_blank: AutoFixWatchView = serde_json::from_value(json!({
            "prUrl": "https://github.com/Fox/Kettu/pull/7",
            "phase": "fixing",
            "summary": "   "
        }))
        .expect("blank watch");
        assert_eq!(
            github_subtitle(Some(&pr), Some(&watch_blank), test_theme(false)).as_deref(),
            Some("feat/remote → main")
        );

        let watch_watching: AutoFixWatchView = serde_json::from_value(json!({
            "prUrl": "https://github.com/Fox/Kettu/pull/7",
            "phase": "watching",
            "summary": "Watching CI"
        }))
        .expect("watching watch");
        assert_eq!(
            github_subtitle(Some(&pr), Some(&watch_watching), test_theme(false)).as_deref(),
            Some("feat/remote → main")
        );
    }
}
