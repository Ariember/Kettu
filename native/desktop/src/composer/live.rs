//! Drafts choose an agent. An open conversation can only change its own host options.
use super::{ComposerMenu, host_controls_notice, inset_ring};
use crate::{
    Page, Workbench,
    host::live::{
        Availability, Live, label, mark,
        options::{Group, Kind, Phase, Pick, error_label},
    },
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, PromptButton, PromptLevel, SharedString,
    Stateful, Window, div, prelude::*, px,
};

fn heading(t: Theme, text: &'static str) -> Div {
    div()
        .px(px(8.))
        .py(px(5.))
        .text_size(px(11.5))
        .whitespace_normal()
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn item(
    t: Theme,
    key: &'static str,
    n: usize,
    title: String,
    selected: bool,
    disabled: bool,
) -> Stateful<Div> {
    row()
        .id((key, n))
        .h(px(32.))
        .flex_shrink_0()
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(8.))
        .aria_label(SharedString::new(title))
        .when(selected, |d| d.bg(t.c("bg-selected")))
        .when(disabled, |d| d.role(gpui::Role::Group).opacity(0.6))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .hover(|s| s.bg(t.c("bg-hover")))
        })
}

fn text(t: Theme, name: String) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .text_size(px(t.ui))
        .child(name)
}

impl Workbench {
    pub(super) fn locked_controls(&self, kind: ComposerMenu) -> Option<&'static str> {
        if !matches!(kind, ComposerMenu::Model | ComposerMenu::Permission) {
            return None;
        }
        if self.live.is_none() {
            self.host.as_ref()?;
            return Some(host_controls_notice(self.theme));
        }
        let session = &self.sessions[self.active];
        if session
            .option_state()
            .is_some_and(|s| matches!(s.phase, Phase::Saving(_)))
        {
            return Some(self.theme.tr("Applying selection…", "正在应用所选配置…"));
        }
        if !session.is_draft() {
            return self
                .live_reason(self.active)
                .map(|reason| label(reason, self.theme));
        }
        None
    }

    fn confirm_live_mode(
        &self,
        name: &str,
        full_access: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let id = self.active;
        let t = self.theme;
        let message = if t.zh {
            format!("将权限模式切换为“{name}”？")
        } else {
            format!("Change permissions to “{name}”?")
        };
        let detail = if full_access {
            t.tr(
                "Full access lets the agent run commands and change files without asking. Even while the switch is queued, the host may immediately approve some pending requests in this session and its subagents.",
                "完全访问允许智能体无需询问就执行命令和修改文件。即使切换还在排队，主机也可能立即批准此会话和子智能体的部分待审批请求。",
            )
        } else {
            t.tr(
                "This changes which actions the agent can take without asking, including during a running turn.",
                "此更改会影响智能体无需询问即可执行的操作，也可能影响正在进行的任务。",
            )
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(if full_access {
                    t.tr("Allow full access", "授予完全访问权限")
                } else {
                    t.tr("Change permissions", "更改权限")
                }),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = cx.update(|window, cx| {
                    this.update(cx, |this, cx| {
                        if this.active == id
                            && this.page == Page::Chat
                            && this.composer.open_menu == Some(ComposerMenu::Permission)
                        {
                            apply(this, window, cx);
                        }
                    })
                });
            }
        })
        .detach();
    }

    pub(super) fn live_model(&self, index: usize, live: &Live) -> (&'static str, String, String) {
        let t = self.theme;
        let row = &self.sessions[index];
        let slot = &row.live;
        let agent = live.agents().iter().find(|a| a.id == slot.agent_id);
        let name = agent.map_or(slot.agent_id.as_str(), |a| a.name.as_str());
        let model = if slot.checking.is_some() {
            t.tr("Checking…", "检查中…")
        } else if let Some(checked) = &slot.checked {
            checked
                .label(false)
                .unwrap_or(t.tr("Host default", "主机默认模型"))
        } else if row.is_draft() && live.agents.is_none() && live.error.is_none() {
            t.tr("Detecting agents…", "正在检测智能体…")
        } else if row.is_draft() {
            t.tr("Choose agent", "选择智能体")
        } else {
            row.host_info.model.as_deref().unwrap_or(name)
        };
        (row.agent, name.to_owned(), model.to_owned())
    }

    fn render_option_group(&self, group: &Group, token: u32, cx: &mut Context<Self>) -> Div {
        let id = self.active;
        let t = self.theme;
        let (key, title) = match group.kind {
            Kind::Mode => ("live-mode", t.tr("Permission mode", "权限模式")),
            Kind::Model => ("live-model", t.tr("Model", "模型")),
            Kind::Effort => ("live-effort", t.tr("Reasoning effort", "推理强度")),
            Kind::Speed => ("live-speed", t.tr("Speed", "速度")),
        };
        let queued = group.choices.iter().any(|c| c.pending);
        let hint = if group.disabled {
            Some(t.tr("Available when the agent is idle.", "智能体空闲后可选。"))
        } else if queued {
            Some(t.tr(
                "Select the current value to cancel the queued change.",
                "选择当前值可取消排队中的更改。",
            ))
        } else if group.kind == Kind::Model && self.sessions[id].running {
            Some(t.tr("Changes apply after this turn.", "本轮结束后切换模型。"))
        } else if group.kind == Kind::Speed {
            Some(t.tr("Faster tiers may cost more.", "更快的档位可能增加费用。"))
        } else {
            None
        };
        let mut section = col()
            .flex_shrink_0()
            .gap(px(2.))
            .child(heading(t, title))
            .when_some(hint, |d, hint| d.child(heading(t, hint)));
        for (index, choice) in group.choices.iter().enumerate() {
            let pick = Pick {
                token,
                kind: group.kind,
                index,
            };
            let name = choice.name.clone();
            let full = choice.full_access;
            let unchanged = choice.pending || (choice.selected && !queued);
            let button = item(t, key, index, name.clone(), choice.selected, group.disabled)
                .when(full, |d| d.child(icon("Alert02Icon", 15., t.c("danger"))))
                .child(text(t, name.clone()))
                .when(choice.pending, |d| {
                    d.child(heading(t, t.tr("Queued", "待切换")))
                })
                .when(choice.selected, |d| {
                    d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                });
            section = section.child(button.when(!group.disabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    if this.active != id || this.composer.open_menu != Some(pick.kind.menu()) {
                        return;
                    }
                    if unchanged {
                        this.composer.open_menu = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    } else if pick.kind == Kind::Mode {
                        this.confirm_live_mode(&name, full, window, cx, move |this, _, cx| {
                            this.change_option(id, pick, true, cx);
                        });
                    } else {
                        this.change_option(id, pick, false, cx);
                    }
                }))
            }));
        }
        section
    }

    fn render_session_options(&self, kind: ComposerMenu, cx: &mut Context<Self>) -> Div {
        let id = self.active;
        let session = &self.sessions[id];
        let t = self.theme;
        if let Some(reason) = self.live_reason(id) {
            return heading(t, label(reason, t));
        }
        let loading = t.tr("Loading options…", "正在加载选项…");
        let Some(state) = session.option_state() else {
            // An agent check can finish while the draft picker is open.
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.active == id
                        && this.composer.open_menu == Some(kind)
                        && this.sessions[id].option_state().is_none()
                    {
                        this.load_options(cx);
                    }
                });
            });
            return heading(t, loading);
        };
        match &state.phase {
            Phase::Loading => heading(t, loading),
            Phase::Saving(_) => heading(t, t.tr("Applying selection…", "正在应用所选配置…")),
            Phase::Failed(error) => {
                let retry = t.tr("Reload options", "重新加载选项");
                col()
                    .flex_shrink_0()
                    .child(heading(t, error_label(error, t)).text_color(t.c("danger")))
                    .child(
                        item(t, "live-options-retry", 0, retry.into(), false, false)
                            .child(retry)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active == id && this.composer.open_menu == Some(kind) {
                                    this.load_options(cx);
                                }
                            })),
                    )
            }
            Phase::Ready(menu) => {
                let mut sections = menu
                    .groups
                    .iter()
                    .filter(|g| g.kind.menu() == kind && !g.choices.is_empty())
                    .peekable();
                if sections.peek().is_none() && !session.is_draft() {
                    return heading(
                        t,
                        t.tr(
                            "The agent offers no choices for this setting.",
                            "智能体未提供此设置的可选项。",
                        ),
                    );
                }
                col().flex_shrink_0().children(
                    sections.map(|group| self.render_option_group(group, state.token, cx)),
                )
            }
        }
    }

    fn pick_draft_option(
        &mut self,
        kind: ComposerMenu,
        agent: &str,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = &mut self.sessions[self.active];
        if !session.is_draft() {
            return;
        }
        let Some(checked) = &mut session.live.checked else {
            return;
        };
        if checked.id != agent {
            return;
        }
        match kind {
            ComposerMenu::Permission if checked.modes.iter().any(|c| c.id == key) => {
                checked.mode = Some(key);
            }
            ComposerMenu::Model if checked.models.iter().any(|c| c.id == key) => {
                checked.model = Some(key);
                self.load_options(cx);
            }
            _ => return,
        }
        self.composer.open_menu = None;
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn live_popover(
        &self,
        live: &Live,
        kind: ComposerMenu,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let id = self.active;
        let session = &self.sessions[id];
        let slot = &session.live;
        let draft = session.is_draft();
        let permission = kind == ComposerMenu::Permission;
        let mut list = col()
            .id("live-options")
            .gap(px(2.))
            .max_h(px(300.))
            .overflow_y_scroll();
        if draft && !permission {
            list = list.child(heading(t, t.tr("Local agents", "本机智能体")));
            for (n, agent) in live.agents().iter().enumerate() {
                let selected = slot.agent_id == agent.id;
                let key = agent.id.clone();
                let icon_name = mark(&agent.id);
                let state = if selected && slot.checking.is_some() {
                    t.tr("Checking…", "检查中…")
                } else if selected && slot.checked.is_some() {
                    t.tr("Ready", "就绪")
                } else if selected && slot.error.as_deref() == Some("auth_required") {
                    t.tr("Sign in required", "需要登录")
                } else if selected && slot.error.is_some() {
                    t.tr("Retry", "重试")
                } else {
                    match agent.state {
                        Availability::Unchecked => t.tr("Check", "检查"),
                        Availability::Available => t.tr("Available", "可用"),
                        Availability::Missing => t.tr("Not installed", "未安装"),
                        Availability::AuthRequired => t.tr("Sign in required", "需要登录"),
                        Availability::Unavailable => t.tr("Unavailable", "不可用"),
                    }
                };
                list = list.child(
                    item(t, "live-agent", n, agent.name.clone(), selected, false)
                        .child(icon(icon_name, 16., agent_mark_color(icon_name, t)))
                        .child(text(t, agent.name.clone()))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("text-tertiary"))
                                .child(state),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.active == id {
                                this.check_live_agent(key.clone(), cx);
                                if this.sessions[id].live.checking.is_some() {
                                    this.sessions[id].live.clear_options();
                                }
                            }
                        })),
                );
            }
            if live.agents.is_none() {
                list = list.child(heading(t, t.tr("Detecting agents…", "正在检测智能体…")));
            } else if live.agents().is_empty() {
                list = list.child(heading(
                    t,
                    t.tr("No local agents found", "未找到本机智能体"),
                ));
            }
        }

        if !draft || (!permission && slot.checked.is_some()) {
            list = list.child(self.render_session_options(kind, cx));
        }
        if draft && let Some(agent) = &slot.checked {
            let (title, choices, selected) = if permission {
                (
                    t.tr("Permission mode", "权限模式"),
                    &agent.modes,
                    &agent.mode,
                )
            } else {
                (t.tr("Model", "模型"), &agent.models, &agent.model)
            };
            list = list.child(heading(t, title));
            if choices.is_empty() {
                list = list.child(heading(t, t.tr("Using the host default", "使用主机默认值")));
            }
            for (n, choice) in choices.iter().enumerate() {
                let active = selected.as_ref() == Some(&choice.id);
                let key = choice.id.clone();
                let agent_id = agent.id.clone();
                let name = choice.name.clone();
                let full = choice.full_access;
                list = list.child(
                    item(t, "live-choice", n, choice.name.clone(), active, false)
                        .when(choice.full_access, |d| {
                            d.child(icon("Alert02Icon", 15., t.c("danger")))
                        })
                        .child(text(t, choice.name.clone()))
                        .when(active, |d| {
                            d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active != id
                                || !this.sessions[id].is_draft()
                                || this.composer.open_menu != Some(kind)
                            {
                                return;
                            }
                            if active {
                                this.composer.open_menu = None;
                                this.composer.focus(window, cx);
                                cx.notify();
                            } else if permission {
                                let agent_id = agent_id.clone();
                                let key = key.clone();
                                this.confirm_live_mode(
                                    &name,
                                    full,
                                    window,
                                    cx,
                                    move |this, window, cx| {
                                        this.pick_draft_option(kind, &agent_id, key, window, cx);
                                    },
                                );
                            } else {
                                this.pick_draft_option(kind, &agent_id, key.clone(), window, cx);
                            }
                        })),
                );
            }
        } else if draft && let Some(reason) = self.live_reason(id) {
            list = list.child(heading(t, label(reason, t)));
        }
        let (key, anchor) = if permission {
            ("live-permissions", Anchor::BottomLeft)
        } else {
            ("live-models", Anchor::BottomRight)
        };
        self.render_popup_surface(
            kind,
            key,
            anchor,
            (width - 16.).clamp(240., 320.),
            div().child(list),
            cx,
        )
        .into_any_element()
    }
}
