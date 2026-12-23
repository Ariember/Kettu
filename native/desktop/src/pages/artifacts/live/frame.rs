//! GPUI controls and status banner for running an artifact in the real isolated interactive
//! WebView2 window (Windows) or reporting explicit platform boundaries elsewhere.
use gpui::{Div, FontWeight, div, prelude::*, px};

use crate::{
    Workbench,
    artifacts_live::{
        ArtifactDetail, artifact_error_label, frame::FrameStatus,
        frame_window::supports_native_frame_window,
    },
    pages::kit::{action_btn, pill_badge, surface_card},
    ui::{col, icon, row},
};

use super::notice_banner;

impl Workbench {
    /// One-click button to run the artifact's interactive view in an isolated WebView2 window.
    /// Never inserts extra confirmation prompts.
    pub(super) fn render_live_frame_launch_btn(
        &self,
        id: &'static str,
        path_override: Option<String>,
        label_en: &'static str,
        label_zh: &'static str,
        primary: bool,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let opening = matches!(self.live_artifacts.frame.status, FrameStatus::Opening);
        action_btn(
            id,
            Some("BrowserIcon"),
            if opening {
                t.tr("Opening…", "正在打开…")
            } else {
                t.tr(label_en, label_zh)
            },
            primary,
            t,
        )
        .when(opening, |el| el.opacity(0.6))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_live_artifact_frame(path_override.clone(), cx);
        }))
    }

    /// Shows the live WebView2 session status, recent page runtime error logs, or explicit
    /// non-Windows / runtime-unavailable diagnostics.
    pub(super) fn render_live_frame_banner(
        &self,
        detail: &ArtifactDetail,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let frame = &self.live_artifacts.frame;
        if frame.artifact_id.as_deref() != Some(detail.summary.id.as_str()) {
            return None;
        }
        match &frame.status {
            FrameStatus::Idle => None,
            FrameStatus::Opening => Some(
                surface_card(t)
                    .w_full()
                    .min_w_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .gap(px(8.0))
                                    .child(icon("BrowserIcon", 14.0, t.c("kind-web")))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr(
                                                "Launching isolated interactive WebView2 window…",
                                                "正在启动隔离交互 WebView2 窗口…",
                                            )),
                                    ),
                            )
                            .child(
                                action_btn(
                                    "live-art-frame-cancel-open",
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.close_live_artifact_frame(cx);
                                    },
                                )),
                            ),
                    ),
            ),
            FrameStatus::Live => {
                let mut card = surface_card(t)
                    .w_full()
                    .min_w_0()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .border_color(t.c("control-on"))
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(icon("BrowserIcon", 14.0, t.c("kind-web")))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr(
                                                "Interactive WebView2 window active",
                                                "交互 WebView2 窗口运行中",
                                            )),
                                    )
                                    .child(pill_badge(
                                        format!("{} · v{}", frame.path, frame.version),
                                        t.c("bg-subtle"),
                                        t.c("text-secondary"),
                                    ))
                                    .when_some(frame.selected_summary.clone(), |el, picked| {
                                        el.child(pill_badge(
                                            picked,
                                            t.c("kind-web-tint"),
                                            t.c("kind-web"),
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        action_btn(
                                            "live-art-frame-reload",
                                            Some("RefreshIcon"),
                                            t.tr("Reload", "刷新窗口"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                let path = this.live_artifacts.frame.path.clone();
                                                let opt = (!path.is_empty()).then_some(path);
                                                this.open_live_artifact_frame(opt, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        action_btn(
                                            "live-art-frame-close",
                                            Some("Cancel01Icon"),
                                            t.tr("Close window", "关闭窗口"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.close_live_artifact_frame(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    );

                if !frame.logs.is_empty() {
                    let mut log_col = col()
                        .w_full()
                        .p(px(8.0))
                        .gap(px(3.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"));
                    for line in &frame.logs {
                        log_col = log_col.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(11.0))
                                .text_color(t.c("danger"))
                                .child(line.clone()),
                        );
                    }
                    card = card.child(log_col);
                }

                Some(card)
            }
            FrameStatus::Error(code) => {
                let (title, body) = if code == "unsupported_op" || !supports_native_frame_window() {
                    (
                        t.tr(
                            "Interactive WebView2 window requires Windows",
                            "实时交互 WebView2 窗口仅支持 Windows",
                        ),
                        t.tr(
                            "This platform does not host an isolated WebView2 runtime. Native GPUI rendering, Tweaks, Element editing, Canvas ops, and comments remain fully available below.",
                            "当前平台没有受支持的隔离 WebView2 运行时，因此无法直接执行交互 HTML；下方原生视图、参数调节、元素编辑、画布操作与评论均可正常使用。",
                        ),
                    )
                } else if code == "agent_unavailable" {
                    (
                        t.tr("WebView2 runtime unavailable", "未检测到 WebView2 运行时"),
                        t.tr(
                            "Install Microsoft Edge WebView2 Runtime to run interactive HTML artifacts in an isolated window.",
                            "请安装 Microsoft Edge WebView2 Runtime 后重试；当前仍可使用原生视图与编辑功能。",
                        ),
                    )
                } else {
                    (
                        t.tr("Could not open interactive view", "无法打开交互视图"),
                        artifact_error_label(code, t),
                    )
                };
                Some(notice_banner(
                    "Alert02Icon",
                    title,
                    body,
                    true,
                    t,
                    Some(
                        action_btn(
                            "live-art-frame-err-dismiss",
                            Some("Cancel01Icon"),
                            t.tr("Dismiss", "关闭"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.frame.status = FrameStatus::Idle;
                            cx.notify();
                        }))
                        .into_any_element(),
                    ),
                ))
            }
        }
    }
}
