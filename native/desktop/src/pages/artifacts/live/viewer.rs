//! The title bar and floating controls stay native, including above embedded content.
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Role, SharedString, Stateful, Window,
    WindowControlArea, div, prelude::*, px,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};

use super::{PageMetrics, loading_skeleton, notice_banner, now_ms};
use crate::{
    Page, Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, ArtifactSummary, DetailTab, LiveKind,
        artifact_error_label,
        frame::{FrameStatus, InlineMode},
        viewer::{Menu, PageWidth, project_entries},
    },
    layout::{CAPTION_ROOM, HEADER},
    pages::kit::{action_btn, agent_display_name, seg_track, thumb_shadow},
    ui::{self, Theme, col, icon, row},
};

fn control(
    id: impl Into<SharedString>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    labelled: bool,
    active: bool,
    t: Theme,
) -> Stateful<Div> {
    let id = id.into();
    let label = label.into();
    let fg = t.c(if active {
        "text-primary"
    } else {
        "shell-muted"
    });
    ui::test_target(row(), &id)
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .flex_none()
        .h(px(30.))
        .px(px(if labelled { 9. } else { 7. }))
        .gap(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .text_size(px(t.ui))
        .whitespace_nowrap()
        .text_color(fg)
        .when(active, |b| b.bg(t.c("bg-selected")))
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .active(|s| s.bg(t.c("bg-selected")))
        .focus_visible(|s| s.border_1().border_color(t.c("focus")))
        .child(icon(glyph, 15., fg))
        .when(labelled, |b| {
            b.child(div().min_w_0().truncate().child(label.clone()))
        })
        .when(!labelled, |b| {
            b.tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        })
}

fn kind_mark(kind: LiveKind, size: f32, t: Theme) -> Div {
    let (ink, tint) = kind.colors(t);
    row()
        .size(px(size))
        .flex_none()
        .rounded(px(6.))
        .justify_center()
        .bg(tint)
        .child(icon(kind.icon_name(), size * 0.64, ink))
}

impl Workbench {
    fn viewer_summary(&self) -> Option<&ArtifactSummary> {
        let state = &self.live_artifacts;
        let id = state.selected_id.as_deref()?;
        state
            .detail
            .as_ref()
            .map(|d| &d.summary)
            .filter(|a| a.id == id)
            .or_else(|| {
                state
                    .items
                    .iter()
                    .chain(&state.deleted)
                    .find(|a| a.id == id)
            })
    }

    fn toggle_artifact_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let state = &mut self.live_artifacts;
        state.slides_presenting = false;
        state.plugin_menu_open = false;
        state.viewer.menu = (state.viewer.menu != Some(menu)).then_some(menu);
        if state.viewer.menu == Some(Menu::Share) && !self.is_remote_workspace() {
            self.send_publishing("artifactSharing", serde_json::json!({}), cx);
        }
        cx.notify();
    }

    pub(super) fn show_artifact_inspector(&mut self, tab: DetailTab, cx: &mut Context<Self>) {
        if self.live_artifacts.viewer.mode == InlineMode::Comment
            && self.artifact_navigation_blocked(cx)
        {
            self.live_artifacts.viewer.menu = None;
            return;
        }
        let state = &mut self.live_artifacts;
        state.slides_presenting = false;
        state.viewer.menu = None;
        if state.viewer.mode == InlineMode::Comment && tab != DetailTab::Comments {
            state.clear_comment_editor();
            state.viewer.mode = InlineMode::View;
        }
        state.inspector_scroll.set_offset(Default::default());
        state.viewer.inspector = !state.viewer.inspector || state.side_tab != tab;
        state.side_tab = tab;
        cx.notify();
    }

    pub(crate) fn artifact_viewer_header(
        &self,
        width: f32,
        title_shift: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let start = self.header_left_padding(self.layout.collapsed || self.layout.narrow, 6.);
        let end = crate::shell::header_right_padding(crate::layout::HAS_CAPTION_BUTTONS);
        let room = width - start - end;
        let labels = room >= 810.;
        let tight = room < COMPACT_HEADER;
        let state = &self.live_artifacts;
        let menu = state.viewer.menu;
        let current = self.viewer_summary();
        let detail = state.detail.as_ref();
        let title: SharedString = current
            .map(|a| a.title.clone().into())
            .unwrap_or_else(|| t.tr("Artifact", "产物").into());
        let back = control(
            "live-art-back",
            "ArrowLeft01Icon",
            t.tr("Back to artifacts", "返回产物"),
            false,
            false,
            t,
        )
        .on_click(cx.listener(|this, _, _, cx| this.close_live_artifact_detail(cx)));
        let trigger = ui::test_target(row(), "artifact-switcher")
            .id("artifact-switcher")
            .role(Role::Button)
            .aria_label(title.clone())
            .focusable()
            .tab_stop(true)
            .h(px(32.))
            .min_w_0()
            .max_w(px(284.))
            .px(px(7.))
            .gap(px(7.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(t.ui))
            .text_color(t.c("shell-strong"))
            .font_weight(FontWeight::SEMIBOLD)
            .when(menu == Some(Menu::Switcher), |b| b.bg(t.c("bg-selected")))
            .hover(|b| b.bg(t.c("bg-hover")))
            .focus_visible(|s| s.border_1().border_color(t.c("focus")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_artifact_menu(Menu::Switcher, window, cx)
            }))
            .when_some(current, |b, a| b.child(kind_mark(a.kind, 22., t)))
            .child(div().min_w_0().truncate().child(title))
            .child(icon("ArrowDown01Icon", 11., t.c("shell-muted")));
        let drag = || {
            div()
                .flex_1()
                .min_w(px(6.))
                .h_full()
                .window_control_area(WindowControlArea::Drag)
        };
        let mut lead = row()
            .min_w_0()
            .flex_1()
            .h_full()
            .gap(px(2.))
            .child(back)
            .child(trigger);
        if !tight && let Some(d) = detail {
            let at = d
                .versions
                .iter()
                .find(|v| v.version == d.version)
                .map_or(d.summary.updated_at, |v| v.created_at);
            let version = if d.version < d.latest_version {
                format!("v{} / v{}", d.version, d.latest_version)
            } else if labels {
                format!(
                    "v{} · {}",
                    d.version,
                    crate::thread::format_came_at(at, now_ms(), t.zh)
                )
            } else {
                format!("v{}", d.version)
            };
            lead = lead.child(
                ui::test_target(row(), "artifact-version")
                    .id("artifact-version")
                    .role(Role::Button)
                    .aria_label(t.tr("Version history", "版本历史"))
                    .focusable()
                    .tab_stop(true)
                    .h(px(28.))
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .cursor_pointer()
                    .hover(|b| b.bg(t.c("bg-hover")))
                    .focus_visible(|b| b.border_1().border_color(t.c("focus")))
                    .child(version)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_artifact_inspector(DetailTab::Versions, cx)
                    })),
            );
        }
        let mut tools = row()
            .h_full()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .justify_end()
            .child(drag());
        if let Some(d) = detail {
            if d.summary.deleted_at.is_none() && !tight {
                for (id, kind, glyph, label) in [
                    (
                        "artifact-share",
                        Menu::Share,
                        "Share08Icon",
                        t.tr("Share", "分享"),
                    ),
                    (
                        "artifact-export",
                        Menu::Export,
                        "Download04Icon",
                        t.tr("Export", "导出"),
                    ),
                ] {
                    tools = tools.child(
                        control(id, glyph, label, labels, menu == Some(kind), t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.toggle_artifact_menu(kind, window, cx)
                            }),
                        ),
                    );
                }
            }
            tools = tools.child(
                control(
                    "artifact-more",
                    "MoreHorizontalIcon",
                    t.tr("More", "更多"),
                    false,
                    menu == Some(Menu::More),
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_artifact_menu(Menu::More, window, cx)
                })),
            );
        }
        row()
            .id("artifact-viewer-header")
            .h(px(HEADER))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .flex_none()
            .min_w_0()
            .w_full()
            .pl(px(start))
            .pr(px(end))
            .ml(px(title_shift))
            .child(lead.child(drag()))
            .when_some(detail, |b, d| {
                b.child(self.artifact_mode_pill(d, tight, cx))
            })
            .child(tools)
            .into_any_element()
    }

    fn artifact_mode_pill(
        &self,
        detail: &ArtifactDetail,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let viewer = self.live_artifacts.viewer;
        let mut track = seg_track(t).flex_none();
        for (mode, id, glyph, label, available) in [
            (
                InlineMode::View,
                "artifact-mode-view",
                "ViewIcon",
                t.tr("View", "查看"),
                true,
            ),
            (
                InlineMode::Comment,
                "artifact-mode-comment",
                "Comment01Icon",
                t.tr("Comment", "评论"),
                detail.can_comment(),
            ),
            (
                InlineMode::Edit,
                "artifact-mode-edit",
                "PencilEdit02Icon",
                t.tr("Edit", "编辑"),
                detail.can_edit(),
            ),
        ] {
            let active = mode == viewer.mode;
            let enabled = available
                && !self.live_artifacts.is_detail_loading()
                && (!self.live_artifacts.is_action_busy() || active);
            let ink = t.c(if active {
                "segment-text-active"
            } else {
                "segment-text"
            });
            let tip = if enabled {
                label
            } else if self.live_artifacts.is_detail_loading() {
                t.tr("Loading…", "载入中…")
            } else if self.live_artifacts.is_action_busy() {
                t.tr("Saving…", "正在保存…")
            } else if detail.version < detail.latest_version {
                t.tr("Switch to the latest version first", "请先切换到最新版本")
            } else if detail.summary.editing {
                t.tr("The agent is editing this artifact", "智能体正在编辑此产物")
            } else {
                t.tr("This artifact is read-only", "此产物只读")
            };
            track = track.child(
                ui::test_target(row(), id)
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .h(px(25.))
                    .rounded(px(6.))
                    .gap(px(6.))
                    .px(px(if compact { 9. } else { 12. }))
                    .text_size(px(t.ui))
                    .text_color(ink)
                    .when(active, |b| {
                        b.bg(t.c("segment-thumb"))
                            .shadow(thumb_shadow(t))
                            .border_1()
                            .border_color(t.c("segment-thumb-border"))
                    })
                    .when(!enabled, |b| b.opacity(0.45))
                    .when(enabled, |b| {
                        b.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                            .when(!active, |b| b.hover(|s| s.bg(t.c("bg-hover"))))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.artifact_mode(mode, window, cx)
                            }))
                    })
                    .when(compact || !enabled, |b| {
                        b.tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                    })
                    .child(icon(glyph, 15., ink))
                    .when(!compact, |b| b.child(label)),
            );
        }
        track
    }

    pub(super) fn artifact_viewer_body(
        &mut self,
        metrics: PageMetrics,
        notices: Vec<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let w = metrics.width.max(0.);
        let h = metrics.height.max(0.);
        let mut page = col()
            .id("artifact-viewer")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if crate::keys::matches_binding(&event.keystroke, "Mod+S")
                    && this.live_artifacts.viewer.menu.is_none()
                    && this.live_artifacts.viewer.mode == InlineMode::Edit
                    && !this.live_artifacts.is_action_busy()
                    && this.live_artifacts.typed_edits_dirty(cx)
                {
                    cx.stop_propagation();
                    if this.live_artifacts.doc_edit.is_some() {
                        this.submit_live_document_edit(cx);
                    } else if this.live_artifacts.slide_edit.is_some() {
                        this.submit_live_slide_edit(cx);
                    } else if this.live_artifacts.sheet_cell_edit.is_some() {
                        this.submit_live_sheet_cell_edit(cx);
                    }
                }
            }))
            .relative()
            .w(px(w))
            .h(px(h))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-app"));
        if !notices.is_empty() {
            page = page.child(
                div()
                    .id("artifact-viewer-notices")
                    .flex_none()
                    .h_auto()
                    .max_h(px(if self.live_artifacts.detail.is_some() {
                        h * 0.45
                    } else {
                        h
                    }))
                    .overflow_y_scrollbar()
                    .child(
                        col()
                            .w_full()
                            .min_w_0()
                            .max_w(px(1100.))
                            .mx_auto()
                            .gap(px(8.))
                            .children(notices),
                    ),
            );
        }
        let viewer = self.live_artifacts.viewer;
        if self.live_artifacts.detail.is_some() {
            let side = viewer.inspector;
            let stacked = w < 720. && side;
            let side_w = if side && !stacked {
                (w * 0.33).clamp(302., 366.)
            } else {
                0.
            };
            let available = (w - side_w).max(0.);
            let reader = self.artifact_viewer_reader(available, cx);
            let mut split = if stacked {
                col()
            } else {
                row().items_stretch()
            };
            split = ui::test_target(split, "artifact-viewport")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .child(reader);
            if side && let Some(d) = self.live_artifacts.detail.as_ref() {
                split = split.child(
                    col()
                        .flex_none()
                        .min_w_0()
                        .min_h_0()
                        .when(stacked, |s| {
                            s.w_full().h(px((h * 0.44).min(320.))).border_t_1()
                        })
                        .when(!stacked, |s| s.w(px(side_w)).h_full().border_l_1())
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-surface"))
                        .child(
                            row()
                                .flex_none()
                                .justify_between()
                                .px(px(12.))
                                .pt(px(8.))
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(match self.live_artifacts.side_tab {
                                    DetailTab::Comments => t.tr("Comments", "评论"),
                                    DetailTab::Versions => t.tr("Version history", "版本历史"),
                                    DetailTab::Files => t.tr("Files", "文件"),
                                })
                                .child(
                                    control(
                                        "artifact-inspector-close",
                                        "Cancel01Icon",
                                        t.tr("Close", "关闭"),
                                        false,
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.artifact_viewer_escape(cx);
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .flex_1()
                                .min_h_0()
                                .child(
                                    div()
                                        .id("artifact-inspector-scroll")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.live_artifacts.inspector_scroll)
                                        .child(self.render_live_inspector(d, now_ms(), cx)),
                                )
                                .child(ui::scrollbar(
                                    "artifact-inspector-scrollbar",
                                    &self.live_artifacts.inspector_scroll,
                                    t,
                                )),
                        ),
                );
            }
            page = page.child(split);
        } else if self.live_artifacts.is_detail_loading() {
            page = page.child(div().mx_auto().mt(px(36.)).child(loading_skeleton(
                1,
                w.min(640.),
                14.,
                t,
            )));
        }
        if let Some(menu) = viewer.menu {
            page = page.child(self.artifact_menu(menu, w, h, cx));
        }
        page.into_any_element()
    }

    fn artifact_viewer_reader(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        let viewer = self.live_artifacts.viewer;
        let t = self.theme;
        let mut pane = col()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        let Some(detail) = &self.live_artifacts.detail else {
            return pane;
        };
        let is_web = matches!(detail.content, ArtifactContent::Web(_));
        #[cfg(windows)]
        let is_canvas = matches!(detail.content, ArtifactContent::Canvas(_));
        let embed = viewer.inline(detail) && !self.live_artifacts.frame.is_detached();
        if embed {
            let (_frame_w, zoom) = if is_web {
                viewer.frame_size(width)
            } else {
                (width, 100)
            };
            self.ensure_inline_artifact_frame(viewer.mode, zoom, cx);
            let frame = &self.live_artifacts.frame;
            #[cfg(windows)]
            let content = match &frame.status {
                FrameStatus::Native { html, has_script } => {
                    let generation = frame.generation;
                    Some(crate::static_html::artifact(
                        generation,
                        html.clone(),
                        *has_script,
                        zoom,
                        t,
                        cx.listener(move |this, _, _, cx| {
                            this.use_artifact_browser(generation, cx)
                        }),
                    ))
                }
                _ => frame
                    .inline_surface()
                    .map(|surface| surface.element(t).into_any_element()),
            };
            #[cfg(windows)]
            if let Some(content) = content {
                pane = pane
                    .when(_frame_w < width, |b| b.bg(t.c("bg-subtle")))
                    .child(
                        div()
                            .w(px(_frame_w))
                            .mx_auto()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(content),
                    );
                if is_web || is_canvas {
                    pane = pane.child(self.artifact_viewer_dock(width, is_web, cx));
                }
                return pane;
            }
            match &frame.status {
                FrameStatus::Error(code) => {
                    pane = pane.child(
                        notice_banner(
                            "Alert02Icon",
                            t.tr("Interactive preview unavailable", "无法载入交互预览"),
                            artifact_error_label(code, t),
                            true,
                            t,
                            Some(
                                action_btn(
                                    "artifact-retry-frame",
                                    Some("RefreshIcon"),
                                    t.tr("Retry", "重试"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.artifact_navigation_blocked(cx) {
                                        this.retry_inline_artifact_frame(cx);
                                    }
                                }))
                                .into_any_element(),
                            ),
                        )
                        .flex_none(),
                    );
                }
                FrameStatus::Opening => {
                    return pane.child(div().mt(px(34.)).mx_auto().child(loading_skeleton(
                        1,
                        width.min(650.),
                        14.,
                        t,
                    )));
                }
                _ => {}
            }
        }
        let Some(detail) = self.live_artifacts.detail.clone() else {
            return pane;
        };
        let pad = if width < 600. { 12. } else { 28. };
        let reader_w = (width - pad * 2. - ui::SCROLLBAR_WIDTH).clamp(0., 1120.);
        let reader = self.render_live_reader(&detail, reader_w, cx);
        pane.child(
            div()
                .id("live-art-reader-scroll")
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .py(px(20.))
                .px(px(pad))
                .child(div().w_full().max_w(px(reader_w)).mx_auto().child(reader)),
        )
    }

    fn artifact_overlay(&self, node: Div, _radius: f32, _modal: bool) -> Div {
        #[cfg(windows)]
        if let Some(surface) = self.live_artifacts.frame.inline_surface() {
            return node.child(surface.overlay(_radius, _modal));
        }
        node
    }

    fn artifact_viewer_dock(&self, width: f32, is_web: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let viewer = self.live_artifacts.viewer;
        let small = width < 680.;
        let wrap = width < 475.;
        let floating = || {
            row()
                .relative()
                .flex_none()
                .p(px(5.))
                .gap(px(2.))
                .border_1()
                .border_color(t.c("border-default"))
                .rounded(px(13.))
                .bg(t.c("bg-surface"))
                .shadow(ui::dialog_shadow(t))
        };
        let mut tools = floating();
        if is_web {
            for (id, preset, glyph, label) in [
                (
                    "artifact-width-fill",
                    PageWidth::Fill,
                    "ArrowHorizontalIcon",
                    t.tr("Fit width", "适应宽度"),
                ),
                (
                    "artifact-width-desktop",
                    PageWidth::Desktop,
                    "ComputerIcon",
                    t.tr("Desktop", "电脑"),
                ),
                (
                    "artifact-width-tablet",
                    PageWidth::Tablet,
                    "Tablet01Icon",
                    t.tr("Tablet", "平板"),
                ),
                (
                    "artifact-width-phone",
                    PageWidth::Phone,
                    "SmartPhone01Icon",
                    t.tr("Phone", "手机"),
                ),
            ] {
                let hint = preset
                    .pixels()
                    .map_or_else(|| label.to_owned(), |w| format!("{label} · {w} px"));
                tools = tools.child(
                    control(id, glyph, hint, false, viewer.width == preset, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.viewer.width = preset;
                            cx.notify();
                        }),
                    ),
                );
            }
        }
        tools = tools.child(
            control(
                "artifact-reload",
                "RefreshIcon",
                t.tr("Reload", "刷新"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.artifact_navigation_blocked(cx) {
                    this.retry_inline_artifact_frame(cx);
                }
            })),
        );
        if let Some(d) = &self.live_artifacts.detail
            && d.summary.deleted_at.is_none()
        {
            let agent = self
                .resolve_live_artifact_session_idx(d)
                .and_then(|i| self.sessions.get(i))
                .map(|s| agent_display_name(s.agent))
                .filter(|name| *name != "Agent")
                .unwrap_or_else(|| t.tr("agent", "智能体"));
            let ask = if t.zh {
                format!("问 {agent}")
            } else {
                format!("Ask {agent}")
            };
            tools = tools
                .child(
                    div()
                        .mx(px(4.))
                        .w(px(1.))
                        .h(px(17.))
                        .bg(t.c("border-default")),
                )
                .child(
                    control("artifact-ask", "SparklesIcon", ask, !small, false, t).on_click(
                        cx.listener(|this, _, window, cx| this.ask_about_live_artifact(window, cx)),
                    ),
                );
        }
        let tools = self.artifact_overlay(tools, 13., false);
        let mut dock = row()
            .absolute()
            .bottom(px(12.))
            .left_0()
            .right_0()
            .justify_center()
            .when(small, |bar| bar.gap(px(6.)))
            .when(wrap, |bar| bar.flex_col())
            .child(tools);
        if is_web {
            let mut zoom = floating();
            for (id, glyph, delta, label) in [
                (
                    "artifact-zoom-out",
                    "MinusSignIcon",
                    -10i32,
                    t.tr("Zoom out", "缩小"),
                ),
                (
                    "artifact-zoom-in",
                    "PlusSignIcon",
                    10i32,
                    t.tr("Zoom in", "放大"),
                ),
            ] {
                let next = (i32::from(viewer.zoom) + delta).clamp(50, 200) as u16;
                zoom = zoom.child(
                    control(id, glyph, label, false, false, t)
                        .when(next == viewer.zoom, |b| b.opacity(0.4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.viewer.zoom = next;
                            cx.notify();
                        })),
                );
                if delta < 0 {
                    zoom = zoom.child(
                        ui::test_target(row(), "artifact-zoom-reset")
                            .id("artifact-zoom-reset")
                            .role(Role::Button)
                            .aria_label(t.tr("Reset zoom", "重置缩放"))
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .w(px(52.))
                            .h(px(28.))
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_color(t.c("shell-ink"))
                            .text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.viewer.zoom = 100;
                                cx.notify();
                            }))
                            .child(format!("{}%", viewer.zoom)),
                    );
                }
            }
            dock = dock.child(self.artifact_overlay(
                zoom.when(!small, |z| z.absolute().right(px(12.)).bottom_0()),
                13.,
                false,
            ));
        }
        dock
    }

    fn artifact_menu(&self, menu: Menu, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let switcher = menu == Menu::Switcher;
        let box_w = (if switcher { 354_f32 } else { 264_f32 }).min((width - 16.).max(0.));
        let left = if switcher {
            self.header_left_padding(self.layout.collapsed || self.layout.narrow, 6.) + 30.
        } else {
            let caption = if crate::layout::HAS_CAPTION_BUTTONS {
                CAPTION_ROOM
            } else {
                0.
            };
            width - caption - box_w - 16.
        }
        .clamp(8., (width - box_w - 8.).max(8.));
        let mut panel = col().w_full().min_w_0().p(px(6.)).gap(px(2.));
        let detail = self.live_artifacts.detail.as_ref();
        match (menu, detail) {
            (Menu::Switcher, _) => {
                if let Some(a) = self.viewer_summary() {
                    panel = panel.child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(if a.project.is_some() {
                                t.tr("In this project", "这个项目里")
                            } else {
                                t.tr("No project", "无项目")
                            }),
                    );
                    let entries = project_entries(&self.live_artifacts.items, a);
                    for (idx, item) in entries.iter().enumerate() {
                        let current = item.id == a.id;
                        let target = item.id.clone();
                        panel = panel.child(
                            ui::test_target(row(), &format!("artifact-switch-{idx}"))
                                .id(("artifact-switch", idx))
                                .role(Role::Button)
                                .aria_label(item.title.clone())
                                .focusable()
                                .tab_stop(true)
                                .w_full()
                                .min_w_0()
                                .flex_none()
                                .h(px(35.))
                                .px(px(9.))
                                .gap(px(10.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary"))
                                .when(current, |s| s.font_weight(FontWeight::MEDIUM))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_artifacts.viewer.menu = None;
                                    if !current {
                                        this.open_live_artifact(target.clone(), cx);
                                    }
                                    cx.notify();
                                }))
                                .child(kind_mark(item.kind, 24., t))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .child(item.title.clone()),
                                )
                                .when(current, |s| {
                                    s.child(icon("Tick02Icon", 14., t.c("text-primary")))
                                })
                                .when(!current, |s| {
                                    s.child(
                                        div()
                                            .flex_none()
                                            .text_size(px(12.))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("v{}", item.version)),
                                    )
                                }),
                        );
                    }
                    let kind = a.kind;
                    let ask = match kind {
                        LiveKind::Web => {
                            t.tr("Ask an agent for a new page…", "让智能体新建一个网页…")
                        }
                        LiveKind::Canvas => {
                            t.tr("Ask an agent for a new canvas…", "让智能体新建一个画布…")
                        }
                        LiveKind::Document => {
                            t.tr("Ask an agent for a new document…", "让智能体新建一份文档…")
                        }
                        LiveKind::Slides => t.tr(
                            "Ask an agent for a new slide deck…",
                            "让智能体新建一份幻灯片…",
                        ),
                        LiveKind::Sheet => {
                            t.tr("Ask an agent for a new sheet…", "让智能体新建一张表格…")
                        }
                        LiveKind::Diagram => {
                            t.tr("Ask an agent for a new diagram…", "让智能体新建一张图…")
                        }
                    };
                    panel = panel.child(rule(t)).child(
                        menu_row("artifact-switch-new", "PlusSignIcon", ask, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.live_artifacts.viewer.menu = None;
                                this.ask_for_live_artifact(kind, window, cx);
                            }),
                        ),
                    );
                }
                panel = panel.child(rule(t)).child(
                    menu_row(
                        "artifact-switch-all",
                        "StackStarIcon",
                        t.tr("All artifacts", "全部产物"),
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.close_live_artifact_detail(cx);
                        if this.live_artifacts.selected_id.is_none() {
                            this.reset_live_gallery_filters(window, cx);
                        }
                    })),
                );
            }
            (Menu::Share, Some(d)) => panel = self.artifact_share_contents(panel, d, cx),
            (Menu::Export, Some(d)) => {
                if let Some(actions) = self.render_live_export_actions(d, cx) {
                    panel = panel.child(actions);
                } else {
                    panel = panel.child(
                        div()
                            .p(px(10.))
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("No export formats available.", "暂无可用的导出格式。")),
                    );
                }
            }
            (Menu::More, Some(d)) => {
                let room = width
                    - self.header_left_padding(self.layout.collapsed || self.layout.narrow, 6.)
                    - crate::shell::header_right_padding(crate::layout::HAS_CAPTION_BUTTONS);
                panel = self.artifact_more_contents(panel, d, room < COMPACT_HEADER, cx);
            }
            _ => {}
        }
        let popup = self.artifact_overlay(
            col()
                .absolute()
                .left(px(left))
                .top(px(1.))
                .w(px(box_w))
                .rounded(px(14.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .shadow(ui::dialog_shadow(t))
                .child(
                    div()
                        .id("artifact-menu-list")
                        .occlude()
                        .max_h(px((height - 18.).max(0.)))
                        .overflow_y_scrollbar()
                        .child(panel),
                ),
            14.,
            true,
        );
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.live_artifacts.viewer.menu = None;
                    this.live_artifacts.plugin_menu_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(popup)
    }

    fn artifact_share_contents(
        &self,
        mut panel: Div,
        d: &ArtifactDetail,
        cx: &mut Context<Self>,
    ) -> Div {
        use sha2::{Digest, Sha256};
        let t = self.theme;
        let publishing = &self.live_settings.publishing;
        if !self.is_remote_workspace() {
            let digest = format!("{:x}", Sha256::digest(d.summary.id.as_bytes()));
            let published = publishing.status.as_ref().and_then(|s| {
                s.published
                    .iter()
                    .find(|p| p.artifact_digest == digest && !p.other_account)
            });
            if publishing.busy.is_some() || publishing.issue.is_some() || published.is_none() {
                let status = if publishing.busy.is_some() {
                    t.tr("Checking for a published link…", "正在查询分享链接…")
                } else {
                    publishing.issue.unwrap_or_else(|| {
                        t.tr(
                            "No published link for this artifact.",
                            "此产物暂无已发布的链接。",
                        )
                    })
                };
                panel = panel.child(
                    div()
                        .p(px(10.))
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .whitespace_normal()
                        .child(status),
                );
            } else if let Some(p) = published {
                let key = p.key.clone();
                panel = panel.child(
                    menu_row(
                        "artifact-copy-link",
                        "Copy01Icon",
                        format!(
                            "{} · v{}",
                            t.tr("Copy published link", "复制已发布链接"),
                            p.version
                        ),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_publishing("copyPublished", serde_json::json!({"key":key}), cx);
                    })),
                );
            }
            panel = panel
                .child(
                    menu_row(
                        "artifact-share-settings",
                        "Settings02Icon",
                        t.tr("Sharing settings", "分享设置"),
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.settings
                            .open_section(crate::settings::SectionId::Artifacts);
                        this.navigate(Page::Settings, window, cx);
                    })),
                )
                .child(rule(t));
        }
        panel.child(
            menu_row(
                "artifact-share-draft",
                "Message01Icon",
                t.tr("Attach to a conversation", "附加到会话"),
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| this.ask_about_live_artifact(window, cx))),
        )
    }

    fn artifact_more_contents(
        &self,
        mut panel: Div,
        d: &ArtifactDetail,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let id = d.summary.id.clone();
        let title = d.title.clone();
        let active = d.summary.deleted_at.is_none();
        if active && compact {
            for (name, menu, glyph, label) in [
                (
                    "artifact-more-share",
                    Menu::Share,
                    "Share08Icon",
                    t.tr("Share", "分享"),
                ),
                (
                    "artifact-more-export",
                    Menu::Export,
                    "Download04Icon",
                    t.tr("Export", "导出"),
                ),
            ] {
                panel = panel.child(menu_row(name, glyph, label, t).on_click(cx.listener(
                    move |this, _, window, cx| this.toggle_artifact_menu(menu, window, cx),
                )));
            }
        }
        for (name, tab, glyph, label) in [
            (
                "artifact-more-versions",
                DetailTab::Versions,
                "Clock01Icon",
                t.tr("Version history", "版本历史"),
            ),
            (
                "artifact-more-files",
                DetailTab::Files,
                "FolderMark",
                t.tr("Files", "文件"),
            ),
        ] {
            panel = panel.child(menu_row(name, glyph, label, t).on_click(
                cx.listener(move |this, _, _, cx| this.show_artifact_inspector(tab, cx)),
            ));
        }
        if self.resolve_live_artifact_session_idx(d).is_some() {
            panel = panel.child(
                menu_row(
                    "live-art-detail-open-session",
                    "Message01Icon",
                    t.tr("Open conversation", "打开会话"),
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.live_artifacts.viewer.menu = None;
                    this.open_live_artifact_session(window, cx);
                })),
            );
        }
        if matches!(d.content, ArtifactContent::Slides { ref slides, .. } if !slides.is_empty()) {
            panel = panel.child(
                menu_row("artifact-present", "PlayIcon", t.tr("Present", "演示"), t).on_click(
                    cx.listener(|this, _, window, cx| this.present_live_slides(window, cx)),
                ),
            );
        }
        if d.supports_inline_frame() {
            let native = self.live_artifacts.viewer.native;
            panel = panel.child(
                menu_row(
                    "artifact-native",
                    "SidebarLeftIcon",
                    if native {
                        t.tr("Interactive preview", "交互预览")
                    } else {
                        t.tr("Native reader", "原生阅读视图")
                    },
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_artifacts.viewer.menu = None;
                    if !this.artifact_navigation_blocked(cx) {
                        this.live_artifacts.viewer.native = !native;
                        if !native {
                            this.live_artifacts.frame.close();
                        }
                        cx.notify();
                    }
                })),
            );
        }
        if active && d.supports_frame() {
            panel = panel.child(
                menu_row(
                    "live-art-detail-open-frame",
                    "BrowserIcon",
                    t.tr("Open in separate window", "在独立窗口中打开"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_artifacts.viewer.menu = None;
                    if !this.artifact_navigation_blocked(cx) {
                        this.open_live_artifact_frame(None, cx);
                    }
                })),
            );
        }
        panel = panel.child(
            menu_row(
                "live-art-detail-refresh",
                "RefreshIcon",
                t.tr("Refresh", "刷新"),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_artifacts.viewer.menu = None;
                if let Some(id) = this.live_artifacts.selected_id.clone() {
                    this.request_live_artifact_read(id, None, true, cx);
                }
            })),
        );
        if active {
            if matches!(
                &d.content,
                ArtifactContent::Document {
                    suggested_save_path: Some(_),
                    ..
                }
            ) {
                panel = panel.child(
                    menu_row(
                        "live-art-detail-save-project",
                        "FolderMark",
                        t.tr("Save to project", "保存到项目"),
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.start_live_artifact_save_to_project(window, cx);
                    })),
                );
            }
            let ren_id = id.clone();
            let ren_title = title.clone();
            panel = panel
                .children(self.render_live_artifact_plugin_actions(d, cx))
                .child(rule(t))
                .child(
                    menu_row(
                        "live-art-detail-rename",
                        "PencilEdit02Icon",
                        t.tr("Rename", "重命名"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.start_live_artifact_rename(
                            ren_id.clone(),
                            ren_title.clone(),
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    menu_row(
                        "live-art-detail-trash",
                        "Delete02Icon",
                        t.tr("Move to trash", "移至最近删除"),
                        t,
                    )
                    .text_color(t.c("danger"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_artifacts.viewer.menu = None;
                        if !this.artifact_navigation_blocked(cx) {
                            this.trash_live_artifact(id.clone(), title.clone(), cx);
                        }
                    })),
                );
        } else {
            let restore_id = id.clone();
            let version = d.latest_version;
            panel = panel
                .child(rule(t))
                .child(
                    menu_row(
                        "live-art-detail-restore",
                        "DeletePutBackIcon",
                        t.tr("Restore", "恢复"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.restore_live_artifact(restore_id.clone(), cx);
                    })),
                )
                .child(
                    menu_row(
                        "live-art-detail-erase",
                        "Delete02Icon",
                        t.tr("Delete permanently…", "永久删除…"),
                        t,
                    )
                    .text_color(t.c("danger"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_artifacts.viewer.menu = None;
                        this.ask_live_artifact_erase(id.clone(), title.clone(), version, cx);
                    })),
                );
        }
        panel
    }
}

const COMPACT_HEADER: f32 = 535.;

pub(super) fn menu_row(
    id: impl Into<SharedString>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    t: Theme,
) -> Stateful<Div> {
    control(id, glyph, label, true, false, t)
        .w_full()
        .h(px(33.))
        .gap(px(10.))
        .text_color(t.c("text-primary"))
}

fn rule(t: Theme) -> Div {
    div()
        .h(px(1.))
        .mx(px(6.))
        .my(px(4.))
        .flex_none()
        .bg(t.c("border-subtle"))
}
