use super::*;
use crate::{
    providers_live::AgentProviders,
    settings::controls::{inline_select_menu, row_label, select_trigger},
    settings_live::{GatewayModel, LiveGateway},
};
use serde_json::json;

pub(super) fn new_models(
    t: Theme,
    menu: Option<&'static str>,
    current: NewModelsPolicy,
    disabled: bool,
    cx: &mut Context<Workbench>,
    apply: impl Fn(&mut Workbench, NewModelsPolicy, &mut Window, &mut Context<Workbench>)
    + Clone
    + 'static,
) -> Div {
    const MENU: &str = "provider-new-models";
    let options = [
        (
            NewModelsPolicy::All,
            t.setting("providers.newModels.all"),
            Some(t.setting("providers.newModels.allHint")),
        ),
        (
            NewModelsPolicy::Series,
            NewModelsPolicy::Series.label(t),
            Some(t.setting("providers.newModels.seriesHint")),
        ),
        (
            NewModelsPolicy::None,
            t.setting("providers.newModels.none"),
            Some(t.setting("providers.newModels.noneHint")),
        ),
    ];
    let (_, title, hint) = options
        .iter()
        .find(|(v, _, _)| *v == current)
        .copied()
        .unwrap();
    let trigger = if disabled {
        status_pill(t, PillTone::Neutral, title).into_any_element()
    } else {
        select_trigger(t, MENU, menu, None, title, cx).into_any_element()
    };
    col()
        .child(
            row()
                .flex_wrap()
                .gap(px(10.))
                .justify_between()
                .child(row_label(t, t.setting("providers.newModels.title"), hint))
                .child(trigger),
        )
        .when(menu == Some(MENU) && !disabled, |el| {
            el.child(inline_select_menu(
                t,
                "provider-new-models-item",
                current,
                &options,
                cx,
                apply,
            ))
        })
}

fn trouble(t: Theme, reason: &str) -> &'static str {
    t.setting(match reason {
        "not-running" => "providers.problem.notRunning",
        "key-refused" => "providers.problem.keyInvalid",
        "unreachable" => "providers.problem.unreachable",
        _ => "providers.problem.failed",
    })
}

fn is_local(address: &str) -> bool {
    let authority = address.split('/').next().unwrap_or_default();
    authority == "[::1]"
        || authority.starts_with("[::1]:")
        || matches!(authority.split(':').next(), Some("localhost" | "127.0.0.1"))
}

pub(super) fn read_label(t: Theme, checked_at: Option<i64>) -> String {
    let Some(at) = checked_at.filter(|&v| v > 0) else {
        return t.setting("providers.models.update").to_owned();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(at, |elapsed| elapsed.as_millis() as i64);
    let minutes = now.saturating_sub(at) / 60_000;
    if minutes < 1 {
        return t.setting("providers.models.updatedNow").to_owned();
    }
    let (number, unit) = if minutes >= 1440 {
        (minutes / 1440, t.tr("d", "天"))
    } else if minutes >= 60 {
        (minutes / 60, t.tr("h", "小时"))
    } else {
        (minutes, t.tr("m", "分钟"))
    };
    let elapsed = if t.zh {
        format!("{number} {unit}前")
    } else {
        format!("{number}{unit} ago")
    };
    t.setting("providers.models.updatedAgo")
        .replace("{{ago}}", &elapsed)
}

fn models(
    this: &Workbench,
    agent_id: &str,
    list: &[GatewayModel],
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let limit = this
        .live_settings
        .agents_extra
        .controls
        .page
        .gateway_limit
        .max(MAX_VISIBLE_MODELS);
    let mut body = col().gap(px(4.));
    let mut next = 0;
    let mut section = 0usize;
    while next < list.len().min(limit) {
        let maker = &list[next].maker;
        let count = list[next..]
            .iter()
            .take_while(|m| &m.maker == maker)
            .count();
        let group = &list[next..next + count];
        let selected = group.iter().filter(|m| m.enabled).count();
        let tick = selected < group.len();
        let ids: Vec<_> = group.iter().map(|m| m.id.clone()).collect();
        let id = agent_id.to_owned();
        let title = if maker.is_empty() {
            t.setting("providers.models.otherMakers")
        } else {
            maker.as_str()
        };
        let label = t
            .setting("providers.models.inMenuCount")
            .replace("{{selected}}", &selected.to_string())
            .replace("{{total}}", &count.to_string());
        body = body.child(
            row()
                .py(px(6.))
                .gap(px(8.))
                .child(row_label(t, title, Some(&label)))
                .when(!busy, |el| {
                    el.child(ghost_btn(
                        t,
                        ("gateway-maker-ticks", section),
                        t.setting(if tick {
                            "providers.models.selectAll"
                        } else {
                            "providers.models.selectNone"
                        }),
                        cx,
                        move |this, _, cx| {
                            this.request_gateway(
                                &id,
                                "gatewayTicks",
                                json!({"ids": ids, "enabled":tick}),
                                cx,
                            )
                        },
                    ))
                }),
        );
        section += 1;
        for (index, model) in group.iter().take(limit - next).enumerate() {
            let id = agent_id.to_owned();
            let value = model.id.clone();
            let on = model.enabled;
            let detail = [
                (model.name != model.id).then_some(model.id.as_str()),
                (!model.context.is_empty()).then_some(model.context.as_str()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            body = body.child(
                row()
                    .gap(px(8.))
                    .pl(px(8.))
                    .py(px(5.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(row_label(
                        t,
                        &model.name,
                        (!detail.is_empty()).then_some(detail.as_str()),
                    ))
                    .child(switch_btn(
                        t,
                        ("gateway-model-tick", next + index),
                        on,
                        busy,
                        cx,
                        move |this, _, cx| {
                            this.request_gateway(
                                &id,
                                "gatewayTicks",
                                json!({"ids":[value], "enabled":!on}),
                                cx,
                            )
                        },
                    )),
            );
        }
        next += count;
    }
    if list.len() > limit {
        let left = list.len() - limit;
        let label = t
            .setting(if left == 1 {
                "providers.models.moreModels_one"
            } else {
                "providers.models.moreModels_other"
            })
            .replace("{{count}}", &left.to_string());
        body = body.child(row().justify_center().child(ghost_btn(
            t,
            "gateway-more",
            &label,
            cx,
            move |this, _, cx| {
                this.live_settings.agents_extra.controls.page.gateway_limit =
                    limit + MAX_VISIBLE_MODELS;
                cx.notify();
            },
        )));
    }
    body
}

pub(super) fn source(
    this: &Workbench,
    agent: &AgentProviders,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let controls = &this.live_settings.agents_extra.controls;
    let Some(gateway) = controls
        .panels
        .get(&agent.agent_id)
        .and_then(|p| p.gateway.as_ref())
    else {
        return official_row(this, agent, busy, cx);
    };
    gateway_source(this, agent, gateway, busy, cx)
}

fn gateway_source(
    this: &Workbench,
    agent: &AgentProviders,
    gateway: &LiveGateway,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let page = &this.live_settings.agents_extra.controls.page;
    let aid = &agent.agent_id;
    let same = page.viewing_gateway(aid);
    let opened = !same || !page.gateway_closed;
    let pending = same && page.gateway_busy();
    let list = page.gateway.as_ref().filter(|_| same);
    let title = t.setting("agents.gateway.title");
    let id = aid.clone();
    let on = !agent.official_disabled;
    let refresh = aid.clone();
    let mut header = row().flex_wrap().gap(px(8.)).child(
        row()
            .id("gateway-expand")
            .min_w_0()
            .flex_1()
            .gap(px(8.))
            .cursor_pointer()
            .role(gpui::Role::Button)
            .aria_label(title)
            .aria_expanded(opened)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_settings.agents_extra.controls.page.gateway_closed = opened;
                if !opened {
                    this.live_providers.expanded_agent_binding = None;
                }
                this.settings.open_menu = None;
                cx.notify();
            }))
            .child(icon(
                if opened {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                13.,
                t.c("shell-muted"),
            ))
            .child(provider_mark(t, "gateway", is_local(&gateway.address), 20.))
            .child(row_label(t, title, Some(&gateway.address))),
    );
    if let Some(reason) = &gateway.trouble {
        header = header.child(status_pill(t, PillTone::Warning, trouble(t, reason)));
    } else if !opened && let Some(list) = list {
        let count = list.models.iter().filter(|m| m.enabled).count();
        header = header.child(status_pill(
            t,
            PillTone::Neutral,
            &t.setting("agents.modelProviders.modelCount")
                .replace("{{count}}", &count.to_string()),
        ));
    }
    if opened {
        header = if pending {
            header.child(status_pill(
                t,
                PillTone::Neutral,
                t.setting("providers.models.updating"),
            ))
        } else {
            header.child(secondary_btn(
                t,
                "gateway-refresh",
                &read_label(t, gateway.checked_at),
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| this.request_gateway(&refresh, "refreshGateway", json!({}), cx),
            ))
        };
    }
    header = header.child(switch_btn(
        t,
        "agent-official-enabled",
        on,
        busy || pending,
        cx,
        move |this, window, cx| {
            this.execute_provider_mutation(
                Mutation::SetOfficialDisabled {
                    agent_id: id.clone(),
                    disabled: on,
                },
                window,
                cx,
            )
        },
    ));
    let mut body = col()
        .px(px(14.))
        .py(px(12.))
        .gap(px(10.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(header);
    if let Some(err) = page.gateway_error.as_ref().filter(|_| same) {
        body = body.child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(err.clone()),
        );
    }
    if opened && let Some(list) = list {
        if list.models.is_empty() {
            body = body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("agents.gateway.unlisted")
                            .replace("{{agent}}", &agent.name),
                    ),
            );
        } else {
            let id = aid.clone();
            body = body
                .child(models(this, aid, &list.models, busy || pending, cx))
                .child(new_models(
                    t,
                    this.settings.open_menu,
                    list.new_models,
                    busy || pending,
                    cx,
                    move |this, policy, _, cx| {
                        this.request_gateway(&id, "gatewayPolicy", json!({"newModels":policy}), cx)
                    },
                ));
        }
    }
    let writes = agent.bindings.iter().any(|b| b.terminal_enabled)
        || page.models_for(aid).is_some_and(|m| m.writes);
    let note = match &gateway.file {
        Some(file) => t
            .setting(if writes {
                "agents.gateway.fromFile"
            } else {
                "agents.gateway.fromFileUntouched"
            })
            .replace("{{file}}", file),
        None => t.setting("agents.gateway.fromEnvironment").to_owned(),
    };
    body.child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(note),
    )
}
