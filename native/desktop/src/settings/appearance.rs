//! Client appearance settings and the controls shared by the workbench.
mod effort;
mod fonts;
mod icons;
mod layout;
mod ordering;
pub(crate) mod themes;

use gpui::{
    BoxShadow, Context, Div, FontWeight, Role, Stateful, Window, WindowAppearance, div, prelude::*,
    px,
};
use gpui_component::tooltip::Tooltip;

use super::{
    ColorMode, Settings, SettingsLayout,
    controls::{
        card, card_shadows, first_group_head, group_head, page_header, segmented,
        segmented_enabled, setting_block_row, setting_row, switch_btn,
    },
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
pub(crate) use effort::{EffortOptions, effort_control, effort_glow, setting_row_label};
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
    library_open: bool,
}

impl Settings {
    pub(crate) fn set_system_motion(&mut self, reduced: bool) {
        // GPUI's reduce_motion() starts with the platform preference and is
        // overridden by Theme::install. Switching back must clear our override.
        self.appearance.system_motion = reduced;
    }

    fn shown_reduce_motion(&self) -> bool {
        self.power_saving || self.always_reduce_motion
    }

    pub(crate) fn reduce_motion(&self) -> bool {
        self.shown_reduce_motion() || self.appearance.system_motion || self.theme_reduces_motion()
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

    fn theme_library_open(&self) -> bool {
        self.overlay == Some(crate::actions::Overlay::Settings)
            && self.settings.section == super::SectionId::Appearance
            && self.settings.appearance.library_open
    }

    pub(crate) fn hide_theme_library(&mut self) {
        self.settings.appearance.library_open = false;
    }

    fn toggle_theme_library(&mut self, cx: &mut Context<Self>) {
        self.settings.appearance.library_open = !self.settings.appearance.library_open;
        if self.settings.appearance.library_open {
            self.show_theme_library(cx);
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
        crate::layout::TITLE_ROW,
        t.ui_scale(),
    )
    .content_width;
    let theme = theme_card(this, cx);
    let text = fonts::card_content(this, width, window, cx);
    let effort = effort::preview(this, if width <= 440. { 2 } else { 3 }, cx);
    let brand = icons::icon_groups(this, width, window, cx);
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
            t.setting("appearance.groups.motion"),
            None,
            None,
            None,
        ))
        .child(motion_card(this, cx))
        .child(group_head(
            t,
            t.setting("appearance.groups.text"),
            None,
            None,
            None,
        ))
        .child(text)
        .child(group_head(
            t,
            t.setting("appearance.groups.modelPicker"),
            None,
            None,
            Some(t.setting("appearance.effortStyle.description")),
        ))
        .child(effort)
        .child(brand)
}

pub(crate) fn render_layout_page(
    this: &mut Workbench,
    _window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    col()
        .child(page_header(
            t,
            t.setting("sections.layout"),
            t.setting("pages.layout"),
        ))
        .child(first_group_head(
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
            t.setting("appearance.groups.toolbar"),
            None,
            None,
            Some(t.setting("appearance.toolbar.descriptionBand")),
        ))
        .child(ordering::toolbar(this, cx))
        .children(this.plugin_slot_preferences("topbar.action", cx))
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
        t.setting("appearance.theme.manageLocal").to_owned()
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
            .child(icon(
                if this.theme_library_open() {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                14.,
                t.c("shell-faint"),
            )),
    )
    .role(Role::Button)
    .aria_label(format!("{label}: {name}"))
    .rounded_t(px(12.))
    .cursor_pointer()
    .focusable()
    .tab_stop(true)
    .hover(|s| s.bg(t.c("shell-hover")))
    .focus_visible(|s| s.bg(t.c("control-on-tint")))
    .aria_expanded(this.theme_library_open())
    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme_library(cx)));
    card(t, false)
        .when(
            (this.live.is_some() && !this.is_remote_workspace())
                || this.installed_theme_count() > 0,
            |el| {
                el.child(theme).when(this.theme_library_open(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .p(px(12.))
                            .child(this.render_installed_themes(cx)),
                    )
                })
            },
        )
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

fn motion_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let saving = this.settings.power_saving;
    let motion_desc = if cfg!(target_os = "macos") {
        t.setting("appearance.reduceMotion.description")
    } else {
        t.setting("appearance.reduceMotion.descriptionOther")
    };
    card(t, false)
        .child(setting_row(
            t,
            "appearance-power-saving",
            state,
            true,
            t.setting("appearance.powerSaving.name"),
            Some(t.setting("appearance.powerSaving.description")),
            switch_btn(
                t,
                "sw-power-saving",
                saving,
                false,
                cx,
                |this, window, cx| {
                    this.settings.power_saving = !this.settings.power_saving;
                    this.theme.reduce_motion = this.settings.reduce_motion();
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-reduce-motion",
            state,
            false,
            t.setting("appearance.reduceMotion.name"),
            Some(motion_desc),
            segmented_enabled(
                t,
                "seg-reduce-motion",
                this.settings.shown_reduce_motion(),
                &[
                    (false, t.setting("appearance.reduceMotion.system")),
                    (true, t.setting("appearance.reduceMotion.always")),
                ],
                !saving,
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
            state,
            false,
            t.setting("appearance.backgroundMotion.name"),
            Some(t.setting("appearance.backgroundMotion.description")),
            switch_btn(
                t,
                "sw-background-motion",
                this.settings.background_motion && !saving,
                this.settings.shown_reduce_motion(),
                cx,
                |this, window, cx| {
                    this.settings.background_motion = !this.settings.background_motion;
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-new-session-glow",
            state,
            false,
            t.setting("appearance.newSessionGlow.name"),
            Some(t.setting("appearance.newSessionGlow.description")),
            switch_btn(
                t,
                "sw-new-session-glow",
                this.settings.new_session_glow,
                false,
                cx,
                |this, _, cx| {
                    this.settings.new_session_glow = !this.settings.new_session_glow;
                    this.sync_live_settings(cx);
                    cx.notify();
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

#[cfg(test)]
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
    fn power_saving_overrides_motion_without_overwriting_preferences() {
        let mut settings = Settings::default();
        assert!(settings.new_session_glow);
        assert!(!settings.power_saving);
        settings.background_motion = true;
        settings.power_saving = true;
        assert!(settings.shown_reduce_motion());
        assert!(!settings.allows_motion(true));
        assert!(!settings.allows_motion(false));
        assert!(settings.background_motion);
        assert!(!settings.always_reduce_motion);
        settings.power_saving = false;
        assert!(settings.allows_motion(false));
        settings.always_reduce_motion = true;
        assert!(settings.shown_reduce_motion());
        assert!(!settings.allows_motion(true));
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
