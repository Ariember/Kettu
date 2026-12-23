//! Process-wide desktop presence tracking for `HostingNotificationFeed` (`onlyAway`).
//!
//! Tracks active focus across the local workbench window and any remote workspace
//! windows running in the same GPUI process. Switching focus between Kettu windows
//! or cancelling a close/quit prompt must never trigger spurious `onlyAway` pushes,
//! while hiding/blurring all Kettu windows or exiting the local host reports away.
use std::{collections::HashSet, time::Duration};

use gpui::{App, Context, Global, Task, WeakEntity, Window};
use serde_json::json;

use super::super::{CommandLine, Request, VERSION};
use crate::Workbench;

const AWAY_DEBOUNCE: Duration = Duration::from_millis(150);
const STARTUP_SYNC_POLL: Duration = Duration::from_millis(50);
const STARTUP_SYNC_MAX_TICKS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresenceDecision {
    Immediate(bool),
    DebounceAway,
}

#[derive(Default)]
struct PresenceState {
    active_windows: HashSet<u64>,
    exiting: bool,
}

impl PresenceState {
    fn is_present(&self) -> bool {
        !self.exiting && !self.active_windows.is_empty()
    }

    fn record_window_active(&mut self, window_id: u64, active: bool) -> PresenceDecision {
        if active {
            self.exiting = false;
            self.active_windows.insert(window_id);
            PresenceDecision::Immediate(true)
        } else {
            self.active_windows.remove(&window_id);
            if self.is_present() {
                PresenceDecision::Immediate(true)
            } else {
                PresenceDecision::DebounceAway
            }
        }
    }

    fn record_close_outcome(
        &mut self,
        window_id: u64,
        is_local: bool,
        allow_close: bool,
        hide_to_background: bool,
    ) -> PresenceDecision {
        if allow_close {
            self.active_windows.remove(&window_id);
            if is_local {
                self.exiting = true;
                PresenceDecision::Immediate(false)
            } else if self.is_present() {
                PresenceDecision::Immediate(true)
            } else {
                PresenceDecision::DebounceAway
            }
        } else if hide_to_background {
            self.active_windows.remove(&window_id);
            if self.is_present() {
                PresenceDecision::Immediate(true)
            } else {
                PresenceDecision::Immediate(false)
            }
        } else {
            self.exiting = false;
            if self.is_present() {
                PresenceDecision::Immediate(true)
            } else {
                PresenceDecision::DebounceAway
            }
        }
    }

    fn record_window_released(&mut self, window_id: u64, is_local: bool) -> PresenceDecision {
        self.active_windows.remove(&window_id);
        if is_local {
            self.exiting = true;
            PresenceDecision::Immediate(false)
        } else if self.is_present() {
            PresenceDecision::Immediate(true)
        } else {
            PresenceDecision::DebounceAway
        }
    }

    fn resolve_debounced_away(&self, os_any_window_active: bool) -> bool {
        !self.exiting && (os_any_window_active || !self.active_windows.is_empty())
    }
}

#[derive(Default)]
struct ProcessPresence {
    state: PresenceState,
    local: Option<WeakEntity<Workbench>>,
    away_serial: u64,
    _away_timer: Option<Task<()>>,
}

impl Global for ProcessPresence {}

fn schedule_away_debounce(serial: u64, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(AWAY_DEBOUNCE).await;
        cx.update(|cx| {
            let os_active = cx.active_window().is_some();
            let Some((present, local_view)) = cx.try_global::<ProcessPresence>().and_then(|g| {
                if g.away_serial != serial {
                    return None;
                }
                let present = g.state.resolve_debounced_away(os_active);
                Some((present, g.local.clone()))
            }) else {
                return;
            };
            if let Some(local_view) = local_view {
                let _ = local_view.update(cx, |main, _| {
                    main.push_hosting_presence(present);
                });
            }
        });
    })
}

fn dispatch_local_push(local_view: WeakEntity<Workbench>, present: bool, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            let _ = local_view.update(cx, |main, _| {
                main.push_hosting_presence(present);
            });
        });
    })
    .detach();
}

impl Workbench {
    pub(super) fn push_hosting_presence(&mut self, present: bool) -> bool {
        if self.demo || self.is_remote_workspace() {
            return false;
        }
        let Some(host) = self.host.as_mut() else {
            return false;
        };
        if !host.ready || host.disconnected() {
            return false;
        }
        if host.notifications.presence_synced == Some(present) {
            return true;
        }
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let token = live.token();
        let sent = host
            .connection
            .commands
            .try_send(CommandLine {
                v: VERSION,
                id: 0,
                request: Request::Service {
                    service: "hosting",
                    token,
                    data: json!({ "action": "presence", "present": present }),
                },
            })
            .is_ok();
        if sent {
            host.notifications.presence_synced = Some(present);
        }
        sent
    }

    fn apply_presence_decision(
        &mut self,
        decision: PresenceDecision,
        is_local: bool,
        cx: &mut App,
    ) {
        match decision {
            PresenceDecision::Immediate(present) => {
                let local_view = {
                    let global = cx.default_global::<ProcessPresence>();
                    global.away_serial = global.away_serial.wrapping_add(1);
                    global._away_timer = None;
                    global.local.clone()
                };
                if is_local {
                    self.push_hosting_presence(present);
                } else if let Some(local_view) = local_view {
                    dispatch_local_push(local_view, present, cx);
                }
            }
            PresenceDecision::DebounceAway => {
                let serial = {
                    let global = cx.default_global::<ProcessPresence>();
                    global.away_serial = global.away_serial.wrapping_add(1);
                    global.away_serial
                };
                let timer = schedule_away_debounce(serial, cx);
                cx.default_global::<ProcessPresence>()._away_timer = Some(timer);
            }
        }
    }

    pub(crate) fn register_local_hosting_presence(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let window_id = window.window_handle().window_id().as_u64();
        let active = window.is_window_active();
        let local_view = cx.weak_entity();
        {
            let global = cx.default_global::<ProcessPresence>();
            global.local = Some(local_view);
            global.state.exiting = false;
            if active {
                global.state.active_windows.insert(window_id);
            } else {
                global.state.active_windows.remove(&window_id);
            }
        }
        cx.spawn(async move |view, cx| {
            for _ in 0..STARTUP_SYNC_MAX_TICKS {
                cx.background_executor().timer(STARTUP_SYNC_POLL).await;
                let done = cx.update(|cx| {
                    let os_active = cx.active_window().is_some();
                    let present = cx
                        .try_global::<ProcessPresence>()
                        .map_or(os_active, |g| g.state.resolve_debounced_away(os_active));
                    view.update(cx, |main, _| {
                        if main.host.as_ref().is_some_and(|h| {
                            h.ready
                                && !h.disconnected()
                                && h.notifications.presence_synced.is_some()
                        }) {
                            return true;
                        }
                        main.push_hosting_presence(present)
                    })
                    .unwrap_or(true)
                });
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn observe_hosting_window_activation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.live.is_none() {
            return;
        }
        let window_id = window.window_handle().window_id().as_u64();
        let active = window.is_window_active();
        let is_local = !self.is_remote_workspace();
        let local_view = is_local.then(|| cx.weak_entity());
        let decision = {
            let global = cx.default_global::<ProcessPresence>();
            if global.local.is_none()
                && let Some(view) = local_view
            {
                global.local = Some(view);
            }
            global.state.record_window_active(window_id, active)
        };
        self.apply_presence_decision(decision, is_local, cx);
    }

    pub(crate) fn handle_hosting_window_close(
        &mut self,
        window: &mut Window,
        allow_close: bool,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.live.is_none() {
            return;
        }
        let window_id = window.window_handle().window_id().as_u64();
        let is_local = !self.is_remote_workspace();
        let hide_to_background = !allow_close
            && is_local
            && !window.is_window_active()
            && (self.settings.keep_in_tray
                || self
                    .live_hosts
                    .incoming
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.enabled));
        let decision = cx
            .default_global::<ProcessPresence>()
            .state
            .record_close_outcome(window_id, is_local, allow_close, hide_to_background);
        self.apply_presence_decision(decision, is_local, cx);
    }

    pub(crate) fn release_hosting_window_presence(&mut self, window_id: u64, cx: &mut App) {
        if self.demo || self.live.is_none() {
            return;
        }
        let is_local = !self.is_remote_workspace();
        let decision = {
            let global = cx.default_global::<ProcessPresence>();
            if is_local {
                global.local = None;
            }
            global.state.record_window_released(window_id, is_local)
        };
        self.apply_presence_decision(decision, is_local, cx);
    }

    pub(super) fn sync_hosting_presence_if_needed(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.demo || self.is_remote_workspace() {
            return;
        }
        if !self.host.as_ref().is_some_and(|h| {
            h.ready && !h.disconnected() && h.notifications.presence_synced.is_none()
        }) {
            return;
        }
        let window_id = window.window_handle().window_id().as_u64();
        let active = window.is_window_active();
        let os_active = active || cx.active_window().is_some();
        let local_view = cx.weak_entity();
        let present = {
            let global = cx.default_global::<ProcessPresence>();
            if global.local.is_none() {
                global.local = Some(local_view);
            }
            if active {
                global.state.exiting = false;
                global.state.active_windows.insert(window_id);
            }
            global.state.resolve_debounced_away(os_active)
        };
        self.push_hosting_presence(present);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_window_focus_blur_and_debounce_follow_present_semantics() {
        let mut state = PresenceState::default();
        assert!(!state.is_present());
        assert_eq!(
            state.record_window_active(1, true),
            PresenceDecision::Immediate(true)
        );
        assert!(state.is_present());

        assert_eq!(
            state.record_window_active(1, false),
            PresenceDecision::DebounceAway
        );
        assert!(!state.resolve_debounced_away(false));
        assert!(state.resolve_debounced_away(true));

        // Refocusing before debounce resolves keeps presence active.
        assert_eq!(
            state.record_window_active(1, true),
            PresenceDecision::Immediate(true)
        );
        assert!(state.resolve_debounced_away(false));
    }

    #[test]
    fn multi_window_local_and_remote_switching_stays_present_until_all_blur_or_close() {
        let mut state = PresenceState::default();
        assert_eq!(
            state.record_window_active(1, true),
            PresenceDecision::Immediate(true)
        );
        // Switching from local window (1) to remote window (2): brief blur then remote active.
        assert_eq!(
            state.record_window_active(1, false),
            PresenceDecision::DebounceAway
        );
        assert_eq!(
            state.record_window_active(2, true),
            PresenceDecision::Immediate(true)
        );
        assert!(state.is_present());

        // Opening a second remote window (3) while (2) blurs keeps presence active.
        assert_eq!(
            state.record_window_active(3, true),
            PresenceDecision::Immediate(true)
        );
        assert_eq!(
            state.record_window_active(2, false),
            PresenceDecision::Immediate(true)
        );
        assert!(state.is_present());

        // Closing remote window (3) while no other GPUI window is active debounces to away.
        assert_eq!(
            state.record_window_released(3, false),
            PresenceDecision::DebounceAway
        );
        assert!(!state.resolve_debounced_away(false));
    }

    #[test]
    fn cancelled_quit_preserves_presence_while_confirmed_exit_and_tray_hide_report_away() {
        let mut state = PresenceState::default();
        assert_eq!(
            state.record_window_active(1, true),
            PresenceDecision::Immediate(true)
        );

        // Close blocked by quit confirmation prompt (cancelled): exiting stays false.
        assert_eq!(
            state.record_close_outcome(1, true, false, false),
            PresenceDecision::Immediate(true)
        );
        assert!(!state.exiting);

        // Hiding local window to background/tray reports away immediately when no remote is active.
        assert_eq!(
            state.record_close_outcome(1, true, false, true),
            PresenceDecision::Immediate(false)
        );
        assert!(!state.exiting);

        // Re-showing window restores presence.
        assert_eq!(
            state.record_window_active(1, true),
            PresenceDecision::Immediate(true)
        );

        // Hiding local window to background while a remote window is active stays present.
        assert_eq!(
            state.record_window_active(2, true),
            PresenceDecision::Immediate(true)
        );
        assert_eq!(
            state.record_close_outcome(1, true, false, true),
            PresenceDecision::Immediate(true)
        );

        // Confirmed local exit (allow_close = true) or local release forces away even if OS reports active.
        assert_eq!(
            state.record_close_outcome(1, true, true, false),
            PresenceDecision::Immediate(false)
        );
        assert!(state.exiting);
        assert!(!state.resolve_debounced_away(true));

        let mut released = PresenceState::default();
        released.record_window_active(1, true);
        assert_eq!(
            released.record_window_released(1, true),
            PresenceDecision::Immediate(false)
        );
        assert!(!released.resolve_debounced_away(true));
    }
}
