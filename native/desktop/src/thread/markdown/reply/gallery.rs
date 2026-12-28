//! `ui gallery` card: pictures side by side at one height per row, uncropped
//! with subtle frame rings, transparency checkerboard, framed stages for extreme
//! aspect ratios, readable per-image captions, and lightbox integration.
//! Upstream reference:
//! - src/shared/reply-cards/gallery.ts
//! - src/renderer/src/features/session/reply-cards/gallery.tsx
//! - src/renderer/src/styles/session/reply-cards-more.css

use std::{ops::Range, sync::Arc};

use gpui::{
    Bounds, Context, Div, Hsla, MouseButton, ObjectFit, Role, SharedString, StyledImage as _,
    canvas, div, fill, img, point, prelude::*, px, relative, size,
};
use gpui_component::tooltip::Tooltip;

use super::{Action, MarkdownRenderCtx, SelectableId, View, info, media};
use crate::{
    Workbench,
    reply_cards::ReplyCard,
    thread::images::{Picture, ThumbState},
    ui::{Theme, col, icon, row, test_target, text_medium},
};

const GAP: f32 = 14.0;
const ROW_GAP: f32 = 16.0;
const PER_ROW: usize = 4;
/// The aspect ratio a picture is given until its own dimensions are known.
const GUESS: f32 = 4.0 / 3.0;
/// Minimum column width so captions stay readable instead of collapsing.
const MIN_COL_WIDE: f32 = 180.0;
/// Minimum column width in enlarged mode so landscape grids grow wider too.
const MIN_COL_LARGE: f32 = 260.0;
/// Bounds for a tile's outer frame aspect so tall portraits and wide banners
/// never crush captions or become unreadable slivers.
const MIN_BOX_ASPECT: f32 = 0.68;
const MIN_PORTRAIT_BOX_ASPECT: f32 = 0.76;
const MAX_BOX_ASPECT: f32 = 2.4;
/// Ratios below this count as portrait so a row of tall screenshots gets extra room.
const PORTRAIT_CUTOFF: f32 = 0.85;
/// Captions up to this length without a separate detail cell read as medium labels.
const SHORT_CAPTION_LIMIT: usize = 28;
/// Inner card width below which the card switches to narrow layout (matching upstream 480 - 40).
const NARROW_INNER: f32 = 440.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GalleryItem {
    pub(super) path: String,
    pub(super) caption: String,
    pub(super) detail: String,
}

/// Reads the file path or URL from a `ui gallery` row's first cell. Unwraps
/// Markdown image/link syntax (`![alt](path)`, `[label](<path with spaces>)`)
/// and inline-code backticks while keeping literal parentheses in bare paths intact.
pub(super) fn gallery_path_of(cell: &str) -> String {
    let trimmed = cell.trim();
    if let Some(dest) = unwrap_markdown_link(trimmed) {
        return dest.trim().to_owned();
    }
    trimmed.replace('`', "").trim().to_owned()
}

fn unwrap_markdown_link(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('!').unwrap_or(text);
    let rest = rest.strip_prefix('[')?;
    let close_bracket = rest.find(']')?;
    let after_label = &rest[close_bracket + 1..];
    let inner = after_label.strip_prefix('(')?.strip_suffix(')')?;
    if let Some(bracketed) = inner.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        if !bracketed.is_empty() && !bracketed.contains(['>', '\n']) {
            return Some(bracketed);
        }
        return None;
    }
    if inner.is_empty() {
        return None;
    }
    let split = inner.find(char::is_whitespace).unwrap_or(inner.len());
    let dest = &inner[..split];
    if dest.is_empty() || dest.contains(')') {
        return None;
    }
    let trailing = inner[split..].trim();
    if trailing.is_empty() {
        return Some(dest);
    }
    let valid_title = (trailing.starts_with('"')
        && trailing.ends_with('"')
        && trailing.len() >= 2
        && !trailing[1..trailing.len() - 1].contains('"'))
        || (trailing.starts_with('\'')
            && trailing.ends_with('\'')
            && trailing.len() >= 2
            && !trailing[1..trailing.len() - 1].contains('\''));
    valid_title.then_some(dest)
}

/// Extracts gallery picture entries from a `ui gallery` card, skipping rows without a path.
pub(super) fn gallery_items_of(card: &ReplyCard) -> Vec<GalleryItem> {
    if card.kind != "gallery" {
        return Vec::new();
    }
    let mut items = Vec::new();
    for row in &card.rows {
        let path = gallery_path_of(row.first().map_or("", String::as_str));
        if path.is_empty() {
            continue;
        }
        let caption = row.get(1).map_or("", String::as_str).trim().to_owned();
        let detail = row
            .get(2..)
            .unwrap_or_default()
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        items.push(GalleryItem {
            path,
            caption,
            detail,
        });
    }
    if items.is_empty() {
        for raw in card.images() {
            let path = gallery_path_of(raw);
            if !path.is_empty() {
                items.push(GalleryItem {
                    path,
                    caption: String::new(),
                    detail: String::new(),
                });
            }
        }
    }
    items
}

pub(super) fn image_paths(card: &ReplyCard) -> Vec<String> {
    gallery_items_of(card)
        .into_iter()
        .map(|item| item.path)
        .collect()
}

pub(super) fn item_count(card: &ReplyCard) -> usize {
    gallery_items_of(card).len()
}

fn is_http_url(path: &str) -> bool {
    path.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || path
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

fn clamp_box_aspect(actual: f32, min_box: f32) -> f32 {
    actual.clamp(min_box, MAX_BOX_ASPECT)
}

#[derive(Clone, Debug, PartialEq)]
struct TileLayout {
    index: usize,
    width: f32,
    height: f32,
    actual_aspect: f32,
    framed_stage: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct RowLayout {
    tiles: Vec<TileLayout>,
    waiting: Vec<(f32, f32)>,
    slides: bool,
    all_portrait: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct GalleryLayout {
    narrow: bool,
    gap: f32,
    row_gap: f32,
    rows: Vec<RowLayout>,
}

fn compute_layout(
    aspects: &[Option<f32>],
    done: bool,
    width: f32,
    scale: f32,
    large: bool,
) -> GalleryLayout {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let avail_px = if width.is_finite() && width > 64.0 {
        width
    } else {
        520.0
    };
    let w_u = (avail_px / s).max(120.0);
    let narrow = !large && w_u < NARROW_INNER;
    let waiting = if done {
        0
    } else {
        3usize.saturating_sub(aspects.len())
    };
    let min_col = if large { MIN_COL_LARGE } else { MIN_COL_WIDE };
    let per_row = if narrow {
        PER_ROW
    } else {
        (((w_u + GAP) / (min_col + GAP)).floor() as usize).clamp(1, PER_ROW)
    };

    let mut row_ranges: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    while start < aspects.len() {
        let end = (start + per_row).min(aspects.len());
        row_ranges.push(start..end);
        start = end;
    }
    if row_ranges.is_empty() && waiting > 0 {
        row_ranges.push(0..0);
    }

    let gap_px = (GAP * s).round();
    let row_gap_px = (ROW_GAP * s).round();
    let row_count = row_ranges.len();
    let mut rows = Vec::with_capacity(row_count);

    for (r_ix, range) in row_ranges.into_iter().enumerate() {
        let extra = if r_ix + 1 == row_count { waiting } else { 0 };
        let all_portrait = !range.is_empty()
            && extra == 0
            && range
                .clone()
                .all(|i| aspects[i].is_some_and(|a| a > 0.0 && a < PORTRAIT_CUTOFF));
        let min_box = if all_portrait {
            MIN_PORTRAIT_BOX_ASPECT
        } else {
            MIN_BOX_ASPECT
        };
        let highest = if large {
            if all_portrait { 580.0 } else { 440.0 }
        } else if narrow {
            if all_portrait { 280.0 } else { 204.0 }
        } else if all_portrait {
            420.0
        } else {
            280.0
        };

        let mut item_specs = Vec::with_capacity(range.len());
        let mut sum = extra as f32 * GUESS;
        let mut min_row_box = if extra > 0 { GUESS } else { MAX_BOX_ASPECT };
        for idx in range {
            let known = aspects[idx].filter(|a| a.is_finite() && *a > 0.0);
            let actual = known.unwrap_or(GUESS);
            let box_a = clamp_box_aspect(actual, min_box);
            let framed_stage = known.is_some() && (actual - box_a).abs() > 0.04;
            sum += box_a;
            min_row_box = min_row_box.min(box_a);
            item_specs.push((idx, actual, box_a, framed_stage));
        }

        let count = item_specs.len() + extra;
        let gaps_u = GAP * count.saturating_sub(1) as f32;
        let natural_height = if sum > 0.0 {
            ((w_u - gaps_u) / sum).max(0.0)
        } else {
            highest
        };
        let slides =
            narrow && count > 1 && (natural_height < 140.0 || min_row_box * natural_height < 156.0);

        let mut tiles = Vec::with_capacity(item_specs.len());
        let mut wait_tiles = Vec::with_capacity(extra);

        if slides {
            let slide_h = if all_portrait { 260.0 } else { 200.0 };
            let max_slide_w = (w_u * 0.86).floor().max(200.0);
            for (idx, actual, box_a, framed_stage) in item_specs {
                let tw_u = (box_a * slide_h).round().clamp(196.0, max_slide_w);
                let th_u = (tw_u / box_a).round().max(48.0);
                tiles.push(TileLayout {
                    index: idx,
                    width: (tw_u * s).round(),
                    height: (th_u * s).round(),
                    actual_aspect: actual,
                    framed_stage,
                });
            }
            for _ in 0..extra {
                let tw_u = (GUESS * slide_h).round().clamp(196.0, max_slide_w);
                let th_u = (tw_u / GUESS).round().max(150.0);
                wait_tiles.push(((tw_u * s).round(), (th_u * s).round()));
            }
        } else {
            let gaps_px = gap_px * count.saturating_sub(1) as f32;
            let fills_width = sum > 0.0 && natural_height < highest;
            let row_h_f = natural_height.min(highest).max(48.0) * s;
            let row_h_px = row_h_f.round().max(48.0);
            let wait_h_px = if item_specs.is_empty() {
                (150.0 * s).round()
            } else {
                row_h_px
            };
            let max_content_w = (avail_px - gaps_px).floor().max(32.0);
            // When the row is width-constrained, distribute widths proportionally to fill
            // `max_content_w` cleanly so right edges align with the card padding.
            let target_total = if fills_width {
                max_content_w
            } else {
                (sum * row_h_f).round().min(max_content_w)
            };
            let total_parts = item_specs.len() + extra;
            let mut used_w = 0.0_f32;
            let mut part_ix = 0usize;
            for (idx, actual, box_a, framed_stage) in item_specs {
                part_ix += 1;
                let tw_px = if part_ix == total_parts {
                    (target_total - used_w).max(24.0)
                } else {
                    (target_total * (box_a / sum)).round().max(24.0)
                };
                used_w += tw_px;
                tiles.push(TileLayout {
                    index: idx,
                    width: tw_px,
                    height: row_h_px,
                    actual_aspect: actual,
                    framed_stage,
                });
            }
            for _ in 0..extra {
                part_ix += 1;
                let tw_px = if part_ix == total_parts {
                    (target_total - used_w).max(24.0)
                } else {
                    (target_total * (GUESS / sum)).round().max(24.0)
                };
                used_w += tw_px;
                wait_tiles.push((tw_px, wait_h_px));
            }
        }

        rows.push(RowLayout {
            tiles,
            waiting: wait_tiles,
            slides,
            all_portrait,
        });
    }

    GalleryLayout {
        narrow,
        gap: gap_px,
        row_gap: row_gap_px,
        rows,
    }
}

fn rounded_row_inset(y: f32, height: f32, radius: f32) -> f32 {
    if radius <= 0.0 {
        return 0.0;
    }
    let dy = if y < radius {
        radius - y
    } else if y > height - radius {
        y - (height - radius)
    } else {
        return 0.0;
    };
    if dy >= radius {
        radius
    } else {
        radius - (radius * radius - dy * dy).sqrt()
    }
}

fn checkerboard_layer(color: Hsla, radius: f32) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    if !bounds.intersects(&window.content_mask().bounds) {
                        return;
                    }
                    let cell = 8.0_f32;
                    let w = bounds.size.width.as_f32();
                    let h = bounds.size.height.as_f32();
                    if w <= 2.0 || h <= 2.0 {
                        return;
                    }
                    let r = (radius - 0.5).clamp(0.0, (w * 0.5).min(h * 0.5));
                    let cols = (w / cell).ceil() as usize;
                    let rows = (h / cell).ceil() as usize;
                    if cols.saturating_mul(rows) > 16_384 {
                        return;
                    }
                    for row_ix in 0..rows {
                        let y0 = row_ix as f32 * cell;
                        let y1 = (y0 + cell).min(h);
                        let near_v_edge = y0 < r || y1 > h - r;
                        for col_ix in (row_ix % 2..cols).step_by(2) {
                            let x0 = col_ix as f32 * cell;
                            let x1 = (x0 + cell).min(w);
                            let in_corner = near_v_edge && (x0 < r || x1 > w - r);
                            if !in_corner {
                                let rect = Bounds::new(
                                    point(bounds.left() + px(x0), bounds.top() + px(y0)),
                                    size(px(x1 - x0), px(y1 - y0)),
                                );
                                window.paint_quad(fill(rect, color));
                                continue;
                            }
                            // Clip corner cells by 1 px scanlines against the rounded arc.
                            let mut sy = y0.floor();
                            while sy < y1 {
                                let sy0 = sy.max(y0);
                                let sy1 = (sy + 1.0).min(y1);
                                let mid_y = (sy0 + sy1) * 0.5;
                                let inset = rounded_row_inset(mid_y, h, r);
                                let cx0 = x0.max(inset);
                                let cx1 = x1.min(w - inset);
                                if cx1 > cx0 {
                                    let rect = Bounds::new(
                                        point(bounds.left() + px(cx0), bounds.top() + px(sy0)),
                                        size(px(cx1 - cx0), px(sy1 - sy0)),
                                    );
                                    window.paint_quad(fill(rect, color));
                                }
                                sy += 1.0;
                            }
                        }
                    }
                },
            )
            .size_full(),
        )
}

fn frame_ring(radius: f32, group_name: SharedString, t: Theme) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_1()
        .border_color(t.c("border-subtle"))
        .group_hover(group_name, |s| s.border_color(t.c("border-default")))
}

fn fitted_stage_size(tile_w: f32, tile_h: f32, pad: f32, actual_aspect: f32) -> (f32, f32) {
    let avail_w = (tile_w - pad * 2.0).max(16.0);
    let avail_h = (tile_h - pad * 2.0).max(16.0);
    let aspect = if actual_aspect.is_finite() && actual_aspect > 0.0 {
        actual_aspect
    } else {
        GUESS
    };
    if avail_w / avail_h > aspect {
        (
            (avail_h * aspect).round().max(8.0),
            avail_h.round().max(8.0),
        )
    } else {
        (
            avail_w.round().max(8.0),
            (avail_w / aspect).round().max(8.0),
        )
    }
}

pub(super) fn render(
    card: &ReplyCard,
    v: &View<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    node: SelectableId,
    large: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    let s = t.ui_scale();
    let items = gallery_items_of(card);

    if items.is_empty() && card.done {
        return div()
            .text_size(px(12.5 * s))
            .text_color(t.c("text-secondary"))
            .child(t.tr("No local image to preview.", "没有可预览的本地图片。"));
    }

    // Resolve local pictures once so lightbox stepping matches gallery order.
    let mut local_entries: Vec<Option<(Picture, usize)>> = Vec::with_capacity(items.len());
    let mut lightbox_vec: Vec<Picture> = Vec::new();
    let mut aspects: Vec<Option<f32>> = Vec::with_capacity(items.len());

    for item in &items {
        if is_http_url(&item.path) {
            local_entries.push(None);
            aspects.push(None);
            continue;
        }
        if let Some((written, _)) = media::local_image_written(&item.path) {
            let picture = Picture::file(written);
            let aspect = ctx
                .images
                .and_then(|cache| match cache.thumb_state(&picture, t) {
                    ThumbState::Ready {
                        dimensions: (w, h), ..
                    } if w > 0 && h > 0 => Some(w as f32 / h as f32),
                    _ => None,
                });
            let local_idx = lightbox_vec.len();
            lightbox_vec.push(picture.clone());
            local_entries.push(Some((picture, local_idx)));
            aspects.push(aspect);
        } else {
            local_entries.push(None);
            aspects.push(None);
        }
    }
    let lightbox_pictures: Arc<[Picture]> = lightbox_vec.into();
    let layout = compute_layout(&aspects, card.done, v.width, s, large);

    let mut container = col().w_full().min_w_0().gap(px(layout.row_gap));
    for (r_ix, row_layout) in layout.rows.iter().enumerate() {
        let mut line = row().items_start().gap(px(layout.gap));
        for tile in &row_layout.tiles {
            let item = &items[tile.index];
            let figure = render_figure(
                tile,
                item,
                local_entries[tile.index].as_ref(),
                &lightbox_pictures,
                v,
                ctx,
                node,
                cx,
            );
            line = line.child(figure);
        }
        for (w_ix, &(w, h)) in row_layout.waiting.iter().enumerate() {
            let wait_key = ((v.target.id as u64) << 12) | ((r_ix as u64) << 6) | (w_ix as u64);
            line = line.child(
                col().flex_none().w(px(w)).child(
                    div()
                        .w(px(w))
                        .h(px(h))
                        .rounded(px(10.0 * s))
                        .overflow_hidden()
                        .child(info::wait_bar(("rc-gallery-wait", wait_key), None, h, t)),
                ),
            );
        }
        if row_layout.slides {
            let pad = if layout.narrow { 16.0 } else { 20.0 } * s;
            let scroll = div()
                .id((
                    "rc-gallery-slide",
                    ((v.target.id as u64) << 6) | (r_ix as u64),
                ))
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .child(line.pr(px(pad)));
            container = container.child(scroll);
        } else {
            container = container.child(line.w_full().min_w_0());
        }
    }
    container
}

#[allow(clippy::too_many_arguments)]
fn render_figure(
    tile: &TileLayout,
    item: &GalleryItem,
    local: Option<&(Picture, usize)>,
    lightbox_pictures: &Arc<[Picture]>,
    v: &View<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    node: SelectableId,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    let s = t.ui_scale();
    let radius = (10.0 * s).round();
    let picture_box = render_picture(
        tile,
        item,
        local,
        lightbox_pictures,
        radius,
        v,
        ctx,
        node,
        cx,
    );

    let mut figure = col()
        .flex_none()
        .w(px(tile.width))
        .min_w_0()
        .child(picture_box);

    if !item.caption.is_empty() || !item.detail.is_empty() {
        let mut caption_box = col()
            .w_full()
            .min_w_0()
            .mt(px(9.0 * s))
            .text_size(px(12.5 * s))
            .line_height(px(18.0 * s));
        if !item.caption.is_empty() {
            let emphasize =
                !item.detail.is_empty() || item.caption.chars().count() <= SHORT_CAPTION_LIMIT;
            let weight = emphasize.then(|| text_medium(&item.caption));
            caption_box = caption_box.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(t.c("text-primary"))
                    .child(info::inline_weighted(&item.caption, weight, t)),
            );
        }
        if !item.detail.is_empty() {
            caption_box = caption_box.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(t.c("text-secondary"))
                    .child(info::inline(&item.detail, t)),
            );
        }
        figure = figure.child(caption_box);
    }

    figure
}

#[allow(clippy::too_many_arguments)]
fn render_picture(
    tile: &TileLayout,
    item: &GalleryItem,
    local: Option<&(Picture, usize)>,
    lightbox_pictures: &Arc<[Picture]>,
    radius: f32,
    v: &View<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    node: SelectableId,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    let s = t.ui_scale();
    let group_name: SharedString = format!("rc-pic-{}-{}", v.target.id, tile.index).into();
    let box_base = || {
        div()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(tile.width))
            .h(px(tile.height))
            .rounded(px(radius))
            .overflow_hidden()
            .bg(t.c("bg-subtle"))
    };

    if is_http_url(&item.path) {
        let display = if item.caption.is_empty() {
            item.path.clone()
        } else {
            item.caption.clone()
        };
        let url = item.path.clone();
        let tip = SharedString::from(item.path.clone());
        let target = v.target;
        return div().child(
            box_base()
                .id((
                    "rc-gallery-link",
                    ((v.target.id as u64) << 10) | (tile.index as u64),
                ))
                .group(group_name.clone())
                .px(px(12.0 * s))
                .role(Role::Button)
                .aria_label(display.clone())
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|st| st.bg(t.c("bg-hover")))
                .focus_visible(|st| st.border_2().border_color(t.c("focus-ring-color")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if ev.click_count() <= 1 {
                        target.apply(&Action::Link(url.clone()), this, window, cx);
                    }
                }))
                .child(
                    div()
                        .max_w(relative(0.92))
                        .truncate()
                        .text_size(px(12.0 * s))
                        .text_color(t.c("link"))
                        .child(display),
                )
                .child(frame_ring(radius, group_name, t)),
        );
    }

    let name = basename(&item.path).to_owned();
    let Some((picture, local_idx)) = local else {
        let tip = SharedString::from(item.path.clone());
        return div().child(
            box_base()
                .id((
                    "rc-gallery-invalid",
                    ((v.target.id as u64) << 10) | (tile.index as u64),
                ))
                .group(group_name.clone())
                .gap(px(6.0 * s))
                .px(px(10.0 * s))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(icon("ImageNotFound01Icon", 18.0 * s, t.c("text-tertiary")))
                .child(
                    div()
                        .max_w(relative(0.9))
                        .truncate()
                        .text_size(px(12.0 * s))
                        .text_color(t.c("text-tertiary"))
                        .child(name),
                )
                .child(frame_ring(radius, group_name, t)),
        );
    };

    let target_id: SharedString = format!(
        "thread-image-{}-{}-{}-{}",
        ctx.session_ix, node.msg_ix, node.seg_ix, local_idx
    )
    .into();

    let Some(cache) = ctx.images else {
        let tip = SharedString::from(item.path.clone());
        return div().child(
            test_target(box_base(), &target_id)
                .id(target_id)
                .group(group_name.clone())
                .gap(px(6.0 * s))
                .px(px(10.0 * s))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(icon("ImageNotFound01Icon", 18.0 * s, t.c("text-tertiary")))
                .child(
                    div()
                        .max_w(relative(0.9))
                        .truncate()
                        .text_size(px(12.0 * s))
                        .text_color(t.c("text-tertiary"))
                        .child(name),
                )
                .child(frame_ring(radius, group_name, t)),
        );
    };

    let session = ctx.session_ix;
    match cache.thumb_state(picture, t) {
        ThumbState::Ready { thumb, .. } => {
            let label = if item.caption.is_empty() {
                name.clone()
            } else {
                item.caption.clone()
            };
            let tip = SharedString::from(if t.zh {
                format!("查看大图：{label}")
            } else {
                format!("Open image: {label}")
            });
            let pictures = lightbox_pictures.clone();
            let open_index = *local_idx;
            let checker = t.c("checker");

            let mut cell = test_target(box_base(), &target_id)
                .id(target_id)
                .group(group_name.clone())
                .role(Role::Button)
                .aria_label(tip.clone())
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .active(|st| st.opacity(0.85))
                .focus_visible(|st| st.border_2().border_color(t.c("focus-ring-color")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |app, ev: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if ev.click_count() <= 1 {
                        app.open_thread_gallery(session, pictures.clone(), open_index, window, cx);
                    }
                }));

            if tile.framed_stage {
                let stage_pad = (8.0 * s).round();
                let inner_r = (6.0 * s).round();
                let (inner_w, inner_h) =
                    fitted_stage_size(tile.width, tile.height, stage_pad, tile.actual_aspect);
                cell = cell.child(
                    div()
                        .relative()
                        .w(px(inner_w))
                        .h(px(inner_h))
                        .rounded(px(inner_r))
                        .overflow_hidden()
                        .child(checkerboard_layer(checker, inner_r))
                        .child(
                            img(thumb)
                                .size_full()
                                .rounded(px(inner_r))
                                .object_fit(ObjectFit::Contain),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(inner_r))
                                .border_1()
                                .border_color(t.c("border-subtle")),
                        ),
                );
            } else {
                cell = cell.child(checkerboard_layer(checker, radius)).child(
                    img(thumb)
                        .size_full()
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Contain),
                );
            }

            div().child(cell.child(frame_ring(radius, group_name, t)))
        }
        ThumbState::Loading { can_enqueue } => {
            let wait_key = ((v.target.id as u64) << 10) | (tile.index as u64);
            let mut cell = test_target(box_base(), &target_id)
                .id(target_id)
                .group(group_name.clone())
                .child(info::wait_bar(
                    ("rc-gallery-load", wait_key),
                    None,
                    tile.height,
                    t,
                ));
            if can_enqueue {
                let view = cx.weak_entity();
                let picture = picture.clone();
                cell = cell.child(
                    canvas(
                        move |bounds, window, cx| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                cx.defer(move |cx| {
                                    let _ = view.update(cx, |app, cx| {
                                        app.request_thread_image(session, picture, false, cx)
                                    });
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );
            }
            let tip = SharedString::from(t.tr("Loading image…", "正在加载图片…"));
            div().child(
                cell.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(frame_ring(radius, group_name, t)),
            )
        }
        ThumbState::Missing(reason) | ThumbState::Failed(reason) => {
            let failed = matches!(cache.thumb_state(picture, t), ThumbState::Failed(_));
            let glyph = if failed {
                "AlertCircleIcon"
            } else {
                "ImageNotFound01Icon"
            };
            let glyph_color = if failed {
                t.c("danger")
            } else {
                t.c("text-tertiary")
            };
            let tip = SharedString::from(format!(
                "{reason} · {} ({})",
                item.path,
                t.tr("Click to retry", "点击重试")
            ));
            let retry_pic = picture.clone();
            div().child(
                test_target(box_base(), &target_id)
                    .id(target_id)
                    .group(group_name.clone())
                    .gap(px(6.0 * s))
                    .px(px(10.0 * s))
                    .role(Role::Button)
                    .aria_label(tip.clone())
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|st| st.bg(t.c("bg-hover")))
                    .active(|st| st.opacity(0.8))
                    .focus_visible(|st| st.border_2().border_color(t.c("focus-ring-color")))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |app, ev: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if ev.click_count() <= 1 {
                            app.retry_thread_image(session, &retry_pic, cx);
                        }
                    }))
                    .child(icon(glyph, 18.0 * s, glyph_color))
                    .child(
                        div()
                            .max_w(relative(0.9))
                            .truncate()
                            .text_size(px(12.0 * s))
                            .text_color(t.c("text-tertiary"))
                            .child(name),
                    )
                    .child(frame_ring(radius, group_name, t)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply_cards::parse;

    #[test]
    fn gallery_path_unwraps_links_and_backticks_without_breaking_parens() {
        assert_eq!(
            gallery_path_of("/Users/me/shots/sidebar-light.png"),
            "/Users/me/shots/sidebar-light.png"
        );
        assert_eq!(
            gallery_path_of("`/Users/me/My Shots/sidebar (1).png`"),
            "/Users/me/My Shots/sidebar (1).png"
        );
        assert_eq!(
            gallery_path_of("![Light](/Users/me/light.png)"),
            "/Users/me/light.png"
        );
        assert_eq!(
            gallery_path_of("[Light](</Users/me/My Shots/light (1).png>)"),
            "/Users/me/My Shots/light (1).png"
        );
        assert_eq!(
            gallery_path_of(r#"[External](https://example.com/pic.png "Title")"#),
            "https://example.com/pic.png"
        );
    }

    #[test]
    fn gallery_items_extract_caption_detail_and_images_fallback() {
        let card = parse(
            "gallery",
            "title: Sidebar\n| File | Caption | Size |\n|---|---|---|\n| /tmp/a.png | Light mode | 272x820 |\n|   | Empty path skipped | |\n| ![Dark](/tmp/b.png) | Dark mode | |",
            true,
        );
        assert_eq!(
            gallery_items_of(&card),
            vec![
                GalleryItem {
                    path: "/tmp/a.png".into(),
                    caption: "Light mode".into(),
                    detail: "272x820".into(),
                },
                GalleryItem {
                    path: "/tmp/b.png".into(),
                    caption: "Dark mode".into(),
                    detail: String::new(),
                },
            ]
        );

        let fallback = parse("gallery", "images: old.png, new.png", true);
        assert_eq!(
            image_paths(&fallback),
            vec!["old.png".to_owned(), "new.png".to_owned()]
        );

        let non_gallery = parse(
            "table",
            "| File | Caption |\n|---|---|\n| /tmp/a.png | x |",
            true,
        );
        assert!(gallery_items_of(&non_gallery).is_empty());
    }

    #[test]
    fn gallery_layout_splits_five_screenshots_into_three_plus_two_equal_height_rows() {
        let aspects = [Some(16.0 / 9.0); 5];
        let layout = compute_layout(&aspects, true, 640.0, 1.0, false);
        assert!(!layout.narrow);
        assert_eq!(layout.rows.len(), 2);
        assert_eq!(layout.rows[0].tiles.len(), 3);
        assert_eq!(layout.rows[1].tiles.len(), 2);
        assert!(!layout.rows[0].slides);
        assert!(!layout.rows[1].slides);
        // Every tile in a row shares one height and fits inside 640 px.
        for r in &layout.rows {
            let h = r.tiles[0].height;
            assert!(r.tiles.iter().all(|t| (t.height - h).abs() < 0.01));
            let total_w: f32 = r.tiles.iter().map(|t| t.width).sum::<f32>()
                + layout.gap * (r.tiles.len() - 1) as f32;
            assert!(total_w <= 640.5, "row overflowed: {total_w}");
        }
        // Row 2 has fewer tiles so each preview is larger than Row 1.
        assert!(layout.rows[1].tiles[0].height > layout.rows[0].tiles[0].height);
    }

    #[test]
    fn gallery_layout_boosts_portraits_frames_extreme_aspects_and_slides_when_narrow() {
        let portraits = [Some(0.46), Some(0.46)];
        let portrait_layout = compute_layout(&portraits, true, 640.0, 1.0, false);
        assert!(portrait_layout.rows[0].all_portrait);
        assert!(portrait_layout.rows[0].tiles[0].framed_stage);
        assert!(portrait_layout.rows[0].tiles[0].height > 280.0);

        let banner = [Some(4.0)];
        let banner_layout = compute_layout(&banner, true, 640.0, 1.0, false);
        assert!(banner_layout.rows[0].tiles[0].framed_stage);

        let narrow_many = [Some(16.0 / 9.0); 3];
        let narrow_layout = compute_layout(&narrow_many, true, 360.0, 1.0, false);
        assert!(narrow_layout.narrow);
        assert!(narrow_layout.rows[0].slides);
        assert!(narrow_layout.rows[0].tiles[0].width >= 196.0);

        let streaming = [Some(1.0)];
        let live = compute_layout(&streaming, false, 640.0, 1.0, false);
        assert_eq!(live.rows[0].waiting.len(), 2);
    }
}
