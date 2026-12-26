//! Interactive GPUI drag-and-zoom Bot avatar crop modal and 5-state expression preview bar.
//! Reuses Kettu's shared UI kit (`action_btn`, `chip_btn`, `seg_track`, `seg_btn`, `dialog_shadow`,
//! `Theme` tokens) so light/dark themes, narrow/wide windows, and EN/ZH copy stay consistent.

use std::{path::PathBuf, sync::Arc};

use gpui::{
    AnyElement, Context, CursorStyle, Div, FontWeight, Image, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Point, Role, ScrollDelta, ScrollEvent,
    SharedString, div, img, prelude::*, px, rgba,
};

use super::{
    LiveBotAvatar,
    crop::AvatarCrop,
    state::{BotAvatarExpressionState, render_bot_avatar_with_state},
};
use crate::{
    pages::kit::{action_btn, chip_btn, pill_badge, px_val, seg_btn, seg_track},
    ui::{Theme, col, dialog_shadow, icon, row},
};

/// Square viewport edge (px) for the interactive drag-crop stage.
pub(crate) const CROP_STAGE_EDGE: f32 = 220.0;
const CROP_ZOOM_STEP: f32 = 0.15;
const CROP_PRESET_SCALES: [f32; 3] = [1.0, 1.5, 2.0];

/// Interactive state for the Bot avatar upload crop modal (pan via mouse drag, zoom via scroll
/// wheel or buttons, live squircle preview).
#[derive(Clone, Debug)]
pub(crate) struct AvatarCropModalState {
    pub(crate) bot_id: String,
    pub(crate) path: PathBuf,
    pub(crate) source_preview: Option<Arc<Image>>,
    pub(crate) source_dims: Option<(u32, u32)>,
    pub(crate) crop: AvatarCrop,
    pub(crate) dragging: Option<Point<Pixels>>,
    pub(crate) loading: bool,
    pub(crate) submitting: bool,
    pub(crate) error: Option<String>,
}

impl AvatarCropModalState {
    pub(crate) fn open(bot_id: String, path: PathBuf) -> Self {
        Self {
            bot_id,
            path,
            source_preview: None,
            source_dims: None,
            crop: AvatarCrop::default(),
            dragging: None,
            loading: true,
            submitting: false,
            error: None,
        }
    }

    /// Opens the crop modal for the New Bot creation form before a Bot id exists.
    pub(crate) fn open_draft(path: PathBuf) -> Self {
        Self::open(String::new(), path)
    }

    pub(crate) fn is_draft(&self) -> bool {
        self.bot_id.is_empty()
    }

    pub(crate) fn apply_loaded_preview(
        &mut self,
        result: Result<(Arc<Image>, (u32, u32)), &'static str>,
    ) {
        self.loading = false;
        match result {
            Ok((image, dims)) => {
                self.source_preview = Some(image);
                self.source_dims = Some(dims);
                self.error = None;
            }
            Err(code) => {
                self.source_preview = None;
                self.source_dims = None;
                self.error = Some(code.to_owned());
            }
        }
    }

    pub(crate) fn can_confirm(&self) -> bool {
        !self.loading && !self.submitting && self.source_preview.is_some()
    }

    pub(crate) fn begin_drag(&mut self, pos: Point<Pixels>) {
        if self.can_confirm() {
            self.dragging = Some(pos);
        }
    }

    /// Updates pan offsets in crop percentage coordinates from a pointer drag inside a square
    /// `stage_edge x stage_edge` viewport.
    pub(crate) fn update_drag(&mut self, pos: Point<Pixels>, stage_edge: f32) -> bool {
        let Some(last) = self.dragging else {
            return false;
        };
        if stage_edge <= 0.0 {
            return false;
        }
        let dx = px_val(pos.x) - px_val(last.x);
        let dy = px_val(pos.y) - px_val(last.y);
        self.dragging = Some(pos);
        if dx.abs() < 0.05 && dy.abs() < 0.05 {
            return false;
        }
        let prev = self.crop;
        let dx_pct = (dx / stage_edge) * 100.0;
        let dy_pct = (dy / stage_edge) * 100.0;
        self.crop.pan(dx_pct, dy_pct);
        self.crop != prev
    }

    pub(crate) fn end_drag(&mut self) -> bool {
        self.dragging.take().is_some()
    }

    pub(crate) fn step_zoom(&mut self, zoom_in: bool) -> bool {
        let prev = self.crop;
        let delta = if zoom_in {
            CROP_ZOOM_STEP
        } else {
            -CROP_ZOOM_STEP
        };
        self.crop.zoom(delta);
        self.crop != prev
    }

    pub(crate) fn set_scale(&mut self, scale: f32) -> bool {
        let prev = self.crop;
        self.crop.scale = scale;
        self.crop = self.crop.clamped();
        self.crop != prev
    }

    pub(crate) fn reset(&mut self) {
        self.crop.reset();
        self.dragging = None;
    }

    pub(crate) fn zoom_percent(&self) -> u16 {
        (self.crop.clamped().scale * 100.0).round() as u16
    }

    /// Computes exact `(disp_w, disp_h, left, top)` inside a square `stage_edge x stage_edge`
    /// viewport matching `apply_crop_and_resize` and CSS `translate(x%, y%) scale(scale)`.
    pub(crate) fn preview_geometry(&self, stage_edge: f32) -> (f32, f32, f32, f32) {
        let (iw, ih) = self.source_dims.unwrap_or((1, 1));
        let (iw_f, ih_f) = (iw.max(1) as f32, ih.max(1) as f32);
        let c = self.crop.clamped();
        let cover_scale = stage_edge / iw_f.min(ih_f);
        let disp_w = iw_f * cover_scale * c.scale;
        let disp_h = ih_f * cover_scale * c.scale;
        let left = (stage_edge - disp_w) * 0.5 + (c.x / 100.0) * stage_edge;
        let top = (stage_edge - disp_h) * 0.5 + (c.y / 100.0) * stage_edge;
        (disp_w, disp_h, left, top)
    }
}

/// Host callbacks implemented by `Workbench` (in `bots_live.rs`) to drive the interactive avatar
/// crop dialog without coupling `picker.rs` to mutable fields in `bots_live.rs`.
pub(crate) trait AvatarCropHost: Sized + 'static {
    fn avatar_crop_modal(&self) -> Option<&AvatarCropModalState>;
    fn avatar_crop_modal_mut(&mut self) -> Option<&mut AvatarCropModalState>;
    fn on_avatar_crop_cancel(&mut self, cx: &mut Context<Self>);
    fn on_avatar_crop_confirm(
        &mut self,
        bot_id: String,
        path: PathBuf,
        crop: AvatarCrop,
        cx: &mut Context<Self>,
    );
    fn on_avatar_crop_repick(&mut self, bot_id: String, cx: &mut Context<Self>);
}

fn crop_error_text(code: &str, t: Theme) -> &'static str {
    match code {
        "text_too_long" => t.tr(
            "Image is too large after compression (64 KB max).",
            "图片压缩后仍超过 64 KB 上限。",
        ),
        "invalid_request" => t.tr(
            "Unsupported or invalid image file. Choose PNG, JPEG, WebP, GIF, or safe SVG.",
            "不支持或无效的图片文件，请选择 PNG、JPEG、WebP、GIF 或安全 SVG。",
        ),
        _ => t.tr(
            "Could not prepare this avatar image.",
            "无法处理该头像图片。",
        ),
    }
}

/// Renders the interactive Bot avatar drag-and-zoom crop dialog when active.
pub(crate) fn render_avatar_crop_modal<V: AvatarCropHost>(
    view: &V,
    t: Theme,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    let draft = view.avatar_crop_modal()?;
    let bot_id_confirm = draft.bot_id.clone();
    let bot_id_repick = draft.bot_id.clone();
    let path_confirm = draft.path.clone();
    let crop_confirm = draft.crop.clamped();
    let can_confirm = draft.can_confirm();
    let is_draft = draft.is_draft();
    let submitting = draft.submitting;
    let loading = draft.loading;
    let is_dragging = draft.dragging.is_some();
    let zoom_pct = draft.zoom_percent();
    let (disp_w, disp_h, left, top) = draft.preview_geometry(CROP_STAGE_EDGE);
    let squircle_radius = (CROP_STAGE_EDGE * 0.26).round();
    let file_name: SharedString = draft
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("avatar")
        .to_owned()
        .into();

    let mut stage = div()
        .id("bot-avatar-crop-stage")
        .relative()
        .flex_none()
        .w(px(CROP_STAGE_EDGE))
        .h(px(CROP_STAGE_EDGE))
        .rounded(px(squircle_radius))
        .bg(t.c("bg-subtle"))
        .border_2()
        .border_color(if is_dragging {
            t.c("focus")
        } else {
            t.c("border-strong")
        })
        .overflow_hidden()
        .cursor(if !can_confirm {
            CursorStyle::Arrow
        } else if is_dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(modal) = this.avatar_crop_modal_mut() {
                    modal.begin_drag(event.position);
                    cx.notify();
                }
            }),
        )
        .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
            cx.stop_propagation();
            let dy = match event.delta {
                ScrollDelta::Lines(delta) => delta.y,
                ScrollDelta::Pixels(delta) => delta.y.as_f32(),
            };
            if dy.abs() > 0.01
                && let Some(modal) = this.avatar_crop_modal_mut()
                && modal.can_confirm()
                && modal.step_zoom(dy > 0.0)
            {
                cx.notify();
            }
        }));

    if let Some(preview) = draft.source_preview.clone() {
        stage = stage
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .child(img(preview).size_full().object_fit(ObjectFit::Fill)),
            )
            // Subtle inner safe-frame guide matching Bot squircle crop bounds.
            .child(
                div()
                    .absolute()
                    .inset(px(10.0))
                    .rounded(px((squircle_radius - 6.0).max(8.0)))
                    .border_1()
                    .border_color(rgba(0xffffff38)),
            );
    } else {
        let label = if loading {
            t.tr("Loading preview…", "正在加载预览…")
        } else {
            t.tr("Preview unavailable", "无法预览图片")
        };
        stage = stage.flex().items_center().justify_center().child(
            div()
                .px(px(12.0))
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(label),
        );
    }

    let mut zoom_presets = row().gap(px(4.0));
    for scale in CROP_PRESET_SCALES {
        let target_pct = (scale * 100.0).round() as u16;
        let active = (zoom_pct as i32 - target_pct as i32).abs() <= 4;
        zoom_presets = zoom_presets.child(
            chip_btn(
                ("bot-avatar-crop-preset", target_pct as usize),
                format!("{target_pct}%"),
                active,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(modal) = this.avatar_crop_modal_mut()
                    && modal.can_confirm()
                    && modal.set_scale(scale)
                {
                    cx.notify();
                }
            })),
        );
    }

    let zoom_controls = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            row()
                .items_center()
                .gap(px(6.0))
                .child(
                    action_btn(
                        "bot-avatar-crop-zoom-out",
                        Some("MinusSignIcon"),
                        "",
                        false,
                        t,
                    )
                    .when(!can_confirm || zoom_pct <= 50, |el| el.opacity(0.45))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                            && modal.step_zoom(false)
                        {
                            cx.notify();
                        }
                    })),
                )
                .child(
                    div()
                        .min_w(px(48.0))
                        .flex()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(format!("{zoom_pct}%")),
                )
                .child(
                    action_btn(
                        "bot-avatar-crop-zoom-in",
                        Some("PlusSignIcon"),
                        "",
                        false,
                        t,
                    )
                    .when(!can_confirm || zoom_pct >= 400, |el| el.opacity(0.45))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                            && modal.step_zoom(true)
                        {
                            cx.notify();
                        }
                    })),
                )
                .child(
                    action_btn(
                        "bot-avatar-crop-reset",
                        Some("RefreshIcon"),
                        t.tr("Reset", "重置"),
                        false,
                        t,
                    )
                    .when(!can_confirm || draft.crop.is_identity(), |el| {
                        el.opacity(0.45)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                        {
                            modal.reset();
                            cx.notify();
                        }
                    })),
                ),
        )
        .child(zoom_presets);

    let mut card = col()
        .id("bot-avatar-crop-dialog")
        .role(Role::Dialog)
        .aria_label(t.tr("Crop Bot avatar", "裁剪 Bot 头像"))
        .w_full()
        .max_w(px(440.0))
        .p(px(18.0))
        .gap(px(14.0))
        .rounded(px(14.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(dialog_shadow(t))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    col()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Adjust Bot avatar", "调整 Bot 头像裁剪")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .truncate()
                                .child(file_name),
                        ),
                )
                .child(
                    div()
                        .id("bot-avatar-crop-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(icon("Cancel01Icon", 14.0, t.c("text-secondary")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.on_avatar_crop_cancel(cx);
                        })),
                ),
        )
        .child(
            col()
                .w_full()
                .items_center()
                .gap(px(8.0))
                .py(px(6.0))
                .rounded(px(10.0))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(stage)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Drag image to reposition · Scroll to zoom",
                            "拖动图片调整位置 · 滚轮缩放比例",
                        )),
                ),
        )
        .child(zoom_controls);

    if let Some(err_code) = draft.error.as_deref() {
        card = card.child(
            row()
                .w_full()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(t.c("tone-red-fill"))
                .border_1()
                .border_color(t.c("tone-red-edge"))
                .child(icon("Alert02Icon", 14.0, t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.0))
                        .text_color(t.c("danger"))
                        .child(crop_error_text(err_code, t)),
                ),
        );
    }

    card = card.child(
        row()
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                action_btn(
                    "bot-avatar-crop-repick",
                    Some("FolderOpenIcon"),
                    t.tr("Choose another…", "重新选择…"),
                    false,
                    t,
                )
                .when(submitting, |el| el.opacity(0.45))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !submitting {
                        this.on_avatar_crop_repick(bot_id_repick.clone(), cx);
                    }
                })),
            )
            .child(
                row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "bot-avatar-crop-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.on_avatar_crop_cancel(cx);
                        })),
                    )
                    .child(
                        action_btn(
                            "bot-avatar-crop-save",
                            None,
                            if submitting {
                                if is_draft {
                                    t.tr("Preparing…", "处理中…")
                                } else {
                                    t.tr("Saving…", "保存中…")
                                }
                            } else if is_draft {
                                t.tr("Use image", "使用此图片")
                            } else {
                                t.tr("Save avatar", "保存头像")
                            },
                            true,
                            t,
                        )
                        .when(!can_confirm, |el| el.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if can_confirm {
                                this.on_avatar_crop_confirm(
                                    bot_id_confirm.clone(),
                                    path_confirm.clone(),
                                    crop_confirm,
                                    cx,
                                );
                            }
                        })),
                    ),
            ),
    );

    let bot_id_key = draft.bot_id.clone();
    let path_key = draft.path.clone();

    Some(
        div()
            .id("bot-avatar-crop-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .bg(rgba(0x00000070))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.on_avatar_crop_cancel(cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(modal) = this.avatar_crop_modal_mut() else {
                    return;
                };
                if modal.dragging.is_some() {
                    if !event.dragging() {
                        modal.end_drag();
                        cx.notify();
                        return;
                    }
                    if modal.update_drag(event.position, CROP_STAGE_EDGE) {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(modal) = this.avatar_crop_modal_mut()
                        && modal.end_drag()
                    {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.on_avatar_crop_cancel(cx);
                    }
                    "enter" => {
                        if let Some(modal) = this.avatar_crop_modal()
                            && modal.can_confirm()
                        {
                            let crop = modal.crop.clamped();
                            cx.stop_propagation();
                            this.on_avatar_crop_confirm(
                                bot_id_key.clone(),
                                path_key.clone(),
                                crop,
                                cx,
                            );
                        }
                    }
                    "+" | "=" => {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                            && modal.step_zoom(true)
                        {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                    "-" => {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                            && modal.step_zoom(false)
                        {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                    "0" => {
                        if let Some(modal) = this.avatar_crop_modal_mut()
                            && modal.can_confirm()
                        {
                            cx.stop_propagation();
                            modal.reset();
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }))
            .child(card)
            .into_any_element(),
    )
}

/// Host callbacks implemented by `Workbench` to drive real-time 5-state avatar inspection inside
/// Bot settings/overview (clicking a state immediately triggers `readAvatar` for that expression).
pub(crate) trait AvatarStatePreviewHost: Sized + 'static {
    fn avatar_preview_state(&self) -> Option<BotAvatarExpressionState>;
    fn set_avatar_preview_state(
        &mut self,
        bot_id: String,
        state: Option<BotAvatarExpressionState>,
        cx: &mut Context<Self>,
    );
}

/// Input properties for `render_avatar_state_bar`.
pub(crate) struct AvatarStatePreview<'a> {
    pub(crate) bot_id: &'a str,
    pub(crate) bot_name: &'a str,
    pub(crate) avatar: &'a LiveBotAvatar,
    pub(crate) raster: Option<&'a Arc<Image>>,
    pub(crate) live_state: BotAvatarExpressionState,
    pub(crate) available_states: &'a [BotAvatarExpressionState],
}

/// Renders an interactive 5-state expression preview bar (`Idle`/`Working`/`Needs`/`Paused`/`Done`
/// plus `Live` auto mode) reusing `seg_track`, `seg_btn`, `pill_badge`, and
/// `render_bot_avatar_with_state`. Works in light/dark themes and narrow/wide layouts.
pub(crate) fn render_avatar_state_bar<V: AvatarStatePreviewHost>(
    view: &V,
    preview: AvatarStatePreview<'_>,
    t: Theme,
    cx: &mut Context<V>,
) -> Div {
    let preview_override = view.avatar_preview_state();
    let active_state = preview_override.unwrap_or(preview.live_state);
    let bid_auto = preview.bot_id.to_owned();

    let mut track = seg_track(t).flex_wrap();
    for (idx, st) in BotAvatarExpressionState::ALL.iter().copied().enumerate() {
        let selected = preview_override == Some(st);
        let has_dedicated_asset = preview.available_states.contains(&st);
        let bid_st = preview.bot_id.to_owned();
        let label = if has_dedicated_asset {
            st.label(t).to_owned()
        } else {
            format!("{}*", st.label(t))
        };
        track = track.child(
            seg_btn(("bot-avatar-expr-state", idx), label, None, selected, t)
                .when(!has_dedicated_asset && !selected, |el| el.opacity(0.68))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_avatar_preview_state(bid_st.clone(), Some(st), cx);
                })),
        );
    }

    let badge_text = if preview_override.is_some() {
        t.tr("Previewing", "预览中")
    } else {
        t.tr("Live state", "实时状态")
    };

    col()
        .w_full()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(9.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .items_center()
                        .gap(px(10.0))
                        .child(render_bot_avatar_with_state(
                            preview.avatar,
                            preview.bot_name,
                            preview.raster,
                            active_state,
                            true,
                            44.0,
                            t,
                        ))
                        .child(
                            col()
                                .gap(px(2.0))
                                .child(
                                    row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(t.tr("Expression states", "多状态形象预览")),
                                        )
                                        .child(pill_badge(
                                            badge_text,
                                            t.c("bg-subtle"),
                                            t.c("text-secondary"),
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!(
                                            "{}: {}",
                                            t.tr("Current", "当前"),
                                            active_state.label(t),
                                        )),
                                ),
                        ),
                )
                .child(
                    chip_btn(
                        "bot-avatar-expr-live",
                        t.tr("Follow live", "跟随实时"),
                        preview_override.is_none(),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_avatar_preview_state(bid_auto.clone(), None, cx);
                    })),
                ),
        )
        .child(track)
}
