//! Bot avatar presets (12 origami animals), monogram rendering, bounded raster + safe SVG
//! decoding, 5-state expression tracking, and background-thread cropped image compression.
pub(crate) mod crop;
pub(crate) mod picker;
pub(crate) mod state;
pub(crate) mod svg;

use std::sync::Arc;

use gpui::{Div, FontWeight, Image, PathBuilder, SharedString, div, point, prelude::*, px};

use crate::{
    pages::kit::{BotPalette, px_val},
    ui::Theme,
};

use super::LiveBotAvatar;

pub(crate) use self::{
    crop::{
        AvatarCrop, compress_avatar_file_with_crop, decode_avatar_data_url_with_options,
        load_crop_preview_image,
    },
    picker::{
        AvatarCropHost, AvatarCropModalState, AvatarStatePreview, AvatarStatePreviewHost,
        render_avatar_crop_modal, render_avatar_state_bar,
    },
    state::{
        AvatarReadTarget, AvatarRuntime, BotAvatarExpressionState, render_bot_avatar_with_state,
    },
    svg::palette_tint_hex,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotPreset {
    Whale,
    #[default]
    Fox,
    Elephant,
    Penguin,
    Rabbit,
    Bear,
    Owl,
    Lion,
    Turtle,
    Snail,
    Bat,
    Lamb,
}

impl BotPreset {
    pub(crate) const ALL: [Self; 12] = [
        Self::Whale,
        Self::Fox,
        Self::Elephant,
        Self::Penguin,
        Self::Rabbit,
        Self::Bear,
        Self::Owl,
        Self::Lion,
        Self::Turtle,
        Self::Snail,
        Self::Bat,
        Self::Lamb,
    ];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Whale => "whale",
            Self::Fox => "fox",
            Self::Elephant => "elephant",
            Self::Penguin => "penguin",
            Self::Rabbit => "rabbit",
            Self::Bear => "bear",
            Self::Owl => "owl",
            Self::Lion => "lion",
            Self::Turtle => "turtle",
            Self::Snail => "snail",
            Self::Bat => "bat",
            Self::Lamb => "lamb",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw {
            "whale" | "spark" => Self::Whale,
            "elephant" | "anvil" => Self::Elephant,
            "penguin" | "sentinel" => Self::Penguin,
            "rabbit" | "courier" => Self::Rabbit,
            "bear" | "scribe" => Self::Bear,
            "owl" => Self::Owl,
            "lion" | "compass" => Self::Lion,
            "turtle" => Self::Turtle,
            "snail" => Self::Snail,
            "bat" => Self::Bat,
            "lamb" => Self::Lamb,
            _ => Self::Fox,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Whale => t.tr("Whale", "鲸鱼"),
            Self::Fox => t.tr("Fox", "小狐"),
            Self::Elephant => t.tr("Elephant", "大象"),
            Self::Penguin => t.tr("Penguin", "企鹅"),
            Self::Rabbit => t.tr("Rabbit", "兔子"),
            Self::Bear => t.tr("Bear", "小熊"),
            Self::Owl => t.tr("Owl", "猫头鹰"),
            Self::Lion => t.tr("Lion", "狮子"),
            Self::Turtle => t.tr("Turtle", "海龟"),
            Self::Snail => t.tr("Snail", "蜗牛"),
            Self::Bat => t.tr("Bat", "蝙蝠"),
            Self::Lamb => t.tr("Lamb", "小羊"),
        }
    }
}

/// Origami facets (normalized 0..1 triangle lists with opacity) for each of the 12 animals.
fn preset_facets(preset: BotPreset) -> &'static [([(f32, f32); 3], f32)] {
    match preset {
        BotPreset::Fox => &[
            ([(0.16, 0.36), (0.28, 0.12), (0.44, 0.30)], 0.28),
            ([(0.84, 0.36), (0.72, 0.12), (0.56, 0.30)], 0.34),
            ([(0.18, 0.38), (0.50, 0.86), (0.82, 0.38)], 0.22),
            ([(0.34, 0.56), (0.50, 0.86), (0.66, 0.56)], 0.30),
        ],
        BotPreset::Whale => &[
            ([(0.14, 0.56), (0.46, 0.26), (0.76, 0.56)], 0.26),
            ([(0.14, 0.56), (0.76, 0.56), (0.48, 0.78)], 0.32),
            ([(0.70, 0.52), (0.88, 0.26), (0.84, 0.58)], 0.34),
            ([(0.72, 0.56), (0.88, 0.76), (0.62, 0.68)], 0.22),
        ],
        BotPreset::Elephant => &[
            ([(0.12, 0.34), (0.36, 0.20), (0.34, 0.64)], 0.30),
            ([(0.88, 0.34), (0.64, 0.20), (0.66, 0.64)], 0.24),
            ([(0.32, 0.24), (0.68, 0.24), (0.50, 0.74)], 0.28),
            ([(0.44, 0.58), (0.56, 0.58), (0.50, 0.88)], 0.34),
        ],
        BotPreset::Penguin => &[
            ([(0.50, 0.14), (0.24, 0.78), (0.76, 0.78)], 0.28),
            ([(0.50, 0.30), (0.34, 0.78), (0.66, 0.78)], 0.16),
            ([(0.24, 0.44), (0.14, 0.66), (0.32, 0.64)], 0.34),
            ([(0.76, 0.44), (0.86, 0.66), (0.68, 0.64)], 0.34),
        ],
        BotPreset::Rabbit => &[
            ([(0.26, 0.44), (0.30, 0.10), (0.44, 0.40)], 0.32),
            ([(0.74, 0.44), (0.70, 0.10), (0.56, 0.40)], 0.26),
            ([(0.24, 0.46), (0.76, 0.46), (0.50, 0.84)], 0.24),
        ],
        BotPreset::Bear => &[
            ([(0.16, 0.26), (0.32, 0.14), (0.38, 0.34)], 0.34),
            ([(0.84, 0.26), (0.68, 0.14), (0.62, 0.34)], 0.34),
            ([(0.20, 0.36), (0.80, 0.36), (0.50, 0.82)], 0.24),
            ([(0.34, 0.52), (0.66, 0.52), (0.50, 0.76)], 0.30),
        ],
        BotPreset::Owl => &[
            ([(0.18, 0.22), (0.34, 0.14), (0.42, 0.34)], 0.34),
            ([(0.82, 0.22), (0.66, 0.14), (0.58, 0.34)], 0.34),
            ([(0.22, 0.34), (0.50, 0.86), (0.78, 0.34)], 0.24),
            ([(0.42, 0.48), (0.58, 0.48), (0.50, 0.64)], 0.36),
        ],
        BotPreset::Lion => &[
            ([(0.50, 0.12), (0.16, 0.46), (0.84, 0.46)], 0.24),
            ([(0.16, 0.46), (0.50, 0.86), (0.84, 0.46)], 0.30),
            ([(0.28, 0.32), (0.72, 0.32), (0.50, 0.72)], 0.26),
        ],
        BotPreset::Turtle => &[
            ([(0.20, 0.58), (0.50, 0.24), (0.80, 0.58)], 0.32),
            ([(0.24, 0.58), (0.76, 0.58), (0.50, 0.76)], 0.24),
            ([(0.74, 0.48), (0.90, 0.44), (0.82, 0.62)], 0.30),
        ],
        BotPreset::Snail => &[
            ([(0.16, 0.74), (0.84, 0.74), (0.70, 0.54)], 0.24),
            ([(0.24, 0.56), (0.46, 0.24), (0.66, 0.56)], 0.34),
            ([(0.34, 0.56), (0.48, 0.36), (0.58, 0.56)], 0.22),
        ],
        BotPreset::Bat => &[
            ([(0.08, 0.36), (0.36, 0.42), (0.28, 0.72)], 0.34),
            ([(0.92, 0.36), (0.64, 0.42), (0.72, 0.72)], 0.34),
            ([(0.34, 0.26), (0.50, 0.78), (0.66, 0.26)], 0.26),
        ],
        BotPreset::Lamb => &[
            ([(0.14, 0.40), (0.34, 0.28), (0.32, 0.58)], 0.28),
            ([(0.86, 0.40), (0.66, 0.28), (0.68, 0.58)], 0.28),
            ([(0.26, 0.26), (0.74, 0.26), (0.50, 0.82)], 0.24),
            ([(0.36, 0.20), (0.64, 0.20), (0.50, 0.38)], 0.34),
        ],
    }
}

pub(crate) fn render_origami_tile(
    preset: BotPreset,
    palette: BotPalette,
    size_px: f32,
    t: Theme,
) -> Div {
    let (bg, fg) = palette.colors(t);
    let radius = (size_px * 0.28).round();
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(0.20))
        .overflow_hidden()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = px_val(bounds.origin.x);
                    let oy = px_val(bounds.origin.y);
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);
                    for (pts, alpha) in preset_facets(preset) {
                        let mut b = PathBuilder::fill();
                        b.move_to(point(px(ox + w * pts[0].0), px(oy + h * pts[0].1)));
                        b.line_to(point(px(ox + w * pts[1].0), px(oy + h * pts[1].1)));
                        b.line_to(point(px(ox + w * pts[2].0), px(oy + h * pts[2].1)));
                        b.close();
                        if let Ok(path) = b.build() {
                            window.paint_path(path, fg.opacity(*alpha));
                        }
                    }
                },
            )
            .size_full()
            .absolute()
            .top_0()
            .left_0(),
        )
}

pub(crate) fn render_monogram_tile(palette: BotPalette, text: &str, size_px: f32, t: Theme) -> Div {
    let (bg, fg) = palette.colors(t);
    let radius = (size_px * 0.28).round();
    let glyphs: String = text.trim().chars().take(2).collect();
    let label: SharedString = if glyphs.is_empty() {
        "B".into()
    } else {
        glyphs.to_uppercase().into()
    };
    let char_count = label.chars().count();
    let font_scale = if char_count >= 2 { 0.34 } else { 0.42 };
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(0.20))
        .overflow_hidden()
        .child(
            div()
                .text_size(px((size_px * font_scale).round().max(10.0)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(label),
        )
}

/// Renders a Bot avatar (image/pack, monogram, or 12 origami presets) without a corner state badge.
pub(crate) fn render_bot_avatar(
    avatar: &LiveBotAvatar,
    name: &str,
    raster: Option<&Arc<Image>>,
    size_px: f32,
    t: Theme,
) -> Div {
    render_bot_avatar_with_state(avatar, name, raster, None, size_px, t)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        crop::{apply_crop_and_resize, compute_crop_rect},
        picker::CROP_STAGE_EDGE,
        state::{
            BotExpressionTracker, DONE_FLOURISH_MS, resolve_pack_state_file, state_avatar_cache_key,
        },
        svg::{apply_svg_tint, rasterize_safe_svg},
        *,
    };
    use crate::base64::encode_base64;

    fn decode_avatar_data_url(data: &str) -> Option<Arc<Image>> {
        decode_avatar_data_url_with_options(data, None, None)
    }

    const TINY_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const SAFE_SVG_XML: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="24" fill="currentColor"/></svg>"#;

    #[test]
    fn all_twelve_presets_roundtrip_and_map_legacy_ids() {
        assert_eq!(BotPreset::ALL.len(), 12);
        for preset in BotPreset::ALL {
            assert_eq!(BotPreset::from_wire(preset.as_wire()), preset);
            assert!(!preset_facets(preset).is_empty());
        }
        assert_eq!(BotPreset::from_wire("architect"), BotPreset::Fox);
        assert_eq!(BotPreset::from_wire("sentinel"), BotPreset::Penguin);
        assert_eq!(BotPreset::from_wire("spark"), BotPreset::Whale);
    }

    #[test]
    fn decode_avatar_accepts_png_and_safe_svg_and_rejects_unsafe_svg() {
        assert!(decode_avatar_data_url(TINY_PNG).is_some());
        assert!(decode_avatar_data_url("https://example.invalid/a.png").is_none());

        let safe_svg_url = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(SAFE_SVG_XML.as_bytes())
        );
        assert!(decode_avatar_data_url(&safe_svg_url).is_some());
        assert!(
            decode_avatar_data_url_with_options(&safe_svg_url, None, Some("#3366ff")).is_some()
        );
        assert!(apply_svg_tint(SAFE_SVG_XML, "#3366ff").contains("#3366ff"));

        for bad in [
            "<svg></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect onload=\"x()\" width=\"8\" height=\"8\"/></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><foreignObject><body>x</body></foreignObject></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><image href=\"https://evil.example/a.png\"/></svg>",
            "<!DOCTYPE svg><svg><circle r=\"4\"/></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><animate attributeName=\"x\" to=\"10\"/></svg>",
        ] {
            let url = format!(
                "data:image/svg+xml;base64,{}",
                encode_base64(bad.as_bytes())
            );
            assert!(
                decode_avatar_data_url(&url).is_none(),
                "expected unsafe SVG to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn crop_framing_and_upload_compression_work_for_raster_and_svg() {
        let mut crop = AvatarCrop::default();
        assert!(crop.is_valid());
        assert!(crop.is_identity());
        crop.zoom(1.0);
        crop.pan(25.0, -10.0);
        assert_eq!(
            crop,
            AvatarCrop {
                x: 25.0,
                y: -10.0,
                scale: 2.0
            }
        );
        assert_eq!(crop.to_json()["scale"], 2.0);

        let rect = compute_crop_rect(
            400,
            200,
            AvatarCrop {
                x: 0.0,
                y: 0.0,
                scale: 2.0,
            },
        )
        .expect("crop rect");
        assert_eq!(rect, (150, 50, 100, 100));

        let img = image::DynamicImage::ImageRgba8(
            rasterize_safe_svg(SAFE_SVG_XML.as_bytes(), 128, Some("#cc5500")).expect("svg raster"),
        );
        let zoomed_in = apply_crop_and_resize(
            &img,
            AvatarCrop {
                x: 10.0,
                y: -10.0,
                scale: 1.5,
            },
            96,
        )
        .expect("zoom in");
        assert_eq!((zoomed_in.width(), zoomed_in.height()), (96, 96));

        let zoomed_out = apply_crop_and_resize(
            &img,
            AvatarCrop {
                x: 0.0,
                y: 0.0,
                scale: 0.75,
            },
            96,
        )
        .expect("zoom out");
        assert_eq!((zoomed_out.width(), zoomed_out.height()), (96, 96));

        let dir = tempfile::tempdir().expect("tempdir");
        let svg_path = dir.path().join("avatar.svg");
        std::fs::write(&svg_path, SAFE_SVG_XML).expect("write svg");
        let (mime, b64) = compress_avatar_file_with_crop(
            &svg_path,
            AvatarCrop {
                x: 5.0,
                y: -5.0,
                scale: 1.25,
            },
        )
        .expect("compress svg with crop");
        assert!(mime == "image/png" || mime == "image/jpeg");
        assert!(!b64.is_empty());
    }

    #[test]
    fn expression_tracker_handles_five_states_and_done_flourish() {
        let mut tracker = BotExpressionTracker::default();
        assert_eq!(
            tracker.observe("bot-1", "idle", 1_000),
            BotAvatarExpressionState::Idle
        );
        assert_eq!(
            tracker.observe("bot-1", "running", 2_000),
            BotAvatarExpressionState::Working
        );
        assert_eq!(
            tracker.observe("bot-1", "idle", 3_000),
            BotAvatarExpressionState::Done
        );
        assert_eq!(
            tracker.state_for("bot-1", "idle", 4_500),
            BotAvatarExpressionState::Done
        );
        assert_eq!(
            tracker.observe("bot-1", "idle", 3_000 + DONE_FLOURISH_MS),
            BotAvatarExpressionState::Idle
        );
        assert_eq!(
            tracker.observe("bot-1", "needs_you", 6_000),
            BotAvatarExpressionState::Needs
        );
        assert_eq!(
            tracker.observe("bot-1", "paused", 7_000),
            BotAvatarExpressionState::Paused
        );

        let files = BTreeMap::from([
            ("idle".to_owned(), "avatar-idle.svg".to_owned()),
            ("working".to_owned(), "avatar-working.svg".to_owned()),
        ]);
        assert_eq!(
            resolve_pack_state_file(
                &files,
                Some("avatar-idle.svg"),
                BotAvatarExpressionState::Working
            ),
            Some("avatar-working.svg")
        );
        assert_eq!(
            resolve_pack_state_file(
                &files,
                Some("avatar-idle.svg"),
                BotAvatarExpressionState::Paused
            ),
            Some("avatar-idle.svg")
        );
        assert_eq!(
            state_avatar_cache_key(
                "bot-1:pack",
                BotAvatarExpressionState::Working,
                Some("avatar-working.svg")
            ),
            "bot-1:pack:working:avatar-working.svg"
        );
    }

    #[test]
    fn crop_modal_drag_zoom_geometry_and_preview_loader_match_crop_math() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svg_path = dir.path().join("hero.svg");
        std::fs::write(&svg_path, SAFE_SVG_XML).expect("write svg");

        let mut modal = AvatarCropModalState::open("bot-1".into(), svg_path.clone());
        assert!(modal.loading);
        assert!(!modal.can_confirm());

        let loaded = load_crop_preview_image(&svg_path);
        assert!(loaded.is_ok());
        modal.apply_loaded_preview(loaded);
        assert!(!modal.loading);
        assert!(modal.can_confirm());
        assert_eq!(modal.zoom_percent(), 100);

        // Simulate 400x200 landscape source at 200% zoom inside a 220px viewport.
        modal.source_dims = Some((400, 200));
        assert!(modal.set_scale(2.0));
        let (disp_w, disp_h, left, top) = modal.preview_geometry(CROP_STAGE_EDGE);
        assert!((disp_w - 880.0).abs() < 0.01);
        assert!((disp_h - 440.0).abs() < 0.01);
        assert!((left - -330.0).abs() < 0.01);
        assert!((top - -110.0).abs() < 0.01);

        // Drag right by 55px (25% of 220px stage) and up by 22px (-10% of stage).
        modal.begin_drag(point(px(100.0), px(100.0)));
        assert!(modal.update_drag(point(px(155.0), px(78.0)), CROP_STAGE_EDGE));
        assert!((modal.crop.x - 25.0).abs() < 0.01);
        assert!((modal.crop.y - -10.0).abs() < 0.01);
        assert!(modal.end_drag());
        assert!(!modal.end_drag());

        // Step zoom clamps cleanly and reset restores identity.
        assert!(modal.step_zoom(true));
        modal.reset();
        assert!(modal.crop.is_identity());

        // Unsafe SVG preview fails closed.
        let bad_path = dir.path().join("bad.svg");
        std::fs::write(
            &bad_path,
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>x()</script></svg>",
        )
        .expect("write bad svg");
        assert!(load_crop_preview_image(&bad_path).is_err());
    }

    #[test]
    fn avatar_runtime_coordinates_concurrent_multi_state_reads_and_fallbacks() {
        let light_theme = Theme {
            dark: false,
            zh: false,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let dark_theme = Theme {
            dark: true,
            ..light_theme
        };
        let avatar = LiveBotAvatar {
            kind: "pack".into(),
            palette: "fox".into(),
            pack_id: Some("linecraft".into()),
            avatar_id: Some("fox".into()),
            is_image: true,
            ..Default::default()
        };

        let mut rt = AvatarRuntime::default();
        let (st, next_ms) = rt.sync_bot_status("bot-1", "running", 1_000);
        assert_eq!(st, BotAvatarExpressionState::Working);
        assert_eq!(next_ms, None);

        let (st_done, done_ms) = rt.sync_bot_status("bot-1", "idle", 2_000);
        assert_eq!(st_done, BotAvatarExpressionState::Done);
        assert_eq!(done_ms, Some(DONE_FLOURISH_MS));

        // Plan concurrent idle + working reads, deduplicating repeated requests.
        let idle_plan = rt
            .plan_read(
                AvatarReadTarget {
                    bot_id: "bot-1",
                    avatar: &avatar,
                    mode: Some("tinted"),
                    state: BotAvatarExpressionState::Idle,
                    resolved_file: Some("avatar-idle.svg"),
                    crop: None,
                },
                light_theme,
            )
            .expect("idle plan");
        assert_eq!(idle_plan.payload["action"], "readAvatar");
        assert_eq!(idle_plan.payload["state"], "idle");
        assert_eq!(idle_plan.payload["file"], "avatar-idle.svg");
        assert!(idle_plan.tint_hex.is_some());
        assert!(idle_plan.cache_key.ends_with(":light"));
        let idle_key = idle_plan.cache_key.clone();
        rt.track_read(10, 1, idle_plan);

        // Duplicate idle read while in-flight is skipped.
        assert!(
            rt.plan_read(
                AvatarReadTarget {
                    bot_id: "bot-1",
                    avatar: &avatar,
                    mode: Some("tinted"),
                    state: BotAvatarExpressionState::Idle,
                    resolved_file: Some("avatar-idle.svg"),
                    crop: None,
                },
                light_theme,
            )
            .is_none()
        );

        // Concurrent working read in dark theme gets distinct cache key and is allowed.
        let working_plan = rt
            .plan_read(
                AvatarReadTarget {
                    bot_id: "bot-1",
                    avatar: &avatar,
                    mode: Some("tinted"),
                    state: BotAvatarExpressionState::Working,
                    resolved_file: Some("avatar-working.svg"),
                    crop: None,
                },
                dark_theme,
            )
            .expect("working plan");
        assert!(working_plan.cache_key.ends_with(":dark"));
        let working_key = working_plan.cache_key.clone();
        rt.track_read(11, 1, working_plan);

        // Response routing only consumes matching (row_id, token).
        assert!(rt.take_read_response(2, 10).is_none());
        let pending_idle = rt.take_read_response(1, 10).expect("take idle");
        assert_eq!(pending_idle.cache_key, idle_key);
        let decoded_img = decode_avatar_data_url(TINY_PNG).expect("tiny png");
        rt.record_decoded(idle_key.clone(), Some(decoded_img));

        // While working asset is still loading, lookup falls back cleanly to idle image.
        assert!(rt.cached_image_for(&working_key, Some(&idle_key)).is_some());

        // Preview override takes precedence for inspector view.
        rt.preview_state = Some(BotAvatarExpressionState::Paused);
        assert_eq!(
            rt.effective_expression("bot-1", "idle", true, 2_500),
            BotAvatarExpressionState::Paused
        );
        assert_eq!(
            rt.effective_expression("bot-1", "idle", false, 2_500),
            BotAvatarExpressionState::Done
        );

        // Invalidate drops bot images; disconnect clears pending/modal/preview.
        rt.invalidate_bot("bot-1");
        assert!(rt.cached_image_for(&idle_key, None).is_none());
        rt.clear_on_disconnect();
        assert!(rt.pending_reads.is_empty());
        assert!(rt.preview_state.is_none());
    }
}
