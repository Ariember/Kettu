//! Pure state and helpers for multi-root Files workspaces.
//! Single-folder projects resolve to a single root and keep zero behavioral or visual changes.

use super::{Entry, Failure, Kind, Note, Tree, strip_host_prefix};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceRoot {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub hint: Option<String>,
    pub label: String,
    pub is_primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedRootTab<'a> {
    pub root: &'a str,
    pub path: &'a str,
    pub is_external: bool,
}

fn split_host_prefix(raw: &str) -> (&str, &str) {
    let bare = strip_host_prefix(raw);
    let prefix_len = raw.len().saturating_sub(bare.len());
    (&raw[..prefix_len], bare)
}

fn is_windows_bare(bare: &str) -> bool {
    let bytes = bare.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || bare.starts_with(r"\\")
}

fn normalize_root_key(raw: &str) -> String {
    let (prefix, bare) = split_host_prefix(raw);
    let trimmed = bare.trim_end_matches(['/', '\\']);
    let body = if trimmed.is_empty() { bare } else { trimmed };
    if is_windows_bare(body) {
        format!("{prefix}{}", body.replace('\\', "/").to_lowercase())
    } else {
        format!("{prefix}{body}")
    }
}

fn same_root_path(a: &str, b: &str) -> bool {
    normalize_root_key(a) == normalize_root_key(b)
}

fn root_basename(folder_path: &str) -> &str {
    let bare = strip_host_prefix(folder_path).trim_end_matches(['/', '\\']);
    match bare.rfind(['/', '\\']) {
        Some(idx) if idx + 1 < bare.len() => &bare[idx + 1..],
        _ => bare,
    }
}

/// Encodes a file tab id for a file under a secondary workspace root (`root\0rel_path`),
/// keeping plain `rel_path` for the primary project root.
pub(crate) fn root_file_tab_id(primary: &str, root: &str, rel_path: &str) -> String {
    if root.is_empty() || same_root_path(primary, root) {
        rel_path.to_owned()
    } else {
        format!("{root}\0{rel_path}")
    }
}

/// Extracts `{ root, path, is_external }` from a plain or NUL-encoded tab id.
pub(crate) fn parse_root_file_tab_id<'a>(primary: &'a str, tab_id: &'a str) -> ParsedRootTab<'a> {
    if let Some((root, path)) = tab_id.split_once('\0')
        && !root.is_empty()
        && !path.is_empty()
        && !path.contains('\0')
    {
        return ParsedRootTab {
            root,
            path,
            is_external: !same_root_path(root, primary),
        };
    }
    ParsedRootTab {
        root: primary,
        path: tab_id,
        is_external: false,
    }
}

/// User-visible path for a workspace file: plain relative path for the primary root, or
/// `<folderName>/<relativePath>` for an attached root. Never leaks internal NUL separators.
pub(crate) fn root_file_display_path(primary: &str, tab_id: &str) -> String {
    let parsed = parse_root_file_tab_id(primary, tab_id);
    if !parsed.is_external {
        return parsed.path.to_owned();
    }
    let folder = root_basename(parsed.root);
    if folder.is_empty() {
        parsed.path.to_owned()
    } else {
        format!("{folder}/{}", parsed.path)
    }
}

#[derive(Clone)]
pub(crate) enum MultiRootRow {
    RootHeader {
        root: WorkspaceRoot,
        expanded: bool,
        loading: bool,
        error: Option<Failure>,
    },
    Entry {
        root: WorkspaceRoot,
        entry: Entry,
        depth: usize,
        expanded: bool,
        note: Option<Note>,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct MultiRootBuildCtx<'a> {
    pub primary_root: &'a str,
    pub primary_tree: Option<&'a Tree>,
    pub primary_expanded: &'a BTreeSet<String>,
    pub primary_folder_errors: &'a HashMap<String, Failure>,
    pub show_ignored: bool,
    pub query: &'a str,
    pub limit: usize,
}

#[derive(Default)]
pub(crate) struct MultiRootState {
    pub roots: Vec<WorkspaceRoot>,
    pub loaded: bool,
    pub expanded_roots: BTreeSet<String>,
    pub secondary_trees: HashMap<String, Tree>,
    pub secondary_expanded: HashMap<String, BTreeSet<String>>,
    pub secondary_errors: HashMap<String, Failure>,
    pub secondary_folder_errors: HashMap<String, HashMap<String, Failure>>,
}

impl MultiRootState {
    pub(crate) fn clear(&mut self) {
        self.roots.clear();
        self.loaded = false;
        self.expanded_roots.clear();
        self.secondary_trees.clear();
        self.secondary_expanded.clear();
        self.secondary_errors.clear();
        self.secondary_folder_errors.clear();
    }

    pub(crate) fn is_multi(&self) -> bool {
        self.roots.len() > 1
    }

    pub(crate) fn set_roots(&mut self, roots: Vec<WorkspaceRoot>) {
        self.loaded = true;
        let valid: BTreeSet<String> = roots.iter().map(|r| r.path.clone()).collect();
        self.secondary_trees.retain(|k, _| valid.contains(k));
        self.secondary_expanded.retain(|k, _| valid.contains(k));
        self.secondary_errors.retain(|k, _| valid.contains(k));
        self.secondary_folder_errors
            .retain(|k, _| valid.contains(k));
        self.expanded_roots.retain(|k| valid.contains(k));
        if self.expanded_roots.is_empty()
            && let Some(primary) = roots.iter().find(|r| r.is_primary).or(roots.first())
        {
            self.expanded_roots.insert(primary.path.clone());
        }
        self.roots = roots;
    }

    pub(crate) fn is_root_expanded(&self, root_path: &str) -> bool {
        self.expanded_roots.contains(root_path)
    }

    pub(crate) fn toggle_root(&mut self, root_path: &str) -> bool {
        if self.expanded_roots.remove(root_path) {
            false
        } else {
            self.expanded_roots.insert(root_path.to_owned());
            true
        }
    }

    pub(crate) fn toggle_secondary_folder(&mut self, root_path: &str, folder: &str) -> bool {
        let set = self
            .secondary_expanded
            .entry(root_path.to_owned())
            .or_default();
        if set.remove(folder) {
            false
        } else {
            set.insert(folder.to_owned());
            true
        }
    }

    pub(crate) fn build_rows(&self, ctx: &MultiRootBuildCtx<'_>) -> (Vec<MultiRootRow>, usize) {
        let MultiRootBuildCtx {
            primary_root,
            primary_tree,
            primary_expanded,
            primary_folder_errors,
            show_ignored,
            query,
            limit,
        } = *ctx;
        if !query.is_empty() {
            let mut total = 0usize;
            let mut ranked: Vec<(i32, bool, WorkspaceRoot, Entry)> = Vec::new();
            for root in &self.roots {
                let tree = if same_root_path(&root.path, primary_root) {
                    primary_tree
                } else {
                    self.secondary_trees.get(&root.path)
                };
                let Some(tree) = tree else { continue };
                let (matches, root_total) = tree.filter_ranked(query, show_ignored, limit);
                total += root_total;
                for (rank_idx, entry) in matches.into_iter().enumerate() {
                    let score = (limit.saturating_sub(rank_idx)) as i32;
                    ranked.push((score, root.is_primary, root.clone(), entry));
                }
            }
            ranked.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.3.path.cmp(&b.3.path))
                    .then_with(|| a.2.label.cmp(&b.2.label))
            });
            let out = ranked
                .into_iter()
                .take(limit)
                .map(|(_, _, root, entry)| MultiRootRow::Entry {
                    root,
                    entry,
                    depth: 0,
                    expanded: false,
                    note: None,
                })
                .collect();
            return (out, total);
        }

        let empty_set = BTreeSet::new();
        let empty_errs = HashMap::new();
        let mut out = Vec::new();
        for root in &self.roots {
            let is_primary = same_root_path(&root.path, primary_root);
            let expanded = self.is_root_expanded(&root.path);
            let tree = if is_primary {
                primary_tree
            } else {
                self.secondary_trees.get(&root.path)
            };
            let error = if is_primary {
                None
            } else {
                self.secondary_errors.get(&root.path).copied()
            };
            let loading = expanded && tree.is_none() && error.is_none();
            out.push(MultiRootRow::RootHeader {
                root: root.clone(),
                expanded,
                loading,
                error,
            });
            if !expanded {
                continue;
            }
            let Some(tree) = tree else {
                continue;
            };
            let folder_expanded = if is_primary {
                primary_expanded
            } else {
                self.secondary_expanded
                    .get(&root.path)
                    .unwrap_or(&empty_set)
            };
            let folder_errors = if is_primary {
                primary_folder_errors
            } else {
                self.secondary_folder_errors
                    .get(&root.path)
                    .unwrap_or(&empty_errs)
            };
            let mut stack = Vec::new();
            if let Some(top) = tree.children.get("") {
                stack.extend(top.iter().rev().map(|e| (e, 1usize)));
            }
            while let Some((entry, depth)) = stack.pop() {
                if entry.ignored && !show_ignored {
                    continue;
                }
                let path = &*entry.path;
                let dir_expanded = entry.kind == Kind::Folder && folder_expanded.contains(path);
                let retry = dir_expanded && folder_errors.contains_key(path);
                let note = if entry.kind == Kind::External {
                    Some(Note::Outside)
                } else if retry {
                    Some(Note::Retry)
                } else if dir_expanded
                    && (tree.lazy.contains(path) || tree.partial_folders.contains(path))
                    && !tree.children.contains_key(path)
                {
                    Some(Note::Loading)
                } else if dir_expanded && tree.children.get(path).is_none_or(Vec::is_empty) {
                    Some(Note::Empty)
                } else {
                    None
                };
                out.push(MultiRootRow::Entry {
                    root: root.clone(),
                    entry: entry.clone(),
                    depth,
                    expanded: dir_expanded,
                    note,
                });
                if dir_expanded && let Some(children) = tree.children.get(path) {
                    stack.extend(children.iter().rev().map(|e| (e, depth + 1)));
                }
            }
        }
        (out, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_parses_and_displays_multi_root_tab_ids_without_leaking_nul() {
        let primary = "/srv/alpha/api";
        let secondary = "/srv/beta/shared";
        assert_eq!(
            root_file_tab_id(primary, primary, "src/lib.rs"),
            "src/lib.rs"
        );
        let tab = root_file_tab_id(primary, secondary, "src/mod.rs");
        assert_eq!(tab, "/srv/beta/shared\0src/mod.rs");
        let parsed = parse_root_file_tab_id(primary, &tab);
        assert_eq!(parsed.root, secondary);
        assert_eq!(parsed.path, "src/mod.rs");
        assert!(parsed.is_external);
        let display = root_file_display_path(primary, &tab);
        assert_eq!(display, "shared/src/mod.rs");
        assert!(!display.contains('\0'));
    }

    #[test]
    fn compares_windows_and_remote_roots_safely() {
        assert!(same_root_path(r"E:\Code\Kettu\", "e:/code/kettu"));
        assert!(!same_root_path("/srv/Api", "/srv/api"));
        assert!(!same_root_path(
            "kettu-host:0123456789abcdef0123456789abcdef:/srv/api",
            "kettu-host:fedcba9876543210fedcba9876543210:/srv/api"
        ));
    }

    #[test]
    fn builds_multi_root_rows_and_ranks_cross_root_queries() {
        let mut state = MultiRootState::default();
        let primary = "/srv/alpha/api";
        let secondary = "/srv/beta/api";
        state.set_roots(vec![
            WorkspaceRoot {
                path: primary.into(),
                name: "api".into(),
                hint: Some("alpha".into()),
                label: "alpha/api".into(),
                is_primary: true,
            },
            WorkspaceRoot {
                path: secondary.into(),
                name: "api".into(),
                hint: Some("beta".into()),
                label: "beta/api".into(),
                is_primary: false,
            },
        ]);
        assert!(state.is_multi());
        assert!(state.is_root_expanded(primary));
        assert!(!state.is_root_expanded(secondary));

        let primary_tree = Tree::parse(
            json!({ "paths": ["src/main.rs"], "folders": ["src"], "ignored": [], "ignoredFolders": [] }),
            None,
        )
        .expect("primary tree");
        let secondary_tree = Tree::parse(
            json!({ "paths": ["lib/main.rs"], "folders": ["lib"], "ignored": [], "ignoredFolders": [] }),
            None,
        )
        .expect("secondary tree");
        state
            .secondary_trees
            .insert(secondary.into(), secondary_tree);

        let empty_expanded = BTreeSet::new();
        let empty_errors = HashMap::new();
        let (rows, _) = state.build_rows(&MultiRootBuildCtx {
            primary_root: primary,
            primary_tree: Some(&primary_tree),
            primary_expanded: &empty_expanded,
            primary_folder_errors: &empty_errors,
            show_ignored: false,
            query: "",
            limit: 50,
        });
        // Primary header + src folder (not expanded) + secondary header (collapsed).
        assert_eq!(rows.len(), 3);

        let (filtered, total) = state.build_rows(&MultiRootBuildCtx {
            primary_root: primary,
            primary_tree: Some(&primary_tree),
            primary_expanded: &empty_expanded,
            primary_folder_errors: &empty_errors,
            show_ignored: false,
            query: "main",
            limit: 50,
        });
        assert_eq!(total, 2);
        assert_eq!(filtered.len(), 2);
    }
}
