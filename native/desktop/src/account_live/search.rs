//! Keep the catalog in sync with the local account, including the two different
//! placements of the relay switch. Looking up a row must not refresh a profile
//! or start a cloud sync.
use super::{Account, Profile, collections::Collection};
use crate::Workbench;
use gpui::Context;

fn profile_row(id: &str, cloud: bool, profile: Option<&Profile>) -> bool {
    match id {
        "account" => cloud,
        "plan" => false,
        "devices" => cloud && profile.is_some_and(|p| p.plan.is_some() && p.devices.is_some()),
        "points" => cloud && profile.is_some_and(|p| p.points.is_some()),
        "subscription" => cloud && profile.is_some_and(|p| p.subscription != "none"),
        "storage" => {
            cloud
                && profile.is_some_and(|p| {
                    p.plan.is_some() && p.storage_bytes.is_some() && p.max_storage_bytes.is_some()
                })
        }
        _ => true,
    }
}

impl Workbench {
    pub(crate) fn prepare_account_catalog(&mut self, sync: bool, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || (!self.settings.use_kettu_cloud && !self.live_account.backends.external())
        {
            return;
        }
        self.load_live_account(cx);
        if sync && (self.live_account_signed_in() || self.live_account.backends.external()) {
            self.load_live_sync(cx);
        }
    }

    pub(crate) fn relay_push_on_remote_page(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && ((self.settings.use_kettu_cloud && self.live_account_signed_in())
                || self.live_account.backends.external())
            && self.live_account.sync.snapshot().is_some_and(|s| s.has_key)
    }

    pub(crate) fn account_setting_visible(&self, id: &str) -> bool {
        let cloud = self.settings.use_kettu_cloud;
        let account = self.live_account.account();
        let profile = match account {
            Some(Account::SignedIn(profile)) => Some(profile),
            _ => None,
        };
        let snapshot = self.live_account.sync.snapshot().filter(|_| {
            (cloud && profile.is_some() || self.live_account.backends.external())
                && !self.is_remote_workspace()
        });
        match id {
            "backend" if self.live_account.backends.has_choices() => !self.is_remote_workspace(),
            "relay-push" | "backend" => {
                self.relay_push_on_remote_page()
                    || (!self.is_remote_workspace()
                        && !self.live_account.backends.external()
                        && (!cloud
                            || self.demo
                            || matches!(account, Some(Account::SignedOut { .. }))))
            }
            "sync-key-handoff" | "live-sync-key-state" => snapshot.is_some(),
            "reset-vault" => self.reset_vault_visible(),
            "pending-gate" => snapshot
                .and_then(|s| s.workspace.as_ref())
                .is_some_and(|summary| !summary.approvals.is_empty()),
            "pending-conflicts" => snapshot
                .and_then(|s| s.workspace.as_ref())
                .is_some_and(|summary| !summary.conflicts.is_empty()),
            "bot-personas-backup-only" => snapshot
                .and_then(|s| s.preferences)
                .is_some_and(|p| p.collections.has(Collection::BotPersonas)),
            "domain-secrets" => snapshot.and_then(|s| s.preferences).is_some(),
            id if Collection::ALL.iter().any(|key| key.row() == id) => {
                snapshot.and_then(|s| s.preferences).is_some()
            }
            "auto-trust-handoff"
            | "require-executable-gate"
            | "live-sync-scope-included"
            | "live-sync-scope-client-prefs" => self.relay_push_on_remote_page(),
            "live-sync-quota" => snapshot.is_some_and(|s| s.used_bytes.is_some()),
            "live-sync-backups" => snapshot.is_some_and(|s| s.backup_count.is_some()),
            _ => profile_row(id, cloud, profile),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_results_follow_profile_entitlements_and_cloud_opt_out() {
        let mut profile: Profile = serde_json::from_value(serde_json::json!({
            "email": "test@example.invalid", "subscription": "none", "plainText": false,
            "devices": 0, "storageBytes": 1, "maxStorageBytes": 2, "points": 0
        }))
        .unwrap();
        assert!(profile_row("account", true, None));
        assert!(!profile_row("account", false, None));
        assert!(profile_row("points", true, Some(&profile)));
        assert!(!profile_row("devices", true, Some(&profile)));
        assert!(!profile_row("storage", true, Some(&profile)));
        assert!(!profile_row("subscription", true, Some(&profile)));
        profile.plan = Some("free".to_owned());
        assert!(!profile_row("plan", true, Some(&profile)));
        assert!(profile_row("devices", true, Some(&profile)));
        assert!(profile_row("storage", true, Some(&profile)));
        assert!(!profile_row("storage", false, Some(&profile)));
        profile.max_storage_bytes = None;
        assert!(!profile_row("storage", true, Some(&profile)));
        assert!(profile_row("sync", false, None));
    }
}
