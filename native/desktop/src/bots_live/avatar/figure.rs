//! Origami artwork and poses adapted from https://github.com/KettuAI/Kettu/tree/2f4d4a98e/src/renderer/src/features/bots

use std::sync::Arc;

use gpui::{
    App, Asset, AssetLogger, Div, Hsla, ImageCacheError, RenderImage, Window, div, img, prelude::*,
    px,
};

use super::{BotAvatarExpressionState as Expression, BotPalette, BotPreset, Theme};
use crate::pages::kit::mix;

impl BotPreset {
    fn drawing(self) -> &'static str {
        match self {
            Self::Whale => include_str!("../../../assets/bot-figures/whale.svg"),
            Self::Fox => include_str!("../../../assets/bot-figures/fox.svg"),
            Self::Elephant => include_str!("../../../assets/bot-figures/elephant.svg"),
            Self::Penguin => include_str!("../../../assets/bot-figures/penguin.svg"),
            Self::Rabbit => include_str!("../../../assets/bot-figures/rabbit.svg"),
            Self::Bear => include_str!("../../../assets/bot-figures/bear.svg"),
            Self::Owl => include_str!("../../../assets/bot-figures/owl.svg"),
            Self::Lion => include_str!("../../../assets/bot-figures/lion.svg"),
            Self::Turtle => include_str!("../../../assets/bot-figures/turtle.svg"),
            Self::Snail => include_str!("../../../assets/bot-figures/snail.svg"),
            Self::Bat => include_str!("../../../assets/bot-figures/bat.svg"),
            Self::Lamb => include_str!("../../../assets/bot-figures/lamb.svg"),
        }
    }
}

// Resolve theme tokens on the UI thread. GPUI shares the resulting asset across bots
// and rasterizes it in the background, including when a custom theme changes colors.
#[derive(Clone, Hash)]
struct Figure {
    preset: BotPreset,
    state: Expression,
    compact: bool,
    base: Hsla,
    light: Hsla,
    warm: Hsla,
    ink: Hsla,
    paper: Hsla,
    fold: Hsla,
    beak: Hsla,
    spout: Hsla,
}

impl Figure {
    fn new(
        preset: BotPreset,
        palette: BotPalette,
        state: Expression,
        compact: bool,
        t: Theme,
    ) -> Self {
        Self {
            preset,
            state,
            compact,
            base: t.c(match palette {
                BotPalette::Fox => "bot-avatar-fox-paper",
                BotPalette::Slate => "bot-avatar-slate-paper",
                BotPalette::Sage => "bot-avatar-sage-paper",
                BotPalette::Indigo => "bot-avatar-indigo-paper",
                BotPalette::Amber => "bot-avatar-amber-paper",
                BotPalette::Rose => "bot-avatar-rose-paper",
                BotPalette::Cyan => "bot-avatar-cyan-paper",
                BotPalette::Plum => "bot-avatar-plum-paper",
            }),
            light: t.c("bot-figure-light"),
            warm: t.c("bot-figure-warm"),
            ink: t.c("bot-figure-ink"),
            paper: t.c("bot-figure-paper"),
            fold: t.c("bot-figure-paper-2"),
            beak: t.c("bot-figure-beak"),
            spout: t.c("bot-figure-spout"),
        }
    }

    fn svg(&self) -> String {
        let eye = match self.state {
            Expression::Idle => r#"<circle r="1"/>"#,
            Expression::Working => r#"<ellipse rx="1" ry=".7"/>"#,
            Expression::Needs => r#"<circle r="1.3"/>"#,
            Expression::Paused => r#"<path d="M-1 -.1 Q0 .95 1 -.1"/>"#,
            Expression::Done => r#"<path d="M-1 .55 Q0 -.95 1 .55"/>"#,
        };
        let color = |c: Hsla| u32::from(c.to_rgb()) >> 8;
        let shade = |other, ratio| color(mix(self.base, other, ratio));
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{edge}" height="{edge}" viewBox="0 0 100 100" stroke-linejoin="round" stroke-linecap="round">
<style>
polygon {{ stroke-width: .5; }}
.l {{ fill: #{light:06x}; stroke: #{light:06x}; }}
.ml {{ fill: #{warm:06x}; stroke: #{warm:06x}; }}
.m {{ fill: #{base:06x}; stroke: #{base:06x}; }}
.md {{ fill: #{mid:06x}; stroke: #{mid:06x}; }}
.d {{ fill: #{dark:06x}; stroke: #{dark:06x}; }}
.dd {{ fill: #{deep:06x}; stroke: #{deep:06x}; }}
.w {{ fill: #{paper:06x}; stroke: #{paper:06x}; }}
.w2 {{ fill: #{fold:06x}; stroke: #{fold:06x}; }}
.ink {{ fill: #{ink:06x}; stroke: #{ink:06x}; }}
.beak {{ fill: #{beak:06x}; stroke: #{beak:06x}; }}
path {{ fill: none; }}
.pleat {{ stroke: #{fold:06x}; stroke-width: 1.3; }}
.curl {{ stroke: #{warm:06x}; stroke-width: 2.6; }}
.spiral {{ stroke: #{warm:06x}; stroke-width: 4.6; }}
.jet {{ stroke: #{spout:06x}; stroke-width: 2.6; }}
.drop {{ fill: #{spout:06x}; }}
.idle .spout, .paused .spout {{ display: none; }}
#eye path {{ stroke: #{ink:06x}; stroke-width: .62; }}
</style>
<defs><g id="eye" fill="#{ink:06x}">{eye}</g></defs>
<g class="{size} {state}">{drawing}</g>
</svg>"##,
            edge = if self.compact { 32 } else { 72 },
            size = if self.compact { "compact" } else { "regular" },
            state = self.state.as_wire(),
            drawing = self.preset.drawing(),
            light = shade(self.light, 0.34),
            warm = shade(self.warm, 0.16),
            base = color(self.base),
            mid = shade(self.ink, 0.14),
            dark = shade(self.ink, 0.28),
            deep = shade(self.ink, 0.42),
            paper = color(self.paper),
            fold = color(self.fold),
            ink = color(self.ink),
            beak = color(self.beak),
            spout = color(self.spout),
        )
    }
}

impl Asset for Figure {
    type Source = Self;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(source: Self, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            renderer
                .render_single_frame(source.svg().as_bytes(), 1.)
                .map_err(Into::into)
        }
    }
}

pub(crate) fn render_origami_tile(
    preset: BotPreset,
    palette: BotPalette,
    size: f32,
    t: Theme,
) -> Div {
    render_figure(preset, palette, Expression::Idle, size, t)
}

pub(super) fn render_figure(
    preset: BotPreset,
    palette: BotPalette,
    state: Expression,
    size: f32,
    t: Theme,
) -> Div {
    let figure = Figure::new(preset, palette, state, size <= 24., t);
    let radius = if size <= 12. {
        3.5
    } else {
        (size * 0.26).max(4.)
    };
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(radius))
        .bg(palette.colors(t).0)
        .border_1()
        .border_color(t.c("border-subtle"))
        .overflow_hidden()
        .child(
            img(move |window: &mut Window, cx: &mut App| {
                window.use_asset::<AssetLogger<Figure>>(&figure, cx)
            })
            .size_full()
            .grayscale(state == Expression::Paused),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots_live::avatar::svg::rasterize_safe_svg;
    use std::collections::HashSet;

    fn render(
        preset: BotPreset,
        palette: BotPalette,
        state: Expression,
        compact: bool,
        dark: bool,
    ) -> image::RgbaImage {
        let t = Theme {
            dark,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        let svg = Figure::new(preset, palette, state, compact, t).svg();
        rasterize_safe_svg(svg.as_bytes(), 100, None).expect("valid preset SVG")
    }

    #[test]
    fn all_presets_have_distinct_silhouettes_and_expressions() {
        for compact in [false, true] {
            let mut silhouettes = HashSet::new();
            for preset in BotPreset::ALL {
                let mut poses = HashSet::new();
                for state in Expression::ALL {
                    let image = render(preset, BotPalette::Fox, state, compact, false);
                    if state == Expression::Idle {
                        let mask: Vec<_> = image.pixels().map(|p| p[3] > 127).collect();
                        assert!(
                            mask.iter().filter(|&&filled| filled).count() > 1000,
                            "{preset:?}"
                        );
                        assert!(silhouettes.insert(mask), "{preset:?}");
                    }
                    assert!(poses.insert(image.into_raw()), "{preset:?} {state:?}");
                }
            }
        }
    }

    #[test]
    fn compact_avatars_use_more_of_the_tile() {
        for preset in BotPreset::ALL {
            let coverage = |compact| {
                render(preset, BotPalette::Fox, Expression::Idle, compact, false)
                    .pixels()
                    .filter(|pixel| pixel[3] > 127)
                    .count()
            };
            assert!(coverage(true) > coverage(false), "{preset:?}");
        }
    }

    #[test]
    fn fox_keeps_ink_eyes_and_paper_tail_across_palettes_and_themes() {
        for dark in [false, true] {
            let mut faces = HashSet::new();
            for palette in BotPalette::ALL {
                let image = render(BotPreset::Fox, palette, Expression::Idle, false, dark);
                let eye = image.get_pixel(59, 55);
                let tail = image.get_pixel(21, 36);
                assert!(eye[3] > 240 && eye[0] < 80, "{palette:?} {eye:?}");
                assert!(tail[3] > 240 && tail[0] > 200, "{palette:?} {tail:?}");
                assert!(faces.insert(*image.get_pixel(66, 44)), "{palette:?}");
            }
        }
    }
}
