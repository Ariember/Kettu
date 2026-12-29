//! Configure a home agent's ordered takeover chain without changing the other agents' rules.
use super::*;
use crate::settings::{Settings, controls::select_button, select};
use crate::settings_live::{AgentModelRows, AtLimitMode, AtLimitRule, AtLimitStep};

const MAX_STEPS: usize = 32;
const STEP_MENU: &str = "menu-at-limit-step";

fn candidate(home: &AgentViewItem, other: &AgentViewItem) -> bool {
    !other.disabled && other.id != home.id && other.harness_id != "fake-agent"
}

fn new_step(
    home: &AgentViewItem,
    target: &AgentViewItem,
    table: Option<&AgentModelRows>,
) -> AtLimitStep {
    AtLimitStep {
        agent: target.id.clone(),
        model: (target.harness_id != home.harness_id)
            .then(|| {
                table
                    .and_then(|rows| rows.quotas.get(&target.id))
                    .and_then(|q| q.default_model.clone())
                    .or_else(|| target.models.first().map(|choice| choice.id.clone()))
            })
            .flatten(),
        effort: None,
    }
}

fn defaults(
    home: &AgentViewItem,
    agents: &[AgentViewItem],
    peers_only: bool,
    table: Option<&AgentModelRows>,
) -> Vec<AtLimitStep> {
    let peers: Vec<_> = agents
        .iter()
        .filter(|agent| candidate(home, agent) && agent.harness_id == home.harness_id)
        .take(MAX_STEPS)
        .map(|agent| new_step(home, agent, table))
        .collect();
    if peers_only || !peers.is_empty() {
        return peers;
    }
    agents
        .iter()
        .find(|agent| candidate(home, agent))
        .map(|agent| new_step(home, agent, table))
        .into_iter()
        .collect()
}

fn resolved(s: &Settings, home: &AgentViewItem, agents: &[AgentViewItem]) -> AtLimitRule {
    if let Some(rule) = s.at_limit.as_ref().and_then(|rules| rules.get(&home.id)) {
        return rule.clone();
    }
    let to = if s.auto_switch_account_on_limit {
        defaults(home, agents, true, None)
    } else {
        vec![]
    };
    let mode = if !to.is_empty() {
        AtLimitMode::Swap
    } else if s.plan_limit_fallback {
        AtLimitMode::Wait
    } else {
        AtLimitMode::Stop
    };
    AtLimitRule { mode, to }
}

fn save(this: &mut Workbench, home: &str, rule: AtLimitRule) {
    if let Some(rules) = &mut this.settings.at_limit {
        rules.insert(home.to_owned(), rule);
    }
}

fn status(
    t: Theme,
    target: Option<&AgentViewItem>,
    table: Option<&AgentModelRows>,
    model: Option<&str>,
) -> Option<(String, bool)> {
    let Some(target) = target else {
        return Some((t.setting("agents.atLimit.status.removed").to_owned(), true));
    };
    if target.disabled {
        return Some((t.setting("agents.atLimit.status.off").to_owned(), true));
    }
    let readings = table.and_then(|data| data.quotas.get(&target.id));
    if target.state == "sign_in" || readings.is_some_and(|r| r.signed_out) {
        return Some((
            t.setting("agents.atLimit.status.signedOut").to_owned(),
            true,
        ));
    }
    if let Some(readings) = readings {
        let quota = readings.readings.get(model.unwrap_or_default())?;
        if quota.exhausted {
            let reset = match quota.resets_at {
                Some(time) => format_reset_time(time, t)?,
                None => t.setting("agents.atLimit.status.usedUp").to_owned(),
            };
            return Some((reset, true));
        }
        return Some((
            t.setting("agents.atLimit.status.left")
                .replace("{{percent}}", &format!("{:.0}", quota.left?)),
            false,
        ));
    }
    let limit = target.primary_limit.as_ref()?;
    if limit
        .resets_at
        .is_some_and(|time| format_reset_time(time, t).is_none())
    {
        return None;
    }
    let used = limit.used_percent?;
    if used >= 100. {
        return Some((
            limit
                .resets_at
                .and_then(|time| format_reset_time(time, t))
                .unwrap_or_else(|| t.setting("agents.atLimit.status.usedUp").to_owned()),
            true,
        ));
    }
    Some((
        t.setting("agents.atLimit.status.left").replace(
            "{{percent}}",
            &format!("{:.0}", (100. - used).clamp(0., 100.)),
        ),
        false,
    ))
}

fn levels<'a>(this: &'a Workbench, agent: &str, model: Option<&str>) -> &'a [LiveSettingsChoice] {
    let Some(target) = this
        .live_settings
        .agents_overview
        .as_ref()
        .and_then(|all| all.agents.iter().find(|a| a.id == agent))
    else {
        return &[];
    };
    let key = model
        .or_else(|| {
            this.live_settings
                .agents_extra
                .controls
                .page
                .models
                .as_ref()
                .and_then(|m| m.quotas.get(agent))
                .and_then(|q| q.default_model.as_deref())
        })
        .or_else(|| target.models.first().map(|m| m.id.as_str()))
        .unwrap_or_default();
    target
        .role_efforts
        .get(key)
        .filter(|choices| !choices.is_empty())
        .or_else(|| target.role_efforts.get(""))
        .map_or(&[], Vec::as_slice)
}

enum Edit {
    Model(Option<String>, bool),
    Effort(Option<String>),
    Earlier,
    Remove,
}

fn edited(mut rule: AtLimitRule, index: usize, edit: &Edit) -> AtLimitRule {
    let Some(step) = rule.to.get_mut(index) else {
        return rule;
    };
    match edit {
        Edit::Model(value, keep_effort) => {
            step.model.clone_from(value);
            if !keep_effort {
                step.effort = None;
            }
        }
        Edit::Effort(value) => step.effort.clone_from(value),
        Edit::Earlier if index > 0 => rule.to.swap(index, index - 1),
        Edit::Earlier => {}
        Edit::Remove => {
            rule.to.remove(index);
            if rule.to.is_empty() {
                rule.mode = AtLimitMode::Wait;
            }
        }
    }
    rule
}

fn step_menu(
    this: &Workbench,
    home: &AgentViewItem,
    target: Option<&AgentViewItem>,
    rule: &AtLimitRule,
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let step = &rule.to[index];
    let mut items = Vec::new();
    let mut selected = 0;
    let saved = std::rc::Rc::new(rule.clone());
    let mut push = |label: &str, hint: Option<&str>, checked: bool, edit: Edit| {
        let idx = items.len();
        if checked {
            selected = idx;
        }
        let title = label.to_owned();
        let home = home.id.clone();
        let rule = saved.clone();
        items.push(
            row()
                .id(("at-limit-option", idx))
                .role(gpui::Role::Button)
                .aria_label(title.clone())
                .aria_selected(checked)
                .cursor_pointer()
                .min_h(px(32. * t.ui_scale()))
                .px(px(10.))
                .py(px(5.))
                .gap(px(6.))
                .rounded(px(7.))
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(checked, |s| s.bg(t.c("shell-select")))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .child(div().truncate().text_size(px(t.ui)).child(title))
                        .when_some(hint, |d, hint| {
                            d.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(hint.to_owned()),
                            )
                        }),
                )
                .when(checked, |s| {
                    s.child(icon("Tick02Icon", 14., t.c("control-on")))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.open_menu = None;
                    this.settings.select_anchor.restore_focus(window, cx);
                    save(this, &home, edited((*rule).clone(), index, &edit));
                    cx.notify();
                })),
        );
    };
    let models = target.map_or(&[][..], |agent| agent.models.as_slice());
    let same = target.is_some_and(|target| target.harness_id == home.harness_id);
    let model_hint = Some(t.setting("agents.atLimit.menu.model"));
    if same {
        push(
            t.setting("agents.atLimit.menu.unchanged"),
            model_hint,
            step.model.is_none(),
            Edit::Model(None, true),
        );
    }
    if let Some(id) = &step.model
        && !models.iter().any(|m| m.id == *id)
    {
        push(id, model_hint, true, Edit::Model(Some(id.clone()), true));
    }
    for choice in models {
        let next = levels(this, &step.agent, Some(&choice.id));
        let keep = next.is_empty() || next.iter().any(|l| Some(&l.id) == step.effort.as_ref());
        push(
            &choice.name,
            model_hint,
            Some(&choice.id) == step.model.as_ref(),
            Edit::Model(Some(choice.id.clone()), keep),
        );
    }
    let efforts = levels(this, &step.agent, step.model.as_deref());
    if !efforts.is_empty() || step.effort.is_some() {
        let title = format!(
            "{} · {}",
            t.setting("agents.atLimit.menu.effort"),
            t.setting("agents.atLimit.menu.unchanged")
        );
        push(
            &title,
            Some(t.setting("agents.atLimit.menu.effortFallback")),
            step.effort.is_none(),
            Edit::Effort(None),
        );
        for level in efforts {
            push(
                &level.name,
                Some(t.setting("agents.atLimit.menu.effort")),
                Some(&level.id) == step.effort.as_ref(),
                Edit::Effort(Some(level.id.clone())),
            );
        }
    }
    if index > 0 {
        push(
            t.setting("agents.atLimit.menu.moveEarlier"),
            None,
            false,
            Edit::Earlier,
        );
    }
    push(
        t.setting("agents.atLimit.menu.remove"),
        None,
        false,
        Edit::Remove,
    );
    select::menu(t, "at-limit-options", items, selected, cx)
}

pub(super) fn render(
    this: &Workbench,
    home: &AgentViewItem,
    agents: &[AgentViewItem],
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let open = this.settings.open_menu;
    let rule = resolved(&this.settings, home, agents);
    let table = this
        .live_settings
        .agents_extra
        .controls
        .page
        .models_for(&home.id);
    let modes = [
        (
            AtLimitMode::Wait,
            t.setting("agents.atLimit.modes.wait.label"),
            None,
        ),
        (
            AtLimitMode::Swap,
            t.setting("agents.atLimit.modes.swap.label"),
            None,
        ),
        (
            AtLimitMode::Stop,
            t.setting("agents.atLimit.modes.stop.label"),
            None,
        ),
    ];
    let (current, desc) = match rule.mode {
        AtLimitMode::Wait => (0, "agents.atLimit.modes.wait.description"),
        AtLimitMode::Swap => (1, "agents.atLimit.modes.swap.description"),
        AtLimitMode::Stop => (2, "agents.atLimit.modes.stop.description"),
    };
    let mut body = card(t, false).mt(px(8.)).child(setting_row(
        t,
        "agents-at-limit",
        this.settings.row_state(),
        true,
        t.setting("agents.atLimit.name"),
        Some(t.setting(desc)),
        select_trigger(t, "menu-at-limit", open, None, modes[current].1, cx),
    ));
    if open == Some("menu-at-limit") {
        let id = home.id.clone();
        let next = defaults(home, agents, false, table);
        let kept = rule.to.clone();
        body = body.child(inline_select_menu(
            t,
            "option-at-limit",
            rule.mode,
            &modes,
            cx,
            move |this, mode, _, _| {
                let to = if mode == AtLimitMode::Swap && kept.is_empty() {
                    next.clone()
                } else {
                    kept.clone()
                };
                save(this, &id, AtLimitRule { mode, to });
            },
        ));
    }
    if rule.mode != AtLimitMode::Swap {
        return body;
    }
    let mut list = col().px(px(16.)).pb(px(12.)).gap(px(8.));
    for (idx, step) in rule.to.iter().enumerate() {
        let target = agents.iter().find(|a| a.id == step.agent);
        let name = target.map_or(step.agent.as_str(), |a| &a.name);
        let model = step
            .model
            .as_deref()
            .map_or(t.setting("agents.atLimit.sameModel"), |value| {
                target
                    .and_then(|a| a.models.iter().find(|m| m.id == value))
                    .map_or(value, |m| &m.name)
            });
        let effort = step.effort.as_deref().map(|effort| {
            let label = levels(this, &step.agent, step.model.as_deref())
                .iter()
                .find(|l| l.id == effort)
                .map_or(effort, |l| &l.name);
            t.setting("agents.atLimit.effortChip")
                .replace("{{level}}", label)
        });
        let prefix = if idx > 0 {
            "agents.atLimit.stepThen"
        } else if rule.to.len() > 1 {
            "agents.atLimit.stepFirst"
        } else {
            "agents.atLimit.stepTo"
        };
        let active = open == Some(STEP_MENU) && this.settings.select_anchor.item == idx;
        let label = t
            .setting("agents.atLimit.stepAria")
            .replace("{{index}}", &(idx + 1).to_string())
            .replace("{{name}}", name);
        let button = select_button(t, (STEP_MENU, idx), &label, active)
            .min_w_0()
            .child(agent_mark(&step.agent, 16., t))
            .child(div().truncate().child(name.to_owned()))
            .child(
                div()
                    .truncate()
                    .text_color(t.c("shell-muted"))
                    .child(model.to_owned()),
            )
            .when_some(effort, |el, level| el.child(div().truncate().child(level)))
            .when_some(
                status(t, target, table, step.model.as_deref()).filter(|(_, warn)| *warn),
                |el, (text, _)| {
                    el.child(
                        div()
                            .truncate()
                            .text_color(t.c("settings-warn-ink"))
                            .child(text),
                    )
                },
            )
            .child(icon("ArrowDown01Icon", 12., t.c("shell-muted")));
        list = list.child(
            row()
                .gap(px(8.))
                .text_size(px(t.ui - 1.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(t.c("shell-muted"))
                        .child(t.setting(prefix)),
                )
                .child(select::trigger_keyed(button, STEP_MENU, idx, active, cx)),
        );
        if active {
            list = list.child(step_menu(this, home, target, &rule, idx, cx));
        }
    }
    let remaining: Vec<_> = agents
        .iter()
        .filter(|a| candidate(home, a) && !rule.to.iter().any(|step| step.agent == a.id))
        .collect();
    if !remaining.is_empty() && rule.to.len() < MAX_STEPS {
        list = list.child(row().child(select_trigger(
            t,
            "menu-at-limit-add",
            open,
            Some("Add01Icon"),
            t.setting("agents.atLimit.addStep"),
            cx,
        )));
        if open == Some("menu-at-limit-add") {
            let id = home.id.clone();
            let labels: Vec<_> = remaining
                .iter()
                .map(|a| status(t, Some(a), table, None).map(|(text, _)| text))
                .collect();
            let choices: Vec<_> = remaining
                .iter()
                .enumerate()
                .map(|(i, a)| (i, a.name.as_str(), labels[i].as_deref()))
                .collect();
            let steps: Vec<_> = remaining.iter().map(|a| new_step(home, a, table)).collect();
            list = list.child(inline_select_menu(
                t,
                "at-limit-add",
                usize::MAX,
                &choices,
                cx,
                move |this, i, _, _| {
                    let mut next = rule.clone();
                    next.to.push(steps[i].clone());
                    save(this, &id, next);
                },
            ));
        }
    }
    body.child(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_harness_defaults_and_legacy_flags_do_not_replace_explicit_rules() {
        let mut settings = Settings::default();
        let mut agents: Vec<_> = settings
            .preview_agents
            .iter()
            .map(|p| preview_item(p, &[]))
            .collect();
        let home = &agents[0];
        let other = defaults(home, &agents, false, None);
        assert_eq!(other[0].agent, agents[1].id);
        assert_eq!(
            other[0].model.as_deref(),
            Some(agents[1].models[0].id.as_str())
        );
        let mut peer = preview_item(&settings.preview_agents[0], &[]);
        peer.id = "second".into();
        agents.push(peer);
        let home = &agents[0];
        settings.auto_switch_account_on_limit = true;
        let rule = resolved(&settings, home, &agents);
        assert_eq!(rule.mode, AtLimitMode::Swap);
        assert_eq!(
            rule.to,
            vec![AtLimitStep {
                agent: "second".into(),
                model: None,
                effort: None
            }]
        );
        settings.at_limit.as_mut().unwrap().insert(
            home.id.clone(),
            AtLimitRule {
                mode: AtLimitMode::Stop,
                to: rule.to.clone(),
            },
        );
        let own = resolved(&settings, home, &agents);
        assert_eq!(own.mode, AtLimitMode::Stop);
        assert_eq!(own.to, rule.to);
    }

    #[test]
    fn changing_models_discards_only_incompatible_efforts_and_empty_chain_waits() {
        let initial = AtLimitRule {
            mode: AtLimitMode::Swap,
            to: vec![AtLimitStep {
                agent: "codex".into(),
                model: None,
                effort: Some("high".into()),
            }],
        };
        let next = edited(initial, 0, &Edit::Model(Some("next".into()), true));
        assert_eq!(next.to[0].effort.as_deref(), Some("high"));
        let next = edited(next, 0, &Edit::Model(Some("other".into()), false));
        assert_eq!(next.to[0].effort, None);
        let next = edited(next, 0, &Edit::Remove);
        assert!(next.to.is_empty());
        assert_eq!(next.mode, AtLimitMode::Wait);
    }
}
