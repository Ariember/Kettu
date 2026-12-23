use super::*;
use gpui::{App, Entity, RenderOnce, Subscription, rgb};
use gpui_component::{
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Input, InputState},
};

struct Swatch {
    color: Entity<ColorPickerState>,
    text: Entity<InputState>,
    _listener: Subscription,
}

impl Swatch {
    fn new(value: &str, hex: &str, window: &mut Window, cx: &mut Context<Fields>) -> Self {
        let color = rgb(u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default());
        let color = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
        let text = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value.to_owned())
                .validate(|v, _| v.chars().count() <= 100)
        });
        let target = text.clone();
        let listener = cx.subscribe_in(
            &color,
            window,
            move |_, _, event: &ColorPickerEvent, window, cx| {
                if let ColorPickerEvent::Change(Some(value)) = event {
                    let color = value.to_rgb();
                    let byte = |v: f32| (v * 255.).round() as u8;
                    let hex = format!(
                        "#{:02x}{:02x}{:02x}",
                        byte(color.r),
                        byte(color.g),
                        byte(color.b)
                    );
                    target.update(cx, |input, cx| input.set_value(hex, window, cx));
                    cx.notify();
                }
            },
        );
        Self {
            color,
            text,
            _listener: listener,
        }
    }
    fn render(&self, t: Theme, channel: &'static str, locked: bool) -> Div {
        let label = t.setting(&format!("marketplace:themes.home.inlineCode.{channel}"));
        let hint = t.setting(&format!(
            "marketplace:themes.home.inlineCode.{channel}Value"
        ));
        row()
            .gap(px(6.))
            .child(note(t, label))
            .child(
                crate::ui::test_target(row(), &format!("theme-pick-{channel}"))
                    .child(ColorPicker::new(&self.color).accessibility_label(label)),
            )
            .child(
                div()
                    .id(channel)
                    .w(px(156.))
                    .min_w_0()
                    .aria_label(hint)
                    .font(gpui::Font {
                        features: gpui::FontFeatures::disable_ligatures(),
                        ..gpui::font("JetBrains Mono")
                    })
                    .child(Input::new(&self.text).disabled(locked)),
            )
    }
}

struct Fields {
    fg: Swatch,
    bg: Swatch,
}

#[derive(IntoElement)]
struct Custom {
    t: Theme,
    binding: Binding,
    values: Inline,
}

impl RenderOnce for Custom {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { t, binding, values } = self;
        let inputs = window.use_keyed_state(binding.key.clone(), cx, |window, cx| Fields {
            fg: Swatch::new(&values.fg, &values.foreground, window, cx),
            bg: Swatch::new(&values.bg, &values.background, window, cx),
        });
        let locked = binding.locked;
        let mut controls = row()
            .flex_wrap()
            .gap(px(10.))
            .child(inputs.read(cx).fg.render(t, "textColor", locked))
            .child(inputs.read(cx).bg.render(t, "bgColor", locked));
        let label = t.tr("Apply", "应用");
        controls = controls.child(
            row()
                .id("theme-apply-inline")
                .role(Role::Button)
                .aria_label(label)
                .px(px(10.))
                .h(px(28.))
                .rounded(px(6.))
                .text_size(px(12.5))
                .bg(t.c("control-on-tint"))
                .text_color(t.c("control-on"))
                .when(!locked, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .on_click(move |_, _, cx| {
                            let fields = inputs.read(cx);
                            let fg = fields.fg.text.read(cx).value().trim().to_owned();
                            let bg = fields.bg.text.read(cx).value().trim().to_owned();
                            binding.send(json!({"fg":fg,"bg":bg}), cx);
                        })
                })
                .when(locked, |e| e.opacity(0.5))
                .child(label),
        );
        let key = if values.meets {
            "marketplace:themes.home.inlineCode.contrastOk"
        } else {
            "marketplace:themes.home.inlineCode.contrastWarn"
        };
        let label = values
            .ratio
            .map(|r| t.setting(key).replace("{{ratio}}", &format!("{r:.2}")))
            .unwrap_or_else(|| {
                t.setting("marketplace:themes.home.inlineCode.invalidColor")
                    .to_owned()
            });
        col()
            .gap(px(7.))
            .child(controls)
            .child(note(t, label).when(!values.meets, |e| e.text_color(t.c("warning"))))
    }
}

pub(super) fn render(context: &Contextual<'_>, cx: &mut Context<Workbench>) -> Div {
    let Contextual {
        t,
        state,
        entry,
        mode,
        data,
    } = *context;
    let inline = &data.inline;
    let custom = state.manager.custom_inline || inline.preset == "custom";
    let mut body = col().w_full().min_w_0().gap(px(10.)).child(description(
        t,
        t.setting("marketplace:themes.home.inlineCode.title"),
        t.setting("marketplace:themes.home.inlineCode.desc"),
    ));
    let mut buttons = row().flex_wrap().gap(px(4.));
    for (i, choice) in [
        "theme", "neutral", "blue", "mint", "violet", "fox", "custom",
    ]
    .into_iter()
    .enumerate()
    {
        let title = match choice {
            "theme" => t.setting("marketplace:themes.home.inlineCode.followTheme"),
            "custom" => t.setting("marketplace:themes.home.inlineCode.custom"),
            _ => t.setting(&format!(
                "marketplace:themes.home.inlineCode.presets.{choice}"
            )),
        };
        let current = if custom {
            choice == "custom"
        } else {
            inline.preset == choice
        };
        let mut command = edit(&entry.id, mode, "inline");
        command["value"] = if choice == "theme" {
            Value::Null
        } else {
            json!(choice)
        };
        buttons = buttons.child(
            crate::ui::test_target(row(), &format!("theme-inline-{choice}")).child(selected(
                action(
                    t,
                    ("theme-inline", i),
                    title,
                    state.locked(),
                    cx,
                    move |this, cx| {
                        this.settings.appearance.themes.manager.custom_inline = choice == "custom";
                        if choice != "custom" {
                            this.send_theme_action(command.clone(), cx)
                        }
                        cx.notify();
                    },
                ),
                t,
                current,
            )),
        )
    }
    body = body.child(buttons);
    if custom {
        body = body.child(Custom {
            t,
            binding: Binding::new(
                state,
                "inline",
                "",
                edit(&entry.id, mode, "inlineColors"),
                cx,
            ),
            values: inline.clone(),
        });
    }
    line(t, true).child(body)
}
