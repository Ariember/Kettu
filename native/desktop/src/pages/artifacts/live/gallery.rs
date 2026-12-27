use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use crate::{
    artifacts_live::{State, import::ImportKind},
    pages::{
        artifacts::motion::Grid,
        kit::{card_shadow, kettu_checkbox},
    },
    ui::{agents::agent_mark, scrollbar, test_target, text_medium, ui_medium},
};
use gpui::{
    Context, ElementId, ListAlignment, ListOffset, ListState, Pixels, Point, Stateful, Window,
};

use super::*;

mod menus;
#[cfg(test)]
mod tests;

const GAP: f32 = 14.;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Group {
    Project(Option<String>),
    Session(Option<String>),
}

#[derive(Clone, PartialEq, Eq)]
enum Menu {
    Filter,
    Arrange,
    Import,
    Card(String),
}

#[derive(Default)]
struct Selection {
    ids: HashSet<String>,
    anchor: Option<String>,
    confirm: bool,
    pending: Option<u32>,
}

impl Selection {
    fn toggle(&mut self, items: &[ArtifactSummary], order: &[usize], index: usize, extend: bool) {
        if self.pending.is_some() {
            return;
        }
        let Some(&item) = order.get(index) else {
            return;
        };
        let id = &items[item].id;
        self.confirm = false;
        if extend
            && let Some(anchor) = &self.anchor
            && let Some(start) = order.iter().position(|&i| items[i].id == *anchor)
        {
            for &i in &order[start.min(index)..=start.max(index)] {
                self.ids.insert(items[i].id.clone());
            }
            return;
        }
        if !self.ids.remove(id) {
            self.ids.insert(id.clone());
        }
        self.anchor = Some(id.clone());
    }
}

#[derive(Default)]
pub(crate) struct GalleryState {
    list: Option<ListState>,
    columns: usize,
    anchors: Vec<Option<String>>,
    menu: Option<(Menu, Point<Pixels>)>,
    selection: Option<Selection>,
    folded: HashSet<Group>,
    only_changed: bool,
    pub(in crate::pages::artifacts) no_project: bool,
    agent: Option<String>,
}

impl GalleryState {
    pub(in crate::pages::artifacts) fn show_header(&self) {
        if let Some(list) = &self.list {
            list.scroll_to(ListOffset::default());
        }
    }

    pub(in crate::pages::artifacts) fn close_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }

    pub(in crate::pages::artifacts) fn exit_selection(&mut self) -> bool {
        if let Some(selection) = &mut self.selection
            && selection.confirm
        {
            selection.confirm = false;
            return true;
        }
        self.selection.take().is_some()
    }

    fn moving(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| s.pending.is_some())
    }
}

#[derive(Clone, Copy)]
struct Layout {
    width: f32,
    columns: usize,
    card: f32,
    tiles: usize,
    scale: f32,
}

impl Layout {
    fn new(width: f32, scale: f32) -> Self {
        let padding = if width < 640. { 16. } else { 32. };
        let width = (width - padding * 2. - SCROLLBAR_WIDTH).clamp(0., 1136.);
        let columns = ((width + GAP) / (220. * scale + GAP)).floor().clamp(1., 4.) as usize;
        let card = ((width + GAP) / columns as f32 - GAP).max(0.);
        let tiles = if width >= 750. * scale {
            3
        } else if width >= 464. * scale {
            2
        } else {
            1
        };
        Self {
            width,
            columns,
            card,
            tiles,
            scale,
        }
    }

    fn row_height(self) -> Pixels {
        // Use the same inset and aspect ratio as the card, including its two text lines.
        let page = crate::pages::artifacts::sketch_page_size((self.card - 14.).max(0.));
        px(76. + 37. * self.scale + page.1)
    }
}

enum Row {
    Header,
    Group {
        key: Group,
        label: String,
        count: usize,
    },
    Cards(Range<usize>),
    Trash,
    Deleted(usize),
}

struct Gallery {
    layout: Layout,
    rows: Vec<Row>,
    order: Rc<Vec<usize>>,
    query: String,
    changed: usize,
    matching_filters: usize,
    shown: usize,
    now: i64,
}

fn updated(item: &ArtifactSummary) -> bool {
    item.unseen && !item.editing && item.deleted_at.is_none()
}

fn matches_query(item: &ArtifactSummary, query: &str) -> bool {
    query.is_empty()
        || [
            Some(item.title.as_str()),
            item.project_name.as_deref(),
            item.session_title.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|text| text.to_lowercase().contains(query))
}

fn matches_filters(state: &State, item: &ArtifactSummary) -> bool {
    state.kind_filter.is_none_or(|kind| item.kind == kind)
        && state
            .project_filter
            .as_ref()
            .is_none_or(|path| item.project.as_ref() == Some(path))
        && (!state.gallery.no_project || item.project.is_none())
        && (!state.gallery.only_changed || updated(item))
        && state
            .gallery
            .agent
            .as_deref()
            .is_none_or(|id| item.agent_id.as_deref() == Some(id))
}

impl Gallery {
    fn build(state: &State, layout: Layout, query: String, t: Theme) -> Self {
        let search = query.to_lowercase();
        let mut changed = 0;
        let mut matching_filters = 0;
        let mut order = Vec::new();
        for (i, item) in state.items.iter().enumerate() {
            changed += usize::from(updated(item));
            if matches_filters(state, item) {
                matching_filters += 1;
                if matches_query(item, &search) {
                    order.push(i);
                }
            }
        }

        if state.arrange == LiveArrange::Name {
            order.sort_by_cached_key(|&i| state.items[i].title.to_lowercase());
        } else {
            order.sort_by_key(|&i| std::cmp::Reverse(state.items[i].updated_at));
        }
        let shown = order.len();
        let mut rows = vec![Row::Header];
        let mut visible = Vec::with_capacity(order.len());
        if matches!(
            state.arrange,
            LiveArrange::ByProject | LiveArrange::BySession
        ) {
            let mut groups = Vec::<(Group, String, Vec<usize>)>::new();
            let mut index = HashMap::<Group, usize>::new();
            for i in order {
                let item = &state.items[i];
                let key = if state.arrange == LiveArrange::BySession {
                    Group::Session(item.session_id.clone())
                } else {
                    Group::Project(item.project.clone())
                };
                let group = *index.entry(key.clone()).or_insert_with(|| {
                    let label = match &key {
                        Group::Session(None) => t.tr("Imported", "导入的"),
                        Group::Session(Some(_)) => item
                            .session_title
                            .as_deref()
                            .unwrap_or_else(|| t.tr("Deleted session", "已删除的会话")),
                        Group::Project(_) => item
                            .project_name
                            .as_deref()
                            .or(item.project.as_deref())
                            .unwrap_or_else(|| t.tr("No project", "无项目")),
                    };
                    groups.push((key, label.to_owned(), Vec::new()));
                    groups.len() - 1
                });
                groups[group].2.push(i);
            }
            for (key, label, items) in groups {
                let folded = state.gallery.folded.contains(&key);
                rows.push(Row::Group {
                    key,
                    label,
                    count: items.len(),
                });
                if !folded {
                    append_cards(&mut rows, &mut visible, items, layout.columns);
                }
            }
        } else {
            append_cards(&mut rows, &mut visible, order, layout.columns);
        }
        if !state.deleted.is_empty() {
            rows.push(Row::Trash);
            if state.trash_open {
                rows.extend((0..state.deleted.len()).map(Row::Deleted));
            }
        }
        Self {
            layout,
            query,
            rows,
            order: Rc::new(visible),
            changed,
            matching_filters,
            shown,
            now: now_ms(),
        }
    }

    fn prepare(&self, state: &mut State) -> ListState {
        let gallery = &mut state.gallery;
        if let Some(s) = &mut gallery.selection {
            if s.pending.is_some() && s.pending != state.action_in_flight.as_ref().map(|p| p.token)
            {
                s.pending = None;
            }
            if s.pending.is_none() {
                let visible: HashSet<_> = self
                    .order
                    .iter()
                    .map(|&i| state.items[i].id.as_str())
                    .collect();
                s.ids.retain(|id| visible.contains(id.as_str()));
                if s.anchor.as_deref().is_some_and(|id| !visible.contains(id)) {
                    s.anchor = None;
                }
                if s.ids.is_empty() {
                    s.confirm = false;
                }
            }
        }

        let list = gallery
            .list
            .get_or_insert_with(|| ListState::new(0, ListAlignment::Top, px(100.)));
        let anchors = self.rows.iter().map(|row| match row {
            Row::Cards(range) => Some(state.items[self.order[range.start]].id.as_str()),
            Row::Deleted(index) => Some(state.deleted[*index].id.as_str()),
            _ => None,
        });
        if gallery.columns != self.layout.columns
            || !anchors
                .clone()
                .eq(gallery.anchors.iter().map(Option::as_deref))
        {
            let mut top = list.logical_scroll_top();
            if let Some(Some(id)) = gallery.anchors.get(top.item_ix)
                && let Some(index) = self.rows.iter().position(|row| match row {
                    Row::Cards(range) => self.order[range.clone()]
                        .iter()
                        .any(|&i| state.items[i].id == *id),
                    Row::Deleted(i) => state.deleted[*i].id == *id,
                    _ => false,
                })
            {
                top.item_ix = index;
            }
            list.reset_with_uniform_height(self.rows.len(), self.layout.row_height());
            top.item_ix = top.item_ix.min(self.rows.len().saturating_sub(1));
            list.scroll_to(top);
            gallery.columns = self.layout.columns;
            gallery.anchors = anchors.map(|id| id.map(str::to_owned)).collect();
        }
        list.clone()
    }
}

fn append_cards(rows: &mut Vec<Row>, visible: &mut Vec<usize>, items: Vec<usize>, columns: usize) {
    let start = visible.len();
    visible.extend(items);
    rows.extend(
        (start..visible.len())
            .step_by(columns)
            .map(|i| Row::Cards(i..(i + columns).min(visible.len()))),
    );
}

impl Workbench {
    pub(crate) fn reset_live_gallery_filters(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_artifacts;
        state.kind_filter = None;
        state.project_filter = None;
        state.trash_open = false;
        state.gallery.selection = None;
        state.gallery.no_project = false;
        state.gallery.agent = None;
        state.gallery.only_changed = false;
        state.gallery.menu = None;
        state.gallery.folded.clear();
        state.gallery.show_header();
        if let Some(input) = &state.search_input {
            input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
        }
        cx.notify();
    }

    pub(super) fn render_live_gallery(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let query = self
            .live_artifacts
            .search_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let gallery = Gallery::build(
            &self.live_artifacts,
            Layout::new(width, t.ui_scale()),
            query,
            t,
        );
        let list = gallery.prepare(&mut self.live_artifacts);
        let row_height = gallery.layout.row_height();
        let old_width = list.viewport_bounds().size.width;
        let extent = list.clone();
        let menu = self.render_gallery_menu(&gallery, height, cx);
        let motion = Grid::new(window, cx, t);
        let order = gallery.order.clone();
        let rows = gpui::list(
            list.clone(),
            cx.processor(move |this, ix: usize, _, cx| this.gallery_row(&gallery, ix, &motion, cx)),
        )
        .size_full();
        div()
            .id("live-arts-main-scroll")
            .relative()
            .w(px(width.max(0.)))
            .h(px(height.max(0.)))
            .bg(t.c("bg-app"))
            .overflow_hidden()
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.key == "a"
                        && stroke.modifiers.control
                        && !stroke.modifiers.alt
                        && !stroke.modifiers.shift
                        && this.live_artifacts.gallery.selection.is_some()
                        && this.artifact_library_search().is_some_and(|input| {
                            let field = input.read(cx);
                            !field.is_composing()
                                && !gpui::Focusable::focus_handle(field, cx).is_focused(window)
                        })
                    {
                        cx.stop_propagation();
                        this.select_gallery_items(&order, false, cx);
                    }
                }),
            )
            .child(
                div()
                    .size_full()
                    .on_children_prepainted(move |_, _, _| {
                        // GPUI clears the off-screen height hints on first layout
                        // and resize. Restore them before the scrollbar reads the list.
                        if extent.viewport_bounds().size.width != old_width {
                            extent.clone().with_uniform_item_height(row_height);
                        }
                    })
                    .child(rows),
            )
            .child(scrollbar("live-arts-scrollbar", &list, t))
            .children(menu)
            .into_any_element()
    }

    fn gallery_row(
        &self,
        gallery: &Gallery,
        index: usize,
        motion: &Grid,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let state = &self.live_artifacts;
        let content = match &gallery.rows[index] {
            Row::Header => self.gallery_header(gallery, cx),
            Row::Cards(range) => {
                let mut cards = row().items_stretch().gap(px(GAP)).pb(px(20.));
                for card in range.clone() {
                    let item = &state.items[gallery.order[card]];
                    let tile = self.gallery_card(gallery, card, motion, cx);
                    cards = cards.child(motion.tile(tile, item.id.clone()));
                }
                cards
            }
            Row::Group { key, label, count } => {
                let open = !state.gallery.folded.contains(key);
                let key = key.clone();
                let glyph = if matches!(key, Group::Project(_)) {
                    "Folder01Icon"
                } else {
                    "BubbleChatIcon"
                };
                row().pb(px(10.)).child(
                    row()
                        .id(("live-arts-group", index))
                        .role(gpui::Role::Button)
                        .aria_label(label.clone())
                        .aria_expanded(open)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("bg-selected")))
                        .max_w_full()
                        .min_w_0()
                        .px(px(6.))
                        .h(px(28.))
                        .gap(px(7.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let folded = &mut this.live_artifacts.gallery.folded;
                            if !folded.remove(&key) {
                                folded.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .child(crate::ui::chevron(
                            ("live-arts-group-chevron", index),
                            open,
                            13.,
                            t.c("text-tertiary"),
                            t,
                        ))
                        .child(icon(glyph, 15., t.c("text-secondary")))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .font_weight(text_medium(label))
                                .text_color(t.c("shell-strong"))
                                .child(label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-tertiary"))
                                .child(count.to_string()),
                        ),
                )
            }
            Row::Trash => self.gallery_trash(cx),
            Row::Deleted(i) => self.gallery_deleted(*i, gallery.now, cx),
        };
        div()
            .w_full()
            .pr(px(SCROLLBAR_WIDTH))
            .when(index + 1 == gallery.rows.len(), |d| d.pb(px(40.)))
            .child(div().w(px(gallery.layout.width)).mx_auto().child(content))
            .into_any_element()
    }

    fn gallery_header(&self, gallery: &Gallery, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_artifacts;
        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let header = row()
            .w_full().min_w_0().flex_wrap().gap(px(8.))
            .text_size(px(14. * gallery.layout.scale))
            .line_height(px(20. * gallery.layout.scale))
            .text_color(t.c("shell-text"))
            .child(div().min_w_0().whitespace_normal().child(t.tr(
                "Documents, slide decks, sheets, diagrams, pages and canvases the agents made, in every project.",
                "智能体在各个项目里做的文档、幻灯片、表格、图、网页和画布。",
            )))
            .when(state.is_list_loading(), |el| el.child(pill_badge(
                t.tr("Loading…", "载入中…"), t.c("bg-subtle"), t.c("text-tertiary")
            )))
            .when(state.hidden_count > 0, |el| {
                let count = state.hidden_count;
                let hidden = if t.zh { format!("{count} 个其他账号产物已隐藏") } else { format!("{count} from another account hidden") };
                el.child(pill_badge(hidden, t.c("bg-subtle"), t.c("text-tertiary")))
            });

        let mut page_col = col()
            .w_full()
            .min_w_0()
            .pt(px(30.))
            .pb(px(18.))
            .gap(px(14.))
            .child(header);

        if let Some(consent_banner) = self.render_live_consent_banner(cx) {
            page_col = page_col.child(consent_banner);
        }
        if let Some(office_panel) = self.render_live_open_office_panel(cx) {
            page_col = page_col.child(office_panel);
        }
        if let Some(consents_panel) = self.render_live_consents_panel(cx) {
            page_col = page_col.child(consents_panel);
        }

        if let Some(reason) = host_error {
            page_col = page_col.child(notice_banner(
                "Alert02Icon",
                t.tr("Local services unavailable", "本机服务不可用"),
                host_live::label(reason, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-arts-reconnect",
                        Some("RefreshIcon"),
                        t.tr("Reconnect", "重新连接"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.retry_live(this.active, window, cx);
                    }))
                    .into_any_element(),
                ),
            ));
        } else if let Some(code) = self.live_artifacts.list_error.as_deref() {
            page_col = page_col.child(notice_banner(
                "Alert02Icon",
                t.tr("Artifacts could not be loaded", "无法加载产物"),
                artifact_error_label(code, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-arts-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_artifacts_list(cx);
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(code) = self.live_artifacts.action_error.as_deref() {
            page_col = page_col.child(notice_banner(
                "Alert02Icon",
                t.tr("Action failed", "操作失败"),
                artifact_error_label(code, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-arts-dismiss-act-err",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.action_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(bar) = self.render_live_mutation_banners(now_ms(), cx) {
            page_col = page_col.child(bar);
        }

        if !state.loaded {
            if host_error.is_none() && state.list_error.is_none() {
                page_col = page_col.child(loading_skeleton(
                    gallery.layout.columns,
                    gallery.layout.card,
                    GAP,
                    t,
                ));
            }
            return page_col;
        }

        if self.live_artifacts.items_truncated || self.live_artifacts.deleted_truncated {
            page_col = page_col.child(notice_banner(
                "InformationCircleIcon",
                t.tr("List truncated", "列表已截断"),
                t.tr(
                    "Showing the first 1,000 artifacts from the host to keep the desktop responsive.",
                    "为保证桌面端流畅，仅展示本机返回的前 1,000 个产物。",
                ),
                false,
                t,
                None,
            ));
        }

        page_col = page_col
            .child(self.gallery_make(gallery.layout, cx))
            .child(self.gallery_toolbar(gallery, cx));

        if state.items.is_empty() && state.deleted.is_empty() {
            return page_col.child(empty_card(
                "StackStarIcon",
                t.tr("No artifacts yet", "还没有产物"),
                t.tr(
                    "Pick a kind to start a session with a draft, or import a file or folder.",
                    "选一种，开一个带着它的会话，或导入已有的文件或文件夹。",
                ),
                t,
            ));
        }

        if gallery.shown == 0 && !state.items.is_empty() {
            page_col = page_col.child(
                col()
                    .gap(px(10.))
                    .items_center()
                    .child(empty_card(
                        "Search01Icon",
                        t.tr("No matching artifacts", "没有匹配的产物"),
                        t.tr(
                            "Try clearing the search query or filters.",
                            "可尝试清除搜索词或筛选条件。",
                        ),
                        t,
                    ))
                    .child(
                        action_btn(
                            "live-arts-clear-filters",
                            Some("Cancel01Icon"),
                            t.tr("Clear filters", "清除筛选"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset_live_gallery_filters(window, cx)
                        })),
                    ),
            );
        }
        page_col
    }

    fn gallery_make(&self, layout: Layout, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let scale = layout.scale;
        let mut area = col().w_full().mt(px(8.)).gap(px(10.)).child(
            div()
                .text_size(px(12.5 * scale))
                .line_height(px(16. * scale))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Ask an agent to make one", "让智能体做一份")),
        );
        for chunk in LiveKind::ALL.chunks(layout.tiles) {
            let mut tiles = row().gap(px(10.));
            for &kind in chunk {
                let (fg, _) = kind.colors(t);
                let name = kind.ask_label(t);
                let line = kind.ask_hint(t);
                let tile = test_target(row(), &format!("live-arts-make-{}", kind.idx()))
                    .id(("live-arts-make", kind.idx()))
                    .role(gpui::Role::Button)
                    .aria_label(name)
                    .aria_description(line)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(t.c("focus")))
                    .flex_1()
                    .min_w_0()
                    .h(px(20. + 36. * scale))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(13.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.c("border-default")).shadow(card_shadow(t)))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_for_live_artifact(kind, window, cx)
                    }))
                    .child(
                        row()
                            .flex_none()
                            .justify_center()
                            .size(px(32.))
                            .rounded(px(8.))
                            .bg(mix(t.c("bg-surface"), fg, 0.11))
                            .child(icon(kind.icon_name(), 16., fg)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(ui_medium(t))
                                    .text_size(px(14. * scale))
                                    .line_height(px(19. * scale))
                                    .text_color(t.c("shell-strong"))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5 * scale))
                                    .line_height(px(17. * scale))
                                    .text_color(t.c("shell-muted"))
                                    .child(line),
                            ),
                    );
                tiles = tiles.child(tile);
            }
            area = area.child(tiles);
        }
        area
    }

    fn gallery_toolbar(&self, gallery: &Gallery, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let scale = gallery.layout.scale;
        let state = &self.live_artifacts;
        let filters = &state.gallery;
        let changed = gallery.changed;
        let filtered = filters.agent.is_some()
            || filters.no_project
            || state.project_filter.is_some()
            || filters.only_changed;
        let mut tabs = row().min_w_0().flex_wrap().gap(px(2.));
        for kind in std::iter::once(None).chain(LiveKind::ALL.map(Some)) {
            let chosen = state.kind_filter == kind;
            let label = kind.map_or_else(|| t.tr("All", "全部"), |k| k.tab_label(t));
            let id = kind.map_or_else(
                || "live-arts-tab-all".to_owned(),
                |k| format!("live-arts-tab-{}", k.idx()),
            );
            tabs = tabs.child(
                test_target(row(), &id)
                    .id(SharedString::from(id))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_toggled(chosen.into())
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("bg-hover")).text_color(t.c("control-on")))
                    .flex_none()
                    .h(px(30. * scale))
                    .px(px(10.))
                    .rounded(px(6.))
                    .text_size(px(14. * scale))
                    .line_height(px(20. * scale))
                    .text_color(t.c("shell-text"))
                    .when(chosen, |el| {
                        el.bg(t.c("bg-selected")).font_weight(ui_medium(t))
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_artifacts.kind_filter = kind;
                        this.live_artifacts.gallery.show_header();
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let filter = tool_button(
            "live-arts-filter",
            "FilterIcon",
            t.tr("Filter", "筛选"),
            filtered,
            t,
        )
        .child(icon("ArrowDown01Icon", 11., t.c("shell-muted")))
        .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
            this.toggle_gallery_menu(Menu::Filter, event.position(), cx)
        }));
        let sort = tool_button(
            "live-arts-arrange",
            "SlidersHorizontalIcon",
            state.arrange.label(t),
            state.arrange != LiveArrange::Recent,
            t,
        )
        .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
            this.toggle_gallery_menu(Menu::Arrange, event.position(), cx)
        }));
        let mut controls = row()
            .min_w_0()
            .flex_wrap()
            .gap(px(5.))
            .child(filter)
            .child(sort);
        if let Some(input) = &state.search_input {
            controls = controls.child(
                test_target(row(), "live-arts-search")
                    .w(px(188_f32.min(gallery.layout.width)))
                    .min_w_0()
                    .h(px(31. * scale))
                    .px(px(9.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .shadow(card_shadow(t))
                    .child(icon("Search01Icon", 15., t.c("text-tertiary")))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .text_size(px(13. * scale))
                                .text_color(t.c("text-primary"))
                                .px_0()
                                .py_0(),
                        ),
                    )
                    .when(!gallery.query.is_empty(), |r| {
                        r.child(
                            row()
                                .id("live-arts-search-clear")
                                .role(gpui::Role::Button)
                                .aria_label(t.tr("Clear search", "清除搜索"))
                                .focusable()
                                .tab_stop(true)
                                .size(px(17.))
                                .rounded(px(4.))
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(input) = &this.live_artifacts.search_input {
                                        input.update(cx, |st, cx| {
                                            st.set_value(String::new(), window, cx)
                                        });
                                    }
                                }))
                                .child(icon("Cancel01Icon", 12., t.c("text-tertiary"))),
                        )
                    }),
            );
        }

        let selecting = filters.selection.is_some();
        let disabled = filters.moving() || (!selecting && gallery.order.is_empty());
        controls = controls.child(
            tool_button(
                "live-arts-select",
                "CheckmarkSquare02Icon",
                t.tr("Select", "多选"),
                selecting,
                t,
            )
            .when(disabled, |b| {
                b.opacity(0.45).cursor_default().tab_stop(false)
            })
            .when(!disabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    let gallery = &mut this.live_artifacts.gallery;
                    if gallery.moving() {
                        return;
                    }
                    if gallery.selection.take().is_none() {
                        gallery.selection = Some(Selection::default());
                    }
                    cx.notify();
                }))
            }),
        );
        let importing = state.import_in_flight.is_some();
        if self.services_ready()
            && (!self.is_remote_workspace()
                || state
                    .items
                    .iter()
                    .any(|item| item.project.is_some() && item.project_name.is_some())
                || self
                    .sessions
                    .iter()
                    .any(|s| !s.archived && s.workspace_folder().is_some()))
        {
            controls = controls.child(
                tool_button(
                    "live-arts-import",
                    "Upload04Icon",
                    if importing {
                        t.tr("Importing…", "导入中…")
                    } else {
                        t.tr("Import", "导入")
                    },
                    false,
                    t,
                )
                .when(importing, |b| {
                    b.opacity(0.45).cursor_default().tab_stop(false)
                })
                .when(!importing, |b| {
                    b.on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        this.toggle_gallery_menu(Menu::Import, event.position(), cx);
                    }))
                }),
            );
        }
        let count = if state.kind_filter.is_some() || filtered || !gallery.query.is_empty() {
            format!("{} / {}", gallery.shown, state.items.len())
        } else {
            state.items.len().to_string()
        };
        let mut toolbar = col()
            .mt(px(14.))
            .w_full()
            .min_w_0()
            .gap(px(12.))
            .child(
                row()
                    .gap(px(7.))
                    .text_size(px(12. * scale))
                    .line_height(px(16. * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Artifacts", "产物"))
                    .child(count),
            )
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.))
                    .child(tabs)
                    .child(controls),
            );
        if state.project_filter.is_some() || filters.no_project || filters.agent.is_some() {
            let mut chips = row().min_w_0().flex_wrap().gap(px(6.));
            if state.project_filter.is_some() || filters.no_project {
                let project = state
                    .project_filter
                    .as_deref()
                    .map(|path| {
                        state
                            .items
                            .iter()
                            .find(|item| item.project.as_deref() == Some(path))
                            .and_then(|item| item.project_name.as_deref())
                            .unwrap_or(path)
                    })
                    .unwrap_or_else(|| t.tr("No project", "无项目"));
                chips = chips.child(filter_chip("live-arts-clear-project", project, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.live_artifacts.project_filter = None;
                        this.live_artifacts.gallery.no_project = false;
                        cx.notify();
                    }),
                ));
            }
            if let Some(agent) = &filters.agent {
                chips = chips.child(
                    filter_chip("live-arts-clear-agent", self.gallery_agent_label(agent), t)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.gallery.agent = None;
                            cx.notify();
                        })),
                );
            }
            toolbar = toolbar.child(chips);
        }
        if !gallery.query.is_empty() {
            let n = gallery.matching_filters;
            let shown = gallery.shown;
            let query = &gallery.query;
            let message = if t.zh {
                format!("{n} 个产物里有 {shown} 个匹配“{query}”")
            } else {
                format!("{shown} of {n} artifacts match “{query}”")
            };
            toolbar = toolbar.child(
                div()
                    .truncate()
                    .text_size(px(13. * scale))
                    .text_color(t.c("shell-text"))
                    .child(message),
            );
        } else if changed > 0 || filters.only_changed {
            let line = match (filters.only_changed, t.zh) {
                (true, true) => format!("正在只看 {changed} 个有改动的"),
                (true, false) => format!("Showing {changed} updated"),
                (false, true) => format!("上次打开后有 {changed} 个产物改过"),
                (false, false) if changed == 1 => {
                    "1 artifact changed since you last opened it".to_owned()
                }
                (false, false) => format!("{changed} artifacts changed since you last opened them"),
            };
            let label = if filters.only_changed {
                t.tr("Show all", "看全部")
            } else {
                t.tr("Show", "只看这些")
            };
            toolbar = toolbar.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(2.))
                    .min_h(px(22.))
                    .text_size(px(13.5 * scale))
                    .text_color(t.c("shell-text"))
                    .child(status_dot(t.c("shell-accent"), 7.).ml(px(2.)))
                    .child(line)
                    .child(
                        test_target(row(), "live-arts-only-changed")
                            .id("live-arts-only-changed")
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("bg-selected")))
                            .rounded(px(5.))
                            .h(px(22.))
                            .px(px(4.))
                            .cursor_pointer()
                            .text_color(t.c("control-on"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let gallery = &mut this.live_artifacts.gallery;
                                gallery.only_changed = !gallery.only_changed;
                                gallery.show_header();
                                cx.notify();
                            }))
                            .child(label),
                    ),
            );
        }
        if let Some(selection) = &filters.selection {
            toolbar =
                toolbar.child(self.gallery_selection_bar(selection, gallery.order.clone(), cx));
        }
        toolbar
    }

    fn gallery_card(
        &self,
        gallery: &Gallery,
        index: usize,
        motion: &Grid,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = &self.live_artifacts;
        let item = &state.items[gallery.order[index]];
        let open_id = item.id.clone();
        let menu_id = item.id.clone();
        let order = gallery.order.clone();
        let agent = item.agent_id.as_deref().filter(|id| !id.is_empty());
        let selected = state
            .gallery
            .selection
            .as_ref()
            .is_some_and(|s| s.ids.contains(&item.id));
        let selecting = state.gallery.selection.is_some();
        let menu_open = matches!(&state.gallery.menu, Some((Menu::Card(id), _)) if id == &item.id);
        let Layout { card, scale, .. } = gallery.layout;
        let panel = motion.sketch_with_thumbnail(
            &item.id,
            item.kind,
            item.title.clone(),
            (card - 14.).max(0.),
            Some(self.live_artifact_thumbnail(item, cx)),
        );
        let time = if item.editing {
            t.tr("Writing", "正在写入").to_string()
        } else {
            crate::thread::format_came_at(item.updated_at, gallery.now, t.zh)
        };
        let meta = format!("{} · v{} · {time}", item.kind.label(t), item.version);
        let project = item
            .project_name
            .as_deref()
            .unwrap_or_else(|| t.tr("No project", "无项目"));
        let description = format!("{meta} · {project} · {}", format_bytes_short(item.size));
        test_target(col(), &format!("live-art-card-{index}"))
            .id((ElementId::from("live-art-card"), item.id.clone()))
            .group("artifact-tile")
            .role(if selecting {
                gpui::Role::CheckBox
            } else {
                gpui::Role::Button
            })
            .aria_label(item.title.clone())
            .aria_description(description)
            .when(selecting, |el| el.aria_toggled(selected.into()))
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_color(t.c("focus")))
            .flex_none()
            .w(px(card))
            .p(px(6.))
            .min_w_0()
            .rounded(px(20.))
            .border_1()
            .border_color(if selected {
                t.c("control-on")
            } else {
                t.c("border-subtle")
            })
            .bg(if selected {
                mix(t.c("bg-surface"), t.c("control-on"), 0.06)
            } else {
                t.c("bg-surface")
            })
            .shadow(artifact_card_shadow(t, false))
            .cursor_pointer()
            .hover(|s| {
                s.border_color(if selected {
                    t.c("control-on")
                } else {
                    t.c("shell-line-strong")
                })
                .shadow(artifact_card_shadow(t, true))
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                let state = &mut this.live_artifacts;
                if state.gallery.moving() {
                    return;
                }
                let modifiers = event.modifiers();
                if state.gallery.selection.is_some() || modifiers.shift || modifiers.control {
                    if order
                        .get(index)
                        .and_then(|&i| state.items.get(i))
                        .is_some_and(|item| item.id == open_id)
                    {
                        state
                            .gallery
                            .selection
                            .get_or_insert_with(Selection::default)
                            .toggle(&state.items, &order, index, modifiers.shift);
                    }
                    cx.notify();
                } else {
                    this.open_live_artifact(open_id.clone(), cx);
                }
            }))
            .child(
                row()
                    .min_w_0()
                    .mx(px(9.))
                    .pt(px(8.))
                    .pb(px(10.))
                    .gap(px(7.))
                    .when(selecting, |el| {
                        el.child(test_target(
                            kettu_checkbox(selected, t),
                            &format!("live-art-checked-{index}"),
                        ))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                row()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .when(updated(item), |el| {
                                        el.child(status_dot(t.c("shell-accent"), 7.))
                                    })
                                    .child(
                                        test_target(div(), &format!("live-art-title-{}", item.id))
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(14. * scale))
                                            .line_height(px(20. * scale))
                                            .font_weight(text_medium(&item.title))
                                            .text_color(t.c("shell-strong"))
                                            .child(item.title.clone()),
                                    ),
                            )
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .when_some(agent, |el, id| el.child(agent_mark(id, 13., t)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5 * scale))
                                            .line_height(px(17. * scale))
                                            .text_color(if item.editing {
                                                t.c("success")
                                            } else {
                                                t.c("shell-muted")
                                            })
                                            .child(meta),
                                    ),
                            ),
                    )
                    .when(!selecting, |el| {
                        el.child(
                            test_target(row(), &format!("live-art-more-{index}"))
                                .id((ElementId::from("live-art-more"), item.id.clone()))
                                .role(gpui::Role::Button)
                                .aria_label(t.tr("More actions", "更多操作"))
                                .aria_expanded(menu_open)
                                .focusable()
                                .tab_stop(true)
                                .flex_none()
                                .size(px(27.))
                                .self_start()
                                .justify_center()
                                .rounded_full()
                                .bg(t.c("bg-subtle"))
                                .when(!menu_open, |b| {
                                    b.opacity(0.)
                                        .group_hover("artifact-tile", |s| s.opacity(1.))
                                })
                                .focus_visible(|s| s.opacity(1.).bg(t.c("bg-selected")))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(
                                    move |this, event: &gpui::ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_gallery_menu(
                                            Menu::Card(menu_id.clone()),
                                            event.position(),
                                            cx,
                                        );
                                    },
                                ))
                                .child(icon("MoreHorizontalIcon", 14., t.c("shell-muted"))),
                        )
                    }),
            )
            .child(panel)
    }

    fn gallery_trash(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let count = self.live_artifacts.deleted.len();
        let open = self.live_artifacts.trash_open;
        row().mt(px(8.)).pb(px(8.)).child(
            row()
                .id("live-arts-trash-toggle")
                .role(gpui::Role::Button)
                .aria_expanded(open)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("bg-selected")))
                .gap(px(6.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_artifacts.trash_open = !this.live_artifacts.trash_open;
                    cx.notify();
                }))
                .child(crate::ui::chevron(
                    "live-arts-trash-chev",
                    open,
                    14.,
                    t.c("text-tertiary"),
                    t,
                ))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Recently deleted", "最近删除")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("{count} 项 · 保留 30 天")
                        } else {
                            format!("{count} · kept 30 days")
                        }),
                ),
        )
    }

    fn gallery_deleted(&self, i: usize, now: i64, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let item = &self.live_artifacts.deleted[i];
        let id = item.id.clone();
        let open_id = item.id.clone();
        let (fg, tint) = item.kind.colors(t);
        let days = item
            .deleted_at
            .map(|at| days_left_in_trash(at, now))
            .unwrap_or(30);
        let project = item
            .project_name
            .as_deref()
            .unwrap_or_else(|| t.tr("No project", "无项目"));
        let meta = if t.zh {
            format!("{project} · 剩 {days} 天")
        } else {
            format!("{project} · {days}d left")
        };
        row()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .px(px(8.))
            .py(px(9.))
            .when(i > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                row()
                    .id(("live-art-trash-open", i))
                    .role(gpui::Role::Button)
                    .aria_label(item.title.clone())
                    .focusable()
                    .tab_stop(true)
                    .flex_1()
                    .min_w(px(125.))
                    .gap(px(10.))
                    .cursor_pointer()
                    .focus_visible(|s| s.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_live_artifact(open_id.clone(), cx)
                    }))
                    .child(
                        row()
                            .flex_none()
                            .justify_center()
                            .size(px(24.))
                            .rounded(px(6.))
                            .bg(tint)
                            .child(icon(item.kind.icon_name(), 13., fg)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(meta),
                            ),
                    ),
            )
            .child({
                let erase_id = item.id.clone();
                let title = item.title.clone();
                let version = item.version;
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        action_btn(
                            ("live-art-restore", i),
                            Some("DeletePutBackIcon"),
                            t.tr("Restore", "恢复"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.gallery.show_header();
                            this.restore_live_artifact(id.clone(), cx);
                        })),
                    )
                    .child(
                        action_btn(
                            ("live-art-erase", i),
                            Some("Delete02Icon"),
                            t.tr("Delete permanently…", "永久删除…"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.trashed_notice = None;
                            this.live_artifacts.gallery.show_header();
                            this.ask_live_artifact_erase(
                                erase_id.clone(),
                                title.clone(),
                                version,
                                cx,
                            );
                        })),
                    )
            })
    }

    fn select_gallery_items(&mut self, order: &[usize], invert: bool, cx: &mut Context<Self>) {
        let state = &mut self.live_artifacts;
        let Some(selection) = state.gallery.selection.as_mut() else {
            return;
        };
        if selection.pending.is_some() {
            return;
        }
        let ids = order
            .iter()
            .filter_map(|&index| state.items.get(index))
            .filter(|item| !invert || !selection.ids.contains(&item.id))
            .map(|item| item.id.clone())
            .collect();
        *selection = Selection {
            ids,
            ..Default::default()
        };
        cx.notify();
    }

    // The service returns a new list per mutation. Await its exact token before
    // moving another item so a stale response cannot overwrite a newer list.
    pub(crate) fn advance_gallery_batch(&mut self, token: u32, cx: &mut Context<Self>) {
        let state = &mut self.live_artifacts;
        let Some(selection) = state.gallery.selection.as_mut() else {
            return;
        };
        if selection.pending != Some(token) {
            return;
        }
        selection.pending = None;
        if state.action_error.is_some() {
            return;
        }
        if let Some(notice) = &state.trashed_notice {
            selection.ids.remove(&notice.id);
        }
        if self.page == crate::Page::Artifacts && self.live_artifacts.selected_id.is_none() {
            self.move_next_gallery_item(cx);
        }
    }

    fn move_next_gallery_item(&mut self, cx: &mut Context<Self>) {
        if self.artifact_navigation_blocked(cx) {
            self.live_artifacts.gallery.show_header();
            return;
        }
        let state = &mut self.live_artifacts;
        let Some(selection) = &mut state.gallery.selection else {
            return;
        };
        if selection.pending.is_some() {
            return;
        }
        selection.confirm = false;
        let Some(next) = state
            .items
            .iter()
            .find(|item| selection.ids.contains(&item.id))
        else {
            state.gallery.selection = None;
            cx.notify();
            return;
        };
        let (id, title) = (next.id.clone(), next.title.clone());
        if !self.services_ready() || self.live_artifacts.is_action_busy() {
            return;
        }
        self.trash_live_artifact(id, title, cx);
        let state = &mut self.live_artifacts;
        if let Some(selection) = &mut state.gallery.selection {
            selection.pending = state.action_in_flight.as_ref().map(|action| action.token);
            if selection.pending.is_none() {
                state.action_error = Some("unavailable".to_owned());
            }
        }
        cx.notify();
    }

    fn gallery_selection_bar(
        &self,
        selection: &Selection,
        order: Rc<Vec<usize>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let count = selection.ids.len();
        let moving = selection.pending.is_some();
        let can_move =
            count > 0 && !moving && self.services_ready() && !self.live_artifacts.is_action_busy();
        let mut bar = row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .text_size(px(13.))
            .text_color(t.c("shell-text"));
        let title = if moving {
            if t.zh {
                format!("正在移至最近删除，剩余 {count} 项")
            } else {
                format!("Moving to Recently deleted, {count} left")
            }
        } else if selection.confirm {
            if t.zh {
                format!("将 {count} 个产物移至最近删除？")
            } else {
                format!("Move {count} artifacts to Recently deleted?")
            }
        } else if t.zh {
            format!("已选 {count} / {}", order.len())
        } else {
            format!("{count} of {} selected", order.len())
        };
        bar = bar.child(title);
        if !selection.confirm && !moving {
            for (index, label) in [t.tr("Select all", "全选"), t.tr("Invert", "反选")]
                .into_iter()
                .enumerate()
            {
                let ids = order.clone();
                bar = bar.child(
                    action_btn(("live-arts-select-view", index), None, label, false, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.select_gallery_items(&ids, index == 1, cx)
                        }),
                    ),
                );
            }
        }
        if !moving {
            bar = bar.child(
                test_target(row(), "live-arts-bulk-trash").child(
                    action_btn(
                        "live-arts-bulk-trash",
                        Some("Delete02Icon"),
                        if selection.confirm {
                            t.tr("Move", "确认移入")
                        } else {
                            t.tr("Move to trash", "移至最近删除")
                        },
                        false,
                        t,
                    )
                    .when(!can_move, |b| b.opacity(0.45).cursor_default())
                    .when(can_move, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            if let Some(selection) = &mut this.live_artifacts.gallery.selection {
                                if selection.confirm {
                                    this.move_next_gallery_item(cx);
                                } else {
                                    selection.confirm = true;
                                    cx.notify();
                                }
                            }
                        }))
                    }),
                ),
            );
        }
        bar.child(
            action_btn(
                "live-arts-end-selection",
                None,
                if moving {
                    t.tr("Stop", "停止")
                } else {
                    t.tr("Cancel", "取消")
                },
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_artifacts.gallery.exit_selection();
                cx.notify();
            })),
        )
    }
}

fn tool_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    selected: bool,
    t: Theme,
) -> Stateful<Div> {
    test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(t.c("focus")))
        .flex_none()
        .h(px(31. * t.ui_scale()))
        .px(px(10.))
        .gap(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .shadow(card_shadow(t))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .active(|s| s.bg(t.c("bg-selected")))
        .text_size(px(13.5 * t.ui_scale()))
        .line_height(px(18. * t.ui_scale()))
        .text_color(t.c("shell-text"))
        .child(icon(glyph, 15., t.c("shell-muted")))
        .child(label)
}

fn filter_chip(id: &'static str, label: &str, t: Theme) -> Stateful<Div> {
    chip_btn(id, label.to_owned(), true, t)
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(t.c("focus")))
        .child(icon("Cancel01Icon", 12., t.c("shell-muted")))
}
