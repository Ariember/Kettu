//! Client appearance settings and the controls shared by the workbench.
mod effort;
mod fonts;
mod icons;
mod layout;
mod ordering;
pub(crate) mod themes;

use gpui::{
    AnyElement, BoxShadow, Context, Div, FontWeight, Role, Stateful, Window, WindowAppearance, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use super::{
    CODE_SIZE_MAX, CODE_SIZE_MIN, ColorMode, DEFAULT_CODE_SIZE, DEFAULT_TEXT_SIZE, DEFAULT_UI_SIZE,
    Settings, SettingsLayout, TEXT_SIZE_MAX, TEXT_SIZE_MIN, UI_SIZE_MAX, UI_SIZE_MIN,
    controls::{
        card, card_shadows, first_group_head, group_head, page_header, segmented,
        setting_block_row, setting_row, switch_btn,
    },
};
use crate::{
    Page, Workbench,
    catalog::{InstalledFilter, MarketSpace, MarketSubView},
    ui::{Theme, col, icon, row},
};
pub(crate) use effort::{EffortOptions, effort_control, effort_glow};
pub(crate) use fonts::font_picker;
pub(crate) use icons::{AppIcon, TrayStyle, render_icon};
pub(crate) use layout::{SidebarPage, Toolbar, ToolbarItem};

#[derive(Default)]
pub(super) struct State {
    system_motion: bool,
    preview_fast: bool,
    preview_expanded: bool,
    toolbar_preview: Option<(usize, usize)>,
    fonts: fonts::FontState,
    icons: icons::IconState,
    themes: themes::NativeThemes,
}

impl Settings {
    pub(crate) fn set_system_motion(&mut self, reduced: bool) {
        // GPUI's reduce_motion() starts with the platform preference and is
        // overridden by Theme::install. Switching back must clear our override.
        self.appearance.system_motion = reduced;
    }

    pub(crate) fn reduce_motion(&self) -> bool {
        self.always_reduce_motion || self.appearance.system_motion || self.theme_reduces_motion()
    }

    pub(crate) fn allows_motion(&self, window_active: bool) -> bool {
        !self.reduce_motion() && (self.background_motion || window_active)
    }
}

impl Workbench {
    pub(crate) fn apply_color_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme.dark = match self.settings.color_mode {
            ColorMode::Dark => true,
            ColorMode::Light => false,
            ColorMode::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        self.theme.dark = self.settings.theme_dark(self.theme.dark);
        self.settings.sync_theme_mode(self.theme.dark);
        self.settings.last_theme_dark = Some(self.theme.dark);
        self.theme.reduce_motion = self.settings.reduce_motion();
        self.apply_theme(window, cx);
        self.apply_app_icon(window, cx);
    }

    pub(crate) fn apply_window_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.always_on_top != self.sidebar.window_pinned {
            self.toggle_pin(window, cx);
        }
        self.apply_app_icon(window, cx);
        if !self.settings.fonts.is_empty() {
            self.load_font_families(false, window, cx);
        }
    }

    fn show_installed_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.catalog.market_view = MarketSubView::Directory;
        self.catalog.market_space = MarketSpace::Installed;
        self.catalog.installed_filter = InstalledFilter::Themes;
        if let Some(query) = &self.catalog.inputs.market_search {
            query.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.navigate(Page::Marketplace, window, cx);
        if self.live.is_some() {
            self.show_theme_library(cx);
            self.ensure_live_market_loaded(cx);
            self.live_market.active_detail = None;
            self.live_market.expanded_section = None;
            self.live_market.space = Some(MarketSpace::Installed);
            self.live_market.installed_filter = Some(InstalledFilter::Themes);
        }
        cx.notify();
    }
}

fn tile(t: Theme, id: (&'static str, usize), label: &'static str, selected: bool) -> Stateful<Div> {
    let mut shadows = card_shadows(t, false);
    if selected {
        shadows.insert(
            0,
            BoxShadow::new(px(0.), px(0.), t.c("control-on")).spread_radius(px(2.)),
        );
    }
    col()
        .id(id)
        .flex_1()
        .min_w_0()
        .items_center()
        .px(px(10.))
        .pt(px(12.))
        .pb(px(10.))
        .gap(px(7.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .shadow(shadows)
        .role(Role::Button)
        .aria_toggled(selected.into())
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .focus_visible(move |style| style.shadow(card_shadows(t, true)))
        .when(!selected, |el| {
            el.hover(move |style| style.shadow(card_shadows(t, true)))
        })
}

fn tile_label(t: Theme, label: &'static str, selected: bool, badge: Option<&'static str>) -> Div {
    row()
        .justify_center()
        .gap(px(4.))
        .max_w_full()
        .flex_wrap()
        .text_size(px(12.5))
        .line_height(px(17.))
        .text_color(if selected {
            t.c("shell-ink")
        } else {
            t.c("shell-muted")
        })
        .font_weight(FontWeight::MEDIUM)
        .when(selected, |el| {
            el.child(icon("Tick02Icon", 13., t.c("control-on")))
        })
        .child(div().min_w_0().truncate().child(label))
        .when_some(badge, |el, badge| {
            el.child(
                div()
                    .px(px(4.))
                    .rounded(px(4.))
                    .bg(t.c("shell-accent-soft"))
                    .text_size(px(10.))
                    .line_height(px(15.))
                    .text_color(t.c("control-on"))
                    .child(badge),
            )
        })
}

fn tile_grid<T: Copy>(
    items: &[T],
    columns: usize,
    mut render: impl FnMut(T) -> Stateful<Div>,
) -> Div {
    let mut grid = col().gap(px(10.));
    for chunk in items.chunks(columns) {
        let mut line = row().items_stretch().gap(px(10.));
        for &item in chunk {
            line = line.child(render(item));
        }
        for _ in chunk.len()..columns {
            line = line.child(div().flex_1().min_w_0().px(px(10.)));
        }
        grid = grid.child(line);
    }
    grid
}

pub(crate) fn render_appearance_page(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let viewport = window.viewport_size();
    let width = SettingsLayout::new(
        viewport.width.as_f32(),
        viewport.height.as_f32(),
        crate::layout::BAND,
    )
    .content_width;
    let theme = theme_card(this, cx);
    let effort = effort::preview(this, if width <= 440. { 2 } else { 3 }, cx);
    let brand = icons::icon_groups(this, width, window, cx);
    let fonts = fonts::card_content(this, width, window, cx);
    let pinned = this.sidebar.window_pinned;
    let pin_description = t.setting("appearance.alwaysOnTop.description").replace(
        "{{shortcut}}",
        &this.settings.shortcuts.label("toggleAlwaysOnTop"),
    );
    let toolbar_desc = if cfg!(target_os = "macos") {
        t.setting("appearance.toolbar.description")
    } else {
        t.setting("appearance.toolbar.descriptionBand")
    };
    let motion_desc = if cfg!(target_os = "macos") {
        t.setting("appearance.reduceMotion.description")
    } else {
        t.setting("appearance.reduceMotion.descriptionOther")
    };
    col()
        .child(page_header(
            t,
            t.setting("sections.appearance"),
            t.setting("pages.appearance"),
        ))
        .child(first_group_head(
            t,
            t.setting("appearance.groups.theme"),
            None,
            None,
            None,
        ))
        .child(theme)
        .child(group_head(
            t,
            t.setting("appearance.groups.modelPicker"),
            None,
            None,
            Some(t.setting("appearance.effortStyle.description")),
        ))
        .child(effort)
        .child(brand)
        .child(group_head(
            t,
            t.setting("appearance.groups.scale"),
            None,
            None,
            None,
        ))
        .child(scale(this, cx))
        .child(group_head(
            t,
            t.setting("appearance.groups.fonts"),
            None,
            None,
            None,
        ))
        .child(fonts)
        .child(group_head(
            t,
            t.setting("appearance.groups.window"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "appearance-always-on-top",
            this.settings.row_state(),
            true,
            t.setting("appearance.alwaysOnTop.name"),
            Some(&pin_description),
            switch_btn(t, "sw-always-top", pinned, false, cx, |this, window, cx| {
                this.toggle_pin(window, cx)
            }),
        )))
        .child(group_head(
            t,
            t.setting("appearance.groups.toolbar"),
            None,
            None,
            Some(toolbar_desc),
        ))
        .child(ordering::toolbar(this, cx))
        .children(this.plugin_slot_preferences("topbar.action", cx))
        .child(group_head(
            t,
            t.setting("appearance.groups.sidebar"),
            None,
            None,
            None,
        ))
        .child(ordering::sidebar(this, cx))
        .children(this.plugin_slot_preferences("sidebar.page", cx))
        .child(group_head(
            t,
            t.setting("appearance.groups.motion"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-reduce-motion",
                    this.settings.row_state(),
                    true,
                    t.setting("appearance.reduceMotion.name"),
                    Some(motion_desc),
                    segmented(
                        t,
                        "seg-reduce-motion",
                        this.settings.always_reduce_motion,
                        &[
                            (false, t.setting("appearance.reduceMotion.system")),
                            (true, t.setting("appearance.reduceMotion.always")),
                        ],
                        cx,
                        |this, always, window, cx| {
                            this.settings.always_reduce_motion = always;
                            this.theme.reduce_motion = this.settings.reduce_motion();
                            this.apply_theme(window, cx);
                            this.sync_live_settings(cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "appearance-background-motion",
                    this.settings.row_state(),
                    false,
                    t.setting("appearance.backgroundMotion.name"),
                    Some(t.setting("appearance.backgroundMotion.description")),
                    switch_btn(
                        t,
                        "sw-background-motion",
                        this.settings.background_motion,
                        this.settings.always_reduce_motion,
                        cx,
                        |this, window, cx| {
                            this.settings.background_motion = !this.settings.background_motion;
                            this.apply_theme(window, cx);
                            this.sync_live_settings(cx);
                        },
                    ),
                )),
        )
}

fn theme_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let key = "appearance-theme";
    let label = t.setting("appearance.theme.name");
    let name = this.settings.theme_name();
    let description = if this.settings.theme_failed() {
        t.setting("appearance.theme.loadFailedShort")
            .replace("{{id}}", &this.settings.color_theme)
    } else {
        t.setting("appearance.theme.manageInMarketplace").to_owned()
    };
    let theme = setting_row(
        t,
        key,
        state,
        true,
        label,
        Some(&description),
        crate::ui::test_target(row(), "manage-installed-themes")
            .gap(px(8.))
            .text_size(px(t.ui - 0.5))
            .line_height(px(19.5))
            .text_color(t.c("text-secondary"))
            .when(this.settings.theme_failed(), |end| {
                end.child(themes::always_protected(|| {
                    icon("Alert02Icon", 14., t.c("warning"))
                }))
            })
            .child(div().max_w(px(196.)).truncate().child(name.to_owned()))
            .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
    )
    .role(Role::Button)
    .aria_label(format!("{label}: {name}"))
    .rounded_t(px(12.))
    .cursor_pointer()
    .focusable()
    .tab_stop(true)
    .hover(|s| s.bg(t.c("shell-hover")))
    .focus_visible(|s| s.bg(t.c("control-on-tint")))
    .on_click(cx.listener(|this, _, window, cx| this.show_installed_themes(window, cx)));
    card(t, false)
        .child(theme)
        .child(setting_row(
            t,
            "appearance-color-mode",
            state,
            false,
            t.setting("appearance.colorMode.name"),
            None,
            segmented(
                t,
                "seg-color-mode",
                this.settings.color_mode,
                &[
                    (ColorMode::System, t.setting("appearance.colorMode.system")),
                    (ColorMode::Light, t.setting("appearance.colorMode.light")),
                    (ColorMode::Dark, t.setting("appearance.colorMode.dark")),
                ],
                cx,
                |this, value, window, cx| {
                    this.settings.color_mode = value;
                    this.apply_color_mode(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-trust-in-kettu-look",
            state,
            false,
            t.setting("appearance.trustInKettuLook.name"),
            Some(t.setting("appearance.trustInKettuLook.description")),
            switch_btn(
                t,
                "sw-trust-in-kettu-look",
                this.settings.trust_in_kettu_look,
                false,
                cx,
                |this, window, cx| {
                    this.settings.trust_in_kettu_look = !this.settings.trust_in_kettu_look;
                    this.settings.sync_theme_mode(this.theme.dark);
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ))
}

fn zoom_shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

fn zoom_controls(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let pct = this.settings.zoom_pct;
    let step = |up: bool| {
        let (name, glyph, key, disabled) = if up {
            (
                t.setting("appearance.zoom.zoomIn"),
                "PlusSignIcon",
                "=",
                pct >= 200,
            )
        } else {
            (
                t.setting("appearance.zoom.zoomOut"),
                "MinusSignIcon",
                "-",
                pct <= 50,
            )
        };
        let tip = format!("{name}  {}", zoom_shortcut(key));
        row()
            .id(if up { "btn-zoom-inc" } else { "btn-zoom-dec" })
            .role(Role::Button)
            .aria_label(name)
            .size(px(30.))
            .justify_center()
            .rounded(px(7.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(disabled, |el| el.opacity(0.45))
            .when(!disabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings.zoom_pct =
                            crate::settings_live::step_zoom(this.settings.zoom_pct, up);
                        this.settings.sync_typography_to_theme(&mut this.theme);
                        this.apply_theme(window, cx);
                        this.sync_live_settings(cx);
                    }))
            })
            .child(icon(glyph, 14., t.c("shell-ink")))
    };
    row()
        .gap(px(6.))
        .child(step(false))
        .child(
            row()
                .w(px(44.))
                .justify_center()
                .text_size(px(12.5))
                .child(format!("{pct}%")),
        )
        .child(step(true))
        .child(
            row()
                .id("btn-zoom-reset")
                .role(Role::Button)
                .aria_label(t.setting("appearance.zoom.reset"))
                .h(px(30.))
                .px(px(8.))
                .rounded(px(7.))
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .when(pct == 100, |el| el.opacity(0.45))
                .when(pct != 100, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.settings.zoom_pct = 100;
                            this.settings.sync_typography_to_theme(&mut this.theme);
                            this.apply_theme(window, cx);
                            this.sync_live_settings(cx);
                        }))
                })
                .child(t.setting("appearance.zoom.reset")),
        )
}

#[derive(Clone, Copy)]
struct SizeStepper {
    id_prefix: &'static str,
    label: &'static str,
    value: u8,
    min: u8,
    max: u8,
    default: u8,
}

fn px_stepper(
    t: Theme,
    spec: SizeStepper,
    cx: &mut Context<Workbench>,
    on_change: impl Fn(&mut Workbench, u8, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    let value = spec.value.clamp(spec.min, spec.max);
    let step = |up: bool| {
        let (glyph, disabled, next) = if up {
            (
                "PlusSignIcon",
                value >= spec.max,
                value.saturating_add(1).min(spec.max),
            )
        } else {
            (
                "MinusSignIcon",
                value <= spec.min,
                value.saturating_sub(1).max(spec.min),
            )
        };
        let aria = format!("{} {}", spec.label, if up { "+" } else { "-" });
        row()
            .id((spec.id_prefix, usize::from(up)))
            .role(Role::Button)
            .aria_label(aria)
            .size(px(30.))
            .justify_center()
            .rounded(px(7.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .when(disabled, |el| el.opacity(0.45))
            .when(!disabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_change(this, next, window, cx);
                    }))
            })
            .child(icon(glyph, 14., t.c("shell-ink")))
    };
    let at_default = value == spec.default;
    row()
        .gap(px(6.))
        .child(step(false))
        .child(
            row()
                .w(px(44.))
                .justify_center()
                .text_size(px(12.5))
                .text_color(t.c("shell-ink"))
                .child(format!("{value}px")),
        )
        .child(step(true))
        .child(
            row()
                .id((spec.id_prefix, 2usize))
                .role(Role::Button)
                .aria_label(t.setting("appearance.zoom.reset"))
                .h(px(30.))
                .px(px(8.))
                .rounded(px(7.))
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .when(at_default, |el| el.opacity(0.45))
                .when(!at_default, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on_change(this, spec.default, window, cx);
                        }))
                })
                .child(t.setting("appearance.zoom.reset")),
        )
}

fn scale(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let mod_key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    };
    let desc = t
        .setting("appearance.zoom.description")
        .replace("{{zoomIn}}", &zoom_shortcut("="))
        .replace("{{zoomOut}}", &zoom_shortcut("-"))
        .replace("{{mod}}", mod_key);
    let mut sheet = card(t, false)
        .child(setting_row(
            t,
            "appearance-zoom",
            state,
            true,
            t.setting("appearance.zoom.name"),
            Some(&desc),
            zoom_controls(this, cx),
        ))
        .child(setting_row(
            t,
            "appearance-ui-size",
            state,
            false,
            t.setting("appearance.uiSize.name"),
            Some(t.setting("appearance.uiSize.description")),
            px_stepper(
                t,
                SizeStepper {
                    id_prefix: "btn-ui-size",
                    label: t.setting("appearance.uiSize.name"),
                    value: this.settings.ui_size,
                    min: UI_SIZE_MIN,
                    max: UI_SIZE_MAX,
                    default: DEFAULT_UI_SIZE,
                },
                cx,
                |this, value, window, cx| {
                    this.settings.ui_size = value;
                    this.settings.sync_typography_to_theme(&mut this.theme);
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ));
    for code in [false, true] {
        let (slot, key, spec) = if code {
            (
                "appearance-code-size",
                "appearance.codeSize",
                SizeStepper {
                    id_prefix: "btn-code-size",
                    label: t.setting("appearance.codeSize.name"),
                    value: this.settings.code_size,
                    min: CODE_SIZE_MIN,
                    max: CODE_SIZE_MAX,
                    default: DEFAULT_CODE_SIZE,
                },
            )
        } else {
            (
                "appearance-text-size",
                "appearance.textSize",
                SizeStepper {
                    id_prefix: "btn-text-size",
                    label: t.setting("appearance.textSize.name"),
                    value: this.settings.text_size,
                    min: TEXT_SIZE_MIN,
                    max: TEXT_SIZE_MAX,
                    default: DEFAULT_TEXT_SIZE,
                },
            )
        };
        let text = |name: &str| t.setting(&format!("{key}.{name}"));
        let selector = px_stepper(t, spec, cx, move |this, value, window, cx| {
            if code {
                this.settings.code_size = value;
            } else {
                this.settings.text_size = value;
            }
            this.settings.sync_typography_to_theme(&mut this.theme);
            this.apply_theme(window, cx);
            this.sync_live_settings(cx);
        });
        let preview = if code {
            div()
                .font(this.settings.code_font())
                .text_size(px(this.settings.code_px()))
                .line_height(px(this.settings.code_px() * 1.6))
                .child(text("preview"))
                .into_any_element()
        } else {
            prose_sample(&this.settings, t, text("preview"))
        };
        sheet = sheet.child(setting_block_row(
            t,
            (slot, state, false),
            (text("name"), Some(text("description"))),
            Some(selector.into_any_element()),
            col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(text("previewLabel")),
                )
                .child(
                    div()
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .text_color(t.c("shell-ink"))
                        .child(preview),
                ),
        ));
    }
    sheet.child(setting_row(
        t,
        "appearance-code-ligatures",
        state,
        false,
        t.setting("appearance.codeLigatures.name"),
        Some(t.setting("appearance.codeLigatures.description")),
        switch_btn(
            t,
            "sw-code-ligatures",
            this.settings.code_ligatures,
            false,
            cx,
            |this, window, cx| {
                this.settings.code_ligatures = !this.settings.code_ligatures;
                this.apply_theme(window, cx);
                this.sync_live_settings(cx);
            },
        ),
    ))
}

fn prose_sample_runs(
    settings: &Settings,
    t: Theme,
    text: &'static str,
) -> (String, Vec<gpui::TextRun>) {
    let (before, rest) = text
        .split_once("<code>")
        .expect("text size translation includes inline code");
    let (code, after) = rest
        .split_once("</code>")
        .expect("text size translation ends inline code");
    let text = format!("{before}{code}{after}");
    let run = |len, font, color, background_color| gpui::TextRun {
        len,
        font,
        color,
        background_color,
        underline: None,
        strikethrough: None,
    };
    let ink = t.c("shell-ink");
    let runs = vec![
        run(before.len(), settings.prose_font(), ink, None),
        run(
            code.len(),
            settings.code_font(),
            t.c("code-inline"),
            Some(t.c("bg-code-inline")),
        ),
        run(after.len(), settings.prose_font(), ink, None),
    ];
    (text, runs)
}

fn prose_sample(settings: &Settings, t: Theme, text: &'static str) -> AnyElement {
    let (text, runs) = prose_sample_runs(settings, t, text);
    let preview = gpui::StyledText::new(text).with_runs(runs);
    div()
        .text_size(px(t.prose))
        .line_height(px(t.prose * 1.6))
        .child(preview)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_motion_can_be_restored_after_reducing_motion() {
        let mut settings = Settings::default();
        settings.set_system_motion(false);
        settings.always_reduce_motion = true;
        assert!(settings.reduce_motion());
        settings.always_reduce_motion = false;
        assert!(!settings.reduce_motion());
        settings.set_system_motion(true);
        assert!(settings.reduce_motion());
    }

    #[test]
    fn text_size_does_not_resize_the_shell_and_ui_and_code_scale_independently() {
        let mut settings = Settings::default();
        let mut theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        settings.text_size = 16;
        settings.sync_typography_to_theme(&mut theme);
        assert_eq!((theme.ui, theme.prose, settings.code_px()), (13., 15., 12.));
        settings.ui_size = 15;
        settings.sync_typography_to_theme(&mut theme);
        assert_eq!((theme.ui, theme.prose, settings.code_px()), (15., 15., 12.));
        settings.code_size = 14;
        assert_eq!(settings.code_px(), 14.);
        settings.zoom_pct = 150;
        settings.sync_typography_to_theme(&mut theme);
        assert_eq!(
            (theme.ui, theme.prose, settings.code_px()),
            (22.5, 22.5, 21.)
        );
    }

    #[test]
    fn background_motion_honors_focus_and_reduce_motion() {
        let mut settings = Settings::default();
        settings.set_system_motion(false);
        assert!(settings.allows_motion(true));
        assert!(!settings.allows_motion(false));
        settings.background_motion = true;
        assert!(settings.allows_motion(false));
        settings.always_reduce_motion = true;
        assert!(!settings.allows_motion(true));
        assert!(!settings.allows_motion(false));
    }

    #[test]
    fn prose_preview_inline_code_run_follows_code_ligatures_and_theme_fonts() {
        let mut settings = Settings::default();
        let theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let (_, runs_off) = prose_sample_runs(&settings, theme, "Hello <code>a => b</code> world");
        assert_eq!(runs_off.len(), 3);
        assert_eq!(runs_off[1].font.features.is_calt_enabled(), Some(false));
        assert!(runs_off[0].font.features.tag_value_list().is_empty());

        settings.code_ligatures = true;
        let (_, runs_on) = prose_sample_runs(&settings, theme, "Hello <code>a => b</code> world");
        assert_eq!(runs_on[1].font.features.is_calt_enabled(), Some(true));
        assert!(runs_on[0].font.features.tag_value_list().is_empty());
    }
}
