//! A foreground notification is short-lived and belongs to the current host.
//! Store navigation keys only. Neither host-supplied titles nor request text
//! are accepted as copy, and opening a notification never answers a request.
use super::*;
use crate::{
    actions::DetailStatus,
    ui::{col, icon, row},
};
use gpui::{Div, FontWeight, Role, Task, div, prelude::*, px};
use std::{
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};

const LIFETIME: Duration = Duration::from_secs(6);
static NEXT_NOTICE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Route {
    Session { index: usize, key: String },
    Task(String),
}

impl Route {
    fn available(&self, app: &Workbench) -> bool {
        if app.is_remote_workspace() || app.live.is_none() {
            return false;
        }
        match self {
            Self::Session { index, key } => {
                session_matches(&app.sessions, *index, key) && !app.session_in_view(*index)
            }
            Self::Task(key) => {
                app.live_tasks_history_status(key) == DetailStatus::Available
                    && !(app.page == Page::Overview
                        && app.live_tasks.visible
                        && app.live_tasks_history_detail_id() == Some(key.as_str()))
            }
        }
    }
}

fn session_matches(sessions: &[Session], index: usize, key: &str) -> bool {
    sessions
        .get(index)
        .is_some_and(|s| s.session_available() && s.live.session_key() == Some(key))
}

#[derive(Default)]
pub(super) struct Merged {
    entries: VecDeque<(Route, Attention, bool)>,
    expires: Option<Instant>,
    serial: u64,
    _timer: Option<Task<()>>,
}

impl Merged {
    fn current(&self, now: Instant) -> bool {
        self.expires.is_some_and(|end| now < end)
    }

    fn push(&mut self, route: Route, kind: Attention, is_reminder: bool, now: Instant) -> u64 {
        if !self.current(now) {
            self.entries.clear();
        }
        self.entries.retain(|(previous, _, _)| route != *previous);
        self.entries.push_front((route, kind, is_reminder));
        self.expires = Some(now + LIFETIME);
        // A click or timer queued by an old host must not consume the new host's toast.
        self.serial = NEXT_NOTICE.fetch_add(1, Ordering::Relaxed);
        self.serial
    }

    fn visible(
        &self,
        now: Instant,
        remote: bool,
        mut eligible: impl FnMut(&Route, Attention, bool) -> bool,
    ) -> Option<Visible<'_>> {
        if remote || !self.current(now) {
            return None;
        }
        let mut entries = self
            .entries
            .iter()
            .filter(|(route, kind, is_reminder)| eligible(route, *kind, *is_reminder));
        let (latest, first, first_reminder) = entries.next()?;
        let mut content = Visible {
            latest,
            first: *first,
            first_reminder: *first_reminder,
            total: 0,
            finished: true,
            warning: false,
        };
        for (kind, is_reminder) in std::iter::once((*first, *first_reminder))
            .chain(entries.map(|(_, kind, is_reminder)| (*kind, *is_reminder)))
        {
            content.total += 1;
            content.finished &= !is_reminder
                && matches!(
                    kind,
                    Attention::TurnEnded | Attention::RoutineEnded | Attention::TaskEnded
                );
            content.warning |= kind == Attention::Error;
        }
        Some(content)
    }
}

struct Visible<'a> {
    latest: &'a Route,
    first: Attention,
    first_reminder: bool,
    total: usize,
    finished: bool,
    warning: bool,
}

impl Visible<'_> {
    fn title(&self, zh: bool) -> String {
        let n = self.total;
        match (n, self.first_reminder, self.finished, zh) {
            (1, true, _, false) => "Session reminder".to_owned(),
            (1, true, _, true) => "会话提醒".to_owned(),
            (1, false, _, _) => APP_IDENTITY_NAME.to_owned(),
            (_, _, true, false) => format!("{n} sessions finished"),
            (_, _, true, true) => format!("{n} 个会话已结束"),
            (_, _, false, false) => format!("{n} sessions need a look"),
            (_, _, false, true) => format!("{n} 个会话需要你看一下"),
        }
    }
}

impl Workbench {
    fn foreground_notices_mut(&mut self) -> Option<&mut Merged> {
        self.host
            .as_mut()
            .map(|h| &mut h.notifications.other_targets.foreground)
    }

    pub(crate) fn clear_foreground_notice(&mut self) {
        if let Some(notices) = self.foreground_notices_mut() {
            *notices = Merged::default();
        }
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn capture_foreground_notice(&mut self, key: &str, cx: &mut Context<Self>) -> usize {
        // The in-memory service fixture may exercise the in-app route only.
        // It never enables system notifications or invokes audio playback.
        assert!(!self.system_notifications_available());
        let index = self
            .sessions
            .iter()
            .position(|s| s.live.session_key() == Some(key))
            .expect("the notification target must belong to the fixture catalog");
        let kind = if self.sessions[index].waiting {
            Kind::Permission
        } else {
            Kind::TurnDone
        };
        self.foreground_session_notice(index, key, kind, cx);
        self.foreground_notices_mut().unwrap().entries.len()
    }

    pub(in crate::host::notifications) fn foreground_session_notice(
        &mut self,
        index: usize,
        key: &str,
        kind: Kind,
        cx: &mut Context<Self>,
    ) {
        let kind = match kind {
            Kind::Permission => Attention::Permission,
            Kind::TurnDone => Attention::TurnEnded,
            Kind::Failure => Attention::Error,
        };
        self.foreground_attention(kind, false, Some((index, key)), None, None, cx)
    }

    pub(super) fn foreground_attention(
        &mut self,
        kind: Attention,
        is_reminder: bool,
        session: Option<(usize, &str)>,
        task: Option<&str>,
        related_session: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let route = match kind {
            Attention::PlanLimit | Attention::RoutinePaused => return,
            Attention::TaskNeedsYou | Attention::TaskEnded => {
                if related_session.is_some_and(|key| {
                    self.sessions.iter().enumerate().any(|(index, s)| {
                        self.session_in_view(index) && s.live.session_key() == Some(key)
                    })
                }) {
                    return;
                }
                let Some(key) = task else { return };
                Route::Task(key.to_owned())
            }
            _ => {
                let Some((index, key)) = session else { return };
                Route::Session {
                    index,
                    key: key.to_owned(),
                }
            }
        };
        if !self.settings.notification_island
            || !route.available(self)
            || !kind.allowed_for_event(is_reminder, &self.settings)
        {
            return;
        }
        self.toast = None;
        self.toast_timer = None;
        let Some(notices) = self.foreground_notices_mut() else {
            return;
        };
        let serial = notices.push(route, kind, is_reminder, Instant::now());
        notices._timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(LIFETIME).await;
            let _ = view.update(cx, |app, cx| {
                if app
                    .foreground_notices_mut()
                    .is_some_and(|n| n.serial == serial)
                {
                    app.clear_foreground_notice();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn dismiss_foreground_notice(&mut self, serial: u64, cx: &mut Context<Self>) -> bool {
        let Some(notices) = self.foreground_notices_mut() else {
            return false;
        };
        if notices.serial != serial {
            return false;
        }
        let current = notices.current(Instant::now());
        self.clear_foreground_notice();
        cx.notify();
        current
    }

    fn open_foreground_notice(
        &mut self,
        serial: u64,
        route: &Route,
        kind: Attention,
        is_reminder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dismiss_foreground_notice(serial, cx)
            || !route.available(self)
            || !kind.allowed_for_event(is_reminder, &self.settings)
        {
            return;
        }
        // Use the regular navigation path to preserve draft, history, worktree
        // and focus. A session index alone is never a valid identity.
        match route {
            Route::Session { index, .. } => self.open_session(*index, window, cx),
            Route::Task(key) => self.open_live_tasks(Some(key.clone()), window, cx),
        }
    }

    pub(crate) fn render_foreground_notice(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.settings.notification_island || self.is_remote_workspace() {
            return None;
        }
        let card_width = (width - 48.).clamp(160., 360.);
        let plugin_lines = self.collect_island_plugin_lines();
        let notice_entry = self.host.as_ref().and_then(|host| {
            let notices = &host.notifications.other_targets.foreground;
            let content = notices.visible(Instant::now(), false, |route, kind, is_reminder| {
                route.available(self) && kind.allowed_for_event(is_reminder, &self.settings)
            })?;
            Some((notices.serial, content))
        });

        if notice_entry.is_none() && plugin_lines.is_empty() {
            return None;
        }

        let t = self.theme;
        let mut motion_theme = t;
        motion_theme.reduce_motion = !self.settings.allows_motion(cx.active_window().is_some());

        let notice_card = notice_entry.map(|(serial, content)| {
            let target = content.latest.clone();
            let kind = content.first;
            let is_reminder = content.first_reminder;
            let title = content.title(t.zh);
            let body = kind.body_for_event(None, is_reminder, t.zh);
            let open_label = t.tr("Open", "打开");
            let open = crate::ui::test_target(row(), "foreground-notice-open")
                .id("foreground-notice-open")
                .role(Role::Button)
                .aria_label(open_label)
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .flex_shrink_0()
                .h(px(26.))
                .px(px(9.))
                .rounded(px(7.))
                .justify_center()
                .bg(t.c("bg-subtle"))
                .hover(|s| s.bg(t.c("bg-selected")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
                .child(open_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_foreground_notice(serial, &target, kind, is_reminder, window, cx);
                }));
            let dismiss = crate::ui::test_target(row(), "foreground-notice-close")
                .id("foreground-notice-close")
                .role(Role::Button)
                .aria_label(t.tr("Close", "关闭"))
                .absolute()
                .right(px(-7.))
                .top(px(-7.))
                .size(px(18.))
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .shadow_sm()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("bg-selected")))
                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                .child(icon("Cancel01Icon", 12., t.c("text-tertiary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dismiss_foreground_notice(serial, cx);
                }));

            let card = row()
                .id("foreground-notice")
                .role(Role::Alert)
                .aria_label(format!("{title}. {body}"))
                .relative()
                .occlude()
                .w(px(card_width))
                .pl(px(12.))
                .pr(px(16.))
                .py(px(11.))
                .gap(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .shadow_md()
                .when(content.warning, |el| {
                    el.child(icon("AlertCircleIcon", 15., t.c("warning")))
                })
                .when(!content.warning && is_reminder, |el| {
                    el.child(icon("Clock01Icon", 15., t.c("attention-dot")))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .line_height(px(18.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            div()
                                .line_height(px(17.))
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("text-secondary"))
                                .child(body),
                        ),
                )
                .child(open)
                .child(dismiss);

            crate::ui::motion::enter(
                card,
                ("foreground-notice-enter", serial as usize),
                (0., 8.),
                180,
                motion_theme,
            )
        });

        let mut stack = col().gap(px(6.)).items_center();
        if let Some(card) = notice_card {
            stack = stack.child(card);
        }
        if !plugin_lines.is_empty() {
            stack = stack.child(self.render_island_plugin_lines(plugin_lines, card_width, cx));
        }

        Some(
            row()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(32.))
                .justify_center()
                .child(stack),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(index: usize, key: &str) -> Route {
        Route::Session {
            index,
            key: key.to_owned(),
        }
    }

    #[test]
    fn foreground_replaces_same_route_and_opens_the_newest_current_item() {
        let now = Instant::now();
        let mut notices = Merged::default();
        let first = session(0, "same-id");
        let task = Route::Task("same-id".into());
        let prev = notices.push(first.clone(), Attention::Error, false, now);
        let next = notices.push(task.clone(), Attention::TaskEnded, false, now);
        assert_ne!(prev, next);
        let visible = notices.visible(now, false, |_, _, _| true).unwrap();
        assert_eq!(visible.latest, &task);
        assert!(visible.warning);
        assert_eq!(visible.title(false), "2 sessions need a look");
        notices.push(first.clone(), Attention::TurnEnded, false, now);
        let visible = notices.visible(now, false, |_, _, _| true).unwrap();
        assert_eq!(visible.latest, &first);
        assert_eq!(visible.total, 2);
        assert!(!visible.warning);
        assert_eq!(visible.title(true), "2 个会话已结束");
        // A category disabled after delivery or a removed document cannot be followed.
        let visible = notices
            .visible(now, false, |_, kind, _| kind != Attention::TurnEnded)
            .unwrap();
        assert_eq!(visible.latest, &task);
        assert_eq!(visible.total, 1);

        // Reminder notices render reminder-specific titles and count as needing attention.
        let mut reminder_notices = Merged::default();
        reminder_notices.push(first.clone(), Attention::TurnEnded, true, now);
        let rem_vis = reminder_notices
            .visible(now, false, |_, _, _| true)
            .unwrap();
        assert!(rem_vis.first_reminder);
        assert!(!rem_vis.finished);
        assert_eq!(rem_vis.title(false), "Session reminder");
        assert_eq!(rem_vis.title(true), "会话提醒");
    }

    #[test]
    fn notices_expire_across_connections_and_do_not_cross_into_remote_windows() {
        let now = Instant::now();
        let mut notices = Merged::default();
        let previous = notices.push(session(0, "s"), Attention::Error, false, now);
        assert!(notices.visible(now, true, |_, _, _| true).is_none());
        assert!(
            notices
                .visible(now + LIFETIME, false, |_, _, _| true)
                .is_none()
        );
        notices.push(
            session(1, "new"),
            Attention::Permission,
            false,
            now + LIFETIME,
        );
        let active = notices
            .visible(now + LIFETIME, false, |_, _, _| true)
            .unwrap();
        assert_eq!(active.total, 1);
        assert!(!active.warning);
        let mut reconnected = Merged::default();
        let fresh = reconnected.push(session(0, "s"), Attention::Error, false, now);
        assert_ne!(previous, fresh);
        assert_ne!(notices.serial, fresh);
    }

    #[test]
    fn foreground_links_preserve_worktree_identity_and_reject_archived_or_reused_slots() {
        let mut main = Session::new("/repo".into(), "Main", "CodexMark", Vec::new());
        main.live.bind_test_hierarchy("main", None, false);
        let mut task = Session::new("/repo".into(), "Worktree", "CodexMark", Vec::new());
        task.live.bind_test_hierarchy("task", None, false);
        task.worktree = Some(crate::composer::worktree::SessionWorktree {
            branch: "kettu/task".into(),
            path: "/worktrees/feature".into(),
            cwd: Some("/worktrees/feature/src".into()),
            base: "main".into(),
            state: "ready".into(),
        });
        let mut sessions = vec![main, task];
        assert!(session_matches(&sessions, 1, "task"));
        assert_eq!(
            sessions[1].workspace_folder(),
            Some("/worktrees/feature/src")
        );
        assert!(!session_matches(&sessions, 0, "task"));
        sessions[1].archived = true;
        assert!(!session_matches(&sessions, 1, "task"));
        sessions[1].archived = false;
        sessions[1].live.bind_test_hierarchy("reused", None, false);
        assert!(!session_matches(&sessions, 1, "task"));
        assert!(!session_matches(&sessions, 2, "task"));
    }
}
