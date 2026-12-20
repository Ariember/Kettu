//! Drafts choose an agent. An open conversation can only change its own host options.
mod model;
mod picker;
pub(super) use model::{model_rating, partition_models, show_model_filter};
pub(super) use picker::render_rating_bars;

use self::model::{DotTone, SessionSnapshot, SpeedTone, build_trigger};
use super::{
    ComposerMenu, PermissionRow, host_controls_notice, inset_ring, permission_alert_divider,
    permission_menu_header, permission_menu_row,
};
use crate::{
    Page, Workbench,
    host::live::{
        Live, label,
        options::{Group, Kind, Phase, Pick, error_label},
    },
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, Pixels, PromptButton, PromptLevel, SharedString,
    Size, Stateful, Window, div, prelude::*, px,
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
            checked.label(false).unwrap_or_else(|| {
                if checked.models.is_empty() {
                    checked.name.as_str()
                } else {
                    t.tr("Host default", "主机默认模型")
                }
            })
        } else if row.is_draft()
            && (live.agents.is_none() || self.live_reason(index) == Some("detecting"))
            && live.error.is_none()
        {
            t.tr("Detecting agents…", "正在检测智能体…")
        } else if row.is_draft() && !slot.agent_id.is_empty() {
            name
        } else if row.is_draft() {
            t.tr("Choose agent", "选择智能体")
        } else {
            row.host_info.model.as_deref().unwrap_or(name)
        };
        (row.agent, name.to_owned(), model.to_owned())
    }

    fn live_model_canvas(&self, viewport: Size<Pixels>) -> model::RectF {
        let vp_w = viewport.width.as_f32();
        let vp_h = viewport.height.as_f32();
        let frame = self.layout.geometry(vp_w, vp_h, self.pane);
        let left = if frame.content > 0. {
            frame.left
        } else {
            crate::layout::GAP
        };
        let right = if frame.content > 0. {
            (frame.left + frame.content).min((vp_w - crate::layout::GAP).max(left))
        } else {
            (vp_w - crate::layout::GAP).max(left)
        };
        let top = crate::layout::BAND + crate::layout::GAP;
        let bottom = (vp_h - crate::layout::GAP).max(top);
        model::RectF::new(left, top, right, bottom)
    }

    pub(super) fn render_live_model_trigger(
        &self,
        live: &Live,
        index: usize,
        focused: bool,
        width: f32,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let session = &self.sessions[index];
        let snap = SessionSnapshot::from_live(session, live, self.live_reason(index));
        let trig = build_trigger(&snap, width, t);
        let model_open = focused && self.composer.open_menu == Some(ComposerMenu::Model);
        let locked = self.locked_controls(ComposerMenu::Model).is_some();

        let status_color = match trig.dot {
            Some(DotTone::Attention) => t.c("attention"),
            Some(DotTone::Danger) => t.c("danger"),
            _ => t.c("composer-muted"),
        };

        let mut button = self
            .toolbar_menu_button(
                "composer-model-btn",
                ComposerMenu::Model,
                trig.aria_label,
                focused,
                cx,
            )
            .px(px(6.))
            .gap(px(6.))
            .min_w_0()
            .overflow_hidden()
            .rounded(px(6.))
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(t.ui))
            .line_height(px(20.));

        if let Some(mark_name) = trig.mark {
            button = button.child(
                row()
                    .relative()
                    .size(px(18.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon(mark_name, 14., agent_mark_color(mark_name, t)))
                    .when_some(trig.dot, |d, tone| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(0.))
                                .right(px(0.))
                                .size(px(6.))
                                .rounded_full()
                                .border_1()
                                .border_color(t.c("composer-bg"))
                                .bg(picker::dot_color(tone, t)),
                        )
                    }),
            );
        } else if trig.loading_icon {
            button = button.child(
                row()
                    .size(px(18.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon("Loading03Icon", 13., t.c("composer-muted"))),
            );
        } else if let Some(tone) = trig.dot {
            button = button.child(
                div()
                    .size(px(6.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(picker::dot_color(tone, t)),
            );
        }

        button = button
            .child(
                div()
                    .min_w_0()
                    .text_color(if model_open {
                        t.c("control-on")
                    } else if trig.muted_label {
                        t.c("composer-muted")
                    } else {
                        t.c("text-secondary")
                    })
                    .truncate()
                    .child(trig.label),
            )
            .when_some(trig.status_detail, |d, detail| {
                d.child(
                    div()
                        .ml(px(-2.))
                        .flex_shrink_0()
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(12.))
                        .text_color(status_color)
                        .child(detail),
                )
            })
            .when_some(trig.speed_badge, |d, (name, tone)| {
                let (bg, fg) = match tone {
                    SpeedTone::Accent => (t.c("control-on-tint"), t.c("control-on")),
                    SpeedTone::Intense => (t.c("warning-tint"), t.c("warning")),
                };
                d.child(
                    row()
                        .h(px(18.))
                        .px(px(5.))
                        .gap(px(3.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .bg(bg)
                        .child(icon("FlashIcon", 11., fg))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(name),
                        ),
                )
            })
            .when(
                width >= 400.
                    && snap
                        .options
                        .group(Kind::Ultracode)
                        .is_some_and(|g| g.toggle == Some(true)),
                |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ultra-text"))
                            .child("Ultracode"),
                    )
                },
            )
            .when_some(trig.effort, |d, level| {
                d.child(
                    div()
                        .ml(px(-2.))
                        .max_w(px(width * 0.18))
                        .font_weight(FontWeight::NORMAL)
                        .min_w_0()
                        .truncate()
                        .text_color(if trig.effort_intense {
                            t.c("composer-ultra-text")
                        } else {
                            t.c("composer-muted")
                        })
                        .child(SharedString::new(level)),
                )
            })
            .child(row().ml(px(-2.)).flex_shrink_0().child(if locked {
                icon("SquareLock02Icon", 14., t.c("composer-faint")).into_any_element()
            } else {
                crate::ui::chevron_down_up(
                    ("model-trigger", index),
                    model_open,
                    14.,
                    t.c(if model_open {
                        "composer-ink"
                    } else {
                        "composer-muted"
                    }),
                    t,
                )
            }));

        let is_draft = session.is_draft();
        let canvas = self.live_model_canvas(viewport);
        let mut wrap = div().relative().min_w_0();
        if focused {
            wrap = wrap.on_children_prepainted(move |bounds, _, _| {
                if let Some(rect) = bounds.first().copied() {
                    picker::record_trigger_bounds(index, is_draft, viewport, canvas, rect);
                }
            });
        }
        wrap.child(button).when(model_open, |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .child(self.render_live_model_popover(live, width, viewport, canvas, cx)),
            )
        })
    }

    fn render_permission_group(&self, group: &Group, token: u32, cx: &mut Context<Self>) -> Div {
        let id = self.active;
        let t = self.theme;
        let queued = group.choices.iter().any(|c| c.pending);
        let highlighted = self.composer.permission_highlight;
        let hint = if group.disabled {
            Some(t.tr("Available when the agent is idle.", "智能体空闲后可选。"))
        } else if queued {
            Some(t.tr(
                "Select the current value to cancel the queued change.",
                "选择当前值可取消排队中的更改。",
            ))
        } else {
            None
        };
        let mut section = col()
            .flex_shrink_0()
            .gap(px(2.))
            .child(permission_menu_header(
                t,
                !group.disabled && group.choices.len() > 1,
            ))
            .when_some(hint, |d, hint| d.child(heading(t, hint)));
        let mut prev_alert = false;
        for (index, choice) in group.choices.iter().enumerate() {
            let pick = Pick {
                token,
                kind: Kind::Mode,
                index,
            };
            let name = choice.name.clone();
            let look = choice.effective_look();
            let full = choice.full_access || look.is_alert();
            if full && index > 0 && !prev_alert {
                section = section.child(permission_alert_divider(t));
            }
            prev_alert = full;
            let unchanged = choice.pending || (choice.selected && !queued);
            let button = permission_menu_row(
                t,
                PermissionRow {
                    key: "live-mode",
                    idx: index,
                    label: name.clone(),
                    look,
                    selected: choice.selected,
                    highlighted: highlighted == Some(index),
                    pending: choice.pending,
                    disabled: group.disabled,
                },
            );
            section = section.child(button.when(!group.disabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    if this.active != id
                        || this.composer.open_menu != Some(ComposerMenu::Permission)
                    {
                        return;
                    }
                    if unchanged {
                        this.composer.open_menu = None;
                        this.composer.permission_highlight = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    } else {
                        this.confirm_live_mode(&name, full, window, cx, move |this, _, cx| {
                            this.composer.permission_highlight = None;
                            this.change_option(id, pick, true, cx);
                        });
                    }
                }))
            }));
        }
        section
    }

    fn render_permission_options(&self, cx: &mut Context<Self>) -> Div {
        let id = self.active;
        let session = &self.sessions[id];
        let t = self.theme;
        if let Some(reason) = self.live_reason(id) {
            return heading(t, label(reason, t));
        }
        let loading = t.tr("Loading options…", "正在加载选项…");
        let Some(state) = session.option_state() else {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.active == id
                        && this.composer.open_menu == Some(ComposerMenu::Permission)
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
                                if this.active == id
                                    && this.composer.open_menu == Some(ComposerMenu::Permission)
                                {
                                    this.load_options(cx);
                                }
                            })),
                    )
            }
            Phase::Ready(menu) => {
                let mut sections = menu
                    .groups
                    .iter()
                    .filter(|g| g.kind == Kind::Mode && !g.choices.is_empty())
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
                    sections.map(|group| self.render_permission_group(group, state.token, cx)),
                )
            }
        }
    }

    pub(super) fn pick_draft_option(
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
        if kind == ComposerMenu::Model && session.live.preview.is_some() {
            self.accept_preview(agent, Some(key), cx);
            self.composer.open_menu = None;
            self.composer.focus(window, cx);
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
                session.live.picked_mode = true;
            }
            ComposerMenu::Model if checked.models.iter().any(|c| c.id == key) => {
                checked.model = Some(key);
                session.live.picked_model = true;
                self.load_options(cx);
            }
            _ => return,
        }
        self.composer.open_menu = None;
        self.composer.permission_highlight = None;
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn live_permission_len_and_selected(&self) -> Option<(usize, Option<usize>)> {
        let session = self.sessions.get(self.active)?;
        if session.is_draft() {
            let agent = session.live.checked.as_ref()?;
            let selected = agent
                .mode
                .as_deref()
                .and_then(|active| agent.modes.iter().position(|c| c.id == active));
            return Some((agent.modes.len(), selected));
        }
        let Phase::Ready(menu) = &session.option_state()?.phase else {
            return None;
        };
        let group = menu
            .groups
            .iter()
            .find(|g| g.kind == Kind::Mode && !g.choices.is_empty())?;
        if group.disabled {
            return None;
        }
        let selected = group
            .choices
            .iter()
            .position(|c| c.pending)
            .or_else(|| group.choices.iter().position(|c| c.selected));
        Some((group.choices.len(), selected))
    }

    pub(super) fn pick_live_permission_index(
        &mut self,
        choice_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.active;
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.is_draft() {
            let Some(agent) = session.live.checked.as_ref() else {
                return false;
            };
            let Some(choice) = agent.modes.get(choice_idx) else {
                return false;
            };
            let active = agent.mode.as_ref() == Some(&choice.id);
            let key = choice.id.clone();
            let agent_id = agent.id.clone();
            let name = choice.name.clone();
            let full = choice.full_access || choice.effective_look().is_alert();
            if active {
                self.composer.open_menu = None;
                self.composer.permission_highlight = None;
                self.composer.focus(window, cx);
                cx.notify();
            } else {
                self.confirm_live_mode(&name, full, window, cx, move |this, window, cx| {
                    this.pick_draft_option(ComposerMenu::Permission, &agent_id, key, window, cx);
                });
            }
            return true;
        }
        let Some(state) = session.option_state() else {
            return false;
        };
        let Phase::Ready(menu) = &state.phase else {
            return false;
        };
        let Some(group) = menu
            .groups
            .iter()
            .find(|g| g.kind == Kind::Mode && !g.choices.is_empty())
        else {
            return false;
        };
        if group.disabled {
            return false;
        }
        let Some(choice) = group.choices.get(choice_idx) else {
            return false;
        };
        let queued = group.choices.iter().any(|c| c.pending);
        let unchanged = choice.pending || (choice.selected && !queued);
        let name = choice.name.clone();
        let full = choice.full_access || choice.effective_look().is_alert();
        let pick = Pick {
            token: state.token,
            kind: Kind::Mode,
            index: choice_idx,
        };
        if unchanged {
            self.composer.open_menu = None;
            self.composer.permission_highlight = None;
            self.composer.focus(window, cx);
            cx.notify();
        } else {
            self.confirm_live_mode(&name, full, window, cx, move |this, _, cx| {
                this.composer.permission_highlight = None;
                this.change_option(id, pick, true, cx);
            });
        }
        true
    }

    pub(super) fn live_permission_popover(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let id = self.active;
        let session = &self.sessions[id];
        let slot = &session.live;
        let draft = session.is_draft();
        let highlighted = self.composer.permission_highlight;
        let mut list = col()
            .id("live-options")
            .gap(px(2.))
            .max_h(px(360.))
            .overflow_y_scroll();

        if !draft {
            list = list.child(self.render_permission_options(cx));
        }
        if draft && let Some(agent) = &slot.checked {
            list = list.child(permission_menu_header(t, agent.modes.len() > 1));
            if agent.modes.is_empty() {
                list = list.child(heading(t, t.tr("Using the host default", "使用主机默认值")));
            }
            let mut prev_alert = false;
            for (n, choice) in agent.modes.iter().enumerate() {
                let active = agent.mode.as_ref() == Some(&choice.id);
                let key = choice.id.clone();
                let agent_id = agent.id.clone();
                let name = choice.name.clone();
                let look = choice.effective_look();
                let full = choice.full_access || look.is_alert();
                if full && n > 0 && !prev_alert {
                    list = list.child(permission_alert_divider(t));
                }
                prev_alert = full;
                list = list.child(
                    permission_menu_row(
                        t,
                        PermissionRow {
                            key: "live-choice",
                            idx: n,
                            label: choice.name.clone(),
                            look,
                            selected: active,
                            highlighted: highlighted == Some(n),
                            pending: false,
                            disabled: false,
                        },
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active != id
                            || !this.sessions[id].is_draft()
                            || this.composer.open_menu != Some(ComposerMenu::Permission)
                        {
                            return;
                        }
                        if active {
                            this.composer.open_menu = None;
                            this.composer.permission_highlight = None;
                            this.composer.focus(window, cx);
                            cx.notify();
                        } else {
                            let agent_id = agent_id.clone();
                            let key = key.clone();
                            this.confirm_live_mode(
                                &name,
                                full,
                                window,
                                cx,
                                move |this, window, cx| {
                                    this.pick_draft_option(
                                        ComposerMenu::Permission,
                                        &agent_id,
                                        key,
                                        window,
                                        cx,
                                    );
                                },
                            );
                        }
                    })),
                );
            }
        } else if draft && let Some(reason) = self.live_reason(id) {
            list = list.child(heading(t, label(reason, t)));
        }

        self.render_popup_surface(
            ComposerMenu::Permission,
            "live-permissions",
            Anchor::BottomLeft,
            (width - 16.).clamp(240., 284.),
            div().child(list),
            cx,
        )
        .into_any_element()
    }

    pub(super) fn cycle_live_mode(&mut self, cx: &mut Context<Self>) -> bool {
        if self.live.is_none()
            || self.page != Page::Chat
            || self
                .composer
                .open_menu
                .is_some_and(|menu| menu != ComposerMenu::Permission)
        {
            return false;
        }
        let id = self.active;
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.archived || session.live.preview.is_some() || self.live_reason(id).is_some() {
            return false;
        }
        if session.is_draft() {
            let Some(checked) = session.live.checked.as_ref() else {
                return false;
            };
            if checked.modes.is_empty() {
                return false;
            }
            let current = checked
                .mode
                .as_deref()
                .and_then(|active| checked.modes.iter().position(|c| c.id == active));
            let candidates: Vec<ModeCandidate<'_>> = checked
                .modes
                .iter()
                .map(|c| ModeCandidate {
                    id: Some(c.id.as_str()),
                    name: c.name.as_str(),
                    full_access: c.full_access,
                })
                .collect();
            let Some(next) = next_safe_mode_index(&candidates, current) else {
                return false;
            };
            let next_id = checked.modes[next].id.clone();
            if let Some(checked) = self.sessions[id].live.checked.as_mut() {
                checked.mode = Some(next_id);
                self.sessions[id].live.picked_mode = true;
                cx.notify();
                return true;
            }
            return false;
        }

        let Some(state) = session.option_state() else {
            if !session.live.current() {
                return false;
            }
            self.load_options(cx);
            return true;
        };
        let Phase::Ready(menu) = &state.phase else {
            return false;
        };
        let Some(group) = menu.groups.iter().find(|g| g.kind == Kind::Mode) else {
            return false;
        };
        if group.disabled || group.choices.is_empty() {
            return false;
        }
        let queued = group.choices.iter().any(|c| c.pending);
        let current = group
            .choices
            .iter()
            .position(|c| c.pending)
            .or_else(|| group.choices.iter().position(|c| c.selected));
        let candidates: Vec<ModeCandidate<'_>> = group
            .choices
            .iter()
            .map(|c| ModeCandidate {
                id: None,
                name: c.name.as_str(),
                full_access: c.full_access,
            })
            .collect();
        let Some(next) = next_safe_mode_index(&candidates, current) else {
            return false;
        };
        if group.choices[next].pending || (group.choices[next].selected && !queued) {
            return false;
        }
        let pick = Pick {
            token: state.token,
            kind: Kind::Mode,
            index: next,
        };
        self.change_option(id, pick, true, cx);
        true
    }

    pub(super) fn cycle_live_effort(&mut self, cx: &mut Context<Self>) -> bool {
        if self.live.is_none() || self.page != Page::Chat || self.composer.open_menu.is_some() {
            return false;
        }
        let id = self.active;
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.archived || session.live.preview.is_some() || self.live_reason(id).is_some() {
            return false;
        }
        let Some(state) = session.option_state() else {
            let can_load = if session.is_draft() {
                session.live.checked.is_some()
            } else {
                session.live.current()
            };
            if !can_load {
                return false;
            }
            self.load_options(cx);
            return true;
        };
        let Phase::Ready(menu) = &state.phase else {
            return false;
        };
        let Some(group) = menu.groups.iter().find(|g| g.kind == Kind::Effort) else {
            return false;
        };
        if group.disabled || group.choices.len() < 2 {
            return false;
        }
        let queued = group.choices.iter().any(|c| c.pending);
        let current = group
            .choices
            .iter()
            .position(|c| c.pending)
            .or_else(|| group.choices.iter().position(|c| c.selected));
        let Some(next) = next_effort_index(group.choices.len(), current) else {
            return false;
        };
        if group.choices[next].pending || (group.choices[next].selected && !queued) {
            return false;
        }
        let pick = Pick {
            token: state.token,
            kind: Kind::Effort,
            index: next,
        };
        self.change_option(id, pick, false, cx);
        true
    }
}

#[derive(Clone, Copy, Debug)]
struct ModeCandidate<'a> {
    id: Option<&'a str>,
    name: &'a str,
    full_access: bool,
}

const ELEVATED_MODE_ID_TOKENS: &[&str] = &[
    "full-access",
    "full_access",
    "fullaccess",
    "bypass",
    "danger",
    "yolo",
    "unrestricted",
    "unsandboxed",
    "no-sandbox",
    "no_sandbox",
    "nosandbox",
    "skip-permission",
    "skip_permission",
    "dontask",
    "dont-ask",
    "dont_ask",
    "never-ask",
    "never_ask",
    "allow-all",
    "allow_all",
    "auto-approve",
    "auto_approve",
    "trust-all",
    "trust_all",
    "unconfined",
];

const ELEVATED_MODE_NAME_TOKENS: &[&str] = &[
    "full access",
    "full-access",
    "full_access",
    "bypass",
    "danger",
    "yolo",
    "unrestricted",
    "unsandboxed",
    "no sandbox",
    "no-sandbox",
    "without sandbox",
    "disable sandbox",
    "relax sandbox",
    "skip permission",
    "skip approval",
    "never ask",
    "don't ask",
    "don’t ask",
    "dont ask",
    "no approval",
    "without asking",
    "allow all",
    "approve all",
    "auto-approve",
    "auto approve",
    "unconfined",
    "完全访问",
    "全部权限",
    "绕过",
    "跳过审批",
    "跳过权限",
    "无需询问",
    "从不询问",
    "免审批",
    "取消沙箱",
    "关闭沙箱",
    "禁用沙箱",
    "放宽沙箱",
    "无沙箱",
    "不受限",
    "危险",
];

fn is_elevated_mode(id: Option<&str>, name: &str, full_access: bool) -> bool {
    if full_access || name.trim().is_empty() {
        return true;
    }
    if let Some(id) = id {
        let lower_id = id.trim().to_ascii_lowercase();
        if lower_id.is_empty()
            || ELEVATED_MODE_ID_TOKENS
                .iter()
                .any(|token| lower_id.contains(token))
        {
            return true;
        }
    }
    let lower_name = name.trim().to_lowercase();
    ELEVATED_MODE_NAME_TOKENS
        .iter()
        .any(|token| lower_name.contains(token))
}

fn next_safe_mode_index(choices: &[ModeCandidate<'_>], current: Option<usize>) -> Option<usize> {
    let safe: Vec<usize> = choices
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (!is_elevated_mode(c.id, c.name, c.full_access)).then_some(i))
        .collect();
    if safe.is_empty() {
        return None;
    }
    let next = match current {
        Some(cur) => safe.iter().copied().find(|&i| i > cur).unwrap_or(safe[0]),
        None => safe[0],
    };
    (Some(next) != current).then_some(next)
}

fn next_effort_index(len: usize, current: Option<usize>) -> Option<usize> {
    if len < 2 {
        return None;
    }
    match current {
        Some(cur) if cur < len => Some((cur + 1) % len),
        _ => Some(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_cycle_skips_full_access_bypass_and_relaxed_sandbox_modes() {
        let choices = [
            ModeCandidate {
                id: Some("default"),
                name: "Ask before edits",
                full_access: false,
            },
            ModeCandidate {
                id: Some("acceptEdits"),
                name: "Accept edits",
                full_access: false,
            },
            ModeCandidate {
                id: Some("bypassPermissions"),
                name: "Full access",
                full_access: true,
            },
            ModeCandidate {
                id: Some("no-sandbox"),
                name: "Unrestricted sandbox",
                full_access: false,
            },
            ModeCandidate {
                id: None,
                name: "免审批放宽沙箱",
                full_access: false,
            },
            ModeCandidate {
                id: Some("plan"),
                name: "Plan only",
                full_access: false,
            },
        ];

        assert_eq!(next_safe_mode_index(&choices, Some(0)), Some(1));
        assert_eq!(next_safe_mode_index(&choices, Some(1)), Some(5));
        assert_eq!(next_safe_mode_index(&choices, Some(5)), Some(0));
        // Stepping from an elevated mode drops back into safe modes.
        assert_eq!(next_safe_mode_index(&choices, Some(2)), Some(5));
        // Only elevated modes available => never cycles.
        let elevated_only = [choices[2], choices[3], choices[4]];
        assert_eq!(next_safe_mode_index(&elevated_only, Some(0)), None);
        // Single safe mode already selected => no-op.
        let single_safe = [choices[0], choices[2]];
        assert_eq!(next_safe_mode_index(&single_safe, Some(0)), None);
    }

    #[test]
    fn effort_cycle_wraps_and_skips_single_choice() {
        assert_eq!(next_effort_index(0, None), None);
        assert_eq!(next_effort_index(1, Some(0)), None);
        assert_eq!(next_effort_index(3, Some(0)), Some(1));
        assert_eq!(next_effort_index(3, Some(2)), Some(0));
        assert_eq!(next_effort_index(3, None), Some(0));
    }
}
