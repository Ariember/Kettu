use super::*;
use wire::OptionRow;

pub(super) fn description(t: Theme, label: &str, details: &str) -> Div {
    col()
        .min_w(px(156.))
        .flex_1()
        .gap(px(3.))
        .child(heading(t, label.to_owned()).text_size(px(t.ui)))
        .when(!details.is_empty(), |el| {
            el.child(note(t, details.to_owned()))
        })
}

pub(super) fn line(t: Theme, divider: bool) -> Div {
    row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_between()
        .gap(px(12.))
        .px(px(14.))
        .py(px(12.))
        .when(divider, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
}

fn select_part(
    t: Theme,
    state: &NativeThemes,
    part: &'static str,
    current: &str,
    divider: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut choices = vec![
        ("theme", t.setting("marketplace:themes.mix.followTheme")),
        ("builtin", "Kettu"),
    ];
    for entry in &state.active.manifest.installed {
        if entry.id != "kettu" && entry.parts.iter().any(|key| key == part) {
            choices.push((&entry.id, &entry.name));
        }
    }
    if !choices.iter().any(|(id, _)| *id == current) {
        let name = state
            .active
            .manifest
            .installed
            .iter()
            .find(|e| e.id == current)
            .map_or(current, |e| e.name.as_str());
        choices.push((current, name));
    }
    let current_label = choices
        .iter()
        .find_map(|(id, label)| (*id == current).then_some(*label))
        .unwrap_or(current);
    let mark = match part {
        "backgrounds" => "Image01Icon",
        "fileIcons" => "Folder01Icon",
        "sounds" => "VolumeHighIcon",
        "code" => "CodeIcon",
        _ => unreachable!("unsupported theme mix part"),
    };
    let key = format!("part:{part}");
    let opened = state.manager.menu.as_deref() == Some(key.as_str());
    let button = secondary(
        t,
        action(
            t,
            part,
            &format!("{current_label}  ▾"),
            state.locked(),
            cx,
            move |this, cx| this.set_theme_menu(Some(key.clone()), cx),
        ),
    )
    .min_w(px(126.))
    .max_w(px(224.))
    .truncate();
    let mut out = col().child(
        line(t, divider)
            .child(
                row()
                    .size(px(32.))
                    .rounded(px(8.))
                    .justify_center()
                    .bg(t.c("bg-subtle"))
                    .child(icon(mark, 16., t.c("shell-muted"))),
            )
            .child(description(
                t,
                t.setting(&format!("marketplace:themes.mix.parts.{part}.title")),
                t.setting(&format!("marketplace:themes.mix.parts.{part}.description")),
            ))
            .child(button),
    );
    if opened {
        let mut items = col()
            .mx(px(12.))
            .mb(px(8.))
            .p(px(4.))
            .bg(t.c("bg-subtle"))
            .rounded(px(8.));
        for (i, (choice, label)) in choices.into_iter().enumerate() {
            let value = json!({"action":"themeMix","part":part,"choice":choice});
            items = items.child(
                action(
                    t,
                    ("theme-part", i),
                    label,
                    state.locked(),
                    cx,
                    move |this, cx| {
                        this.set_theme_menu(None, cx);
                        this.send_theme_action(value.clone(), cx)
                    },
                )
                .justify_start()
                .when(current == choice, |el| {
                    el.bg(t.c("control-on-tint"))
                        .child(icon("Tick02Icon", 14., t.c("shell-muted")))
                }),
            );
        }
        out = out.child(items)
    }
    out
}

pub(super) fn mix(t: Theme, state: &NativeThemes, cx: &mut Context<Workbench>) -> Div {
    let mix = &state.active.manifest.mix;
    let slots = [
        ("backgrounds", &mix.backgrounds),
        ("fileIcons", &mix.file_icons),
        ("sounds", &mix.sounds),
        ("code", &mix.code),
    ]
    .into_iter()
    .filter(|(part, current)| {
        *current != "theme"
            || state
                .active
                .manifest
                .installed
                .iter()
                .any(|item| item.id != "kettu" && item.parts.iter().any(|p| p == part))
    })
    .collect::<Vec<_>>();
    if slots.is_empty() {
        return div().hidden();
    }
    let mut card = panel(t);
    for (i, (key, choice)) in slots.into_iter().enumerate() {
        card = card.child(select_part(t, state, key, choice, i > 0, cx));
    }
    col()
        .mt(px(10.))
        .gap(px(8.))
        .child(heading(t, t.setting("marketplace:themes.mix.title")))
        .child(note(t, t.setting("marketplace:themes.mix.description")))
        .child(card)
}

fn request(entry: &Entry, option: &OptionRow, value: Value) -> Value {
    json!({"action":"themeOptions","id":entry.id,"option":option.id,"value":value})
}

fn option_control(
    t: Theme,
    state: &NativeThemes,
    entry: &Entry,
    option: &OptionRow,
    i: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let locked = state.locked();
    let mut controls = row().flex_wrap().gap(px(5.));
    match option.kind.as_str() {
        "toggle" => {
            let on = option.value.as_bool().unwrap_or_default();
            let change = request(entry, option, json!(!on));
            controls = controls.child(
                switch_btn(
                    t,
                    ("theme-toggle", i),
                    on,
                    locked,
                    cx,
                    move |this, _, cx| this.send_theme_action(change.clone(), cx),
                )
                .aria_label(option.label.clone()),
            )
        }
        "choice" => {
            for (j, choice) in option.choices.iter().enumerate() {
                let change = request(entry, option, json!(choice.value));
                controls = controls.child(
                    action(
                        t,
                        SharedString::from(format!("theme-option-{i}-{j}")),
                        &choice.label,
                        locked,
                        cx,
                        move |this, cx| this.send_theme_action(change.clone(), cx),
                    )
                    .when(option.value == choice.value, |el| {
                        el.bg(t.c("control-on-tint")).text_color(t.c("control-on"))
                    }),
                )
            }
        }
        "range" if option.max > option.min && option.step > 0. => {
            controls = controls.child(editor::range(
                state,
                &format!("option-{i}"),
                &option.label,
                (option.min, option.max, option.step),
                option.value.as_f64().unwrap_or(option.min),
                option.unit.as_deref().unwrap_or_default(),
                request(entry, option, Value::Null),
                cx,
            ));
        }
        _ => return controls,
    }
    if option.value != option.default {
        let change = request(entry, option, option.default.clone());
        controls = controls.child(
            action(
                t,
                ("theme-option-reset", i),
                "↺",
                locked,
                cx,
                move |this, cx| this.send_theme_action(change.clone(), cx),
            )
            .aria_label(t.setting("marketplace:themes.tweaks.resetControl")),
        );
    }
    controls
}

pub(super) fn configure(
    t: Theme,
    settings: &Settings,
    entry: &Entry,
    cx: &mut Context<Workbench>,
) -> Div {
    let state = &settings.appearance.themes;
    let locked = state.locked();
    let active = state.active.manifest.chosen == entry.id && !state.active.manifest.fallback;
    let mut body = col().w_full().min_w_0().gap(px(12.)).child(
        row().child(
            action(
                t,
                "themes-back",
                t.setting("marketplace:themes.home.backToThemes"),
                locked,
                cx,
                |this, cx| this.configure_theme(None, cx),
            )
            .flex_row_reverse()
            .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted"))),
        ),
    );
    let id = entry.id.clone();
    let mut top = row()
        .flex_wrap()
        .w_full()
        .justify_between()
        .gap(px(12.))
        .child(
            row()
                .min_w(px(152.))
                .flex_1()
                .gap(px(10.))
                .child(swatch(
                    Theme {
                        dark: stage::edit_dark(t, state, entry),
                        ..t
                    },
                    entry,
                ))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(heading(t, entry.name.clone()).text_size(px(18.)).truncate())
                        .child(metadata(t, entry)),
                ),
        );
    if active {
        top = top.child(note(t, t.setting("marketplace:themes.inUse")))
    } else {
        top = top.child(secondary(
            t,
            action(
                t,
                "themes-use-entry",
                t.setting("marketplace:themes.home.useTheme"),
                locked,
                cx,
                move |this, cx| this.send_theme_action(json!({"action":"themeChoose","id":id}), cx),
            ),
        ));
    }
    let direct = !matches!(entry.source.as_str(), "builtin" | "plugin") && !entry.tweaked;
    let publish = if direct {
        t.setting("marketplace:themes.home.publishToMarket")
    } else {
        t.setting("marketplace:themes.home.exportAndPublish")
    };
    let publish_id = entry.id.clone();
    top = top
        .child(
            crate::settings::controls::secondary_btn(
                t,
                "theme-export-publish",
                publish,
                Some("Upload01Icon"),
                cx,
                move |this, window, cx| this.open_theme_package(&publish_id, true, window, cx),
            )
            .when(locked, |el| el.opacity(0.5).cursor_default()),
        )
        .child(menu::trigger(t, state, entry, 0, cx));
    body = body.child(top);
    if let Some(desc) = entry.description.as_deref().filter(|s| !s.is_empty()) {
        body = body.child(note(t, desc.to_owned()));
    } else if entry.source == "builtin" {
        body = body.child(note(t, t.setting("marketplace:themes.builtInDescription")));
    }
    body = body.child(stage::render(t, settings, entry, cx));
    if !entry.options.is_empty() {
        let mut options = panel(t);
        for (i, option) in entry.options.iter().enumerate() {
            options = options.child(
                line(t, i > 0)
                    .child(description(t, &option.label, &option.description))
                    .child(option_control(t, state, entry, option, i, cx)),
            );
        }
        body = body
            .child(heading(
                t,
                t.setting("marketplace:themes.home.optionsTitle"),
            ))
            .child(options);
    }
    body = body.child(editor::render(t, state, entry, cx));
    if entry.icons {
        let prefs = &state.active.manifest.mix;
        let on = prefs.app_icon || prefs.tray_icon;
        let title = t.setting("marketplace:themes.home.themeIcons.title");
        body = body.child(
            panel(t).child(
                line(t, false)
                    .child(description(
                        t,
                        title,
                        t.setting("marketplace:themes.home.themeIcons.desc"),
                    ))
                    .child(
                        switch_btn(
                            t,
                            "theme-allow-icons",
                            on,
                            locked,
                            cx,
                            move |this, _, cx| {
                                this.send_theme_action(
                                    json!({"action":"themeMix","part":"themeIcons","choice":!on}),
                                    cx,
                                )
                            },
                        )
                        .aria_label(title),
                    ),
            ),
        );
    }
    body = body
        .child(heading(
            t,
            t.setting("marketplace:themes.home.customizeTitle"),
        ))
        .child(customize(t, settings, state, entry, cx));
    if entry.tweaked {
        let confirm = Confirm::Reset(entry.id.clone(), entry.name.clone());
        body = body.child(row().justify_end().child(secondary(
            t,
            action(
                t,
                "theme-reset",
                t.setting("marketplace:themes.home.resetDefaults"),
                locked,
                cx,
                move |this, cx| this.confirm_theme_change(confirm.clone(), cx),
            ),
        )));
    }
    body
}

fn prompt(draft: &str, text: &str) -> String {
    if draft.trim().is_empty() {
        text.to_owned()
    } else {
        format!("{draft}\n\n{text}")
    }
}

fn customize(
    t: Theme,
    settings: &Settings,
    state: &NativeThemes,
    entry: &Entry,
    cx: &mut Context<Workbench>,
) -> Div {
    use crate::settings::controls::{ghost_btn, primary_btn, secondary_btn};

    let locked = state.locked();
    let ask_text = t
        .setting("marketplace:themes.home.agent.prompt")
        .replace("{{id}}", &entry.id)
        .replace("{{name}}", &entry.name);
    let ask = primary_btn(
        t,
        "theme-ask",
        t.setting("marketplace:themes.home.agent.action"),
        Some("SparklesIcon"),
        cx,
        move |this, window, cx| {
            if this.settings.appearance.themes.locked() || this.is_remote_workspace() {
                return;
            }
            if this.composer.is_composing(cx) {
                this.notice(
                    t.tr("Finish composition first.", "请先完成输入法组词。"),
                    cx,
                );
                return;
            }
            // Like askAgent(text, null), open a new draft and preserve any
            // existing text. Only the user can submit the resulting message.
            this.new_session(None, window, cx);
            if this.page != Page::Chat
                || !this.sessions[this.active].is_draft()
                || !this.sessions[this.active].project.is_empty()
            {
                return;
            }
            let draft = prompt(&this.composer.value(cx), &ask_text);
            this.composer.set_value(draft, window, cx);
            this.flush_live_draft(this.active, cx);
            this.composer.focus(window, cx);
            cx.notify();
        },
    )
    .when(locked, |el| el.opacity(0.5).cursor_default());
    let mut buttons = row().flex_wrap().gap(px(6.));
    if !matches!(entry.source.as_str(), "builtin" | "plugin") {
        let id = entry.id.clone();
        buttons = buttons.child(
            ghost_btn(
                t,
                "theme-package-reveal",
                &menu::reveal_label(t),
                cx,
                move |this, _, cx| {
                    if !this.settings.appearance.themes.locked() {
                        this.send_theme_action(
                            json!({"action":"themeReveal","id":id,"confirmed":true}),
                            cx,
                        );
                    }
                },
            )
            .when(locked, |el| el.opacity(0.5).cursor_default()),
        );
    }
    let save_id = entry.id.clone();
    buttons = buttons.child(
        crate::ui::test_target(row(), "theme-package-save").child(
            secondary_btn(
                t,
                "theme-package-save",
                t.setting("marketplace:themes.home.export.savePackage"),
                Some("FileExportIcon"),
                cx,
                move |this, window, cx| this.open_theme_package(&save_id, false, window, cx),
            )
            .when(locked, |el| el.opacity(0.5).cursor_default()),
        ),
    );
    panel(t)
        .child(
            line(t, false)
                .child(description(
                    t,
                    t.setting("marketplace:themes.home.agent.title"),
                    t.setting("marketplace:themes.home.agent.desc"),
                ))
                .child(ask),
        )
        .child(
            line(t, true)
                .child(description(
                    t,
                    t.setting("marketplace:themes.home.export.title"),
                    t.setting("marketplace:themes.home.export.desc"),
                ))
                .child(buttons),
        )
        .child(css::render(t, settings, entry, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn customize_prompt_appends_without_replacing_unsent_text() {
        assert_eq!(prompt("  ", "customize"), "customize");
        assert_eq!(
            prompt("first\nsecond", "customize"),
            "first\nsecond\n\ncustomize"
        );
    }
}
