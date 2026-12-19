//! Classify local AgentHost events without replaying display text or account identifiers.
mod foreground;
mod hosting;

use super::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Attention {
    Permission,
    TurnEnded,
    Error,
    RoutineEnded,
    RoutinePaused,
    PlanLimit,
    TaskNeedsYou,
    TaskEnded,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Level {
    Near,
    Reached,
    Reset,
}

#[derive(Deserialize)]
#[serde(
    tag = "event",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Event {
    Badge {
        count: u32,
    },
    Sound {
        scenario: Scenario,
    },
    Attention {
        kind: Attention,
        scenario: Scenario,
        session_id: Option<String>,
        task_id: Option<String>,
        related_session_id: Option<String>,
        level: Option<Level>,
    },
}

impl Attention {
    fn allowed(self, s: &Settings) -> bool {
        match self {
            Self::Permission | Self::TaskNeedsYou => s.notify_permission,
            Self::TurnEnded | Self::TaskEnded => s.notify_turn_done,
            Self::Error => s.notify_failure,
            Self::RoutineEnded | Self::RoutinePaused => s.notify_routines,
            Self::PlanLimit => s.notify_plan_limits,
        }
    }

    fn body(self, level: Option<Level>, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Permission, _) => copy(Kind::Permission, zh).1,
            (Self::TurnEnded, _) => copy(Kind::TurnDone, zh).1,
            (Self::Error, _) => copy(Kind::Failure, zh).1,
            (Self::RoutineEnded, false) => "A routine run has finished.",
            (Self::RoutineEnded, true) => "一次定时任务运行已结束。",
            (Self::RoutinePaused, false) => "A routine paused near a plan limit.",
            (Self::RoutinePaused, true) => "一次定时任务因接近套餐限额而暂停。",
            (Self::TaskNeedsYou, false) => "A workflow task needs your input.",
            (Self::TaskNeedsYou, true) => "一项工作流任务需要你的输入。",
            (Self::TaskEnded, false) => "A workflow task has ended.",
            (Self::TaskEnded, true) => "一项工作流任务已结束。",
            (Self::PlanLimit, _) => match (level, zh) {
                (Some(Level::Reached), false) => "A plan limit has been reached.",
                (Some(Level::Reached), true) => "一项套餐额度已用完。",
                (Some(Level::Reset), false) => "A plan limit has reset.",
                (Some(Level::Reset), true) => "一项套餐额度已重置。",
                (_, false) => "A plan limit has reached 90%.",
                (_, true) => "一项套餐额度已用到 90%。",
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Target {
    Task(String),
    Routines,
    Usage,
    Overview,
    Pairing(u64),
    Joined { id: String, added_at: Option<i64> },
}

#[derive(Default)]
pub(super) struct Targets {
    foreground: foreground::Merged,
    posted: VecDeque<(String, Target)>,
    last_discovery: Option<u64>,
    last_joined_revision: u64,
}

impl Targets {
    fn post(&mut self, target: Target) -> String {
        if let Some((tag, _)) = self.posted.iter().find(|(_, old)| *old == target) {
            return tag.clone();
        }
        let tag = notification_tag();
        if self.posted.len() == 128 {
            self.posted.pop_front();
        }
        self.posted.push_back((tag.clone(), target));
        tag
    }

    fn take(&mut self, tag: &str) -> Option<Target> {
        let pos = self.posted.iter().position(|(known, _)| known == tag)?;
        self.posted.remove(pos).map(|(_, target)| target)
    }
}

impl Workbench {
    pub(crate) fn set_host_notification_badge(&mut self, badge: Option<u32>) {
        if let Some(host) = self.host.as_mut() {
            host.notifications.badge = badge;
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn host_notification_badge(&self) -> u32 {
        if !self.settings.dock_badge || !self.system_notifications_available() {
            return 0;
        }
        self.host
            .as_ref()
            .and_then(|host| host.notifications.badge)
            .unwrap_or(0)
    }

    pub(crate) fn handle_host_notification(
        &mut self,
        data: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() || self.is_remote_workspace() {
            return;
        }
        let Ok(event) = serde_json::from_value::<Event>(data) else {
            self.notice(
                self.theme.tr(
                    "Invalid notification from the local service.",
                    "本机服务返回了无效的通知。",
                ),
                cx,
            );
            return;
        };
        let focused = window.is_window_active() || cx.active_window().is_some();
        let prefs = Preferences::from_settings(&self.settings);
        match event {
            Event::Badge { count } => {
                self.set_host_notification_badge(Some(count));
                cx.notify();
            }
            Event::Sound { scenario } => {
                if let Some(preset) = prefs.tone(scenario, focused) {
                    self.play_notification_tone(scenario, preset, cx);
                }
            }
            Event::Attention {
                kind,
                scenario,
                session_id,
                task_id,
                related_session_id,
                level,
            } => {
                if !kind.allowed(&self.settings) {
                    return;
                }
                let known = session_id.as_deref().and_then(|key| {
                    self.sessions
                        .iter()
                        .position(|session| {
                            session.session_available() && session.live.session_key() == Some(key)
                        })
                        .map(|id| (id, key))
                });
                // Never redirect a stale session notice to a different destination.
                if session_id.is_some() && known.is_none() {
                    return;
                }
                if task_id.as_deref().is_some_and(|id| {
                    self.live_tasks_history_status(id) == crate::actions::DetailStatus::Missing
                }) {
                    return;
                }
                if let Some(preset) = prefs.tone(scenario, focused) {
                    self.play_notification_tone(scenario, preset, cx);
                }
                let body = kind.body(level, self.theme.zh);
                if focused {
                    self.foreground_attention(
                        kind,
                        known,
                        task_id.as_deref(),
                        related_session_id.as_deref(),
                        cx,
                    );
                    return;
                }
                let Some(host) = &mut self.host else { return };
                let tag = if let Some((id, key)) = known {
                    host.notifications.record_posted(id, key)
                } else {
                    let target = match kind {
                        Attention::TaskNeedsYou | Attention::TaskEnded => {
                            let Some(id) = task_id.filter(|id| !id.is_empty() && id.len() <= 200)
                            else {
                                return;
                            };
                            Target::Task(id)
                        }
                        Attention::RoutineEnded | Attention::RoutinePaused => Target::Routines,
                        Attention::PlanLimit => Target::Usage,
                        _ => Target::Overview,
                    };
                    host.notifications.other_targets.post(target)
                };
                ensure_app_identity(cx);
                cx.show_system_notification(SystemNotification {
                    tag: SharedString::from(tag),
                    title: SharedString::from(APP_IDENTITY_NAME),
                    body: SharedString::from(body),
                    actions: review_actions(
                        kind == Attention::Permission && known.is_some(),
                        self.theme.zh,
                    ),
                });
                window.request_attention();
            }
        }
    }

    pub(super) fn open_notification_target(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self
            .host
            .as_mut()
            .and_then(|host| host.notifications.other_targets.take(tag))
        else {
            return false;
        };
        if let Target::Task(id) = &target
            && self.live_tasks_history_status(id) == crate::actions::DetailStatus::Missing
        {
            return true;
        }
        if !matches!(target, Target::Joined { .. }) {
            activate_notification_window(window, cx);
        }
        match target {
            Target::Task(id) => self.open_live_tasks(Some(id), window, cx),
            Target::Routines => self.navigate(Page::Routines, window, cx),
            Target::Usage => self.navigate(Page::Usage, window, cx),
            Target::Overview => self.navigate(Page::Overview, window, cx),
            Target::Pairing(_) => {
                // The account request already owns a Review prompt. Activation
                // reveals that prompt, without approving the request.
                cx.notify();
            }
            Target::Joined { id, added_at } => {
                if !self.is_remote_workspace()
                    && self
                        .live_hosts
                        .incoming
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.device(&id))
                        .is_some_and(|device| device.added_at == added_at)
                {
                    activate_notification_window(window, cx);
                    self.leave_settings_host(window, cx);
                    self.open_host_settings(window, cx);
                    self.stage_revoke_hosting_device(id, window, cx);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_scenarios_respect_timing_mute_and_master_switch_independently() {
        let mut prefs = Preferences {
            sound: true,
            ..Default::default()
        };
        assert_eq!(prefs.test_tone(), Some((Scenario::Approval, Preset::Glass)));
        prefs.sounds[Scenario::Approval] = Preset::None;
        assert_eq!(prefs.test_tone(), Some((Scenario::TurnEnded, Preset::Pop)));
        assert_eq!(prefs.tone(Scenario::Approval, false), None);
        assert_eq!(prefs.tone(Scenario::TurnEnded, true), None);
        assert_eq!(prefs.tone(Scenario::Bot, false), Some(Preset::Tink));
        assert_eq!(prefs.tone(Scenario::Error, false), Some(Preset::Basso));
        prefs.sound_always = true;
        assert_eq!(prefs.tone(Scenario::TurnEnded, true), Some(Preset::Pop));
        assert_eq!(prefs.tone(Scenario::Subtask, true), None);
        prefs.sound = false;
        assert_eq!(prefs.test_tone(), None);
        for scenario in Scenario::ALL {
            assert_eq!(prefs.tone(scenario, false), None);
        }
    }

    #[test]
    fn canonical_stream_suppresses_derived_duplicate_turn_and_permission_notices() {
        let mut tracker = Tracker::enabled();
        let running = SessionSnapshot {
            running: true,
            available: true,
            ..Default::default()
        };
        let ready = SessionSnapshot {
            status: Some(live::Status::Ready),
            available: true,
            ..Default::default()
        };
        tracker.seed_catalog([("s1", running)]);
        tracker.badge = Some(0);
        assert_eq!(tracker.observe_summary("s1", ready), None);
        assert_eq!(
            tracker.observe_thread_delta("s1", running, &["prompt".into()]),
            None
        );
    }

    #[test]
    fn host_alerts_decode_kind_and_scenario_separately_and_obey_category_preferences() {
        let event = serde_json::from_value::<Event>(json!({
            "event":"attention", "kind":"routine-ended", "scenario":"subtask", "sessionId":"s1",
        }))
        .unwrap();
        assert!(matches!(event, Event::Attention {
            kind: Attention::RoutineEnded,
            scenario: Scenario::Subtask,
            session_id: Some(id), ..
        } if id == "s1"));
        assert!(serde_json::from_value::<Event>(json!({"event":"badge", "count":-1})).is_err());
        let mut settings = Settings::default();
        settings.notify_plan_limits = false;
        settings.notify_routines = false;
        settings.notify_permission = false;
        assert!(!Attention::RoutineEnded.allowed(&settings));
        assert!(!Attention::RoutinePaused.allowed(&settings));
        assert!(!Attention::PlanLimit.allowed(&settings));
        assert!(!Attention::TaskNeedsYou.allowed(&settings));
        assert!(Attention::TaskEnded.allowed(&settings));
    }

    #[test]
    fn task_tags_deduplicate_without_exposing_task_ids_or_opening_twice() {
        let mut targets = Targets::default();
        let task = Target::Task("private-key".into());
        let tag = targets.post(task.clone());
        assert!(!tag.contains("private-key"));
        assert_eq!(tag, targets.post(task.clone()));
        let mut replacement = Targets::default();
        let new_tag = replacement.post(task.clone());
        assert_ne!(tag, new_tag);
        assert_eq!(replacement.take(&tag), None);
        assert_eq!(replacement.take(&new_tag), Some(task.clone()));
        assert_eq!(targets.take(&tag), Some(task));
        assert_eq!(targets.take(&tag), None);
    }
}
