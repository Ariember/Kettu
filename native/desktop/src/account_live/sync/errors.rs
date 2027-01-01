//! Attribute a failed mutation to its initiating control, even after a status push.
use super::{
    Decision, DialogKind, SyncAction, SyncPreferences, SyncProblem, SyncRequestError, SyncState,
    Transfer,
};
use crate::account_live::collections::Collection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::account_live) enum Choice {
    Master,
    Relay,
    AutoTrust,
    ExecutableGate,
    Settings,
    Client,
    Layout,
    Usage,
    Terminal,
    Collection(Collection),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::account_live) enum Target {
    #[default]
    Master,
    Preference(Choice),
    Onboarding,
    Key,
    Gate,
    Conflicts,
    BotBackups,
    Reset,
}

impl Target {
    fn changed(before: SyncPreferences, after: SyncPreferences) -> Self {
        // A parent switch can turn off several dependent choices in one request.
        let choice = if before.enabled != after.enabled {
            return Self::Master;
        } else if before.relay_push != after.relay_push {
            Choice::Relay
        } else if before.auto_trust_handoff != after.auto_trust_handoff {
            Choice::AutoTrust
        } else if before.executable_gate != after.executable_gate {
            Choice::ExecutableGate
        } else if before.settings != after.settings {
            Choice::Settings
        } else if before.client_prefs != after.client_prefs {
            Choice::Client
        } else if before.layout != after.layout {
            Choice::Layout
        } else if before.usage != after.usage {
            Choice::Usage
        } else if before.terminal != after.terminal {
            Choice::Terminal
        } else if let Some(key) = Collection::ALL
            .into_iter()
            .find(|&key| before.collections.has(key) != after.collections.has(key))
        {
            Choice::Collection(key)
        } else {
            return Self::Master;
        };
        Self::Preference(choice)
    }

    pub(super) fn for_action(action: SyncAction, before: Option<SyncPreferences>) -> Self {
        match action {
            SyncAction::Configure(after) => {
                before.map_or(Self::Master, |p| Self::changed(p, after))
            }
            SyncAction::ResetReview | SyncAction::ResetVault => Self::Reset,
            SyncAction::EnableFresh(_) | SyncAction::Create => Self::Onboarding,
            SyncAction::Handoff(..) | SyncAction::Copy | SyncAction::Restore => Self::Key,
            SyncAction::Gate(..) => Self::Gate,
            SyncAction::Review(Decision::Takeover, _) => Self::BotBackups,
            SyncAction::Review(Decision::Local | Decision::Remote | Decision::Both, _)
            | SyncAction::Rollback(_) => Self::Conflicts,
            SyncAction::Status | SyncAction::SyncNow | SyncAction::Review(..) => Self::Master,
        }
    }

    pub(in crate::account_live) fn for_dialog(kind: DialogKind) -> Option<Self> {
        match kind {
            DialogKind::Restore | DialogKind::Receive | DialogKind::Transfer => Some(Self::Key),
            DialogKind::Gate => Some(Self::Gate),
            DialogKind::Conflicts => Some(Self::Conflicts),
            DialogKind::Reset => Some(Self::Reset),
            DialogKind::Confirm => None,
        }
    }
}

impl SyncState {
    pub(super) fn local_error(&mut self, action: SyncAction, error: SyncRequestError) {
        self.error_target =
            Target::for_action(action, self.snapshot.as_ref().and_then(|s| s.preferences));
        self.request_error = Some(error);
        self.notice = None;
    }

    pub(in crate::account_live) fn request_error_for(
        &self,
        target: Target,
    ) -> Option<SyncRequestError> {
        self.request_error.filter(|_| self.error_target == target)
    }

    pub(in crate::account_live) fn problem_for(&self, target: Target) -> Option<SyncProblem> {
        let problem = self.snapshot.as_ref()?.problem?;
        // Review and key-generation changes are persistent state with their own recovery UI.
        let owner = if self.pending.is_some()
            || matches!(
                problem,
                SyncProblem::Review | SyncProblem::Generation | SyncProblem::VaultNotEmpty
            ) {
            Target::Master
        } else {
            self.error_target
        };
        (owner == target).then_some(problem)
    }

    pub(super) fn clear_dialog_error(&mut self, kind: DialogKind) {
        if Target::for_dialog(kind) == Some(self.error_target) {
            self.request_error = None;
            self.error_target = Target::Master;
        }
    }

    pub(super) fn failed_dialog(&self, action: SyncAction) -> Option<DialogKind> {
        if self.request_error.is_none() && self.problem_for(self.error_target).is_none() {
            return None;
        }
        match action {
            SyncAction::Gate(..) => Some(DialogKind::Gate),
            SyncAction::Restore => Some(DialogKind::Restore),
            SyncAction::Handoff(Transfer::Request, _) => Some(DialogKind::Receive),
            SyncAction::Handoff(..) => Some(DialogKind::Transfer),
            SyncAction::Review(..) | SyncAction::Rollback(_)
                if self.error_target == Target::Conflicts =>
            {
                Some(DialogKind::Conflicts)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn preferences() -> SyncPreferences {
        serde_json::from_value(json!({
            "enabled": true, "relayPush": true, "settings": true, "clientPrefs": false,
            "layout": true, "usage": true, "terminal": true
        }))
        .unwrap()
    }

    #[test]
    fn attributes_dependent_changes_to_the_parent_and_individual_domains_to_their_own_row() {
        let before = preferences();
        let after = SyncPreferences {
            settings: false,
            layout: false,
            usage: false,
            terminal: false,
            ..before
        };
        assert_eq!(
            Target::for_action(SyncAction::Configure(after), Some(before)),
            Target::Preference(Choice::Settings)
        );
        let mut next = before;
        next.collections.toggle(Collection::Skills);
        assert_eq!(
            Target::for_action(SyncAction::Configure(next), Some(before)),
            Target::Preference(Choice::Collection(Collection::Skills))
        );
        assert_eq!(
            Target::for_action(SyncAction::Review(Decision::Takeover, 0), None),
            Target::BotBackups
        );
    }

    #[test]
    fn opening_an_unrelated_dialog_does_not_move_or_clear_an_error() {
        let mut state = SyncState::default();
        state.local_error(
            SyncAction::Gate(Decision::Reject, 1),
            SyncRequestError::Conflict,
        );
        state.clear_dialog_error(DialogKind::Restore);
        assert_eq!(
            state.request_error_for(Target::Gate),
            Some(SyncRequestError::Conflict)
        );
        assert_eq!(state.request_error_for(Target::Master), None);
        assert_eq!(state.request_error_for(Target::Key), None);
        state.clear_dialog_error(DialogKind::Gate);
        assert_eq!(state.request_error(), None);
    }
}
