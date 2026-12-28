//! Fullscreen image previews for attachments, artifacts and conversation galleries.
use super::attachments::{ImagePreview, display_image_title};
use crate::{
    Workbench,
    actions::Overlay,
    keys::matches_binding,
    layout::{HAS_CAPTION_BUTTONS, TITLE_ROW},
    thread::images::{Picture, Preview},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    AnyElement, ClipboardEntry, ClipboardItem, Context, CursorStyle, FontWeight, KeyDownEvent,
    MouseButton, ObjectFit, Pixels, Point, Role, ScrollDelta, ScrollEvent, SharedString, Task,
    Window, WindowControlArea, div, point, prelude::*, px, rgba,
};
use gpui_component::{Icon, IconName, Sizable as _, tooltip::Tooltip};
use kettu_markdown::{MermaidDiagram, MermaidDiagramView, layout_mermaid};
use std::{fs, io, path::PathBuf, sync::Arc, time::Duration};

const ZOOM_STEPS: &[u16] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];
const MIN_ZOOM: u16 = 25;
const MAX_ZOOM: u16 = 400;

#[derive(Clone)]
struct Gallery {
    session_ix: usize,
    pictures: Arc<[Picture]>,
    index: usize,
}

impl Gallery {
    fn current(&self) -> &Picture {
        &self.pictures[self.index]
    }
}

#[derive(Clone)]
struct MermaidLightboxData {
    source_hash: u64,
    source: SharedString,
    diagram: Arc<MermaidDiagram>,
}

struct MermaidNaturalSizeCache {
    source_hash: u64,
    theme_hash: u64,
    width: f32,
    height: f32,
}

pub(crate) struct ImageLightbox {
    pub(crate) name: String,
    image: Preview,
    mermaid: Option<MermaidLightboxData>,
    gallery: Option<Gallery>,
    pub(crate) zoom_pct: u16,
    pan: Point<Pixels>,
    dragging: Option<Point<Pixels>>,
    copied: bool,
    copied_timer: Option<Task<()>>,
}

impl ImageLightbox {
    fn new(name: String, image: Preview, gallery: Option<Gallery>) -> Self {
        Self {
            name,
            image,
            mermaid: None,
            gallery,
            zoom_pct: 100,
            pan: point(px(0.), px(0.)),
            dragging: None,
            copied: false,
            copied_timer: None,
        }
    }

    fn new_mermaid(
        name: String,
        source_hash: u64,
        source: SharedString,
        diagram: Arc<MermaidDiagram>,
    ) -> Self {
        Self {
            name,
            image: Preview::Loading,
            mermaid: Some(MermaidLightboxData {
                source_hash,
                source,
                diagram,
            }),
            gallery: None,
            zoom_pct: 100,
            pan: point(px(0.), px(0.)),
            dragging: None,
            copied: false,
            copied_timer: None,
        }
    }

    pub(crate) fn preview(&self) -> Option<&ImagePreview> {
        match &self.image {
            Preview::Ready(image) => Some(image),
            _ => None,
        }
    }

    fn has_content(&self) -> bool {
        self.preview().is_some() || self.mermaid.is_some()
    }

    fn step_image(&mut self, delta: isize, t: Theme) -> bool {
        let Some(gallery) = &mut self.gallery else {
            return false;
        };
        let Some(next) = gallery
            .index
            .checked_add_signed(delta)
            .filter(|&next| next < gallery.pictures.len())
        else {
            return false;
        };
        gallery.index = next;
        self.name = gallery.current().name(t);
        self.image = Preview::Loading;
        self.copied = false;
        self.copied_timer = None;
        self.reset_zoom();
        true
    }

    pub(crate) fn step_zoom(&mut self, zoom_in: bool) -> bool {
        if !self.has_content() {
            return false;
        }
        let next = step_zoom_pct(self.zoom_pct, zoom_in);
        if next == self.zoom_pct {
            return false;
        }
        self.zoom_pct = next;
        if self.zoom_pct <= 100 {
            self.pan = point(px(0.), px(0.));
            self.dragging = None;
        }
        true
    }

    pub(crate) fn reset_zoom(&mut self) {
        self.zoom_pct = 100;
        self.pan = point(px(0.), px(0.));
        self.dragging = None;
    }

    pub(crate) fn toggle_zoom(&mut self) {
        if self.zoom_pct == 100 {
            self.zoom_pct = 200;
        } else {
            self.reset_zoom();
        }
    }
}

pub(crate) fn step_zoom_pct(current: u16, zoom_in: bool) -> u16 {
    if zoom_in {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current)
            .unwrap_or(MAX_ZOOM)
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < current)
            .unwrap_or(MIN_ZOOM)
    }
}

pub(crate) fn fitted_image_size(
    dimensions: Option<(u32, u32)>,
    avail_w: f32,
    avail_h: f32,
    zoom_pct: u16,
) -> (f32, f32) {
    let zoom = f32::from(zoom_pct) / 100.0;
    if let Some((iw, ih)) = dimensions
        && iw > 0
        && ih > 0
    {
        let (iw, ih) = (iw as f32, ih as f32);
        let fit = (avail_w / iw).min(avail_h / ih).min(1.0);
        let scale = fit * zoom;
        ((iw * scale).round().max(16.), (ih * scale).round().max(16.))
    } else {
        (
            (avail_w * 0.72 * zoom).round().max(64.),
            (avail_h * 0.72 * zoom).round().max(64.),
        )
    }
}

fn suggested_image_filename(name: &str, ext: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        return format!("image.{ext}");
    }
    let has_ext = trimmed
        .rsplit_once('.')
        .is_some_and(|(stem, tail)| !stem.is_empty() && !tail.is_empty() && tail.len() <= 5);
    if has_ext {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.{ext}")
    }
}

fn clamp_pan(
    pan: Point<Pixels>,
    disp_w: f32,
    disp_h: f32,
    avail_w: f32,
    avail_h: f32,
) -> Point<Pixels> {
    let max_x = ((disp_w - avail_w) * 0.5).max(0.);
    let max_y = ((disp_h - avail_h) * 0.5).max(0.);
    point(
        px(pan.x.as_f32().clamp(-max_x, max_x)),
        px(pan.y.as_f32().clamp(-max_y, max_y)),
    )
}

impl Workbench {
    pub(crate) fn open_image_lightbox(
        &mut self,
        name: String,
        preview: ImagePreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_lightbox(
            ImageLightbox::new(name, Preview::Ready(preview), None),
            window,
            cx,
        );
    }

    pub(crate) fn open_mermaid_lightbox(
        &mut self,
        name: String,
        source_hash: u64,
        source: SharedString,
        diagram: Arc<MermaidDiagram>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_lightbox(
            ImageLightbox::new_mermaid(name, source_hash, source, diagram),
            window,
            cx,
        );
    }

    pub(crate) fn open_thread_gallery(
        &mut self,
        session_ix: usize,
        pictures: Arc<[Picture]>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picture) = pictures.get(index) else {
            return;
        };
        let name = picture.name(self.theme);
        let gallery = Gallery {
            session_ix,
            pictures,
            index,
        };
        self.show_lightbox(
            ImageLightbox::new(name, Preview::Loading, Some(gallery)),
            window,
            cx,
        );
    }

    fn show_lightbox(
        &mut self,
        lightbox: ImageLightbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.open_menu = None;
        self.sidebar.close_popups();
        self.sidebar.peek.clear();
        self.layout.drawer = false;
        self.layout.tabs_menu = false;
        self.composer.lightbox = Some(lightbox);
        self.overlay = Some(Overlay::ImagePreview);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_image_lightbox(&mut self) {
        self.composer.lightbox = None;
    }

    fn step_lightbox_image(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(lb) = &mut self.composer.lightbox
            && lb.step_image(delta, self.theme)
        {
            cx.notify();
        }
    }

    fn retry_lightbox_image(&mut self, cx: &mut Context<Self>) {
        if let Some(lb) = &mut self.composer.lightbox
            && matches!(lb.image, Preview::Failed(_))
            && let Some(gallery) = lb.gallery.clone()
        {
            lb.image = Preview::Loading;
            self.retry_thread_image(gallery.session_ix, gallery.current(), cx);
            cx.notify();
        }
    }

    pub(crate) fn lightbox_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overlay != Some(Overlay::ImagePreview) || self.composer.lightbox.is_none() {
            return false;
        }
        let stroke = &event.keystroke;
        let matches = |key| matches_binding(stroke, key);
        if matches("Esc") || matches("Mod+W") {
            self.dismiss(window, cx);
        } else if matches("Left") {
            self.step_lightbox_image(-1, cx);
        } else if matches("Right") {
            self.step_lightbox_image(1, cx);
        } else if matches("Enter") {
            self.retry_lightbox_image(cx);
        } else if matches("+")
            || matches("=")
            || matches("Shift+=")
            || matches("Mod+=")
            || matches("Mod+Shift+=")
        {
            if let Some(lb) = self.composer.lightbox.as_mut()
                && lb.step_zoom(true)
            {
                cx.notify();
            }
        } else if matches("-") || matches("Mod+-") || matches("Mod+Shift+-") {
            if let Some(lb) = self.composer.lightbox.as_mut()
                && lb.step_zoom(false)
            {
                cx.notify();
            }
        } else if matches("0") || matches("Mod+0") {
            if let Some(lb) = self.composer.lightbox.as_mut() {
                lb.reset_zoom();
                cx.notify();
            }
        } else if matches("Mod+C") {
            self.copy_lightbox_image(cx);
        } else if matches("Mod+S") {
            self.save_lightbox_image(cx);
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    fn copy_lightbox_image(&mut self, cx: &mut Context<Self>) {
        let t = self.theme;
        let Some(lb) = self.composer.lightbox.as_mut() else {
            return;
        };
        let (item, notice) = if let Some(mermaid) = lb.mermaid.as_ref() {
            (
                ClipboardItem::new_string(mermaid.source.to_string()),
                t.tr("Mermaid copied", "已复制 Mermaid"),
            )
        } else if let Some(preview) = lb.preview() {
            (
                ClipboardItem {
                    entries: vec![ClipboardEntry::Image(preview.gpui_image())],
                },
                t.tr("Image copied", "已复制图片"),
            )
        } else {
            return;
        };
        cx.write_to_clipboard(item);
        lb.copied = true;
        lb.copied_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(lb) = app.composer.lightbox.as_mut() {
                    lb.copied = false;
                    lb.copied_timer = None;
                    cx.notify();
                }
            });
        }));
        self.notice(notice, cx);
        cx.notify();
    }

    fn save_lightbox_image(&mut self, cx: &mut Context<Self>) {
        let t = self.theme;
        let Some(lb) = self.composer.lightbox.as_ref() else {
            return;
        };
        let (bytes, suggested, ok_msg, err_msg) = if let Some(mermaid) = lb.mermaid.as_ref() {
            (
                Arc::<[u8]>::from(mermaid.source.as_bytes()),
                suggested_image_filename(&lb.name, "mmd"),
                t.tr("Mermaid saved", "已保存 Mermaid"),
                t.tr("Could not save the diagram.", "保存图表失败。"),
            )
        } else if let Some(preview) = lb.preview() {
            (
                preview.bytes().clone(),
                suggested_image_filename(&lb.name, preview.extension()),
                t.tr("Image saved", "已保存图片"),
                t.tr("Could not save the image.", "保存图片失败。"),
            )
        } else {
            return;
        };
        let dir = std::env::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let dialog = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let result = match dialog.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { fs::write(&path, bytes.as_ref()) })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(io::Error::other("File dialog unavailable")),
            };
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => app.notice(ok_msg, cx),
                Err(_) => app.notice(err_msg, cx),
            });
        })
        .detach();
    }

    pub(crate) fn render_image_lightbox(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        if let Some(lb) = &self.composer.lightbox
            && matches!(lb.image, Preview::Loading)
            && let Some(gallery) = lb.gallery.clone()
        {
            let image = self.thread_image_preview(gallery.session_ix, gallery.current(), cx);
            if let Some(lb) = &mut self.composer.lightbox {
                lb.image = image;
            }
        }
        let Some(lb) = self.composer.lightbox.as_ref() else {
            return gpui::Empty.into_any_element();
        };

        let preview = lb.preview();
        let mermaid = lb.mermaid.clone();
        let has_content = lb.has_content();
        let gallery = lb.gallery.as_ref().filter(|g| g.pictures.len() > 1);
        let top_h = TITLE_ROW;
        let avail_w = (w - 64.).max(120.);
        let avail_h = (h - top_h - 92.).max(120.);

        let (disp_w, disp_h, mermaid_render) = if let Some(ref m) = mermaid {
            let mermaid_theme = crate::panes::markdown::build_mermaid_theme(
                t,
                self.settings.prose_family(),
                self.settings.code_family(),
                t.c("bg-surface"),
            );
            let theme_hash = mermaid_theme.fingerprint();
            let nat_cache =
                window.use_keyed_state(("lightbox-mmd-natural", m.source_hash), cx, |window, _| {
                    let c = layout_mermaid(&m.diagram, &mermaid_theme, 1.0, window);
                    MermaidNaturalSizeCache {
                        source_hash: m.source_hash,
                        theme_hash,
                        width: c.width.max(1.0),
                        height: c.height.max(1.0),
                    }
                });
            let needs_measure = {
                let s = nat_cache.read(cx);
                s.source_hash != m.source_hash || s.theme_hash != theme_hash
            };
            if needs_measure {
                let c = layout_mermaid(&m.diagram, &mermaid_theme, 1.0, window);
                nat_cache.update(cx, |s, _| {
                    s.source_hash = m.source_hash;
                    s.theme_hash = theme_hash;
                    s.width = c.width.max(1.0);
                    s.height = c.height.max(1.0);
                });
            }
            let (nat_w, nat_h) = {
                let s = nat_cache.read(cx);
                (s.width, s.height)
            };
            let card_pad = 32.0;
            let fit = ((avail_w - card_pad).max(120.) / nat_w)
                .min((avail_h - card_pad).max(120.) / nat_h)
                .min(1.0);
            let eff_scale = (fit * (f32::from(lb.zoom_pct) / 100.0)).clamp(0.25, 4.0);
            let dw = (nat_w * eff_scale + card_pad).round().max(64.);
            let dh = (nat_h * eff_scale + card_pad).round().max(64.);
            (dw, dh, Some((mermaid_theme, eff_scale)))
        } else {
            let (dw, dh) = fitted_image_size(
                preview.and_then(ImagePreview::dimensions),
                avail_w,
                avail_h,
                lb.zoom_pct,
            );
            (dw, dh, None)
        };
        let can_pan = disp_w > avail_w + 1. || disp_h > avail_h + 1.;
        let pan = if can_pan {
            clamp_pan(lb.pan, disp_w, disp_h, avail_w, avail_h)
        } else {
            point(px(0.), px(0.))
        };
        let is_dragging = lb.dragging.is_some();

        let title = if mermaid.is_some() {
            lb.name.clone()
        } else {
            display_image_title(&lb.name).to_owned()
        };
        let meta_label = if let Some(ref m) = mermaid {
            let kind = crate::thread::markdown::mermaid::diagram_kind_label(m.diagram.kind(), t);
            (title.trim() != kind).then(|| kind.to_owned())
        } else {
            preview.map(ImagePreview::meta_label)
        };
        let zoom_pct = lb.zoom_pct;
        let copied = lb.copied;
        let at_min = zoom_pct <= MIN_ZOOM;
        let at_max = zoom_pct >= MAX_ZOOM;

        let fg = t.c("media-foreground");
        let fg_muted = rgba(0xffffff8c);
        let fg_btn = rgba(0xffffffcc);
        let hover_bg = rgba(0xffffff1a);
        let scrim = if t.reduce_transparency {
            rgba(0x14161aff).into()
        } else {
            t.c("viewer-scrim")
        };

        let copy_label = if copied {
            t.tr("Copied", "已复制")
        } else if mermaid.is_some() {
            t.tr("Copy Mermaid", "复制 Mermaid")
        } else {
            t.tr("Copy image", "复制图片")
        };
        let save_label = if mermaid.is_some() {
            t.tr("Save Mermaid (.mmd)", "保存 Mermaid (.mmd)")
        } else {
            t.tr("Save image", "保存图片")
        };
        let close_label = t.tr("Close (Esc)", "关闭 (Esc)");
        let zoom_out_label = t.tr("Zoom out", "缩小");
        let zoom_in_label = t.tr("Zoom in", "放大");
        let zoom_reset_label = t.tr("Reset zoom (100%)", "重置缩放 (100%)");

        let top_btn = |id: &'static str, glyph: &'static str, label: &'static str| {
            test_target(row(), id)
                .id(id)
                .size(px(30.))
                .justify_center()
                .rounded(px(7.))
                .role(Role::Button)
                .aria_label(label)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(glyph, 15., fg_btn.into()))
        };

        let mut top_bar = row()
            .id("lightbox-topbar")
            .h(px(top_h))
            .w_full()
            .flex_shrink_0()
            .pl(px(if cfg!(target_os = "macos") { 84. } else { 16. }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px((w * 0.42).clamp(100., 360.)))
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(title),
                    )
                    .when_some(meta_label.filter(|_| w >= 380.), |d, meta| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(fg_muted)
                                .child(meta),
                        )
                    }),
            )
            .child(div().flex_1().h_full().when(HAS_CAPTION_BUTTONS, |d| {
                d.window_control_area(WindowControlArea::Drag)
            }))
            .child(
                row()
                    .gap(px(4.))
                    .mr(px(if HAS_CAPTION_BUTTONS { 6. } else { 12. }))
                    .when(has_content, |d| {
                        d.child(
                            top_btn(
                                "lightbox-copy",
                                if copied { "Tick02Icon" } else { "Copy01Icon" },
                                copy_label,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_lightbox_image(cx);
                            })),
                        )
                        .child(
                            top_btn("lightbox-save", "Download04Icon", save_label).on_click(
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.save_lightbox_image(cx);
                                }),
                            ),
                        )
                        .child(div().w(px(1.)).h(px(14.)).mx(px(4.)).bg(rgba(0xffffff26)))
                    })
                    .child(
                        top_btn("lightbox-close", "Cancel01Icon", close_label).on_click(
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.dismiss(window, cx);
                            }),
                        ),
                    ),
            );

        if HAS_CAPTION_BUTTONS {
            for (id, area, mark, label) in [
                (
                    "lightbox-win-min",
                    WindowControlArea::Min,
                    IconName::WindowMinimize,
                    t.tr("Minimize", "最小化"),
                ),
                (
                    "lightbox-win-max",
                    WindowControlArea::Max,
                    if window.is_maximized() {
                        IconName::WindowRestore
                    } else {
                        IconName::WindowMaximize
                    },
                    t.tr("Maximize or restore", "最大化或还原"),
                ),
                (
                    "lightbox-win-close",
                    WindowControlArea::Close,
                    IconName::WindowClose,
                    t.tr("Close", "关闭"),
                ),
            ] {
                top_bar = top_bar.child(
                    row()
                        .id(id)
                        .h_full()
                        .w(px(46.))
                        .justify_center()
                        .role(Role::Button)
                        .aria_label(label)
                        .text_color(fg_btn)
                        .hover(move |s| {
                            if area == WindowControlArea::Close {
                                s.bg(t.c("shell-danger")).text_color(fg)
                            } else {
                                s.bg(hover_bg)
                            }
                        })
                        .when(cfg!(target_os = "windows"), |s| s.window_control_area(area))
                        .when(!cfg!(target_os = "windows"), |s| {
                            s.on_click(cx.listener(move |this, _, window, cx| match area {
                                WindowControlArea::Min => window.minimize_window(),
                                WindowControlArea::Max => window.zoom_window(),
                                WindowControlArea::Close => {
                                    if this.can_close_window(window, cx) {
                                        window.remove_window();
                                    }
                                }
                                WindowControlArea::Drag => unreachable!(),
                            }))
                        })
                        .child(Icon::new(mark).with_size(px(12.))),
                );
            }
        }

        let mut controls = test_target(row(), "lightbox-zoom-bar")
            .id("lightbox-zoom-bar")
            .h(px(34.))
            .px(px(6.))
            .gap(px(2.))
            .rounded_full()
            .bg(rgba(0x1c1e22e8))
            .border_1()
            .border_color(rgba(0xffffff1f))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if let Some(gallery) = gallery {
            let arrow = |delta, enabled, id: &'static str, glyph, label: &'static str| {
                test_target(row(), id)
                    .id(id)
                    .size(px(26.))
                    .justify_center()
                    .rounded_full()
                    .role(Role::Button)
                    .aria_label(label)
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .active(move |s| s.bg(rgba(0xffffff33)))
                            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.step_lightbox_image(delta, cx);
                            }))
                    })
                    .when(!enabled, |d| d.opacity(0.35))
                    .child(icon(glyph, 15., fg))
            };
            let position = gallery.index + 1;
            let total = gallery.pictures.len();
            controls = controls
                .child(arrow(
                    -1,
                    position > 1,
                    "lightbox-previous",
                    "ArrowLeft01Icon",
                    t.tr("Previous image (←)", "上一张 (←)"),
                ))
                .child(
                    test_target(row(), "lightbox-position")
                        .id("lightbox-position")
                        .role(Role::Status)
                        .aria_label(if t.zh {
                            format!("第 {position} 张，共 {total} 张")
                        } else {
                            format!("Image {position} of {total}")
                        })
                        .min_w(px(46.))
                        .justify_center()
                        .px(px(4.))
                        .text_size(px(12.))
                        .text_color(fg)
                        .child(format!("{position} / {total}")),
                )
                .child(arrow(
                    1,
                    position < total,
                    "lightbox-next",
                    "ArrowRight01Icon",
                    t.tr("Next image (→)", "下一张 (→)"),
                ))
                .when(preview.is_some(), |d| {
                    d.child(div().w(px(1.)).h(px(14.)).mx(px(4.)).bg(rgba(0xffffff26)))
                });
        }

        let zoom_buttons = row()
            .gap(px(2.))
            .child(
                test_target(row(), "lightbox-zoom-out")
                    .id("lightbox-zoom-out")
                    .size(px(26.))
                    .justify_center()
                    .rounded_full()
                    .role(Role::Button)
                    .aria_label(zoom_out_label)
                    .when(!at_min, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(lb) = this.composer.lightbox.as_mut()
                                    && lb.step_zoom(false)
                                {
                                    cx.notify();
                                }
                            }))
                    })
                    .when(at_min, |d| d.opacity(0.35))
                    .tooltip(move |window, cx| Tooltip::new(zoom_out_label).build(window, cx))
                    .child(icon("MinusSignIcon", 12., fg)),
            )
            .child(
                test_target(row(), "lightbox-zoom-reset")
                    .id("lightbox-zoom-reset")
                    .h(px(26.))
                    .min_w(px(50.))
                    .px(px(8.))
                    .justify_center()
                    .rounded_full()
                    .role(Role::Button)
                    .aria_label(zoom_reset_label)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(move |window, cx| Tooltip::new(zoom_reset_label).build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(lb) = this.composer.lightbox.as_mut() {
                            lb.reset_zoom();
                            cx.notify();
                        }
                    }))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(format!("{zoom_pct}%")),
            )
            .child(
                test_target(row(), "lightbox-zoom-in")
                    .id("lightbox-zoom-in")
                    .size(px(26.))
                    .justify_center()
                    .rounded_full()
                    .role(Role::Button)
                    .aria_label(zoom_in_label)
                    .when(!at_max, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(lb) = this.composer.lightbox.as_mut()
                                    && lb.step_zoom(true)
                                {
                                    cx.notify();
                                }
                            }))
                    })
                    .when(at_max, |d| d.opacity(0.35))
                    .tooltip(move |window, cx| Tooltip::new(zoom_in_label).build(window, cx))
                    .child(icon("PlusSignIcon", 12., fg)),
            );

        if has_content {
            controls = controls.child(zoom_buttons);
        }

        let image_card =
            if let (Some(m), Some((mermaid_theme, eff_scale))) = (mermaid.as_ref(), mermaid_render)
            {
                test_target(div(), "lightbox-image")
                    .id("lightbox-image")
                    .relative()
                    .left(pan.x)
                    .top(pan.y)
                    .flex_shrink_0()
                    .p(px(16.))
                    .rounded(px(12.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .shadow_lg()
                    .cursor(if is_dragging {
                        CursorStyle::ClosedHand
                    } else if can_pan {
                        CursorStyle::OpenHand
                    } else {
                        CursorStyle::PointingHand
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if event.click_count == 2 {
                                if let Some(lb) = this.composer.lightbox.as_mut() {
                                    lb.toggle_zoom();
                                    cx.notify();
                                }
                            } else if can_pan && let Some(lb) = this.composer.lightbox.as_mut() {
                                lb.dragging = Some(event.position);
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        MermaidDiagramView::from_parsed(
                            ("lightbox-mmd", m.source_hash),
                            m.source_hash,
                            m.diagram.clone(),
                            mermaid_theme,
                        )
                        .scale(eff_scale)
                        .scrollable(false),
                    )
                    .into_any_element()
            } else if let Some(preview) = preview {
                test_target(div(), "lightbox-image")
                    .id("lightbox-image")
                    .relative()
                    .left(pan.x)
                    .top(pan.y)
                    .flex_shrink_0()
                    .rounded(px(2.))
                    .shadow_lg()
                    .cursor(if is_dragging {
                        CursorStyle::ClosedHand
                    } else if can_pan {
                        CursorStyle::OpenHand
                    } else {
                        CursorStyle::PointingHand
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if event.click_count == 2 {
                                if let Some(lb) = this.composer.lightbox.as_mut() {
                                    lb.toggle_zoom();
                                    cx.notify();
                                }
                            } else if can_pan && let Some(lb) = this.composer.lightbox.as_mut() {
                                lb.dragging = Some(event.position);
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        gpui::img(preview.image())
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element()
            } else {
                let error = match lb.image {
                    Preview::Failed(message) => Some(message),
                    _ => None,
                };
                col()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(13.))
                    .text_color(fg)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div().id("lightbox-state").role(Role::Status).child(
                            error.unwrap_or_else(|| t.tr("Loading image…", "正在加载图片…")),
                        ),
                    )
                    .when(error.is_some(), |d| {
                        let retry = t.tr("Retry", "重试");
                        d.child(
                            test_target(row(), "lightbox-retry")
                                .id("lightbox-retry")
                                .role(Role::Button)
                                .aria_label(retry)
                                .h(px(30.))
                                .px(px(12.))
                                .rounded(px(7.))
                                .bg(hover_bg)
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(0xffffff33)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.retry_lightbox_image(cx);
                                }))
                                .child(retry),
                        )
                    })
                    .into_any_element()
            };

        let stage = row()
            .id("lightbox-stage")
            .flex_1()
            .w_full()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .justify_center()
            .pb(px(52.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.dismiss(window, cx);
                }),
            )
            .child(image_card)
            .when(gallery.is_some() || has_content, |d| {
                d.child(
                    row()
                        .absolute()
                        .bottom(px(20.))
                        .left_0()
                        .right_0()
                        .justify_center()
                        .child(controls),
                )
            });

        col()
            .id("image-lightbox")
            .role(Role::Dialog)
            .aria_label(t.tr("Image preview", "图片预览"))
            .absolute()
            .inset_0()
            .occlude()
            .bg(scrim)
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    let Some(lb) = this.composer.lightbox.as_mut() else {
                        return;
                    };
                    if let Some(last) = lb.dragging {
                        if !event.dragging() {
                            lb.dragging = None;
                            cx.notify();
                            return;
                        }
                        let delta = event.position - last;
                        lb.dragging = Some(event.position);
                        lb.pan = clamp_pan(lb.pan + delta, disp_w, disp_h, avail_w, avail_h);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(lb) = this.composer.lightbox.as_mut()
                        && lb.dragging.take().is_some()
                    {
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
                    && let Some(lb) = this.composer.lightbox.as_mut()
                    && lb.step_zoom(dy > 0.)
                {
                    cx.notify();
                }
            }))
            .child(top_bar)
            .child(stage)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gallery_navigation_clears_the_previous_image_and_stops_at_both_ends() {
        let t = Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let gallery = Gallery {
            session_ix: 5,
            pictures: Arc::from([
                Picture::file("a.png".to_owned()),
                Picture::file("b.png".to_owned()),
            ]),
            index: 0,
        };
        let first = ImagePreview::from_bytes(Arc::from(
            &include_bytes!("../../assets/kettu-apple-touch-icon.png")[..],
        ))
        .unwrap();
        let mut lb = ImageLightbox::new("a.png".to_owned(), Preview::Ready(first), Some(gallery));
        assert!(lb.step_zoom(true));
        lb.pan = point(px(10.), px(22.));
        lb.dragging = Some(lb.pan);
        lb.copied = true;
        assert!(!lb.step_image(-1, t));
        assert!(lb.preview().is_some());
        assert!(lb.step_image(1, t));
        assert_eq!(lb.name, "b.png");
        assert!(matches!(lb.image, Preview::Loading));
        assert!(lb.preview().is_none());
        assert_eq!(lb.zoom_pct, 100);
        assert_eq!(lb.pan, point(px(0.), px(0.)));
        assert!(lb.dragging.is_none());
        assert!(!lb.copied);
        assert!(!lb.step_zoom(true));
        assert!(!lb.step_image(1, t));
        lb.image = Preview::Failed("Could not load image");
        assert!(lb.preview().is_none());
        assert!(lb.step_image(-1, t));
        assert_eq!(lb.name, "a.png");
        assert!(matches!(lb.image, Preview::Loading));
    }

    #[test]
    fn zoom_steps_clamp_at_bounds() {
        assert_eq!(step_zoom_pct(100, true), 125);
        assert_eq!(step_zoom_pct(100, false), 75);
        assert_eq!(step_zoom_pct(MIN_ZOOM, false), MIN_ZOOM);
        assert_eq!(step_zoom_pct(MAX_ZOOM, true), MAX_ZOOM);
    }

    #[test]
    fn fitted_size_keeps_small_images_native_and_scales_large_ones() {
        assert_eq!(
            fitted_image_size(Some((639, 214)), 1400., 800., 100),
            (639., 214.)
        );
        assert_eq!(
            fitted_image_size(Some((639, 214)), 1400., 800., 200),
            (1278., 428.)
        );
        assert_eq!(
            fitted_image_size(Some((2000, 1000)), 1000., 800., 100),
            (1000., 500.)
        );
    }

    #[test]
    fn suggested_filename_sanitizes_and_adds_extension() {
        assert_eq!(suggested_image_filename("图片 1.png", "png"), "图片 1.png");
        assert_eq!(suggested_image_filename("shot", "png"), "shot.png");
        assert_eq!(suggested_image_filename("a/b:c.jpg", "jpg"), "a_b_c.jpg");
        assert_eq!(suggested_image_filename("...", "webp"), "image.webp");
    }

    #[test]
    fn mermaid_lightbox_supports_zoom_toggle_and_reset() {
        let diag = Arc::new(kettu_markdown::parse_mermaid("flowchart LR\nA --> B").unwrap());
        let mut lb = ImageLightbox::new_mermaid(
            "Flowchart".to_owned(),
            42,
            "flowchart LR\nA --> B".into(),
            diag,
        );
        assert!(lb.has_content());
        assert!(lb.preview().is_none());
        assert_eq!(lb.zoom_pct, 100);
        assert!(lb.step_zoom(true));
        assert_eq!(lb.zoom_pct, 125);
        lb.toggle_zoom();
        assert_eq!(lb.zoom_pct, 100);
        lb.toggle_zoom();
        assert_eq!(lb.zoom_pct, 200);
        lb.reset_zoom();
        assert_eq!(lb.zoom_pct, 100);
    }
}
