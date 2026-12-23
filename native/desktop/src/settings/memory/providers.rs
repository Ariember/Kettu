use super::*;
use crate::{
    Page,
    catalog::{MarketKindFilter, MarketSpace, MarketSubView},
    market_live::LiveDetailTarget,
    memory_live::{MemoryBackend, Routing},
};

const LAYERS: [(&str, &str, &str, &str, &str, &str); 3] = [
    (
        "global",
        "memory-provider-global",
        "memory-global-select",
        "memory.providers.perLayer.globalName",
        "memory.providers.perLayer.globalHint",
        "UserIcon",
    ),
    (
        "project",
        "memory-provider-project",
        "memory-project-select",
        "memory.providers.perLayer.projectName",
        "memory.providers.perLayer.projectHint",
        "Folder01Icon",
    ),
    (
        "bot",
        "memory-provider-bot",
        "memory-bot-select",
        "memory.providers.perLayer.botName",
        "memory.providers.perLayer.botHint",
        "RoboticIcon",
    ),
];

fn backend_status_line(status: &MemoryBackendStatus, label: &str, t: Theme) -> Div {
    let color = match status.state {
        MemoryLayerState::Ready if status.healthy => t.c("success"),
        MemoryLayerState::Disabled => t.c("shell-muted"),
        MemoryLayerState::NeedsSetup => t.c("settings-warn-ink"),
        _ => t.c("danger"),
    };
    let state_text = if status.healthy && status.state == MemoryLayerState::Ready {
        t.tr("Healthy", "正常")
    } else {
        annotation(status.state, t).unwrap_or_else(|| t.tr("Unavailable", "不可用"))
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(summary) = &status.summary
        && !summary.is_empty()
    {
        parts.push(summary.clone());
    } else if status.has_error {
        parts.push(
            t.tr("Check plugin status or settings", "请检查插件状态或配置")
                .to_owned(),
        );
    }
    if let Some(counts) = &status.counts {
        let mut count_bits: Vec<String> = Vec::new();
        if let Some(n) = counts.global {
            count_bits.push(format!("{}: {n}", t.tr("Global", "全局")));
        }
        if let Some(n) = counts.project {
            count_bits.push(format!("{}: {n}", t.tr("Project", "项目")));
        }
        if let Some(n) = counts.bot {
            count_bits.push(format!("Bot: {n}"));
        }
        if !count_bits.is_empty() {
            parts.push(count_bits.join(" · "));
        }
    }
    if let Some(quota) = &status.quota {
        match (quota.used, quota.limit) {
            (Some(used), Some(limit)) => {
                parts.push(format!("{}: {used} / {limit}", t.tr("Quota", "配额")));
            }
            (Some(used), None) => {
                parts.push(format!("{}: {used}", t.tr("Used", "已用")));
            }
            _ => {}
        }
    }
    row()
        .flex_wrap()
        .gap(px(6.))
        .text_size(px(t.ui - 1.))
        .line_height(px(17.))
        .text_color(t.c("shell-muted"))
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-text"))
                .child(format!("{label} · {state_text}")),
        )
        .when(!parts.is_empty(), |el| {
            el.child(div().text_color(t.c("shell-faint")).child("·"))
                .child(div().child(parts.join(" · ")))
        })
}

fn annotation(state: MemoryLayerState, t: Theme) -> Option<&'static str> {
    Some(t.setting(match state {
        MemoryLayerState::Ready => return None,
        MemoryLayerState::NeedsSetup => "memory.providers.states.needsSetup",
        MemoryLayerState::Disabled => "memory.providers.states.disabled",
        MemoryLayerState::Missing => "memory.providers.states.missing",
        MemoryLayerState::Error => "memory.providers.states.error",
    }))
}

fn option_name(backend: &MemoryBackend, t: Theme) -> String {
    match annotation(backend.state, t) {
        Some(label) => format!("{} ({label})", backend.name),
        None => backend.name.clone(),
    }
}

impl Workbench {
    fn memory_plugins(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog.market_space = MarketSpace::Discover;
        self.catalog.discover_kind = MarketKindFilter::Plugins;
        self.catalog.market_view = MarketSubView::Directory;
        self.navigate(Page::Marketplace, window, cx);
        self.ensure_inputs(window, cx);
        if self.live.is_some() {
            self.ensure_live_market_loaded(cx);
            self.live_market.space = Some(MarketSpace::Discover);
            self.live_market.discover_kind = Some(MarketKindFilter::Plugins);
            if let Some(id) = id {
                self.open_live_market_detail(LiveDetailTarget::InstalledPlugin(id), cx);
                return;
            }
            self.close_live_market_detail(cx);
        }
        if let Some(input) = self.catalog.inputs.market_search.clone() {
            input.update(cx, |state, cx| state.set_value("memory", window, cx));
        }
        if self.live.is_some() {
            self.request_live_market_search("memory".to_owned(), MarketKindFilter::Plugins, cx);
        }
        cx.notify();
    }

    pub(super) fn memory_source_pill(
        &self,
        ov: &MemoryOverview,
        status: &MemoryLayerStatus,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let label = ov.routing.label(&status.backend_id, t);
        let plugin = ov
            .routing
            .backend(&status.backend_id)
            .map(|backend| backend.plugin_id.clone());
        let color = match status.state {
            MemoryLayerState::Ready => t.c("success"),
            MemoryLayerState::Disabled => t.c("shell-muted"),
            MemoryLayerState::NeedsSetup => t.c("settings-warn-ink"),
            _ => t.c("danger"),
        };
        row()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .rounded_full()
            .gap(px(5.))
            .max_w(px(158.))
            .h(px(22.))
            .px(px(8.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-text"))
            .bg(t.c("bg-subtle"))
            .hover(|el| el.bg(t.c("shell-hover")))
            .child(div().size(px(6.)).rounded_full().bg(color))
            .child(div().truncate().child(label))
            .child(icon("ArrowUpRight01Icon", 11., t.c("shell-muted")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.memory_plugins(plugin.clone(), window, cx)
            }))
    }

    pub(super) fn memory_provider_rows(
        &self,
        card: Div,
        ov: &MemoryOverview,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut state = self.settings.row_state();
        let routing = &ov.routing;
        let provider = &routing.providers.default_backend;
        let layers = &routing.providers.layer_overrides;
        let reveal = LAYERS.iter().any(|(_, id, ..)| state.flashed == Some(*id));
        let check_status_btn = |id: &'static str, cx: &mut Context<Self>| {
            let probing = self.live_memory.any_backend_status_loading();
            ghost_btn(
                t,
                id,
                if probing {
                    t.tr("Checking…", "检查中…")
                } else {
                    t.tr("Check status", "检查状态")
                },
                cx,
                |this, _, cx| this.probe_active_memory_backends(cx),
            )
            .when(probing, |el| el.opacity(0.55).cursor_default())
        };
        let status_strip = self.render_backend_status_strip(ov);
        if !routing.configurable() {
            if reveal || state.flashed == Some("memory-provider-layers") {
                state.flashed = Some("memory-provider");
            }
            let controls = row()
                .flex_wrap()
                .gap(px(6.))
                .child(check_status_btn("memory-check-backend-status", cx))
                .child(secondary_btn(
                    t,
                    "memory-plugin-browser",
                    t.setting("memory.providers.browsePlugins"),
                    None,
                    cx,
                    |this, window, cx| this.memory_plugins(None, window, cx),
                ));
            return card
                .child(setting_row(
                    t,
                    "memory-provider",
                    state,
                    false,
                    t.setting("memory.providers.rowName"),
                    Some(t.setting("memory.providers.noPluginsDesc")),
                    controls,
                ))
                .when_some(status_strip, |el, strip| el.child(strip));
        }
        let mut actions = row()
            .flex_wrap()
            .gap(px(6.))
            .child(self.memory_provider_menu(
                routing,
                "default",
                "memory-default-provider-select",
                cx,
            ))
            .child(check_status_btn("memory-check-backend-status", cx));
        if let Some(backend) = routing.backend(provider) {
            let plugin = backend.plugin_id.clone();
            actions = actions.child(secondary_btn(
                t,
                "memory-configure-plugin",
                t.setting("memory.providers.configurePlugin"),
                None,
                cx,
                move |this, window, cx| this.memory_plugins(Some(plugin.clone()), window, cx),
            ));
        } else {
            actions = actions.child(ghost_btn(
                t,
                "memory-more-plugins",
                t.setting("memory.providers.morePlugins"),
                cx,
                |this, window, cx| this.memory_plugins(None, window, cx),
            ));
        }
        let default_desc = if let Some(backend) = routing.backend(provider) {
            t.setting("memory.providers.default.receives")
                .replace("{{name}}", &backend.name)
        } else {
            t.setting("memory.providers.default.hint").to_owned()
        };
        let expanded = reveal
            || self
                .live_memory
                .catalog
                .per_layer
                .unwrap_or(!layers.is_empty());
        let mut toggle = row()
            .id("memory-override-toggle")
            .role(gpui::Role::Button)
            .aria_label(t.setting("memory.providers.perLayer.label"))
            .aria_expanded(expanded)
            .focusable()
            .tab_stop(true)
            .gap(px(6.))
            .py(px(4.))
            .px(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|el| el.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.flashed_row = None;
                this.live_memory.catalog.per_layer = Some(!expanded);
                cx.notify();
            }));
        if !layers.is_empty() {
            let label = t
                .setting(if !t.zh && layers.len() == 1 {
                    "memory.providers.perLayer.overrideCount_one"
                } else {
                    "memory.providers.perLayer.overrideCount_other"
                })
                .replace("{{count}}", &layers.len().to_string());
            toggle = toggle.child(status_pill(t, PillTone::Neutral, &label));
        }
        toggle = toggle.child(crate::ui::chevron_down_up(
            "memory-override-chev",
            expanded,
            14.,
            t.c("shell-muted"),
            t,
        ));
        let card = card
            .child(setting_row(
                t,
                "memory-provider",
                state,
                false,
                t.setting("memory.providers.default.label"),
                Some(&default_desc),
                actions,
            ))
            .when_some(status_strip, |el, strip| el.child(strip))
            .child(setting_row(
                t,
                "memory-provider-layers",
                state,
                false,
                t.setting("memory.providers.perLayer.label"),
                Some(t.setting("memory.providers.perLayer.hint")),
                toggle,
            ));
        let layer_rows = expanded.then(|| {
            let mut list = col().w_full();
            for (layer, id, menu, name, hint_key, glyph) in LAYERS {
                let layer_status = match layer {
                    "global" => Some(&ov.layers.global),
                    "project" => Some(&ov.layers.project),
                    "bot" => ov.layers.bot.as_ref(),
                    _ => None,
                };
                let override_id = layers.get(layer).map(String::as_str);
                let overridden_to_plugin =
                    override_id.is_some_and(|val| !val.is_empty() && val != "builtin");
                let hint_text = if overridden_to_plugin {
                    let effective_id = layer_status
                        .map(|s| s.backend_id.as_str())
                        .or(override_id)
                        .unwrap_or("builtin");
                    t.setting("memory.providers.syncBoundaryShort")
                        .replace("{{provider}}", &routing.label(effective_id, t))
                } else {
                    t.setting(hint_key).to_owned()
                };
                let title_with_icon = row()
                    .gap(px(6.))
                    .child(icon(glyph, 13., t.c("shell-muted")))
                    .child(t.setting(name))
                    .when_some(
                        layer_status.filter(|s| s.external && !s.is_ready()),
                        |el, st| {
                            let note = annotation(st.state, t).unwrap_or("");
                            el.when(!note.is_empty(), |el2| {
                                el2.child(status_pill(
                                    t,
                                    if st.state == MemoryLayerState::NeedsSetup {
                                        PillTone::Warning
                                    } else {
                                        PillTone::Neutral
                                    },
                                    note,
                                ))
                            })
                        },
                    );
                let control = self.memory_provider_menu(routing, layer, menu, cx);
                let content = if self.settings.narrow_page {
                    col().gap(px(8.))
                } else {
                    row().justify_between().gap(px(16.))
                };
                let layer_row = content
                    .id(id)
                    .px(px(16.))
                    .py(px(11.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(title_with_icon),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .line_height(px(17.))
                                    .text_color(t.c("shell-muted"))
                                    .child(hint_text),
                            ),
                    )
                    .child(control);
                list = list.child(state.apply(layer_row, id, t, false, t.setting(name)));
            }
            list.into_any_element()
        });
        card.child(crate::ui::disclosure_enter(
            "memory-provider-layers-body",
            expanded,
            t,
            layer_rows,
        ))
    }

    fn render_backend_status_strip(&self, ov: &MemoryOverview) -> Option<Div> {
        let t = self.theme;
        let statuses = &self.live_memory.backend_statuses;
        let err = self.live_memory.backend_status_error.as_deref();
        if statuses.is_empty() && err.is_none() {
            return None;
        }
        let mut strip = col()
            .px(px(16.))
            .py(px(10.))
            .gap(px(5.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"));
        for status in statuses.values() {
            let label = ov.routing.label(&status.backend_id, t);
            strip = strip.child(backend_status_line(status, &label, t));
        }
        if let Some(code) = err {
            strip = strip.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(error_label(code, t)),
            );
        }
        Some(strip)
    }

    fn memory_provider_menu(
        &self,
        routing: &Routing,
        layer: &'static str,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let default = &routing.providers.default_backend;
        let selected = if layer == "default" {
            Some(default)
        } else {
            routing.providers.layer_overrides.get(layer)
        };
        let mut choices: Vec<(Option<String>, String, Option<String>)> = Vec::new();
        if layer != "default" {
            let inherited_supported = default == "builtin"
                || routing
                    .backend(default)
                    .is_some_and(|b| b.layers.iter().any(|l| l == layer));
            let inherited_name = if inherited_supported {
                routing.label(default, t)
            } else {
                t.setting("memory.providers.builtinOption").to_owned()
            };
            choices.push((
                None,
                t.setting("memory.providers.followDefault")
                    .replace("{{name}}", &inherited_name),
                None,
            ));
        }
        choices.push((
            Some("builtin".into()),
            t.setting("memory.providers.builtinOption").to_owned(),
            None,
        ));
        for backend in &routing.backends {
            if layer != "default" && !backend.layers.iter().any(|name| name == layer) {
                continue;
            }
            let hint = (backend.layers.len() < 3).then(|| {
                let names = LAYERS
                    .iter()
                    .filter(|(name, ..)| backend.layers.iter().any(|l| l == *name))
                    .map(|(_, _, _, name, _, _)| t.setting(name))
                    .collect::<Vec<_>>()
                    .join(if t.zh { "、" } else { ", " });
                t.setting("memory.providers.supportsLayers")
                    .replace("{{layers}}", &names)
            });
            choices.push((Some(backend.id.clone()), option_name(backend, t), hint));
        }
        if let Some(value) = selected
            && !choices.iter().any(|(v, _, _)| v.as_ref() == Some(value))
        {
            choices.push((
                Some(value.clone()),
                format!(
                    "{} ({})",
                    routing.label(value, t),
                    t.setting("memory.providers.states.missing")
                ),
                None,
            ));
        }
        let current = choices
            .iter()
            .position(|(v, _, _)| v.as_ref() == selected)
            .unwrap_or(0);
        let mut trigger = col().child(
            select_trigger(
                t,
                id,
                self.settings.open_menu,
                None,
                &choices[current].1,
                cx,
            )
            .w(px(if self.settings.narrow_page {
                175.
            } else {
                195.
            })),
        );
        if self.settings.open_menu == Some(id) {
            let labels = choices
                .iter()
                .enumerate()
                .map(|(i, (_, label, hint))| (i, label.as_str(), hint.as_deref()))
                .collect::<Vec<_>>();
            let values = choices
                .iter()
                .map(|(v, _, _)| v.clone())
                .collect::<Vec<_>>();
            trigger = trigger.child(inline_select_menu(
                t,
                id,
                current,
                &labels,
                cx,
                move |this, index, _, cx| {
                    if index != current {
                        this.set_memory_provider(layer, values[index].clone(), false, cx);
                    }
                },
            ));
        }
        trigger
    }

    pub(super) fn degraded_memory_panel(
        &self,
        ov: &MemoryOverview,
        project: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (status, layer) = if project {
            (&ov.layers.project, "project")
        } else {
            (&ov.layers.global, "global")
        };
        let (title, hint) = match status.state {
            MemoryLayerState::NeedsSetup => (
                "memory.degraded.needsSetupTitle",
                "memory.degraded.needsSetupBody",
            ),
            MemoryLayerState::Disabled => (
                "memory.degraded.disabledTitle",
                "memory.degraded.disabledBody",
            ),
            MemoryLayerState::Missing => (
                "memory.degraded.missingTitle",
                "memory.degraded.missingBody",
            ),
            _ => ("memory.degraded.errorTitle", "memory.degraded.errorBody"),
        };
        let is_missing = status.state == MemoryLayerState::Missing;
        let plugin = ov
            .routing
            .backend(&status.backend_id)
            .map(|backend| backend.plugin_id.clone());
        let backend_id_probe = status.backend_id.clone();
        let probing = self.live_memory.backend_status_loading(&status.backend_id);
        let probed = self.live_memory.backend_statuses.get(&status.backend_id);
        let provider_label = ov.routing.label(&status.backend_id, t);
        let mut actions = row().flex_wrap().gap(px(8.)).mt(px(6.));
        if is_missing || plugin.is_none() {
            actions = actions.child(primary_btn(
                t,
                if project {
                    "memory-browse-plugins-project"
                } else {
                    "memory-browse-plugins-global"
                },
                t.setting("memory.providers.browsePlugins"),
                None,
                cx,
                |this, window, cx| this.memory_plugins(None, window, cx),
            ));
        } else {
            actions = actions.child(primary_btn(
                t,
                if project {
                    "memory-plugin-project"
                } else {
                    "memory-plugin-global"
                },
                t.setting("memory.degraded.openPluginSettings"),
                None,
                cx,
                move |this, window, cx| this.memory_plugins(plugin.clone(), window, cx),
            ));
        }
        actions = actions
            .child(secondary_btn(
                t,
                if project {
                    "memory-reset-project"
                } else {
                    "memory-reset-global"
                },
                t.setting("memory.degraded.switchToBuiltin"),
                None,
                cx,
                move |this, _, cx| {
                    this.set_memory_provider(layer, Some("builtin".into()), true, cx)
                },
            ))
            .child(
                ghost_btn(
                    t,
                    if project {
                        "memory-probe-project"
                    } else {
                        "memory-probe-global"
                    },
                    if probing {
                        t.tr("Checking…", "检查中…")
                    } else {
                        t.tr("Check status", "检查状态")
                    },
                    cx,
                    move |this, _, cx| {
                        this.request_memory_backend_status(backend_id_probe.clone(), cx)
                    },
                )
                .when(probing, |el| el.opacity(0.55).cursor_default()),
            );
        col()
            .p(px(14.))
            .gap(px(6.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-strong"))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(
                        if is_missing {
                            "PlugSocketIcon"
                        } else {
                            "Alert02Icon"
                        },
                        16.,
                        if status.state == MemoryLayerState::NeedsSetup {
                            t.c("settings-warn-ink")
                        } else {
                            t.c("danger")
                        },
                    ))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(t.setting(title).replace("{{provider}}", &provider_label)),
                    ),
            )
            .child(
                div()
                    .text_color(t.c("shell-muted"))
                    .text_size(px(t.ui - 1.))
                    .child(t.setting(hint)),
            )
            .when_some(probed, |el, st| {
                el.child(backend_status_line(st, &provider_label, t))
            })
            .child(actions)
    }
}
