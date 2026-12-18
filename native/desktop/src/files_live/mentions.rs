use super::{Action, Failure, Pending, Tree, Workspace, relative_path};
use gpui::SharedString;

// Match the desktop mention menu. Apply the limit after filtering the index.
const LIMIT: usize = 50;

pub(crate) struct Matches {
    query: String,
    pub paths: Vec<SharedString>,
    pub more: bool,
    pub truncated: bool,
}

impl Tree {
    fn match_files(&self, query: &str) -> Matches {
        let needle = query.replace('\\', "/").to_lowercase();
        let mut files = self.filter(&needle, false).filter(|entry| {
            // Never turn an absolute or ambiguous name into a different mention.
            let path = entry.path.as_ref();
            relative_path("", path).as_deref() == Some(path)
                && !path
                    .contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        });
        let paths = files.by_ref().take(LIMIT).map(|e| e.path.clone()).collect();
        Matches {
            query: query.to_owned(),
            paths,
            more: files.next().is_some(),
            truncated: self.truncated,
        }
    }
}

impl Workspace {
    // The Files pane and the composer share the root request and its background
    // parser. A draft can change project while its first list is still in flight.
    pub(crate) fn needs_mention_list(
        &mut self,
        project: &str,
        owner_current: impl Fn(usize) -> bool,
        retry: bool,
    ) -> bool {
        self.pending.retain(|_, p| {
            !matches!(p.action, Action::List) || (p.project == project && owner_current(p.id))
        });
        if self
            .pending
            .values()
            .any(|p| matches!(p.action, Action::List))
        {
            return false;
        }
        if self.tree.is_some() && self.watch_session.is_some_and(|id| !owner_current(id)) {
            self.refresh = true;
        }
        if self.refresh {
            if self.busy()
                || self
                    .pending
                    .values()
                    .any(|p| matches!(p.action, Action::Folder(_)))
            {
                return false;
            }
            self.reset_tree();
        }
        if retry {
            self.tree_error = None;
        }
        self.tree.is_none() && self.tree_error.is_none()
    }

    pub(crate) fn start_mention_list(&mut self, id: usize, project: String, token: Option<u32>) {
        if let Some(token) = token {
            self.pending.insert(
                token,
                Pending {
                    id,
                    project,
                    action: Action::List,
                },
            );
        } else {
            self.tree_error = Some(Failure::Disconnected);
        }
    }

    // Store just the current query on the tree that produced it. Replacing a
    // listing invalidates its rows even if the new tree has the same length.
    pub(crate) fn prepare_mentions(&mut self, query: &str) -> bool {
        if !self.refresh
            && let Some(tree) = &mut self.tree
            && tree.mentions.as_ref().is_none_or(|m| m.query != query)
        {
            tree.mentions = Some(tree.match_files(query));
            return true;
        }
        false
    }

    pub(crate) fn mentions(&self, query: &str) -> Result<Option<&Matches>, Failure> {
        if self.refresh {
            return Ok(None);
        }
        if let Some(error) = self.tree_error {
            return Err(error);
        }
        Ok(self
            .tree
            .as_ref()
            .and_then(|tree| tree.mentions.as_ref())
            .filter(|m| m.query == query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files_live::{Confirm, Document, State};
    use serde_json::json;

    fn listing(paths: &[&str], truncated: bool) -> Tree {
        Tree::parse(
            json!({
                "paths": paths, "folders": ["empty"], "ignored": ["secret.txt"],
                "ignoredFolders": ["cache"], "externalSymlinks": ["outside"],
                "truncated": truncated
            }),
            None,
        )
        .unwrap()
    }

    #[test]
    fn mentions_only_offer_safe_project_files_and_keep_their_spelling() {
        let mut tree = listing(
            &[
                "src/说明.md",
                "Src/Test file.rs",
                "../other.txt",
                "D:/other.txt",
                "/other.txt",
                "./other.txt",
                "src\\other.txt",
                "src/a\u{202e}txt",
                "src/.git/config",
                "src/<redacted>",
            ],
            false,
        );
        tree.merge(
            Tree::parse(
                json!({
                    "paths": ["cache/private"], "folders": [], "ignored": [],
                    "ignoredFolders": [], "externalSymlinks": [], "truncated": false
                }),
                Some("cache"),
            )
            .unwrap(),
        );
        let all = tree.match_files("");
        let paths: Vec<&str> = all.paths.iter().map(|p| p.as_ref()).collect();
        assert_eq!(paths, ["Src/Test file.rs", "src/说明.md"]);
        assert!(!all.more);
        assert_eq!(tree.match_files("src\\TEST").paths[0], "Src/Test file.rs");
        assert_eq!(tree.match_files("说明").paths[0], "src/说明.md");
        assert!(tree.match_files("private").paths.is_empty());
    }

    #[test]
    fn narrowing_searches_past_the_menu_limit_and_never_uses_old_rows() {
        let paths: Vec<_> = (0..=LIMIT).map(|n| format!("file-{n:03}.md")).collect();
        let paths: Vec<_> = paths.iter().map(String::as_str).collect();
        let mut ws = Workspace {
            tree: Some(listing(&paths, true)),
            ..Workspace::default()
        };
        assert!(ws.prepare_mentions(""));
        assert!(!ws.prepare_mentions(""));
        let all = ws.mentions("").unwrap().unwrap();
        assert_eq!(all.paths.len(), LIMIT);
        assert!(all.more && all.truncated);
        let last = paths[LIMIT];
        assert!(ws.mentions(last).unwrap().is_none());
        assert!(ws.prepare_mentions(last));
        let found = ws.mentions(last).unwrap().unwrap();
        assert_eq!(found.paths.len(), 1);
        assert_eq!(found.paths[0], last);
        assert!(!found.more && found.truncated);
        ws.tree = Some(listing(&["new.md"], false));
        assert!(ws.mentions(last).unwrap().is_none());
        assert!(ws.prepare_mentions(last));
        assert!(ws.mentions(last).unwrap().unwrap().paths.is_empty());
    }

    #[test]
    fn a_draft_can_request_the_first_list_and_share_it_with_files() {
        let mut ws = Workspace::default();
        assert!(ws.needs_mention_list("one", |_| true, false));
        ws.start_mention_list(3, "one".into(), Some(7));
        assert!(!ws.busy());
        assert!(!ws.needs_mention_list("one", |id| id == 3, false));
        assert!(ws.mentions("").unwrap().is_none());
        assert!(ws.claim(4, "one", 7).is_none());
        assert!(ws.claim(3, "two", 7).is_none());
        assert!(matches!(ws.claim(3, "one", 7), Some(Action::List)));
        ws.tree = Some(listing(&["src/main.rs"], false));
        assert!(!ws.needs_mention_list("one", |_| true, false));
        assert!(ws.prepare_mentions("main"));
        assert_eq!(
            ws.mentions("main").unwrap().unwrap().paths[0],
            "src/main.rs"
        );
        // When the watching draft changes project, this workspace no longer
        // receives file change events on that row. Rebind on the next mention.
        assert!(ws.needs_mention_list("one", |id| id != 3, false));
        assert!(ws.mentions("main").unwrap().is_none());
    }

    #[test]
    fn a_stale_list_or_disconnect_cannot_repopulate_the_menu() {
        let mut state = State::default();
        let ws = state.projects.entry(0).or_default();
        ws.start_mention_list(3, "one".into(), Some(7));
        assert!(ws.needs_mention_list("one", |_| false, false));
        ws.start_mention_list(4, "one".into(), Some(8));
        assert!(ws.claim(3, "one", 7).is_none());
        state.disconnect();
        let ws = state.projects.get_mut(&0).unwrap();
        assert!(ws.claim(4, "one", 8).is_none());
        assert!(ws.mentions("").unwrap().is_none());
    }

    #[test]
    fn a_failed_list_waits_for_explicit_retry_without_disturbing_an_editor() {
        let mut ws = Workspace::default();
        ws.documents.insert("open".into(), Document::Binary(42));
        ws.confirm = Some(Confirm::Discard {
            path: "open".into(),
            close: true,
        });
        for (token, action) in [
            (1, Action::Read("view".into())),
            (
                2,
                Action::Write {
                    path: "open".into(),
                    sent: "draft".into(),
                },
            ),
        ] {
            ws.pending.insert(
                token,
                Pending {
                    id: 3,
                    project: "repo".into(),
                    action,
                },
            );
        }
        ws.start_mention_list(3, "repo".into(), None);
        assert!(matches!(ws.mentions(""), Err(Failure::Disconnected)));
        assert!(!ws.needs_mention_list("repo", |_| true, false));
        assert!(ws.needs_mention_list("repo", |_| true, true));
        ws.start_mention_list(3, "repo".into(), Some(4));
        assert!(!ws.needs_mention_list("repo", |_| true, true));
        assert!(ws.mentions("").unwrap().is_none());
        assert!(ws.reading("view") && ws.saving("open"));
        assert!(matches!(
            ws.documents.get("open"),
            Some(Document::Binary(42))
        ));
        assert!(matches!(
            ws.confirm,
            Some(Confirm::Discard { close: true, .. })
        ));
    }
}
