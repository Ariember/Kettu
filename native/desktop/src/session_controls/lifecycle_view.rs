//! GPUI views for enterprise session lifecycle controls:
//! - Prepared-session pre-warm status & click actions on New Session rows
//! - Streaming-draft banner & quick actions while a turn runs
//! - Dispatch-remote outcome pill with one-click session open
//! - Session lifecycle action strip (Dispatch / Wake agent / Close agent)
//! - Interactive Dispatch Remote modal dialog (`sessions.dispatchRemote`)
//! - Guarded Close Session confirmation dialog (`sessions.close`)
use gpui::{Context, Div, Focusable as _, FontWeight, MouseButton, div, prelude::*, px};
use gpui_component::input::{Input, Textarea};

use super::{
    ClosePrompt, DispatchPermissionMode, DispatchRemoteModal, DispatchRemoteOutcome, PreparedPhase,
    StreamingDraftRow,
};
use crate::{
    Workbench,
    host::live,
    ui::{Theme, col, dialog_shadow, icon, row},
};

fn pill_button(
    id: (&'static str, usize),
    glyph: Option<&'static str>,
    label: impl Into<String>,
    active: bool,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<Div> {
    let fg = if !enabled {
        t.c("shell-faint")
    } else if active {
        t.c("shell-accent")
    } else {
        t.c("shell-ink")
    };
    let bg = if active {
        t.c("bg-subtle")
    } else {
        t.c("bg-surface")
    };
    let border = if active {
        t.c("shell-accent")
    } else {
        t.c("border-default")
    };
    row()
        .id(id)
        .h(px(24.))
        .px(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(t.c("bg-subtle")))
        })
        .when_some(glyph, |d, name| d.child(icon(name, 12.5, fg)))
        .child(label.into())
}

fn primary_button(
    id: (&'static str, usize),
    glyph: Option<&'static str>,
    label: impl Into<String>,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<Div> {
    let fg = if enabled {
        t.c("tone-amber")
    } else {
        t.c("shell-faint")
    };
    row()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .gap(px(5.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("tone-amber-edge"))
        .bg(t.c("tone-amber-fill"))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("tone-amber-edge").opacity(0.35)))
        })
        .when_some(glyph, |d, name| d.child(icon(name, 13., fg)))
        .child(label.into())
}

impl Workbench {
    /// Renders the prepared-session status & action strip on New Session draft rows.
    pub(super) fn render_prepared_strip(
        &self,
        id: usize,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let interactive = self.services_ready();
        let target = self.draft_prepare_target(id);
        let phase = &self.session_controls.lifecycle.prepared;

        let (glyph, color, summary, actions) = match phase {
            PreparedPhase::Opening { agent_id, .. } => {
                let text = if t.zh {
                    format!("正在提前预热 {agent_id} 会话...")
                } else {
                    format!("Pre-warming {agent_id} session...")
                };
                let acts = row().gap(px(6.)).child(
                    pill_button(
                        ("sc-prep-cancel", id),
                        None,
                        t.tr("Discard", "取消预热"),
                        false,
                        interactive,
                        t,
                    )
                    .when(interactive, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.discard_prepared_session(cx);
                        }))
                    }),
                );
                ("Clock01Icon", t.c("shell-accent"), text, acts)
            }
            PreparedPhase::Ready(prep) => {
                let model_tag = prep
                    .options
                    .iter()
                    .find(|o| o.category.as_deref() == Some("model"))
                    .and_then(|o| {
                        o.value
                            .as_str()
                            .filter(|v| !v.is_empty())
                            .map(|v| format!("{}: {v}", o.name))
                    });
                let notice_tail = prep
                    .notices
                    .first()
                    .map(|n| format!(" · {n}"))
                    .unwrap_or_default();
                let text = if t.zh {
                    match model_tag {
                        Some(tag) => format!(
                            "已预热 {}（{}，{} 条命令）{}",
                            prep.agent_id, tag, prep.command_count, notice_tail
                        ),
                        None => format!(
                            "已提前建好 {} 预热会话（{} 项配置，{} 条命令）{}",
                            prep.agent_id,
                            prep.options.len(),
                            prep.command_count,
                            notice_tail
                        ),
                    }
                } else {
                    match model_tag {
                        Some(tag) => format!(
                            "Prepared {} ({}, {} commands){}",
                            prep.agent_id, tag, prep.command_count, notice_tail
                        ),
                        None => format!(
                            "Prepared {} session ready ({} options, {} commands){}",
                            prep.agent_id,
                            prep.options.len(),
                            prep.command_count,
                            notice_tail
                        ),
                    }
                };
                let acts = row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        pill_button(
                            ("sc-prep-refresh", id),
                            Some("RefreshIcon"),
                            t.tr("Refresh", "重新预热"),
                            false,
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.prepare_for_draft_row(id, true, cx);
                            }))
                        }),
                    )
                    .child(
                        pill_button(
                            ("sc-prep-discard", id),
                            None,
                            t.tr("Discard", "释放预热"),
                            false,
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.discard_prepared_session(cx);
                            }))
                        }),
                    );
                ("CheckmarkCircle02Icon", t.c("shell-accent"), text, acts)
            }
            PreparedPhase::Failed {
                agent_id, error, ..
            } => {
                let reason = live::label(error, t);
                let text = if t.zh {
                    format!("预热 {agent_id} 失败（{reason}），发送时将自动重试。")
                } else {
                    format!(
                        "Could not pre-warm {agent_id} ({reason}); first send will start normally."
                    )
                };
                let acts = row()
                    .gap(px(6.))
                    .child(
                        pill_button(
                            ("sc-prep-retry", id),
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试预热"),
                            false,
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.retry_prepare_session(cx);
                            }))
                        }),
                    )
                    .child(
                        pill_button(
                            ("sc-prep-clear-err", id),
                            None,
                            t.tr("Dismiss", "忽略"),
                            false,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.discard_prepared_session(cx);
                        })),
                    );
                ("AlertCircleIcon", t.c("tone-amber"), text, acts)
            }
            PreparedPhase::Idle => {
                let (agent_id, _) = target?;
                let text = if t.zh {
                    format!("可提前为 {agent_id} 预建会话，减少首轮等待")
                } else {
                    format!("Pre-warm a {agent_id} session for faster first send")
                };
                let acts = row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        pill_button(
                            ("sc-prep-start", id),
                            Some("RefreshIcon"),
                            t.tr("Pre-warm", "提前建会话"),
                            false,
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.prepare_for_draft_row(id, false, cx);
                            }))
                        }),
                    )
                    .child(
                        pill_button(
                            ("sc-prep-returned", id),
                            None,
                            t.tr("Returned draft", "恢复退回草稿"),
                            false,
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.take_returned_messages(None, cx);
                            }))
                        }),
                    )
                    .child(
                        pill_button(
                            ("sc-prep-inactive", id),
                            None,
                            if self.session_controls.idle_archive.waiting() {
                                t.tr("Review auto-archive", "查看自动归档")
                            } else {
                                t.tr("Auto-archive settings", "自动归档设置")
                            },
                            self.session_controls.idle_archive.waiting(),
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.open_idle_archive_settings(window, cx);
                            }))
                        }),
                    );
                ("Clock01Icon", t.c("shell-muted"), text, acts)
            }
        };

        let lead = row()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .child(icon(glyph, 13.5, color))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(summary),
            );

        Some(
            div().w_full().child(
                col()
                    .id(("sc-prepared-strip", id))
                    .min_w_0()
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(if narrow {
                        col()
                            .min_w_0()
                            .w_full()
                            .gap(px(6.))
                            .child(lead)
                            .child(row().w_full().justify_end().child(actions))
                    } else {
                        row()
                            .min_w_0()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(lead)
                            .child(actions)
                    }),
            ),
        )
    }

    /// Renders streaming-draft indicator when the user is editing a draft while a turn streams.
    pub(super) fn render_streaming_draft_banner(
        &self,
        id: usize,
        draft: &StreamingDraftRow,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !draft.while_streaming {
            return None;
        }
        let t = self.theme;
        let text = if t.zh {
            format!(
                "流式输出中 · 已暂存 {} 字草稿（可外派给其他项目/电脑或待本轮结束发送）",
                draft.char_count
            )
        } else {
            format!(
                "Streaming turn · {} draft chars held (dispatch elsewhere or send after turn)",
                draft.char_count
            )
        };
        let lead = row()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .child(icon("Edit02Icon", 13.5, t.c("shell-accent")))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(text),
            );
        let actions = row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                pill_button(
                    ("sc-sd-sync", id),
                    None,
                    t.tr("Sync drafts", "同步草稿"),
                    false,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.report_session_drafts(cx);
                    }))
                }),
            )
            .child(
                pill_button(
                    ("sc-sd-dispatch", id),
                    Some("ComputerIcon"),
                    t.tr("Dispatch...", "外派任务..."),
                    false,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.open_dispatch_remote_dialog(id, window, cx);
                    }))
                }),
            );
        Some(
            div().w_full().child(
                col()
                    .id(("sc-streaming-draft", id))
                    .min_w_0()
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(if narrow {
                        col()
                            .min_w_0()
                            .w_full()
                            .gap(px(6.))
                            .child(lead)
                            .child(row().w_full().justify_end().child(actions))
                    } else {
                        row()
                            .min_w_0()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(lead)
                            .child(actions)
                    }),
            ),
        )
    }

    /// Renders the result pill right after `sessions.dispatchRemote` succeeds.
    pub(super) fn render_dispatch_outcome_banner(
        &self,
        id: usize,
        outcome: &DispatchRemoteOutcome,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if outcome.origin_id != id {
            return None;
        }
        let t = self.theme;
        let text = if t.zh {
            format!(
                "已外派到 {}：{}",
                outcome.target_host_label, outcome.target_title
            )
        } else {
            format!(
                "Dispatched to {}: {}",
                outcome.target_host_label, outcome.target_title
            )
        };
        let lead = row()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .child(icon("CheckmarkCircle02Icon", 13.5, t.c("shell-accent")))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(text),
            );
        let can_open = outcome.target_row_id.is_some();
        let actions = row()
            .flex_wrap()
            .gap(px(6.))
            .when(can_open, |r| {
                r.child(
                    pill_button(
                        ("sc-disp-open", id),
                        Some("ArrowRight01Icon"),
                        t.tr("Open session", "打开会话"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dispatched_session(window, cx);
                    })),
                )
            })
            .child(
                pill_button(
                    ("sc-disp-dismiss", id),
                    None,
                    t.tr("Dismiss", "关闭"),
                    false,
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dismiss_dispatch_outcome(cx);
                })),
            );
        Some(
            div().w_full().child(
                col()
                    .id(("sc-dispatch-outcome", id))
                    .min_w_0()
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(if narrow {
                        col()
                            .min_w_0()
                            .w_full()
                            .gap(px(6.))
                            .child(lead)
                            .child(row().w_full().justify_end().child(actions))
                    } else {
                        row()
                            .min_w_0()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(lead)
                            .child(actions)
                    }),
            ),
        )
    }

    /// Compact clickable action bar for enterprise lifecycle actions on saved sessions:
    /// Dispatch Remote (`sessions.dispatchRemote`), Wake Agent (`sessions.attachEarly`),
    /// and Guarded Close Agent (`sessions.close`).
    pub(super) fn render_lifecycle_action_strip(
        &self,
        id: usize,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let session = self.sessions.get(id)?;
        if !session.session_available() || session.live.is_draft() {
            return None;
        }
        let t = self.theme;
        let is_child = session.live.is_child();
        let idle = !session.running && !session.waiting;
        let attached = self
            .session_controls
            .lifecycle
            .streaming_drafts
            .get(&id)
            .is_some_and(|d| d.attached_once);

        let mut bar = row()
            .id(("sc-lifecycle-bar", id))
            .min_w_0()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .px(px(2.));

        bar = bar.child(
            pill_button(
                ("sc-act-dispatch", id),
                Some("ComputerIcon"),
                if narrow {
                    t.tr("Dispatch", "外派")
                } else {
                    t.tr("Dispatch task...", "外派任务...")
                },
                false,
                interactive,
                t,
            )
            .when(interactive, |b| {
                b.on_click(cx.listener(move |this, _, window, cx| {
                    this.open_dispatch_remote_dialog(id, window, cx);
                }))
            }),
        );

        if idle {
            bar = bar.child(
                pill_button(
                    ("sc-act-wake", id),
                    Some("Clock01Icon"),
                    if attached {
                        t.tr("Agent warm", "已预热唤醒")
                    } else {
                        t.tr("Wake agent", "提前唤醒")
                    },
                    attached,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.attach_early_session(id, true, cx);
                    }))
                }),
            );
        }

        if session.live.agent_id.starts_with("gemini")
            && !session.live.is_scratch()
            && self
                .session_controls
                .row(id)
                .is_none_or(|r| r.gemini_trust.is_none())
        {
            bar = bar.child(
                pill_button(
                    ("sc-act-gemini-trust", id),
                    Some("FolderMark"),
                    t.tr("Trust folder", "信任目录"),
                    false,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.prompt_gemini_folder_trust(id, None, None, None, cx);
                    }))
                }),
            );
        }

        if !is_child {
            bar = bar.child(
                pill_button(
                    ("sc-act-close", id),
                    Some("Cancel01Icon"),
                    t.tr("Close agent", "释放进程"),
                    false,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.request_close_session(id, cx);
                    }))
                }),
            );
        }

        Some(div().w_full().child(bar))
    }

    pub(super) fn render_dispatch_remote_dialog(
        &self,
        modal: &DispatchRemoteModal,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let hosts = self.dispatch_host_choices();
        let is_remote_host = modal.target_host_id.is_some();
        let interactive = !modal.submitting && self.services_ready();

        let mut host_row = row().flex_wrap().gap(px(6.));
        for (idx, host) in hosts.iter().enumerate() {
            let selected = host.host_id == modal.target_host_id;
            let label = if host.online {
                host.name.clone()
            } else if t.zh {
                format!("{}（离线）", host.name)
            } else {
                format!("{} (offline)", host.name)
            };
            let host_id = host.host_id.clone();
            host_row = host_row.child(
                pill_button(
                    ("sc-disp-host", idx),
                    Some("ComputerIcon"),
                    label,
                    selected,
                    interactive && host.online,
                    t,
                )
                .when(interactive && host.online, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_dispatch_host(host_id.clone(), cx);
                    }))
                }),
            );
        }

        let project_section: Div = if is_remote_host {
            let focus = modal.remote_path_input.read(cx).focus_handle(cx);
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Target project folder", "目标项目目录")),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_text()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            focus.focus(window, cx);
                            cx.stop_propagation();
                        })
                        .child(
                            Input::new(&modal.remote_path_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .px_0()
                                .py_0()
                                .w_full()
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink")),
                        ),
                )
        } else {
            let mut proj_row = row().flex_wrap().gap(px(6.)).child(
                pill_button(
                    ("sc-disp-proj-none", 0),
                    None,
                    t.tr("No project (scratch)", "无项目（临时目录）"),
                    modal.target_project_path.is_none(),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.select_dispatch_project(None, cx);
                    }))
                }),
            );
            for (idx, proj) in modal.local_projects.iter().take(8).enumerate() {
                let selected = modal.target_project_path.as_deref() == Some(proj.path.as_str());
                let path = proj.path.clone();
                proj_row = proj_row.child(
                    pill_button(
                        ("sc-disp-proj", idx),
                        Some("FolderMark"),
                        proj.name.clone(),
                        selected,
                        interactive,
                        t,
                    )
                    .when(interactive, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.select_dispatch_project(Some(path.clone()), cx);
                        }))
                    }),
                );
            }
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Target project", "目标项目")),
                )
                .child(proj_row)
        };

        let mut agent_row = row().flex_wrap().gap(px(6.));
        for (idx, agent) in modal.local_agents.iter().take(8).enumerate() {
            let selected = modal.target_agent_id.as_deref() == Some(agent.id.as_str());
            let label = if agent.needs_sign_in() {
                if t.zh {
                    format!("{}（需登录）", agent.name)
                } else {
                    format!("{} (sign in)", agent.name)
                }
            } else {
                agent.name.clone()
            };
            let agent_id = agent.id.clone();
            agent_row = agent_row.child(
                pill_button(
                    ("sc-disp-agent", idx),
                    None,
                    label,
                    selected,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_dispatch_agent(agent_id.clone(), cx);
                    }))
                }),
            );
        }

        let mode_row = row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                pill_button(
                    ("sc-disp-mode-def", 0),
                    Some("Shield01Icon"),
                    t.tr("Default permissions", "默认权限"),
                    modal.permission_mode == DispatchPermissionMode::Default,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.set_dispatch_permission_mode(DispatchPermissionMode::Default, cx);
                    }))
                }),
            )
            .child(
                pill_button(
                    ("sc-disp-mode-full", 1),
                    Some("Shield01Icon"),
                    t.tr("Full access", "完全访问"),
                    modal.permission_mode == DispatchPermissionMode::FullAccess,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.set_dispatch_permission_mode(DispatchPermissionMode::FullAccess, cx);
                    }))
                }),
            )
            .child(
                pill_button(
                    ("sc-disp-wt", 2),
                    if modal.use_worktree {
                        Some("Tick02Icon")
                    } else {
                        None
                    },
                    t.tr("Isolated worktree", "独立工作树"),
                    modal.use_worktree,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_dispatch_worktree(cx);
                    }))
                }),
            )
            .child(
                pill_button(
                    ("sc-disp-ctx", 3),
                    if modal.include_context {
                        Some("Tick02Icon")
                    } else {
                        None
                    },
                    t.tr("Include session context", "附带来源摘要"),
                    modal.include_context,
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_dispatch_context(cx);
                    }))
                }),
            );

        let card = col()
            .id("sc-dispatch-remote-dialog")
            .w(px(520.))
            .max_w_full()
            .p(px(16.))
            .gap(px(10.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("ComputerIcon", 16., t.c("shell-accent")))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr(
                                        "Dispatch task to another project or computer",
                                        "外派任务到其他项目或电脑",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-faint"))
                            .child(modal.origin_title.clone()),
                    ),
            )
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Target computer", "目标电脑")),
                    )
                    .child(host_row),
            )
            .child(project_section)
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-muted"))
                            .child(if modal.loading_targets {
                                t.tr("Target agent (refreshing...)", "目标智能体（刷新中...）")
                            } else {
                                t.tr("Target agent", "目标智能体")
                            }),
                    )
                    .child(agent_row),
            )
            .child(mode_row)
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Task prompt", "外派任务内容")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_h(px(72.))
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_text()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Textarea::new(&modal.task_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .h(px(76.))
                                    .w_full()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-ink")),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "The dispatched session runs under the target computer's own credentials and permission rules.",
                        "外派会话将使用目标电脑自身的凭据与权限规则执行，完成后结果会回传到当前会话。",
                    )),
            )
            .when_some(modal.error.as_ref(), |d, err| {
                d.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-amber"))
                        .child(err.clone()),
                )
            })
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        pill_button(
                            ("sc-disp-cancel", 0),
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            !modal.submitting,
                            t,
                        )
                        .when(!modal.submitting, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_dispatch_remote_dialog(cx);
                            }))
                        }),
                    )
                    .child(
                        primary_button(
                            ("sc-disp-submit", 0),
                            Some("ArrowRight01Icon"),
                            if modal.submitting {
                                t.tr("Dispatching...", "正在外派...")
                            } else {
                                t.tr("Dispatch now", "立即外派")
                            },
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.submit_dispatch_remote(cx);
                            }))
                        }),
                    ),
            );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .bg(gpui::black().opacity(if t.dark { 0.55 } else { 0.25 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dismiss_session_controls_dialog(cx);
                }),
            )
            .child(card)
    }

    pub(super) fn render_close_session_dialog(
        &self,
        prompt: &ClosePrompt,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let session_id = prompt.session_id;
        let waiting_tail = if prompt.waiting > 0 {
            if t.zh {
                format!("（含 {} 项待确认请求）", prompt.waiting)
            } else {
                format!(" (including {} pending approval(s))", prompt.waiting)
            }
        } else {
            String::new()
        };
        let detail = if prompt.unverified {
            t.tr(
                "Could not verify running work. Closing the agent process now may interrupt active tasks.",
                "未能核实会话内是否有运行中任务，立即释放进程可能会中断活动工作。",
            )
            .to_owned()
        } else if prompt.turn && prompt.tasks > 0 {
            if t.zh {
                format!(
                    "当前回合正在执行{waiting_tail}，且有 {} 项后台任务。释放进程会立即停止它们，对话记录仍会保留。",
                    prompt.tasks
                )
            } else {
                format!(
                    "A turn is running{waiting_tail} with {} background task(s). Closing the agent stops them while keeping history.",
                    prompt.tasks
                )
            }
        } else if prompt.turn {
            if t.zh {
                format!("当前回合正在运行{waiting_tail}。释放进程会中止本轮，对话记录仍会保留。")
            } else {
                format!(
                    "A turn is currently running{waiting_tail}. Closing the agent stops it while keeping your conversation history."
                )
            }
        } else if t.zh {
            format!(
                "该会话有 {} 项活动任务{waiting_tail}。释放进程会停止它们，对话记录仍会保留。",
                prompt.tasks
            )
        } else {
            format!(
                "This session has {} active task(s){waiting_tail}. Closing the agent stops them while keeping history.",
                prompt.tasks
            )
        };

        let card = col()
            .id("sc-close-session-dialog")
            .w(px(400.))
            .max_w_full()
            .p(px(16.))
            .gap(px(12.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("AlertCircleIcon", 16., t.c("tone-amber")))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Close session agent process?", "释放会话智能体进程？")),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(detail),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        pill_button(
                            ("sc-close-cancel", 0),
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_close_dialog(cx);
                        })),
                    )
                    .child(
                        primary_button(
                            ("sc-close-confirm", 0),
                            None,
                            t.tr("Close agent", "确认释放"),
                            self.services_ready(),
                            t,
                        )
                        .when(self.services_ready(), |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_close_session(session_id, cx);
                            }))
                        }),
                    ),
            );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .bg(gpui::black().opacity(if t.dark { 0.55 } else { 0.25 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dismiss_session_controls_dialog(cx);
                }),
            )
            .child(card)
    }
}
