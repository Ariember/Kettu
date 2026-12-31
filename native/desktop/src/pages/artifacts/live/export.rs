//! Single-file export controls, Copy Markdown button, and export result/error banners.
use gpui::{Div, div, prelude::*, px};

use crate::{
    Workbench,
    artifacts_live::{ArtifactContent, ArtifactDetail, export::ExportFormat},
    pages::kit::action_btn,
    ui::{col, icon, row},
};

use super::{notice_banner, viewer::menu_row};

impl Workbench {
    pub(super) fn render_live_export_actions(
        &self,
        detail: &ArtifactDetail,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        if detail.summary.deleted_at.is_some()
            || matches!(
                &detail.content,
                ArtifactContent::TooLarge { .. }
                    | ArtifactContent::Empty {}
                    | ArtifactContent::Unsupported {}
            )
        {
            return None;
        }
        let formats = ExportFormat::for_kind(detail.summary.kind);
        let is_doc = matches!(&detail.content, ArtifactContent::Document { .. });
        if formats.is_empty() && !is_doc {
            return None;
        }

        let t = self.theme;
        let busy_format = self
            .live_artifacts
            .export_in_flight
            .as_ref()
            .map(|p| p.format);
        let any_busy = busy_format.is_some();

        let mut bar = col().w_full().min_w_0().gap(px(2.));
        if is_doc {
            bar = bar.child(
                menu_row(
                    "live-art-copy-md",
                    "Copy01Icon",
                    t.tr("Copy Markdown", "复制 Markdown"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_artifacts.viewer.menu = None;
                    this.copy_live_document_markdown(cx);
                })),
            );
        }

        for (idx, &fmt) in formats.iter().enumerate() {
            let label = if busy_format == Some(fmt) {
                t.tr("Exporting…", "导出中…")
            } else {
                fmt.button_label(t)
            };
            bar = bar.child(
                menu_row(format!("live-art-export-{idx}"), "Download04Icon", label, t)
                    .when(any_busy, |el| el.opacity(0.55))
                    .when(!any_busy, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.viewer.menu = None;
                            this.request_live_artifact_export(fmt, cx);
                        }))
                    }),
            );
        }

        Some(bar)
    }

    pub(super) fn render_live_export_banners(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        if let Some(msg) = self.live_artifacts.export_error.clone() {
            return Some(notice_banner(
                "Alert02Icon",
                t.tr("Export unavailable", "无法导出"),
                msg,
                true,
                t,
                Some(
                    action_btn(
                        "live-art-export-err-dismiss",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.export_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }
        if let Some(msg) = self.live_artifacts.export_notice.clone() {
            return Some(
                col().w_full().min_w_0().child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(10.0))
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("success-tint"))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(icon("CheckmarkCircle02Icon", 16.0, t.c("success")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(msg),
                                ),
                        )
                        .child(
                            action_btn(
                                "live-art-export-ok-dismiss",
                                Some("Cancel01Icon"),
                                t.tr("Dismiss", "关闭"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.export_notice = None;
                                cx.notify();
                            })),
                        ),
                ),
            );
        }
        None
    }
}
