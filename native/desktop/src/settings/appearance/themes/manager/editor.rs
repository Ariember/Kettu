//! Per-theme overrides. The user can edit an inactive theme or the other
//! appearance mode without switching the workbench's own color mode.
mod inline;
mod widgets;
use super::*;
use options::{description, line};
use widgets::{Binding, Selector};
use wire::Choice;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Editor {
    prose: Option<String>,
    faces: Vec<String>,
    light: Variant,
    dark: Variant,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Variant {
    code: Option<String>,
    inline: Inline,
    backgrounds: BTreeMap<String, Background>,
}
#[derive(Default, Deserialize, Clone)]
#[serde(default)]
struct Inline {
    preset: String,
    fg: String,
    bg: String,
    foreground: String,
    background: String,
    ratio: Option<f64>,
    meets: bool,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Background {
    overridden: bool,
    fit: String,
    blur: f64,
    overlay_opacity: f64,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn range(
    state: &NativeThemes,
    name: &str,
    title: &str,
    limits: (f64, f64, f64),
    current: f64,
    unit: &str,
    command: Value,
    cx: &Context<Workbench>,
) -> gpui::AnyElement {
    widgets::Range {
        binding: Binding::new(state, name, title, command, cx),
        limits,
        current,
        unit: unit.into(),
    }
    .into_any_element()
}

fn edit(id: &str, mode: &str, field: &str) -> Value {
    json!({"action":"themeEdit","id":id,"mode":mode,"field":field})
}

fn selected(button: Stateful<Div>, t: Theme, on: bool) -> Stateful<Div> {
    button.aria_toggled(on.into()).when(on, |el| {
        el.bg(t.c("control-on-tint")).text_color(t.c("control-on"))
    })
}

struct Contextual<'a> {
    t: Theme,
    state: &'a NativeThemes,
    entry: &'a Entry,
    mode: &'static str,
    data: &'a Variant,
}

impl Contextual<'_> {
    fn typography(&self, cx: &mut Context<Workbench>) -> Div {
        let Self {
            t,
            state,
            entry,
            mode,
            data,
        } = *self;
        let follow = Choice {
            value: String::new(),
            label: t
                .setting("marketplace:themes.tweaks.type.followTheme")
                .to_owned(),
        };
        let mut fonts = vec![follow.clone()];
        for id in ["system", "inter", "source-serif-4", "jetbrains-mono"] {
            fonts.push(Choice {
                value: id.to_owned(),
                label: t
                    .setting(&format!("marketplace:themes.tweaks.type.fontNames.{id}"))
                    .to_owned(),
            });
        }
        fonts.extend(entry.editor.faces.iter().map(|face| Choice {
            value: face.clone(),
            label: face.clone(),
        }));
        let prose = t.setting("marketplace:themes.home.readingFont.title");
        let code = t.setting("marketplace:themes.home.codeTheme.title");
        let mode_label = t.setting(&format!("appearance.colorMode.{mode}"));
        let mut styles = vec![follow];
        styles.extend(state.active.manifest.code_choices.iter().cloned());
        col()
            .child(
                line(t, true)
                    .child(description(
                        t,
                        prose,
                        t.setting("marketplace:themes.home.readingFont.desc"),
                    ))
                    .child(Selector {
                        binding: Binding::new(
                            state,
                            "prose",
                            prose,
                            json!({"action":"themeEdit","field":"prose","id":entry.id}),
                            cx,
                        ),
                        choices: fonts,
                        current: entry.editor.prose.clone().unwrap_or_default(),
                    }),
            )
            .child(
                line(t, true)
                    .child(description(
                        t,
                        code,
                        &t.setting("marketplace:themes.home.codeTheme.desc")
                            .replace("{{mode}}", mode_label),
                    ))
                    .child(Selector {
                        binding: Binding::new(
                            state,
                            "code",
                            code,
                            edit(&entry.id, mode, "code"),
                            cx,
                        ),
                        choices: styles,
                        current: data.code.clone().unwrap_or_default(),
                    }),
            )
    }

    fn pictures(&self, cx: &mut Context<Workbench>) -> Div {
        let Self {
            t,
            state,
            entry,
            mode,
            data,
        } = *self;
        let manager = &state.manager;
        let region = manager.region.unwrap_or("window");
        let current = data.backgrounds.get(region);
        let has = current.is_some_and(|pic| pic.overridden);
        let locked = state.locked();
        let command = |field: &str| json!({"action":"themeEdit","id":entry.id,"mode":mode,"region":region,"field":field});
        let picture = json!({"action":"themePicture","id":entry.id,"mode":mode,"region":region});
        let label = t.setting(if has {
            "marketplace:themes.home.background.replace"
        } else {
            "marketplace:themes.home.background.choose"
        });
        let mut buttons = row().gap(px(5.)).flex_wrap().child(secondary(
            t,
            action(t, "theme-picture", label, locked, cx, move |this, cx| {
                this.choose_theme_file(false, picture.clone(), cx)
            }),
        ));
        if has {
            let reset = command("resetPicture");
            buttons = buttons.child(action(
                t,
                "theme-clear-picture",
                t.tr("Remove", "移除"),
                locked,
                cx,
                move |this, cx| this.send_theme_action(reset.clone(), cx),
            ));
        }
        let mut out = col().child(
            line(t, false)
                .child(description(
                    t,
                    t.setting("marketplace:themes.home.background.title"),
                    if has {
                        t.setting("marketplace:themes.home.background.activeDesc")
                    } else {
                        t.tr(
                            "Choose an image or animation for this region.",
                            "为此区域选择图片或动图。",
                        )
                    },
                ))
                .child(buttons),
        );
        let mut regions = row().flex_wrap().gap(px(3.));
        for (i, key) in ["window", "sidebar", "thread", "composer"]
            .into_iter()
            .enumerate()
        {
            let title = t.setting(&format!(
                "marketplace:themes.tweaks.background.regions.{key}"
            ));
            regions = regions.child(selected(
                action(
                    t,
                    ("theme-region", i),
                    title,
                    locked,
                    cx,
                    move |this, cx| {
                        this.settings.appearance.themes.manager.region = Some(key);
                        cx.notify()
                    },
                ),
                t,
                key == region,
            ));
        }
        out = out.child(
            line(t, false)
                .child(note(
                    t,
                    t.setting("marketplace:themes.home.background.region"),
                ))
                .child(regions),
        );
        if let Some(bg) = current {
            let fits = ["cover", "contain", "fill", "tile"]
                .into_iter()
                .map(|value| Choice {
                    value: value.into(),
                    label: t
                        .setting(&format!(
                            "marketplace:themes.tweaks.background.fits.{value}"
                        ))
                        .into(),
                })
                .collect();
            let fit = t.setting("marketplace:themes.tweaks.background.fit");
            out = out.child(line(t, false).child(note(t, fit)).child(Selector {
                binding: Binding::new(state, "fit", fit, command("fit"), cx),
                choices: fits,
                current: bg.fit.clone(),
            }));
            for (name, current, limits, unit) in [
                ("blur", bg.blur, (0., 64., 1.), "px"),
                ("overlayOpacity", bg.overlay_opacity, (0., 1., 0.02), "%"),
            ] {
                let title = t.setting(&format!("marketplace:themes.home.background.{name}"));
                out = out.child(line(t, false).child(note(t, title)).child(range(
                    state,
                    name,
                    title,
                    limits,
                    current,
                    unit,
                    command(name),
                    cx,
                )));
            }
            if manager.preview.as_ref().is_some_and(|preview| {
                preview
                    .variant(mode == "dark")
                    .darken
                    .iter()
                    .any(|key| key == region)
            }) {
                out = out.child(line(t, false).justify_end().child(stage::darken(
                    t,
                    state,
                    &entry.id,
                    mode == "dark",
                    Some(region),
                    cx,
                )));
            }
        }
        out
    }
}

pub(super) fn render(
    t: Theme,
    state: &NativeThemes,
    entry: &Entry,
    cx: &mut Context<Workbench>,
) -> Div {
    let dark = stage::edit_dark(t, state, entry);
    let top = heading(t, t.setting("marketplace:themes.home.overridesTitle"));
    let context = Contextual {
        t,
        state,
        entry,
        mode: if dark { "dark" } else { "light" },
        data: if dark {
            &entry.editor.dark
        } else {
            &entry.editor.light
        },
    };
    col().gap(px(8.)).child(top).child(
        panel(t)
            .child(context.pictures(cx))
            .child(context.typography(cx))
            .child(inline::render(&context, cx)),
    )
}
