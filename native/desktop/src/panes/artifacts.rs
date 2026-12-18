//! Compact, read-only artifact browser in the side panel.
use gpui::{
    AnyElement, BoxShadow, Context, Div, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    Stateful, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Page, Pane, Workbench,
    artifacts_live::{ArtifactSummary, artifact_error_label},
    host::live as host_live,
    pages::kit::{action_btn, status_dot},
    session::ExampleArtifact,
    settings::host_os_mark,
    ui::{Theme, col, icon, row, scrollbar, test_target},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scope {
    Session,
    Project,
    #[default]
    Computer,
    All,
}

impl Scope {
    const OPTIONS: [Self; 4] = [Self::Session, Self::Project, Self::Computer, Self::All];

    fn initial(started: bool, project: &str) -> Self {
        if started {
            Self::Session
        } else if !project.trim().is_empty() {
            Self::Project
        } else {
            Self::Computer
        }
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Session => t.tr("This session", "本会话"),
            Self::Project => t.tr("This project", "本项目"),
            Self::Computer => t.tr("This computer", "这台电脑"),
            Self::All => t.tr("All computers", "全部电脑"),
        }
    }

    fn target(self) -> &'static str {
        match self {
            Self::Session => "panel-artifacts-session",
            Self::Project => "panel-artifacts-project",
            Self::Computer => "panel-artifacts-host",
            Self::All => "panel-artifacts-all",
        }
    }

    fn navigated(self, key: &str) -> Option<Self> {
        let options = Self::OPTIONS;
        let i = self as usize;
        Some(match key {
            "left" | "up" => options[(i + options.len() - 1) % options.len()],
            "right" | "down" => options[(i + 1) % options.len()],
            "home" => Self::Session,
            "end" => Self::All,
            _ => return None,
        })
    }

    fn empty(self, started: bool, project: &str, t: Theme) -> (&'static str, &'static str) {
        match self {
            Self::Session if !started => (
                t.tr("Session hasn’t started yet", "会话尚未开始"),
                t.tr("Send a message to create artifacts in this session, or switch to another scope.", "发出第一条消息后，本会话生成的产物会列在这里；现在也可以切换查看其他范围。"),
            ),
            Self::Project if project.trim().is_empty() => (
                t.tr("No project selected", "尚未选择项目"),
                t.tr("Choose a project on the New session screen to browse its artifacts.", "在新建会话页选择一个项目后，可浏览该项目的产物。"),
            ),
            Self::Session => (
                t.tr("No artifacts in this session yet", "这个会话还没有产物"),
                t.tr("What an agent makes here shows up in this list.", "智能体在这里做的东西会列在这里。"),
            ),
            Self::Project => (
                t.tr("No artifacts in this project yet", "这个项目还没有产物"),
                t.tr("What agents make in this project shows up in this list.", "智能体在这个项目里做的东西会列在这里。"),
            ),
            Self::Computer => (
                t.tr("No artifacts on this computer yet", "这台电脑上还没有产物"),
                t.tr("What agents make on this computer shows up in this list.", "智能体在这台电脑上做的东西会列在这里。"),
            ),
            Self::All => (
                t.tr("No artifacts yet", "还没有产物"),
                t.tr("What agents make on your computers shows up in this list.", "智能体在你的电脑上做的东西会列在这里。"),
            ),
        }
    }
}

#[derive(Default)]
pub(crate) struct ArtifactPanel {
    owner: Option<(usize, Scope)>,
    scope: Scope,
    focus: Option<FocusHandle>,
    scroll: ScrollHandle,
}

impl ArtifactPanel {
    fn sync(&mut self, active: usize, initial: Scope) {
        if self.owner != Some((active, initial)) {
            self.owner = Some((active, initial));
            self.scope = initial;
            self.scroll.set_offset(Default::default());
        }
    }

    fn select(&mut self, scope: Scope) {
        if self.scope != scope {
            self.scope = scope;
            self.scroll.set_offset(Default::default());
        }
    }

    fn handle_key(&mut self, key: &str, on_scope: bool) -> bool {
        if on_scope && let Some(scope) = self.scope.navigated(key) {
            self.select(scope);
            return true;
        }
        let mut position = self.scroll.offset();
        let bottom = -self.scroll.max_offset().y.max(px(0.));
        let page = self.scroll.bounds().size.height;
        position.y = match key {
            "home" => px(0.),
            "end" => bottom,
            "up" => position.y + px(36.),
            "down" => position.y - px(36.),
            "pageup" => position.y + page,
            "pagedown" => position.y - page,
            _ => return false,
        }
        .clamp(bottom, px(0.));
        self.scroll.set_offset(position);
        true
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn scope_name(&self) -> &'static str {
        match self.scope {
            Scope::Session => "session",
            Scope::Project => "project",
            Scope::Computer => "computer",
            Scope::All => "all",
        }
    }
}

fn thumb_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = BoxShadow::new(px(0.), px(0.), t.c("segment-thumb-border"));
    let ink = t.c("canvas-ink");
    if t.dark {
        vec![
            BoxShadow::new(px(0.), px(1.), ink.opacity(0.50)).blur_radius(px(1.)),
            BoxShadow::new(px(0.), px(1.), t.c("segment-thumb-highlight")).inset(),
            edge.spread_radius(px(1.)).inset(),
        ]
    } else {
        vec![
            BoxShadow::new(px(0.), px(1.), ink.opacity(0.05)).blur_radius(px(0.5)),
            BoxShadow::new(px(0.), px(1.), ink.opacity(0.08)).blur_radius(px(1.)),
            edge.spread_radius(px(0.5)),
        ]
    }
}

fn controls(active: Scope, focus: FocusHandle, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let mut track = row()
        .id("panel-artifacts-scope")
        .role(Role::RadioGroup)
        .aria_label(t.tr("Which artifacts to list", "列出哪些产物"))
        .w_full()
        .h(px(30.))
        .p(px(2.))
        .rounded(px(8.))
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.), t.c("segment-track-border"))
                .spread_radius(px(1.))
                .inset(),
        ])
        .bg(t.c("segment-track"));
    for scope in Scope::OPTIONS {
        let selected = scope == active;
        let label = scope.label(t);
        let handle = focus.clone();
        let option = test_target(row(), scope.target())
            .id(scope.target())
            .role(Role::RadioButton)
            .aria_label(label)
            .aria_toggled(selected.into())
            .when(selected, |el| {
                el.track_focus(&handle)
                    .bg(t.c("segment-thumb"))
                    .shadow(thumb_shadow(t))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
            })
            .when(!selected, |el| {
                el.hover(|s| s.text_color(t.c("segment-text-hover")))
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .px(px(6.))
            .rounded(px(6.))
            .justify_center()
            .cursor_pointer()
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c(if selected {
                "segment-text-active"
            } else {
                "segment-text"
            }))
            .child(div().min_w_0().truncate().child(label))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.artifact_panel.select(scope);
                window.focus(&handle, cx);
                cx.notify();
            }));
        track = track.child(option);
    }
    row()
        .flex_none()
        .w_full()
        .pt(px(10.))
        .pb(px(8.))
        .px(px(12.))
        .child(track)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    index: usize,
    example: ExampleArtifact,
}

fn scoped_entries<'a>(
    entries: impl Iterator<Item = (Entry, &'a str)>,
    scope: Scope,
    active: usize,
    project: &str,
) -> (Vec<Entry>, usize) {
    let mut visible = Vec::new();
    let mut count = 0;
    let mut seen = Vec::new();
    for (item, source) in entries {
        if seen.contains(&item.example) {
            continue;
        }
        seen.push(item.example);
        let same_project = !project.trim().is_empty() && source == project;
        count += usize::from(same_project);
        if match scope {
            Scope::Session => item.index == active,
            Scope::Project => same_project,
            // The preview has one local computer and no remote inventory.
            Scope::Computer | Scope::All => true,
        } {
            visible.push(item);
        }
    }
    // Same sample recency order as the full library, regardless of sidebar sorting.
    visible.sort_by_key(|entry| entry.example as usize);
    (visible, count)
}

fn entry_row(entry: Entry, t: Theme, cx: &mut Context<Workbench>) -> Stateful<Div> {
    use ExampleArtifact::*;
    let (target, fg, bg) = match entry.example {
        RetentionDeck => ("panel-artifacts-deck", "kind-slides", "kind-slides-tint"),
        WeeklyReport => (
            "panel-artifacts-report",
            "kind-document",
            "kind-document-tint",
        ),
        ExportMatrix => ("panel-artifacts-matrix", "kind-sheet", "kind-sheet-tint"),
        DaylightCases => ("panel-artifacts-canvas", "kind-canvas", "kind-canvas-tint"),
    };
    let title = entry.example.title(t);
    test_target(row(), target)
        .id(("panel-artifacts-row", entry.index))
        .role(Role::Button)
        .aria_label(title)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.bg(t.c("bg-hover")).shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("control-on"))
                    .spread_radius(px(2.))
                    .inset(),
            ])
        })
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .w_full()
        .flex_none()
        .h(px(36.))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(6.))
        .child(
            row()
                .justify_center()
                .flex_none()
                .size(px(20.))
                .rounded(px(5.))
                .bg(t.c(bg))
                .child(icon(entry.example.icon(), 12., t.c(fg))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(entry.example.version()),
        )
        .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.composer.is_composing(cx)
                || this
                    .sessions
                    .get(entry.index)
                    .and_then(|session| this.live_example_artifact(session))
                    != Some(entry.example)
            {
                return;
            }
            if this.active != entry.index {
                this.open_session(entry.index, window, cx);
            }
            if this.active == entry.index {
                let pane = if entry.example == RetentionDeck {
                    Pane::Deck
                } else {
                    Pane::Board
                };
                this.show_pane(Some(pane), cx);
            }
        }))
}

fn project_button_label(t: Theme, count: usize) -> String {
    if t.zh {
        format!("显示本项目的 {count} 个")
    } else {
        format!("Show this project’s {count}")
    }
}

fn empty_state(
    labels: (&'static str, &'static str),
    project_count: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut empty = col()
        .w_full()
        .flex_none()
        .items_center()
        .text_center()
        .gap(px(6.))
        .pt(px(120.))
        .px(px(40.))
        .text_color(t.c("text-tertiary"))
        .child(
            div()
                .mb(px(6.))
                .child(icon("StackStarIcon", 22., t.c("text-tertiary"))),
        )
        .child(
            div()
                .w_full()
                .text_size(px(14.))
                .line_height(px(21.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(labels.0),
        )
        .child(
            div()
                .w_full()
                .text_size(px(13.))
                .line_height(px(19.5))
                .child(labels.1),
        );
    if project_count > 0 {
        let label = project_button_label(t, project_count);
        empty = empty.child(
            test_target(row(), "panel-artifacts-show-project")
                .id("panel-artifacts-show-project")
                .role(Role::Button)
                .aria_label(label.clone())
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(t.c("control-on")))
                .cursor_pointer()
                .mt(px(10.))
                .h(px(30.))
                .px(px(12.))
                .border_1()
                .border_color(t.c("border-default"))
                .rounded(px(8.))
                .bg(t.c("bg-raised"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(13.))
                .line_height(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.artifact_panel.select(Scope::Project);
                    if let Some(focus) = &this.artifact_panel.focus {
                        window.focus(focus, cx);
                    }
                    cx.notify();
                })),
        );
    }
    empty
}

fn live_entry_row(
    item: &ArtifactSummary,
    index: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let (fg, bg) = item.kind.colors(t);
    let title: gpui::SharedString = item.title.clone().into();
    let tip = title.clone();
    let art_id = item.id.clone();
    row()
        .id(("panel-live-artifacts-row", index))
        .role(Role::Button)
        .aria_label(title.clone())
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.bg(t.c("bg-hover")).shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("control-on"))
                    .spread_radius(px(2.))
                    .inset(),
            ])
        })
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .w_full()
        .flex_none()
        .h(px(36.))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(6.))
        .child(
            row()
                .justify_center()
                .flex_none()
                .size(px(20.))
                .rounded(px(5.))
                .bg(bg)
                .child(icon(item.kind.icon_name(), 12., fg)),
        )
        .when(item.unseen, |el| {
            el.child(status_dot(t.c("attention-dot"), 6.))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(format!("v{}", item.version)),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.composer.is_composing(cx) {
                return;
            }
            this.page = Page::Artifacts;
            this.open_live_artifact(art_id.clone(), cx);
            cx.notify();
        }))
}

fn live_scoped_items<'a>(
    items: &'a [ArtifactSummary],
    scope: Scope,
    session_key: Option<&str>,
    project: &str,
) -> (Vec<&'a ArtifactSummary>, usize) {
    let mut visible = Vec::new();
    let mut project_count = 0;
    for item in items {
        let same_project = !project.trim().is_empty() && item.project.as_deref() == Some(project);
        project_count += usize::from(same_project);
        let keep = match scope {
            Scope::Session => session_key.is_some() && item.session_id.as_deref() == session_key,
            Scope::Project => same_project,
            Scope::Computer | Scope::All => true,
        };
        if keep {
            visible.push(item);
        }
    }
    (visible, project_count)
}

fn live_panel_list(
    app: &mut Workbench,
    scope: Scope,
    started: bool,
    project: &str,
    session_key: Option<&str>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut list = col()
        .w_full()
        .flex_none()
        .px(px(6.))
        .pb(px(12.))
        .gap(px(4.));
    if let Some(reason) = app.live.as_ref().and_then(|l| l.error.as_deref()) {
        return list.child(
            col()
                .p(px(14.))
                .gap(px(8.))
                .items_center()
                .text_center()
                .child(icon("Alert02Icon", 18., t.c("danger")))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Local services unavailable", "本机服务不可用")),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(host_live::label(reason, t)),
                )
                .child(
                    action_btn(
                        "panel-arts-reconnect",
                        Some("RefreshIcon"),
                        t.tr("Reconnect", "重新连接"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.retry_live(this.active, window, cx);
                    })),
                ),
        );
    }
    if let Some(code) = app.live_artifacts.list_error.as_deref() {
        return list.child(
            col()
                .p(px(14.))
                .gap(px(8.))
                .items_center()
                .text_center()
                .child(icon("Alert02Icon", 18., t.c("danger")))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Artifacts could not be loaded", "无法加载产物")),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(artifact_error_label(code, t)),
                )
                .child(
                    action_btn(
                        "panel-arts-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_artifacts_list(cx);
                    })),
                ),
        );
    }
    if !app.live_artifacts.loaded {
        return list.child(
            div()
                .pt(px(80.))
                .text_center()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Loading artifacts…", "正在加载产物…")),
        );
    }

    let (visible, project_count) =
        live_scoped_items(&app.live_artifacts.items, scope, session_key, project);
    if visible.is_empty() {
        let count = if scope == Scope::Session {
            project_count
        } else {
            0
        };
        return list.child(empty_state(scope.empty(started, project, t), count, t, cx));
    }

    if app.live_artifacts.items_truncated {
        list = list.child(
            div()
                .px(px(10.))
                .py(px(4.))
                .text_size(px(11.5))
                .text_color(t.c("settings-warn-ink"))
                .child(t.tr("Showing first 1,000 artifacts.", "仅展示前 1,000 个产物。")),
        );
    }
    if scope == Scope::All {
        list = list.child(
            row()
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .gap(px(7.))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .child(icon(host_os_mark(), 13., t.c("text-secondary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(Scope::Computer.label(t)),
                )
                .child(
                    div()
                        .text_color(t.c("text-tertiary"))
                        .child(visible.len().to_string()),
                ),
        );
    }
    let rows: Vec<Stateful<Div>> = visible
        .iter()
        .enumerate()
        .map(|(i, item)| live_entry_row(item, i, t, cx))
        .collect();
    list.children(rows)
}

pub(crate) fn content(
    app: &mut Workbench,
    width: f32,
    height: f32,
    _window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = app.theme;
    let started = !app.sessions[app.active].messages.is_empty()
        || app.sessions[app.active].live.session_key().is_some();
    let project = app.sessions[app.active].project.clone();
    let session_key = app.sessions[app.active]
        .live
        .session_key()
        .map(str::to_owned);
    app.artifact_panel
        .sync(app.active, Scope::initial(started, &project));
    let focus = app
        .artifact_panel
        .focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
        .clone();
    let scope = app.artifact_panel.scope;

    let list = if app.live.is_some() {
        app.ensure_live_artifacts_loaded(cx);
        live_panel_list(app, scope, started, &project, session_key.as_deref(), t, cx)
    } else {
        let sources = if app.demo {
            app.sessions.as_slice()
        } else {
            &[]
        };
        let (entries, project_count) = scoped_entries(
            sources.iter().enumerate().filter_map(|(index, s)| {
                let example = app.live_example_artifact(s)?;
                Some((Entry { index, example }, s.project.as_str()))
            }),
            scope,
            app.active,
            &project,
        );
        let mut list = col().w_full().flex_none().px(px(6.)).pb(px(12.));
        if entries.is_empty() {
            let count = if scope == Scope::Session {
                project_count
            } else {
                0
            };
            list = list.child(empty_state(scope.empty(started, &project, t), count, t, cx));
        } else {
            if scope == Scope::All {
                list = list.child(
                    row()
                        .w_full()
                        .h(px(30.))
                        .px(px(10.))
                        .gap(px(7.))
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(icon(host_os_mark(), 13., t.c("text-secondary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(Scope::Computer.label(t)),
                        )
                        .child(
                            div()
                                .text_color(t.c("text-tertiary"))
                                .child(entries.len().to_string()),
                        ),
                );
            }
            list = list.children(entries.into_iter().map(|entry| entry_row(entry, t, cx)));
        }
        list
    };
    let scroll = &app.artifact_panel.scroll;
    col()
        .id("panel-artifacts-body")
        .w(px(width.max(0.)))
        .h(px(height.max(0.)))
        .min_h_0()
        .bg(t.c("bg-app"))
        .child(controls(scope, focus.clone(), t, cx))
        .child(
            div()
                .relative()
                .min_h_0()
                .w_full()
                .flex_1()
                .child(
                    div()
                        .id("panel-artifacts-list")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .child(list),
                )
                .child(scrollbar("panel-artifacts-scrollbar", scroll, t)),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let key = &event.keystroke;
            let m = key.modifiers;
            if key.is_ime_in_progress()
                || m.control
                || m.alt
                || m.platform
                || m.shift
                || this.overlay.is_some()
                || this.layout.tabs_menu
                || this.layout.drawer
            {
                return;
            }
            if this
                .artifact_panel
                .handle_key(&key.key, focus.is_focused(window))
            {
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: Theme = Theme {
        dark: false,
        zh: false,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    };

    #[test]
    fn explicit_scope_survives_renders_but_not_a_change_of_session() {
        let mut panel = ArtifactPanel::default();
        panel.sync(0, Scope::initial(false, ""));
        assert_eq!(panel.scope, Scope::Computer);
        panel.sync(0, Scope::initial(false, "habit-tracker"));
        assert_eq!(panel.scope, Scope::Project);
        panel.sync(0, Scope::initial(true, "habit-tracker"));
        assert_eq!(panel.scope, Scope::Session);
        panel.scope = Scope::All;
        panel.sync(0, Scope::initial(true, "habit-tracker"));
        assert_eq!(panel.scope, Scope::All);
        panel.sync(1, Scope::initial(true, ""));
        assert_eq!(panel.scope, Scope::Session);
    }

    #[test]
    fn keyboard_cycles_all_four_scopes_including_special_empty_states() {
        assert_eq!(Scope::All.navigated("right"), Some(Scope::Session));
        assert_eq!(Scope::Session.navigated("up"), Some(Scope::All));
        assert_eq!(Scope::Session.navigated("down"), Some(Scope::Project));
        assert_eq!(Scope::All.navigated("left"), Some(Scope::Computer));
        assert_eq!(Scope::Computer.navigated("home"), Some(Scope::Session));
        assert_eq!(Scope::Project.navigated("end"), Some(Scope::All));
        assert_eq!(Scope::Session.navigated("tab"), None);
        let mut panel = ArtifactPanel::default();
        panel.scroll.set_offset(gpui::point(px(0.), px(-48.)));
        assert!(!panel.handle_key("tab", true));
        assert_eq!(panel.scroll.offset().y, px(-48.));
        assert!(panel.handle_key("home", false));
        assert_eq!(panel.scroll.offset().y, px(0.));
        assert_eq!(panel.scope, Scope::Computer);
        panel.scroll.set_offset(gpui::point(px(0.), px(-48.)));
        assert!(panel.handle_key("home", true));
        assert_eq!(panel.scroll.offset().y, px(0.));
        assert_eq!(panel.scope, Scope::Session);
    }

    #[test]
    fn scope_keeps_the_original_source_and_counts_distinct_project_artifacts() {
        use ExampleArtifact::*;
        let report = Entry {
            index: 1,
            example: WeeklyReport,
        };
        let deck = Entry {
            index: 7,
            example: RetentionDeck,
        };
        let other = Entry {
            index: 3,
            example: DaylightCases,
        };
        let duplicate = Entry {
            index: 8,
            example: RetentionDeck,
        };
        let items = [
            (report, "project"),
            (other, ""),
            (deck, "project"),
            (duplicate, "project"),
        ];
        let select = |scope, active, project: &str| {
            scoped_entries(items.into_iter(), scope, active, project)
        };
        assert_eq!(select(Scope::Session, 7, "project"), (vec![deck], 2));
        assert_eq!(select(Scope::Session, 9, "project"), (vec![], 2));
        assert_eq!(
            select(Scope::Project, 9, "project"),
            (vec![deck, report], 2)
        );
        assert_eq!(select(Scope::Project, 9, ""), (vec![], 0));
        for scope in [Scope::Computer, Scope::All] {
            assert_eq!(select(scope, 9, ""), (vec![deck, report, other], 0));
            assert_eq!(
                scoped_entries(std::iter::empty(), scope, 9, ""),
                (vec![], 0)
            );
        }
    }

    #[test]
    fn panel_copy_matches_both_side_list_locales() {
        for (zh, source) in [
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
            let words: serde_json::Value = serde_json::from_str(source).unwrap();
            let side = &words["sideList"];
            for (scope, key) in Scope::OPTIONS
                .into_iter()
                .zip(["session", "project", "computer", "all"])
            {
                assert_eq!(scope.label(t), side["scope"][key].as_str().unwrap());
                for (started, project, state) in [
                    (true, "project", key),
                    (
                        false,
                        "",
                        match scope {
                            Scope::Session => "noSession",
                            Scope::Project => "noProject",
                            _ => key,
                        },
                    ),
                ] {
                    let (title, body) = scope.empty(started, project, t);
                    let expected = &side["empty"][state];
                    assert_eq!(title, expected["title"].as_str().unwrap());
                    assert_eq!(body, expected["body"].as_str().unwrap());
                }
            }
            assert_eq!(
                project_button_label(t, 2),
                side["showProject"]
                    .as_str()
                    .unwrap()
                    .replace("{{count}}", "2")
            );
        }
    }
}
