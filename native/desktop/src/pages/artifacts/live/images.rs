//! Native inline image frame rendering for documents, slides, and the artifact Files tab.
//! Loads bounded raster images asynchronously via `artifacts_live::images` and opens the
//! native fullscreen lightbox on click; never renders SVG/HTML or fabricates previews.
use gpui::{Div, FontWeight, ObjectFit, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    artifacts_live::{
        format_bytes_short,
        images::{ImageEntry, is_artifact_image_path},
    },
    pages::kit::{action_btn, pill_badge, surface_card},
    ui::{Theme, col, icon, row},
};

fn image_display_name(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ImageStore {
    FullPage,
    DeckPane,
}

pub(super) struct ImageBoxSpec<'a> {
    pub(super) id_prefix: &'static str,
    pub(super) index: usize,
    pub(super) path: &'a str,
    pub(super) alt: Option<&'a str>,
    pub(super) max_h: f32,
    pub(super) store: ImageStore,
}

impl Workbench {
    pub(super) fn render_live_image_box(
        &self,
        id_prefix: &'static str,
        index: usize,
        path: &str,
        alt: Option<&str>,
        max_h: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        self.render_live_image_box_with(
            ImageBoxSpec {
                id_prefix,
                index,
                path,
                alt,
                max_h,
                store: ImageStore::FullPage,
            },
            cx,
        )
    }

    pub(super) fn render_live_image_box_with(
        &self,
        spec: ImageBoxSpec<'_>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let ImageBoxSpec {
            id_prefix,
            index,
            path,
            alt,
            max_h,
            store,
        } = spec;
        let t = self.theme;
        if !is_artifact_image_path(path) {
            return col();
        }
        let path_owned = path.to_owned();
        let display_name = image_display_name(path).to_owned();
        let caption: SharedString = alt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| display_name.clone())
            .into();

        let entry = match store {
            ImageStore::FullPage => self.live_artifacts.images.entry(path),
            ImageStore::DeckPane => self.live_artifacts.deck.images.entry(path),
        };
        match entry {
            Some(ImageEntry::Ready(preview)) => {
                let meta = preview.meta_label();
                let open_path = path_owned.clone();
                let img_h = preview
                    .dimensions()
                    .map(|(w, h)| {
                        let ratio = (h as f32) / (w.max(1) as f32);
                        (360.0 * ratio).clamp(120.0, max_h)
                    })
                    .unwrap_or(max_h.min(240.0));
                surface_card(t)
                    .w_full()
                    .min_w_0()
                    .p(px(10.0))
                    .gap(px(8.0))
                    .bg(t.c("bg-app"))
                    .child(
                        div()
                            .id((id_prefix, index))
                            .w_full()
                            .h(px(img_h))
                            .rounded(px(8.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(move |this, _, window, cx| match store {
                                ImageStore::FullPage => {
                                    this.open_live_artifact_image_lightbox(&open_path, window, cx);
                                }
                                ImageStore::DeckPane => {
                                    this.open_live_deck_image_lightbox(&open_path, window, cx);
                                }
                            }))
                            .child(
                                gpui::img(preview.image())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.0))
                                    .child(icon("Image01Icon", 13.0, t.c("text-tertiary")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-secondary"))
                                            .child(caption),
                                    ),
                            )
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(6.0))
                                    .child(pill_badge(meta, t.c("bg-subtle"), t.c("text-tertiary")))
                                    .child(
                                        action_btn(
                                            (id_prefix, index + 10_000),
                                            Some("Search01Icon"),
                                            t.tr("Inspect", "查看大图"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| match store {
                                                ImageStore::FullPage => {
                                                    this.open_live_artifact_image_lightbox(
                                                        &path_owned,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                                ImageStore::DeckPane => {
                                                    this.open_live_deck_image_lightbox(
                                                        &path_owned,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    ),
                            ),
                    )
            }
            Some(ImageEntry::Loading) => surface_card(t)
                .w_full()
                .min_w_0()
                .p(px(12.0))
                .gap(px(8.0))
                .bg(t.c("bg-app"))
                .child(
                    div()
                        .w_full()
                        .h(px(96.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-subtle"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(icon("Image01Icon", 16.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(if t.zh {
                                    format!("正在加载图片 {display_name}…")
                                } else {
                                    format!("Loading image {display_name}…")
                                }),
                        ),
                ),
            Some(ImageEntry::TooLarge {
                size,
                max_bytes,
                dimensions,
            }) => {
                let dim_text = dimensions
                    .map(|(w, h)| format!("{w} × {h} · "))
                    .unwrap_or_default();
                let msg = if t.zh {
                    format!(
                        "{dim_text}{}，超出原生图片预览上限（{} / 16.7M 像素）。",
                        format_bytes_short(*size),
                        format_bytes_short(*max_bytes)
                    )
                } else {
                    format!(
                        "{dim_text}{}, above native image preview limits ({} / 16.7M px).",
                        format_bytes_short(*size),
                        format_bytes_short(*max_bytes)
                    )
                };
                render_image_notice_card(t, &caption, &msg, None)
            }
            Some(ImageEntry::Animated { size, dimensions }) => {
                let dim_text = dimensions
                    .map(|(w, h)| format!("{w} × {h} · "))
                    .unwrap_or_default();
                let msg = if t.zh {
                    format!(
                        "{dim_text}{}，暂不解码动态图片以保护桌面端性能。",
                        format_bytes_short(*size)
                    )
                } else {
                    format!(
                        "{dim_text}{}, animated images are skipped in the native reader.",
                        format_bytes_short(*size)
                    )
                };
                render_image_notice_card(t, &caption, &msg, None)
            }
            Some(ImageEntry::Unsupported { size }) => {
                let msg = if t.zh {
                    format!(
                        "{}，图片格式不支持或内容校验未通过，未渲染。",
                        format_bytes_short(*size)
                    )
                } else {
                    format!(
                        "{}, image format is unsupported or failed verification.",
                        format_bytes_short(*size)
                    )
                };
                render_image_notice_card(t, &caption, &msg, None)
            }
            Some(ImageEntry::Error(code)) => {
                let msg = self.image_entry_error_label(code);
                let retry_path = path_owned.clone();
                render_image_notice_card(
                    t,
                    &caption,
                    msg,
                    Some(
                        action_btn(
                            (id_prefix, index + 20_000),
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| match store {
                            ImageStore::FullPage => {
                                this.retry_live_artifact_image(retry_path.clone(), cx);
                            }
                            ImageStore::DeckPane => {
                                this.retry_live_deck_image(retry_path.clone(), cx);
                            }
                        }))
                        .into_any_element(),
                    ),
                )
            }
            None => {
                let load_path = path_owned.clone();
                render_image_notice_card(
                    t,
                    &caption,
                    t.tr(
                        "Click to load this artifact image natively.",
                        "点击按需加载并查看此产物图片。",
                    ),
                    Some(
                        action_btn(
                            (id_prefix, index + 30_000),
                            Some("Image01Icon"),
                            t.tr("Load image", "加载图片"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| match store {
                            ImageStore::FullPage => {
                                this.request_live_artifact_image(load_path.clone(), cx);
                            }
                            ImageStore::DeckPane => {
                                this.request_live_deck_image(load_path.clone(), cx);
                            }
                        }))
                        .into_any_element(),
                    ),
                )
            }
        }
    }
}

fn render_image_notice_card(
    t: Theme,
    caption: &SharedString,
    body: &str,
    action: Option<gpui::AnyElement>,
) -> Div {
    surface_card(t)
        .w_full()
        .min_w_0()
        .p(px(12.0))
        .bg(t.c("bg-app"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("Image01Icon", 15.0, t.c("text-tertiary")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(caption.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .whitespace_normal()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(body.to_owned()),
                                ),
                        ),
                )
                .when_some(action, |el, btn| el.child(btn)),
        )
}
