//! In-app branding uses vector artwork. The OS taskbar and tray use the packaged PNGs.
mod macos;
mod tray;
#[cfg(windows)]
mod windows;

use super::*;
use gpui::{DevicePixels, Image, ImageFormat, RenderImage, SvgRenderer, SvgSize, img, size};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// Embedded UI icons are square. Ignore the source dimensions, which range
/// from a 1em inline icon to a 1024px packaged application icon.
pub(crate) fn render_icon(bytes: &[u8], side: i32) -> Arc<RenderImage> {
    let renderer = SvgRenderer::new(Arc::new(()));
    let side = DevicePixels(side);
    let svg = renderer.parse_svg(bytes).expect("invalid bundled SVG icon");
    renderer
        .render_parsed(&svg, SvgSize::ExactSize(size(side, side)))
        .expect("failed to render bundled SVG icon")
}

macro_rules! app_icons {
    ($($(#[$attr:meta])* $variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub(crate) enum AppIcon { $($(#[$attr])* $variant),+ }

        impl AppIcon {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            fn png(self) -> &'static [u8] {
                match self { $(Self::$variant => include_bytes!(concat!("../../../../../resources/app-icons/", $name, ".png"))),+ }
            }

            #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
            pub(super) fn wire_name(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            fn svg(self) -> &'static [u8] {
                match self { $(Self::$variant => include_bytes!(concat!("../../../assets/app-icons/", $name, ".svg"))),+ }
            }

            fn label(self, t: Theme) -> &'static str {
                match self { $(Self::$variant => t.setting(concat!("appearance.appIcon.options.", $name))),+ }
            }

            pub(crate) fn image(self) -> Arc<RenderImage> {
                // UI glyphs never exceed 56 logical pixels. Cache a ready-to-paint
                // 2× frame so opening a page never waits on a 1024px async decode.
                match self { $(Self::$variant => {
                    static IMAGE: OnceLock<Arc<RenderImage>> = OnceLock::new();
                    IMAGE.get_or_init(|| render_icon(self.svg(), 112)).clone()
                }),+ }
            }
        }
    };
}

app_icons!(
    #[default] Kettu => "kettu", Ink => "ink", Paper => "paper", OrangeFlat => "orange-flat",
    InkSheets => "ink-sheets", PaperSheets => "paper-sheets",
    OrigamiKettu => "origami-kettu", OrigamiWarm => "origami-warm", OrigamiOrange => "origami-orange",
    OrigamiInk => "origami-ink", OrigamiPaper => "origami-paper", OrigamiNight => "origami-night",
    OrigamiSage => "origami-sage", OrigamiIndigo => "origami-indigo", OrigamiRose => "origami-rose",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TrayStyle {
    Auto,
    Brand,
    AppIcon,
    White,
    Black,
    Color,
}

fn decode(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map(|image| image.into_rgba8())
        .map_err(|error| error.to_string())
}

fn scaled(image: &image::RgbaImage, width: u32) -> image::RgbaImage {
    image::imageops::resize(image, width, width, image::imageops::FilterType::Lanczos3)
}

impl TrayStyle {
    pub(crate) const DEFAULT_COLOR: &'static str = "#FA5615";
    const ALL: [Self; 6] = [
        Self::Auto,
        Self::Brand,
        Self::AppIcon,
        Self::White,
        Self::Black,
        Self::Color,
    ];

    fn platform_default() -> Self {
        if cfg!(windows) {
            Self::Brand
        } else {
            Self::Auto
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Auto if cfg!(target_os = "macos") => "autoMac",
            Self::Auto => "auto",
            Self::Brand => "brand",
            Self::AppIcon => "app-icon",
            Self::White => "white",
            Self::Black => "black",
            Self::Color => "color",
        }
    }

    fn solid(self, dark: bool) -> Self {
        match self {
            Self::Auto if dark => Self::White,
            Self::Auto => Self::Black,
            style => style,
        }
    }

    fn tint(self, color: &str, dark: bool) -> Option<u32> {
        match self.solid(dark) {
            Self::White => Some(0xffffff),
            Self::Black => Some(0),
            Self::Color => hex(color),
            _ => None,
        }
    }

    fn bytes(self, app: AppIcon, dark: bool) -> &'static [u8] {
        match self.solid(dark) {
            Self::Brand => include_bytes!("../../../../../resources/tray/tray-brand@2x.png"),
            Self::AppIcon => app.png(),
            Self::Black => include_bytes!("../../../../../resources/tray/tray-black@2x.png"),
            Self::White | Self::Color => {
                include_bytes!("../../../../../resources/tray/tray-white@2x.png")
            }
            Self::Auto => unreachable!("resolved above"),
        }
    }

    pub(crate) fn rgba(
        style: Option<Self>,
        color: &str,
        app: AppIcon,
        dark: bool,
    ) -> Result<image::RgbaImage, String> {
        let style = style.unwrap_or_else(Self::platform_default);
        let mut pixels = decode(style.bytes(app, dark))?;
        if style == Self::Color {
            let rgb = hex(color)
                .ok_or_else(|| "Invalid tray icon color".to_string())?
                .to_be_bytes();
            // Preserve the layered alpha of the upstream glyph.
            for pixel in pixels.pixels_mut() {
                pixel.0[..3].copy_from_slice(&rgb[1..]);
            }
        }
        if pixels.dimensions() == (32, 32) {
            Ok(pixels)
        } else {
            Ok(scaled(&pixels, 32))
        }
    }
}

fn hex(value: &str) -> Option<u32> {
    let digits = value.trim().strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => u32::from_str_radix(digits, 16).ok(),
        3 => Some(
            digits
                .chars()
                .fold(0, |acc, ch| acc * 256 + ch.to_digit(16).unwrap() * 17),
        ),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct IconState {
    #[cfg(windows)]
    window: windows::Icons,
    #[cfg(target_os = "macos")]
    macos: macos::Icons,
    scene: usize,
    color: Option<tray::ColorControls>,
    tint: Option<(String, Arc<Image>)>,
}

impl Workbench {
    pub(super) fn apply_app_icon(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        #[cfg(windows)]
        windows::apply(self, _window, _cx);
        #[cfg(target_os = "macos")]
        macos::apply(self, _window, _cx);
    }
}

fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(windows) {
        "Windows"
    } else {
        "Linux"
    }
}

pub(super) fn icon_groups(
    this: &mut Workbench,
    width: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let platform = platform();
    let columns = if width <= 420. { 2 } else { 3 };
    let description = if cfg!(target_os = "macos") {
        t.setting("appearance.appIcon.description")
    } else {
        t.setting(&format!("appearance.appIcon.description{platform}"))
    };
    let mut groups = col().id("appearance-app-icon").gap(px(16.));
    for (group, variants) in [
        (
            t.setting("appearance.appIcon.groups.classic"),
            &AppIcon::ALL[..6],
        ),
        (
            t.setting("appearance.appIcon.groups.origami"),
            &AppIcon::ALL[6..],
        ),
    ] {
        let grid = tile_grid(variants, columns, |app| {
            let label = app.label(t);
            let selected = this.settings.app_icon_style == app;
            tile(t, ("app-icon", app as usize), label, selected)
                .child(img(app.image()).size(px(56.)))
                .child(tile_label(t, label, selected, None))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.settings.app_icon_style != app {
                        this.settings.app_icon_style = app;
                        this.apply_app_icon(window, cx);
                        this.sync_live_settings(cx);
                        cx.notify();
                    }
                }))
        });
        groups = groups.child(
            col()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(group),
                )
                .child(grid),
        );
    }
    let name = t.setting("appearance.appIcon.name");
    let groups = this
        .settings
        .row_state()
        .apply(groups, "appearance-app-icon", t, true, name);
    let mac_sync_visible = cfg!(target_os = "macos")
        && (this.settings.app_icon_style != AppIcon::Kettu
            || this.settings.has_theme_app(this.theme.dark)
            || this.settings.mac_sync_app_bundle_icon);
    let mac_sync_row = mac_sync_visible.then(|| {
        card(t, false).child(setting_row(
            t,
            "appearance-mac-sync-app-bundle-icon",
            this.settings.row_state(),
            true,
            t.setting("appearance.appIcon.syncBundleTitle"),
            Some(t.setting("appearance.appIcon.syncBundleDescription")),
            switch_btn(
                t,
                "sw-mac-sync-app-bundle-icon",
                this.settings.mac_sync_app_bundle_icon,
                false,
                cx,
                |this, window, cx| {
                    this.settings.mac_sync_app_bundle_icon =
                        !this.settings.mac_sync_app_bundle_icon;
                    this.apply_app_icon(window, cx);
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
    });
    #[cfg(target_os = "macos")]
    let mac_bundle_notice = match this.settings.appearance.icons.macos.status() {
        macos::BundleStatus::Unwritable => Some((
            t.setting("appearance.appIcon.bundleUnwritableTitle"),
            t.setting("appearance.appIcon.bundleUnwritableHint"),
        )),
        macos::BundleStatus::Failed => Some((
            t.setting("appearance.appIcon.bundleFailedTitle"),
            t.setting("appearance.appIcon.bundleFailedHint"),
        )),
        _ => None,
    }
    .map(|(title, hint)| {
        row()
            .mt(px(10.))
            .p(px(12.))
            .gap(px(10.))
            .items_start()
            .rounded(px(10.))
            .bg(t.c("settings-warn-bg"))
            .border(px(0.5))
            .border_color(t.c("tone-amber-edge"))
            .child(icon("Alert02Icon", 16., t.c("settings-warn-ink")))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("settings-warn-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16.))
                            .text_color(t.c("shell-muted"))
                            .child(hint),
                    ),
            )
    });
    #[cfg(not(target_os = "macos"))]
    let mac_bundle_notice: Option<Div> = None;
    let tray_name = t.setting(&format!("appearance.groups.trayIcon{platform}"));
    let tray_desc = t.setting(&format!("appearance.trayIcon.description{platform}"));
    let label = t.setting(&format!("general.trayIcon.name{platform}"));
    let hint = t.setting(&format!("general.trayIcon.description{platform}"));
    let disabled = this.live.is_some() && !this.tray_supported();
    let toggle = switch_btn(
        t,
        "appearance-tray-visibility",
        this.settings.tray_icon_visible,
        disabled,
        cx,
        move |this, _, cx| {
            this.settings.tray_icon_visible = !this.settings.tray_icon_visible;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );
    col()
        .child(group_head(
            t,
            t.setting("appearance.groups.appIcon"),
            None,
            None,
            Some(description),
        ))
        .child(groups)
        .children(mac_sync_row)
        .children(mac_bundle_notice)
        .child(group_head(t, tray_name, None, None, Some(tray_desc)))
        .child(card(t, false).child(setting_row(
            t,
            "appearance-tray-icon",
            this.settings.row_state(),
            true,
            label,
            Some(hint),
            toggle,
        )))
        .child(tray::picker(this, columns, disabled, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_icon_has_a_stable_image_and_wire_name() {
        assert_eq!(AppIcon::ALL.len(), 15);
        for &app in AppIcon::ALL {
            let value = serde_json::to_value(app).unwrap();
            assert_eq!(serde_json::from_value::<AppIcon>(value).unwrap(), app);
            assert!(Arc::ptr_eq(&app.image(), &app.image()));
            let image = app.image();
            let pixels = image.as_bytes(0).unwrap();
            assert_eq!(pixels.len(), 112 * 112 * 4, "{app:?}");
            assert!(
                pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255),
                "{app:?}"
            );
            assert!(std::str::from_utf8(app.svg()).unwrap().contains("<svg"));
            assert!(app.png().starts_with(b"\x89PNG"));
        }
    }

    #[test]
    fn tint_accepts_only_upstream_hex_formats_and_preserves_opacity() {
        assert_eq!(hex(" #3Af "), Some(0x33aaff));
        for invalid in ["123", "#a", "#fg0", "#1234", "#+12345", "#11223344"] {
            assert_eq!(hex(invalid), None, "{invalid}");
        }
        let render = |style| TrayStyle::rgba(Some(style), "#3C85E9", AppIcon::Kettu, true).unwrap();
        let white = render(TrayStyle::White);
        assert_eq!(white, render(TrayStyle::Auto));
        let tinted = render(TrayStyle::Color);
        assert_eq!(tinted.dimensions(), (32, 32));
        for (color, original) in tinted.pixels().zip(white.pixels()) {
            assert_eq!(color[3], original[3]);
            if original[3] == 255 {
                assert_eq!(&color.0[..3], &[60, 133, 233]);
            }
        }
    }
}
