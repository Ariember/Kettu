//! Project file sync status strip and two-step confirmed `artifacts.stopSync` banners.
use gpui::{Div, FontWeight, div, prelude::*, px};

use crate::{
    Workbench,
    artifacts_live::{ArtifactDetail, LiveKind, artifact_error_label},
    pages::kit::{action_btn, pill_badge, surface_card},
    ui::{col, icon, row},
};

use super::notice_banner;

impl Workbench {
    pub(super) fn render_live_sync_strip(
        &self,
        detail: &ArtifactDetail,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let project_file = self
            .live_artifacts
            .synced_project_file(&detail.summary.id)?;
        let t = self.theme;
        let busy = self.live_artifacts.stop_sync_in_flight.is_some();
        let can_stop = detail.summary.kind == LiveKind::Document
            && detail.summary.deleted_at.is_none()
            && !detail.summary.editing
            && detail.summary.project.is_some()
            && detail.version >= detail.latest_version
            && !busy;
        let path_text = project_file.to_owned();

        Some(
            surface_card(t)
                .w_full()
                .min_w_0()
                .px(px(14.0))
                .py(px(10.0))
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(icon("FolderMark", 14.0, t.c("kind-document")))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Synced to project file", "已同步到项目文件")),
                                )
                                .child(pill_badge(
                                    path_text,
                                    t.c("kind-document-tint"),
                                    t.c("kind-document"),
                                ))
                                .when(detail.summary.editing, |el| {
                                    el.child(pill_badge(
                                        t.tr("Writing…", "正在写入…"),
                                        t.c("success-tint"),
                                        t.c("success"),
                                    ))
                                }),
                        )
                        .child(
                            action_btn(
                                "live-art-stop-sync-ask",
                                Some("Cancel01Icon"),
                                if busy {
                                    t.tr("Stopping…", "停止中…")
                                } else {
                                    t.tr("Stop syncing…", "停止同步…")
                                },
                                false,
                                t,
                            )
                            .when(!can_stop, |el| el.opacity(0.45))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if can_stop {
                                        this.ask_live_artifact_stop_sync(cx);
                                    }
                                },
                            )),
                        ),
                ),
        )
    }

    pub(super) fn render_live_sync_banners(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let busy = self.live_artifacts.stop_sync_in_flight.is_some();
        let mut stack = col().w_full().min_w_0().gap(px(8.0));
        let mut has_any = false;

        if let Some(confirm) = self.live_artifacts.confirm_stop_sync.clone() {
            has_any = true;
            let body = if t.zh {
                format!(
                    "确认停止将「{}」(v{}) 同步到项目文件 {} 吗？后续版本将不再写入该文件；当前产物和项目中的本地文件均不会被删除。",
                    confirm.title, confirm.version, confirm.project_file
                )
            } else {
                format!(
                    "Stop syncing “{}” (v{}) to {}? Future versions will no longer be written there; neither this artifact nor the local project file will be deleted.",
                    confirm.title, confirm.version, confirm.project_file
                )
            };
            stack = stack.child(notice_banner(
                "InformationCircleIcon",
                t.tr("Stop syncing to project file?", "停止同步到项目文件？"),
                body,
                false,
                t,
                Some(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "live-art-stop-sync-cancel",
                                None,
                                t.tr("Cancel", "取消"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.confirm_stop_sync = None;
                                this.live_artifacts.stop_sync_error = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            action_btn(
                                "live-art-stop-sync-confirm",
                                Some("Cancel01Icon"),
                                if busy {
                                    t.tr("Stopping…", "停止中…")
                                } else {
                                    t.tr("Stop syncing", "确认停止同步")
                                },
                                true,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.55))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_live_artifact_stop_sync(cx);
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(code) = self.live_artifacts.stop_sync_error.clone() {
            has_any = true;
            let can_retry = self.live_artifacts.confirm_stop_sync.is_some() && !busy;
            let retry_id = self
                .live_artifacts
                .detail
                .as_ref()
                .map(|d| d.summary.id.clone());
            stack = stack.child(notice_banner(
                "Alert02Icon",
                t.tr("Could not stop syncing", "无法停止同步"),
                artifact_error_label(&code, t),
                true,
                t,
                Some(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "live-art-stop-sync-retry",
                                Some("RefreshIcon"),
                                t.tr("Retry", "重试"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if can_retry {
                                        this.confirm_live_artifact_stop_sync(cx);
                                    } else if let Some(art_id) = retry_id.clone() {
                                        this.live_artifacts.stop_sync_error = None;
                                        this.request_live_artifact_read(art_id, None, false, cx);
                                    }
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "live-art-stop-sync-err-dismiss",
                                Some("Cancel01Icon"),
                                t.tr("Dismiss", "关闭"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.stop_sync_error = None;
                                cx.notify();
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(msg) = self.live_artifacts.stop_sync_notice.clone() {
            has_any = true;
            stack = stack.child(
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
                            "live-art-stop-sync-ok-dismiss",
                            Some("Cancel01Icon"),
                            t.tr("Dismiss", "关闭"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.stop_sync_notice = None;
                            cx.notify();
                        })),
                    ),
            );
        }

        has_any.then_some(stack)
    }
}
