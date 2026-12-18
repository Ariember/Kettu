//! Real `--live` onboarding state persistence and compatibility guards.
//!
//! Only fresh profiles or saved profiles with explicit `onboarding.done == false`
//! open the real local first-run flow under `--live`. Legacy wire payloads without
//! an `onboarding` field, `--local` explicit connects, and non-live scenes stay
//! undisturbed.
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Workbench, settings::LanguagePref};

use super::Snapshot;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireOnboarding {
    pub(crate) done: bool,
    pub(crate) step: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LiveOnboardingStep {
    Welcome,
    Agents,
}

impl LiveOnboardingStep {
    pub(crate) fn from_wire(step: &str) -> Self {
        match step {
            "agents" => Self::Agents,
            _ => Self::Welcome,
        }
    }

    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Agents => "agents",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OnboardingSaveIntent {
    Step(LiveOnboardingStep),
    Complete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PendingOnboardingSave {
    pub(super) token: u32,
    pub(super) intent: OnboardingSaveIntent,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct LiveOnboardingState {
    /// Enabled only for `Scene::Live` (`--live`). `--local`, `--empty`,
    /// `--welcome`, `--test-host`, demo and visual test scenes keep this false.
    allow_live_onboarding: bool,
    /// Set when `--local` or packaged release connects from the welcome screen.
    local_connected: bool,
    /// Set once completed/skipped or confirmed `done: true` in this launch.
    pub(crate) completed_locally: bool,
    saving: Option<PendingOnboardingSave>,
    queued: Option<OnboardingSaveIntent>,
    pub(crate) error: Option<String>,
}

impl LiveOnboardingState {
    pub(super) fn new(allow_live_onboarding: bool) -> Self {
        Self {
            allow_live_onboarding,
            ..Self::default()
        }
    }

    pub(crate) fn mark_local_connected(&mut self) {
        self.local_connected = true;
    }

    pub(crate) fn is_saving_complete(&self) -> bool {
        matches!(
            self.saving,
            Some(PendingOnboardingSave {
                intent: OnboardingSaveIntent::Complete,
                ..
            })
        )
    }

    pub(super) fn disconnected(&mut self) {
        self.saving = None;
        self.queued = None;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InitialOnboardingAction {
    None,
    /// `--local` user explicitly connected from the welcome screen on a fresh
    /// profile: persist `onboarding.done = true` without re-opening onboarding.
    PersistLocalComplete,
    /// `--live` user with a fresh or unfinished profile: open real first-run UI.
    Open(LiveOnboardingStep),
}

pub(crate) fn initial_action(
    state: &LiveOnboardingState,
    incoming: Option<&WireOnboarding>,
    host_healthy: bool,
    has_active_onboarding: bool,
    can_open: bool,
) -> InitialOnboardingAction {
    let Some(wire) = incoming else {
        return InitialOnboardingAction::None;
    };
    if wire.done || state.completed_locally || !host_healthy {
        return InitialOnboardingAction::None;
    }
    if state.local_connected {
        return InitialOnboardingAction::PersistLocalComplete;
    }
    if !state.allow_live_onboarding || has_active_onboarding || !can_open {
        return InitialOnboardingAction::None;
    }
    InitialOnboardingAction::Open(LiveOnboardingStep::from_wire(&wire.step))
}

pub(super) fn patch_payload(intent: OnboardingSaveIntent) -> Value {
    match intent {
        OnboardingSaveIntent::Step(step) => {
            json!({ "action": "patch", "patch": { "onboarding": { "step": step.wire_name() } } })
        }
        OnboardingSaveIntent::Complete => {
            json!({ "action": "patch", "patch": { "onboarding": { "done": true } } })
        }
    }
}

/// Extract an external `updated` event's onboarding state if its revision is
/// strictly newer than `confirmed_revision` (or revision is absent).
pub(super) fn external_onboarding_update(
    confirmed_revision: Option<u64>,
    event_data: &Value,
) -> Option<WireOnboarding> {
    let incoming_rev = event_data
        .get("revision")
        .and_then(Value::as_u64)
        .or_else(|| {
            event_data
                .get("settings")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_u64)
        });
    if matches!((confirmed_revision, incoming_rev), (Some(cur), Some(rev)) if rev <= cur) {
        return None;
    }
    let raw = event_data.get("settings")?.get("onboarding")?.clone();
    serde_json::from_value::<WireOnboarding>(raw).ok()
}

fn queue_intent(slot: &mut Option<OnboardingSaveIntent>, next: OnboardingSaveIntent) {
    if *slot != Some(OnboardingSaveIntent::Complete) {
        *slot = Some(next);
    }
}

impl Workbench {
    pub(crate) fn save_live_onboarding_step(
        &mut self,
        step: LiveOnboardingStep,
        cx: &mut Context<Self>,
    ) {
        self.send_live_onboarding_save(OnboardingSaveIntent::Step(step), cx);
    }

    pub(crate) fn complete_live_onboarding(&mut self, cx: &mut Context<Self>) {
        self.send_live_onboarding_save(OnboardingSaveIntent::Complete, cx);
    }

    fn send_live_onboarding_save(&mut self, intent: OnboardingSaveIntent, cx: &mut Context<Self>) {
        let in_live_overlay = self
            .onboarding
            .as_ref()
            .is_some_and(crate::onboarding::Onboarding::is_live_first_run);
        if !self.live_settings.loaded() || self.host.is_none() {
            if in_live_overlay {
                self.live_settings.onboarding.error = Some(
                    self.theme
                        .tr(
                            "Local service is disconnected. Could not save setup progress.",
                            "本机服务已断开，无法保存首启进度。",
                        )
                        .to_owned(),
                );
                cx.notify();
            }
            return;
        }
        if self.live_settings.onboarding.saving.is_some() {
            queue_intent(&mut self.live_settings.onboarding.queued, intent);
            return;
        }
        self.live_settings.onboarding.error = None;
        let payload = patch_payload(intent);
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.onboarding.saving = Some(PendingOnboardingSave { token, intent });
            cx.notify();
        } else {
            self.live_settings.onboarding.error = Some(
                self.theme
                    .tr(
                        "Could not save setup progress. Check your local service and try again.",
                        "无法保存首启进度，请检查本机服务后重试。",
                    )
                    .to_owned(),
            );
            cx.notify();
        }
    }

    pub(super) fn handle_onboarding_save_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self
            .live_settings
            .onboarding
            .saving
            .take_if(|p| p.token == token)
        else {
            return false;
        };
        let saved = result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<Snapshot>(v.clone()).ok());
        if let Some(saved) = saved {
            if let Some(rev) = saved.revision {
                self.live_settings.confirmed_revision = Some(
                    self.live_settings
                        .confirmed_revision
                        .map_or(rev, |cur| cur.max(rev)),
                );
            }
            let accepted = match pending.intent {
                OnboardingSaveIntent::Complete => saved.onboarding.as_ref().is_some_and(|o| o.done),
                OnboardingSaveIntent::Step(_) => saved.onboarding.is_some(),
            };
            if accepted {
                self.live_settings.onboarding.error = None;
                if pending.intent == OnboardingSaveIntent::Complete {
                    self.live_settings.onboarding.completed_locally = true;
                    self.live_settings.onboarding.queued = None;
                    if self
                        .onboarding
                        .as_ref()
                        .is_some_and(crate::onboarding::Onboarding::is_live_first_run)
                    {
                        self.begin_finish_onboarding(window, cx);
                    }
                } else if let Some(next) = self.live_settings.onboarding.queued.take() {
                    self.send_live_onboarding_save(next, cx);
                }
                cx.notify();
                return true;
            }
        }
        self.live_settings.onboarding.queued = None;
        self.live_settings.onboarding.error = Some(
            self.theme
                .tr(
                    "Could not save setup progress. Check your local service and try again.",
                    "无法保存首启进度，请检查本机服务后重试。",
                )
                .to_owned(),
        );
        if !self
            .onboarding
            .as_ref()
            .is_some_and(crate::onboarding::Onboarding::is_live_first_run)
        {
            self.notice(
                self.theme
                    .tr("Could not save setup status.", "无法保存首启完成状态。"),
                cx,
            );
        }
        cx.notify();
        true
    }

    pub(super) fn handle_initial_live_onboarding(
        &mut self,
        saved: &Snapshot,
        startup_can_open: bool,
        cx: &mut Context<Self>,
    ) {
        let host_healthy = self.host.is_some()
            && !self.live_settings.failed
            && self.live.as_ref().is_some_and(|l| l.error.is_none());
        let active = &self.sessions[self.active];
        let can_open = startup_can_open
            && self.page == Page::Chat
            && self.overlay.is_none()
            && self.pane.is_none()
            && !self.split.is_split()
            && self.active == 0
            && active.is_draft()
            && !self.composer.has_pending_input(cx);
        match initial_action(
            &self.live_settings.onboarding,
            saved.onboarding.as_ref(),
            host_healthy,
            self.onboarding.is_some(),
            can_open,
        ) {
            InitialOnboardingAction::None => {}
            InitialOnboardingAction::PersistLocalComplete => {
                self.complete_live_onboarding(cx);
            }
            InitialOnboardingAction::Open(step) => {
                self.open_live_onboarding(step, cx);
            }
        }
    }

    pub(super) fn handle_external_onboarding_update(
        &mut self,
        wire: WireOnboarding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if wire.done {
            self.live_settings.onboarding.completed_locally = true;
            self.live_settings.onboarding.error = None;
            if self
                .onboarding
                .as_ref()
                .is_some_and(crate::onboarding::Onboarding::is_live_first_run)
            {
                self.finish_onboarding(window, cx);
            }
        }
    }

    /// Persist an explicit language choice made during `--live` first-run
    /// onboarding, even if a temporary CLI `--zh`/`--en` flag matched it.
    pub(crate) fn sync_live_onboarding_language(
        &mut self,
        mode: LanguagePref,
        cx: &mut Context<Self>,
    ) {
        self.settings.language = mode;
        if let Some(baseline) = self.live_settings.baseline.as_mut()
            && let Some(server_lang) = self
                .live_settings
                .server_baseline
                .as_ref()
                .and_then(|s| s.get("general"))
                .and_then(|g| g.get("language"))
                .cloned()
            && let Some(base_general) = baseline.get_mut("general").and_then(Value::as_object_mut)
        {
            base_general.insert("language".to_owned(), server_lang);
        }
        self.sync_live_settings(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn wire(done: bool, step: &str) -> WireOnboarding {
        WireOnboarding {
            done,
            step: step.to_owned(),
        }
    }

    #[test]
    fn fresh_live_profile_opens_at_welcome() {
        let state = LiveOnboardingState::new(true);
        let incoming = wire(false, "welcome");
        assert_eq!(
            initial_action(&state, Some(&incoming), true, false, true),
            InitialOnboardingAction::Open(LiveOnboardingStep::Welcome)
        );
    }

    #[test]
    fn unfinished_live_profile_resumes_agents_and_normalizes_upstream_steps() {
        let state = LiveOnboardingState::new(true);
        assert_eq!(
            initial_action(&state, Some(&wire(false, "agents")), true, false, true),
            InitialOnboardingAction::Open(LiveOnboardingStep::Agents)
        );
        for step in ["choose", "sign-in", "unexpected"] {
            assert_eq!(
                initial_action(&state, Some(&wire(false, step)), true, false, true),
                InitialOnboardingAction::Open(LiveOnboardingStep::Welcome)
            );
        }
    }

    #[test]
    fn completed_missing_or_non_live_never_opens() {
        let live_state = LiveOnboardingState::new(true);
        assert_eq!(
            initial_action(&live_state, Some(&wire(true, "agents")), true, false, true),
            InitialOnboardingAction::None
        );
        assert_eq!(
            initial_action(&live_state, None, true, false, true),
            InitialOnboardingAction::None
        );

        let non_live_state = LiveOnboardingState::new(false);
        assert_eq!(
            initial_action(
                &non_live_state,
                Some(&wire(false, "welcome")),
                true,
                false,
                true
            ),
            InitialOnboardingAction::None
        );
    }

    #[test]
    fn local_connect_persists_completion_without_reopening() {
        let mut state = LiveOnboardingState::new(false);
        state.mark_local_connected();
        assert_eq!(
            initial_action(&state, Some(&wire(false, "welcome")), true, false, true),
            InitialOnboardingAction::PersistLocalComplete
        );
        assert_eq!(
            initial_action(&state, Some(&wire(true, "welcome")), true, false, true),
            InitialOnboardingAction::None
        );
        // Even if the user already started typing or opened a session after connecting
        // from --local, completion is still persisted in the background.
        assert_eq!(
            initial_action(&state, Some(&wire(false, "welcome")), true, false, false),
            InitialOnboardingAction::PersistLocalComplete
        );
    }

    #[test]
    fn unhealthy_host_active_draft_or_completed_locally_blocks_opening() {
        let mut state = LiveOnboardingState::new(true);
        let incoming = wire(false, "welcome");
        assert_eq!(
            initial_action(&state, Some(&incoming), false, false, true),
            InitialOnboardingAction::None
        );
        assert_eq!(
            initial_action(&state, Some(&incoming), true, true, true),
            InitialOnboardingAction::None
        );
        assert_eq!(
            initial_action(&state, Some(&incoming), true, false, false),
            InitialOnboardingAction::None
        );
        state.completed_locally = true;
        assert_eq!(
            initial_action(&state, Some(&incoming), true, false, true),
            InitialOnboardingAction::None
        );
    }

    #[test]
    fn external_onboarding_update_respects_revision_guard() {
        let event = json!({
            "event": "updated",
            "revision": 4,
            "settings": {
                "onboarding": { "done": true, "step": "agents" }
            }
        });
        assert_eq!(
            external_onboarding_update(Some(4), &event),
            None,
            "stale or equal revision must be ignored"
        );
        assert_eq!(
            external_onboarding_update(Some(5), &event),
            None,
            "older revision must be ignored"
        );
        assert_eq!(
            external_onboarding_update(Some(3), &event),
            Some(wire(true, "agents"))
        );
    }

    #[test]
    fn queue_intent_never_downgrades_complete_to_step() {
        let mut queued = None;
        queue_intent(
            &mut queued,
            OnboardingSaveIntent::Step(LiveOnboardingStep::Agents),
        );
        assert_eq!(
            queued,
            Some(OnboardingSaveIntent::Step(LiveOnboardingStep::Agents))
        );
        queue_intent(&mut queued, OnboardingSaveIntent::Complete);
        assert_eq!(queued, Some(OnboardingSaveIntent::Complete));
        queue_intent(
            &mut queued,
            OnboardingSaveIntent::Step(LiveOnboardingStep::Welcome),
        );
        assert_eq!(queued, Some(OnboardingSaveIntent::Complete));
    }

    #[test]
    fn patch_payload_only_writes_onboarding_keys() {
        assert_eq!(
            patch_payload(OnboardingSaveIntent::Step(LiveOnboardingStep::Agents)),
            json!({ "action": "patch", "patch": { "onboarding": { "step": "agents" } } })
        );
        assert_eq!(
            patch_payload(OnboardingSaveIntent::Complete),
            json!({ "action": "patch", "patch": { "onboarding": { "done": true } } })
        );
    }

    #[test]
    fn snapshot_handles_missing_and_present_onboarding_field() {
        let payload = super::super::capture(&Settings::default());
        let legacy: Snapshot = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(legacy.onboarding, None);

        let mut with_ob = payload;
        with_ob["onboarding"] = json!({ "done": false, "step": "agents" });
        let parsed: Snapshot = serde_json::from_value(with_ob).unwrap();
        assert_eq!(parsed.onboarding, Some(wire(false, "agents")));
    }
}
