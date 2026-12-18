//! Local desktop notifications for live background session events.
//!
//! Pure state tracking and delivery decisions live separately from GPUI
//! platform calls so automated tests never emit real OS notifications.
use super::{RemoteSession, live};
use crate::{Page, Session, Workbench, settings::Settings};
use gpui::{App, Context, SharedString, SystemNotification, Window};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

const APP_IDENTITY_ID: &str = "sh.kettu.gpui";
const APP_IDENTITY_NAME: &str = "Kettu";
const TEST_NOTIFICATION_TAG: &str = "kettu.test";
const SESSION_TAG_PREFIX: &str = "kettu.session.";
const MUTED_SOUND_PRESET: usize = 5;
const MAX_SEEN_PENDING_PER_SESSION: usize = 256;

static APP_IDENTITY_READY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Permission,
    TurnDone,
    Failure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Preferences {
    permission: bool,
    turn_done: bool,
    failure: bool,
    sound: bool,
    sound_always: bool,
    sound_muted: bool,
}

impl Preferences {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            permission: settings.notify_permission,
            turn_done: settings.notify_turn_done,
            failure: settings.notify_failure,
            sound: settings.notify_sound,
            sound_always: settings.notify_sound_always,
            sound_muted: settings.notify_sound_preset >= MUTED_SOUND_PRESET,
        }
    }

    fn allows(self, kind: Kind) -> bool {
        match kind {
            Kind::Permission => self.permission,
            Kind::TurnDone => self.turn_done,
            Kind::Failure => self.failure,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Delivery {
    system_notification: bool,
    request_attention: bool,
    in_app_notice: bool,
    play_sound: bool,
}

/// Decides how an eligible live event should be presented given user
/// preferences, window focus and whether the session is currently on screen.
fn plan_delivery(
    kind: Kind,
    prefs: Preferences,
    window_active: bool,
    session_visible: bool,
) -> Option<Delivery> {
    if !prefs.allows(kind) {
        return None;
    }
    if window_active && session_visible {
        return None;
    }
    if !window_active {
        return Some(Delivery {
            system_notification: true,
            request_attention: true,
            in_app_notice: false,
            play_sound: prefs.sound && !prefs.sound_muted,
        });
    }
    Some(Delivery {
        system_notification: false,
        request_attention: false,
        in_app_notice: true,
        play_sound: prefs.sound && prefs.sound_always && !prefs.sound_muted,
    })
}

/// Generic localized copy without session titles, paths, prompts or secrets.
fn copy(kind: Kind, zh: bool) -> (&'static str, &'static str) {
    match (kind, zh) {
        (Kind::Permission, false) => ("Kettu", "An agent is waiting for your approval."),
        (Kind::Permission, true) => ("Kettu", "智能体正在等待你的授权。"),
        (Kind::TurnDone, false) => ("Kettu", "A background session finished its turn."),
        (Kind::TurnDone, true) => ("Kettu", "后台会话已完成本轮回复。"),
        (Kind::Failure, false) => ("Kettu", "A session stopped with an error."),
        (Kind::Failure, true) => ("Kettu", "会话运行出错并已停止。"),
    }
}

fn test_copy(zh: bool) -> (&'static str, &'static str) {
    if zh {
        ("Kettu", "来自 Kettu 的系统测试通知。")
    } else {
        ("Kettu", "Test notification from Kettu.")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SessionSnapshot {
    running: bool,
    waiting: bool,
    permissions: usize,
    status: Option<live::Status>,
    available: bool,
}

impl SessionSnapshot {
    fn from_session(session: &Session) -> Self {
        Self {
            running: session.running,
            waiting: session.waiting,
            permissions: session.live.permissions,
            status: session.host_info.status,
            available: session.session_available(),
        }
    }
}

#[derive(Default)]
struct SessionRecord {
    snapshot: SessionSnapshot,
    seen_pending: Vec<String>,
    suppress_next_turn_done: bool,
}

impl SessionRecord {
    fn record_pending(&mut self, pending_keys: &[String]) -> bool {
        let mut saw_new = false;
        for key in pending_keys {
            if !self.seen_pending.iter().any(|seen| seen == key) {
                saw_new = true;
                self.seen_pending.push(key.clone());
            }
        }
        if self.seen_pending.len() > MAX_SEEN_PENDING_PER_SESSION {
            // Retain currently active entries first, then keep the most recent history.
            let active: HashSet<&str> = pending_keys.iter().map(String::as_str).collect();
            let overflow = self.seen_pending.len() - MAX_SEEN_PENDING_PER_SESSION;
            let mut removed = 0usize;
            self.seen_pending.retain(|entry| {
                if removed < overflow && !active.contains(entry.as_str()) {
                    removed += 1;
                    false
                } else {
                    true
                }
            });
            if self.seen_pending.len() > MAX_SEEN_PENDING_PER_SESSION {
                let extra = self.seen_pending.len() - MAX_SEEN_PENDING_PER_SESSION;
                self.seen_pending.drain(..extra);
            }
        }
        saw_new
    }
}

pub(super) struct Tracker {
    allow_os: bool,
    sessions: HashMap<String, SessionRecord>,
    posted_tags: HashMap<usize, String>,
}

impl Tracker {
    pub(super) fn enabled() -> Self {
        Self {
            allow_os: true,
            sessions: HashMap::new(),
            posted_tags: HashMap::new(),
        }
    }

    pub(super) fn disabled() -> Self {
        Self {
            allow_os: false,
            sessions: HashMap::new(),
            posted_tags: HashMap::new(),
        }
    }

    fn is_enabled(&self) -> bool {
        self.allow_os
    }

    fn seed_catalog<'a>(&mut self, entries: impl IntoIterator<Item = (&'a str, SessionSnapshot)>) {
        let mut present = HashSet::new();
        for (key, snapshot) in entries {
            present.insert(key.to_owned());
            self.seed_session(key, snapshot, &[]);
        }
        self.sessions.retain(|key, _| present.contains(key));
        self.posted_tags.retain(|_, key| present.contains(key));
    }

    fn seed_session(&mut self, key: &str, snapshot: SessionSnapshot, pending_keys: &[String]) {
        let record = self.sessions.entry(key.to_owned()).or_default();
        record.snapshot = snapshot;
        if !snapshot.running {
            record.suppress_next_turn_done = false;
        }
        let _ = record.record_pending(pending_keys);
    }

    pub(super) fn mark_cancelled(&mut self, key: &str) {
        if let Some(record) = self.sessions.get_mut(key)
            && record.snapshot.running
        {
            record.suppress_next_turn_done = true;
        }
    }

    fn observe_thread_delta(
        &mut self,
        key: &str,
        next: SessionSnapshot,
        pending_keys: &[String],
    ) -> Option<Kind> {
        let Some(record) = self.sessions.get_mut(key) else {
            self.seed_session(key, next, pending_keys);
            return None;
        };
        let prev = record.snapshot;
        let saw_new_pending = record.record_pending(pending_keys);
        if !prev.running && next.running {
            record.suppress_next_turn_done = false;
        }
        if !next.available {
            record.snapshot = next;
            record.suppress_next_turn_done = false;
            return None;
        }
        let event = if saw_new_pending {
            Some(Kind::Permission)
        } else if !is_error_status(prev.status) && is_error_status(next.status) {
            record.suppress_next_turn_done = false;
            Some(Kind::Failure)
        } else if prev.running && !next.running && !next.waiting && !is_error_status(next.status) {
            if record.suppress_next_turn_done {
                record.suppress_next_turn_done = false;
                None
            } else {
                Some(Kind::TurnDone)
            }
        } else {
            None
        };
        record.snapshot = next;
        event
    }

    fn observe_summary(&mut self, key: &str, next: SessionSnapshot) -> Option<Kind> {
        let Some(record) = self.sessions.get_mut(key) else {
            self.seed_session(key, next, &[]);
            return None;
        };
        let prev = record.snapshot;
        if !prev.running && next.running {
            record.suppress_next_turn_done = false;
        }
        if !next.available {
            record.snapshot = next;
            record.suppress_next_turn_done = false;
            return None;
        }
        let event = if next.permissions > prev.permissions
            || (!prev.waiting && next.waiting && next.permissions > 0)
        {
            Some(Kind::Permission)
        } else if !is_error_status(prev.status) && is_error_status(next.status) {
            record.suppress_next_turn_done = false;
            Some(Kind::Failure)
        } else if prev.running
            && !next.running
            && !next.waiting
            && matches!(
                next.status,
                Some(live::Status::Ready | live::Status::Closed)
            )
        {
            if record.suppress_next_turn_done {
                record.suppress_next_turn_done = false;
                None
            } else {
                Some(Kind::TurnDone)
            }
        } else {
            None
        };
        record.snapshot = next;
        event
    }

    fn record_posted(&mut self, id: usize, key: &str) -> String {
        self.posted_tags.insert(id, key.to_owned());
        session_tag(id)
    }

    fn take_posted(&mut self, id: usize) -> Option<String> {
        self.posted_tags.remove(&id).map(|_| session_tag(id))
    }

    fn resolve_target(&self, tag: &str) -> Option<(usize, &str)> {
        let id = parse_session_tag(tag)?;
        let key = self.posted_tags.get(&id)?;
        Some((id, key.as_str()))
    }
}

fn is_error_status(status: Option<live::Status>) -> bool {
    matches!(
        status,
        Some(live::Status::Failed | live::Status::AuthRequired)
    )
}

fn session_tag(id: usize) -> String {
    format!("{SESSION_TAG_PREFIX}{id}")
}

fn parse_session_tag(tag: &str) -> Option<usize> {
    tag.strip_prefix(SESSION_TAG_PREFIX)?.parse().ok()
}

pub(super) fn pending_keys(state: &RemoteSession) -> Vec<String> {
    state
        .permissions
        .iter()
        .filter(|(_, entry)| !state.answering.contains_key(*entry))
        .map(|(index, entry)| {
            if let Some(request) = state
                .reviews
                .get(index)
                .and_then(|review| review.request.as_deref())
                .filter(|request| !request.is_empty())
            {
                format!("{entry}\0{request}")
            } else {
                entry.clone()
            }
        })
        .collect()
}

fn ensure_app_identity(cx: &App) {
    if !APP_IDENTITY_READY.swap(true, Ordering::AcqRel) {
        cx.set_app_identity(APP_IDENTITY_ID, APP_IDENTITY_NAME);
    }
}

impl Workbench {
    pub(crate) fn system_notifications_available(&self) -> bool {
        !self.demo
            && self.live.is_some()
            && self
                .host
                .as_ref()
                .is_some_and(|host| host.notifications.is_enabled())
    }

    fn session_in_view(&self, id: usize) -> bool {
        self.page == Page::Chat && (self.active == id || self.split.contains(id))
    }

    pub(super) fn seed_live_notification_catalog(&mut self) {
        if !self.system_notifications_available() {
            return;
        }
        let entries: Vec<(String, SessionSnapshot)> = self
            .sessions
            .iter()
            .filter_map(|session| {
                let key = session.live.session_key()?;
                Some((key.to_owned(), SessionSnapshot::from_session(session)))
            })
            .collect();
        if let Some(host) = &mut self.host {
            host.notifications.seed_catalog(
                entries
                    .iter()
                    .map(|(key, snapshot)| (key.as_str(), *snapshot)),
            );
        }
    }

    pub(super) fn seed_live_notification_session(&mut self, id: usize) {
        if !self.system_notifications_available() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let Some(key) = session.live.session_key().map(str::to_owned) else {
            return;
        };
        let snapshot = SessionSnapshot::from_session(session);
        if let Some(host) = &mut self.host {
            host.notifications.seed_session(&key, snapshot, &[]);
        }
    }

    pub(super) fn check_live_summary_notifications(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() {
            return;
        }
        let candidates: Vec<(usize, String, SessionSnapshot)> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| !session.live.current())
            .filter_map(|(id, session)| {
                let key = session.live.session_key()?;
                Some((id, key.to_owned(), SessionSnapshot::from_session(session)))
            })
            .collect();

        let mut events = Vec::new();
        let mut dismiss_tags = Vec::new();
        if let Some(host) = &mut self.host {
            for (id, key, snapshot) in candidates {
                if !snapshot.available
                    && let Some(tag) = host.notifications.take_posted(id)
                {
                    dismiss_tags.push(tag);
                }
                if let Some(kind) = host.notifications.observe_summary(&key, snapshot) {
                    events.push((id, key, kind));
                }
            }
        }
        for tag in dismiss_tags {
            cx.dismiss_system_notification(&tag).detach();
        }
        for (id, key, kind) in events {
            self.deliver_session_notification(id, &key, kind, window, cx);
        }
    }

    pub(super) fn handle_live_thread_notification(
        &mut self,
        id: usize,
        was_synced: bool,
        prepended: bool,
        pending: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let Some(key) = session.live.session_key().map(str::to_owned) else {
            return;
        };
        let snapshot = SessionSnapshot::from_session(session);
        let dismiss_tag = if !snapshot.available
            || (!snapshot.waiting && window.is_window_active() && self.session_in_view(id))
        {
            self.host
                .as_mut()
                .and_then(|host| host.notifications.take_posted(id))
        } else {
            None
        };
        if let Some(tag) = dismiss_tag {
            cx.dismiss_system_notification(&tag).detach();
        }

        let Some(host) = &mut self.host else {
            return;
        };
        if !was_synced || prepended {
            host.notifications.seed_session(&key, snapshot, pending);
            return;
        }
        let Some(kind) = host
            .notifications
            .observe_thread_delta(&key, snapshot, pending)
        else {
            return;
        };
        self.deliver_session_notification(id, &key, kind, window, cx);
    }

    fn deliver_session_notification(
        &mut self,
        id: usize,
        key: &str,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() {
            return;
        }
        let prefs = Preferences::from_settings(&self.settings);
        let Some(delivery) = plan_delivery(
            kind,
            prefs,
            window.is_window_active(),
            self.session_in_view(id),
        ) else {
            return;
        };
        let (title, body) = copy(kind, self.theme.zh);
        if delivery.system_notification {
            ensure_app_identity(cx);
            let tag = self
                .host
                .as_mut()
                .map(|host| host.notifications.record_posted(id, key))
                .unwrap_or_else(|| session_tag(id));
            cx.show_system_notification(SystemNotification {
                tag: SharedString::from(tag),
                title: SharedString::from(title),
                body: SharedString::from(body),
                actions: Vec::new(),
            });
        }
        if delivery.request_attention {
            window.request_attention();
        }
        if delivery.in_app_notice {
            self.notice(body, cx);
        }
        if delivery.play_sound {
            window.play_system_bell();
        }
    }

    pub(super) fn handle_system_notification_response(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() {
            return;
        }
        if tag == TEST_NOTIFICATION_TAG {
            cx.activate(true);
            window.activate_window();
            return;
        }
        let target = self.host.as_ref().and_then(|host| {
            let (id, key) = host.notifications.resolve_target(tag)?;
            Some((id, key.to_owned()))
        });
        let Some((id, expected_key)) = target else {
            return;
        };
        if let Some(host) = &mut self.host {
            let _ = host.notifications.take_posted(id);
        }
        let valid = self.sessions.get(id).is_some_and(|session| {
            session.session_available() && session.live.session_key() == Some(expected_key.as_str())
        });
        cx.activate(true);
        window.activate_window();
        if valid {
            self.open_session(id, window, cx);
        }
    }

    /// Triggered only by an explicit click on Settings > Notifications > Send test.
    pub(crate) fn send_test_notification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.test_notifications_sent += 1;
        let count = self.settings.test_notifications_sent;
        if !self.system_notifications_available() {
            let msg = if self.theme.zh {
                format!("预览模式测试提示 #{count}：真实系统通知已隔离，仅在连接本机服务后发送。")
            } else {
                format!(
                    "Preview notice #{count}: real OS notifications stay isolated outside local service mode."
                )
            };
            self.notice(msg, cx);
            cx.notify();
            return;
        }
        ensure_app_identity(cx);
        let (title, body) = test_copy(self.theme.zh);
        cx.show_system_notification(SystemNotification {
            tag: SharedString::from(TEST_NOTIFICATION_TAG),
            title: SharedString::from(title),
            body: SharedString::from(body),
            actions: Vec::new(),
        });
        let prefs = Preferences::from_settings(&self.settings);
        if prefs.sound && !prefs.sound_muted {
            window.play_system_bell();
        }
        let msg = if cfg!(target_os = "macos") {
            if self.theme.zh {
                format!("已发送系统测试通知 #{count}（macOS 需在打包应用且开启通知权限时显示）。")
            } else {
                format!(
                    "Sent system test notification #{count} (macOS requires an app bundle and notification permission)."
                )
            }
        } else if self.theme.zh {
            format!("已发送系统测试通知 #{count}。")
        } else {
            format!("Sent system test notification #{count}.")
        };
        self.notice(msg, cx);
        cx.notify();
    }

    /// Triggered only by an explicit click on Settings > Notifications > Preview.
    pub(crate) fn preview_notification_sound(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefs = Preferences::from_settings(&self.settings);
        if prefs.sound_muted {
            self.notice(
                self.theme
                    .tr("Notification sound is set to muted.", "提示音已设为静音。"),
                cx,
            );
            return;
        }
        if !self.system_notifications_available() {
            self.notice(
                self.theme.tr(
                    "Preview mode: OS alert sound is isolated outside local service mode.",
                    "预览模式：系统提示音已隔离，仅在连接本机服务后播放。",
                ),
                cx,
            );
            return;
        }
        window.play_system_bell();
        self.notice(
            self.theme.tr(
                "Played the OS default alert sound (custom presets are not yet supported on GPUI).",
                "已播放系统默认提示音（当前 GPUI 暂不支持自定义音色）。",
            ),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use live::Status;

    fn snap(running: bool, waiting: bool, permissions: usize, status: Status) -> SessionSnapshot {
        SessionSnapshot {
            running,
            waiting,
            permissions,
            status: Some(status),
            available: true,
        }
    }

    fn all_on() -> Preferences {
        Preferences {
            permission: true,
            turn_done: true,
            failure: true,
            sound: true,
            sound_always: false,
            sound_muted: false,
        }
    }

    #[test]
    fn foreground_current_session_suppresses_all_delivery_while_background_routes_properly() {
        let prefs = all_on();
        // Active window + visible session => suppressed completely.
        assert_eq!(plan_delivery(Kind::Permission, prefs, true, true), None);
        assert_eq!(plan_delivery(Kind::TurnDone, prefs, true, true), None);
        assert_eq!(plan_delivery(Kind::Failure, prefs, true, true), None);

        // Unfocused window => OS notification + window attention + OS alert bell.
        assert_eq!(
            plan_delivery(Kind::Permission, prefs, false, true),
            Some(Delivery {
                system_notification: true,
                request_attention: true,
                in_app_notice: false,
                play_sound: true,
            })
        );

        // Focused window on another session/page => in-app toast only when sound is background-only.
        assert_eq!(
            plan_delivery(Kind::TurnDone, prefs, true, false),
            Some(Delivery {
                system_notification: false,
                request_attention: false,
                in_app_notice: true,
                play_sound: false,
            })
        );

        // Sound "Always" enables sound for focused background-session notices, unless muted.
        let mut always = prefs;
        always.sound_always = true;
        assert_eq!(
            plan_delivery(Kind::Failure, always, true, false).map(|d| d.play_sound),
            Some(true)
        );
        always.sound_muted = true;
        assert_eq!(
            plan_delivery(Kind::Failure, always, false, false).map(|d| d.play_sound),
            Some(false)
        );

        // Respects per-category switches.
        let mut off = prefs;
        off.permission = false;
        off.turn_done = false;
        off.failure = false;
        assert_eq!(plan_delivery(Kind::Permission, off, false, false), None);
        assert_eq!(plan_delivery(Kind::TurnDone, off, false, false), None);
        assert_eq!(plan_delivery(Kind::Failure, off, false, false), None);
    }

    #[test]
    fn catalog_seed_reconnect_and_duplicate_deltas_never_re_notify_same_pending_item() {
        let mut tracker = Tracker::enabled();
        // Initial catalog load with an already pending session must not notify.
        tracker.seed_catalog([("s1", snap(true, true, 1, Status::AwaitingPermission))]);
        // Duplicate background summary with same permission count must not notify.
        assert_eq!(
            tracker.observe_summary("s1", snap(true, true, 1, Status::AwaitingPermission)),
            None
        );
        // Initial thread load / reconnect replay seeds the pending key without notifying.
        let pending_a = vec!["entry-1\0req-1".to_owned()];
        tracker.seed_session(
            "s1",
            snap(true, true, 1, Status::AwaitingPermission),
            &pending_a,
        );
        // Duplicate delta with the exact same pending item must not notify.
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 1, Status::AwaitingPermission),
                &pending_a
            ),
            None
        );
        // A second distinct pending item notifies exactly once.
        let pending_ab = vec!["entry-1\0req-1".to_owned(), "entry-2\0req-2".to_owned()];
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 2, Status::AwaitingPermission),
                &pending_ab
            ),
            Some(Kind::Permission)
        );
        // Repeated delta with both items notifies nothing.
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 2, Status::AwaitingPermission),
                &pending_ab
            ),
            None
        );
        // Answering entry-1 while entry-2 remains pending notifies nothing.
        let pending_b = vec!["entry-2\0req-2".to_owned()];
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 1, Status::AwaitingPermission),
                &pending_b
            ),
            None
        );
    }

    #[test]
    fn turn_done_failure_and_user_cancel_transitions_deduplicate_cleanly() {
        let mut tracker = Tracker::enabled();
        tracker.seed_catalog([("s1", snap(true, false, 0, Status::Running))]);

        // Normal completion notifies once; duplicate ready summary does not repeat.
        assert_eq!(
            tracker.observe_summary("s1", snap(false, false, 0, Status::Ready)),
            Some(Kind::TurnDone)
        );
        assert_eq!(
            tracker.observe_summary("s1", snap(false, false, 0, Status::Ready)),
            None
        );

        // User-cancelled turn suppresses turn-done.
        assert_eq!(
            tracker.observe_summary("s1", snap(true, false, 0, Status::Running)),
            None
        );
        tracker.mark_cancelled("s1");
        assert_eq!(
            tracker.observe_summary("s1", snap(false, false, 0, Status::Ready)),
            None
        );

        // Failure notifies Failure once, never TurnDone, and never repeats on duplicate delta.
        assert_eq!(
            tracker.observe_thread_delta("s1", snap(true, false, 0, Status::Running), &[]),
            None
        );
        assert_eq!(
            tracker.observe_thread_delta("s1", snap(false, false, 0, Status::Failed), &[]),
            Some(Kind::Failure)
        );
        assert_eq!(
            tracker.observe_thread_delta("s1", snap(false, false, 0, Status::Failed), &[]),
            None
        );
    }

    #[test]
    fn unknown_and_archived_sessions_fail_closed_and_copy_contains_no_dynamic_data() {
        let mut tracker = Tracker::enabled();
        // Unseeded session seeds on first observation without notifying.
        assert_eq!(
            tracker.observe_summary("unseen", snap(false, false, 0, Status::Failed)),
            None
        );
        assert_eq!(
            tracker.observe_thread_delta(
                "unseen-2",
                snap(true, true, 1, Status::AwaitingPermission),
                &["e1".to_owned()]
            ),
            None
        );
        // Archived/unavailable session never notifies.
        let archived = SessionSnapshot {
            available: false,
            ..snap(false, false, 0, Status::Failed)
        };
        tracker.seed_catalog([("s1", snap(true, false, 0, Status::Running))]);
        assert_eq!(tracker.observe_summary("s1", archived), None);

        // Disabled tracker stays disabled for demo/test/fixture isolation.
        assert!(!Tracker::disabled().is_enabled());

        // Copy is strictly generic localized static text.
        for kind in [Kind::Permission, Kind::TurnDone, Kind::Failure] {
            for zh in [false, true] {
                let (title, body) = copy(kind, zh);
                assert_eq!(title, "Kettu");
                assert!(!body.is_empty());
            }
        }
    }

    #[test]
    fn pending_keys_ignore_answering_entries_and_notification_tags_validate_ownership() {
        let mut remote = RemoteSession::default();
        remote.permissions.insert(0, "entry-1".into());
        remote.permissions.insert(1, "entry-2".into());
        remote.reviews.insert(
            0,
            std::sync::Arc::new(super::super::review::Review {
                entry: "entry-1".into(),
                request: Some("req-1".into()),
                ..Default::default()
            }),
        );
        remote.reviews.insert(
            1,
            std::sync::Arc::new(super::super::review::Review {
                entry: "entry-2".into(),
                request: Some("req-2".into()),
                ..Default::default()
            }),
        );
        remote.answering.insert("entry-1".into(), "req-1".into());
        assert_eq!(pending_keys(&remote), vec!["entry-2\0req-2".to_owned()]);

        let mut tracker = Tracker::enabled();
        let tag = tracker.record_posted(4, "sess-4");
        assert_eq!(tag, "kettu.session.4");
        assert_eq!(tracker.resolve_target(&tag), Some((4, "sess-4")));
        assert_eq!(tracker.resolve_target("kettu.session.bad"), None);
        assert_eq!(tracker.resolve_target("kettu.test"), None);
        assert_eq!(tracker.take_posted(4).as_deref(), Some("kettu.session.4"));
        assert_eq!(tracker.resolve_target(&tag), None);
    }

    #[test]
    fn pagination_seed_and_reconnect_catalog_preserve_seen_pending_without_re_notifying() {
        let mut tracker = Tracker::enabled();
        tracker.seed_catalog([("s1", snap(true, false, 0, Status::Running))]);
        let pending = vec!["entry-1\0req-1".to_owned()];
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 1, Status::AwaitingPermission),
                &pending
            ),
            Some(Kind::Permission)
        );
        // Pagination backfill calls seed_session and must not notify or forget seen_pending.
        tracker.seed_session(
            "s1",
            snap(true, true, 1, Status::AwaitingPermission),
            &pending,
        );
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 1, Status::AwaitingPermission),
                &pending
            ),
            None
        );
        // Re-seeding catalog keeps existing seen_pending and drops removed sessions.
        tracker.seed_catalog([("s1", snap(true, true, 1, Status::AwaitingPermission))]);
        assert_eq!(
            tracker.observe_thread_delta(
                "s1",
                snap(true, true, 1, Status::AwaitingPermission),
                &pending
            ),
            None
        );
    }
}
