//! Native read-only Canvas overview, static Web summary, and version changes strip.
//! Renders bounded proportional page frames and annotations without executing HTML/scripts.
use gpui::{
    Div, FocusHandle, Focusable as _, FontWeight, Hsla, KeyDownEvent, SharedString, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::{
    Page, Workbench,
    artifacts_live::{
        CanvasNote, CanvasNoteFilter, CanvasOverview, CanvasPage, CommentTarget, CommentThread,
        DetailTab, VersionChanges, WebOverview,
        annotations::{match_canvas_page_index, thread_numbers},
        artifact_error_label, format_bytes_short,
    },
    pages::kit::{action_btn, chip_btn, empty_card, pill_badge, seg_btn, seg_track, surface_card},
    ui::{Theme, col, icon, row},
};

use super::notice_banner;

fn note_colors(color: &str, t: Theme) -> (Hsla, Hsla) {
    match color {
        "red" => (t.c("danger-tint"), t.c("danger")),
        "orange" | "yellow" => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
        "green" => (t.c("success-tint"), t.c("success")),
        "blue" => (t.c("kind-document-tint"), t.c("kind-document")),
        "violet" => (t.c("kind-canvas-tint"), t.c("kind-canvas")),
        _ => (t.c("bg-subtle"), t.c("text-secondary")),
    }
}

fn note_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "sticky" => t.tr("Sticky", "便笺"),
        "text" => t.tr("Note", "文字"),
        "rect" => t.tr("Box", "矩形"),
        "ellipse" => t.tr("Oval", "椭圆"),
        "line" => t.tr("Line", "直线"),
        "arrow" => t.tr("Arrow", "箭头"),
        "pen" => t.tr("Sketch", "手绘"),
        _ => t.tr("Annotation", "标注"),
    }
}

fn changes_kind_label(kind: &str, count: usize, t: Theme) -> String {
    if t.zh {
        match kind {
            "frames" => format!("{count} 个页面框"),
            "sections" => format!("{count} 处段落"),
            "slides" => format!("{count} 页幻灯片"),
            "ranges" => format!("{count} 处区域"),
            _ => format!("{count} 个文件"),
        }
    } else {
        let unit = match kind {
            "frames" => {
                if count == 1 {
                    "frame"
                } else {
                    "frames"
                }
            }
            "sections" => {
                if count == 1 {
                    "section"
                } else {
                    "sections"
                }
            }
            "slides" => {
                if count == 1 {
                    "slide"
                } else {
                    "slides"
                }
            }
            "ranges" => {
                if count == 1 {
                    "range"
                } else {
                    "ranges"
                }
            }
            _ => {
                if count == 1 {
                    "file"
                } else {
                    "files"
                }
            }
        };
        format!("{count} {unit}")
    }
}

fn note_near_page(note: &CanvasNote, page: &CanvasPage) -> bool {
    if note.canvas_id != page.canvas_id {
        return false;
    }
    const MARGIN: i64 = 320;
    let p_left = page.x.saturating_sub(MARGIN);
    let p_top = page.y.saturating_sub(MARGIN);
    let p_right = page
        .x
        .saturating_add(page.width.min(i64::MAX as u64) as i64)
        .saturating_add(MARGIN);
    let p_bottom = page
        .y
        .saturating_add(page.height.min(i64::MAX as u64) as i64)
        .saturating_add(MARGIN);
    let n_right = note
        .x
        .saturating_add(note.width.min(i64::MAX as u64) as i64);
    let n_bottom = note
        .y
        .saturating_add(note.height.min(i64::MAX as u64) as i64);
    note.x <= p_right && n_right >= p_left && note.y <= p_bottom && n_bottom >= p_top
}

fn page_matches(page: &CanvasPage, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    page.name.to_lowercase().contains(query)
        || page.file.to_lowercase().contains(query)
        || page.canvas_name.to_lowercase().contains(query)
}

fn note_matches(note: &CanvasNote, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    note.text.to_lowercase().contains(query)
        || note.kind.to_lowercase().contains(query)
        || note.color.to_lowercase().contains(query)
}

pub(super) fn render_version_changes_strip(
    changes: &VersionChanges,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let range_label = if t.zh {
        format!("变更摘要 v{} → v{}", changes.from, changes.to)
    } else {
        format!("Changes v{} → v{}", changes.from, changes.to)
    };
    let count_label = changes_kind_label(&changes.kind, changes.count, t);
    let mut chips = row().flex_wrap().gap(px(6.0));
    if !changes.targets.is_empty() {
        for (idx, target) in changes.targets.iter().enumerate() {
            let navigable = target.slide_number.is_some()
                || target.frame_file.is_some()
                || target.frame_name.is_some()
                || target.heading.is_some()
                || target.sheet_name.is_some();
            if navigable {
                let target_owned = target.clone();
                chips = chips.child(
                    chip_btn(
                        ("live-art-change-jump", idx),
                        target.label.clone(),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump_to_change_target(&target_owned, cx);
                    })),
                );
            } else {
                chips = chips.child(pill_badge(
                    target.label.clone(),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ));
            }
        }
    } else {
        for item in &changes.items {
            chips = chips.child(pill_badge(
                item.clone(),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
    }
    if changes.truncated && changes.count > changes.items.len() {
        let more = changes.count - changes.items.len();
        chips = chips.child(pill_badge(
            format!("+{more}"),
            t.c("bg-subtle"),
            t.c("text-tertiary"),
        ));
    }

    surface_card(t)
        .w_full()
        .min_w_0()
        .px(px(14.0))
        .py(px(10.0))
        .gap(px(8.0))
        .child(
            row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(icon("Clock01Icon", 13.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(range_label),
                        ),
                )
                .child(pill_badge(
                    count_label,
                    t.c("kind-document-tint"),
                    t.c("kind-document"),
                )),
        )
        .when(
            !changes.items.is_empty() || !changes.targets.is_empty(),
            |el| el.child(chips),
        )
}

pub(super) fn render_version_changes_error_strip(code: &str, t: Theme) -> Div {
    surface_card(t)
        .w_full()
        .min_w_0()
        .px(px(14.0))
        .py(px(9.0))
        .bg(t.c("settings-warn-bg"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(8.0))
                .child(icon(
                    "InformationCircleIcon",
                    14.0,
                    t.c("settings-warn-ink"),
                ))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Version summary unavailable", "版本变更摘要暂不可用")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(artifact_error_label(code, t)),
                ),
        )
}

impl Workbench {
    pub(super) fn ensure_live_canvas_filter_input(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.live_artifacts.canvas_filter_input.is_some() {
            return;
        }
        let ph = self.theme.tr("Filter pages or notes…", "筛选页面框或标注…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.canvas_filter_input = Some(entity);
    }

    pub(super) fn render_live_web_overview(
        &self,
        web: &WebOverview,
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading: SharedString = web
            .page_title
            .clone()
            .map(Into::into)
            .unwrap_or_else(|| t.tr("Static page overview", "静态网页概览").into());
        let files_badge = if t.zh {
            format!("{} 个文件", web.file_count)
        } else if web.file_count == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", web.file_count)
        };

        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(18.0))
            .gap(px(12.0))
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
                            .child(icon("BrowserIcon", 16.0, t.c("kind-web")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(heading),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(pill_badge(
                                web.entry_path.clone(),
                                t.c("kind-web-tint"),
                                t.c("kind-web"),
                            ))
                            .child(pill_badge(
                                files_badge,
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                            .child(pill_badge(
                                format_bytes_short(web.total_bytes),
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Page scripts and external links are not run here. Review the extracted outline below, inspect files and versions on the side, or leave a comment.",
                        "此处以只读静态方式展示网页，不执行页面脚本或外链。你可以浏览下方标题结构、在侧栏查看文件与版本，或发表评论。",
                    )),
            );

        if !web.headings.is_empty() {
            let mut outline = col()
                .w_full()
                .min_w_0()
                .p(px(12.0))
                .gap(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Extracted headings", "页面标题结构")),
                );
            for item in &web.headings {
                outline = outline.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(t.c("text-primary"))
                        .child(format!("• {item}")),
                );
            }
            card = card.child(outline);
        }

        let mut actions = row().w_full().flex_wrap().gap(px(8.0)).child(
            action_btn(
                "live-web-open-files",
                Some("File01Icon"),
                t.tr("Inspect files", "查看文件清单"),
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_artifacts.side_tab = DetailTab::Files;
                cx.notify();
            })),
        );
        if can_comment {
            actions = actions.child(
                action_btn(
                    "live-web-comment",
                    Some("Comment01Icon"),
                    t.tr("Add comment", "添加评论"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_live_artifact_comment(CommentTarget::Whole, window, cx);
                })),
            );
        }
        card.child(actions)
    }

    fn ensure_live_canvas_focus(&mut self, cx: &mut gpui::Context<Self>) -> FocusHandle {
        self.live_artifacts
            .canvas_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn canvas_text_input_focused(&self, window: &gpui::Window, cx: &gpui::Context<Self>) -> bool {
        let is_focused = |inp: &gpui::Entity<InputState>| {
            let st = inp.read(cx);
            st.focus_handle(cx).is_focused(window) || st.is_composing()
        };
        self.live_artifacts
            .canvas_filter_input
            .as_ref()
            .is_some_and(is_focused)
            || self
                .live_artifacts
                .renaming
                .as_ref()
                .is_some_and(|d| is_focused(&d.input))
            || self
                .live_artifacts
                .new_comment
                .as_ref()
                .is_some_and(|d| is_focused(&d.input))
            || self
                .live_artifacts
                .reply_input
                .as_ref()
                .is_some_and(is_focused)
    }

    fn handle_live_canvas_key(
        &mut self,
        event: &KeyDownEvent,
        page_ids: &[String],
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let key = &event.keystroke;
        let m = key.modifiers;
        let stage_focused = self
            .live_artifacts
            .canvas_focus
            .as_ref()
            .is_some_and(|f| f.is_focused(window) || f.contains_focused(window, cx));
        if self.page != Page::Artifacts
            || !stage_focused
            || key.is_ime_in_progress()
            || m.control
            || m.alt
            || m.platform
            || self.canvas_text_input_focused(window, cx)
        {
            return;
        }
        let zoom = self.live_artifacts.canvas_zoom();
        let handled = match key.key.as_str() {
            "left" | "up" if !page_ids.is_empty() => {
                let cur = self
                    .live_artifacts
                    .selected_canvas_page_id
                    .as_deref()
                    .and_then(|id| page_ids.iter().position(|p| p == id))
                    .unwrap_or(0);
                let next = cur.saturating_sub(1);
                self.live_artifacts.selected_canvas_page_id = page_ids.get(next).cloned();
                self.live_artifacts.selected_canvas_note_id = None;
                true
            }
            "right" | "down" if !page_ids.is_empty() => {
                let cur = self
                    .live_artifacts
                    .selected_canvas_page_id
                    .as_deref()
                    .and_then(|id| page_ids.iter().position(|p| p == id))
                    .unwrap_or(0);
                let next = (cur + 1).min(page_ids.len().saturating_sub(1));
                self.live_artifacts.selected_canvas_page_id = page_ids.get(next).cloned();
                self.live_artifacts.selected_canvas_note_id = None;
                true
            }
            "+" | "=" => {
                self.live_artifacts.canvas_zoom_pct = (zoom + 25).min(200);
                true
            }
            "-" => {
                self.live_artifacts.canvas_zoom_pct = zoom.saturating_sub(25).max(50);
                true
            }
            "0" => {
                self.live_artifacts.canvas_zoom_pct = 100;
                self.live_artifacts.canvas_focus_selected = false;
                true
            }
            "f" => {
                self.live_artifacts.canvas_focus_selected =
                    !self.live_artifacts.canvas_focus_selected;
                true
            }
            "escape" if self.live_artifacts.selected_canvas_note_id.is_some() => {
                self.live_artifacts.selected_canvas_note_id = None;
                true
            }
            _ => false,
        };
        if handled {
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn render_live_canvas_overview(
        &mut self,
        ov: &CanvasOverview,
        comments: Option<&[CommentThread]>,
        stage_width: f32,
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut out = col().w_full().min_w_0().gap(px(12.0));

        let source_badge = if ov.source == "live" {
            t.tr("Live canvas", "实时画布")
        } else {
            t.tr("Version snapshot (canvas.json)", "版本快照 (canvas.json)")
        };

        if ov.legacy && ov.pages.is_empty() && ov.notes.is_empty() {
            return out.child(
                surface_card(t)
                    .w_full()
                    .min_w_0()
                    .p(px(18.0))
                    .gap(px(10.0))
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .gap(px(8.0))
                                    .child(icon("PaintBoardIcon", 16.0, t.c("kind-canvas")))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr(
                                                "Single-page canvas snapshot",
                                                "单页画布快照",
                                            )),
                                    ),
                            )
                            .child(pill_badge(
                                source_badge,
                                t.c("kind-canvas-tint"),
                                t.c("kind-canvas"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This version stores a single HTML canvas without separate frame coordinates. You can inspect its files, switch versions, or leave a comment.",
                                "该版本为单文件画布，未包含独立页面框坐标。你可以查看文件清单、切换历史版本或发起评论。",
                            )),
                    )
                    .child(
                        row().flex_wrap().gap(px(8.0)).child(
                            action_btn(
                                "live-canvas-legacy-files",
                                Some("File01Icon"),
                                t.tr("Inspect files", "查看文件清单"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.side_tab = DetailTab::Files;
                                cx.notify();
                            })),
                        ),
                    ),
            );
        }
        let summary_line = if t.zh {
            format!(
                "{} 个画布 · {} 个页面框 · {} 条标注",
                ov.total_canvases, ov.total_pages, ov.total_notes
            )
        } else {
            format!(
                "{} canvases · {} pages · {} notes",
                ov.total_canvases, ov.total_pages, ov.total_notes
            )
        };

        out = out.child(
            row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(icon("PaintBoardIcon", 14.0, t.c("kind-canvas")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(summary_line),
                        ),
                )
                .child(pill_badge(
                    source_badge,
                    t.c("kind-canvas-tint"),
                    t.c("kind-canvas"),
                )),
        );

        if ov.truncated {
            let body = if t.zh {
                format!(
                    "已按上限展示 {} / {} 个画布、{} / {} 个页面框、{} / {} 条标注。",
                    ov.canvases.len(),
                    ov.total_canvases,
                    ov.pages.len(),
                    ov.total_pages,
                    ov.notes.len(),
                    ov.total_notes
                )
            } else {
                format!(
                    "Showing {} of {} canvases, {} of {} pages, and {} of {} notes.",
                    ov.canvases.len(),
                    ov.total_canvases,
                    ov.pages.len(),
                    ov.total_pages,
                    ov.notes.len(),
                    ov.total_notes
                )
            };
            out = out.child(notice_banner(
                "InformationCircleIcon",
                t.tr("Canvas overview capped", "画布概览已截断"),
                body,
                false,
                t,
                None,
            ));
        }

        let active_canvas_id: Option<String> = self
            .live_artifacts
            .selected_canvas_id
            .as_ref()
            .filter(|id| ov.canvases.iter().any(|c| &c.id == *id))
            .cloned()
            .or_else(|| ov.canvases.first().map(|c| c.id.clone()));

        if !ov.canvases.is_empty() {
            let mut sheet_tabs = seg_track(t).flex_wrap();
            for (idx, sheet) in ov.canvases.iter().enumerate() {
                let count = ov.pages.iter().filter(|p| p.canvas_id == sheet.id).count();
                let active = active_canvas_id.as_deref() == Some(sheet.id.as_str());
                let target_cid = sheet.id.clone();
                let first_page = ov
                    .pages
                    .iter()
                    .find(|p| p.canvas_id == sheet.id)
                    .map(|p| p.id.clone());
                sheet_tabs = sheet_tabs.child(
                    seg_btn(
                        ("live-canvas-sheet", idx),
                        sheet.name.clone(),
                        Some(count),
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_artifacts.selected_canvas_id = Some(target_cid.clone());
                        this.live_artifacts.selected_canvas_page_id = first_page.clone();
                        cx.notify();
                    })),
                );
            }
            out = out.child(sheet_tabs);
        }

        let query = self
            .live_artifacts
            .canvas_filter_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let focus = self.ensure_live_canvas_focus(cx);
        let zoom = self.live_artifacts.canvas_zoom();
        let focus_selected = self.live_artifacts.canvas_focus_selected;
        let note_filter = self.live_artifacts.canvas_note_filter;

        let mut pins_by_page: Vec<Vec<(String, usize)>> = vec![Vec::new(); ov.pages.len()];
        if let Some(threads) = comments {
            let nums = thread_numbers(threads);
            for thread in threads.iter().filter(|th| !th.resolved) {
                if let Some(pidx) = match_canvas_page_index(&ov.pages, thread)
                    && let Some(&n) = nums.get(&thread.id)
                {
                    pins_by_page[pidx].push((thread.id.clone(), n));
                }
            }
        }

        let visible_pages: Vec<(usize, &CanvasPage)> = ov
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                active_canvas_id
                    .as_deref()
                    .is_none_or(|cid| p.canvas_id == cid)
                    && page_matches(p, &query)
            })
            .collect();
        let visible_notes: Vec<&CanvasNote> = ov
            .notes
            .iter()
            .filter(|n| {
                active_canvas_id
                    .as_deref()
                    .is_none_or(|cid| n.canvas_id == cid)
                    && note_matches(n, &query)
                    && note_filter.matches(n)
            })
            .collect();

        let selected_page: Option<(usize, &CanvasPage)> = self
            .live_artifacts
            .selected_canvas_page_id
            .as_deref()
            .and_then(|pid| visible_pages.iter().copied().find(|(_, p)| p.id == pid))
            .or_else(|| visible_pages.first().copied());
        let selected_page_id = selected_page.map(|(_, p)| p.id.as_str());
        let visible_page_ids: Vec<String> =
            visible_pages.iter().map(|(_, p)| p.id.clone()).collect();
        let selected_visible_pos = selected_page_id
            .and_then(|id| visible_page_ids.iter().position(|p| p == id))
            .unwrap_or(0);

        let mut toolbar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0));
        if let Some(input) = &self.live_artifacts.canvas_filter_input {
            let mut search_box = row()
                .flex_1()
                .min_w(px(160.0))
                .max_w(px(280.0))
                .h(px(30.0))
                .px(px(8.0))
                .gap(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(icon("Search01Icon", 12.5, t.c("text-tertiary")))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
                );
            if !query.is_empty() {
                search_box = search_box.child(
                    div()
                        .id("live-canvas-filter-clear")
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(inp) = this.live_artifacts.canvas_filter_input.clone() {
                                inp.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                            }
                            cx.notify();
                        }))
                        .child(icon("Cancel01Icon", 12.0, t.c("text-tertiary"))),
                );
            }
            toolbar = toolbar.child(search_box);
        }

        let mut right_tools = row().flex_wrap().gap(px(6.0));
        if visible_page_ids.len() > 1 {
            let prev_id = selected_visible_pos
                .checked_sub(1)
                .and_then(|i| visible_page_ids.get(i))
                .cloned();
            let next_id = visible_page_ids.get(selected_visible_pos + 1).cloned();
            right_tools = right_tools.child(
                seg_track(t)
                    .child(
                        seg_btn("live-canvas-prev", "‹", None, false, t)
                            .when(prev_id.is_none(), |el| el.opacity(0.45))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(pid) = prev_id.clone() {
                                    this.live_artifacts.selected_canvas_page_id = Some(pid);
                                    this.live_artifacts.selected_canvas_note_id = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(seg_btn(
                        "live-canvas-pos",
                        format!("{} / {}", selected_visible_pos + 1, visible_page_ids.len()),
                        None,
                        false,
                        t,
                    ))
                    .child(
                        seg_btn("live-canvas-next", "›", None, false, t)
                            .when(next_id.is_none(), |el| el.opacity(0.45))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(pid) = next_id.clone() {
                                    this.live_artifacts.selected_canvas_page_id = Some(pid);
                                    this.live_artifacts.selected_canvas_note_id = None;
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }

        if selected_page.is_some() {
            right_tools = right_tools.child(
                chip_btn(
                    "live-canvas-focus-mode",
                    if focus_selected {
                        t.tr("Focus frame", "聚焦画框")
                    } else {
                        t.tr("Fit all", "全览")
                    },
                    focus_selected,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_artifacts.canvas_focus_selected =
                        !this.live_artifacts.canvas_focus_selected;
                    cx.notify();
                })),
            );
        }

        let zoom_controls = seg_track(t)
            .child(
                seg_btn("live-canvas-zoom-out", "-", None, false, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_artifacts.canvas_zoom_pct = zoom.saturating_sub(25).max(50);
                        cx.notify();
                    },
                )),
            )
            .child(
                seg_btn(
                    "live-canvas-zoom-fit",
                    format!("{zoom}%"),
                    None,
                    zoom == 100 && !focus_selected,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_artifacts.canvas_zoom_pct = 100;
                    this.live_artifacts.canvas_focus_selected = false;
                    cx.notify();
                })),
            )
            .child(
                seg_btn("live-canvas-zoom-in", "+", None, false, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_artifacts.canvas_zoom_pct = (zoom + 25).min(200);
                        cx.notify();
                    },
                )),
            );
        right_tools = right_tools.child(zoom_controls);
        toolbar = toolbar.child(right_tools);
        out = out.child(toolbar);

        if visible_pages.is_empty() && visible_notes.is_empty() {
            return out.child(empty_card(
                "PaintBoardIcon",
                if query.is_empty() && note_filter == CanvasNoteFilter::All {
                    t.tr("Empty canvas", "空画布")
                } else {
                    t.tr("No matching pages or notes", "未找到匹配的页面或标注")
                },
                if query.is_empty() && note_filter == CanvasNoteFilter::All {
                    t.tr(
                        "This canvas sheet has no recorded frames or annotations yet.",
                        "当前画布下暂无页面框或标注。",
                    )
                } else {
                    t.tr(
                        "Clear the filter to see all frames and annotations on this canvas.",
                        "清除筛选条件即可查看当前画布下的全部内容。",
                    )
                },
                t,
            ));
        }

        let selected_note_id = self.live_artifacts.selected_canvas_note_id.as_deref();
        let key_page_ids = visible_page_ids.clone();
        let stage_focus = focus.clone();
        out = out.child(
            div()
                .id("live-canvas-stage-wrap")
                .track_focus(&focus)
                .w_full()
                .min_w_0()
                .on_click(cx.listener(move |_this, _, window, cx| {
                    window.focus(&stage_focus, cx);
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    this.handle_live_canvas_key(event, &key_page_ids, window, cx);
                }))
                .child(self.render_canvas_stage(
                    &visible_pages,
                    &visible_notes,
                    &pins_by_page,
                    selected_page_id,
                    selected_note_id,
                    stage_width,
                    cx,
                )),
        );

        if visible_pages.len() > 1 {
            let mut chips = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
            for (idx, page) in &visible_pages {
                let active = selected_page_id == Some(page.id.as_str());
                let pid = page.id.clone();
                let pin_count = pins_by_page.get(*idx).map_or(0, Vec::len);
                let label = if pin_count > 0 {
                    format!("{} ({pin_count})", page.name)
                } else {
                    page.name.clone()
                };
                chips = chips.child(
                    chip_btn(("live-canvas-page-chip", *idx), label, active, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.selected_canvas_page_id = Some(pid.clone());
                            this.live_artifacts.selected_canvas_note_id = None;
                            cx.notify();
                        }),
                    ),
                );
            }
            out = out.child(chips);
        }

        if let Some(note) =
            selected_note_id.and_then(|nid| visible_notes.iter().copied().find(|n| n.id == nid))
        {
            out = out.child(self.render_selected_canvas_note(note, &visible_pages, cx));
        }

        if let Some((global_idx, page)) = selected_page {
            let page_pins = pins_by_page
                .get(global_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            out = out.child(self.render_selected_canvas_page(
                global_idx + 1,
                page,
                &ov.notes,
                page_pins,
                can_comment,
                cx,
            ));
        }

        let any_notes_in_canvas = ov.notes.iter().any(|n| {
            active_canvas_id
                .as_deref()
                .is_none_or(|cid| n.canvas_id == cid)
        });
        if any_notes_in_canvas {
            out = out.child(self.render_canvas_notes_list(
                &visible_notes,
                selected_note_id,
                note_filter,
                cx,
            ));
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn render_canvas_stage(
        &self,
        pages: &[(usize, &CanvasPage)],
        notes: &[&CanvasNote],
        pins_by_page: &[Vec<(String, usize)>],
        selected_page_id: Option<&str>,
        selected_note_id: Option<&str>,
        stage_width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let zoom = self.live_artifacts.canvas_zoom();
        let focus_selected = self.live_artifacts.canvas_focus_selected;
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        if focus_selected
            && let Some((_, sel_page)) =
                selected_page_id.and_then(|pid| pages.iter().copied().find(|(_, p)| p.id == pid))
        {
            let margin = 180.0_f32;
            min_x = (sel_page.x as f32) - margin;
            min_y = (sel_page.y as f32) - margin;
            max_x = (sel_page.x as f32) + (sel_page.width as f32) + margin;
            max_y = (sel_page.y as f32) + (sel_page.height as f32) + margin;
        } else {
            for (_, p) in pages {
                let x = p.x as f32;
                let y = p.y as f32;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + (p.width as f32));
                max_y = max_y.max(y + (p.height as f32));
            }
            for n in notes {
                let x = n.x as f32;
                let y = n.y as f32;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + (n.width as f32));
                max_y = max_y.max(y + (n.height as f32));
            }
        }
        if !min_x.is_finite() || !min_y.is_finite() {
            min_x = 0.0;
            min_y = 0.0;
            max_x = 1280.0;
            max_y = 800.0;
        }

        let zoom_factor = (zoom as f32) / 100.0;
        let avail_w = stage_width.clamp(240.0, 740.0);
        let stage_h = (250.0 * zoom_factor).clamp(190.0, 380.0);
        let pad = 14.0_f32;
        let draw_w = (avail_w - pad * 2.0).max(120.0);
        let draw_h = (stage_h - pad * 2.0).max(120.0);
        let world_w = (max_x - min_x).max(1.0);
        let world_h = (max_y - min_y).max(1.0);
        let scale = (draw_w / world_w).min(draw_h / world_h);
        let content_w = world_w * scale;
        let content_h = world_h * scale;
        let offset_x = pad + ((draw_w - content_w) * 0.5).max(0.0);
        let offset_y = pad + ((draw_h - content_h) * 0.5).max(0.0);

        let mut stage = div()
            .relative()
            .w_full()
            .h(px(stage_h))
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .overflow_hidden();

        for (idx, page) in pages {
            let raw_w = (page.width as f32) * scale;
            let raw_h = (page.height as f32) * scale;
            let box_w = raw_w.clamp(56.0, draw_w);
            let box_h = raw_h.clamp(38.0, draw_h);
            let left = (offset_x + ((page.x as f32) - min_x) * scale)
                .clamp(pad, (avail_w - pad - box_w).max(pad));
            let top = (offset_y + ((page.y as f32) - min_y) * scale)
                .clamp(pad, (stage_h - pad - box_h).max(pad));
            let selected = selected_page_id == Some(page.id.as_str());
            let pid = page.id.clone();
            let page_pins = pins_by_page.get(*idx).map(Vec::as_slice).unwrap_or(&[]);

            let mut frame = div()
                .id(("live-canvas-frame", *idx))
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(box_w))
                .h(px(box_h))
                .p(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if selected {
                    t.c("kind-canvas")
                } else {
                    t.c("border-default")
                })
                .bg(if selected {
                    t.c("kind-canvas-tint")
                } else {
                    t.c("bg-surface")
                })
                .overflow_hidden()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_artifacts.selected_canvas_page_id = Some(pid.clone());
                    this.live_artifacts.selected_canvas_note_id = None;
                    cx.notify();
                }))
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .justify_between()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if selected {
                                    t.c("kind-canvas")
                                } else {
                                    t.c("text-primary")
                                })
                                .child(page.name.clone()),
                        )
                        .when(!page_pins.is_empty(), |el| {
                            let label = if page_pins.len() == 1 {
                                format!("#{}", page_pins[0].1)
                            } else {
                                format!("#{} +{}", page_pins[0].1, page_pins.len() - 1)
                            };
                            el.child(pill_badge(
                                label,
                                t.c("kind-document-tint"),
                                t.c("kind-document"),
                            ))
                        }),
                );
            if box_h >= 44.0 {
                let meta = if page.locked {
                    format!(
                        "{}×{} · {}",
                        page.width,
                        page.height,
                        t.tr("Locked", "锁定")
                    )
                } else {
                    format!("{}×{}", page.width, page.height)
                };
                frame = frame.child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(10.0))
                        .text_color(t.c("text-tertiary"))
                        .child(meta),
                );
            }
            stage = stage.child(frame);
        }

        for (note_idx, note) in notes.iter().enumerate() {
            let (bg, fg) = note_colors(&note.color, t);
            let raw_w = (note.width as f32) * scale;
            let raw_h = (note.height as f32) * scale;
            let box_w = raw_w.clamp(28.0, 128.0_f32.min(draw_w));
            let box_h = raw_h.clamp(20.0, 44.0_f32.min(draw_h));
            let left = (offset_x + ((note.x as f32) - min_x) * scale)
                .clamp(pad, (avail_w - pad - box_w).max(pad));
            let top = (offset_y + ((note.y as f32) - min_y) * scale)
                .clamp(pad, (stage_h - pad - box_h).max(pad));
            let selected = !note.id.is_empty() && selected_note_id == Some(note.id.as_str());
            let nid = note.id.clone();
            let label = if !note.text.is_empty() {
                note.text.clone()
            } else {
                note_kind_label(&note.kind, t).to_owned()
            };
            stage = stage.child(
                div()
                    .id(("live-canvas-note-stage", note_idx))
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(box_w))
                    .h(px(box_h))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .when(selected, |el| el.border_2().border_color(t.c("control-on")))
                    .when(!selected, |el| el.border_1().border_color(fg))
                    .bg(bg)
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !nid.is_empty() {
                            this.live_artifacts.selected_canvas_note_id = Some(nid.clone());
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(9.5))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(fg)
                            .child(label),
                    ),
            );
        }

        stage
    }

    fn render_selected_canvas_note(
        &self,
        note: &CanvasNote,
        visible_pages: &[(usize, &CanvasPage)],
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (bg, fg) = note_colors(&note.color, t);
        let nearby_page = visible_pages
            .iter()
            .copied()
            .find(|(_, p)| note_near_page(note, p));
        let body = if note.text.is_empty() {
            format!(
                "{} · {} × {} px",
                note_kind_label(&note.kind, t),
                note.width,
                note.height
            )
        } else {
            note.text.clone()
        };
        surface_card(t)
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
                    .gap(px(6.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(pill_badge(note_kind_label(&note.kind, t), bg, fg))
                            .child(pill_badge(
                                if note.done {
                                    t.tr("Done", "已完成")
                                } else {
                                    t.tr("Open", "未完成")
                                },
                                if note.done {
                                    t.c("success-tint")
                                } else {
                                    t.c("settings-warn-bg")
                                },
                                if note.done {
                                    t.c("success")
                                } else {
                                    t.c("settings-warn-ink")
                                },
                            ))
                            .when(note.by_agent, |el| {
                                el.child(pill_badge(
                                    t.tr("Agent", "智能体"),
                                    t.c("bg-subtle"),
                                    t.c("text-tertiary"),
                                ))
                            })
                            .child(pill_badge(
                                format!("({}, {})", note.x, note.y),
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .when_some(nearby_page, |el, (_, page)| {
                                let pid = page.id.clone();
                                let label = if t.zh {
                                    format!("定位页面：{}", page.name)
                                } else {
                                    format!("Select frame: {}", page.name)
                                };
                                el.child(
                                    chip_btn("live-canvas-note-jump-page", label, false, t)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_artifacts.selected_canvas_page_id =
                                                Some(pid.clone());
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                action_btn(
                                    "live-canvas-note-close",
                                    Some("Cancel01Icon"),
                                    t.tr("Close", "关闭"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_artifacts.selected_canvas_note_id = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(t.c("text-primary"))
                    .child(body),
            )
    }

    fn render_selected_canvas_page(
        &self,
        page_number: usize,
        page: &CanvasPage,
        all_notes: &[CanvasNote],
        page_pins: &[(String, usize)],
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let related: Vec<&CanvasNote> = all_notes
            .iter()
            .filter(|n| note_near_page(n, page))
            .take(4)
            .collect();
        let comment_target = CommentTarget::Page {
            number: page_number,
            name: Some(page.name.clone()),
            text: page.name.clone(),
            page_file: (!page.file.is_empty()).then(|| page.file.clone()),
        };

        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(10.0))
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
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(page.name.clone()),
                            )
                            .child(pill_badge(
                                page.canvas_name.clone(),
                                t.c("kind-canvas-tint"),
                                t.c("kind-canvas"),
                            ))
                            .when(page.locked, |el| {
                                el.child(pill_badge(
                                    t.tr("Locked", "已锁定"),
                                    t.c("settings-warn-bg"),
                                    t.c("settings-warn-ink"),
                                ))
                            }),
                    )
                    .when(can_comment, |el| {
                        el.child(
                            action_btn(
                                "live-canvas-page-comment",
                                Some("Comment01Icon"),
                                t.tr("Comment on page", "评论此页面"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.start_live_artifact_comment(
                                        comment_target.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(
                        format!("{} × {} px", page.width, page.height),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                    .child(pill_badge(
                        format!("({}, {})", page.x, page.y),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    ))
                    .when(!page.file.is_empty(), |el| {
                        el.child(pill_badge(
                            page.file.clone(),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                    }),
            );

        if !page_pins.is_empty() {
            let mut pin_row = row().w_full().flex_wrap().gap(px(6.0)).child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Open comments on this frame:", "当前页面框的未解决评论：")),
            );
            for (pin_idx, (tid, num)) in page_pins.iter().take(6).enumerate() {
                let target_tid = tid.clone();
                let focused =
                    self.live_artifacts.focused_thread_id.as_deref() == Some(tid.as_str());
                pin_row = pin_row.child(
                    chip_btn(
                        ("live-canvas-page-pin", page_number * 16 + pin_idx),
                        format!("#{num}"),
                        focused,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.locate_live_artifact_thread(&target_tid, cx);
                    })),
                );
            }
            card = card.child(pin_row);
        }

        if !related.is_empty() {
            let mut rel_col = col()
                .w_full()
                .min_w_0()
                .pt(px(6.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Nearby annotations", "关联说明与标注")),
                );
            for note in related {
                let (bg, fg) = note_colors(&note.color, t);
                let text = if note.text.is_empty() {
                    format!(
                        "{} ({}×{})",
                        note_kind_label(&note.kind, t),
                        note.width,
                        note.height
                    )
                } else {
                    note.text.clone()
                };
                rel_col = rel_col.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(pill_badge(note_kind_label(&note.kind, t), bg, fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(text),
                        ),
                );
            }
            card = card.child(rel_col);
        }

        card
    }

    fn render_canvas_notes_list(
        &self,
        notes: &[&CanvasNote],
        selected_note_id: Option<&str>,
        filter: CanvasNoteFilter,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let header = if t.zh {
            format!("画布标注（{}）", notes.len())
        } else {
            format!("Canvas annotations ({})", notes.len())
        };
        let mut filter_tabs = seg_track(t).flex_wrap();
        for (idx, opt) in CanvasNoteFilter::ALL.into_iter().enumerate() {
            filter_tabs = filter_tabs.child(
                seg_btn(
                    ("live-canvas-note-filter", idx),
                    opt.label(t),
                    None,
                    opt == filter,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_artifacts.canvas_note_filter = opt;
                    cx.notify();
                })),
            );
        }
        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(header),
                    )
                    .child(filter_tabs),
            );

        if notes.is_empty() {
            return card.child(
                div()
                    .py(px(8.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No annotations match this filter.",
                        "当前筛选条件下没有标注。",
                    )),
            );
        }

        for (i, note) in notes.iter().enumerate() {
            let (bg, fg) = note_colors(&note.color, t);
            let selected = !note.id.is_empty() && selected_note_id == Some(note.id.as_str());
            let nid = note.id.clone();
            let body = if note.text.is_empty() {
                format!(
                    "{} · ({}, {}) · {}×{}",
                    note_kind_label(&note.kind, t),
                    note.x,
                    note.y,
                    note.width,
                    note.height
                )
            } else {
                note.text.clone()
            };
            card = card.child(
                col()
                    .id(("live-canvas-note-row", i))
                    .w_full()
                    .min_w_0()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if selected {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if selected {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-app")
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !nid.is_empty() {
                            this.live_artifacts.selected_canvas_note_id = Some(nid.clone());
                            cx.notify();
                        }
                    }))
                    .gap(px(4.0))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(pill_badge(note_kind_label(&note.kind, t), bg, fg))
                                    .when(note.done, |el| {
                                        el.child(pill_badge(
                                            t.tr("Done", "已完成"),
                                            t.c("success-tint"),
                                            t.c("success"),
                                        ))
                                    })
                                    .when(note.by_agent, |el| {
                                        el.child(pill_badge(
                                            t.tr("Agent", "智能体"),
                                            t.c("bg-subtle"),
                                            t.c("text-tertiary"),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!("({}, {})", note.x, note.y)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(t.c("text-primary"))
                            .child(body),
                    ),
            );
        }

        card
    }
}
