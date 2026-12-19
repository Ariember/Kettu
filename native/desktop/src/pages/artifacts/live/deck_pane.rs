//! Real-time `Pane::Deck` sidebar for previewing the current local live session's Slides.
//! Reuses the native slide card and bounded image renderer without touching the full
//! Artifacts page state or falling back to demo content. Never reads local disk or shows
//! local slides when the active workspace is remote.
use gpui::{
    AnyElement, Div, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Role, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use time::OffsetDateTime;

use crate::{
    Pane, Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, ArtifactSummary, Slide, artifact_error_label,
        deck::session_slides, format_bytes_short, format_relative_time,
    },
    host::live as host_live,
    pages::kit::{action_btn, chip_btn, empty_card, pill_badge, surface_card},
    ui::{col, icon, row, scrollbar},
};

use super::{
    images::ImageStore,
    slides::{SlideCardOpts, slide_short_title},
};

fn now_epoch_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

impl Workbench {
    fn ensure_live_deck_focus(&mut self, cx: &mut gpui::Context<Self>) -> FocusHandle {
        self.live_artifacts
            .deck
            .focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn focus_live_deck(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let focus = self.ensure_live_deck_focus(cx);
        window.focus(&focus, cx);
    }

    fn handle_live_deck_key(
        &mut self,
        event: &KeyDownEvent,
        slide_count: usize,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let key = &event.keystroke;
        let m = key.modifiers;
        let deck_focused = self
            .live_artifacts
            .deck
            .focus
            .as_ref()
            .is_some_and(|f| f.is_focused(window) || f.contains_focused(window, cx));
        if self.pane != Some(Pane::Deck)
            || self.live.is_none()
            || self.is_remote_workspace()
            || !deck_focused
            || key.is_ime_in_progress()
            || self.composer.is_composing(cx)
            || m.control
            || m.alt
            || m.platform
            || m.shift
            || self.overlay.is_some()
            || self.layout.tabs_menu
            || self.layout.drawer
        {
            return;
        }
        let sel = self.live_artifacts.deck.current_selection();
        let max_idx = slide_count.saturating_sub(1);
        let handled = match key.key.as_str() {
            "escape" => {
                if self.live_artifacts.deck.version_picker_open {
                    self.live_artifacts.deck.version_picker_open = false;
                    true
                } else if sel.grid {
                    self.live_artifacts.deck.set_grid(false);
                    true
                } else {
                    false
                }
            }
            _ if slide_count == 0 => false,
            "left" | "up" | "pageup" => {
                self.live_artifacts
                    .deck
                    .set_selected_slide(sel.selected_slide.saturating_sub(1));
                true
            }
            "right" | "down" | "pagedown" | "space" => {
                self.live_artifacts
                    .deck
                    .set_selected_slide((sel.selected_slide + 1).min(max_idx));
                true
            }
            "home" => {
                self.live_artifacts.deck.set_selected_slide(0);
                true
            }
            "end" => {
                self.live_artifacts.deck.set_selected_slide(max_idx);
                true
            }
            "g" => {
                self.live_artifacts.deck.set_grid(!sel.grid);
                true
            }
            "n" => {
                self.live_artifacts.deck.set_notes_hidden(!sel.notes_hidden);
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

    fn render_live_deck_grid(
        &self,
        slides: &[Slide],
        active: usize,
        stage_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let gap = 8.0_f32;
        let cols: usize = if stage_w >= 460.0 { 2 } else { 1 };
        let card_w = ((stage_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
            .floor()
            .max(150.0);

        let mut rows = col().w_full().min_w_0().gap(px(gap));
        for (row_idx, chunk) in slides.chunks(cols).enumerate() {
            let mut line = row().w_full().min_w_0().gap(px(gap));
            for (offset, slide) in chunk.iter().enumerate() {
                let idx = row_idx * cols + offset;
                let selected = idx == active;
                let has_img = slide.image.is_some() || !slide.images.is_empty();
                let summary = slide
                    .subtitle
                    .as_deref()
                    .or_else(|| slide.bullets.first().map(String::as_str))
                    .or(slide.quote.as_deref())
                    .unwrap_or("");
                line = line.child(
                    col()
                        .id(("panel-live-deck-grid-item", idx))
                        .w(px(card_w))
                        .min_h(px(88.0))
                        .p(px(10.0))
                        .gap(px(5.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(if selected {
                            t.c("kind-slides")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if selected {
                            t.c("kind-slides-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.live_artifacts.deck.set_selected_slide(idx);
                            this.live_artifacts.deck.set_grid(false);
                            this.focus_live_deck(window, cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .justify_between()
                                .gap(px(6.0))
                                .child(pill_badge(
                                    format!("#{}", slide.index),
                                    if selected {
                                        t.c("bg-surface")
                                    } else {
                                        t.c("bg-subtle")
                                    },
                                    t.c("kind-slides"),
                                ))
                                .child(
                                    row()
                                        .gap(px(4.0))
                                        .when(has_img, |el| {
                                            el.child(icon(
                                                "Image01Icon",
                                                11.0,
                                                t.c("text-tertiary"),
                                            ))
                                        })
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(slide.layout.clone()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(slide_short_title(slide, t)),
                        )
                        .when(!summary.is_empty(), |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(summary.to_owned()),
                            )
                        }),
                );
            }
            rows = rows.child(line);
        }
        rows
    }

    fn render_live_deck_header(
        &self,
        slides: &[ArtifactSummary],
        active_id: &str,
        detail: Option<&ArtifactDetail>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = detail
            .map(|d| d.title.clone())
            .or_else(|| {
                slides
                    .iter()
                    .find(|s| s.id == active_id)
                    .map(|s| s.title.clone())
            })
            .unwrap_or_else(|| t.tr("Slides", "幻灯片").to_owned());
        let current_ver = detail.map(|d| d.version);
        let latest_ver = detail
            .map(|d| d.latest_version)
            .or_else(|| slides.iter().find(|s| s.id == active_id).map(|s| s.version));
        let has_versions = detail.is_some_and(|d| d.versions.len() > 1);
        let picker_open = self.live_artifacts.deck.version_picker_open;
        let loading = self.live_artifacts.deck.is_loading();
        let refresh_id = active_id.to_owned();
        let refresh_ver = self.live_artifacts.deck.requested_version;
        let refresh_tip: gpui::SharedString = if loading {
            t.tr("Refreshing…", "刷新中…").into()
        } else {
            t.tr("Refresh deck", "刷新幻灯片").into()
        };
        let open_tip: gpui::SharedString = t
            .tr("Open full view in Artifacts", "在产物页中打开全文")
            .into();

        let version_label = match (current_ver, latest_ver) {
            (Some(v), Some(latest)) if v < latest => format!("v{v} / v{latest}"),
            (Some(v), _) => format!("v{v}"),
            (None, Some(latest)) => format!("v{latest}"),
            (None, None) => String::new(),
        };

        let mut header = col()
            .flex_none()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"));

        let mut top = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(7.0))
                    .child(
                        row()
                            .flex_none()
                            .size(px(22.0))
                            .justify_center()
                            .rounded(px(6.0))
                            .bg(t.c("kind-slides-tint"))
                            .child(icon("Presentation01Icon", 13.0, t.c("kind-slides"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    ),
            );

        let mut actions = row().flex_none().gap(px(5.0));
        if !version_label.is_empty() {
            if has_versions {
                actions = actions.child(
                    chip_btn(
                        "panel-live-deck-versions-toggle",
                        version_label,
                        picker_open,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.deck.version_picker_open =
                            !this.live_artifacts.deck.version_picker_open;
                        cx.notify();
                    })),
                );
            } else {
                actions = actions.child(pill_badge(
                    version_label,
                    t.c("bg-subtle"),
                    t.c("text-tertiary"),
                ));
            }
        }
        actions = actions
            .child(
                row()
                    .id("panel-live-deck-refresh")
                    .role(Role::Button)
                    .aria_label(refresh_tip.clone())
                    .flex_none()
                    .size(px(26.0))
                    .justify_center()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .when(loading, |el| el.opacity(0.45))
                    .tooltip(move |window, cx| Tooltip::new(refresh_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.live_artifacts.deck.is_loading() {
                            this.request_live_deck_read(refresh_id.clone(), refresh_ver, cx);
                        }
                    }))
                    .child(icon("RefreshIcon", 12.5, t.c("text-secondary"))),
            )
            .child(
                row()
                    .id("panel-live-deck-open-full")
                    .role(Role::Button)
                    .aria_label(open_tip.clone())
                    .flex_none()
                    .size(px(26.0))
                    .justify_center()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(open_tip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_live_deck_in_full_view(window, cx);
                    }))
                    .child(icon("SquareArrowExpand01Icon", 12.5, t.c("text-secondary"))),
            );
        top = top.child(actions);
        header = header.child(top);

        if slides.len() > 1 {
            let mut switcher = row().w_full().min_w_0().flex_wrap().gap(px(5.0));
            for (i, item) in slides.iter().enumerate() {
                let switch_id = item.id.clone();
                let selected = item.id == active_id;
                let label = if item.title.chars().count() > 22 {
                    let short: String = item.title.chars().take(22).collect();
                    format!("{short}…")
                } else {
                    item.title.clone()
                };
                switcher = switcher.child(
                    chip_btn(("panel-live-deck-switch", i), label, selected, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.select_live_deck_artifact(switch_id.clone(), cx);
                            this.focus_live_deck(window, cx);
                        }),
                    ),
                );
            }
            header = header.child(switcher);
        }

        if picker_open
            && let Some(d) = detail
            && d.versions.len() > 1
        {
            let now_ms = now_epoch_ms();
            let mut list = surface_card(t)
                .w_full()
                .min_w_0()
                .p(px(8.0))
                .gap(px(4.0))
                .bg(t.c("bg-surface"));
            for (i, ver) in d.versions.iter().rev().take(12).enumerate() {
                let art_id = d.summary.id.clone();
                let target_v = ver.version;
                let latest = d.latest_version;
                let active_v = target_v == d.version;
                let rel = format_relative_time(ver.created_at, now_ms, t);
                let note = ver
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                list = list.child(
                    row()
                        .id(("panel-live-deck-ver", i))
                        .w_full()
                        .min_w_0()
                        .px(px(8.0))
                        .py(px(5.0))
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .justify_between()
                        .cursor_pointer()
                        .bg(if active_v {
                            t.c("kind-slides-tint")
                        } else {
                            t.c("bg-app")
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let req = if target_v >= latest {
                                None
                            } else {
                                Some(target_v)
                            };
                            this.request_live_deck_read(art_id.clone(), req, cx);
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active_v {
                                            t.c("kind-slides")
                                        } else {
                                            t.c("text-primary")
                                        })
                                        .child(format!("v{target_v}")),
                                )
                                .when(target_v == latest, |el| {
                                    el.child(pill_badge(
                                        t.tr("Latest", "最新"),
                                        t.c("bg-subtle"),
                                        t.c("text-secondary"),
                                    ))
                                })
                                .when_some(note, |el, text| {
                                    el.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-secondary"))
                                            .child(text),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(rel),
                        ),
                );
            }
            header = header.child(list);
        }

        if let Some(d) = detail
            && d.version < d.latest_version
        {
            let art_id = d.summary.id.clone();
            let latest = d.latest_version;
            header = header.child(
                row()
                    .w_full()
                    .min_w_0()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.0))
                            .child(icon("Clock01Icon", 12.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(if t.zh {
                                        format!("正在预览历史版本 v{}（最新 v{latest}）", d.version)
                                    } else {
                                        format!(
                                            "Viewing older v{} (latest is v{latest})",
                                            d.version
                                        )
                                    }),
                            ),
                    )
                    .child(
                        chip_btn(
                            "panel-live-deck-latest",
                            if t.zh {
                                format!("查看 v{latest}")
                            } else {
                                format!("Latest v{latest}")
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_deck_read(art_id.clone(), None, cx);
                        })),
                    ),
            );
        }

        header
    }

    pub(crate) fn render_live_deck_pane(
        &mut self,
        width: f32,
        height: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let pane_w = width.max(220.0);
        let pane_h = height.max(0.0);

        if self.live.is_none() || self.is_remote_workspace() {
            self.live_artifacts.deck.clear_active();
            return col()
                .id("panel-live-deck-remote")
                .w(px(pane_w))
                .h(px(pane_h))
                .bg(t.c("bg-app"))
                .p(px(16.0))
                .justify_center()
                .child(empty_card(
                    "Presentation01Icon",
                    t.tr("Local slides preview only", "仅支持本机幻灯片预览"),
                    t.tr(
                        "Deck preview reads slides from the active local live session and is disabled for remote workspaces.",
                        "侧栏幻灯片预览仅读取当前本机实时会话的幻灯片，远程工作区不读取本地内容。",
                    ),
                    t,
                ))
                .into_any_element();
        }

        if let Some(reason) = self.live.as_ref().and_then(|l| l.error.as_deref()) {
            let reason_label = host_live::label(reason, t);
            return col()
                .id("panel-live-deck-host-error")
                .w(px(pane_w))
                .h(px(pane_h))
                .bg(t.c("bg-app"))
                .p(px(20.0))
                .gap(px(10.0))
                .items_center()
                .justify_center()
                .text_center()
                .child(icon("Alert02Icon", 20.0, t.c("danger")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Local services unavailable", "本机服务不可用")),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(reason_label),
                )
                .child(
                    action_btn(
                        "panel-live-deck-reconnect",
                        Some("RefreshIcon"),
                        t.tr("Reconnect", "重新连接"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.retry_live(this.active, window, cx);
                    })),
                )
                .into_any_element();
        }

        if let Some(code) = self.live_artifacts.list_error.as_deref() {
            let err_label = artifact_error_label(code, t);
            return col()
                .id("panel-live-deck-list-error")
                .w(px(pane_w))
                .h(px(pane_h))
                .bg(t.c("bg-app"))
                .p(px(20.0))
                .gap(px(10.0))
                .items_center()
                .justify_center()
                .text_center()
                .child(icon("Alert02Icon", 20.0, t.c("danger")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Slides could not be loaded", "无法加载幻灯片")),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(err_label),
                )
                .child(
                    action_btn(
                        "panel-live-deck-list-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_artifacts_list(cx);
                    })),
                )
                .into_any_element();
        }

        self.ensure_live_artifacts_loaded(cx);
        if !self.live_artifacts.loaded {
            return col()
                .id("panel-live-deck-list-loading")
                .w(px(pane_w))
                .h(px(pane_h))
                .bg(t.c("bg-app"))
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icon("Presentation01Icon", 20.0, t.c("text-tertiary")))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading slides…", "正在加载幻灯片…")),
                )
                .into_any_element();
        }

        let session_key = self.current_local_live_session_key().map(str::to_owned);
        let slides: Vec<ArtifactSummary> = session_key
            .as_deref()
            .map(|key| {
                session_slides(&self.live_artifacts.items, key)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        if session_key.is_none() || slides.is_empty() {
            self.live_artifacts.deck.clear_active();
            return col()
                .id("panel-live-deck-empty")
                .w(px(pane_w))
                .h(px(pane_h))
                .bg(t.c("bg-app"))
                .p(px(20.0))
                .gap(px(12.0))
                .items_center()
                .justify_center()
                .child(empty_card(
                    "Presentation01Icon",
                    t.tr("No slides in this session", "本会话暂无幻灯片"),
                    t.tr(
                        "When the agent creates a slide deck in this session, it will appear here for side-by-side preview.",
                        "智能体在当前会话生成幻灯片后，将自动出现在这里供侧栏预览。",
                    ),
                    t,
                ))
                .child(
                    action_btn(
                        "panel-live-deck-browse-artifacts",
                        Some("StackStarIcon"),
                        t.tr("Browse artifacts", "浏览产物"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_pane(Some(Pane::Artifacts), cx);
                    })),
                )
                .into_any_element();
        }

        let slide_refs: Vec<&ArtifactSummary> = slides.iter().collect();
        if let Some(target_id) = self
            .live_artifacts
            .deck
            .sync_session(session_key.as_deref(), &slide_refs)
        {
            if self.services_ready() {
                let req_ver = self.live_artifacts.deck.requested_version;
                self.request_live_deck_read(target_id, req_ver, cx);
            } else if self.live_artifacts.deck.detail.is_none() {
                self.live_artifacts.deck.detail_error = Some("disconnected".into());
            }
        }

        let focus = self.ensure_live_deck_focus(cx);
        let focus_click = focus.clone();
        let active_id = self
            .live_artifacts
            .deck
            .active_artifact_id
            .clone()
            .unwrap_or_else(|| slides[0].id.clone());
        let detail = self.live_artifacts.deck.detail.clone();
        let detail_error = self.live_artifacts.deck.detail_error.clone();
        let selection = self.live_artifacts.deck.current_selection();
        let stage_w = (pane_w - 24.0).max(200.0);

        let slide_count = detail
            .as_ref()
            .and_then(|d| match &d.content {
                ArtifactContent::Slides { slides, .. } => Some(slides.len()),
                _ => None,
            })
            .unwrap_or(0);

        if let Some(d) = detail.as_ref()
            && let ArtifactContent::Slides {
                slides: deck_slides,
                ..
            } = &d.content
            && !deck_slides.is_empty()
        {
            let active = selection.selected_slide.min(deck_slides.len() - 1);
            let active_slide = &deck_slides[active];
            let preload_paths: Vec<String> = if !active_slide.images.is_empty() {
                active_slide
                    .images
                    .iter()
                    .take(2)
                    .map(|i| i.path.clone())
                    .collect()
            } else {
                active_slide.image.iter().cloned().collect()
            };
            for path in preload_paths {
                if self.live_artifacts.deck.images.entry(&path).is_none() {
                    self.request_live_deck_image(path, cx);
                }
            }
        }

        let header = self.render_live_deck_header(&slides, &active_id, detail.as_ref(), cx);
        let mut body = col().w_full().min_w_0().p(px(12.0)).gap(px(10.0));

        if let Some(code) = detail_error.as_deref()
            && detail.is_some()
        {
            let retry_id = active_id.clone();
            let retry_ver = self.live_artifacts.deck.requested_version;
            body = body.child(
                row()
                    .w_full()
                    .min_w_0()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("danger"))
                    .bg(t.c("bg-surface"))
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(artifact_error_label(code, t)),
                    )
                    .child(
                        chip_btn(
                            "panel-live-deck-inline-retry",
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_deck_read(retry_id.clone(), retry_ver, cx);
                        })),
                    ),
            );
        }

        match detail.as_ref() {
            None => {
                if let Some(code) = detail_error.as_deref() {
                    let retry_id = active_id.clone();
                    let retry_ver = self.live_artifacts.deck.requested_version;
                    body = body.child(
                        col()
                            .w_full()
                            .py(px(48.0))
                            .px(px(12.0))
                            .gap(px(8.0))
                            .items_center()
                            .text_center()
                            .child(icon("Alert02Icon", 18.0, t.c("danger")))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(artifact_error_label(code, t)),
                            )
                            .child(
                                action_btn(
                                    "panel-live-deck-read-retry",
                                    Some("RefreshIcon"),
                                    t.tr("Retry", "重试"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_deck_read(
                                            retry_id.clone(),
                                            retry_ver,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    );
                } else {
                    body = body.child(
                        div()
                            .w_full()
                            .py(px(64.0))
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Loading slide deck…", "正在加载幻灯片…")),
                    );
                }
            }
            Some(d) => match &d.content {
                ArtifactContent::Slides {
                    aspect,
                    total_slides,
                    slides: deck_slides,
                    truncated,
                    ..
                } => {
                    if deck_slides.is_empty() {
                        body = body.child(empty_card(
                            "Presentation01Icon",
                            t.tr("No slides in this version", "该版本暂无幻灯片"),
                            t.tr(
                                "The slides file contains zero slides.",
                                "幻灯片文件中没有页面。",
                            ),
                            t,
                        ));
                    } else {
                        let count = deck_slides.len();
                        let active = selection.selected_slide.min(count - 1);
                        let active_slide = &deck_slides[active];
                        let grid_open = selection.grid;
                        let show_notes = !selection.notes_hidden;
                        let has_notes = active_slide.notes.is_some();

                        let prev_tip: gpui::SharedString =
                            t.tr("Previous slide (←)", "上一页 (←)").into();
                        let next_tip: gpui::SharedString =
                            t.tr("Next slide (→)", "下一页 (→)").into();
                        let nav = row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .child(
                                        action_btn(
                                            "panel-live-deck-grid",
                                            Some("GridViewIcon"),
                                            if grid_open {
                                                t.tr("Single", "单页")
                                            } else {
                                                t.tr("Grid", "总览")
                                            },
                                            grid_open,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                let cur =
                                                    this.live_artifacts.deck.current_selection();
                                                this.live_artifacts.deck.set_grid(!cur.grid);
                                                this.focus_live_deck(window, cx);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .when(has_notes && !grid_open, |el| {
                                        el.child(
                                            action_btn(
                                                "panel-live-deck-notes",
                                                Some("Note01Icon"),
                                                if show_notes {
                                                    t.tr("Hide notes", "隐藏备注")
                                                } else {
                                                    t.tr("Notes", "备注")
                                                },
                                                show_notes,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    let cur = this
                                                        .live_artifacts
                                                        .deck
                                                        .current_selection();
                                                    this.live_artifacts
                                                        .deck
                                                        .set_notes_hidden(!cur.notes_hidden);
                                                    this.focus_live_deck(window, cx);
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                    })
                                    .when(*truncated, |el| {
                                        el.child(pill_badge(
                                            t.tr("Truncated", "已截断"),
                                            t.c("bg-subtle"),
                                            t.c("settings-warn-ink"),
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(5.0))
                                    .child(
                                        row()
                                            .id("panel-live-deck-prev")
                                            .role(Role::Button)
                                            .aria_label(prev_tip.clone())
                                            .size(px(26.0))
                                            .justify_center()
                                            .rounded(px(6.0))
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .bg(t.c("bg-surface"))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .when(active == 0, |el| el.opacity(0.45))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(prev_tip.clone()).build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let cur =
                                                    this.live_artifacts.deck.current_selection();
                                                this.live_artifacts.deck.set_selected_slide(
                                                    cur.selected_slide.saturating_sub(1),
                                                );
                                                this.focus_live_deck(window, cx);
                                                cx.notify();
                                            }))
                                            .child(icon(
                                                "ArrowLeft01Icon",
                                                13.0,
                                                t.c("text-primary"),
                                            )),
                                    )
                                    .child(pill_badge(
                                        format!("{} / {}", active + 1, count),
                                        t.c("bg-subtle"),
                                        t.c("text-primary"),
                                    ))
                                    .child(
                                        row()
                                            .id("panel-live-deck-next")
                                            .role(Role::Button)
                                            .aria_label(next_tip.clone())
                                            .size(px(26.0))
                                            .justify_center()
                                            .rounded(px(6.0))
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .bg(t.c("bg-surface"))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .when(active + 1 >= count, |el| el.opacity(0.45))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(next_tip.clone()).build(window, cx)
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let cur =
                                                    this.live_artifacts.deck.current_selection();
                                                let max_idx = count.saturating_sub(1);
                                                this.live_artifacts.deck.set_selected_slide(
                                                    (cur.selected_slide + 1).min(max_idx),
                                                );
                                                this.focus_live_deck(window, cx);
                                                cx.notify();
                                            }))
                                            .child(icon(
                                                "ArrowRight01Icon",
                                                13.0,
                                                t.c("text-primary"),
                                            )),
                                    ),
                            );

                        body = body.child(nav);

                        if grid_open {
                            body = body.child(self.render_live_deck_grid(
                                deck_slides,
                                active,
                                stage_w,
                                cx,
                            ));
                        } else {
                            body = body.child(self.render_slide_card(
                                active_slide,
                                SlideCardOpts {
                                    total: *total_slides,
                                    aspect: aspect.as_deref(),
                                    stage_w,
                                    presenting: false,
                                    show_notes,
                                    slide_pins: &[],
                                    image_store: ImageStore::DeckPane,
                                },
                                cx,
                            ));
                            if count > 1 {
                                let mut outline = row().w_full().min_w_0().flex_wrap().gap(px(5.0));
                                for (i, slide) in deck_slides.iter().enumerate() {
                                    outline = outline.child(
                                        chip_btn(
                                            ("panel-live-deck-outline", i),
                                            slide_short_title(slide, t),
                                            i == active,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.live_artifacts.deck.set_selected_slide(i);
                                                this.focus_live_deck(window, cx);
                                                cx.notify();
                                            }),
                                        ),
                                    );
                                }
                                body = body.child(outline);
                            }
                            body = body.child(
                                div()
                                    .w_full()
                                    .pt(px(2.0))
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Keys: ← / → slide · Home / End · G grid · N notes",
                                        "快捷键：← / → 翻页 · Home / End · G 总览 · N 备注",
                                    )),
                            );
                        }
                    }
                }
                ArtifactContent::TooLarge { size, max_bytes } => {
                    let msg = if t.zh {
                        format!(
                            "当前幻灯片大小 {}，超出侧栏原生预览上限 {}。",
                            format_bytes_short(*size),
                            format_bytes_short(*max_bytes)
                        )
                    } else {
                        format!(
                            "This slide deck is {}, above the {} native preview limit.",
                            format_bytes_short(*size),
                            format_bytes_short(*max_bytes)
                        )
                    };
                    body = body.child(
                        surface_card(t)
                            .w_full()
                            .min_w_0()
                            .p(px(16.0))
                            .gap(px(8.0))
                            .items_center()
                            .text_center()
                            .child(icon("Presentation01Icon", 20.0, t.c("text-tertiary")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Slide deck too large to preview",
                                        "幻灯片过大，暂不支持预览",
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(msg),
                            ),
                    );
                }
                ArtifactContent::Empty {} => {
                    body = body.child(empty_card(
                        "Presentation01Icon",
                        t.tr("Empty slide deck", "空白幻灯片"),
                        t.tr(
                            "This version does not contain slide content yet.",
                            "该版本尚未包含幻灯片内容。",
                        ),
                        t,
                    ));
                }
                _ => {
                    body = body.child(empty_card(
                        "Presentation01Icon",
                        t.tr("Preview unavailable", "暂不支持预览"),
                        t.tr(
                            "Open this artifact in the full Artifacts view for details.",
                            "请在完整产物页中查看该产物详情。",
                        ),
                        t,
                    ));
                }
            },
        }

        let scroll = &self.live_artifacts.deck.scroll;
        col()
            .id("panel-live-deck-root")
            .w(px(pane_w))
            .h(px(pane_h))
            .min_h_0()
            .bg(t.c("bg-app"))
            .track_focus(&focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    window.focus(&focus_click, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.handle_live_deck_key(event, slide_count, window, cx);
            }))
            .child(header)
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .w_full()
                    .flex_1()
                    .child(
                        div()
                            .id("panel-live-deck-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .child(body),
                    )
                    .child(scrollbar("panel-live-deck-scrollbar", scroll, t)),
            )
            .into_any_element()
    }
}
