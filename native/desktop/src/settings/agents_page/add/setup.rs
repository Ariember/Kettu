//! The choices come from the host's model API registry. Only selected IDs and
//! their revisions go back, so a pending form cannot silently bind a new route.
use super::*;
use crate::{
    providers_live::{ConnectionState, ProviderRoute, State},
    settings::{providers::provider_mark, select},
};
use gpui::Role;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const SITE_MENU: &str = "agent-add-codebuddy-site";

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Route {
    Direct,
    Convert,
    Unavailable,
}

#[derive(Deserialize)]
struct Source {
    id: String,
    name: String,
    icon: Option<String>,
    models: usize,
    #[serde(default)]
    local: bool,
    problem: bool,
    revision: u64,
    routes: BTreeMap<String, Route>,
}

pub(super) struct Setup {
    sources: Vec<Source>,
    pending: Option<u32>,
    failed: bool,
    pub(super) selected: Vec<String>,
    pub(super) official: bool,
    pub(super) key: keys::KeyField,
    with_key: bool,
    china: bool,
}

impl Setup {
    pub(super) fn new(
        this: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let mut sources = vec![];
        let mut pending = None;
        let mut failed = false;
        if this.live.is_some() {
            pending = this.send_service(
                "settings",
                this.active,
                json!({"action":"agentAddSources"}),
                cx,
            );
            failed = pending.is_none();
        } else {
            this.load_live_providers(cx);
            if let Some(snapshot) = &this.live_providers.snapshot {
                sources = snapshot
                    .providers
                    .iter()
                    .map(|p| Source {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        icon: p.icon.clone(),
                        local: p.is_local,
                        problem: matches!(
                            p.status,
                            ConnectionState::AuthError | ConnectionState::Unreachable
                        ),
                        revision: snapshot.revision,
                        models: if p.enabled_model_count > 0 {
                            p.enabled_model_count
                        } else {
                            p.total_model_count
                        },
                        routes: ["claude-code", "codex"]
                            .into_iter()
                            .map(|id| {
                                (
                                    id.to_owned(),
                                    match State::preview_route(id, p) {
                                        ProviderRoute::Direct { .. } => Route::Direct,
                                        ProviderRoute::Convert { .. } => Route::Convert,
                                        ProviderRoute::Unavailable { .. } => Route::Unavailable,
                                    },
                                )
                            })
                            .collect(),
                    })
                    .collect();
            }
        }
        Self {
            sources,
            pending,
            failed,
            selected: vec![],
            official: true,
            with_key: false,
            china: false,
            key: keys::KeyField::new(this.theme, true, window, cx),
        }
    }

    pub(super) fn reset(&mut self, window: &mut Window, cx: &mut Context<Workbench>) {
        self.selected.clear();
        self.official = true;
        self.with_key = false;
        self.china = false;
        self.key
            .input
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    fn show_login(&self, h: &LiveAddableHarness, default: bool) -> bool {
        !default && (h.takes_key || h.harness_id == "codebuddy") && (!h.providers || self.official)
    }

    fn key_active(&self, h: &LiveAddableHarness, default: bool) -> bool {
        self.show_login(h, default) && (h.harness_id == "codebuddy" || self.with_key)
    }

    pub(super) fn valid(
        &self,
        h: &LiveAddableHarness,
        default: bool,
        cx: &Context<Workbench>,
    ) -> bool {
        if !self.key_active(h, default) {
            return true;
        }
        self.key.valid(cx)
            || (h.harness_id == "deepseek"
                && !self.selected.is_empty()
                && self.key.input.read(cx).value().trim().is_empty())
    }

    pub(super) fn payload(
        &self,
        h: &LiveAddableHarness,
        default: bool,
        cx: &Context<Workbench>,
    ) -> Option<Value> {
        let mut data = json!({"confirmed":true});
        if h.providers {
            if !self.official {
                data["disableOfficial"] = json!(true)
            }
            if !self.selected.is_empty() {
                data["sources"] = Value::Array(
                    self.selected
                        .iter()
                        .filter_map(|id| self.sources.iter().find(|s| &s.id == id))
                        .map(|s| json!({"id":s.id,"revision":s.revision}))
                        .collect(),
                );
            }
        }
        if self.key_active(h, default) {
            if h.harness_id == "codebuddy" {
                data["site"] = json!(if self.china { "china" } else { "international" });
            }
            let value = self.key.input.read(cx).value();
            if !value.trim().is_empty() {
                data["key"] = json!(value.trim())
            }
        }
        data.as_object()
            .is_some_and(|obj| obj.len() > 1)
            .then_some(data)
    }

    fn sources(
        &self,
        this: &Workbench,
        h: &LiveAddableHarness,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let t = this.theme;
        let busy = this.live_settings.agents_action_token.is_some();
        let count = self.selected.len();
        let effect = match (self.official, count) {
            (true, 0) => None,
            (false, 0) => Some("agents.add.modelSources.effectNone"),
            (false, 1) => Some("agents.add.modelSources.effectProviderOnly_one"),
            (false, _) => Some("agents.add.modelSources.effectProviderOnly_other"),
            (true, 1) => Some("agents.add.modelSources.effectBoth_one"),
            (true, _) => Some("agents.add.modelSources.effectBoth_other"),
        }
        .map(|key| t.setting(key).replace("{{count}}", &count.to_string()));
        let title = t.setting(if h.native_sources {
            "agents.modelProviders.officialRow.nativeTitle"
        } else {
            "agents.modelProviders.officialRow.officialTitle"
        });
        let badge = t.setting(if h.native_sources {
            "agents.modelProviders.officialRow.nativeBadge"
        } else {
            "agents.modelProviders.officialRow.officialBadge"
        });
        let subtitle = t.setting(match (h.native_sources, self.official) {
            (true, true) => "agents.add.modelSources.nativeEnabledHint",
            (true, false) => "agents.modelProviders.officialRow.disabledNativeSubtitle",
            (false, true) => "agents.add.modelSources.officialEnabledHint",
            (false, false) => "agents.modelProviders.officialRow.disabledSubtitle",
        });
        let mut options = col()
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                row()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .child(agent_mark(&h.harness_id, 22., t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .flex_wrap()
                                    .child(title)
                                    .child(status_pill(t, PillTone::Neutral, badge)),
                            )
                            .child(hint(t, subtitle)),
                    )
                    .child(switch_btn(
                        t,
                        "agent-add-official",
                        self.official,
                        busy,
                        cx,
                        |this, window, cx| {
                            if let Some(form) = &mut this.settings.agent_dialog {
                                form.setup.official = !form.setup.official;
                                if !form.setup.official {
                                    form.setup
                                        .key
                                        .input
                                        .update(cx, |field, cx| field.set_value("", window, cx));
                                }
                                cx.notify()
                            }
                        },
                    )),
            );
        if self.sources.is_empty() {
            let msg = if self.failed {
                t.tr("Could not read Model APIs.", "读取模型 API 失败。")
            } else if self.pending.is_some() {
                t.tr("Loading…", "正在加载…")
            } else {
                t.setting("agents.add.modelSources.emptyProvidersHint")
            };
            options = options.child(
                hint(t, msg)
                    .px(px(12.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-default"))
                    .when(self.failed, |el| el.text_color(t.c("danger"))),
            );
        }
        for (i, source) in self.sources.iter().enumerate() {
            let id = source.id.clone();
            let route = source
                .routes
                .get(&h.harness_id)
                .copied()
                .unwrap_or(Route::Unavailable);
            let checked = self.selected.contains(&id);
            let disabled = route == Route::Unavailable;
            let desc = if source.models == 0 {
                t.setting("agents.modelProviders.noModelsHint").to_owned()
            } else {
                t.setting(if source.models == 1 {
                    "agents.modelProviders.modelCount_one"
                } else {
                    "agents.modelProviders.modelCount_other"
                })
                .replace("{{count}}", &source.models.to_string())
            };
            options = options.child(
                row()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(t.c("border-default"))
                    .when(disabled, |el| el.opacity(0.55))
                    .child(provider_mark(
                        t,
                        source.icon.as_deref().unwrap_or_default(),
                        source.local,
                        22.,
                    ))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .flex_wrap()
                                    .child(div().truncate().child(source.name.clone()))
                                    .when(route == Route::Convert, |el| {
                                        el.child(status_pill(
                                            t,
                                            PillTone::Neutral,
                                            t.setting("agents.modelProviders.convertedBadge"),
                                        ))
                                    }),
                            )
                            .child(hint(t, &desc)),
                    )
                    .when(source.problem, |el| {
                        el.child(div().rounded_full().size(px(6.)).bg(t.c("danger")))
                    })
                    .child(switch_btn(
                        t,
                        ("agent-add-source", i),
                        checked,
                        busy || disabled,
                        cx,
                        move |this, _, cx| {
                            if let Some(form) = &mut this.settings.agent_dialog {
                                let selected = &mut form.setup.selected;
                                if selected.contains(&id) {
                                    selected.retain(|p| p != &id)
                                } else {
                                    selected.push(id.clone())
                                }
                                cx.notify();
                            }
                        },
                    )),
            );
        }
        col()
            .gap(px(8.))
            .child(field(
                t,
                t.setting("agents.add.modelSources.label"),
                effect.as_deref(),
            ))
            .child(options)
    }

    fn site(&self, this: &Workbench, cx: &mut Context<Workbench>) -> Div {
        let t = this.theme;
        let sites = [
            t.setting("agents.codebuddy.site.international"),
            t.setting("agents.codebuddy.site.china"),
        ];
        let selected = usize::from(self.china);
        col()
            .gap(px(6.))
            .child(field(t, t.setting("agents.add.site"), None))
            .child(hint(t, t.setting("agents.add.siteHint")))
            .child(
                select_trigger(
                    t,
                    SITE_MENU,
                    this.settings.open_menu,
                    None,
                    sites[selected],
                    cx,
                )
                .w_full(),
            )
            .when(this.settings.open_menu == Some(SITE_MENU), |el| {
                let items = sites
                    .into_iter()
                    .enumerate()
                    .map(|(idx, label)| {
                        row()
                            .id(("agent-add-site", idx))
                            .role(Role::MenuItem)
                            .aria_label(label)
                            .aria_selected(idx == selected)
                            .min_h(px(32.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .justify_between()
                            .child(label)
                            .when(idx == selected, |el| {
                                el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(form) = &mut this.settings.agent_dialog {
                                    if form.setup.china != (idx == 1) {
                                        form.setup.key.input.update(cx, |state, cx| {
                                            state.set_value("", window, cx)
                                        });
                                    }
                                    form.setup.china = idx == 1;
                                }
                                this.settings.open_menu = None;
                                this.settings.select_anchor.restore_focus(window, cx);
                                cx.notify();
                            }))
                    })
                    .collect();
                el.child(select::menu(
                    t,
                    "agent-add-site-options",
                    items,
                    selected,
                    cx,
                ))
            })
    }

    pub(super) fn render(
        &self,
        this: &Workbench,
        h: &LiveAddableHarness,
        default: bool,
        cx: &mut Context<Workbench>,
    ) -> Option<Div> {
        let t = this.theme;
        let key_only = h.harness_id == "codebuddy" && !default;
        let show = self.show_login(h, default);
        if !h.providers && !show {
            return None;
        }
        let mut content = col().gap(px(16.));
        if h.providers {
            content = content.child(self.sources(this, h, cx))
        }
        if key_only {
            content = content.child(self.site(this, cx))
        }
        if show {
            let use_key = self.key_active(h, default);
            let mut login = col()
                .gap(px(8.))
                .child(field(t, t.setting("agents.add.login"), None));
            for key in [false, true] {
                if key_only && !key {
                    continue;
                }
                let title = t.setting(if key {
                    "agents.add.loginKey"
                } else {
                    "agents.add.loginTerminal"
                });
                let note = t
                    .setting(if !key {
                        "agents.add.loginTerminalHint"
                    } else {
                        match h.harness_id.as_str() {
                            "codebuddy" => "agents.add.loginKeyHintCodebuddy",
                            "deepseek" => "agents.add.loginKeyHintDeepSeek",
                            "glm" => "agents.add.loginKeyHintGlm",
                            _ => "agents.add.loginKeyHintOpenAi",
                        }
                    })
                    .replace("{{name}}", &h.harness_name);
                login = login.child(
                    row()
                        .id(("agent-add-login", usize::from(key)))
                        .gap(px(8.))
                        .role(Role::Button)
                        .aria_selected(key == use_key)
                        .items_start()
                        .cursor_pointer()
                        .child(radio(t, key == use_key))
                        .child(col().min_w_0().flex_1().child(title).child(hint(t, &note)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(form) = &mut this.settings.agent_dialog {
                                form.setup.with_key = key;
                                let input = &form.setup.key.input;
                                if key {
                                    input.update(cx, |s, cx| s.focus(window, cx));
                                } else {
                                    input.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                                cx.notify()
                            }
                        })),
                );
            }
            if use_key {
                login = login.child(self.key.render(
                    t,
                    &h.harness_id,
                    h.command.as_deref(),
                    this.live_settings.agents_action_token.is_some(),
                ));
            }
            content = content.child(login);
        }
        Some(content)
    }
}

impl Workbench {
    pub(crate) fn receive_add_sources(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = &mut self.settings.agent_dialog else {
            return false;
        };
        if form.setup.pending != Some(token) {
            return false;
        }
        form.setup.pending = None;
        if let Some(sources) = result
            .as_ref()
            .ok()
            .and_then(|data| serde_json::from_value::<Vec<Source>>(data.clone()).ok())
        {
            form.setup.sources = sources;
        } else {
            form.setup.failed = true;
        }
        cx.notify();
        true
    }
}
