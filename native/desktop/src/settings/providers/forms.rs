//! Inline add/edit/key/model form cards for Live Settings > Model providers.
//! Keeps masked API key entry strictly one-way (no plaintext persistence in UI state).
use gpui::{
    BoxShadow, Context, Div, Entity, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::{
    super::controls::{
        PillTone, card, ghost_btn, inline_select_menu, primary_btn, segmented, select_trigger,
        status_pill, switch_btn,
    },
    ViewCtx,
};
use crate::{
    Workbench,
    providers_live::{
        AuthKind, DraftError, EndpointKeyPolicy, Protocol, ProtocolFlags, ProviderEditor,
        ProviderItem, Snapshot,
    },
    ui::{Theme, col, icon, row},
};

#[derive(Clone)]
pub(super) struct FormInputs {
    pub(super) name: Option<Entity<InputState>>,
    preset: Option<crate::providers_live::catalog::SelectedPreset>,
    menu: Option<&'static str>,
    preview: bool,
    pub(super) url_anthropic: Option<Entity<InputState>>,
    pub(super) url_chat: Option<Entity<InputState>>,
    pub(super) url_responses: Option<Entity<InputState>>,
    pub(super) url_gemini: Option<Entity<InputState>>,
    pub(super) initial_models: Option<Entity<InputState>>,
    pub(super) secret_key: Option<Entity<InputState>>,
    pub(super) model_id: Option<Entity<InputState>>,
    pub(super) model_name: Option<Entity<InputState>>,
    pub(super) model_context: Option<Entity<InputState>>,
}

impl FormInputs {
    pub(super) fn from_workbench(wb: &Workbench) -> Self {
        let inp = &wb.live_providers.inputs;
        Self {
            name: inp.name.clone(),
            preset: wb.live_providers.preset.clone(),
            menu: wb.settings.open_menu,
            preview: wb.live.is_none(),
            url_anthropic: inp.url_anthropic.clone(),
            url_chat: inp.url_chat.clone(),
            url_responses: inp.url_responses.clone(),
            url_gemini: inp.url_gemini.clone(),
            initial_models: inp.initial_models.clone(),
            secret_key: inp.secret_key.clone(),
            model_id: inp.model_id.clone(),
            model_name: inp.model_name.clone(),
            model_context: inp.model_context.clone(),
        }
    }

    fn url_for(&self, proto: Protocol) -> Option<&Entity<InputState>> {
        match proto {
            Protocol::Anthropic => self.url_anthropic.as_ref(),
            Protocol::Chat => self.url_chat.as_ref(),
            Protocol::Responses => self.url_responses.as_ref(),
            Protocol::Gemini => self.url_gemini.as_ref(),
        }
    }
}

fn styled_input(t: Theme, state: &Entity<InputState>, mono: bool, invalid: bool) -> Div {
    row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .when(mono, |el| el.font_family("JetBrains Mono"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

fn field_block(t: Theme, label: &str, hint: Option<&str>, control: impl IntoElement) -> Div {
    col()
        .gap(px(5.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(control)
        .when_some(hint, |el, msg| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(msg.to_owned())),
            )
        })
}

fn render_validation_error(t: Theme, err: DraftError) -> Div {
    row()
        .gap(px(6.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(t.c("settings-warn-bg"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(icon("AlertCircleIcon", 14., t.c("settings-warn-ink")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("settings-warn-ink"))
                .child(SharedString::from(err.message(t.zh))),
        )
}

fn protocol_toggle_chip(
    t: Theme,
    id: (&'static str, usize),
    protocol: Protocol,
    active: bool,
    disabled: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut chip = row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_selected(active)
        .h(px(28.))
        .px(px(10.))
        .gap(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(if active {
            t.c("control-on")
        } else {
            t.c("border-default")
        })
        .bg(if active {
            t.c("shell-accent-soft")
        } else {
            t.c("bg-surface")
        })
        .text_size(px(t.ui - 1.))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            t.c("control-on")
        } else {
            t.c("shell-muted")
        });

    if !disabled {
        chip = chip
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                        .spread_radius(px(1.5))
                        .inset(),
                ])
            })
            .cursor_pointer()
            .hover(|s| s.border_color(t.c("border-strong")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_provider_editor_protocol(protocol, cx);
            }));
    }

    if active {
        chip = chip.child(icon("Tick02Icon", 12., t.c("control-on")));
    }
    div().child(chip.child(SharedString::from(protocol.label())))
}

fn render_endpoints_editor(
    t: Theme,
    busy: bool,
    flags: ProtocolFlags,
    inputs: &FormInputs,
    validation_error: Option<DraftError>,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut chips = row().gap(px(6.)).flex_wrap();
    for (idx, proto) in Protocol::ALL.into_iter().enumerate() {
        chips = chips.child(protocol_toggle_chip(
            t,
            ("live-provider-proto-chip", idx),
            proto,
            flags.get(proto),
            busy,
            cx,
        ));
    }

    let mut urls = col().gap(px(8.));
    for proto in Protocol::ALL {
        if !flags.get(proto) {
            continue;
        }
        let invalid = matches!(
            validation_error,
            Some(
                DraftError::EndpointInvalid(p)
                    | DraftError::EndpointCredentialsForbidden(p)
                    | DraftError::EndpointQueryOrHashForbidden(p)
            ) if p == proto
        );
        if let Some(ent) = inputs.url_for(proto) {
            urls = urls.child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(format!(
                                "{} {}",
                                proto.label(),
                                t.tr("base URL", "接口地址")
                            ))),
                    )
                    .child(styled_input(t, ent, true, invalid)),
            );
        }
    }

    field_block(
        t,
        t.tr("Protocols & endpoint URLs", "协议与接口地址"),
        Some(t.tr(
            "Enter http:// or https:// base URLs without query parameters (?), fragments (#), or embedded user:pass credentials.",
            "请输入不含查询参数（?）、片段（#）及内嵌账密的 http:// 或 https:// 基础地址。",
        )),
        col().gap(px(8.)).child(chips).child(urls),
    )
}

fn render_auth_picker(t: Theme, auth_kind: AuthKind, cx: &mut Context<Workbench>) -> Div {
    field_block(
        t,
        t.setting("providers.add.authModeLabel"),
        Some(t.tr(
            "Gemini endpoints always use x-goog-api-key. Local gateways without auth can use No auth.",
            "Gemini 端点固定使用 x-goog-api-key；无需密钥的本地反代可选无鉴权。",
        )),
        segmented(
            t,
            "live-provider-auth-seg",
            auth_kind,
            &[
                (AuthKind::Bearer, "Bearer"),
                (AuthKind::XApiKey, "x-api-key"),
                (AuthKind::None, t.tr("No auth", "无鉴权")),
            ],
            cx,
            |this, next, _, cx| this.set_provider_editor_auth(next, cx),
        ),
    )
}

fn render_masked_key_field(
    t: Theme,
    label: &str,
    hint: &str,
    inputs: &FormInputs,
    invalid: bool,
) -> Div {
    let control = match inputs.secret_key.as_ref() {
        Some(ent) => styled_input(t, ent, true, invalid),
        None => div(),
    };
    field_block(t, label, Some(hint), control)
}

struct EditorShellMeta<'a> {
    title: String,
    subtitle: String,
    submit_id: &'static str,
    submit_label: &'a str,
}

fn render_editor_shell(
    view: ViewCtx,
    meta: EditorShellMeta<'_>,
    body: Div,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let narrow = view.narrow;
    let busy = view.busy;
    let header_actions = (!busy).then(|| {
        ghost_btn(
            t,
            "live-provider-editor-close",
            t.tr("Cancel", "取消"),
            cx,
            |this, window, cx| this.close_provider_editor(window, cx),
        )
    });

    let header = row()
        .justify_between()
        .gap(px(10.))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui + 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(meta.title)),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(meta.subtitle)),
                ),
        )
        .when_some(header_actions, |el, btn| el.child(btn));

    let footer = if busy {
        row().justify_end().child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Working…", "执行中…"),
        ))
    } else {
        let actions = row()
            .gap(px(8.))
            .flex_wrap()
            .child(ghost_btn(
                t,
                "live-provider-editor-cancel",
                t.tr("Cancel", "取消"),
                cx,
                |this, window, cx| this.close_provider_editor(window, cx),
            ))
            .child(primary_btn(
                t,
                meta.submit_id,
                meta.submit_label,
                Some("CheckmarkCircle02Icon"),
                cx,
                |this, window, cx| this.stage_active_provider_editor(window, cx),
            ));
        if narrow {
            col().gap(px(8.)).child(actions)
        } else {
            row().justify_end().child(actions)
        }
    };

    card(t, false).child(
        col()
            .p(px(16.))
            .gap(px(12.))
            .child(header)
            .child(body)
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(footer),
            ),
    )
}

fn current_endpoints_summary(t: Theme, provider: &ProviderItem) -> Div {
    let mut list = row().gap(px(6.)).flex_wrap();
    for proto in &provider.protocols {
        let host = provider
            .protocol_hosts
            .get(proto)
            .map(String::as_str)
            .or(provider.host_label.as_deref())
            .unwrap_or_else(|| t.tr("configured", "已配置"));
        list = list.child(status_pill(
            t,
            PillTone::Neutral,
            &format!("{}: {host}", proto.short_label()),
        ));
    }
    col()
        .gap(px(4.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Current host endpoints (paths stay on the local host):",
                    "当前主机端点（完整路径仅保留在本机宿主）：",
                )),
        )
        .child(list)
}

pub(super) fn render_editor_card(
    view: ViewCtx,
    snapshot: &Snapshot,
    editor: &ProviderEditor,
    inputs: &FormInputs,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = view.t;
    let busy = view.busy;
    match editor {
        ProviderEditor::Create {
            auth_kind,
            protocols,
            validation_error,
        } => {
            let mut body = col().gap(px(12.));
            if let Some(err) = *validation_error {
                body = body.child(render_validation_error(t, err));
            }
            if let Some(name_ent) = inputs.name.as_ref() {
                let invalid = matches!(
                    validation_error,
                    Some(
                        DraftError::NameRequired
                            | DraftError::NameTooLong
                            | DraftError::NameInvalid
                    )
                );
                body = body.child(field_block(
                    t,
                    t.setting("providers.add.nameLabel"),
                    None,
                    styled_input(t, name_ent, false, invalid),
                ));
            }
            let mut local = false;
            if let Some(selection) = &inputs.preset {
                local = selection.target().1;
                let options = selection
                    .preset
                    .routes
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let label = if t.zh {
                            r.zh_name.as_deref().unwrap_or(&r.name)
                        } else {
                            &r.name
                        };
                        (i, label, None)
                    })
                    .collect::<Vec<_>>();
                if let Some((_, current, _)) = options.get(selection.route) {
                    let menu = "provider-preset-route";
                    let control = col()
                        .child(select_trigger(t, menu, inputs.menu, None, current, cx).w_full())
                        .when(inputs.menu == Some(menu), |d| {
                            d.child(inline_select_menu(
                                t,
                                menu,
                                selection.route,
                                &options,
                                cx,
                                |this, route, window, cx| {
                                    if let Some(preset) = this.live_providers.preset.as_mut() {
                                        preset.route = route;
                                    }
                                    this.cancel_provider_mutation(window, cx);
                                },
                            ))
                        });
                    body = body.child(field_block(
                        t,
                        t.setting("providers.add.routeLabel"),
                        None,
                        control,
                    ));
                }
                let protocols = selection.target().0.iter().map(|(p, host)| {
                    status_pill(
                        t,
                        PillTone::Neutral,
                        &format!("{} · {host}", p.short_label()),
                    )
                });
                body = body.child(field_block(
                    t,
                    t.setting("providers.add.addressLabel"),
                    None,
                    row().gap(px(6.)).flex_wrap().children(protocols),
                ));
            } else {
                body = body
                    .child(render_endpoints_editor(
                        t,
                        busy,
                        *protocols,
                        inputs,
                        *validation_error,
                        cx,
                    ))
                    .child(render_auth_picker(t, *auth_kind, cx));
            }
            if !inputs.preview && *auth_kind != AuthKind::None {
                body = body.child(render_masked_key_field(
                    t,
                    t.setting("providers.add.apiKeyLabel"),
                    if local {
                        t.setting("providers.add.localKeyOptionalHint")
                    } else {
                        t.setting("providers.add.keychainNote")
                    },
                    inputs,
                    matches!(
                        validation_error,
                        Some(
                            DraftError::ApiKeyRequired
                                | DraftError::ApiKeyTooLarge
                                | DraftError::ApiKeyInvalid
                        )
                    ),
                ));
            }
            if let Some(models_ent) = inputs.initial_models.as_ref() {
                let invalid = matches!(
                    validation_error,
                    Some(DraftError::ModelIdInvalid | DraftError::ModelDuplicate)
                );
                body = body.child(field_block(
                    t,
                    t.tr("Initial models (optional)", "初始模型（可选）"),
                    Some(t.tr(
                        "You can also add or sync models after creating the provider.",
                        "也可以在创建服务商后继续手动添加或同步上游模型列表。",
                    )),
                    styled_input(t, models_ent, true, invalid),
                ));
            }
            Some(render_editor_shell(
                view,
                EditorShellMeta {
                    title: inputs.preset.as_ref().map_or_else(
                        || t.setting("providers.add.customStepTitle").to_owned(),
                        |selection| {
                            t.setting("providers.add.presetTitle")
                                .replace("{{name}}", selection.preset.title(t))
                        },
                    ),
                    subtitle: t.setting("providers.add.nextFromSettings").to_owned(),
                    submit_id: "live-provider-create-stage",
                    submit_label: t.tr("Review & add", "核对并添加"),
                },
                body,
                cx,
            ))
        }

        ProviderEditor::Edit {
            provider_id,
            auth_kind,
            edit_endpoints,
            protocols,
            key_policy,
            validation_error,
        } => {
            let provider = snapshot
                .providers
                .iter()
                .find(|p| p.id == *provider_id && !p.is_read_only())?;
            let mut body = col().gap(px(12.));
            if let Some(err) = *validation_error {
                body = body.child(render_validation_error(t, err));
            }
            if let Some(name_ent) = inputs.name.as_ref() {
                let invalid = matches!(
                    validation_error,
                    Some(
                        DraftError::NameRequired
                            | DraftError::NameTooLong
                            | DraftError::NameInvalid
                    )
                );
                body = body.child(field_block(
                    t,
                    t.setting("providers.add.nameLabel"),
                    None,
                    styled_input(t, name_ent, false, invalid),
                ));
            }
            body = body.child(render_auth_picker(t, *auth_kind, cx));
            body = body.child(current_endpoints_summary(t, provider));

            body = body.child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Change protocol / endpoint URLs", "修改协议与接口地址")),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Leave off to update only name or auth mode while keeping existing endpoints and credentials untouched.",
                                        "保持关闭则仅更新名称或鉴权方式，保留现有地址与凭据不动。",
                                    )),
                            ),
                    )
                    .child(switch_btn(
                        t,
                        "live-provider-edit-endpoints-toggle",
                        *edit_endpoints,
                        busy,
                        cx,
                        |this, window, cx| this.toggle_edit_provider_endpoints(window, cx),
                    )),
            );

            if *edit_endpoints {
                body = body.child(render_endpoints_editor(
                    t,
                    busy,
                    *protocols,
                    inputs,
                    *validation_error,
                    cx,
                ));

                if provider.has_custom_headers || provider.has_balance_spec {
                    body = body.child(
                        row()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("settings-warn-bg"))
                            .child(icon("Shield01Icon", 14., t.c("settings-warn-ink")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(t.ui - 1.))
                                    .line_height(px(17.))
                                    .text_color(t.c("settings-warn-ink"))
                                    .child(t.tr(
                                        "This provider has custom headers and/or balance endpoint config on the host. Changing addresses clears them automatically so old tokens or endpoints are never reused across addresses.",
                                        "该服务商在本机宿主中存在自定义请求头或余额接口配置。修改地址时会自动将其清除，防止旧令牌或配置跨地址复用。",
                                    )),
                            ),
                    );
                }

                if provider.key_configured {
                    body = body.child(
                        col()
                            .gap(px(8.))
                            .p(px(12.))
                            .rounded(px(9.))
                            .bg(t.c("settings-warn-bg"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("Shield01Icon", 14., t.c("settings-warn-ink")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(t.ui - 0.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(t.tr(
                                                "Credential protection on address change",
                                                "地址变更凭据保护",
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .line_height(px(17.))
                                    .text_color(t.c("settings-warn-ink"))
                                    .child(t.tr(
                                        "To prevent sending the previous API key to a new address, choose whether to clear the stored key or replace it with a new key.",
                                        "为杜绝将旧凭据静默发往新地址，请选择先清除旧密钥，或输入新地址对应的新密钥进行替换。",
                                    )),
                            )
                            .child(segmented(
                                t,
                                "live-provider-edit-key-policy",
                                *key_policy,
                                &[
                                    (
                                        EndpointKeyPolicy::Clear,
                                        t.tr("Clear old key (safe)", "清除旧密钥（安全默认）"),
                                    ),
                                    (
                                        EndpointKeyPolicy::Replace,
                                        t.tr("Replace with new key", "替换为新密钥"),
                                    ),
                                ],
                                cx,
                                |this, next, window, cx| {
                                    this.set_edit_provider_key_policy(next, window, cx)
                                },
                            )),
                    );

                    if *key_policy == EndpointKeyPolicy::Replace {
                        let key_invalid = matches!(
                            validation_error,
                            Some(
                                DraftError::ApiKeyRequired
                                    | DraftError::ApiKeyTooLarge
                                    | DraftError::ApiKeyInvalid
                            )
                        );
                        body = body.child(render_masked_key_field(
                            t,
                            t.tr("New API key (one-way masked)", "新 API 密钥（单向掩码）"),
                            t.tr(
                                "If the address changed, the old key is cleared before writing the new address and storing this new key.",
                                "若地址发生变更，宿主会先清除旧密钥、再写入新地址并保存此新密钥。",
                            ),
                            inputs,
                            key_invalid,
                        ));
                    }
                } else {
                    let key_invalid = matches!(
                        validation_error,
                        Some(
                            DraftError::ApiKeyRequired
                                | DraftError::ApiKeyTooLarge
                                | DraftError::ApiKeyInvalid
                        )
                    );
                    body = body.child(render_masked_key_field(
                        t,
                        t.tr(
                            "API key (optional, one-way masked)",
                            "API 密钥（可选，单向掩码）",
                        ),
                        t.tr(
                            "Leave blank if this endpoint does not require an API key.",
                            "如果该接口无需密钥，可留空。",
                        ),
                        inputs,
                        key_invalid,
                    ));
                }
            }

            let title = if t.zh {
                format!("编辑「{}」", provider.name)
            } else {
                format!("Edit \"{}\"", provider.name)
            };
            Some(render_editor_shell(
                view,
                EditorShellMeta {
                    title,
                    subtitle: t
                        .tr(
                            "Update display name, auth mode, or protocol endpoints. Every change requires confirmation.",
                            "更新显示名称、鉴权方式或协议接口地址。保存前需明确确认。",
                        )
                        .to_owned(),
                    submit_id: "live-provider-edit-stage",
                    submit_label: t.tr("Review & save", "核对并保存"),
                },
                body,
                cx,
            ))
        }

        ProviderEditor::UpdateKey {
            provider_id,
            validation_error,
        } => {
            let provider = snapshot
                .providers
                .iter()
                .find(|p| p.id == *provider_id && !p.is_read_only())?;
            let mut body = col().gap(px(12.));
            if let Some(err) = *validation_error {
                body = body.child(render_validation_error(t, err));
            }
            let key_invalid = matches!(
                validation_error,
                Some(
                    DraftError::ApiKeyRequired
                        | DraftError::ApiKeyTooLarge
                        | DraftError::ApiKeyInvalid
                )
            );
            let host = provider
                .host_label
                .as_deref()
                .unwrap_or_else(|| t.tr("configured endpoint", "已配置接口"));
            let hint = if t.zh {
                format!(
                    "将作为单向掩码凭据写入本机宿主以用于主机 {host}。纯替换密钥不会先清空旧密钥；确认后输入框会立即清空。"
                )
            } else {
                format!(
                    "Submitted one-way to the local host for {host}. In-place key replacement never wipes the working key beforehand, and the input clears immediately on confirmation."
                )
            };
            body = body.child(render_masked_key_field(
                t,
                if provider.key_configured {
                    t.tr("Replacement API key", "替换为新的 API 密钥")
                } else {
                    t.tr("API key", "API 密钥")
                },
                &hint,
                inputs,
                key_invalid,
            ));

            let title = if provider.key_configured {
                if t.zh {
                    format!("更新「{}」的 API 密钥", provider.name)
                } else {
                    format!("Replace API key for \"{}\"", provider.name)
                }
            } else if t.zh {
                format!("为「{}」设置 API 密钥", provider.name)
            } else {
                format!("Set API key for \"{}\"", provider.name)
            };

            Some(render_editor_shell(
                view,
                EditorShellMeta {
                    title,
                    subtitle: t
                        .tr(
                            "Stored keys never return to the UI. Only masked status is displayed.",
                            "已保存的密钥永远不会回传到界面，仅展示是否已配置状态。",
                        )
                        .to_owned(),
                    submit_id: "live-provider-key-stage",
                    submit_label: t.tr("Review & save key", "核对并保存密钥"),
                },
                body,
                cx,
            ))
        }

        ProviderEditor::Model {
            provider_id,
            editing_model_id,
            reasoning,
            enabled,
            protocols,
            validation_error,
        } => {
            let provider = snapshot
                .providers
                .iter()
                .find(|p| p.id == *provider_id && !p.is_read_only())?;
            let mut body = col().gap(px(12.));
            if let Some(err) = *validation_error {
                body = body.child(render_validation_error(t, err));
            }
            if let Some(mid) = editing_model_id {
                body = body.child(field_block(
                    t,
                    t.tr("Model ID", "模型 ID"),
                    None,
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .font_family("JetBrains Mono")
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(mid.clone())),
                ));
            } else if let Some(id_ent) = inputs.model_id.as_ref() {
                let invalid = matches!(
                    validation_error,
                    Some(DraftError::ModelIdRequired | DraftError::ModelIdInvalid)
                );
                body = body.child(field_block(
                    t,
                    t.tr("Model ID", "模型 ID"),
                    Some(t.tr(
                        "Exact upstream model ID without spaces.",
                        "上游接口使用的准确模型 ID（不含空白字符）。",
                    )),
                    styled_input(t, id_ent, true, invalid),
                ));
            }

            if let Some(name_ent) = inputs.model_name.as_ref() {
                let invalid = matches!(validation_error, Some(DraftError::ModelNameTooLong));
                body = body.child(field_block(
                    t,
                    t.tr("Display name (optional)", "显示名称（可选）"),
                    None,
                    styled_input(t, name_ent, false, invalid),
                ));
            }

            if let Some(ctx_ent) = inputs.model_context.as_ref() {
                let invalid = matches!(validation_error, Some(DraftError::ModelContextInvalid));
                body = body.child(field_block(
                    t,
                    t.tr("Context window (tokens, optional)", "上下文窗口（tokens，可选）"),
                    Some(t.tr(
                        "Leave blank if unknown, or enter a positive integer such as 128000 or 200000.",
                        "未知可留空，或填写正整数（如 128000、200000）。",
                    )),
                    styled_input(t, ctx_ent, true, invalid),
                ));
            }

            let protected_disable = editing_model_id
                .as_deref()
                .is_some_and(|mid| !snapshot.model_protected_by(&provider.id, mid).is_empty());

            body = body.child(
                row()
                    .gap(px(16.))
                    .flex_wrap()
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Reasoning model", "支持推理")),
                            )
                            .child(switch_btn(
                                t,
                                "live-provider-model-reasoning",
                                *reasoning,
                                busy,
                                cx,
                                |this, _, cx| this.toggle_model_editor_reasoning(cx),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Enabled in menu", "在菜单中启用")),
                            )
                            .child(switch_btn(
                                t,
                                "live-provider-model-enabled",
                                *enabled,
                                busy || (protected_disable && *enabled),
                                cx,
                                |this, _, cx| this.toggle_model_editor_enabled(cx),
                            )),
                    ),
            );

            if provider.protocols.len() > 1 {
                let mut proto_chips = row().gap(px(6.)).flex_wrap();
                for (idx, &proto) in provider.protocols.iter().enumerate() {
                    proto_chips = proto_chips.child(protocol_toggle_chip(
                        t,
                        ("live-provider-model-proto", idx),
                        proto,
                        protocols.get(proto),
                        busy,
                        cx,
                    ));
                }
                body = body.child(field_block(
                    t,
                    t.tr("Supported protocols (optional)", "适用协议（可选）"),
                    Some(t.tr(
                        "Leave all unchecked to inherit all protocols configured on this provider.",
                        "全部不选则默认继承该服务商配置的所有协议。",
                    )),
                    proto_chips,
                ));
            }

            let title = if let Some(mid) = editing_model_id {
                if t.zh {
                    format!("编辑模型「{mid}」")
                } else {
                    format!("Edit model \"{mid}\"")
                }
            } else if t.zh {
                format!("为「{}」添加自定义模型", provider.name)
            } else {
                format!("Add custom model to \"{}\"", provider.name)
            };

            Some(render_editor_shell(
                view,
                EditorShellMeta {
                    title,
                    subtitle: t
                        .tr(
                            "Model changes apply to this provider on the local host after confirmation.",
                            "确认后将把模型配置写入本机宿主中的该服务商。",
                        )
                        .to_owned(),
                    submit_id: "live-provider-model-stage",
                    submit_label: if editing_model_id.is_some() {
                        t.tr("Review & save model", "核对并保存模型")
                    } else {
                        t.tr("Review & add model", "核对并添加模型")
                    },
                },
                body,
                cx,
            ))
        }
    }
}
