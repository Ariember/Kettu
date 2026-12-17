//! Project-specific choices are valid only until the first submission.
use super::{ComposerMenu, host_controls_notice, inset_ring};
use crate::{
    Workbench,
    host::live::{Availability, Live, mark},
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};
use gpui::{Anchor, AnyElement, Context, FontWeight, SharedString, div, prelude::*, px};

impl Workbench {
    pub(super) fn locked_controls(&self, kind: ComposerMenu) -> Option<&'static str> {
        if !matches!(kind, ComposerMenu::Model | ComposerMenu::Permission) {
            return None;
        }
        self.host.as_ref()?;
        if self.live.is_none() {
            return Some(host_controls_notice(self.theme));
        }
        if !self.is_new_session() {
            return Some(self.theme.tr(
                "Choose the model and permissions when starting a new session.",
                "请在新建会话时选择模型和权限。",
            ));
        }
        None
    }

    pub(super) fn live_model(&self, index: usize, live: &Live) -> (&'static str, String, String) {
        let t = self.theme;
        let row = &self.sessions[index];
        let slot = &row.live;
        let agent = live.agents.iter().find(|a| a.id == slot.agent_id);
        let name = agent.map_or(slot.agent_id.as_str(), |a| a.name.as_str());
        let model = if slot.checking.is_some() {
            t.tr("Checking…", "检查中…")
        } else if let Some(checked) = &slot.checked {
            checked
                .label(false)
                .unwrap_or(t.tr("Host default", "主机默认模型"))
        } else if row.is_draft() {
            t.tr("Choose agent", "选择智能体")
        } else {
            row.host_info.model.as_deref().unwrap_or(name)
        };
        (row.agent, name.to_owned(), model.to_owned())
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
        let slot = &self.sessions[id].live;
        let permission = kind == ComposerMenu::Permission;
        let heading = |text: &'static str| {
            div()
                .px(px(8.))
                .py(px(5.))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(text)
        };
        let item = |key, n, title: String, selected| {
            row()
                .id((key, n))
                .h(px(32.))
                .flex_shrink_0()
                .px(px(8.))
                .gap(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(SharedString::new(title))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .when(selected, |d| d.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
        };
        let text = |name: String| {
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(t.ui))
                .child(name)
        };
        let mut list = col()
            .id("live-options")
            .gap(px(2.))
            .max_h(px(300.))
            .overflow_y_scroll();
        if !permission {
            list = list.child(heading(t.tr("Local agents", "本机智能体")));
            for (n, agent) in live.agents.iter().enumerate() {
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
                    item("live-agent", n, agent.name.clone(), selected)
                        .child(icon(icon_name, 16., agent_mark_color(icon_name, t)))
                        .child(text(agent.name.clone()))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("text-tertiary"))
                                .child(state),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.active == id {
                                this.check_live_agent(key.clone(), cx);
                            }
                        })),
                );
            }
            if live.agents.is_empty() {
                list = list.child(heading(t.tr("No local agents found", "未找到本机智能体")));
            }
        }

        if let Some(agent) = &slot.checked {
            let (title, choices, selected) = if permission {
                (
                    t.tr("Permission mode", "权限模式"),
                    &agent.modes,
                    &agent.mode,
                )
            } else {
                (t.tr("Model", "模型"), &agent.models, &agent.model)
            };
            list = list.child(heading(title));
            if choices.is_empty() {
                list = list.child(heading(t.tr("Using the host default", "使用主机默认值")));
            }
            for (n, choice) in choices.iter().enumerate() {
                let active = selected.as_ref() == Some(&choice.id);
                let key = choice.id.clone();
                let agent_id = agent.id.clone();
                list = list.child(
                    item("live-choice", n, choice.name.clone(), active)
                        .when(choice.full_access, |d| {
                            d.child(icon("Alert02Icon", 15., t.c("danger")))
                        })
                        .child(text(choice.name.clone()))
                        .when(active, |d| {
                            d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active != id || !this.sessions[id].is_draft() {
                                return;
                            }
                            if let Some(checked) = &mut this.sessions[id].live.checked
                                && checked.id == agent_id
                            {
                                if permission {
                                    checked.mode = Some(key.clone());
                                } else {
                                    checked.model = Some(key.clone());
                                }
                                this.composer.open_menu = None;
                                this.composer.focus(window, cx);
                                cx.notify();
                            }
                        })),
                );
            }
        } else if let Some(reason) = self.live_reason(id) {
            list = list.child(heading(crate::host::live::label(reason, t)));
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
