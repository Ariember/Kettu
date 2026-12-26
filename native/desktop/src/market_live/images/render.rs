//! GPUI presentation helpers for Marketplace icons and listing screenshots.
//!
//! Aligns visually with upstream `marketplace.css` (`.k-mkt-tile`, `.k-mkt-tile[data-image]`),
//! `marketplace-discover.css` (`.mk4-fc__tile`, `.mx-drow`), and
//! `marketplace-item.css` (`.mx-hero`, `.mx-shots`) across light and dark themes.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Div, Image, ObjectFit, div, img, px};

use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{item_tile_sized, text_medium};
use crate::ui::{Theme, col, row};

use super::decode::DecodedAsset;

/// Pre-resolved tile image passed into pure card/row renderers (`MarketEntryView` / components.rs).
#[derive(Clone)]
pub(crate) struct ResolvedTileImage {
    pub(crate) light: Arc<Image>,
    pub(crate) dark: Arc<Image>,
    pub(crate) full_bleed: bool,
}

impl ResolvedTileImage {
    pub(super) fn from_asset(asset: &DecodedAsset) -> Self {
        Self {
            light: asset.light.clone(),
            dark: asset.dark.clone(),
            full_bleed: asset.full_bleed,
        }
    }

    pub(crate) fn for_theme(&self, dark: bool) -> Arc<Image> {
        if dark {
            self.dark.clone()
        } else {
            self.light.clone()
        }
    }
}

/// Whether a Marketplace item kind can carry a verified visual asset (avoids wasted IPC for
/// pure-glyph kinds like skills, workflows, and built-in catalog MCPs).
pub(crate) fn market_tile_kind_supports_image(kind: &str) -> bool {
    matches!(kind, "agent-plugin" | "plugin" | "community")
}

/// Drop-in replacement for `item_tile_sized(fallback, box_sz, t)`.
/// Renders the verified, theme-adapted image when available, or falls back seamlessly to
/// `item_tile_sized(fallback, box_sz, t)` with identical geometry (30/40/48/52/64px).
pub(crate) fn render_market_tile_sized(
    image: Option<&ResolvedTileImage>,
    fallback: TileBrand,
    box_sz: f32,
    t: Theme,
) -> Div {
    let Some(resolved) = image else {
        return item_tile_sized(fallback, box_sz, t);
    };

    let radius = (box_sz * 0.25).clamp(8., 17.);
    let surface = t.c("shell-card");
    let border = t.c("border-subtle");
    let frame = row()
        .flex_none()
        .w(px(box_sz))
        .h(px(box_sz))
        .rounded(px(radius))
        .overflow_hidden()
        .justify_center()
        .items_center()
        .bg(surface)
        .border_1()
        .border_color(border);

    if resolved.full_bleed {
        frame.child(
            img(resolved.for_theme(t.dark))
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
    } else {
        let pad = (box_sz * 0.14).round().clamp(3., 9.);
        frame.p(px(pad)).child(
            img(resolved.for_theme(t.dark))
                .size_full()
                .object_fit(ObjectFit::Contain),
        )
    }
}

/// Upstream-aligned `Screenshots` section (`.mx-shots`) for community listing detail pages.
pub(super) fn render_screenshots_section(
    shots: &[(usize, Option<&DecodedAsset>, bool)],
    narrow: bool,
    t: Theme,
) -> Option<Div> {
    if shots.is_empty() {
        return None;
    }
    let heading = t.tr("Screenshots", "截图");
    let two_cols = !narrow && shots.len() >= 2;
    let shot_max_h = if two_cols { 220. } else { 320. };

    let render_shot = |asset: Option<&DecodedAsset>, loading: bool| -> Div {
        let frame = div()
            .flex_1()
            .min_w_0()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"));
        if let Some(decoded) = asset {
            let aspect = (decoded.height as f32) / (decoded.width.max(1) as f32);
            let ref_w = if two_cols { 340. } else { 640. };
            let h = (ref_w * aspect).clamp(110., shot_max_h);
            frame.h(px(h)).child(
                img(decoded.for_theme(t.dark))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        } else {
            frame
                .h(px(if two_cols { 160. } else { 200. }))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(if loading {
                            t.tr("Loading screenshot…", "正在加载截图…")
                        } else {
                            t.tr("Screenshot unavailable", "截图暂不可用")
                        }),
                )
        }
    };

    let mut body = col().w_full().gap(px(10.));
    if two_cols {
        for pair in shots.chunks(2) {
            let mut line = row().w_full().gap(px(10.)).items_start();
            for &(_, asset, loading) in pair {
                line = line.child(render_shot(asset, loading));
            }
            if pair.len() == 1 {
                line = line.child(div().flex_1().min_w_0());
            }
            body = body.child(line);
        }
    } else {
        for &(_, asset, loading) in shots {
            body = body.child(render_shot(asset, loading));
        }
    }

    Some(
        col()
            .w_full()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(text_medium(heading))
                    .text_color(t.c("fill-ink"))
                    .child(heading),
            )
            .child(body),
    )
}
