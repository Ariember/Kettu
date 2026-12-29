//! Start list rendered below the composer on a blank new-session screen.
//! Follows `settings.new_session_list` (recent sessions, recent artifacts, or off),
//! hides while the user has pending draft input/attachments or when vertical space
//! is too tight for the composer, and keeps live data isolated from demo fallbacks.

use std::{cell::Cell, cmp::Reverse, collections::HashMap, rc::Rc, time::Instant};

use gpui::{AnyElement, BoxShadow, Context, Div, SharedString, Window, div, point, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use time::OffsetDateTime;

use crate::{
    Page, Session, Workbench,
    artifacts_live::{ArtifactSummary, artifact_error_label, format_relative_time},
    host::live::Status,
    sidebar::{agent_mark_color, projects::ArchivedProject},
    ui::{
        Theme, col, icon,
        motion::{Fill, GlideFill, Translate, Tween},
        row,
    },
};

const MAX_START_ROWS: usize = 3;
/// Vertical room reserved for the greeting, composer, and bottom tray so short
/// windows never squeeze the composer or its branch/mode controls.
const GREETING_AND_COMPOSER_RESERVE: f32 = 285.;
const LIST_CHROME_HEIGHT: f32 = 42.;
const LIST_ROW_HEIGHT: f32 = 36.;
const ROW_GAP: f32 = 2.;

struct Pickup {
    fill: GlideFill,
    hovered: Cell<Option<(&'static str, usize)>>,
    entered: Instant,
    visibility: Cell<Tween<1>>,
    opacity: Cell<Tween<1>>,
    height: Cell<f32>,
}

impl Pickup {
    fn new(shown: bool, now: Instant) -> Self {
        let initial = Tween::new([if shown { 1. } else { 0. }], now);
        Self {
            fill: Default::default(),
            hovered: Cell::new(None),
            entered: now,
            visibility: Cell::new(initial),
            opacity: Cell::new(initial),
            height: Cell::new(0.),
        }
    }

    fn frame(&self, shown: bool, now: Instant, reduced: bool) -> (f32, f32, bool) {
        let sample = |state: &Cell<Tween<1>>, ease| {
            let mut tween = state.get();
            let frame = tween.sample([if shown { 1. } else { 0. }], now, 180., ease, reduced);
            state.set(tween);
            frame
        };
        let ([open], moving) = sample(&self.visibility, [0.2, 0.8, 0.2, 1.]);
        let ([opacity], fading) = sample(&self.opacity, [0.25, 0.1, 0.25, 1.]);
        if !shown {
            self.hovered.set(None);
        }
        let entrance = self.entrance(now, reduced);
        (
            open,
            opacity * entrance,
            moving || fading || (entrance < 1. && shown),
        )
    }

    fn entrance(&self, now: Instant, reduced: bool) -> f32 {
        if reduced {
            return 1.;
        }
        let elapsed = now.saturating_duration_since(self.entered).as_secs_f32() * 1000.;
        crate::shell::glide::bezier((elapsed - 120.) / 320., [0.25, 0.1, 0.25, 1.])
    }

    fn button(
        self: &Rc<Self>,
        id: (&'static str, usize),
        title: SharedString,
        interactive: bool,
        t: Theme,
        cx: &Context<Workbench>,
    ) -> gpui::Stateful<Div> {
        let state = self.clone();
        let button = row();
        #[cfg(feature = "visual-tests")]
        let button = button.when(interactive, |el| {
            crate::ui::test_target(el, &format!("{}-{}", id.0, id.1))
        });
        button
            .id(id)
            .w_full()
            .min_w_0()
            .h(px(LIST_ROW_HEIGHT * t.ui_scale()))
            .flex_none()
            .px(px(10.))
            .gap(px(10.))
            .rounded(px(9.))
            .text_size(px(t.ui))
            .line_height(px(t.ui * 1.45))
            .text_color(t.c("composer-ink"))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(focus_outline(t)))
                    .active(|s| s.bg(t.c("shell-select")))
                    .when(self.hovered.get() == Some(id), |el| {
                        el.child(self.fill.target())
                    })
                    .on_hover(cx.listener(move |_, &over, _, cx| {
                        if over || state.hovered.get() == Some(id) {
                            state.hovered.set(over.then_some(id));
                            cx.notify();
                        }
                    }))
            })
    }
}

fn focus_outline(t: Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: t.c("focus-ring-color"),
        offset: Default::default(),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }]
}

fn project_column_width(column: f32, scale: f32, zh: bool) -> Option<f32> {
    // All rows in a list share a right edge. Reserve the icon, padding, gaps,
    // longest status and a readable piece of the title before showing it.
    let room = column - (20. + 16. + 30.) - scale * if zh { 148. } else { 214. };
    (room >= 48. * scale).then(|| room.min(96. * scale))
}

#[derive(Clone, Copy)]
struct PickupInk {
    faint: gpui::Hsla,
    muted: gpui::Hsla,
}

impl PickupInk {
    fn new(t: Theme, glow: bool) -> Self {
        if glow {
            let ink = t.c("composer-ink");
            Self {
                faint: ink.opacity(0.60),
                muted: ink.opacity(0.62),
            }
        } else {
            Self {
                faint: t.c("composer-faint"),
                muted: t.c("composer-muted"),
            }
        }
    }
}

fn project_column(name: String, width: f32, t: Theme, ink: PickupInk) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .text_right()
        .truncate()
        .text_size(px(12. * t.ui_scale()))
        .text_color(ink.faint)
        .child(name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartListMode {
    Sessions,
    Artifacts,
    Off,
}

impl StartListMode {
    pub(super) fn from_setting(value: usize) -> Self {
        match value {
            0 => Self::Sessions,
            1 => Self::Artifacts,
            _ => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickupState {
    Waiting,
    Working,
    Failed,
    SignIn,
    Finished,
}

fn row_limit_for_height(stage_height: f32, top_inset: f32, scale: f32) -> usize {
    // The title, toolbar, footer and list heading scale independently of the
    // viewport. Margins stay at their original pixel sizes.
    let extra = (34. + 28. + 36. + 18.) * (scale - 1.).max(0.);
    let remaining =
        stage_height - top_inset - GREETING_AND_COMPOSER_RESERVE - LIST_CHROME_HEIGHT - extra;
    let pitch = LIST_ROW_HEIGHT * scale + ROW_GAP;
    if remaining < pitch {
        return 0;
    }
    ((remaining / pitch).floor() as usize).min(MAX_START_ROWS)
}

fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

fn trim_path_separators(path: &str) -> &str {
    let trimmed = path.trim();
    let stripped = trimmed.trim_end_matches(['/', '\\']);
    if stripped.is_empty() {
        trimmed
    } else {
        stripped
    }
}

fn same_project_path(a: &str, b: &str) -> bool {
    let a = trim_path_separators(a);
    let b = trim_path_separators(b);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(target_os = "windows"))]
    {
        a == b
    }
}

fn is_archived_project(path: &str, archived_projects: &[ArchivedProject]) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    archived_projects
        .iter()
        .any(|archived| same_project_path(path, &archived.path))
}

fn path_basename(path: &str) -> &str {
    let trimmed = trim_path_separators(path);
    trimmed
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed)
}

fn session_updated_ms(session: &Session) -> Option<i64> {
    session.host_info.updated_at.or_else(|| {
        session
            .started_at
            .map(|time| (time.unix_timestamp_nanos().div_euclid(1_000_000)) as i64)
    })
}

pub(super) fn pickup_state(session: &Session) -> PickupState {
    if session.waiting
        || session.live.permissions > 0
        || session.host_info.status == Some(Status::AwaitingPermission)
    {
        return PickupState::Waiting;
    }
    if session.running
        || matches!(
            session.host_info.status,
            Some(Status::Starting | Status::Running)
        )
    {
        return PickupState::Working;
    }
    if session.host_info.status == Some(Status::Failed) {
        return PickupState::Failed;
    }
    if session.host_info.status == Some(Status::AuthRequired) {
        return PickupState::SignIn;
    }
    PickupState::Finished
}

// The start list shows at most three rows, even while its reveal is animating.
fn first_rows<T, K: Ord>(
    items: impl Iterator<Item = T>,
    limit: usize,
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    let mut rows = Vec::with_capacity(limit.min(MAX_START_ROWS));
    for item in items {
        let rank = key(&item);
        let pos = rows.partition_point(|row| key(row) <= rank);
        if pos < limit {
            if rows.len() == limit {
                rows.pop();
            }
            rows.insert(pos, item);
        }
    }
    rows
}

pub(super) fn pickup_sessions(
    sessions: &[Session],
    archived_projects: &[ArchivedProject],
    demo: bool,
    max_rows: usize,
) -> Vec<usize> {
    if max_rows == 0 {
        return Vec::new();
    }
    let mut archived = HashMap::new();
    let mut demo_order = demo.then(Vec::new);
    let ids = sessions.iter().enumerate().filter_map(|(ix, session)| {
        if !session.session_available() || session.is_draft() {
            return None;
        }
        if !session.live.can_pin() || session.live.parent_key().is_some() {
            return None;
        }
        if !archived_projects.is_empty()
            && !session.live.is_scratch()
            && *archived
                .entry(session.project.as_str())
                .or_insert_with(|| is_archived_project(&session.project, archived_projects))
        {
            return None;
        }
        if session.host_info.updated_at.is_some() {
            demo_order = None;
        } else if let Some(rows) = &mut demo_order
            && rows.len() < max_rows
        {
            rows.push(ix);
        }
        Some(ix)
    });
    let recent = first_rows(ids, max_rows, |&ix| {
        (Reverse(session_updated_ms(&sessions[ix])), ix)
    });
    demo_order.unwrap_or(recent)
}

pub(super) fn recent_live_artifacts<'a>(
    items: &'a [ArtifactSummary],
    archived_projects: &[ArchivedProject],
    max_rows: usize,
) -> Vec<&'a ArtifactSummary> {
    if max_rows == 0 {
        return Vec::new();
    }
    let visible = items.iter().filter(|item| {
        if item.deleted_at.is_some() {
            return false;
        }
        if let Some(project) = item.project.as_deref()
            && is_archived_project(project, archived_projects)
        {
            return false;
        }
        true
    });
    first_rows(visible, max_rows, |&item| {
        (Reverse(item.updated_at), &item.id)
    })
}

impl Workbench {
    pub(super) fn render_start_list(
        &mut self,
        column: f32,
        stage_height: f32,
        top_inset: f32,
        glow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mode = StartListMode::from_setting(self.settings.new_session_list);
        if mode == StartListMode::Off {
            return None;
        }
        let t = self.theme;
        let column = column.min(640. * t.ui_scale());
        let max_rows = row_limit_for_height(stage_height, top_inset, t.ui_scale());
        if max_rows == 0 {
            return None;
        }
        let shown = !self.composer.has_pending_input(cx);
        let now = Instant::now();
        let state = window.use_keyed_state(("pickup", self.active), cx, |_, _| {
            Rc::new(Pickup::new(shown, now))
        });
        let pickup = state.read(cx).clone();
        let (open, opacity, moving) = pickup.frame(shown, now, t.reduce_motion);
        if !shown && !moving {
            return None;
        }
        let ink = PickupInk::new(t, glow);
        let content = match mode {
            StartListMode::Sessions => {
                self.render_pickup_sessions(column, max_rows, &pickup, shown, ink, cx)?
            }
            StartListMode::Artifacts => {
                self.render_recent_artifacts(column, max_rows, &pickup, shown, ink, cx)?
            }
            StartListMode::Off => return None,
        };
        if moving {
            window.request_animation_frame();
        }
        let height = pickup.height.get();
        let offset = -6. * (1. - pickup.entrance(now, t.reduce_motion));
        Some(
            Translate {
                offset: point(px(0.), px(offset)),
                child: col()
                    .w(px(column))
                    .mt(px(28. * open))
                    .flex_shrink_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(open < 1., |el| el.h(px(height * open)))
                    .opacity(opacity)
                    .child(pickup.fill.layer(Fill::Pickup, t))
                    .child(content.flex_shrink_0())
                    .when(!shown, |el| el.child(div().absolute().inset_0().occlude()))
                    .on_children_prepainted(move |bounds, _, _| {
                        if let Some(body) = bounds.get(1) {
                            pickup.height.set(body.size.height.as_f32());
                        }
                    })
                    .id("new-session-pickup")
                    .into_any_element(),
            }
            .into_any_element(),
        )
    }

    fn resolve_start_list_project_label(
        &self,
        path: Option<&str>,
        explicit_name: Option<&str>,
        scratch: bool,
        t: Theme,
    ) -> String {
        if scratch {
            return t.tr("No project", "无项目").to_owned();
        }
        let Some(raw) = path.map(str::trim).filter(|p| !p.is_empty()) else {
            return t.tr("No project", "无项目").to_owned();
        };
        if let Some(meta) = self.sidebar.projects.meta.by_path.get(raw)
            && !meta.name.trim().is_empty()
        {
            return meta.name.clone();
        }
        if let Some(live) = self.live.as_ref() {
            let name = live.project_name(raw);
            if !name.trim().is_empty() && name != raw {
                return name.to_owned();
            }
        }
        if let Some(name) = explicit_name.map(str::trim).filter(|n| !n.is_empty()) {
            return name.to_owned();
        }
        path_basename(raw).to_owned()
    }

    fn render_pickup_sessions(
        &self,
        column: f32,
        max_rows: usize,
        pickup: &Rc<Pickup>,
        interactive: bool,
        ink: PickupInk,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let archived_projects = &self.sidebar.projects.meta.archived_projects;
        let ids = pickup_sessions(&self.sessions, archived_projects, self.demo, max_rows);
        if ids.is_empty() {
            return None;
        }
        let t = self.theme;
        let project_width = project_column_width(column, t.ui_scale(), t.zh);
        let now = now_ms();
        let heading = t.tr("Pick up where you left off", "接着上次继续");

        let mut list_col = col().w_full().min_w_0().gap(px(2.)).child(
            row()
                .w_full()
                .min_w_0()
                .h(px(18. * t.ui_scale() + 6.))
                .px(px(10.))
                .pb(px(6.))
                .child(
                    div()
                        .text_size(px(12. * t.ui_scale()))
                        .font_weight(crate::ui::text_medium(heading))
                        .text_color(ink.faint)
                        .child(heading),
                ),
        );

        for session_ix in ids {
            let session = &self.sessions[session_ix];
            let title: SharedString = if session.title.trim().is_empty() {
                t.tr("Untitled session", "未命名会话").into()
            } else {
                session.title.clone().into()
            };
            let state = pickup_state(session);
            let status_el = render_pickup_status(
                session_ix,
                state,
                session_updated_ms(session),
                now,
                self.demo && session.host_info.updated_at.is_none(),
                t,
                ink,
            );
            let project_label = self.resolve_start_list_project_label(
                Some(session.project.as_str()),
                None,
                session.live.is_scratch(),
                t,
            );
            let mark = session.agent;
            let mark_color = agent_mark_color(mark, t);

            list_col = list_col.child(
                pickup
                    .button(
                        ("start-list-session", session_ix),
                        title.clone(),
                        interactive,
                        t,
                        cx,
                    )
                    .when(interactive, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(session_ix, window, cx);
                        }))
                    })
                    .child(div().flex_none().child(icon(mark, 16., mark_color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("composer-ink"))
                            .child(title),
                    )
                    .when_some(status_el, |el, badge| el.child(badge))
                    .when_some(project_width, |el, w| {
                        el.child(project_column(project_label, w, t, ink))
                    }),
            );
        }

        Some(list_col)
    }

    fn render_recent_artifacts(
        &mut self,
        column: f32,
        max_rows: usize,
        pickup: &Rc<Pickup>,
        interactive: bool,
        ink: PickupInk,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let project_width = project_column_width(column, t.ui_scale(), t.zh);

        if self.live.is_some() {
            if self.services_ready() {
                self.ensure_live_artifacts_loaded(cx);
            }
            let archived_projects = &self.sidebar.projects.meta.archived_projects;
            let items: Vec<ArtifactSummary> =
                recent_live_artifacts(&self.live_artifacts.items, archived_projects, max_rows)
                    .into_iter()
                    .cloned()
                    .collect();

            if items.is_empty() {
                if let Some(code) = self.live_artifacts.list_error.as_deref() {
                    let message = artifact_error_label(code, t);
                    let retry = t.tr("Retry", "重试");
                    return Some(
                        col()
                            .w_full()
                            .min_w_0()
                            .gap(px(4.))
                            .child(render_artifacts_header(false, t, ink, cx))
                            .child(
                                row()
                                    .id("start-list-artifacts-error")
                                    .role(gpui::Role::Alert)
                                    .w_full()
                                    .min_w_0()
                                    .min_h(px(34. * t.ui_scale()))
                                    .px(px(10.))
                                    .gap(px(10.))
                                    .rounded(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12. * t.ui_scale()))
                                            .text_color(t.c("danger"))
                                            .child(message),
                                    )
                                    .child(
                                        row()
                                            .id("start-list-artifacts-retry")
                                            .role(gpui::Role::Button)
                                            .aria_label(retry)
                                            .h(px(24. * t.ui_scale()))
                                            .px(px(9.))
                                            .rounded(px(6.))
                                            .flex_shrink_0()
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .bg(t.c("bg-surface"))
                                            .when(interactive, |el| {
                                                el.cursor_pointer()
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(|s| s.shadow(focus_outline(t)))
                                                    .hover(|s| s.bg(t.c("bg-hover")))
                                                    .active(|s| s.bg(t.c("bg-selected")))
                                                    .text_size(px(12. * t.ui_scale()))
                                                    .text_color(t.c("composer-ink"))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.request_live_artifacts_list(cx);
                                                        this.composer.focus(window, cx);
                                                    }))
                                            })
                                            .child(retry),
                                    ),
                            ),
                    );
                }
                if !self.live_artifacts.loaded
                    && (self.live_artifacts.is_list_loading() || !self.services_ready())
                {
                    let label = if self.services_ready() {
                        t.tr("Loading recent artifacts…", "正在加载最近的产物…")
                    } else {
                        t.tr("Connecting to local host…", "正在连接本机服务…")
                    };
                    return Some(
                        col()
                            .w_full()
                            .min_w_0()
                            .gap(px(4.))
                            .child(render_artifacts_header(false, t, ink, cx))
                            .child(
                                row()
                                    .id("start-list-artifacts-loading")
                                    .role(gpui::Role::Status)
                                    .w_full()
                                    .min_w_0()
                                    .h(px(34. * t.ui_scale()))
                                    .px(px(10.))
                                    .gap(px(8.))
                                    .text_size(px(12. * t.ui_scale()))
                                    .text_color(ink.faint)
                                    .child(icon("Clock01Icon", 13., ink.faint))
                                    .child(label),
                            ),
                    );
                }
                return None;
            }

            let now = now_ms();
            let mut list_col = col()
                .w_full()
                .min_w_0()
                .gap(px(2.))
                .child(render_artifacts_header(interactive, t, ink, cx));

            for (ix, item) in items.into_iter().enumerate() {
                let id = item.id.clone();
                let title: SharedString = if item.title.trim().is_empty() {
                    t.tr("Untitled artifact", "未命名产物").into()
                } else {
                    item.title.clone().into()
                };
                let (fg, _) = item.kind.colors(t);
                let ago = format_relative_time(item.updated_at, now, t);
                let project_label = self.resolve_start_list_project_label(
                    item.project.as_deref(),
                    item.project_name.as_deref(),
                    item.project.as_deref().is_none_or(|p| p.trim().is_empty()),
                    t,
                );

                list_col = list_col.child(
                    pickup
                        .button(
                            ("start-list-artifact", ix),
                            title.clone(),
                            interactive,
                            t,
                            cx,
                        )
                        .when(interactive, |el| {
                            el.on_click(cx.listener(move |this, _, window, cx| {
                                this.open_start_list_live_artifact(id.clone(), window, cx);
                            }))
                        })
                        .child(
                            div()
                                .flex_none()
                                .child(icon(item.kind.icon_name(), 16., fg)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("composer-ink"))
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12. * t.ui_scale()))
                                .text_color(ink.muted)
                                .child(ago),
                        )
                        .when_some(project_width, |el, w| {
                            el.child(project_column(project_label, w, t, ink))
                        }),
                );
            }

            return Some(list_col);
        }

        // Offline demo mode only (never reachable when `self.live.is_some()`).
        let demo_items = self.board_demo_artifacts();
        if demo_items.is_empty() {
            return None;
        }
        let mut list_col = col()
            .w_full()
            .min_w_0()
            .gap(px(2.))
            .child(render_artifacts_header(interactive, t, ink, cx));

        for (ix, item) in demo_items.into_iter().take(max_rows).enumerate() {
            let title: SharedString = item.title.into();
            list_col = list_col.child(
                pickup
                    .button(
                        ("start-list-demo-artifact", ix),
                        title.clone(),
                        interactive,
                        t,
                        cx,
                    )
                    .when(interactive, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(Page::Artifacts, window, cx);
                        }))
                    })
                    .child(
                        div()
                            .flex_none()
                            .child(icon(item.icon, 16., t.c("composer-ink"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("composer-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12. * t.ui_scale()))
                            .text_color(ink.faint)
                            .child(item.version),
                    ),
            );
        }

        Some(list_col)
    }

    fn open_start_list_live_artifact(
        &mut self,
        artifact_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Reconnect to open this artifact.",
                    "请先重新连接本机服务后再打开该产物。",
                ),
                cx,
            );
            return;
        }
        if !self
            .live_artifacts
            .items
            .iter()
            .any(|item| item.id == artifact_id && item.deleted_at.is_none())
        {
            self.notice(artifact_error_label("not_found", self.theme), cx);
            return;
        }
        if self.live_artifacts_has_unsaved_draft(Some(&artifact_id), cx) {
            self.navigate(Page::Artifacts, window, cx);
            self.notice(
                self.theme.tr(
                    "Save or cancel your unsaved artifact edit before opening another artifact.",
                    "打开其他产物前，请先保存或取消当前未保存的编辑或评论。",
                ),
                cx,
            );
            return;
        }
        self.navigate(Page::Artifacts, window, cx);
        self.ensure_live_artifacts_loaded(cx);
        self.open_live_artifact(artifact_id, cx);
    }

    fn open_all_artifacts_from_start_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_some() {
            self.reset_live_gallery_filters(window, cx);
            if !self.live_artifacts_has_unsaved_draft(None, cx) {
                self.restore_live_artifact_detail(None, cx);
            }
        }
        self.navigate(Page::Artifacts, window, cx);
    }
}

fn render_artifacts_header(
    show_view_all: bool,
    t: Theme,
    ink: PickupInk,
    cx: &mut Context<Workbench>,
) -> Div {
    let heading = t.tr("Latest artifacts", "最近的产物");
    let view_all = t.tr("View all", "查看全部");
    row()
        .w_full()
        .min_w_0()
        .h(px(18. * t.ui_scale() + 6.))
        .pl(px(10.))
        .pb(px(6.))
        .justify_between()
        .child(
            div()
                .text_size(px(12. * t.ui_scale()))
                .font_weight(crate::ui::text_medium(heading))
                .text_color(ink.faint)
                .child(heading),
        )
        .when(show_view_all, |el| {
            el.child(
                row()
                    .id("start-list-artifacts-all")
                    .role(gpui::Role::Button)
                    .aria_label(view_all)
                    .h(px(18. * t.ui_scale()))
                    .px(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(focus_outline(t)))
                    .hover(|s| s.text_color(t.c("composer-ink")))
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(ink.faint)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_all_artifacts_from_start_list(window, cx);
                    }))
                    .child(view_all),
            )
        })
}

fn render_pickup_status(
    session_ix: usize,
    state: PickupState,
    updated_ms: Option<i64>,
    now_ms: i64,
    hide_demo_time: bool,
    t: Theme,
    ink: PickupInk,
) -> Option<Div> {
    match state {
        PickupState::Waiting => Some(
            row()
                .flex_none()
                .gap(px(6.))
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("composer-waiting"))
                .child(
                    row()
                        .size(px(13.))
                        .rounded_full()
                        .justify_center()
                        .bg(t.c("composer-waiting-halo"))
                        .child(
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(t.c("composer-waiting-dot")),
                        ),
                )
                .child(t.tr("Waiting for your approval", "等待你批准")),
        ),
        PickupState::Working => Some(
            row()
                .flex_none()
                .gap(px(6.))
                .text_size(px(12. * t.ui_scale()))
                .text_color(ink.muted)
                .child(crate::thread::render_working_dots(
                    ("pickup-dots", session_ix),
                    t,
                    11.,
                    t.c("thread-fox"),
                ))
                .child(t.tr("Working", "进行中")),
        ),
        PickupState::Failed => Some(
            div()
                .flex_none()
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("danger"))
                .child(t.tr("Stopped with an error", "出错停止")),
        ),
        PickupState::SignIn => Some(
            div()
                .flex_none()
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("composer-waiting"))
                .child(t.tr("Waiting for sign-in", "等待登录")),
        ),
        PickupState::Finished => {
            if hide_demo_time {
                return None;
            }
            let ago = format_relative_time(updated_ms?, now_ms, t);
            Some(
                div()
                    .flex_none()
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(ink.muted)
                    .child(if t.zh {
                        format!("{ago}完成")
                    } else {
                        format!("Finished {ago}")
                    }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, artifacts_live::LiveKind};

    fn sample_session(project: &str, title: &str, updated_at: i64) -> Session {
        let mut session = Session::new(
            project.to_owned(),
            title,
            "ClaudeMark",
            vec![Message::User("Hello".into())],
        );
        session.host_info.updated_at = Some(updated_at);
        session
    }

    fn archived_project(path: &str) -> ArchivedProject {
        ArchivedProject {
            path: path.to_owned(),
            name: "Archived".to_owned(),
            missing: false,
            archived_at: 1000,
            handle: "h".to_owned(),
        }
    }

    fn sample_artifact(
        id: &str,
        project: Option<&str>,
        updated_at: i64,
        deleted_at: Option<i64>,
    ) -> ArtifactSummary {
        ArtifactSummary {
            id: id.to_owned(),
            title: format!("Artifact {id}"),
            kind: LiveKind::Document,
            project: project.map(str::to_owned),
            project_name: None,
            session_id: None,
            session_title: None,
            agent_id: None,
            version: 1,
            size: 128,
            updated_at,
            deleted_at,
            unseen: false,
            editing: false,
            supported: true,
        }
    }

    #[test]
    fn pickup_respects_delayed_entrance_interrupted_hide_and_reduced_motion() {
        use std::time::Duration;
        let now = Instant::now();
        let view = Pickup::new(true, now);
        let frame =
            |ms, shown, reduced| view.frame(shown, now + Duration::from_millis(ms), reduced);
        assert_eq!(frame(80, true, false), (1., 0., true));
        assert_eq!(frame(450, true, false), (1., 1., false));
        assert!(frame(460, false, false).2);
        let mid = frame(520, false, false);
        assert!(mid.0 > 0. && mid.0 < 1.);
        assert_eq!(frame(520, true, false), mid);
        assert_eq!(frame(521, false, true), (0., 0., false));
        assert_eq!(frame(522, true, true), (1., 1., false));
    }

    #[test]
    fn start_list_mode_maps_all_three_settings_values() {
        assert_eq!(StartListMode::from_setting(0), StartListMode::Sessions);
        assert_eq!(StartListMode::from_setting(1), StartListMode::Artifacts);
        assert_eq!(StartListMode::from_setting(2), StartListMode::Off);
        assert_eq!(StartListMode::from_setting(99), StartListMode::Off);
    }

    #[test]
    fn pickup_at_large_type_keeps_the_footer_clear_and_projects_aligned() {
        assert_eq!(row_limit_for_height(540., 110., 1.5), 0);
        assert_eq!(row_limit_for_height(720., 150., 1.5), 3);
        assert_eq!(project_column_width(640., 1., false), Some(96.));
        assert_eq!(project_column_width(352., 1., false), Some(72.));
        assert_eq!(project_column_width(352., 1., true), Some(96.));
        assert_eq!(project_column_width(352., 1.5, false), None);
    }

    #[test]
    fn row_limit_hides_on_short_windows_and_caps_at_three() {
        assert_eq!(row_limit_for_height(380., 76., 1.), 0);
        assert_eq!(row_limit_for_height(420., 84., 1.), 0);
        assert_eq!(row_limit_for_height(480., 96., 1.), 1);
        assert_eq!(row_limit_for_height(540., 110., 1.), 2);
        assert_eq!(row_limit_for_height(720., 150., 1.), 3);
        assert_eq!(row_limit_for_height(1200., 256., 1.), 3);
    }

    #[test]
    fn pickup_sessions_filters_drafts_archived_children_and_archived_projects() {
        let draft = Session::new("/repo/a".into(), "", "ClaudeMark", vec![]);

        let mut archived = sample_session("/repo/a", "Archived chat", 9000);
        archived.archived = true;

        let mut child = sample_session("/repo/a", "Subagent task", 8500);
        child
            .live
            .bind_test_hierarchy("child-1", Some("parent-1"), false);

        let archived_proj = sample_session("/repo/old/", "In archived project", 8000);

        let older = sample_session("/repo/a", "Older active", 1000);
        let newest = sample_session("/repo/b", "Newest active", 5000);
        let middle = sample_session("", "Scratch session", 3000);
        let fourth = sample_session("/repo/c", "Fourth active", 500);

        let sessions = vec![
            draft,
            archived,
            child,
            archived_proj,
            older,
            newest,
            middle,
            fourth,
        ];
        let archived_projects = vec![archived_project("/repo/old")];

        assert_eq!(
            pickup_sessions(&sessions, &archived_projects, false, 3),
            vec![5, 6, 4]
        );
        assert_eq!(
            pickup_sessions(&sessions, &archived_projects, false, 2),
            vec![5, 6]
        );
        assert!(pickup_sessions(&sessions, &archived_projects, false, 0).is_empty());
    }

    #[test]
    fn pickup_preserves_demo_order_until_a_dated_row_and_breaks_ties_by_index() {
        let mut sessions: Vec<_> = (1..=6)
            .map(|n| {
                let mut s = sample_session("/repo", "Chat", n);
                s.host_info.updated_at = None;
                s.started_at = Some(OffsetDateTime::from_unix_timestamp(n).unwrap());
                s
            })
            .collect();
        assert_eq!(pickup_sessions(&sessions, &[], true, 3), [0, 1, 2]);
        assert_eq!(pickup_sessions(&sessions, &[], false, 3), [5, 4, 3]);
        sessions[5].host_info.updated_at = Some(4_000);
        assert_eq!(pickup_sessions(&sessions, &[], true, 3), [4, 3, 5]);
    }

    #[test]
    fn pickup_state_prioritizes_approval_then_working_failed_signin_finished() {
        let mut s = sample_session("/repo/a", "Chat", 1000);
        assert_eq!(pickup_state(&s), PickupState::Finished);

        s.host_info.status = Some(Status::AuthRequired);
        assert_eq!(pickup_state(&s), PickupState::SignIn);

        s.host_info.status = Some(Status::Failed);
        assert_eq!(pickup_state(&s), PickupState::Failed);

        s.running = true;
        assert_eq!(pickup_state(&s), PickupState::Working);

        s.live.permissions = 1;
        assert_eq!(pickup_state(&s), PickupState::Waiting);
    }

    #[test]
    fn recent_live_artifacts_excludes_deleted_and_archived_projects_and_sorts() {
        let items = vec![
            sample_artifact("a-old", Some("/repo/active"), 100, None),
            sample_artifact("b-del", Some("/repo/active"), 900, Some(950)),
            sample_artifact("c-arch", Some("/repo/archived/"), 800, None),
            sample_artifact("d-top", None, 700, None),
            sample_artifact("e-mid", Some("/repo/active"), 500, None),
            sample_artifact("f-low", Some("/repo/active"), 50, None),
        ];
        let archived = vec![archived_project("/repo/archived")];

        let picked = recent_live_artifacts(&items, &archived, 3);
        let ids: Vec<&str> = picked.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["d-top", "e-mid", "a-old"]);
    }

    #[test]
    fn path_basename_handles_windows_and_posix_separators() {
        assert_eq!(path_basename("/Users/dev/Kettu/"), "Kettu");
        assert_eq!(path_basename(r"E:\code\Kettu\"), "Kettu");
        assert_eq!(path_basename("single"), "single");
        assert!(same_project_path("/repo/a/", "/repo/a"));
        #[cfg(target_os = "windows")]
        assert!(same_project_path(r"E:\Code\Kettu\", r"e:\code\kettu"));
    }
}
