pub(crate) mod agents;
mod disclosure;
pub(crate) mod launch;
pub(crate) mod motion;
mod note_editor;
pub(crate) mod openui;
pub(crate) use note_editor::note_editor;

pub(crate) use disclosure::{
    chevron, chevron_down_up, disclosure_enter, disclosure_opt, sidebar_fold,
};

use gpui::{
    App, AssetSource, Div, Hsla, PathBuilder, Pixels, Point, SharedString, Svg, Window,
    WindowAppearance, div, point, prelude::*, px, rgba, svg,
};
use gpui_base::{Scrollbar, ScrollbarHandle, ScrollbarMode, ScrollbarMotion, ScrollbarStyles};
use gpui_component::{Theme as Components, ThemeMode};
use std::{borrow::Cow, time::Duration};

pub(crate) const SCROLLBAR_WIDTH: f32 = 10.;
pub(crate) const MENU_PADDING: f32 = 5.;

pub(crate) fn menu_radius() -> Pixels {
    px(crate::settings::themes::radius("radius-card", 12.))
}

pub(crate) fn menu_item_radius() -> Pixels {
    (menu_radius() - px(MENU_PADDING)).max(px(0.))
}

// At weight 500 DirectWrite can choose a semibold Latin face and then
// synthesize heavy YaHei. The renderer maps this CJK range to regular.
pub(crate) fn text_medium(text: &str) -> gpui::FontWeight {
    use unicode_script::{Script, UnicodeScript as _};
    if cfg!(windows) && !text.is_ascii() && text.chars().any(|c| c.script() == Script::Han) {
        gpui::FontWeight::NORMAL
    } else {
        gpui::FontWeight::MEDIUM
    }
}

pub(crate) fn ui_medium(t: Theme) -> gpui::FontWeight {
    if cfg!(windows) && t.zh {
        gpui::FontWeight::NORMAL
    } else {
        gpui::FontWeight::MEDIUM
    }
}

#[cfg(test)]
#[test]
fn medium_distinguishes_han_from_accented_latin_and_symbols() {
    assert_eq!(text_medium("Résumé · 50%"), gpui::FontWeight::MEDIUM);
    assert_eq!(
        text_medium("中文 · Kettu"),
        if cfg!(windows) {
            gpui::FontWeight::NORMAL
        } else {
            gpui::FontWeight::MEDIUM
        }
    );
}

pub(crate) fn scrollbar(
    id: impl Into<gpui::ElementId>,
    handle: &(impl ScrollbarHandle + Clone),
    t: Theme,
) -> Div {
    styled_scrollbar(id, Scrollbar::vertical(handle), t)
}

pub(crate) fn horizontal_scrollbar(id: &'static str, handle: &gpui::ScrollHandle, t: Theme) -> Div {
    styled_scrollbar(id, Scrollbar::horizontal(handle), t)
}

fn styled_scrollbar(id: impl Into<gpui::ElementId>, bar: Scrollbar, t: Theme) -> Div {
    div().absolute().inset_0().child(
        bar.id(id)
            .mode(ScrollbarMode::Hover)
            .viewport_from_layout()
            .styles(|styles| t.scrollbar_styles(styles)),
    )
}

/// Locate a control through its visible content for the interactive test
/// suite. Regular builds have no observer, lookup table or extra elements.
#[inline]
pub(crate) fn test_target(node: gpui::Div, id: &str) -> gpui::Div {
    #[cfg(feature = "visual-tests")]
    {
        let id = id.to_owned();
        node.on_children_prepainted(move |bounds, _, _| {
            if let Some(rect) = bounds
                .iter()
                .find(|r| r.size.width > gpui::px(0.) && r.size.height > gpui::px(0.))
            {
                crate::visual_tests::record_target(&id, *rect);
            }
        })
    }
    #[cfg(not(feature = "visual-tests"))]
    {
        let _ = id;
        node
    }
}

mod file_icons;

pub(crate) struct Assets;

fn mark(name: &str) -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/icons.rs"))
}

macro_rules! artwork {
    ($name:literal) => {
        include_bytes!(concat!("../assets/", $name))
    };
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let data: &'static [u8] = match path {
            "kettu-apple-touch-icon.png" => artwork!("kettu-apple-touch-icon.png"),
            "onboarding/fox-waving.webp" => artwork!("onboarding/fox-waving.webp"),
            "onboarding/fox-looking-up.webp" => artwork!("onboarding/fox-looking-up.webp"),
            "onboarding/snow-drift-day.webp" => artwork!("onboarding/snow-drift-day.webp"),
            "onboarding/snow-drift-night.webp" => artwork!("onboarding/snow-drift-night.webp"),
            "onboarding/scene-account-day.webp" => artwork!("onboarding/scene-account-day.webp"),
            "onboarding/scene-account-night.webp" => {
                artwork!("onboarding/scene-account-night.webp")
            }
            "onboarding/scene-self-hosted-day.webp" => {
                artwork!("onboarding/scene-self-hosted-day.webp")
            }
            "onboarding/scene-self-hosted-night.webp" => {
                artwork!("onboarding/scene-self-hosted-night.webp")
            }
            _ if path.starts_with("material/") => {
                return Ok(file_icons::bytes(path).map(Cow::Borrowed));
            }
            _ => match mark(path) {
                Some(icon) => icon,
                None => return gpui_kit_assets::Assets.load(path),
            },
        };
        Ok(Some(Cow::Borrowed(data)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        gpui_kit_assets::Assets.list(path)
    }
}

pub(crate) fn register_fonts(cx: &App) -> gpui::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!(concat!(env!("OUT_DIR"), "/inter.ttf"))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/inter-italic.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(env!("OUT_DIR"), "/manrope.ttf"))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/jetbrains-mono.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/source-serif-4.ttf"
        ))),
        Cow::Borrowed(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/source-serif-4-italic.ttf"
        ))),
    ])
}

#[cfg(test)]
#[test]
fn bundled_reading_faces_have_optical_sizes_weights_and_true_italics() {
    use ttf_parser::{Face, Tag};
    for (bytes, italic) in [
        (
            &include_bytes!(concat!(env!("OUT_DIR"), "/inter.ttf"))[..],
            false,
        ),
        (
            &include_bytes!(concat!(env!("OUT_DIR"), "/inter-italic.ttf"))[..],
            true,
        ),
        (
            &include_bytes!(concat!(env!("OUT_DIR"), "/source-serif-4.ttf"))[..],
            false,
        ),
        (
            &include_bytes!(concat!(env!("OUT_DIR"), "/source-serif-4-italic.ttf"))[..],
            true,
        ),
    ] {
        let face = Face::parse(bytes, 0).expect("bundled variable font");
        assert_eq!(face.is_italic(), italic);
        for tag in [b"opsz", b"wght"] {
            assert!(
                face.variation_axes()
                    .into_iter()
                    .any(|axis| axis.tag == Tag::from_bytes(tag))
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub dark: bool,
    pub zh: bool,
    pub ui: f32,
    pub prose: f32,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
}

impl Theme {
    fn scrollbar_styles(self, styles: ScrollbarStyles) -> ScrollbarStyles {
        styles
            .track(|s| {
                s.width(px(SCROLLBAR_WIDTH))
                    .border_color(gpui::transparent_black())
                    .bg(self.c("scrollbar-track"))
            })
            .track_hover(|s| s.bg(self.c("scrollbar-track-hover")))
            .track_active(|s| s.bg(self.c("scrollbar-track-active")))
            .thumb(|s| {
                s.width(px(4.))
                    .inset(px(2.))
                    .min_length(px(32.))
                    .radius(px(4.))
                    .bg(self.c("scrollbar-thumb"))
            })
            .thumb_hover(|s| s.width(px(8.)).bg(self.c("scrollbar-thumb-hover")))
            .thumb_active(|s| s.width(px(8.)).bg(self.c("scrollbar-thumb-active")))
    }

    pub(crate) fn ui_scale(self) -> f32 {
        self.ui / f32::from(crate::settings::DEFAULT_UI_SIZE)
    }

    pub(crate) fn system_zh() -> bool {
        sys_locale::get_locale().is_some_and(|s| s.to_ascii_lowercase().starts_with("zh"))
    }

    pub(crate) fn system(cx: &App) -> Self {
        Self {
            dark: matches!(
                cx.window_appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
            zh: Self::system_zh(),
            ui: 13.,
            prose: 14.,
            reduce_motion: cx.reduce_motion(),
            reduce_transparency: false,
        }
    }

    fn palette(name: &str, dark: bool) -> u32 {
        let pair: [u32; 2] = include!(concat!(env!("OUT_DIR"), "/colors.rs"));
        crate::settings::themes::color(name, dark).unwrap_or(pair[usize::from(dark)])
    }

    pub(crate) fn c(self, name: &str) -> Hsla {
        let mut color = rgba(Self::palette(name, self.dark));
        if self.reduce_transparency
            && matches!(
                name,
                "bg-sidebar" | "bg-surface" | "popover" | "shell-card" | "composer-bg"
            )
        {
            color.a = 1.;
        }
        color.into()
    }

    pub(crate) fn tr<'a>(self, en: &'a str, zh: &'a str) -> &'a str {
        if self.zh { zh } else { en }
    }

    pub(crate) fn install(self, settings: &crate::settings::Settings, cx: &mut App) {
        settings.sync_theme_mode(self.dark);
        let mode = if self.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        gpui_component::set_locale(self.tr("en", "zh-CN"));
        kettu_markdown::i18n::set_language(self.zh);
        cx.set_reduce_motion(self.reduce_motion);
        Components::change(mode, None, cx);
        Components::update(cx, |theme| {
            theme.font_family = settings.ui_family().into();
            theme.font_size = px(self.ui);
            theme.mono_font_family = settings.code_family().into();
            theme.mono_font_size = px(settings.code_px());
            crate::settings::themes::apply_syntax(self, &mut theme.highlight_theme);
            theme.radius = px(crate::settings::themes::radius("radius", 6.));
            theme.radius_lg = px(crate::settings::themes::radius("radius-card", 12.));
            theme.background = self.c("bg-app");
            theme.foreground = self.c("shell-row");
            theme.muted = self.c("bg-subtle");
            theme.muted_foreground = self.c("shell-faint");
            theme.border = self.c("border-default");
            theme.popover = self.c("bg-surface");
            theme.popover_foreground = self.c("shell-ink");
            theme.primary = self.c("control-on");
            theme.ring = self.c("focus-ring-color");
            theme.caret = self.c("send");
            theme.selection = self.c("shell-accent").opacity(0.23);
            theme.motion.duration_fast = Duration::from_millis(120);
        });
        // Components projects its defaults onto Base on every theme update.
        // Install the workbench timings last, including for embedded scroll views.
        gpui_base::Theme::global_mut(cx).scrollbar = gpui_base::ScrollbarTheme::new()
            .with_mode(ScrollbarMode::Hover)
            .with_styles(self.scrollbar_styles(ScrollbarStyles::default()))
            .with_motion(
                ScrollbarMotion::default()
                    .with_idle(Duration::from_millis(800))
                    .with_enter(Duration::from_millis(120))
                    .with_exit(Duration::from_millis(180))
                    .with_expand(Duration::from_millis(140)),
            );
    }
}

pub(crate) fn row() -> Div {
    div().flex().flex_row().items_center()
}

pub(crate) fn col() -> Div {
    div().flex().flex_col()
}

/// Agent artwork and icon-pack replacements share the SVG's layout and hit target.
pub(crate) struct Glyph {
    builtin: Svg,
    artwork: Option<gpui::ImageSource>,
    grayscale: bool,
}

impl Styled for Glyph {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.builtin.style()
    }
}

impl InteractiveElement for Glyph {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.builtin.interactivity()
    }
}

impl IntoElement for Glyph {
    type Element = gpui::AnyElement;
    fn into_element(mut self) -> Self::Element {
        if let Some(image) = self.artwork {
            let mut themed = gpui::img(image)
                .object_fit(gpui::ObjectFit::Contain)
                .grayscale(self.grayscale);
            std::mem::swap(themed.interactivity(), self.builtin.interactivity());
            themed.into_any_element()
        } else {
            self.builtin.into_any_element()
        }
    }
}

impl Glyph {
    pub(crate) fn grayscale(mut self) -> Self {
        self.grayscale = true;
        self
    }

    pub(crate) fn with_transformation(mut self, transform: gpui::Transformation) -> Self {
        // GPUI applies rotations to SVG paths only. Keep direction-sensitive
        // chevrons and live spinners animated even with an icon pack active.
        self.artwork = None;
        self.builtin = self.builtin.with_transformation(transform);
        self
    }

    pub(crate) fn for_path(mut self, path: &str, folder: bool, open: bool) -> Self {
        self.artwork = crate::settings::themes::file_icon(path, folder, open)
            .map(Into::into)
            .or(self.artwork);
        self
    }

    pub(crate) fn for_panel_path(mut self, path: &str, folder: bool, open: bool, t: Theme) -> Self {
        self.artwork = Some(
            crate::settings::themes::file_icon(path, folder, open)
                .map(Into::into)
                .unwrap_or_else(|| file_icons::resolve(path, folder, open, t.dark).into()),
        );
        self
    }
}

pub(crate) fn icon(name: &'static str, size: f32, color: Hsla) -> Glyph {
    Glyph {
        builtin: svg()
            .path(name)
            .size(px(size))
            .flex_shrink_0()
            .text_color(color),
        artwork: crate::settings::themes::ui_icon(name)
            .map(Into::into)
            .or_else(|| crate::settings::themes::agent_icon(name, size)),
        grayscale: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_rotated_rounded_rect(
    window: &mut Window,
    center: Point<Pixels>,
    width: f32,
    height: f32,
    radius: f32,
    turn_deg: f32,
    fill: Hsla,
    stroke: Option<(f32, Hsla)>,
) {
    let mut b = PathBuilder::fill();
    append_centered_rounded_rect(&mut b, width, height, radius);
    if turn_deg.abs() > 0.01 {
        b.rotate(turn_deg);
    }
    b.translate(center);
    if let Ok(path) = b.build() {
        window.paint_path(path, fill);
    }
    if let Some((sw, sc)) = stroke {
        let mut sb = PathBuilder::stroke(px(sw.max(0.5)));
        append_centered_rounded_rect(&mut sb, width, height, radius);
        if turn_deg.abs() > 0.01 {
            sb.rotate(turn_deg);
        }
        sb.translate(center);
        if let Ok(path) = sb.build() {
            window.paint_path(path, sc);
        }
    }
}

pub(crate) fn append_centered_rounded_rect(
    b: &mut PathBuilder,
    width: f32,
    height: f32,
    radius: f32,
) {
    let hw = width * 0.5;
    let hh = height * 0.5;
    let r = radius.min(hw).min(hh).max(0.0);
    let k = 0.552_284_8 * r;
    let pt = |x: f32, y: f32| point(px(x), px(y));

    b.move_to(pt(-hw + r, -hh));
    b.line_to(pt(hw - r, -hh));
    b.cubic_bezier_to(pt(hw, -hh + r), pt(hw - r + k, -hh), pt(hw, -hh + r - k));
    b.line_to(pt(hw, hh - r));
    b.cubic_bezier_to(pt(hw - r, hh), pt(hw, hh - r + k), pt(hw - r + k, hh));
    b.line_to(pt(-hw + r, hh));
    b.cubic_bezier_to(pt(-hw, hh - r), pt(-hw + r - k, hh), pt(-hw, hh - r + k));
    b.line_to(pt(-hw, -hh + r));
    b.cubic_bezier_to(pt(-hw + r, -hh), pt(-hw, -hh + r - k), pt(-hw + r - k, -hh));
    b.close();
}

pub(crate) fn sheet(t: Theme) -> Div {
    col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .rounded(px(crate::settings::themes::radius("radius-card", 12.)))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"))
}

/// GPUI expects a Gaussian sigma. CSS supplies twice that value for blur.
pub(crate) fn dialog_shadow(t: Theme) -> Vec<gpui::BoxShadow> {
    let ink = t.c("canvas-ink");
    vec![
        gpui::BoxShadow::new(
            px(0.),
            px(24.),
            ink.opacity(if t.dark { 0.60 } else { 0.28 }),
        )
        .blur_radius(px(32.))
        .spread_radius(px(-16.)),
        gpui::BoxShadow::new(
            px(0.),
            px(4.),
            ink.opacity(if t.dark { 0.30 } else { 0.06 }),
        )
        .blur_radius(px(6.)),
        gpui::BoxShadow::new(px(0.), px(0.), t.c("border-default"))
            .spread_radius(px(0.5))
            .inset(),
    ]
}

/// A half-pixel perimeter over the theme's `--elevation-card` shadows.
pub(crate) fn elevated_card_shadow(t: Theme, edge: Hsla) -> Vec<gpui::BoxShadow> {
    let mut shadows = vec![
        gpui::BoxShadow::new(
            px(0.),
            px(1.),
            gpui::black().opacity(if t.dark { 0.40 } else { 0.05 }),
        )
        .blur_radius(px(1.)),
    ];
    if !t.dark {
        shadows.push(
            gpui::BoxShadow::new(px(0.), px(1.), gpui::black().opacity(0.10))
                .spread_radius(px(-1.))
                .blur_radius(px(0.5)),
        );
    }
    shadows.push(gpui::BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(0.5)));
    shadows
}
