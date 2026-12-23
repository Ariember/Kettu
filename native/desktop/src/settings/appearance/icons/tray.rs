use super::*;
use crate::settings::controls::{primary_btn, secondary_btn};
use gpui::{Entity, Focusable, Subscription, rgb};
use gpui_component::{
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Input, InputEvent, InputState},
};

const SWATCHES: [(&str, u32); 6] = [
    ("fox", 0xfa5615),
    ("blue", 0x3c85e9),
    ("mint", 0x10b981),
    ("violet", 0x7c3aed),
    ("amber", 0xf59e0b),
    ("rose", 0xe11d48),
];

#[derive(Clone, Copy)]
struct Scene(&'static str, u32, bool);

fn scenes() -> &'static [Scene] {
    if cfg!(windows) {
        &[
            Scene("win-navy", 0x0c3272, true),
            Scene("win-light", 0xeef3f9, false),
            Scene("win-dark", 0x1e1f22, true),
            Scene("win-mica", 0x26465c, true),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            Scene("mac-light", 0xe9edf2, false),
            Scene("mac-dark", 0x22242a, true),
            Scene("mac-color", 0x184b5c, true),
            Scene("mac-notch", 0x080809, true),
        ]
    } else {
        &[
            Scene("lin-gnome", 0x141416, true),
            Scene("lin-kde", 0xeff0f1, false),
        ]
    }
}

fn luminance(color: u32) -> f64 {
    let [_, r, g, b] = color.to_be_bytes().map(|component| {
        let c = component as f64 / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn low_contrast(style: TrayStyle, color: &str, Scene(_, bg, dark): Scene) -> Option<f64> {
    let fg = luminance(style.tint(color, dark)?);
    let bg = luminance(bg);
    let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
    (ratio < 3.).then_some(ratio)
}

pub(super) struct ColorControls {
    field: Entity<InputState>,
    picker: Entity<ColorPickerState>,
    _subscriptions: [Subscription; 2],
    last: String,
}

impl Workbench {
    fn tray_color(&mut self, rgb: u32, cx: &mut Context<Self>) {
        let hex = format!("#{rgb:06X}");
        if self.settings.tray_icon_color != hex
            || self.settings.tray_icon_style != Some(TrayStyle::Color)
        {
            self.settings.tray_icon_color = hex;
            self.settings.tray_icon_style = Some(TrayStyle::Color);
            self.sync_live_settings(cx);
            cx.notify();
        }
    }

    fn tray_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &ColorControls {
        let current = self.settings.tray_icon_color.clone();
        let color = rgb(hex(&current).expect("validated tray color"));
        let controls = self.settings.appearance.icons.color.get_or_insert_with(|| {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(current.clone())
                    .validate(|s, _| s.chars().count() <= 7)
            });
            let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
            let typed = cx.subscribe_in(&field, window, |this, field, event, window, cx| {
                let raw = field.read(cx).value().to_string();
                match event {
                    InputEvent::Change => {
                        if let Some(rgb) = hex(&raw) {
                            this.tray_color(rgb, cx);
                        }
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. }
                        if raw != this.settings.tray_icon_color =>
                    {
                        field.update(cx, |state, cx| {
                            state.set_value(this.settings.tray_icon_color.clone(), window, cx)
                        });
                    }
                    _ => {}
                }
            });
            let picked = cx.subscribe(&picker, |this, _, event: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    let rgb = color.to_rgb();
                    let byte = |v: f32| (v * 255.).round() as u8;
                    this.tray_color(
                        u32::from_be_bytes([0, byte(rgb.r), byte(rgb.g), byte(rgb.b)]),
                        cx,
                    );
                }
            });
            ColorControls {
                field,
                picker,
                _subscriptions: [typed, picked],
                last: current.clone(),
            }
        });
        if controls.last != current {
            controls
                .picker
                .update(cx, |state, cx| state.set_value(color, window, cx));
            if !controls.field.read(cx).focus_handle(cx).is_focused(window) {
                controls
                    .field
                    .update(cx, |state, cx| state.set_value(current.clone(), window, cx));
            }
            controls.last = current;
        }
        controls
    }
}

fn swatches(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let active = hex(&this.settings.tray_icon_color);
    let code_font = gpui::font(this.settings.code_family());
    let controls = this.tray_inputs(window, cx);
    let mut chips = row().gap(px(9.)).flex_wrap();
    for (i, (name, color)) in SWATCHES.into_iter().enumerate() {
        let label = t.setting(&format!("appearance.trayIcon.swatches.{name}"));
        let tip = format!("{label} #{color:06X}");
        chips = chips.child(
            div()
                .id(("tray-swatch", i))
                .role(Role::Button)
                .aria_label(label)
                .aria_toggled((active == Some(color)).into())
                .size(px(26.))
                .rounded_full()
                .p(px(2.))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .border_1()
                .border_color(if active == Some(color) {
                    t.c("control-on")
                } else {
                    t.c("border-subtle")
                })
                .hover(|s| s.border_color(t.c("shell-muted")))
                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.tray_color(color, cx)))
                .child(div().size_full().rounded_full().bg(rgb(color))),
        );
    }
    let fields = row()
        .gap(px(6.))
        .child(
            ColorPicker::new(&controls.picker)
                .accessibility_label(t.setting("appearance.trayIcon.swatches.wheel"))
                .featured_colors(
                    SWATCHES
                        .iter()
                        .map(|&(_, rgb_value)| rgb(rgb_value).into())
                        .collect(),
                ),
        )
        .child(
            div()
                .id("tray-hex")
                .w(px(96.))
                .font(gpui::Font {
                    features: gpui::FontFeatures::disable_ligatures(),
                    ..code_font
                })
                .aria_label(t.setting("appearance.trayIcon.swatches.hex"))
                .child(Input::new(&controls.field)),
        );
    let id = "appearance-tray-icon-color";
    let panel = row()
        .id(id)
        .p(px(12.))
        .gap(px(8.))
        .justify_between()
        .flex_wrap()
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .shadow(card_shadows(t, false))
        .child(
            chips
                .id("tray-swatches")
                .aria_label(t.setting("appearance.trayIcon.swatches.label")),
        )
        .child(fields);
    div().child(this.settings.row_state().apply(
        panel,
        id,
        t,
        true,
        t.setting("appearance.trayIcon.colorName"),
    ))
}

fn tinted(color: &str) -> Result<Arc<Image>, String> {
    let rgba = TrayStyle::rgba(Some(TrayStyle::Color), color, AppIcon::Kettu, false)?;
    let mut bytes = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        bytes.into_inner(),
    )))
}

struct Preview<'a> {
    current: TrayStyle,
    app: AppIcon,
    tint: &'a Arc<Image>,
    color: &'a str,
    scene: Scene,
}

impl Preview<'_> {
    fn glyph(&self, style: TrayStyle, dark: bool, size: f32) -> impl IntoElement {
        fn raster(cache: &'static OnceLock<Arc<Image>>, png: &[u8]) -> Arc<Image> {
            cache
                .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec())))
                .clone()
        }
        static WHITE: OnceLock<Arc<Image>> = OnceLock::new();
        static BLACK: OnceLock<Arc<Image>> = OnceLock::new();
        static BRAND: OnceLock<Arc<Image>> = OnceLock::new();
        let png = style.bytes(self.app, dark);
        let image = match style.solid(dark) {
            TrayStyle::White => raster(&WHITE, png),
            TrayStyle::Black => raster(&BLACK, png),
            TrayStyle::Brand => raster(&BRAND, png),
            TrayStyle::AppIcon => return img(self.app.image()).size(px(size)),
            TrayStyle::Color => self.tint.clone(),
            TrayStyle::Auto => unreachable!("auto resolved for preview background"),
        };
        img(image).size(px(size))
    }

    fn style(&self, t: Theme, option: TrayStyle, cx: &mut Context<Workbench>) -> Stateful<Div> {
        let selected = option == self.current;
        let key = option.name();
        let label = t.setting(&format!("appearance.trayIcon.options.{key}"));
        let subtitle = t.setting(&format!(
            "appearance.trayIcon.subtitles.{}",
            if key == "auto" { "autoOther" } else { key }
        ));
        let badge = match option {
            TrayStyle::Auto if !cfg!(windows) => {
                Some(t.setting("appearance.trayIcon.defaultBadge"))
            }
            TrayStyle::Brand if cfg!(windows) => {
                Some(t.setting("appearance.trayIcon.recommendedBadge"))
            }
            _ => None,
        };
        let stage = row()
            .w_full()
            .justify_center()
            .h(px(44.))
            .rounded(px(8.))
            .overflow_hidden();
        let stage = match option {
            TrayStyle::Auto => stage.children([false, true].map(|dark| {
                row()
                    .justify_center()
                    .h_full()
                    .flex_1()
                    .bg(if dark {
                        t.c("tray-stage-dark")
                    } else {
                        t.c("tray-stage-light")
                    })
                    .child(self.glyph(TrayStyle::Auto, dark, 22.))
            })),
            TrayStyle::AppIcon => stage
                .bg(t.c("bg-subtle"))
                .child(self.glyph(option, false, 26.)),
            _ => stage
                .bg(if option == TrayStyle::Black {
                    t.c("tray-stage-light")
                } else {
                    t.c("tray-stage-dark")
                })
                .child(self.glyph(option, false, 24.)),
        };
        tile(t, ("tray-style", option as usize), label, selected)
            .child(stage)
            .child(tile_label(t, label, selected, badge))
            .child(
                div()
                    .text_center()
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .text_color(t.c("shell-muted"))
                    .child(subtitle),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !selected {
                    this.settings.tray_icon_style = Some(option);
                    this.sync_live_settings(cx);
                    cx.notify();
                }
            }))
    }

    fn simulate(&self, t: Theme, cx: &mut Context<Workbench>) -> Div {
        let Scene(id, background, dark) = self.scene;
        let ink = if dark {
            t.c("tray-bar-ink-dark")
        } else {
            t.c("tray-bar-ink-light")
        };
        let label = |name| t.setting(&format!("appearance.trayIcon.scenes.{name}"));
        let mut options = row()
            .id("tray-scenes")
            .gap(px(4.))
            .flex_wrap()
            .aria_label(t.setting("appearance.trayIcon.previewGroup"));
        for (i, Scene(name, _, _)) in scenes().iter().copied().enumerate() {
            let checked = name == id;
            options = options.child(
                row()
                    .id(("tray-scene", i))
                    .role(Role::Button)
                    .aria_label(label(name))
                    .aria_toggled(checked.into())
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if checked {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .when(checked, |el| el.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.appearance.icons.scene = i;
                        cx.notify();
                    }))
                    .child(label(name)),
            );
        }
        let ratio = low_contrast(self.current, self.color, self.scene);
        let bar = row()
            .h(px(if cfg!(windows) { 40. } else { 32. }))
            .px(px(12.))
            .gap(px(9.))
            .rounded(px(9.))
            .bg(rgb(background))
            .text_color(ink)
            .text_size(px(12.))
            .border_1()
            .border_color(if dark {
                t.c("tray-bar-line-dark")
            } else {
                t.c("tray-bar-line-light")
            })
            .child(div().truncate().flex_1().opacity(0.75).child(label(id)))
            .when(cfg!(windows), |el| {
                el.child(icon("ArrowUp01Icon", 14., ink))
            })
            .child(
                row()
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(5.))
                    .bg(ink.opacity(0.10))
                    .child(self.glyph(self.current, dark, 18.)),
            )
            .when(cfg!(windows), |el| el.child("EN"))
            .child(icon("Wifi01Icon", 15., ink))
            .child(icon("VolumeHighIcon", 15., ink))
            .child("14:28");
        col()
            .rounded(px(12.))
            .bg(t.c("shell-card"))
            .shadow(card_shadows(t, false))
            .p(px(12.))
            .gap(px(10.))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(options)
                    .when(ratio.is_some(), |el| {
                        el.child(
                            div()
                                .rounded(px(6.))
                                .px(px(7.))
                                .text_size(px(11.5))
                                .bg(t.c("tray-warn-bg"))
                                .text_color(t.c("tray-warn-ink"))
                                .child(t.setting("appearance.trayIcon.contrast.low")),
                        )
                    }),
            )
            .child(bar)
            .when_some(ratio, |el, ratio| {
                let custom = self.current == TrayStyle::Color;
                let color = if custom {
                    self.color
                } else {
                    t.setting(&format!(
                        "appearance.trayIcon.options.{}",
                        self.current.name()
                    ))
                };
                let message = t
                    .setting("appearance.trayIcon.contrast.warning")
                    .replace("{{color}}", color)
                    .replace("{{ratio}}", &format!("{ratio:.1}"));
                let suggest = if dark && custom {
                    t.setting("appearance.trayIcon.contrast.suggestFox")
                } else if dark {
                    t.setting("appearance.trayIcon.contrast.suggestWhite")
                } else {
                    t.setting("appearance.trayIcon.contrast.suggestBlack")
                };
                el.child(
                    row()
                        .gap(px(8.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("tray-warn-bg"))
                        .text_color(t.c("tray-warn-ink"))
                        .child(div().flex_1().min_w_0().text_size(px(12.)).child(message))
                        .child(secondary_btn(
                            t,
                            "tray-suggest",
                            suggest,
                            None,
                            cx,
                            move |this, _, cx| {
                                if custom && dark {
                                    this.tray_color(SWATCHES[0].1, cx);
                                } else {
                                    this.settings.tray_icon_style = Some(if dark {
                                        TrayStyle::White
                                    } else {
                                        TrayStyle::Black
                                    });
                                    this.sync_live_settings(cx);
                                    cx.notify();
                                }
                            },
                        )),
                )
            })
    }
}

pub(super) fn picker(
    this: &mut Workbench,
    columns: usize,
    disabled: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    if !this.settings.tray_icon_visible {
        let title = t.setting(&format!("appearance.trayIcon.hidden.title{}", platform()));
        return card(t, false).p(px(14.)).child(
            row()
                .gap(px(10.))
                .child(
                    col()
                        .gap(px(4.))
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(title))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("appearance.trayIcon.hidden.description")),
                        ),
                )
                .when(!disabled, |el| {
                    el.child(primary_btn(
                        t,
                        "tray-show",
                        t.setting("appearance.trayIcon.hidden.show"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.settings.tray_icon_visible = true;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ))
                }),
        );
    }
    let current = this
        .settings
        .tray_icon_style
        .unwrap_or_else(TrayStyle::platform_default);
    let icons = &mut this.settings.appearance.icons;
    let color = &this.settings.tray_icon_color;
    if icons.tint.as_ref().is_none_or(|(value, _)| value != color) {
        match tinted(color) {
            Ok(icon) => icons.tint = Some((color.clone(), icon)),
            Err(error) => return div().child(error),
        }
    }
    let preview = Preview {
        current,
        app: this.settings.app_icon_style,
        tint: &icons.tint.as_ref().unwrap().1,
        color,
        scene: scenes()[icons.scene],
    };
    let id = "appearance-tray-icon-style";
    let controls = col()
        .id(id)
        .gap(px(12.))
        .mt(px(12.))
        .child(preview.simulate(t, cx))
        .child(tile_grid(&TrayStyle::ALL, columns, |style| {
            preview.style(t, style, cx)
        }));
    let name = t.setting(&format!("appearance.trayIcon.name{}", platform()));
    col()
        .gap(px(12.))
        .child(this.settings.row_state().apply(controls, id, t, true, name))
        .when(current == TrayStyle::Color, |el| {
            el.child(swatches(this, window, cx))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_tint_adapts_and_fixed_tints_report_low_contrast() {
        for &scene in scenes() {
            assert!(low_contrast(TrayStyle::Auto, "", scene).is_none());
            let wrong = if scene.2 {
                TrayStyle::Black
            } else {
                TrayStyle::White
            };
            assert!(low_contrast(wrong, "", scene).is_some());
            assert!(low_contrast(TrayStyle::Brand, "", scene).is_none());
            assert!(low_contrast(TrayStyle::AppIcon, "", scene).is_none());
        }
    }
}
