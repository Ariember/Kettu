mod live;
mod motion;

pub(crate) use live::GalleryState;

use std::sync::{Arc, OnceLock};

use gpui::{
    AnyElement, BoxShadow, Div, Entity, Focusable as _, FontWeight, Hsla, PathBuilder,
    SharedString, div, point, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};

use super::kit::{
    action_btn, artifact_card_shadow, artifact_page_lift_shadow, chip_btn, empty_card,
    kettu_checkbox, mix, pill_badge, px_val, seg_btn, seg_track, status_dot, surface_card,
};
use crate::{
    Pane, Workbench,
    artifacts_live::LiveKind,
    session::{ExampleArtifact, Session},
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, elevated_card_shadow, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtifactKind {
    Document,
    Slides,
    Sheet,
    Web,
    Canvas,
}

impl ArtifactKind {
    // Canonical empty-state order: Document, Slides, Sheet, Page, Canvas.
    const ALL: [Self; 5] = [
        Self::Document,
        Self::Slides,
        Self::Sheet,
        Self::Web,
        Self::Canvas,
    ];

    fn idx(self) -> usize {
        match self {
            Self::Document => 0,
            Self::Slides => 1,
            Self::Sheet => 2,
            Self::Web => 3,
            Self::Canvas => 4,
        }
    }

    fn icon_name(self) -> &'static str {
        match self {
            Self::Document => "File01Icon",
            Self::Slides => "Presentation01Icon",
            Self::Sheet => "GridTableIcon",
            Self::Web => "BrowserIcon",
            Self::Canvas => "PaintBoardIcon",
        }
    }

    fn label(self, t: Theme) -> &'static str {
        LiveKind::from(self).ask_label(t)
    }

    fn tab_label(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("Documents", "文档"),
            Self::Slides => t.tr("Slides", "幻灯片"),
            Self::Sheet => t.tr("Sheets", "表格"),
            Self::Web => t.tr("Pages", "网页"),
            Self::Canvas => t.tr("Canvases", "画布"),
        }
    }

    fn hint(self, t: Theme) -> &'static str {
        LiveKind::from(self).ask_hint(t)
    }

    fn colors(self, t: Theme) -> (Hsla, Hsla) {
        LiveKind::from(self).colors(t)
    }
}

impl LiveKind {
    fn ask_label(self, t: Theme) -> &'static str {
        match self {
            Self::Slides => t.tr("Slide deck", "幻灯片"),
            Self::Sheet => t.tr("Spreadsheet", "表格"),
            Self::Web => t.tr("Web page", "网页"),
            _ => self.label(t),
        }
    }

    fn ask_hint(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("A write-up, spec or notes", "一份说明、规格或笔记"),
            Self::Slides => t.tr("Slides to present or share", "用来讲解或分享的幻灯片"),
            Self::Sheet => t.tr("A table of numbers, with formulas", "带公式的数字表格"),
            Self::Diagram => t.tr("A flow or how parts connect", "流程，或各部分怎么连起来"),
            Self::Web => t.tr("A page that opens in a browser", "在浏览器里打开的页面"),
            Self::Canvas => t.tr("Screens and flows side by side", "并排摆放的界面和流程"),
        }
    }

    fn with_ask_line(self, draft: &str, t: Theme) -> String {
        let line = match self {
            Self::Document => t.tr("Make a document artifact: ", "做一份文档 artifact："),
            Self::Slides => t.tr("Make a slide deck artifact: ", "做一份幻灯片 artifact："),
            Self::Sheet => t.tr("Make a spreadsheet artifact: ", "做一份表格 artifact："),
            Self::Diagram => t.tr("Make a diagram artifact: ", "画一张图 artifact："),
            Self::Web => t.tr("Make a web page artifact: ", "做一个网页 artifact："),
            Self::Canvas => t.tr(
                "Make a canvas artifact with several pages: ",
                "做一个多页的画布 artifact：",
            ),
        };
        let written = draft.trim_end();
        if written.is_empty() {
            line.to_owned()
        } else {
            format!("{written}\n\n{line}")
        }
    }
}

impl From<ArtifactKind> for LiveKind {
    fn from(kind: ArtifactKind) -> Self {
        match kind {
            ArtifactKind::Document => Self::Document,
            ArtifactKind::Slides => Self::Slides,
            ArtifactKind::Sheet => Self::Sheet,
            ArtifactKind::Web => Self::Web,
            ArtifactKind::Canvas => Self::Canvas,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ArrangeMode {
    #[default]
    Recent,
    ByProject,
    Name,
}

impl ArrangeMode {
    fn next(self) -> Self {
        match self {
            Self::Recent => Self::ByProject,
            Self::ByProject => Self::Name,
            Self::Name => Self::Recent,
        }
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Recent => t.tr("Recent", "最近更新"),
            Self::ByProject => t.tr("By project", "按项目分组"),
            Self::Name => t.tr("Name", "按名称"),
        }
    }
}

#[derive(Clone)]
struct LiveArtifact {
    num_id: usize,
    id: &'static str,
    kind: ArtifactKind,
    title: String,
    version: &'static str,
    session_idx: usize,
    project: String,
    session_title: String,
    agent: &'static str,
    is_deck: bool,
    pinned: bool,
    unseen: bool,
}

#[derive(Default)]
pub(crate) struct ArtifactsState {
    kind_tab: Option<ArtifactKind>,
    project_filter: Option<String>,
    arrange: ArrangeMode,
    select_mode: bool,
    selected_ids: Vec<&'static str>,
    pinned_ids: Vec<&'static str>,
    seen_ids: Vec<&'static str>,
    trashed_ids: Vec<&'static str>,
    purged_ids: Vec<&'static str>,
    trash_open: bool,
    pub(crate) search_input: Option<Entity<InputState>>,
}

impl ExampleArtifact {
    fn id(self) -> &'static str {
        match self {
            Self::RetentionDeck => "art-q4-deck",
            Self::WeeklyReport => "art-weekly-report",
            Self::ExportMatrix => "art-export-sheet",
            Self::DaylightCases => "art-dst-canvas",
        }
    }

    fn kind(self) -> ArtifactKind {
        match self {
            Self::RetentionDeck => ArtifactKind::Slides,
            Self::WeeklyReport => ArtifactKind::Document,
            Self::ExportMatrix => ArtifactKind::Sheet,
            Self::DaylightCases => ArtifactKind::Canvas,
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        self.kind().icon_name()
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::RetentionDeck => t.tr("Slides", "演示文稿"),
            Self::ExportMatrix => t.tr("Sheet", "表格"),
            _ => self.kind().label(t),
        }
    }

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::RetentionDeck => t.tr("Q4 Retention Deck", "第四季度留存率演示文稿"),
            Self::WeeklyReport => t.tr("Weekly Habit Report", "每周习惯复盘报告"),
            Self::ExportMatrix => t.tr("Habit Export Field Matrix", "导出格式字段对照表"),
            Self::DaylightCases => t.tr("DST Boundary Cases", "夏令时日历边界画布"),
        }
    }

    pub(crate) fn version(self) -> &'static str {
        match self {
            Self::RetentionDeck => "v3",
            Self::WeeklyReport => "v2",
            Self::ExportMatrix | Self::DaylightCases => "v1",
        }
    }
}

impl ArtifactsState {
    fn example(&self, demo: bool, session: &Session) -> Option<ExampleArtifact> {
        if !demo {
            return None;
        }
        let example = session.example_artifact()?;
        (!self.purged_ids.contains(&example.id())).then_some(example)
    }

    fn visible_example(&self, demo: bool, session: &Session) -> Option<ExampleArtifact> {
        self.example(demo, session)
            .filter(|example| !self.trashed_ids.contains(&example.id()))
    }

    fn collect(
        &self,
        demo: bool,
        sessions: &[Session],
        t: Theme,
    ) -> (Vec<LiveArtifact>, Vec<LiveArtifact>) {
        let mut items = Vec::new();
        for (session_idx, s) in sessions.iter().enumerate() {
            let Some(example) = self.example(demo, s) else {
                continue;
            };
            let id = example.id();
            let is_deck = example == ExampleArtifact::RetentionDeck;
            items.push(LiveArtifact {
                num_id: example as usize,
                id,
                kind: example.kind(),
                title: example.title(t).to_owned(),
                version: example.version(),
                session_idx,
                project: if s.project.trim().is_empty() {
                    t.tr("No project", "无项目").to_string()
                } else {
                    s.project.clone()
                },
                session_title: s.title.clone(),
                agent: s.agent,
                is_deck,
                pinned: self.pinned_ids.contains(&id),
                unseen: is_deck && !self.seen_ids.contains(&id),
            });
        }
        // Keep the sample's original recency order independent of session order.
        items.sort_by_key(|item| item.num_id);
        items
            .into_iter()
            .partition(|item| !self.trashed_ids.contains(&item.id))
    }
}

impl Workbench {
    pub(crate) fn ask_for_live_artifact(
        &mut self,
        kind: LiveKind,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.live.is_some() && self.artifact_navigation_blocked(cx) {
            return;
        }
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        // The new session may already have a draft of its own. Read it
        // after switching so the originating conversation stays untouched.
        let project = if self.live.is_none() {
            self.sessions.get(self.active).map(|s| s.project.clone())
        } else if let Some(detail) = &self.live_artifacts.detail {
            detail.summary.project.clone()
        } else if self.live_artifacts.gallery.no_project {
            None
        } else {
            self.live_artifacts
                .project_filter
                .clone()
                .or_else(|| self.new_session_shortcut_project())
        };
        self.new_session(project, window, cx);
        if self.page != crate::Page::Chat {
            return;
        }
        let draft = kind.with_ask_line(&self.composer.value(cx), t);
        if (self.host.is_some() || self.live.is_some())
            && draft.encode_utf16().count() > crate::host::MAX_PROMPT_UNITS
        {
            self.notice(crate::host::draft_limit_notice(t), cx);
            return;
        }
        self.composer.set_value(draft, window, cx);
    }

    fn ensure_artifacts_input(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        if self.pages.artifacts.search_input.is_some() {
            return;
        }
        let ph = self.theme.tr("Search artifacts", "搜索产物");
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
        self.pages.subscriptions.push(sub);
        self.pages.artifacts.search_input = Some(entity);
    }

    pub(crate) fn board_demo_artifacts(&self) -> Vec<crate::board::DemoArtifact> {
        if !self.demo {
            return Vec::new();
        }
        self.collect_artifacts()
            .0
            .into_iter()
            .filter(|a| a.session_idx == self.active)
            .map(|a| crate::board::DemoArtifact {
                title: a.title,
                icon: a.kind.icon_name(),
                version: a.version,
                is_deck: a.is_deck,
            })
            .collect()
    }

    fn collect_artifacts(&self) -> (Vec<LiveArtifact>, Vec<LiveArtifact>) {
        self.pages
            .artifacts
            .collect(self.demo, &self.sessions, self.theme)
    }

    pub(crate) fn artifact_library_search(&self) -> Option<&Entity<InputState>> {
        if self.live.is_some() {
            let library = &self.live_artifacts;
            if !library.loaded
                || (library.items.is_empty() && library.deleted.is_empty())
                || library.selected_id.is_some()
                || library.renaming.is_some()
                || library.saving_to_project.is_some()
                || library.confirm_erase.is_some()
                || library.confirm_save_back.is_some()
                || library.open_office.is_some()
                || library.consents_open
            {
                return None;
            }
            return library.search_input.as_ref();
        }
        // Empty libraries render creation tiles in place of the toolbar.
        if !self
            .sessions
            .iter()
            .any(|s| self.pages.artifacts.example(self.demo, s).is_some())
        {
            return None;
        }
        self.pages.artifacts.search_input.as_ref()
    }

    pub(crate) fn focus_artifacts_search(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(input) = self.artifact_library_search() else {
            return false;
        };
        if input.read(cx).is_composing() {
            return false;
        }
        if self.live.is_some() {
            self.live_artifacts.gallery.show_header();
        }
        input.update(cx, |field, cx| {
            field.focus(window, cx);
            field.select_all(window, cx);
        });
        true
    }

    pub(crate) fn artifacts_escape(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        if self.live.is_some() {
            if self.live_artifacts.selected_id.is_some() {
                return self.artifact_viewer_escape(cx);
            }
            if self.live_artifacts.gallery.close_menu() {
                cx.notify();
                return true;
            }
        }
        let Some(input) = self.artifact_library_search().cloned() else {
            return false;
        };
        let field = input.read(cx);
        if field.is_composing() {
            return false;
        }
        if self.live.is_some()
            && !field.focus_handle(cx).is_focused(window)
            && self.live_artifacts.gallery.exit_selection()
        {
            cx.notify();
            return true;
        }
        if self.live.is_none()
            && self.pages.artifacts.select_mode
            && !field.focus_handle(cx).is_focused(window)
        {
            self.pages.artifacts.select_mode = false;
            self.pages.artifacts.selected_ids.clear();
            return true;
        }
        if field.value().is_empty() {
            return false;
        }
        input.update(cx, |field, cx| field.set_value(String::new(), window, cx));
        true
    }

    pub(crate) fn live_example_artifact(&self, session: &Session) -> Option<ExampleArtifact> {
        self.pages.artifacts.visible_example(self.demo, session)
    }

    pub(crate) fn render_artifacts_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_artifacts_page(width, height, window, cx);
        }
        self.ensure_artifacts_input(window, cx);
        let t = self.theme;
        let viewport = px_val(window.viewport_size().width);
        let small = viewport <= 600.;
        let (pad_x, pad_top, pad_bot) = if small {
            (16., 52., 40.)
        } else if viewport <= 759. {
            (24., 46., 48.)
        } else {
            (32., 46., 56.)
        };
        // .k-arts-scroll reserves the scrollbar even when the page fits.
        let gutter = SCROLLBAR_WIDTH;
        let container = (width - gutter).max(0.);
        let inner_w = (container.min(1120.) - 2. * pad_x).max(0.);

        let hero = col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(if small { 20.0 } else { 24.0 }))
                    .line_height(px(if small { 26.0 } else { 32.0 }))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Artifacts", "产物")),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .text_color(t.c("shell-text"))
                    .child(t.tr(
                        "Documents, slide decks, pages and canvases the agents made, in every project.",
                        "智能体在各个项目里做的文档、幻灯片、网页和画布。",
                    )),
            );

        let (mut live, trashed) = self.collect_artifacts();
        let motion = motion::Grid::new(window, cx, t);

        if live.is_empty() && trashed.is_empty() {
            return div()
                .id("arts-empty-scroll")
                .w(px(width.max(0.0)))
                .h(px(height.max(0.0)))
                .bg(t.c("bg-app"))
                .overflow_y_scrollbar()
                .pl(px(pad_x))
                .pr(px(pad_x + gutter))
                .pt(px(pad_top))
                .pb(px(pad_bot))
                .child(
                    col()
                        .w_full()
                        .max_w(px(inner_w))
                        .mx_auto()
                        .child(hero)
                        .child(
                            div()
                                .mt(px(36.0))
                                .child(self.render_no_artifacts(container, inner_w, &motion, cx)),
                        ),
                )
                .into_any_element();
        }

        let query = self
            .pages
            .artifacts
            .search_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let kind_tab = self.pages.artifacts.kind_tab;
        let proj_flt = self.pages.artifacts.project_filter.clone();

        live.retain(|item| {
            if let Some(k) = kind_tab
                && item.kind != k
            {
                return false;
            }
            if let Some(ref pf) = proj_flt
                && &item.project != pf
            {
                return false;
            }
            if !query.is_empty() {
                let hay = format!(
                    "{} {} {}",
                    item.title.to_lowercase(),
                    item.project.to_lowercase(),
                    item.session_title.to_lowercase()
                );
                if !hay.contains(&query) {
                    return false;
                }
            }
            true
        });

        live.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| match self.pages.artifacts.arrange {
                    ArrangeMode::Recent => std::cmp::Ordering::Equal,
                    ArrangeMode::ByProject => a.project.cmp(&b.project).then(a.title.cmp(&b.title)),
                    ArrangeMode::Name => a.title.cmp(&b.title),
                })
        });

        let make_row = self.render_artifacts_make_row(cx);
        let head_row = self.render_artifacts_toolbar(live.len(), &query, cx);

        let gap_x = 14.0_f32;
        let cols = ((inner_w + gap_x) / (228.0 + gap_x))
            .floor()
            .clamp(1.0, 4.0) as usize;
        let card_w = ((inner_w - gap_x * (cols.saturating_sub(1) as f32)) / (cols as f32))
            .floor()
            .max(200.0);

        let grid_section = if live.is_empty() {
            col()
                .gap(px(12.0))
                .items_center()
                .child(empty_card(
                    "Search01Icon",
                    t.tr("No matching artifacts", "没有匹配的产物"),
                    t.tr(
                        "Try clearing the active search or kind/project filter.",
                        "可尝试清除当前的搜索词或类型、项目筛选条件。",
                    ),
                    t,
                ))
                .child(
                    action_btn(
                        "arts-clear-filters",
                        Some("Cancel01Icon"),
                        t.tr("Clear filters", "清除筛选"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pages.artifacts.kind_tab = None;
                        this.pages.artifacts.project_filter = None;
                        if let Some(inp) = this.pages.artifacts.search_input.clone() {
                            inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                        }
                        cx.notify();
                    })),
                )
        } else if self.pages.artifacts.arrange == ArrangeMode::ByProject {
            let mut groups: Vec<String> = Vec::new();
            for item in &live {
                if !groups.contains(&item.project) {
                    groups.push(item.project.clone());
                }
            }
            let mut grouped = col().gap(px(18.0));
            for g in groups {
                let slice: Vec<&LiveArtifact> = live.iter().filter(|it| it.project == g).collect();
                grouped = grouped.child(
                    col()
                        .gap(px(10.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(icon("FolderMark", 14.0, t.c("icon-default")))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .line_height(px(18.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(format!("{} ({})", g, slice.len())),
                                ),
                        )
                        .child(self.render_artifact_rows(&slice, cols, card_w, gap_x, &motion, cx)),
                );
            }
            grouped
        } else {
            let refs: Vec<&LiveArtifact> = live.iter().collect();
            self.render_artifact_rows(&refs, cols, card_w, gap_x, &motion, cx)
        };

        let mut page_col = col()
            .w_full()
            .max_w(px(inner_w))
            .mx_auto()
            .child(hero)
            .child(div().mt(px(22.0)).child(make_row))
            .child(div().mt(px(24.0)).child(head_row));

        if self.pages.artifacts.select_mode {
            page_col = page_col.child(div().mt(px(12.0)).child(self.render_artifacts_bulk_bar(cx)));
        }

        page_col = page_col.child(div().mt(px(16.0)).child(grid_section));

        if !trashed.is_empty() {
            page_col = page_col.child(
                div()
                    .mt(px(28.0))
                    .child(self.render_artifacts_trash(&trashed, cx)),
            );
        }

        div()
            .id("arts-main-scroll")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_y_scrollbar()
            .pl(px(pad_x))
            .pr(px(pad_x + gutter))
            .pt(px(pad_top))
            .pb(px(pad_bot))
            .child(page_col)
            .into_any_element()
    }

    fn render_no_artifacts(
        &self,
        container: f32,
        inner_w: f32,
        motion: &motion::Grid,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (cols, tile_w) = empty_artifact_grid(container, inner_w);
        let gap = TILE_GAP;
        let mut grid = col().mt(px(16.)).gap(px(gap));
        for chunk in ArtifactKind::ALL.chunks(cols) {
            let mut r = row().items_stretch().gap(px(gap));
            for &kind in chunk {
                let (fg, _) = kind.colors(t);
                let mark_bg = mix(t.c("shell-card"), fg, 0.11);
                let panel_w = (tile_w - 14.0).max(0.);
                r = r.child(
                    motion.tile(
                        col()
                            .when(kind == ArtifactKind::Slides, |d| {
                                crate::ui::test_target(d, "new-slide-deck")
                            })
                            .id(("arts-empty-kind", kind.idx()))
                            .role(gpui::Role::Button)
                            .aria_label(kind.label(t))
                            .aria_description(kind.hint(t))
                            .group("artifact-tile")
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_color(t.c("focus")))
                            .w(px(tile_w))
                            .min_w_0()
                            .flex_shrink_0()
                            .p(px(6.0))
                            .rounded(px(20.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-surface"))
                            .shadow(artifact_card_shadow(t, false))
                            .cursor_pointer()
                            .hover(|s| {
                                s.border_color(t.c("shell-line-strong"))
                                    .shadow(artifact_card_shadow(t, true))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ask_for_live_artifact(kind.into(), window, cx);
                            }))
                            .child(
                                col()
                                    .px(px(9.0))
                                    .pt(px(7.0))
                                    .pb(px(9.0))
                                    .gap(px(4.0))
                                    .child(
                                        row()
                                            .gap(px(8.0))
                                            .child(
                                                row()
                                                    .justify_center()
                                                    .flex_shrink_0()
                                                    .w(px(22.0))
                                                    .h(px(22.0))
                                                    .rounded(px(6.0))
                                                    .bg(mark_bg)
                                                    .child(icon(kind.icon_name(), 13.0, fg)),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(13.0))
                                                    .line_height(px(20.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(kind.label(t)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .line_height(px(16.0))
                                            .text_color(t.c("shell-muted"))
                                            .child(kind.hint(t)),
                                    ),
                            )
                            .child(motion.sketch(
                                kind.icon_name(),
                                kind.into(),
                                kind.label(t),
                                panel_w,
                            )),
                        kind.icon_name(),
                    ),
                );
            }
            grid = grid.child(r);
        }

        let import_label = t.tr("Import a file or folder…", "导入文件或文件夹…");
        col()
            .w_full()
            .child(
                col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .line_height(px(22.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Ask an agent to make one", "让智能体做一份")),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Pick a kind to start a session with it in mind. Whatever an agent makes, in any session, shows up here.",
                                "选一种，开一个带着它的会话。智能体在任何会话里做出的东西，都会出现在这里。",
                            )),
                    ),
            )
            .child(grid)
            .child(
                row()
                    .flex_wrap()
                    .mt(px(24.0))
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Or bring in a page you already have",
                                "或者导入你已有的页面",
                            )),
                    )
                    .child(
                        row()
                            .id("arts-empty-import")
                            .role(gpui::Role::Button)
                            .aria_label(import_label)
                            .cursor_pointer()
                            .h(px(28.))
                            .pl(px(8.))
                            .pr(px(10.))
                            .rounded(px(6.))
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .bg(t.c("shell-card"))
                            .shadow(elevated_card_shadow(t, t.c("border-subtle")))
                            .hover(move |s| s.shadow(elevated_card_shadow(t, t.c("border-default"))))
                            .gap(px(6.))
                            .child(icon("Upload04Icon", 16., t.c("icon-default")))
                            .child(import_label)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice(
                                    this.theme.tr(
                                        "Local preview: importing disk files requires the Oinas artifact host.",
                                        "本地预览：导入磁盘文件或文件夹需要接入 Oinas 产物主机。",
                                    ),
                                    cx,
                                );
                            })),
                    ),
            )
    }

    fn render_artifacts_make_row(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let mut bar = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"));

        let mut kinds_row = row().flex_wrap().gap(px(6.0)).child(
            div()
                .mr(px(4.0))
                .text_size(px(12.0))
                .line_height(px(16.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Make:", "新建：")),
        );

        for kind in ArtifactKind::ALL {
            let (fg, _) = kind.colors(t);
            let tint = mix(t.c("bg-surface"), fg, 0.11);
            kinds_row = kinds_row.child(
                row()
                    .when(kind == ArtifactKind::Slides, |d| {
                        crate::ui::test_target(d, "new-slide-deck")
                    })
                    .id(("arts-make-btn", kind.idx()))
                    .h(px(28.0))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")).border_color(t.c("border-default")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_for_live_artifact(kind.into(), window, cx);
                    }))
                    .child(
                        row()
                            .justify_center()
                            .w(px(18.0))
                            .h(px(18.0))
                            .rounded(px(5.0))
                            .bg(tint)
                            .child(icon(kind.icon_name(), 11.5, fg)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(kind.label(t)),
                    ),
            );
        }

        bar = bar.child(kinds_row).child(
            action_btn(
                "arts-import-btn",
                Some("Upload04Icon"),
                t.tr("Import…", "导入…"),
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.notice(
                    this.theme.tr(
                        "Local preview: importing disk files requires the Oinas artifact host.",
                        "本地预览：导入磁盘文件需要接入 Oinas 产物主机。",
                    ),
                    cx,
                );
            })),
        );
        bar
    }

    fn render_artifacts_toolbar(
        &self,
        shown_count: usize,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind_tab = self.pages.artifacts.kind_tab;
        let projects = self.live_projects();
        let active_proj = self.pages.artifacts.project_filter.clone();

        let mut tabs = seg_track(t).flex_wrap().child(
            seg_btn(
                "arts-tab-all",
                t.tr("All", "全部"),
                Some(shown_count),
                kind_tab.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.artifacts.kind_tab = None;
                cx.notify();
            })),
        );

        for kind in ArtifactKind::ALL {
            tabs = tabs.child(
                seg_btn(
                    ("arts-tab", kind.idx()),
                    kind.tab_label(t),
                    None,
                    kind_tab == Some(kind),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pages.artifacts.kind_tab = Some(kind);
                    cx.notify();
                })),
            );
        }

        let proj_label: SharedString = match &active_proj {
            Some(p) => format!("{}: {}", t.tr("Project", "项目"), p).into(),
            None => t.tr("All projects", "全部项目").into(),
        };

        let mut controls = row().flex_wrap().gap(px(8.0));
        if let Some(search_input) = &self.pages.artifacts.search_input {
            controls = controls.child(
                row()
                    .w(px(180.0))
                    .h(px(28.0))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(icon("Search01Icon", 13.0, t.c("text-tertiary")))
                    .child(
                        Input::new(search_input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    )
                    .when(!query.is_empty(), |el| {
                        el.child(
                            div()
                                .id("arts-search-clear")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(inp) = this.pages.artifacts.search_input.clone() {
                                        inp.update(cx, |st, cx| {
                                            st.set_value(String::new(), window, cx)
                                        });
                                    }
                                }))
                                .child(icon("Cancel01Icon", 12.0, t.c("text-tertiary"))),
                        )
                    }),
            );
        }

        if !projects.is_empty() {
            controls = controls.child(
                chip_btn("arts-proj-filter", proj_label, active_proj.is_some(), t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let next = match &this.pages.artifacts.project_filter {
                            None => projects.first().cloned(),
                            Some(cur) => {
                                let pos = projects.iter().position(|p| p == cur);
                                pos.and_then(|i| projects.get(i + 1).cloned())
                            }
                        };
                        this.pages.artifacts.project_filter = next;
                        cx.notify();
                    }),
                ),
            );
        }

        controls = controls
            .child(
                chip_btn(
                    "arts-arrange-btn",
                    self.pages.artifacts.arrange.label(t),
                    self.pages.artifacts.arrange != ArrangeMode::Recent,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.artifacts.arrange = this.pages.artifacts.arrange.next();
                    cx.notify();
                })),
            )
            .child(
                chip_btn(
                    "arts-select-toggle",
                    if self.pages.artifacts.select_mode {
                        t.tr("Done", "完成选择")
                    } else {
                        t.tr("Select", "多选")
                    },
                    self.pages.artifacts.select_mode,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.artifacts.select_mode = !this.pages.artifacts.select_mode;
                    if !this.pages.artifacts.select_mode {
                        this.pages.artifacts.selected_ids.clear();
                    }
                    cx.notify();
                })),
            );

        row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(tabs)
            .child(controls)
    }

    fn render_artifacts_bulk_bar(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let count = self.pages.artifacts.selected_ids.len();
        row()
            .flex_wrap()
            .justify_between()
            .px(px(14.0))
            .py(px(8.0))
            .gap(px(8.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-selected"))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(format!(
                        "{} {}",
                        count,
                        t.tr("artifacts selected", "项产物已选")
                    )),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "arts-bulk-seen",
                            Some("Tick02Icon"),
                            t.tr("Mark seen", "标为已读"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            for id in this.pages.artifacts.selected_ids.drain(..) {
                                if !this.pages.artifacts.seen_ids.contains(&id) {
                                    this.pages.artifacts.seen_ids.push(id);
                                }
                            }
                            this.pages.artifacts.select_mode = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "arts-bulk-trash",
                            Some("Delete02Icon"),
                            t.tr("Move to trash", "移入回收站"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            for id in this.pages.artifacts.selected_ids.drain(..) {
                                if !this.pages.artifacts.trashed_ids.contains(&id) {
                                    this.pages.artifacts.trashed_ids.push(id);
                                }
                            }
                            this.pages.artifacts.select_mode = false;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_artifact_rows(
        &self,
        items: &[&LiveArtifact],
        cols: usize,
        card_w: f32,
        gap_x: f32,
        motion: &motion::Grid,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let mut out = col().gap(px(18.0));
        for chunk in items.chunks(cols.max(1)) {
            let mut r = row().items_stretch().gap(px(gap_x));
            for item in chunk {
                r = r.child(
                    motion.tile(self.render_artifact_card(item, card_w, motion, cx), item.id),
                );
            }
            out = out.child(r);
        }
        out
    }

    // Live artifact card matching artifact-card.css (.k-art__open: head on top, inset panel below)
    fn render_artifact_card(
        &self,
        item: &LiveArtifact,
        card_w: f32,
        motion: &motion::Grid,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let num_id = item.num_id;
        let id = item.id;
        let s_idx = item.session_idx;
        let is_deck = item.is_deck;
        let select_mode = self.pages.artifacts.select_mode;
        let is_selected = self.pages.artifacts.selected_ids.contains(&id);
        let (kind_fg, _) = item.kind.colors(t);
        let mark_bg = mix(t.c("bg-surface"), kind_fg, 0.11);
        let panel_w = (card_w - 14.).max(0.);

        let cover = if is_deck {
            div()
                .w(px(panel_w))
                .rounded(px(14.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .overflow_hidden()
                .child(crate::deck::deck_preview(panel_w, t))
        } else {
            motion.sketch(id, item.kind.into(), item.title.clone(), panel_w)
        };

        col()
            .id(("artifact-card", num_id))
            .role(if select_mode {
                gpui::Role::CheckBox
            } else {
                gpui::Role::Button
            })
            .aria_label(item.title.clone())
            .when(select_mode, |card| card.aria_toggled(is_selected.into()))
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_color(t.c("focus")))
            .group("artifact-tile")
            .w(px(card_w))
            .p(px(6.0))
            .rounded(px(20.0))
            .border_1()
            .border_color(if is_selected {
                t.c("control-on")
            } else {
                t.c("border-subtle")
            })
            .bg(t.c("bg-surface"))
            .shadow(artifact_card_shadow(t, false))
            .cursor_pointer()
            .hover(|s| {
                s.border_color(t.c("shell-line-strong"))
                    .shadow(artifact_card_shadow(t, true))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.pages.artifacts.select_mode {
                    if let Some(pos) = this
                        .pages
                        .artifacts
                        .selected_ids
                        .iter()
                        .position(|&x| x == id)
                    {
                        this.pages.artifacts.selected_ids.remove(pos);
                    } else {
                        this.pages.artifacts.selected_ids.push(id);
                    }
                    cx.notify();
                    return;
                }
                if !this.pages.artifacts.seen_ids.contains(&id) {
                    this.pages.artifacts.seen_ids.push(id);
                }
                this.open_session(s_idx, window, cx);
                if is_deck {
                    this.show_pane(Some(Pane::Deck), cx);
                }
            }))
            .child(
                col()
                    .px(px(9.0))
                    .pt(px(7.0))
                    .pb(px(9.0))
                    .gap(px(4.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(7.0))
                                    .when(select_mode, |el| {
                                        el.child(kettu_checkbox(is_selected, t))
                                    })
                                    .when(!select_mode, |el| {
                                        el.child(
                                            row()
                                                .flex_none()
                                                .justify_center()
                                                .w(px(22.0))
                                                .h(px(22.0))
                                                .rounded(px(6.0))
                                                .bg(mark_bg)
                                                .child(icon(item.kind.icon_name(), 12.5, kind_fg)),
                                        )
                                    })
                                    .when(!select_mode && item.unseen, |el| {
                                        el.child(status_dot(t.c("attention-dot"), 7.0))
                                    })
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .line_height(px(20.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(item.title.clone()),
                                    ),
                            )
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(3.0))
                                    .child(pill_badge(
                                        item.version,
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    ))
                                    .child(
                                        row()
                                            .id(("art-pin", num_id))
                                            .justify_center()
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded(px(6.0))
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(pos) = this
                                                    .pages
                                                    .artifacts
                                                    .pinned_ids
                                                    .iter()
                                                    .position(|&x| x == id)
                                                {
                                                    this.pages.artifacts.pinned_ids.remove(pos);
                                                } else {
                                                    this.pages.artifacts.pinned_ids.push(id);
                                                }
                                                cx.notify();
                                            }))
                                            .child(icon(
                                                "PinIcon",
                                                12.0,
                                                if item.pinned {
                                                    t.c("attention")
                                                } else {
                                                    t.c("text-tertiary")
                                                },
                                            )),
                                    )
                                    .child(
                                        row()
                                            .id(("art-del", num_id))
                                            .justify_center()
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded(px(6.0))
                                            .hover(|s| s.bg(t.c("danger-tint")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if !this.pages.artifacts.trashed_ids.contains(&id) {
                                                    this.pages.artifacts.trashed_ids.push(id);
                                                }
                                                cx.notify();
                                            }))
                                            .child(icon(
                                                "Delete02Icon",
                                                12.0,
                                                t.c("text-tertiary"),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(5.0))
                            .child(icon(item.agent, 12.0, agent_mark_color(item.agent, t)))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!("{} · {}", item.project, item.session_title)),
                            ),
                    ),
            )
            .child(cover)
    }

    fn render_artifacts_trash(
        &self,
        trashed: &[LiveArtifact],
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = self.pages.artifacts.trash_open;

        let mut section = col().gap(px(10.0)).child(
            row()
                .flex_wrap()
                .justify_between()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-subtle"))
                .child(
                    row()
                        .id("arts-trash-toggle")
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.artifacts.trash_open = !this.pages.artifacts.trash_open;
                            cx.notify();
                        }))
                        .child(crate::ui::chevron(
                            "arts-trash-chev",
                            open,
                            14.0,
                            t.c("text-tertiary"),
                            t,
                        ))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(format!(
                                    "{} ({})",
                                    t.tr("Recently deleted", "最近删除"),
                                    trashed.len()
                                )),
                        ),
                )
                .when(open, |el| {
                    el.child(
                        action_btn(
                            "arts-trash-empty",
                            Some("Delete02Icon"),
                            t.tr("Empty trash", "清空回收站"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let ids = std::mem::take(&mut this.pages.artifacts.trashed_ids);
                            for id in ids {
                                if !this.pages.artifacts.purged_ids.contains(&id) {
                                    this.pages.artifacts.purged_ids.push(id);
                                }
                            }
                            cx.notify();
                        })),
                    )
                }),
        );

        if open {
            let mut list = surface_card(t).overflow_hidden();
            for (i, item) in trashed.iter().enumerate() {
                let id = item.id;
                let (fg, tint) = item.kind.colors(t);
                list = list.child(
                    row()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(9.0))
                        .when(i > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(10.0))
                                .child(
                                    row()
                                        .flex_none()
                                        .justify_center()
                                        .w(px(24.0))
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .bg(tint)
                                        .child(icon(item.kind.icon_name(), 13.0, fg)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .line_height(px(18.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(format!("{} · {}", item.title, item.project)),
                                ),
                        )
                        .child(
                            action_btn(
                                ("arts-restore", item.num_id),
                                Some("DeletePutBackIcon"),
                                t.tr("Restore", "恢复"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.pages.artifacts.trashed_ids.retain(|&x| x != id);
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            section = section.child(list);
        }

        section
    }
}

const TILE_GAP: f32 = 14.;
const PAGE_INSET: f32 = 12.;

fn empty_artifact_grid(container: f32, inner_w: f32) -> (usize, f32) {
    let cols = if container <= 900. { 2 } else { 4 };
    let tile_w = (inner_w - TILE_GAP * (cols - 1) as f32) / cols as f32;
    (cols, tile_w.max(0.))
}

fn sketch_page_size(panel_w: f32) -> (f32, f32) {
    let width = (panel_w - PAGE_INSET * 2.).max(0.);
    (width, width * 10. / 16.)
}

pub(crate) fn sketch_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = if t.dark {
        gpui::white().opacity(0.10)
    } else {
        t.c("border-subtle")
    };
    elevated_card_shadow(t, edge)
}

// One normalized texture per glow color. The two CSS ellipses reuse those
// textures at every size and phase, including while the window resizes.
fn sketch_glow(
    kind: LiveKind,
    t: Theme,
    renderer: &gpui::SvgRenderer,
) -> Option<Arc<gpui::RenderImage>> {
    static GLOWS: [OnceLock<Option<Arc<gpui::RenderImage>>>; LiveKind::ALL.len()] =
        [const { OnceLock::new() }; LiveKind::ALL.len()];
    GLOWS[kind.idx()]
        .get_or_init(|| {
            let rgb = t
                .c(match kind {
                    LiveKind::Document => "kind-document-glow",
                    LiveKind::Slides => "kind-slides-glow",
                    LiveKind::Sheet => "kind-sheet-glow",
                    LiveKind::Web => "kind-web-glow",
                    LiveKind::Canvas => "kind-canvas-glow",
                    LiveKind::Diagram => "kind-diagram-glow",
                })
                .to_rgb();
            let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|value| (value * 255.).round() as u8);
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="192" height="192">
            <defs><radialGradient id="glow">
                <stop offset="0" stop-color="rgb({r},{g},{b})"/>
                <stop offset="0.48" stop-color="rgb({r},{g},{b})" stop-opacity="0.42"/>
                <stop offset="1" stop-color="rgb({r},{g},{b})" stop-opacity="0"/>
            </radialGradient></defs>
            <circle cx="96" cy="96" r="96" fill="url(#glow)"/>
        </svg>"#
            );
            match renderer.render_single_frame(svg.as_bytes(), 1.) {
                Ok(image) => Some(image),
                Err(error) => {
                    eprintln!("Cannot rasterize {kind:?} artifact glow: {error}");
                    None
                }
            }
        })
        .clone()
}

#[derive(Clone, Copy)]
enum Glow {
    Left,
    Right,
}

impl Glow {
    fn color(self, kind: LiveKind) -> LiveKind {
        match self {
            Self::Left => kind,
            Self::Right => match kind {
                LiveKind::Document | LiveKind::Sheet => LiveKind::Web,
                LiveKind::Slides | LiveKind::Diagram => LiveKind::Canvas,
                LiveKind::Canvas | LiveKind::Web => LiveKind::Document,
            },
        }
    }

    fn frame(self, seconds: f32) -> [f32; 4] {
        // k-art-drift-a/b: translations use the unscaled ellipse size, and
        // scale() pivots around its center. Each iteration alternates direction.
        let ([x, y, w, h], duration, middle, end) = match self {
            Self::Left => (
                [-0.30, 0.22, 0.96, 0.92],
                6.,
                [0.55, -0.22, 1.25],
                [0.20, 0.14, 0.85],
            ),
            Self::Right => (
                [0.36, 0.10, 0.92, 0.96],
                7.,
                [-0.55, 0.24, 0.85],
                [-0.22, -0.16, 1.25],
            ),
        };
        let phase = 1. - ((seconds / duration).rem_euclid(2.) - 1.).abs();
        let (from, to, progress) = if phase < 0.5 {
            ([0., 0., 1.], middle, phase * 2.)
        } else {
            (middle, end, phase * 2. - 1.)
        };
        let p = css_ease_in_out(progress);
        let [dx, dy, scale] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * p);
        let inset = (1. - scale) * 0.5;
        [
            x + w * (dx + inset),
            y + h * (dy + inset),
            w * scale,
            h * scale,
        ]
    }
}

// CSS ease-in-out is cubic-bezier(0.42, 0, 0.58, 1). Invert the time
// coordinate with Newton's method before evaluating the value coordinate.
fn css_ease_in_out(progress: f32) -> f32 {
    let mut t = progress;
    for _ in 0..3 {
        let x = t * (1.26 + t * (-0.78 + 0.52 * t));
        t -= (x - progress) / (1.26 - 1.56 * t * (1. - t));
    }
    t * t * (3. - 2. * t)
}

fn glow_layer(kind: LiveKind, t: Theme, hovered: bool) -> Div {
    // GPUI skips painting invisible children. Only the layer matching the
    // whole card's hover state draws, so leaving also drops its animation clock.
    let layer = div().absolute().inset_0();
    let layer = if hovered {
        layer
            .invisible()
            .opacity(0.50)
            .group_hover("artifact-tile", |s| s.visible())
    } else {
        layer
            .opacity(0.34)
            .group_hover("artifact-tile", |s| s.invisible())
    };
    paint_glow_layer(layer, kind, t, hovered)
}

pub(crate) fn deck_card_glow(t: Theme, open: bool) -> Div {
    let layer = div()
        .absolute()
        .inset_0()
        .opacity(if open { 0.5 } else { 0.34 });
    paint_glow_layer(layer, LiveKind::Slides, t, false)
}

fn paint_glow_layer(layer: Div, kind: LiveKind, t: Theme, hovered: bool) -> Div {
    layer.child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    return;
                }
                let animate = hovered
                    && !t.reduce_motion
                    && window.is_visible()
                    && window.is_window_hovered();
                let seconds = if animate {
                    let now = cx.background_executor().now();
                    window.with_global_id("artifact-glow-drift".into(), |id, window| {
                        window.with_element_state(id, |start, _| {
                            let start = start.unwrap_or(now);
                            (now.duration_since(start).as_secs_f32(), start)
                        })
                    })
                } else {
                    0.
                };
                let renderer = cx.svg_renderer();
                for glow in [Glow::Left, Glow::Right] {
                    let Some(texture) = sketch_glow(glow.color(kind), t, &renderer) else {
                        return;
                    };
                    let [x, y, w, h] = glow.frame(seconds);
                    let panel = bounds.size;
                    let image = gpui::Bounds::new(
                        bounds.origin + point(panel.width * x, panel.height * y),
                        gpui::size(panel.width * w, panel.height * h),
                    );
                    if let Err(error) = window.paint_image(
                        bounds,
                        image,
                        gpui::Corners::all(px(14.)),
                        texture,
                        0,
                        false,
                    ) {
                        eprintln!("Cannot paint {kind:?} artifact glow: {error}");
                        return;
                    }
                }
                if animate {
                    window.request_animation_frame();
                }
            },
        )
        .size_full(),
    )
}

fn sketch_title(title: SharedString, size: f32, color: Hsla) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(size))
        .line_height(px(size * 1.4))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(title)
}

fn document_sketch(title: SharedString, t: Theme) -> Div {
    col()
        .size_full()
        .items_center()
        .pt(px(12.))
        .bg(t.c("shell-frame"))
        .child(
            col()
                .flex_shrink_0()
                .w(gpui::relative(0.64))
                .h(gpui::relative(1.20))
                .pt(px(12.))
                .px(px(12.))
                .rounded(px(4.))
                .bg(t.c("shell-card"))
                .shadow(sketch_shadow(t))
                .gap(px(5.))
                .child(
                    div()
                        .w(px(18.))
                        .h(px(3.))
                        .mb(px(1.))
                        .rounded(px(2.))
                        .bg(t.c("sketch-accent")),
                )
                .child(sketch_title(title, 9., t.c("shell-strong")).mb(px(4.)))
                .children([0.92, 1., 0.84, 0., 0.96, 0.70].into_iter().map(|width| {
                    if width == 0. {
                        div().h(px(3.))
                    } else {
                        div()
                            .w(gpui::relative(width))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(t.c("shell-chip"))
                    }
                })),
        )
}

fn slide_sketch(title: SharedString, page_w: f32, t: Theme) -> Div {
    let slide_w = page_w * 0.82;
    row()
        .size_full()
        .justify_center()
        .bg(t.c("shell-frame"))
        .child(
            col()
                .w(px(slide_w))
                .h(px(slide_w * 9. / 16.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(5.))
                .bg(t.c("sketch-accent"))
                .shadow(sketch_shadow(t))
                .child(
                    div()
                        .w(px(22.))
                        .h(px(3.))
                        .mb(px(6.))
                        .rounded(px(2.))
                        .bg(t.c("sketch-on-accent-soft")),
                )
                .child(sketch_title(title, 10., t.c("sketch-on-accent")))
                .child(
                    row().mt(px(6.)).flex_1().items_end().gap(px(5.)).children(
                        [0.40, 0.65, 0.52, 0.88]
                            .into_iter()
                            .enumerate()
                            .map(|(index, height)| {
                                div()
                                    .w(gpui::relative(0.12))
                                    .h(gpui::relative(height))
                                    .rounded_t(px(2.))
                                    .bg(t.c(if index == 3 {
                                        "sketch-on-accent"
                                    } else {
                                        "sketch-on-accent-bar"
                                    }))
                            }),
                    ),
                ),
        )
}

fn web_sketch(title: SharedString, t: Theme) -> Div {
    let accent = t.c("sketch-accent");
    let chip = t.c("shell-chip");
    col()
        .size_full()
        .child(
            row()
                .flex_shrink_0()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(div().w(px(10.)).h(px(4.)).rounded(px(2.)).bg(accent))
                .children((0..2).map(|_| div().w(px(16.)).h(px(4.)).rounded(px(2.)).bg(chip))),
        )
        .child(
            col()
                .flex_shrink_0()
                .gap(px(5.))
                .px(px(10.))
                .pt(px(10.))
                .pb(px(8.))
                .child(sketch_title(title, 11., t.c("shell-strong")))
                .child(
                    div()
                        .w(gpui::relative(0.70))
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(chip),
                )
                .child(div().w(px(30.)).h(px(9.)).rounded(px(3.)).bg(accent)),
        )
        .child(
            row()
                .gap(px(5.))
                .px(px(10.))
                .children((0..3).map(|_| div().flex_1().h(px(26.)).rounded(px(4.)).bg(chip))),
        )
}

fn canvas_sketch(diagram: bool, t: Theme) -> Div {
    let accent = t.c("sketch-accent");
    let dot = t.c("shell-line-strong");
    let grid = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut y = 4.5;
            while y < px_val(bounds.size.height) {
                let mut x = 4.5;
                while x < px_val(bounds.size.width) {
                    let origin = bounds.origin + point(px(x - 0.8), px(y - 0.8));
                    let dot_bounds = gpui::Bounds::new(origin, gpui::size(px(1.6), px(1.6)));
                    window.paint_quad(
                        gpui::fill(dot_bounds, dot).corner_radii(gpui::Corners::all(px(0.8))),
                    );
                    x += 9.;
                }
                y += 9.;
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();
    let wire = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // The wire in sketch.tsx uses a 100 x 60 viewBox with non-scaling stroke.
            let at = |x: f32, y: f32| {
                bounds.origin
                    + point(
                        bounds.size.width * (x / 100.),
                        bounds.size.height * (y / 60.),
                    )
            };
            let mut path = PathBuilder::stroke(px(0.8)).dash_array(&[px(2.), px(1.5)]);
            if diagram {
                path.move_to(at(30., 30.));
                path.line_to(at(40., 30.));
                path.move_to(at(60., 30.));
                path.line_to(at(65., 30.));
                path.move_to(at(70., 17.));
                path.line_to(at(65., 17.));
                path.line_to(at(65., 43.));
                path.line_to(at(70., 43.));
            } else {
                path.move_to(at(26., 34.));
                path.cubic_bezier_to(at(40., 46.), at(32., 34.), at(34., 46.));
                path.move_to(at(56., 46.));
                path.cubic_bezier_to(at(70., 30.), at(62., 46.), at(64., 30.));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, accent);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();
    let paper = div()
        .relative()
        .size_full()
        .bg(t.c("shell-frame"))
        .child(grid);
    if diagram {
        return paper
            .children(
                [(0.10, 0.38), (0.40, 0.38), (0.70, 0.16), (0.70, 0.60)]
                    .into_iter()
                    .map(|(x, y)| {
                        div()
                            .absolute()
                            .left(gpui::relative(x))
                            .top(gpui::relative(y))
                            .w(gpui::relative(0.20))
                            .h(gpui::relative(0.24))
                            .rounded(px(4.))
                            .bg(mix(t.c("shell-card"), accent, 0.14))
                            .shadow(sketch_shadow(t))
                    }),
            )
            .child(wire);
    }
    paper
        .children(
            [(0.08, 0.18), (0.38, 0.30), (0.68, 0.14)]
                .into_iter()
                .map(|(x, y)| {
                    div()
                        .absolute()
                        .left(gpui::relative(x))
                        .top(gpui::relative(y))
                        .w(gpui::relative(0.24))
                        .h(gpui::relative(0.58))
                        .rounded(px(4.))
                        .bg(t.c("shell-card"))
                        .shadow(sketch_shadow(t))
                        .child(
                            div()
                                .absolute()
                                .left(gpui::relative(0.12))
                                .top(gpui::relative(0.12))
                                .w(gpui::relative(0.76))
                                .h(gpui::relative(0.22))
                                .rounded(px(2.))
                                .bg(accent.opacity(0.22)),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(gpui::relative(0.12))
                                .bottom(gpui::relative(0.14))
                                .w(gpui::relative(0.55))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(t.c("shell-chip")),
                        )
                }),
        )
        .child(wire)
}

pub(crate) fn page_sketch(kind: LiveKind, title: SharedString, page_w: f32, t: Theme) -> Div {
    match kind {
        LiveKind::Document | LiveKind::Sheet => document_sketch(title, t),
        LiveKind::Slides => slide_sketch(title, page_w, t),
        LiveKind::Web => web_sketch(title, t),
        LiveKind::Canvas | LiveKind::Diagram => canvas_sketch(kind == LiveKind::Diagram, t),
    }
}

pub(crate) fn preview_panel(kind: Option<LiveKind>, t: Theme) -> Div {
    let mut panel = div()
        .relative()
        .flex_shrink_0()
        .rounded(px(14.))
        .overflow_hidden()
        .bg(t.c("shell-subtle"));

    if let Some(kind) = kind
        && !t.dark
        && !t.reduce_transparency
    {
        panel = panel
            .child(glow_layer(kind, t, false))
            .child(glow_layer(kind, t, true));
    }
    panel.child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(14.))
            .border_1()
            .border_color(t.c("border-subtle")),
    )
}

fn render_kind_sketch(
    kind: LiveKind,
    title: SharedString,
    width: f32,
    lift: f32,
    t: Theme,
    thumbnail: Option<Div>,
) -> Div {
    let (page_w, page_h) = sketch_page_size(width);
    let height = page_h + 2. * PAGE_INSET;
    let sketch = page_sketch(kind, title, page_w, t);
    preview_panel(Some(kind), t)
        .w(px(width))
        .h(px(height))
        .child(crate::ui::motion::Translate {
            offset: point(px(0.), px(-3. * lift)),
            child: div()
                .absolute()
                .left(px(PAGE_INSET))
                .top(px(PAGE_INSET))
                .w(px(page_w))
                .h(px(page_h))
                .rounded(px(6.))
                .overflow_hidden()
                .bg(t.c("shell-card"))
                .shadow(sketch_shadow(t))
                .group_hover("artifact-tile", move |s| {
                    s.shadow(artifact_page_lift_shadow(t))
                })
                .child(sketch)
                .children(thumbnail)
                .into_any_element(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Message;

    const THEME: Theme = Theme {
        dark: false,
        zh: false,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    };

    #[test]
    fn artifact_requests_append_the_selected_kind_without_overwriting_the_draft() {
        for (zh, locale) in [
            (
                false,
                include_str!("../../../../src/shared/locales/en/artifacts.json"),
            ),
            (
                true,
                include_str!("../../../../src/shared/locales/zh-CN/artifacts.json"),
            ),
        ] {
            let t = Theme { zh, ..THEME };
            let words: serde_json::Value = serde_json::from_str(locale).unwrap();
            for (kind, key) in LiveKind::ALL
                .into_iter()
                .zip(["document", "slides", "sheet", "diagram", "web", "canvas"])
            {
                assert_eq!(kind.ask_label(t), words["page"]["askKinds"][key]["name"]);
                assert_eq!(kind.ask_hint(t), words["page"]["askKinds"][key]["line"]);
                let line = words["page"]["askLine"][key].as_str().unwrap();
                assert_eq!(kind.with_ask_line(" \n", t), line);
                assert_eq!(
                    kind.with_ask_line("  草稿 🦊 \n", t),
                    format!("  草稿 🦊\n\n{line}")
                );
            }
        }
    }

    #[test]
    fn artifact_ownership_follows_the_example_not_its_index_or_title() {
        let mut sessions = crate::session::examples(THEME);
        let lookalike = || {
            Session::new(
                "habit-tracker".into(),
                "weekly CSV 导出 timezone 时区",
                "ClaudeMark",
                vec![Message::User("A new conversation".into())],
            )
        };
        sessions.insert(0, lookalike());
        sessions.insert(2, lookalike());
        let state = ArtifactsState::default();
        assert!(state.collect(false, &sessions, THEME).0.is_empty());
        assert!(state.collect(true, &sessions[..3], THEME).0.is_empty());
        for session in &mut sessions {
            session.title = "Renamed".to_owned();
        }
        let live = state.collect(true, &sessions, THEME).0;
        assert_eq!(live.len(), 4);
        for item in &live {
            let owner = &sessions[item.session_idx];
            assert_eq!(item.is_deck, owner.messages.contains(&Message::Deck));
            assert_eq!(state.visible_example(true, owner).unwrap().id(), item.id);
        }
        let deck = &live[0];
        assert!(deck.is_deck);
        assert_ne!(deck.session_idx, 2);
        sessions[deck.session_idx]
            .messages
            .retain(|m| *m != Message::Deck);
        assert!(
            state
                .collect(true, &sessions, THEME)
                .0
                .iter()
                .all(|a| !a.is_deck)
        );
    }

    #[test]
    fn archived_deleted_and_copied_examples_do_not_create_live_artifacts() {
        let mut sessions = crate::session::examples(THEME);
        let mut state = ArtifactsState::default();
        let deck = state.collect(true, &sessions, THEME).0.remove(0);
        let source = &mut sessions[deck.session_idx];
        let copy = Session::new(
            source.project.clone(),
            source.title.clone(),
            source.agent,
            source.messages.clone(),
        );
        assert_eq!(state.visible_example(true, &copy), None);
        source.archived = true;
        assert_eq!(state.visible_example(true, source), None);
        source.archived = false;
        state.trashed_ids.push(deck.id);
        assert_eq!(state.visible_example(true, source), None);
        let (live, trash) = state.collect(true, &sessions, THEME);
        assert_eq!(live.len(), 3);
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].id, deck.id);
        state.trashed_ids.clear();
        state.purged_ids.push(deck.id);
        let (live, trash) = state.collect(true, &sessions, THEME);
        assert_eq!(live.len(), 3);
        assert!(trash.is_empty());
    }

    #[test]
    fn sketch_glow_renders_both_centers_and_the_css_opacity_stop() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let kind = LiveKind::Document;
        let sample = |glow: Glow, x: f32, y: f32| {
            let [left, top, width, height] = glow.frame(0.);
            let frame = sketch_glow(glow.color(kind), t, &renderer)
                .expect("GPUI should rasterize the card background");
            let size = frame.size(0);
            let w = u32::from(size.width) as usize;
            let h = u32::from(size.height) as usize;
            let px = ((x - left) / width * w as f32) as usize;
            let py = ((y - top) / height * h as f32) as usize;
            frame.as_bytes(0).unwrap()[(py * w + px) * 4 + 3]
        };
        assert_eq!(sample(Glow::Left, 0., 0.23), 0);
        assert!(sample(Glow::Left, 0.18, 0.68) > 245);
        assert!(sample(Glow::Right, 0.82, 0.58) > 245);
        // At 48% of the first ellipse's radius, opacity is 42% before compositing.
        assert!((100..=114).contains(&sample(Glow::Left, 0.18, 0.46)));
        let texture = sketch_glow(kind, t, &renderer).unwrap();
        assert!(Arc::ptr_eq(
            &texture,
            &sketch_glow(kind, t, &renderer).unwrap()
        ));
    }

    #[test]
    fn glow_drift_follows_independent_alternating_css_keyframes() {
        let check = |glow: Glow, time, expected: [f32; 4]| {
            let [x, y, w, h] = glow.frame(time);
            let actual = [x + w * 0.5, y + h * 0.5, w, h];
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 0.00001,
                    "{actual} != {expected}"
                );
            }
        };
        check(Glow::Left, 3., [0.708, 0.4776, 1.20, 1.15]);
        check(Glow::Left, 6., [0.372, 0.8088, 0.816, 0.782]);
        check(Glow::Right, 3.5, [0.314, 0.8104, 0.782, 0.816]);
        check(Glow::Right, 7., [0.6176, 0.4264, 1.15, 1.20]);
        for (glow, period) in [(Glow::Left, 6.), (Glow::Right, 7.)] {
            assert_eq!(glow.frame(period * 2.), glow.frame(0.));
            assert_eq!(glow.frame(period * 1.75), glow.frame(period * 0.25));
        }
        assert!((css_ease_in_out(0.25) - 0.129162).abs() < 0.00001);
    }

    #[test]
    fn empty_grid_switches_at_the_scroll_container_breakpoint() {
        let (cols, tile) = empty_artifact_grid(900., 836.);
        assert_eq!(cols, 2);
        assert_eq!(tile * 2. + TILE_GAP, 836.);
        let (cols, tile) = empty_artifact_grid(901., 837.);
        assert_eq!(cols, 4);
        assert_eq!(tile * 4. + 3. * TILE_GAP, 837.);
    }

    #[test]
    fn artifact_preview_scales_after_insetting_the_page() {
        // 222px tile with a 1px border, 6px rim and 12px inset on either side.
        assert_eq!(sketch_page_size(208.), (184., 115.));
        assert_eq!(sketch_page_size(152.), (128., 80.));
        assert_eq!(sketch_page_size(23.), (0., 0.));
    }
}
