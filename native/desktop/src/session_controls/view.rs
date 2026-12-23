//! GPUI banners, cards, and confirmation dialogs for live session controls:
//! restart banner + conditional confirmation dialog, skipped project config
//! banner, MCP apply banner, Gemini folder trust banner, pending project hooks
//! card, scheduled continuation notice, dismissible notices, reference pills,
//! provider override indicator, and completed-subsession cleanup strip.
use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px};

use super::{
    DismissibleNotice, GeminiTrustPrompt, IdleArchivePrompt, PendingHooks, ProjectConfigSkipped,
    ProjectHooksDecision, ReferenceItem, RestartPrompt, RestartState, RestartWhen,
    SessionRowControls,
};
use crate::{
    Workbench,
    ui::{Theme, col, dialog_shadow, icon, row},
};

const NARROW_WIDTH: f32 = 460.;

fn ghost_button(
    id: (&'static str, usize),
    label: impl Into<String>,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let text = label.into();
    row()
        .id(id)
        .h(px(24.))
        .px(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled {
            t.c("shell-ink")
        } else {
            t.c("shell-faint")
        })
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(t.c("bg-subtle")))
        })
        .child(text)
}

fn accent_button(
    id: (&'static str, usize),
    glyph: Option<&'static str>,
    label: impl Into<String>,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if enabled {
        t.c("tone-amber")
    } else {
        t.c("shell-faint")
    };
    row()
        .id(id)
        .h(px(24.))
        .px(px(9.))
        .gap(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("tone-amber-edge"))
        .bg(t.c("tone-amber-fill"))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("tone-amber-edge").opacity(0.35)))
        })
        .when_some(glyph, |d, name| d.child(icon(name, 12.5, fg)))
        .child(label.into())
}

fn close_icon_button(id: (&'static str, usize), enabled: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(22.))
        .justify_center()
        .rounded(px(5.))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(t.c("bg-subtle")))
        })
        .child(icon("Cancel01Icon", 12., t.c("shell-muted")))
}

fn banner_shell(
    id: (&'static str, usize),
    narrow: bool,
    amber: bool,
    lead: Div,
    actions: Div,
    t: Theme,
) -> Stateful<Div> {
    let bg = if amber {
        t.c("tone-amber-fill")
    } else {
        t.c("bg-surface")
    };
    let border = if amber {
        t.c("tone-amber-edge")
    } else {
        t.c("border-default")
    };
    col()
        .id(id)
        .min_w_0()
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(if narrow {
            col()
                .min_w_0()
                .w_full()
                .gap(px(6.))
                .child(lead)
                .child(row().w_full().justify_end().gap(px(6.)).child(actions))
        } else {
            row()
                .min_w_0()
                .w_full()
                .justify_between()
                .gap(px(10.))
                .child(lead)
                .child(actions)
        })
}

fn skipped_config_copy(skipped: &ProjectConfigSkipped, t: Theme) -> &'static str {
    if skipped.instructions && skipped.mcp_count > 0 {
        t.tr(
            "Project instructions and MCP servers were skipped for this folder.",
            "此目录的项目说明与 MCP 服务已被跳过，当前未加载。",
        )
    } else if skipped.instructions {
        t.tr(
            "Project instruction files were skipped for this folder.",
            "此目录的项目说明文件已被跳过，当前未加载。",
        )
    } else if skipped.settings && skipped.mcp_count > 0 {
        t.tr(
            "Project settings and MCP servers were skipped for this folder.",
            "此目录的项目设置与 MCP 服务已被跳过，当前未加载。",
        )
    } else if skipped.mcp_count > 0 {
        t.tr(
            "Project MCP servers were skipped for this folder.",
            "此目录的项目 MCP 服务已被跳过，当前未加载。",
        )
    } else {
        t.tr(
            "Project settings were skipped for this folder.",
            "此目录的项目设置已被跳过，当前未加载。",
        )
    }
}

impl Workbench {
    /// Renders active session control banners/cards above the thread or composer
    /// (restart, skipped project config, MCP changes, Gemini folder trust,
    /// pending project hooks, auto-continue countdown, dismissible notices,
    /// provider/reference/subsession strip). Returns `None` when nothing applies.
    pub(crate) fn render_session_controls(
        &self,
        id: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.live.as_ref()?;
        let session = self.sessions.get(id)?;
        let narrow = width < NARROW_WIDTH;
        if session.live.is_draft() {
            return self.render_prepared_strip(id, narrow, cx);
        }
        if !session.session_available() {
            return None;
        }
        let busy = self.session_controls.is_busy(id);
        let interactive = !busy && self.services_ready();
        let row_state = self.session_controls.row(id);
        let completed_subs = self.completed_subsession_handles(id);

        let mut items: Vec<Div> = Vec::new();

        if let Some(draft) = self.session_controls.lifecycle.streaming_drafts.get(&id)
            && let Some(banner) =
                self.render_streaming_draft_banner(id, draft, narrow, interactive, cx)
        {
            items.push(banner);
        }
        if let Some(outcome) = self.session_controls.lifecycle.dispatch_outcome.as_ref()
            && let Some(banner) = self.render_dispatch_outcome_banner(id, outcome, narrow, cx)
        {
            items.push(banner);
        }

        if let Some(ctrl) = row_state {
            if let Some(banner) = self.render_restart_banner(id, ctrl, narrow, interactive, cx) {
                items.push(banner);
            }
            if let Some(skipped) = ctrl.project_config_skipped.as_ref()
                && !ctrl.config_banner_dismissed
            {
                items.push(self.render_project_config_banner(id, skipped, narrow, interactive, cx));
            }
            if !ctrl.mcp_changed.is_empty() {
                items.push(self.render_mcp_banner(id, &ctrl.mcp_changed, narrow, interactive, cx));
            }
            if let Some(prompt) = ctrl.gemini_trust.as_ref() {
                items.push(self.render_gemini_trust_banner(id, prompt, narrow, interactive, cx));
            }
            for (idx, hooks) in ctrl.pending_hooks.iter().enumerate() {
                items.push(self.render_project_hooks_card(id, idx, hooks, narrow, interactive, cx));
            }
            if let Some(continue_at) = ctrl.continue_at {
                items.push(self.render_continue_banner(id, continue_at, narrow, interactive, cx));
            }
            for (idx, notice) in ctrl.notices.iter().enumerate() {
                items.push(self.render_dismissible_notice(
                    id,
                    idx,
                    notice,
                    narrow,
                    interactive,
                    cx,
                ));
            }
            if let Some(strip) =
                self.render_meta_strip(id, ctrl, completed_subs.len(), narrow, interactive, cx)
            {
                items.push(strip);
            }
        } else if !completed_subs.is_empty() {
            items.push(self.render_completed_subsessions_banner(
                id,
                completed_subs.len(),
                narrow,
                interactive,
                cx,
            ));
        }

        if let Some(action_strip) = self.render_lifecycle_action_strip(id, narrow, interactive, cx)
        {
            items.push(action_strip);
        }

        if let Some(thought_bar) = self.render_live_thought_translations_bar(id, width, cx) {
            items.push(thought_bar);
        }

        if items.is_empty() {
            return None;
        }
        let mut stack = col().min_w_0().w_full().gap(px(6.));
        for item in items {
            stack = stack.child(item);
        }
        Some(stack)
    }

    fn render_restart_banner(
        &self,
        id: usize,
        ctrl: &SessionRowControls,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let state = ctrl.restart;
        if state.is_none() && !ctrl.restart_hint {
            return None;
        }
        let message = match state {
            Some(RestartState::Running) => t.tr("Restarting session…", "正在重启会话…"),
            Some(RestartState::Waiting) => t.tr(
                "Restart waiting for the current turn to finish.",
                "正在等待当前回合结束后重启会话。",
            ),
            None => t.tr(
                "Extensions changed since this session started. Restart to apply.",
                "会话启动后扩展配置已变更，重启会话以应用最新配置。",
            ),
        };
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("RefreshIcon", 14., t.c("tone-amber")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(message),
            );
        let actions = row()
            .flex_shrink_0()
            .gap(px(6.))
            .when(state != Some(RestartState::Running), |d| {
                let label = if state.is_some() {
                    t.tr("Cancel", "取消")
                } else {
                    t.tr("Restart", "重启")
                };
                d.child(
                    accent_button(("sc-restart-act", id), None, label, interactive, t).when(
                        interactive,
                        |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                if state.is_some() {
                                    this.cancel_session_restart(id, cx);
                                } else {
                                    this.request_session_restart(id, cx);
                                }
                            }))
                        },
                    ),
                )
            })
            .when(state.is_none(), |d| {
                d.child(
                    close_icon_button(("sc-restart-dismiss", id), interactive, t).when(
                        interactive,
                        |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.dismiss_session_restart_hint(id, cx);
                            }))
                        },
                    ),
                )
            });
        Some(div().w_full().child(banner_shell(
            ("sc-restart-banner", id),
            narrow,
            state.is_some(),
            lead,
            actions,
            t,
        )))
    }

    fn render_project_config_banner(
        &self,
        id: usize,
        skipped: &ProjectConfigSkipped,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let message = skipped_config_copy(skipped, t);
        let files_hint = (!skipped.files.is_empty()).then(|| skipped.files.join(", "));
        let lead = row()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(px(8.))
            .child(
                div()
                    .pt(px(2.))
                    .child(icon("AlertCircleIcon", 14., t.c("tone-amber"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("composer-ink"))
                            .child(message),
                    )
                    .when_some(files_hint, |c, files| {
                        c.child(
                            div()
                                .min_w_0()
                                .text_size(px(11.))
                                .text_color(t.c("shell-muted"))
                                .child(files),
                        )
                    }),
            );
        let actions = row()
            .flex_shrink_0()
            .gap(px(6.))
            .child(
                accent_button(
                    ("sc-allow-cfg", id),
                    Some("Shield01Icon"),
                    t.tr("Allow & reload", "允许并重载"),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.allow_project_config(id, cx);
                    }))
                }),
            )
            .child(
                close_icon_button(("sc-dismiss-cfg", id), true, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.dismiss_project_config_banner(id, cx);
                    },
                )),
            );
        div().w_full().child(banner_shell(
            ("sc-project-cfg", id),
            narrow,
            true,
            lead,
            actions,
            t,
        ))
    }

    fn render_mcp_banner(
        &self,
        id: usize,
        changed: &[String],
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let names = changed.join(", ");
        let text = if t.zh {
            format!("MCP 服务已更新（{names}），应用后生效。")
        } else {
            format!("MCP servers updated ({names}). Apply to use now.")
        };
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("RefreshIcon", 14., t.c("shell-accent")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(text),
            );
        let actions = row().flex_shrink_0().child(
            ghost_button(
                ("sc-apply-mcp", id),
                t.tr("Use now", "立即应用"),
                interactive,
                t,
            )
            .when(interactive, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_session_mcp(id, cx);
                }))
            }),
        );
        div().w_full().child(banner_shell(
            ("sc-mcp-banner", id),
            narrow,
            false,
            lead,
            actions,
            t,
        ))
    }

    fn render_gemini_trust_banner(
        &self,
        id: usize,
        prompt: &GeminiTrustPrompt,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let text = if let Some(mode) = prompt.mode_label.as_deref() {
            if t.zh {
                format!("Gemini CLI 需要先信任当前目录，才能切换至 {mode}。")
            } else {
                format!("Gemini CLI requires trusting this folder before switching to {mode}.")
            }
        } else {
            t.tr(
                "Gemini CLI requires trusting this folder to enable privileged modes.",
                "Gemini CLI 需要先信任当前目录才能启用高权限模式。",
            )
            .to_owned()
        };
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("FolderMark", 14., t.c("tone-amber")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(text),
            );
        let actions = row()
            .flex_shrink_0()
            .gap(px(6.))
            .child(
                accent_button(
                    ("sc-trust-gemini", id),
                    Some("Shield01Icon"),
                    t.tr("Trust folder", "信任目录"),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.trust_gemini_folder(id, cx);
                    }))
                }),
            )
            .child(
                close_icon_button(("sc-dismiss-gemini", id), true, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.dismiss_gemini_folder_trust(id, cx);
                    },
                )),
            );
        div().w_full().child(banner_shell(
            ("sc-gemini-trust", id),
            narrow,
            true,
            lead,
            actions,
            t,
        ))
    }

    fn render_project_hooks_card(
        &self,
        id: usize,
        idx: usize,
        hooks: &PendingHooks,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let has_env = hooks.hooks.iter().any(|h| h.event == "env");
        let has_cmd = hooks.hooks.iter().any(|h| h.event != "env");
        let headline = match (has_env, has_cmd) {
            (true, true) => t.tr(
                "This folder declares hooks and environment variables.",
                "此目录声明了项目钩子与环境变量。",
            ),
            (true, false) => t.tr(
                "This folder declares environment variables in project settings.",
                "此目录的项目设置声明了环境变量。",
            ),
            _ => t.tr(
                "This folder declares hooks in project settings.",
                "此目录的项目设置声明了钩子命令。",
            ),
        };
        let summary = hooks
            .hooks
            .iter()
            .map(|h| match h.target.as_deref() {
                Some(target) => format!("{} · {target}", h.event),
                None => h.event.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");

        let entry_use = hooks.entry_id.clone();
        let entry_all = hooks.entry_id.clone();
        let entry_skip = hooks.entry_id.clone();
        let key_id = id.wrapping_mul(64).wrapping_add(idx);

        let lead = row()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(px(8.))
            .child(
                div()
                    .pt(px(2.))
                    .child(icon("Shield01Icon", 14., t.c("tone-amber"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ink"))
                            .child(headline),
                    )
                    .when(!summary.is_empty(), |c| {
                        c.child(
                            div()
                                .min_w_0()
                                .text_size(px(11.))
                                .text_color(t.c("shell-muted"))
                                .child(summary),
                        )
                    }),
            );
        let actions = row()
            .flex_shrink_0()
            .gap(px(6.))
            .child(
                ghost_button(
                    ("sc-hooks-skip", key_id),
                    t.tr("Skip", "跳过"),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_project_hooks(
                            id,
                            entry_skip.clone(),
                            ProjectHooksDecision::Skip,
                            cx,
                        );
                    }))
                }),
            )
            .child(
                ghost_button(
                    ("sc-hooks-use", key_id),
                    t.tr("Allow once", "仅本次允许"),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_project_hooks(
                            id,
                            entry_use.clone(),
                            ProjectHooksDecision::Use,
                            cx,
                        );
                    }))
                }),
            )
            .child(
                accent_button(
                    ("sc-hooks-all", key_id),
                    Some("CheckmarkCircle02Icon"),
                    t.tr("Always allow", "始终允许"),
                    interactive,
                    t,
                )
                .when(interactive, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_project_hooks(
                            id,
                            entry_all.clone(),
                            ProjectHooksDecision::All,
                            cx,
                        );
                    }))
                }),
            );
        div().w_full().child(banner_shell(
            ("sc-hooks-card", key_id),
            narrow,
            true,
            lead,
            actions,
            t,
        ))
    }

    fn render_continue_banner(
        &self,
        id: usize,
        _continue_at: i64,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("Clock01Icon", 14., t.c("shell-accent")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(t.tr(
                        "Scheduled to continue automatically after the limit resets.",
                        "已计划在额度重置后自动继续执行。",
                    )),
            );
        let actions = row().flex_shrink_0().child(
            ghost_button(
                ("sc-cancel-continue", id),
                t.tr("Cancel", "取消"),
                interactive,
                t,
            )
            .when(interactive, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.cancel_session_continue(id, cx);
                }))
            }),
        );
        div().w_full().child(banner_shell(
            ("sc-continue-banner", id),
            narrow,
            false,
            lead,
            actions,
            t,
        ))
    }

    fn render_dismissible_notice(
        &self,
        id: usize,
        idx: usize,
        notice: &DismissibleNotice,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key_id = id.wrapping_mul(64).wrapping_add(idx);
        let entry_id = notice.entry_id.clone();
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("AlertCircleIcon", 14., t.c("tone-amber")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(notice.title.clone()),
            );
        let actions = row().flex_shrink_0().child(
            ghost_button(
                ("sc-dismiss-notice", key_id),
                t.tr("Dismiss", "忽略"),
                interactive,
                t,
            )
            .when(interactive, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.dismiss_session_notice(id, entry_id.clone(), cx);
                }))
            }),
        );
        div().w_full().child(banner_shell(
            ("sc-notice-banner", key_id),
            narrow,
            false,
            lead,
            actions,
            t,
        ))
    }

    fn render_meta_strip(
        &self,
        id: usize,
        ctrl: &SessionRowControls,
        completed_subs: usize,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let has_provider = ctrl.provider.is_some() || ctrl.pending_provider.is_some();
        let has_refs = !ctrl.references.is_empty();
        if !has_provider && !has_refs && completed_subs == 0 {
            return None;
        }
        let mut chips = row().flex_wrap().gap(px(6.)).min_w_0();
        if let Some(pending) = ctrl.pending_provider.as_ref() {
            let mode_note = if pending.same_protocol {
                t.tr(" (in-place)", "（同协议原地切换）")
            } else {
                t.tr(" (next turn)", "（下轮生效）")
            };
            let label = match pending.provider.as_ref() {
                Some(p) => {
                    if t.zh {
                        format!("待切换服务商：{} / {}{mode_note}", p.provider_id, p.model)
                    } else {
                        format!(
                            "Pending provider: {} / {}{mode_note}",
                            p.provider_id, p.model
                        )
                    }
                }
                None => {
                    if t.zh {
                        format!("待切回默认服务商{mode_note}")
                    } else {
                        format!("Pending switch to default provider{mode_note}")
                    }
                }
            };
            chips = chips.child(
                row()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(label)
                    .child(
                        ghost_button(
                            ("sc-cancel-provider", id),
                            t.tr("Reset", "重置"),
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.set_session_provider(id, None, false, cx);
                            }))
                        }),
                    ),
            );
        } else if let Some(provider) = ctrl.provider.as_ref() {
            let label = format!("{} · {}", provider.provider_id, provider.model);
            chips = chips.child(
                row()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(label)
                    .child(
                        close_icon_button(("sc-clear-provider", id), interactive, t).when(
                            interactive,
                            |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_session_provider(id, None, true, cx);
                                }))
                            },
                        ),
                    ),
            );
        }

        for (idx, item) in ctrl.references.iter().enumerate() {
            chips = chips.child(self.render_reference_chip(id, idx, item, interactive, cx));
        }

        let actions = row()
            .flex_shrink_0()
            .gap(px(6.))
            .when(completed_subs > 0, |d| {
                let label = if t.zh {
                    format!("归档已完成子会话 ({completed_subs})")
                } else {
                    format!("Archive completed ({completed_subs})")
                };
                d.child(
                    ghost_button(("sc-archive-subs", id), label, interactive, t).when(
                        interactive,
                        |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.archive_completed_subsessions(id, false, Vec::new(), cx);
                            }))
                        },
                    ),
                )
            });

        Some(div().w_full().child(banner_shell(
            ("sc-meta-strip", id),
            narrow,
            false,
            chips,
            actions,
            t,
        )))
    }

    fn render_reference_chip(
        &self,
        id: usize,
        idx: usize,
        item: &ReferenceItem,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key_id = id.wrapping_mul(64).wrapping_add(idx);
        let url = item.url.clone();
        row()
            .gap(px(4.))
            .px(px(7.))
            .py(px(2.))
            .rounded(px(6.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(11.5))
            .text_color(t.c("shell-ink"))
            .child(item.label.clone())
            .child(
                close_icon_button(("sc-dismiss-ref", key_id), interactive, t).when(
                    interactive,
                    |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_session_reference(id, url.clone(), cx);
                        }))
                    },
                ),
            )
    }

    fn render_completed_subsessions_banner(
        &self,
        id: usize,
        count: usize,
        narrow: bool,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let msg = if t.zh {
            format!("有 {count} 个已完成的子会话可以归档。")
        } else {
            format!("{count} completed sub-session(s) ready to archive.")
        };
        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(icon("CheckmarkCircle02Icon", 14., t.c("shell-accent")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(t.c("composer-ink"))
                    .child(msg),
            );
        let actions = row().flex_shrink_0().child(
            ghost_button(
                ("sc-archive-subs-only", id),
                t.tr("Archive completed", "归档已完成"),
                interactive,
                t,
            )
            .when(interactive, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.archive_completed_subsessions(id, false, Vec::new(), cx);
                }))
            }),
        );
        div().w_full().child(banner_shell(
            ("sc-subs-banner", id),
            narrow,
            false,
            lead,
            actions,
            t,
        ))
    }

    /// Renders modal confirmation dialogs required by upstream (restart when
    /// work is running, and idle-archive count preview). Returns `None` when
    /// no confirmation dialog is open.
    pub(crate) fn render_session_controls_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_ref() {
            return Some(self.render_dispatch_remote_dialog(modal, cx));
        }
        if let Some(prompt) = self.session_controls.lifecycle.close_prompt.as_ref() {
            return Some(self.render_close_session_dialog(prompt, cx));
        }
        if let Some(prompt) = self.session_controls.restart_prompt.as_ref() {
            return Some(self.render_restart_dialog(prompt, cx));
        }
        if let Some(prompt) = self.session_controls.idle_archive_prompt.as_ref() {
            return Some(self.render_idle_archive_dialog(prompt, cx));
        }
        None
    }

    fn render_restart_dialog(&self, prompt: &RestartPrompt, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let session_id = prompt.session_id;
        let interactive = self.services_ready();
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
                "Could not verify running work in this session. Restarting now may interrupt active tasks.",
                "未能核实该会话中正在进行的任务，立即重启可能会中断活动工作。",
            )
            .to_owned()
        } else if prompt.turn && prompt.tasks > 0 {
            if t.zh {
                format!(
                    "当前回合正在执行{waiting_tail}，且有 {} 项后台/协同任务。可立即重启或等待本回合结束。",
                    prompt.tasks
                )
            } else {
                format!(
                    "A turn is running{waiting_tail} along with {} background/side task(s). Restart now or wait for the turn to end.",
                    prompt.tasks
                )
            }
        } else if prompt.turn {
            if t.zh {
                format!(
                    "当前回合正在运行{waiting_tail}。立即重启会中止它，也可以等待本回合结束后再重启。"
                )
            } else {
                format!(
                    "A turn is currently running{waiting_tail}. Restarting now stops it; you can also wait until it finishes."
                )
            }
        } else if t.zh {
            format!(
                "该会话有 {} 项运行中任务{waiting_tail}，重启会中止它们。",
                prompt.tasks
            )
        } else {
            format!(
                "This session has {} active task(s){waiting_tail} that will stop if restarted now.",
                prompt.tasks
            )
        };

        let card = col()
            .id("sc-restart-dialog")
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
                    .child(icon("RefreshIcon", 16., t.c("tone-amber")))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Restart session?", "重启会话？")),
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
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        ghost_button(("sc-dlg-cancel", 0), t.tr("Cancel", "取消"), true, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_restart_dialog(cx);
                            })),
                    )
                    .when(prompt.turn, |d| {
                        d.child(
                            ghost_button(
                                ("sc-dlg-after", session_id),
                                t.tr("After turn", "回合结束后"),
                                interactive,
                                t,
                            )
                            .when(interactive, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.confirm_session_restart(
                                        session_id,
                                        RestartWhen::AfterTurn,
                                        cx,
                                    );
                                }))
                            }),
                        )
                    })
                    .child(
                        accent_button(
                            ("sc-dlg-now", session_id),
                            Some("PlayIcon"),
                            t.tr("Restart now", "立即重启"),
                            interactive,
                            t,
                        )
                        .when(interactive, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_session_restart(session_id, RestartWhen::Now, cx);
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

    fn render_idle_archive_dialog(
        &self,
        prompt: &IdleArchivePrompt,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let days_str = prompt.days.to_string();
        let title = t
            .setting("conversation.archiveInactive.dialogTitle")
            .replace("{{days}}", &days_str);
        let description = if prompt.count == 1 {
            t.setting("conversation.archiveInactive.dialogCount_one")
                .replace("{{count}}", "1")
        } else if prompt.count > 1 {
            t.setting("conversation.archiveInactive.dialogCount_other")
                .replace("{{count}}", &prompt.count.to_string())
        } else {
            t.setting("conversation.archiveInactive.dialogNone")
                .to_owned()
        };

        let card = col()
            .id("sc-idle-archive-dialog")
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
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(description),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ghost_button(("sc-idle-cancel", 0), t.tr("Cancel", "取消"), true, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_idle_archive_dialog(cx);
                            })),
                    )
                    .child(
                        accent_button(
                            ("sc-idle-confirm", 0),
                            None,
                            t.setting("conversation.archiveInactive.confirm"),
                            self.services_ready(),
                            t,
                        )
                        .when(self.services_ready(), |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_idle_archive_dialog(cx);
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
