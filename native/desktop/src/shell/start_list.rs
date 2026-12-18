//! Start list rendered below the composer on a blank new-session screen.
//! Follows `settings.new_session_list` (recent sessions, recent artifacts, or off),
//! hides while the user has pending draft input/attachments or when vertical space
//! is too tight for the composer, and keeps live data isolated from demo fallbacks.

use std::cmp::Reverse;

use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use time::OffsetDateTime;

use crate::{
    Page, Session, Workbench,
    artifacts_live::{ArtifactSummary, artifact_error_label, format_relative_time},
    host::live::Status,
    sidebar::{agent_mark_color, projects::ArchivedProject},
    ui::{Theme, col, icon, row},
};

const MAX_START_ROWS: usize = 3;
/// Vertical room reserved for the greeting, composer, and bottom tray so short
/// windows never squeeze the composer or its branch/mode controls.
const GREETING_AND_COMPOSER_RESERVE: f32 = 285.;
const LIST_CHROME_HEIGHT: f32 = 42.;
const LIST_ROW_HEIGHT: f32 = 36.;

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

pub(super) fn row_limit_for_height(stage_height: f32, top_inset: f32) -> usize {
    let remaining = stage_height - top_inset - GREETING_AND_COMPOSER_RESERVE - LIST_CHROME_HEIGHT;
    if remaining < LIST_ROW_HEIGHT {
        return 0;
    }
    ((remaining / LIST_ROW_HEIGHT).floor() as usize).min(MAX_START_ROWS)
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

pub(super) fn pickup_sessions(
    sessions: &[Session],
    archived_projects: &[ArchivedProject],
    demo: bool,
    max_rows: usize,
) -> Vec<usize> {
    if max_rows == 0 {
        return Vec::new();
    }
    let mut ids: Vec<usize> = sessions
        .iter()
        .enumerate()
        .filter_map(|(ix, session)| {
            if !session.session_available() || session.is_draft() {
                return None;
            }
            if !session.live.can_pin() || session.live.parent_key().is_some() {
                return None;
            }
            if !session.live.is_scratch()
                && is_archived_project(&session.project, archived_projects)
            {
                return None;
            }
            Some(ix)
        })
        .collect();

    if !demo
        || ids
            .iter()
            .any(|&ix| sessions[ix].host_info.updated_at.is_some())
    {
        ids.sort_by_key(|&ix| (Reverse(session_updated_ms(&sessions[ix])), ix));
    }
    ids.truncate(max_rows);
    ids
}

pub(super) fn recent_live_artifacts<'a>(
    items: &'a [ArtifactSummary],
    archived_projects: &[ArchivedProject],
    max_rows: usize,
) -> Vec<&'a ArtifactSummary> {
    if max_rows == 0 {
        return Vec::new();
    }
    let mut out: Vec<&ArtifactSummary> = items
        .iter()
        .filter(|item| {
            if item.deleted_at.is_some() {
                return false;
            }
            if let Some(project) = item.project.as_deref()
                && is_archived_project(project, archived_projects)
            {
                return false;
            }
            true
        })
        .collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(max_rows);
    out
}

impl Workbench {
    pub(super) fn render_start_list(
        &mut self,
        column: f32,
        stage_height: f32,
        top_inset: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mode = StartListMode::from_setting(self.settings.new_session_list);
        if mode == StartListMode::Off {
            return None;
        }
        if self.composer.has_pending_input(cx) {
            return None;
        }
        let max_rows = row_limit_for_height(stage_height, top_inset);
        if max_rows == 0 {
            return None;
        }
        let content = match mode {
            StartListMode::Sessions => self.render_pickup_sessions(column, max_rows, cx)?,
            StartListMode::Artifacts => self.render_recent_artifacts(column, max_rows, cx)?,
            StartListMode::Off => return None,
        };
        Some(
            col()
                .w(px(column))
                .flex_shrink_1()
                .min_h_0()
                .overflow_hidden()
                .child(content)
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
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let archived_projects = &self.sidebar.projects.meta.archived_projects;
        let ids = pickup_sessions(&self.sessions, archived_projects, self.demo, max_rows);
        if ids.is_empty() {
            return None;
        }
        let t = self.theme;
        let narrow = column < 440.;
        let now = now_ms();
        let heading = t.tr("Pick up where you left off", "接着上次继续");

        let mut list_col = col().w_full().min_w_0().gap(px(2.)).child(
            row()
                .w_full()
                .min_w_0()
                .h(px(24.))
                .px(px(10.))
                .mb(px(2.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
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
                state,
                session_updated_ms(session),
                now,
                self.demo && session.host_info.updated_at.is_none(),
                t,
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
                row()
                    .id(("start-list-session", session_ix))
                    .role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .w_full()
                    .min_w_0()
                    .h(px(34.))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .active(|s| s.bg(t.c("shell-select")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(session_ix, window, cx);
                    }))
                    .child(div().flex_none().child(icon(mark, 15., mark_color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .when_some(status_el, |el, badge| el.child(badge))
                    .when(!narrow, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .max_w(px(140.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(t.c("text-tertiary"))
                                .child(project_label),
                        )
                    }),
            );
        }

        Some(list_col)
    }

    fn render_recent_artifacts(
        &mut self,
        column: f32,
        max_rows: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let narrow = column < 440.;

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
                            .child(render_artifacts_header(false, t, cx))
                            .child(
                                row()
                                    .id("start-list-artifacts-error")
                                    .role(gpui::Role::Alert)
                                    .w_full()
                                    .min_w_0()
                                    .min_h(px(34.))
                                    .px(px(10.))
                                    .gap(px(10.))
                                    .rounded(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(t.c("danger"))
                                            .child(message),
                                    )
                                    .child(
                                        row()
                                            .id("start-list-artifacts-retry")
                                            .role(gpui::Role::Button)
                                            .aria_label(retry)
                                            .h(px(24.))
                                            .px(px(9.))
                                            .rounded(px(6.))
                                            .flex_shrink_0()
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .bg(t.c("bg-surface"))
                                            .cursor_pointer()
                                            .focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .active(|s| s.bg(t.c("bg-selected")))
                                            .text_size(px(12.))
                                            .text_color(t.c("text-primary"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.request_live_artifacts_list(cx);
                                                this.composer.focus(window, cx);
                                            }))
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
                            .child(render_artifacts_header(false, t, cx))
                            .child(
                                row()
                                    .id("start-list-artifacts-loading")
                                    .role(gpui::Role::Status)
                                    .w_full()
                                    .min_w_0()
                                    .h(px(34.))
                                    .px(px(10.))
                                    .gap(px(8.))
                                    .text_size(px(12.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(icon("Clock01Icon", 13., t.c("text-tertiary")))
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
                .child(render_artifacts_header(true, t, cx));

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
                    row()
                        .id(("start-list-artifact", ix))
                        .role(gpui::Role::Button)
                        .aria_label(title.clone())
                        .w_full()
                        .min_w_0()
                        .h(px(34.))
                        .px(px(10.))
                        .gap(px(10.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .active(|s| s.bg(t.c("shell-select")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_start_list_live_artifact(id.clone(), window, cx);
                        }))
                        .child(
                            div()
                                .flex_none()
                                .child(icon(item.kind.icon_name(), 15., fg)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(t.c("text-tertiary"))
                                .child(ago),
                        )
                        .when(!narrow, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .max_w(px(140.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(project_label),
                            )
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
            .child(render_artifacts_header(true, t, cx));

        for (ix, item) in demo_items.into_iter().take(max_rows).enumerate() {
            let title: SharedString = item.title.into();
            list_col = list_col.child(
                row()
                    .id(("start-list-demo-artifact", ix))
                    .role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .w_full()
                    .min_w_0()
                    .h(px(34.))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .active(|s| s.bg(t.c("shell-select")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate(Page::Artifacts, window, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .child(icon(item.icon, 15., t.c("text-secondary"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(item.version),
                    ),
            );
        }

        Some(list_col)
    }

    fn has_unsaved_start_list_artifact_draft(&self, target_id: &str, cx: &Context<Self>) -> bool {
        if self.live_artifacts.selected_id.as_deref() == Some(target_id) {
            return false;
        }
        let renaming_dirty = self
            .live_artifacts
            .renaming
            .as_ref()
            .is_some_and(|r| r.input.read(cx).value().trim() != r.original.trim());
        let comment_dirty = self
            .live_artifacts
            .new_comment
            .as_ref()
            .is_some_and(|c| !c.input.read(cx).value().trim().is_empty());
        let reply_dirty = self
            .live_artifacts
            .reply_input
            .as_ref()
            .is_some_and(|inp| !inp.read(cx).value().trim().is_empty());
        renaming_dirty || comment_dirty || reply_dirty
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
        if self.has_unsaved_start_list_artifact_draft(&artifact_id, cx) {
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
            self.live_artifacts.kind_filter = None;
            self.live_artifacts.project_filter = None;
            self.live_artifacts.trash_open = false;
            if !self.has_unsaved_start_list_artifact_draft("", cx) {
                self.live_artifacts.selected_id = None;
            }
        }
        self.navigate(Page::Artifacts, window, cx);
    }
}

fn render_artifacts_header(show_view_all: bool, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let heading = t.tr("Recent artifacts", "最近的产物");
    let view_all = t.tr("View all", "查看全部");
    row()
        .w_full()
        .min_w_0()
        .h(px(24.))
        .px(px(10.))
        .mb(px(2.))
        .justify_between()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(heading),
        )
        .when(show_view_all, |el| {
            el.child(
                row()
                    .id("start-list-artifacts-all")
                    .role(gpui::Role::Button)
                    .aria_label(view_all)
                    .h(px(22.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("text-primary")))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_all_artifacts_from_start_list(window, cx);
                    }))
                    .child(view_all),
            )
        })
}

fn render_pickup_status(
    state: PickupState,
    updated_ms: Option<i64>,
    now_ms: i64,
    hide_demo_time: bool,
    t: Theme,
) -> Option<Div> {
    match state {
        PickupState::Waiting => Some(
            row()
                .flex_none()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(t.c("warning"))
                .child(div().size(px(6.)).rounded_full().bg(t.c("warning")))
                .child(t.tr("Waiting for approval", "等待授权")),
        ),
        PickupState::Working => Some(
            row()
                .flex_none()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(t.c("control-on"))
                .child(div().size(px(6.)).rounded_full().bg(t.c("control-on")))
                .child(t.tr("Working", "处理中")),
        ),
        PickupState::Failed => Some(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(t.c("danger"))
                .child(t.tr("Failed", "失败")),
        ),
        PickupState::SignIn => Some(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(t.c("warning"))
                .child(t.tr("Sign in required", "需要登录")),
        ),
        PickupState::Finished => {
            if hide_demo_time {
                return None;
            }
            let at = updated_ms?;
            Some(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(format_relative_time(at, now_ms, t)),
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
    fn start_list_mode_maps_all_three_settings_values() {
        assert_eq!(StartListMode::from_setting(0), StartListMode::Sessions);
        assert_eq!(StartListMode::from_setting(1), StartListMode::Artifacts);
        assert_eq!(StartListMode::from_setting(2), StartListMode::Off);
        assert_eq!(StartListMode::from_setting(99), StartListMode::Off);
    }

    #[test]
    fn row_limit_hides_on_short_windows_and_caps_at_three() {
        assert_eq!(row_limit_for_height(380., 76.), 0);
        assert_eq!(row_limit_for_height(420., 84.), 0);
        assert_eq!(row_limit_for_height(480., 96.), 1);
        assert_eq!(row_limit_for_height(540., 110.), 2);
        assert_eq!(row_limit_for_height(720., 150.), 3);
        assert_eq!(row_limit_for_height(1200., 256.), 3);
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
