use std::collections::HashSet;

use super::{
    Agent, Change, Choices, Context, Div, Workbench, card, col, div, ghost_btn, message, px, row,
    secondary_btn, setting_row, switch_btn,
};
use crate::settings::workflows::{AutoAgent, Candidate};
use gpui::{Role, prelude::*};

pub(super) fn render(
    this: &Workbench,
    agents: &[Agent],
    choices: Option<&Choices>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let editor = &this.settings.workflow_editor;
    let live = &this.live_settings.workflow_choices;
    let busy = live.pending.is_some();
    let mut body = card(t, false);
    if live.failed || live.models_failed {
        body = body.child(
            row()
                .px(px(16.))
                .py(px(10.))
                .justify_between()
                .child(message(
                    t,
                    t.setting("agents.workflow.auto.readFailed").into(),
                    true,
                ))
                .child(secondary_btn(
                    t,
                    "wf-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| {
                        this.request_workflow_choices(None, cx);
                        this.request_workflow_models(cx);
                    },
                )),
        );
    }
    let Some(choices) = choices else {
        if !live.failed {
            for width in [104., 132., 124.] {
                body = body.child(
                    row()
                        .min_h(px(60.))
                        .px(px(16.))
                        .justify_between()
                        .child(
                            div()
                                .w(px(width))
                                .h(px(14.))
                                .rounded(px(4.))
                                .bg(t.c("shell-chip")),
                        )
                        .child(
                            div()
                                .w(px(32.))
                                .h(px(20.))
                                .rounded(px(6.))
                                .bg(t.c("shell-chip")),
                        ),
                );
            }
        }
        return body;
    };
    if choices.agents.is_empty() {
        return body.child(setting_row(
            t,
            "workflows-auto-pool",
            state,
            true,
            t.setting("agents.workflow.auto.noneTitle"),
            Some(t.setting("agents.workflow.auto.noneHint")),
            div(),
        ));
    }
    let pool = choices.auto_model_pool.as_deref();
    let summary = match pool {
        None => t
            .setting("agents.workflow.auto.pool.unrestricted")
            .to_owned(),
        Some([]) => t
            .setting("agents.workflow.auto.pool.emptySummary")
            .to_owned(),
        Some(entries) => {
            let count = entries
                .iter()
                .map(|c| &c.agent_id)
                .collect::<HashSet<_>>()
                .len();
            t.setting("agents.workflow.auto.pool.summary")
                .replace("{{models}}", &entries.len().to_string())
                .replace("{{agents}}", &count.to_string())
        }
    };
    let actions = row()
        .flex_wrap()
        .gap(px(6.))
        .when(pool.is_some(), |el| {
            el.child(ghost_btn(
                t,
                "wf-clear-restriction",
                t.setting("agents.workflow.auto.pool.clearRestriction"),
                cx,
                |this, _, cx| this.request_workflow_choices(Some(Change::Pool(None)), cx),
            ))
        })
        .child(secondary_btn(
            t,
            "wf-configure",
            if editor.pool_open {
                t.setting("agents.workflow.auto.pool.done")
            } else {
                t.setting("agents.workflow.auto.pool.configure")
            },
            None,
            cx,
            |this, _, cx| {
                let editor = &mut this.settings.workflow_editor;
                editor.pool_open = !editor.pool_open;
                editor.agent_models = None;
                cx.notify();
            },
        ));
    body = body.child(setting_row(
        t,
        "workflows-auto-pool",
        state,
        true,
        t.setting("agents.workflow.auto.pool.name"),
        Some(&summary),
        actions,
    ));
    if editor.pool_open {
        let mut group = col()
            .id("wf-pool-list")
            .mx(px(12.))
            .mb(px(12.))
            .p(px(6.))
            .gap(px(6.))
            .rounded(px(10.))
            .bg(t.c("shell-frame"))
            .max_h(px(260.))
            .overflow_y_scroll();
        for (i, entry) in choices.agents.iter().enumerate().filter(|(_, a)| a.allowed) {
            let agent = agents.iter().find(|a| a.id == entry.agent_id);
            group = group.child(models(this, i, entry, agent, choices, cx));
        }
        if !choices.agents.iter().any(|a| a.allowed) {
            group = group.child(message(
                t,
                t.setting("agents.workflow.auto.noneHint").into(),
                false,
            ));
        }
        body = body.child(group);
    }
    for (i, entry) in choices.agents.iter().enumerate() {
        let agent = agents.iter().find(|a| a.id == entry.agent_id);
        let name = agent.map_or(entry.agent_id.as_str(), |a| &a.name);
        let count = pool.map(|items| {
            items
                .iter()
                .filter(|c| c.agent_id == entry.agent_id)
                .count()
        });
        let mut lines = Vec::new();
        if let Some(label) = agent
            .and_then(|a| a.account.as_ref())
            .filter(|v| !v.is_empty())
        {
            lines.push(label.clone());
        }
        if !entry.by_default {
            lines.push(t.setting("agents.workflow.auto.offByDefault").to_owned());
        }
        if entry.allowed {
            lines.push(match count {
                None => t
                    .setting("agents.workflow.auto.pool.agentAllModels")
                    .to_owned(),
                Some(0) => t
                    .setting("agents.workflow.auto.pool.agentNoneInPool")
                    .to_owned(),
                Some(n) => t
                    .setting("agents.workflow.auto.pool.agentSelectedCount")
                    .replace("{{count}}", &n.to_string()),
            });
        }
        let id = entry.agent_id.clone();
        let next = !entry.allowed;
        let controls = row()
            .gap(px(12.))
            .when(entry.allowed, |el| {
                let text = count.map_or_else(
                    || t.setting("agents.workflow.auto.pool.pickModels").to_owned(),
                    |n| {
                        t.setting("agents.workflow.auto.pool.selectedModelsBtn")
                            .replace("{{count}}", &n.to_string())
                    },
                );
                let target = entry.agent_id.clone();
                el.child(ghost_btn(
                    t,
                    ("wf-pick-models", i),
                    &text,
                    cx,
                    move |this, _, cx| {
                        let editor = &mut this.settings.workflow_editor;
                        editor.agent_models =
                            (editor.agent_models.as_ref() != Some(&target)).then(|| target.clone());
                        editor.pool_open = false;
                        cx.notify();
                    },
                ))
            })
            .child(
                switch_btn(
                    t,
                    ("wf-pick", i),
                    entry.allowed,
                    busy,
                    cx,
                    move |this, _, cx| {
                        this.request_workflow_choices(Some(Change::Pick(id.clone(), next)), cx)
                    },
                )
                .aria_label(
                    t.setting("agents.workflow.auto.switch")
                        .replace("{{agent}}", name),
                ),
            );
        let info = crate::settings::controls::row_label(
            t,
            name,
            (!lines.is_empty()).then(|| lines.join(" · ")).as_deref(),
        );
        let layout = if state.narrow {
            col()
        } else {
            row().justify_between()
        };
        body = body.child(
            layout
                .min_h(px(60.))
                .py(px(10.))
                .px(px(16.))
                .gap(px(10.))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(info)
                .child(controls),
        );
        if entry.allowed && editor.agent_models.as_ref() == Some(&entry.agent_id) {
            body = body.child(
                col()
                    .id("wf-model-list")
                    .p(px(8.))
                    .mx(px(12.))
                    .mb(px(12.))
                    .rounded(px(10.))
                    .max_h(px(232.))
                    .overflow_y_scroll()
                    .bg(t.c("shell-frame"))
                    .child(models(this, i, entry, agent, choices, cx)),
            );
        }
    }
    body
}

fn models(
    this: &Workbench,
    index: usize,
    entry: &AutoAgent,
    agent: Option<&Agent>,
    choices: &Choices,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let pool = choices.auto_model_pool.as_deref().unwrap_or_default();
    let name = agent.map_or(entry.agent_id.as_str(), |a| &a.name);
    let target = entry.agent_id.clone();
    let mut items = col().flex_shrink_0().gap(px(2.)).child(
        row()
            .justify_between()
            .gap(px(6.))
            .px(px(6.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-strong"))
                    .child(
                        t.setting("agents.workflow.auto.pool.agentModelsTitle")
                            .replace("{{agent}}", name),
                    ),
            )
            .when(pool.iter().any(|p| p.agent_id == entry.agent_id), |el| {
                el.child(ghost_btn(
                    t,
                    ("wf-clear-models", index),
                    t.setting("agents.workflow.auto.pool.clearAgent"),
                    cx,
                    move |this, _, cx| {
                        let Some(saved) = this.current_choices() else {
                            return;
                        };
                        let mut next = saved.auto_model_pool.clone().unwrap_or_default();
                        next.retain(|p| p.agent_id != target);
                        this.request_workflow_choices(Some(Change::Pool(Some(next))), cx);
                    },
                ))
            }),
    );
    let mut available: Vec<_> = agent
        .into_iter()
        .flat_map(|a| a.models.iter().map(|m| (&m.id, &m.name)))
        .collect();
    for saved in pool.iter().filter(|p| p.agent_id == entry.agent_id) {
        if !available.iter().any(|(id, _)| **id == saved.model) {
            available.push((&saved.model, &saved.model));
        }
    }
    if let Some(status) = agent.and_then(|a| this.workflow_read_status(a, "wf-read-pool", cx)) {
        items = items.child(status);
    } else if available.is_empty() {
        return items.child(
            message(
                t,
                if this.live_settings.workflow_choices.models_pending.is_some() {
                    t.setting("general.lightModel.reading")
                } else {
                    t.setting("general.lightModel.noModels")
                }
                .into(),
                false,
            )
            .px(px(6.)),
        );
    }
    for (i, (key, label)) in available.into_iter().enumerate() {
        let pair = Candidate {
            agent_id: entry.agent_id.clone(),
            model: key.clone(),
        };
        let checked = pool.contains(&pair);
        let full = !checked && pool.len() >= 64;
        let busy = this.live_settings.workflow_choices.pending.is_some();
        let button = row()
            .id(("wf-pair", i))
            .role(Role::CheckBox)
            .aria_toggled(checked.into())
            .aria_label(label.clone())
            .min_h(px(28.))
            .px(px(7.))
            .gap(px(8.))
            .rounded(px(6.))
            .when(full || busy, |el| el.opacity(0.5))
            .when(!full && !busy, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(change) =
                            this.current_choices().and_then(|c| c.toggle(pair.clone()))
                        {
                            this.request_workflow_choices(Some(change), cx);
                        }
                    }))
            })
            .child(
                row()
                    .size(px(14.))
                    .rounded(px(4.))
                    .justify_center()
                    .border_1()
                    .border_color(if checked {
                        t.c("control-on")
                    } else {
                        t.c("border-strong")
                    })
                    .when(checked, |el| {
                        el.bg(t.c("control-on")).child(crate::ui::icon(
                            "Tick02Icon",
                            10.,
                            t.c("switch-thumb"),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-ink"))
                    .child(label.clone()),
            );
        items = items.child(button);
    }
    div().child(div().id(("wf-agent-models", index)).child(items))
}

impl Workbench {
    fn current_choices(&self) -> Option<&Choices> {
        if self.live.is_some() {
            self.live_settings.workflow_choices.saved.as_ref()
        } else {
            self.settings.workflow_editor.preview.as_ref()
        }
    }
}
