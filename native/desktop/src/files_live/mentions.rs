use super::{Action, Failure, Kind, Pending, Tree, Workspace, parent, relative_path};
use gpui::SharedString;
use std::collections::{HashMap, HashSet};

// Match the desktop mention menu. Apply the limit after filtering and ranking the index.
const LIMIT: usize = 50;
// Higher cap when browsing direct children of a folder so large folders stay browsable.
const BROWSE_LIMIT: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MentionItem {
    pub path: SharedString,
    pub folder: bool,
    pub accessed: bool,
}

pub(crate) struct Matches {
    query: String,
    browse_folder: Option<String>,
    access_fingerprint: u64,
    #[cfg_attr(not(any(test, feature = "visual-tests")), allow(dead_code))]
    pub paths: Vec<SharedString>,
    pub items: Vec<MentionItem>,
    pub more: bool,
    pub truncated: bool,
    pub folder_missing: bool,
}

fn is_safe_mention_path(path: &str) -> bool {
    relative_path("", path).as_deref() == Some(path)
        && !path.contains(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '-' | '_' | '.' | ' ')
}

fn score_mention_path(
    needle: &str,
    q_chars: &[char],
    display_lower: &str,
    folder: bool,
) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let clean_path = display_lower.trim_end_matches('/');
    let name_start = clean_path.rfind('/').map_or(0, |i| i + 1);
    let basename = &clean_path[name_start..];
    let query_trimmed = needle.trim_end_matches('/');

    // Fast exact/substring path gives strong, predictable priority for CJK, spaces, and paths.
    if let Some(pos) = display_lower.find(needle) {
        let mut score: i32 = 200;
        if display_lower == needle || (!query_trimmed.is_empty() && basename == query_trimmed) {
            score += 180;
        } else if !query_trimmed.is_empty() && basename.starts_with(query_trimmed) {
            score += 120;
        } else if pos == 0 {
            score += 90;
        } else if pos >= name_start {
            score += 60;
        }
        if pos == 0
            || display_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(is_separator)
        {
            score += 40;
        }
        if needle.ends_with('/') && folder {
            score += 30;
        }
        return Some(score - (display_lower.chars().count() as i32).min(120));
    }

    // Fallback ordered character subsequence match (UTF-8 safe, ignoring spaces in query).
    if q_chars.is_empty() {
        return Some(0);
    }
    // Reject non-matching paths without allocating Vec<char> on large repositories.
    let mut scan = display_lower.chars();
    for &qc in q_chars {
        scan.find(|&hc| hc == qc)?;
    }
    let hay: Vec<char> = display_lower.chars().collect();
    let name_char_start = display_lower[..name_start].chars().count();
    let mut positions = vec![0usize; q_chars.len()];
    let mut at = 0usize;
    for &qc in q_chars {
        let rel = hay[at..].iter().position(|&hc| hc == qc)?;
        at += rel + 1;
    }
    let mut back = at.saturating_sub(1);
    for i in (0..q_chars.len()).rev() {
        while hay[back] != q_chars[i] {
            back -= 1;
        }
        positions[i] = back;
        back = back.saturating_sub(1);
    }
    let mut score: i32 = 0;
    for (i, &idx) in positions.iter().enumerate() {
        score += 2;
        if i > 0 && positions[i - 1] + 1 == idx {
            score += 8;
        }
        if idx == 0 || is_separator(hay[idx - 1]) {
            score += 6;
        }
        if idx >= name_char_start {
            score += 4;
        }
    }
    Some(score - (hay.len() as i32).min(120))
}

fn build_access_weights(accessed_files: &[String]) -> (HashMap<&str, i32>, HashMap<&str, i32>) {
    let mut files: HashMap<&str, i32> = HashMap::new();
    let mut folders: HashMap<&str, i32> = HashMap::new();
    for (rank, raw) in accessed_files.iter().enumerate() {
        let path = raw.as_str();
        let recency = 64_i32.saturating_sub(rank as i32).max(8);
        files
            .entry(path)
            .and_modify(|w| *w = (*w + 4).min(96))
            .or_insert(recency);
        let mut ancestor = parent(path);
        let mut depth = 0_i32;
        while !ancestor.is_empty() {
            let folder_bonus = (32_i32.saturating_sub(rank as i32) - depth * 4).max(4);
            folders
                .entry(ancestor)
                .and_modify(|w| {
                    if folder_bonus > *w {
                        *w = folder_bonus;
                    }
                })
                .or_insert(folder_bonus);
            ancestor = parent(ancestor);
            depth += 1;
        }
    }
    (files, folders)
}

impl Tree {
    fn has_safe_folder(&self, folder: &str) -> bool {
        if !is_safe_mention_path(folder) {
            return false;
        }
        self.children.get(parent(folder)).is_some_and(|entries| {
            entries
                .iter()
                .any(|e| e.path.as_ref() == folder && e.kind == Kind::Folder && !e.ignored)
        })
    }

    fn match_mentions_in_folder(
        &self,
        query: &str,
        browse_folder: Option<&str>,
        accessed_files: &[String],
        access_fingerprint: u64,
    ) -> Matches {
        let needle = query.replace('\\', "/").to_lowercase();
        let q_chars: Vec<char> = needle.chars().filter(|c| !c.is_whitespace()).collect();
        let (file_weights, folder_weights) = build_access_weights(accessed_files);
        let empty_query = needle.is_empty();

        if let Some(folder) = browse_folder {
            if !self.has_safe_folder(folder) {
                return Matches {
                    query: query.to_owned(),
                    browse_folder: Some(folder.to_owned()),
                    access_fingerprint,
                    paths: Vec::new(),
                    items: Vec::new(),
                    more: false,
                    truncated: self.truncated,
                    folder_missing: true,
                };
            }

            if empty_query {
                let mut folders: Vec<MentionItem> = Vec::new();
                let mut files: Vec<MentionItem> = Vec::new();
                if let Some(entries) = self.children.get(folder) {
                    for entry in entries {
                        if entry.ignored || !is_safe_mention_path(&entry.path) {
                            continue;
                        }
                        match entry.kind {
                            Kind::Folder => {
                                let accessed = folder_weights.contains_key(entry.path.as_ref());
                                folders.push(MentionItem {
                                    path: entry.path.clone(),
                                    folder: true,
                                    accessed,
                                });
                            }
                            Kind::File => {
                                let accessed = file_weights.contains_key(entry.path.as_ref());
                                files.push(MentionItem {
                                    path: entry.path.clone(),
                                    folder: false,
                                    accessed,
                                });
                            }
                            Kind::External => {}
                        }
                    }
                }
                folders.sort_by_cached_key(|a| (a.path.to_lowercase(), a.path.clone()));
                files.sort_by_cached_key(|a| (a.path.to_lowercase(), a.path.clone()));
                let total = folders.len() + files.len();
                let more = total > BROWSE_LIMIT;
                let items: Vec<MentionItem> = folders
                    .into_iter()
                    .chain(files)
                    .take(BROWSE_LIMIT)
                    .collect();
                let paths = items.iter().map(|item| item.path.clone()).collect();
                return Matches {
                    query: query.to_owned(),
                    browse_folder: Some(folder.to_owned()),
                    access_fingerprint,
                    paths,
                    items,
                    more,
                    truncated: self.truncated,
                    folder_missing: false,
                };
            }

            // Non-empty query inside a browsed folder searches strictly within `folder/`.
            let prefix = format!("{folder}/");
            let prefix_len = prefix.len();
            let mut scored: Vec<(i32, bool, SharedString, bool)> = Vec::new();
            for (_, entry) in &self.names {
                if entry.ignored
                    || entry.kind != Kind::File
                    || !entry.path.starts_with(&prefix)
                    || !is_safe_mention_path(&entry.path)
                {
                    continue;
                }
                let rel_lower = entry.path[prefix_len..].to_lowercase();
                let Some(base_score) = score_mention_path(&needle, &q_chars, &rel_lower, false)
                else {
                    continue;
                };
                let access = file_weights.get(entry.path.as_ref()).copied().unwrap_or(0);
                scored.push((base_score + access, false, entry.path.clone(), access > 0));
            }
            let mut seen_folders: HashSet<&str> = HashSet::new();
            for entries in self.children.values() {
                for entry in entries {
                    if entry.ignored
                        || entry.kind != Kind::Folder
                        || !entry.path.starts_with(&prefix)
                        || !seen_folders.insert(entry.path.as_ref())
                        || !is_safe_mention_path(&entry.path)
                    {
                        continue;
                    }
                    let rel_display = format!("{}/", entry.path[prefix_len..].to_lowercase());
                    let Some(base_score) =
                        score_mention_path(&needle, &q_chars, &rel_display, true)
                    else {
                        continue;
                    };
                    let access = folder_weights
                        .get(entry.path.as_ref())
                        .copied()
                        .unwrap_or(0);
                    scored.push((base_score + access, true, entry.path.clone(), access > 0));
                }
            }
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.as_ref().cmp(b.2.as_ref()))
            });
            let more = scored.len() > LIMIT;
            scored.truncate(LIMIT);
            let paths = scored.iter().map(|(_, _, path, _)| path.clone()).collect();
            let items = scored
                .into_iter()
                .map(|(_, folder, path, accessed)| MentionItem {
                    path,
                    folder,
                    accessed,
                })
                .collect();
            return Matches {
                query: query.to_owned(),
                browse_folder: Some(folder.to_owned()),
                access_fingerprint,
                paths,
                items,
                more,
                truncated: self.truncated,
                folder_missing: false,
            };
        }

        let mut scored: Vec<(i32, bool, SharedString, bool)> = Vec::new();
        for (lower, entry) in &self.names {
            if entry.ignored || entry.kind != Kind::File || !is_safe_mention_path(&entry.path) {
                continue;
            }
            let base_score = if empty_query {
                0
            } else {
                let Some(score) = score_mention_path(&needle, &q_chars, lower, false) else {
                    continue;
                };
                score
            };
            let access = file_weights.get(entry.path.as_ref()).copied().unwrap_or(0);
            let total = if empty_query {
                access * 16
            } else {
                base_score + access
            };
            scored.push((total, false, entry.path.clone(), access > 0));
        }

        let mut seen_folders: HashSet<&str> = HashSet::new();
        for entries in self.children.values() {
            for entry in entries {
                if entry.ignored
                    || entry.kind != Kind::Folder
                    || !seen_folders.insert(entry.path.as_ref())
                    || !is_safe_mention_path(&entry.path)
                {
                    continue;
                }
                let base_score = if empty_query {
                    0
                } else {
                    let display_lower = format!("{}/", entry.path.to_lowercase());
                    let Some(score) = score_mention_path(&needle, &q_chars, &display_lower, true)
                    else {
                        continue;
                    };
                    score
                };
                let access = folder_weights
                    .get(entry.path.as_ref())
                    .copied()
                    .unwrap_or(0);
                let total = if empty_query {
                    access * 16
                } else {
                    base_score + access
                };
                scored.push((total, true, entry.path.clone(), access > 0));
            }
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.as_ref().cmp(b.2.as_ref()))
        });

        let more = scored.len() > LIMIT;
        scored.truncate(LIMIT);
        let paths = scored.iter().map(|(_, _, path, _)| path.clone()).collect();
        let items = scored
            .into_iter()
            .map(|(_, folder, path, accessed)| MentionItem {
                path,
                folder,
                accessed,
            })
            .collect();
        Matches {
            query: query.to_owned(),
            browse_folder: None,
            access_fingerprint,
            paths,
            items,
            more,
            truncated: self.truncated,
            folder_missing: false,
        }
    }

    #[cfg(test)]
    fn match_mentions(
        &self,
        query: &str,
        accessed_files: &[String],
        access_fingerprint: u64,
    ) -> Matches {
        self.match_mentions_in_folder(query, None, accessed_files, access_fingerprint)
    }

    #[cfg(test)]
    fn match_files(&self, query: &str) -> Matches {
        self.match_mentions(query, &[], 0)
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
    #[cfg(test)]
    pub(crate) fn prepare_mentions(&mut self, query: &str) -> bool {
        self.prepare_mentions_in_folder(query, None, &[], 0)
    }

    pub(crate) fn prepare_mentions_in_folder(
        &mut self,
        query: &str,
        browse_folder: Option<&str>,
        accessed_files: &[String],
        access_fingerprint: u64,
    ) -> bool {
        if !self.refresh
            && let Some(tree) = &mut self.tree
            && tree.mentions.as_ref().is_none_or(|m| {
                m.query != query
                    || m.browse_folder.as_deref() != browse_folder
                    || m.access_fingerprint != access_fingerprint
            })
        {
            tree.mentions = Some(tree.match_mentions_in_folder(
                query,
                browse_folder,
                accessed_files,
                access_fingerprint,
            ));
            return true;
        }
        false
    }

    #[cfg(any(test, feature = "visual-tests"))]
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
            .filter(|m| m.query == query && m.browse_folder.is_none()))
    }

    pub(crate) fn mentions_in_folder(
        &self,
        query: &str,
        browse_folder: Option<&str>,
        access_fingerprint: u64,
    ) -> Result<Option<&Matches>, Failure> {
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
            .filter(|m| {
                m.query == query
                    && m.browse_folder.as_deref() == browse_folder
                    && m.access_fingerprint == access_fingerprint
            }))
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
        let files: Vec<&str> = all
            .items
            .iter()
            .filter(|item| !item.folder)
            .map(|item| item.path.as_ref())
            .collect();
        let folders: Vec<&str> = all
            .items
            .iter()
            .filter(|item| item.folder)
            .map(|item| item.path.as_ref())
            .collect();
        assert_eq!(files, ["Src/Test file.rs", "src/说明.md"]);
        assert_eq!(folders, ["Src", "empty", "src"]);
        assert!(!all.more);
        assert_eq!(tree.match_files("src\\TEST").paths[0], "Src/Test file.rs");
        assert_eq!(tree.match_files("说明").paths[0], "src/说明.md");
        assert_eq!(tree.match_files("empty").items[0].path, "empty");
        assert!(tree.match_files("empty").items[0].folder);
        assert!(tree.match_files("private").paths.is_empty());
        assert!(tree.match_files("cache").paths.is_empty());
        assert!(tree.match_files("outside").paths.is_empty());
    }

    #[test]
    fn folder_browsing_lists_direct_children_handles_empty_and_rejects_unsafe_folders() {
        let tree = listing(
            &[
                "src/lib.rs",
                "src/panes/files.rs",
                "src/panes/git/live.rs",
                "docs/说明.md",
            ],
            false,
        );
        // Direct children of `src`: subfolder `src/panes` first, then direct file `src/lib.rs`
        // (never nested `src/panes/files.rs` or unrelated `docs/说明.md`).
        let direct = tree.match_mentions_in_folder("", Some("src"), &[], 0);
        assert!(!direct.folder_missing);
        let direct_pairs: Vec<(&str, bool)> = direct
            .items
            .iter()
            .map(|item| (item.path.as_ref(), item.folder))
            .collect();
        assert_eq!(direct_pairs, [("src/panes", true), ("src/lib.rs", false)]);

        // Filtering inside `src` only matches descendants of `src/`.
        let filtered = tree.match_mentions_in_folder("live", Some("src"), &[], 0);
        assert!(!filtered.folder_missing);
        assert_eq!(filtered.items.len(), 1);
        assert_eq!(filtered.items[0].path, "src/panes/git/live.rs");
        assert!(!filtered.items[0].folder);
        assert!(
            tree.match_mentions_in_folder("说明", Some("src"), &[], 0)
                .items
                .is_empty()
        );

        // Empty non-ignored folder is valid and empty (not missing).
        let empty = tree.match_mentions_in_folder("", Some("empty"), &[], 0);
        assert!(!empty.folder_missing);
        assert!(empty.items.is_empty());

        // Ignored, external, non-existent, and traversal folders fail closed as missing.
        for bad in ["cache", "outside", "missing", "../etc", "src/lib.rs"] {
            let miss = tree.match_mentions_in_folder("", Some(bad), &[], 0);
            assert!(miss.folder_missing, "expected missing for {bad}");
            assert!(miss.items.is_empty(), "expected empty items for {bad}");
        }
    }

    #[test]
    fn session_access_weights_boost_recent_files_and_parent_folders() {
        let tree = listing(&["a/alpha.rs", "z/target.rs", "src/panes/files.rs"], false);
        let accessed = vec!["src/panes/files.rs".to_owned(), "z/target.rs".to_owned()];
        let empty = tree.match_mentions("", &accessed, 42);
        assert_eq!(empty.items[0].path, "src/panes/files.rs");
        assert!(empty.items[0].accessed);
        assert!(!empty.items[0].folder);
        assert_eq!(empty.items[1].path, "z/target.rs");
        assert!(empty.items[1].accessed);
        // Ancestor folder of accessed file outranks untouched folders.
        let folder_order: Vec<&str> = empty
            .items
            .iter()
            .filter(|item| item.folder)
            .map(|item| item.path.as_ref())
            .collect();
        assert_eq!(folder_order[0], "src/panes");

        // Folder slash query prioritizes matching folder cleanly.
        let slash = tree.match_mentions("src/panes/", &accessed, 42);
        assert_eq!(slash.items[0].path, "src/panes");
        assert!(slash.items[0].folder);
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
