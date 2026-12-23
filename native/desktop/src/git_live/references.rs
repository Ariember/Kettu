//! Live GitHub issue/PR reference search models shared by the Git pane and composer `#` picker.
#![allow(dead_code)] // Exposed for Git pane and composer `#` menu wiring.

use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitHubRepoRef {
    pub owner: String,
    pub repo: String,
}

impl GitHubRepoRef {
    pub(crate) fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub(crate) fn same_repo(&self, owner: &str, repo: &str) -> bool {
        self.owner.eq_ignore_ascii_case(owner) && self.repo.eq_ignore_ascii_case(repo)
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReferenceKind {
    Issue,
    Pull,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReferenceItem {
    pub kind: ReferenceKind,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    #[serde(default)]
    pub updated_at: u64,
}

impl ReferenceItem {
    pub(crate) fn short_label(&self) -> String {
        format!("#{}", self.number)
    }

    pub(crate) fn repo_slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Formats the `#` reference text to insert into the composer, matching upstream
    /// (`#123` for the active repo, or `owner/repo#123` when referencing another repo).
    pub(crate) fn insertion_text(&self, current_repo: Option<&GitHubRepoRef>) -> String {
        if current_repo.is_some_and(|r| r.same_repo(&self.owner, &self.repo)) {
            format!("#{}", self.number)
        } else {
            format!("{}/{}#{}", self.owner, self.repo, self.number)
        }
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReferenceUnavailableReason {
    #[serde(rename = "gh-missing")]
    GhMissing,
    #[serde(rename = "gh-signed-out")]
    GhSignedOut,
    #[serde(rename = "timeout")]
    Timeout,
    #[serde(rename = "failed")]
    Failed,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum ReferenceSearchResponse {
    #[serde(rename_all = "camelCase")]
    Ok {
        #[serde(default)]
        items: Vec<ReferenceItem>,
        #[serde(default)]
        partial_failure: bool,
    },
    Unavailable {
        reason: ReferenceUnavailableReason,
    },
}

#[derive(Default, Clone, Debug)]
pub(crate) struct ReferenceSearchState {
    pub open: bool,
    pub loaded: bool,
    pub loading: bool,
    pub query: String,
    pub items: Vec<ReferenceItem>,
    pub unavailable: Option<ReferenceUnavailableReason>,
    pub partial_failure: bool,
    pub seq: u64,
}

impl ReferenceSearchState {
    pub(crate) fn clear(&mut self) {
        self.loaded = false;
        self.loading = false;
        self.items.clear();
        self.unavailable = None;
        self.partial_failure = false;
    }

    pub(crate) fn apply(&mut self, response: ReferenceSearchResponse) {
        self.loaded = true;
        self.loading = false;
        match response {
            ReferenceSearchResponse::Ok {
                items,
                partial_failure,
            } => {
                self.items = items;
                self.unavailable = None;
                self.partial_failure = partial_failure;
            }
            ReferenceSearchResponse::Unavailable { reason } => {
                self.items.clear();
                self.unavailable = Some(reason);
                self.partial_failure = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_reference_search_responses_and_formats_insertions() {
        let ok: ReferenceSearchResponse = serde_json::from_value(json!({
            "kind": "ok",
            "partialFailure": true,
            "items": [
                {
                    "kind": "pull",
                    "owner": "octo",
                    "repo": "kettu",
                    "number": 42,
                    "title": "Add merge options",
                    "url": "https://github.com/octo/kettu/pull/42",
                    "state": "open",
                    "updatedAt": 1700000000000u64
                }
            ]
        }))
        .expect("ok response");
        let mut state = ReferenceSearchState::default();
        state.apply(ok);
        assert!(state.loaded);
        assert!(state.partial_failure);
        assert_eq!(state.items.len(), 1);
        let cur = GitHubRepoRef {
            owner: "octo".into(),
            repo: "kettu".into(),
        };
        assert_eq!(state.items[0].insertion_text(Some(&cur)), "#42");
        let other = GitHubRepoRef {
            owner: "other".into(),
            repo: "repo".into(),
        };
        assert_eq!(state.items[0].insertion_text(Some(&other)), "octo/kettu#42");

        let unavail: ReferenceSearchResponse = serde_json::from_value(json!({
            "kind": "unavailable",
            "reason": "gh-signed-out"
        }))
        .expect("unavailable response");
        state.apply(unavail);
        assert_eq!(
            state.unavailable,
            Some(ReferenceUnavailableReason::GhSignedOut)
        );
        assert!(state.items.is_empty());
    }
}
