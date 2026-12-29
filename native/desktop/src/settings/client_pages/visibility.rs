//! Runtime rows and their search targets share the same eligibility checks.
use crate::{
    Workbench,
    settings::{SearchResults, SectionId},
};
use gpui::Context;

fn active_sync_targets(results: &mut SearchResults) {
    for hit in &mut results.hits {
        if hit.section != SectionId::Account {
            continue;
        }
        match hit.row_id {
            "relay-push" => {
                hit.section = SectionId::Remote;
                hit.part = "";
                results.per_section[SectionId::Account.index()] -= 1;
                results.per_section[SectionId::Remote.index()] += 1;
            }
            "sync-key-handoff" => hit.row_id = "live-sync-key-state",
            _ => {}
        }
    }
}

impl Workbench {
    pub(in crate::settings) fn filter_client_settings(
        &mut self,
        results: &mut SearchResults,
        cx: &mut Context<Self>,
    ) {
        if results.per_section[SectionId::Account.index()] > 0 {
            self.prepare_account_catalog(results.hits.iter().any(|hit| hit.part == "sync"), cx);
        }
        if results
            .hits
            .iter()
            .any(|hit| hit.row_id == "notify-plugin-channels")
        {
            self.load_notification_channels(cx);
        }
        results.retain(|hit| match hit.section {
            SectionId::Account => self.account_setting_visible(hit.row_id),
            SectionId::Permissions if hit.row_id == "remembered-sites" => {
                !self.settings.browser_sites.is_empty()
            }
            SectionId::Conversation => self.settings.conversation_row_visible(hit.row_id),
            SectionId::Notifications => match hit.row_id {
                "notify-island" => true,
                "notify-dock-badge" => !cfg!(target_os = "linux"),
                "notify-plugin-channels" => self.notification_channels_visible(),
                _ => true,
            },
            _ => true,
        });
        if self.relay_push_on_remote_page() {
            active_sync_targets(results);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{SubPage, catalog::SearchHit};

    #[test]
    fn active_sync_moves_only_the_relay_and_preserves_result_counts() {
        let mut results = SearchResults::default();
        for row_id in ["relay-push", "sync-key-handoff", "backend"] {
            results.hits.push(SearchHit {
                key: row_id,
                item: None,
                section: SectionId::Account,
                row_id,
                part: "sync",
                title: ["", ""],
                description: ["", ""],
            });
        }
        results.per_section[SectionId::Account.index()] = 3;
        assert_eq!(results.hits[0].subpage(), Some(SubPage::CloudSync));
        active_sync_targets(&mut results);
        assert_eq!(results.hits[0].section, SectionId::Remote);
        assert_eq!(results.hits[0].subpage(), None);
        assert_eq!(results.per_section[SectionId::Remote.index()], 1);
        assert_eq!(results.per_section[SectionId::Account.index()], 2);
        assert_eq!(results.hits[1].row_id, "live-sync-key-state");
        assert_eq!(results.hits[2].subpage(), Some(SubPage::CloudSync));
        results.retain(|hit| hit.row_id != "relay-push");
        assert_eq!(results.per_section[SectionId::Remote.index()], 0);
    }
}
