//! Project-scoped live Files state. Nothing in this module accesses the filesystem.
mod conflict;
mod mentions;
mod preview;
mod search;

pub(crate) use conflict::{DiskStatus, evaluate_probe, short_version};
pub(crate) use mentions::Matches;
pub(crate) use preview::{
    DecodedPreview, ImageDoc, MediaDoc, MediaKind, PreviewReason, decode_preview,
    is_media_preview_path,
};
pub(crate) use search::{SearchRow, SearchState, SearchStatus, parse_search, split_highlight};

use gpui::{Entity, SharedString, Subscription, UniformListScrollHandle};
use gpui_component::input::EditorState;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

#[derive(Default)]
pub(crate) struct State {
    pub projects: HashMap<usize, Workspace>,
}

impl State {
    pub(crate) fn disconnect(&mut self) {
        for workspace in self.projects.values_mut() {
            workspace.pending.clear();
            workspace.reset_tree();
            workspace.search.clear();
            workspace.pending_lines.clear();
            workspace.clipboard = None;
            workspace.cancel_delete();
            workspace.confirm = None;
            workspace.stale_docs.clear();
            workspace.stale_probes.clear();
            workspace.pending_reveal = None;
            workspace.documents.retain(|_, doc| doc.dirty());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileClipboard {
    pub path: String,
    pub cut: bool,
}

#[derive(Default)]
pub(crate) struct Workspace {
    pub tree: Option<Tree>,
    // Files delivers change events to the session that last listed this project.
    watch_session: Option<usize>,
    pub tree_error: Option<Failure>,
    pub folder_errors: HashMap<String, Failure>,
    pub pending: HashMap<u32, Pending>,
    pub documents: HashMap<String, Document>,
    pub stale_docs: BTreeSet<String>,
    pub stale_probes: BTreeSet<String>,
    pub pending_lines: HashMap<String, u32>,
    pub pending_reveal: Option<String>,
    pub filter_cursor: usize,
    pub filter_total: usize,
    pub search: SearchState,
    pub clipboard: Option<FileClipboard>,
    pub error: Option<Failure>,
    pub confirm: Option<Confirm>,
    pub delete_generation: u64,
    pub scroll: UniformListScrollHandle,
    pub refresh: bool,
    pub wide: Option<bool>,
    pub visible: Option<Visible>,
}

pub(crate) struct Pending {
    pub id: usize,
    pub project: String,
    pub action: Action,
}

pub(crate) enum Action {
    List,
    Folder(String),
    Read(String),
    Probe(String),
    Preview(String),
    Search(String),
    Write {
        path: String,
        sent: SharedString,
    },
    Create {
        path: String,
        folder: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Copy {
        folder: String,
    },
    PrepareDelete {
        path: String,
        permanently: bool,
        generation: u64,
    },
    Delete {
        path: String,
        permanently: bool,
    },
    Reveal,
}

pub(crate) enum Confirm {
    Delete {
        id: usize,
        project: String,
        path: String,
        nonce: String,
        permanently: bool,
        generation: u64,
    },
    Discard {
        path: String,
        close: bool,
    },
    Overwrite {
        path: String,
        disk_version: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Conflict,
    Taken,
    Invalid,
    Restricted,
    Unavailable,
    Missing,
    Large,
    Disconnected,
    Changed,
    Dirty,
    TrashUnavailable,
    TrashFailed,
    DeleteFailed,
    RevealUnavailable,
    RevealFailed,
    Failed,
}

impl Failure {
    pub fn from_code(code: &str) -> Self {
        match code {
            "conflict" => Self::Conflict,
            "invalid_path" | "invalid_request" => Self::Invalid,
            "operation_restricted" => Self::Restricted,
            "unavailable" => Self::Unavailable,
            "not_found" => Self::Missing,
            "text_too_long" => Self::Large,
            "session_closed" | "project_unavailable" => Self::Disconnected,
            _ => Self::Failed,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum Content {
    Text {
        text: String,
        size: u64,
        version: Option<String>,
        redacted: bool,
    },
    Binary {
        size: u64,
    },
    TooLarge {
        size: u64,
        #[serde(default)]
        limit: Option<u64>,
    },
}

#[derive(Deserialize)]
pub(crate) struct Saved {
    pub version: String,
    pub size: u64,
}

#[derive(Deserialize)]
pub(crate) struct Copied {
    pub paths: Vec<String>,
}

pub(crate) enum Document {
    Text(Text),
    Image(ImageDoc),
    Media(MediaDoc),
    Binary(u64),
    TooLarge { size: u64, limit: Option<u64> },
    Failed(Failure),
}

pub(crate) struct Text {
    pub editor: Entity<EditorState>,
    pub _subscription: Subscription,
    pub version: Option<String>,
    pub baseline: SharedString,
    pub size: u64,
    pub dirty: bool,
    pub redacted: bool,
    pub error: Option<Failure>,
    pub disk_status: Option<DiskStatus>,
}

impl Document {
    pub fn dirty(&self) -> bool {
        matches!(self, Self::Text(text) if text.dirty)
    }
}

pub(crate) fn inside(path: &str, parent: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|s| s.starts_with('/'))
}

impl Workspace {
    pub fn reset_tree(&mut self) {
        self.tree = None;
        self.watch_session = None;
        self.visible = None;
        self.tree_error = None;
        self.folder_errors.clear();
        self.pending
            .retain(|_, p| !matches!(p.action, Action::List | Action::Folder(_)));
        self.refresh = false;
    }

    pub fn busy(&self) -> bool {
        self.pending.values().any(|p| {
            !matches!(
                p.action,
                Action::List
                    | Action::Folder(_)
                    | Action::Read(_)
                    | Action::Probe(_)
                    | Action::Preview(_)
                    | Action::Search(_)
                    | Action::Reveal
            )
        })
    }

    pub fn revealing(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.action, Action::Reveal))
    }

    pub fn preparing_delete(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.action, Action::PrepareDelete { .. }))
    }

    pub fn deleting_mode(&self) -> Option<bool> {
        self.pending.values().find_map(|p| match p.action {
            Action::Delete { permanently, .. } => Some(permanently),
            _ => None,
        })
    }

    pub fn begin_delete_prepare(&mut self) -> u64 {
        self.cancel_delete();
        self.delete_generation
    }

    pub fn cancel_delete(&mut self) {
        self.delete_generation = self.delete_generation.wrapping_add(1);
        self.pending
            .retain(|_, p| !matches!(p.action, Action::PrepareDelete { .. }));
        if matches!(self.confirm, Some(Confirm::Delete { .. })) {
            self.confirm = None;
        }
    }

    pub fn accept_delete_prepare(
        &mut self,
        id: usize,
        project: String,
        path: String,
        permanently: bool,
        generation: u64,
        nonce: String,
    ) -> bool {
        if generation != self.delete_generation || nonce.is_empty() {
            return false;
        }
        self.confirm = Some(Confirm::Delete {
            id,
            project,
            path,
            nonce,
            permanently,
            generation,
        });
        true
    }

    pub fn take_delete_confirm(
        &mut self,
        id: usize,
        project: &str,
        path: &str,
        permanently: bool,
    ) -> Option<String> {
        let matches = matches!(
            &self.confirm,
            Some(Confirm::Delete {
                id: cid,
                project: cproj,
                path: cpath,
                permanently: cperm,
                generation,
                ..
            }) if *cid == id
                && cproj == project
                && cpath == path
                && *cperm == permanently
                && *generation == self.delete_generation
        );
        if !matches {
            if matches!(self.confirm, Some(Confirm::Delete { .. })) {
                self.cancel_delete();
            }
            return None;
        }
        let Some(Confirm::Delete { nonce, .. }) = self.confirm.take() else {
            return None;
        };
        self.delete_generation = self.delete_generation.wrapping_add(1);
        Some(nonce)
    }

    pub fn saving(&self, path: &str) -> bool {
        self.pending
            .values()
            .any(|p| matches!(&p.action, Action::Write{path: file, ..} if file == path))
    }

    pub fn reading(&self, path: &str) -> bool {
        self.pending.values().any(|p| {
            matches!(
                &p.action,
                Action::Read(file) | Action::Preview(file) if file == path
            )
        })
    }

    pub fn probing(&self, path: &str) -> bool {
        self.pending
            .values()
            .any(|p| matches!(&p.action, Action::Probe(file) if file == path))
    }

    pub fn searching(&self, query: &str) -> bool {
        self.pending
            .values()
            .any(|p| matches!(&p.action, Action::Search(q) if q == query))
    }

    pub fn cancel_searches(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p.action, Action::Search(_)));
    }

    pub fn dirty_under(&self, path: &str) -> bool {
        self.documents
            .iter()
            .any(|(p, doc)| inside(p, path) && doc.dirty())
    }

    pub fn forget(&mut self, path: &str) {
        self.pending.retain(|_, pending| {
            !matches!(
                &pending.action,
                Action::Read(p) | Action::Probe(p) | Action::Preview(p) if inside(p, path)
            )
        });
        self.documents.retain(|p, _| !inside(p, path));
        self.stale_docs.retain(|p| !inside(p, path));
        self.stale_probes.retain(|p| !inside(p, path));
        self.pending_lines.retain(|p, _| !inside(p, path));
    }

    pub fn watch_session_stale(&self, owner_current: impl Fn(usize) -> bool) -> bool {
        self.watch_session.is_some_and(|id| !owner_current(id))
    }

    pub fn mark_changed(&mut self, active_path: Option<&str>) {
        self.refresh = true;
        if matches!(self.confirm, Some(Confirm::Delete { .. })) || self.preparing_delete() {
            self.cancel_delete();
            self.error = Some(Failure::Changed);
        }
        if matches!(self.confirm, Some(Confirm::Overwrite { .. })) {
            self.confirm = None;
        }
        let saving_paths: BTreeSet<String> = self
            .pending
            .values()
            .filter_map(|p| match &p.action {
                Action::Write { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        self.documents.retain(|path, doc| {
            doc.dirty()
                || saving_paths.contains(path)
                || active_path.is_some_and(|active| active == path)
        });
        let keep_active = active_path
            .filter(|active| self.documents.contains_key(*active) || self.reading(active));
        self.stale_docs
            .retain(|path| keep_active.is_some_and(|active| active == path));
        self.stale_probes
            .retain(|path| self.documents.get(path).is_some_and(Document::dirty));
        if let Some(active) = active_path
            && !saving_paths.contains(active)
        {
            if let Some(Document::Text(text)) = self.documents.get(active)
                && text.dirty
            {
                self.stale_probes.insert(active.to_owned());
            } else {
                let can_refresh_loaded = self.documents.get(active).is_some_and(|doc| {
                    !doc.dirty()
                        && !matches!(doc, Document::Text(text) if text.error == Some(Failure::Conflict))
                });
                if can_refresh_loaded || self.reading(active) {
                    self.stale_docs.insert(active.to_owned());
                }
            }
        }
    }

    pub fn take_stale_doc(&mut self, path: &str) -> bool {
        self.stale_docs.remove(path)
    }

    pub fn clear_stale_doc(&mut self, path: &str) {
        self.stale_docs.remove(path);
    }

    pub fn queue_probe(&mut self, path: &str) {
        if !self.saving(path) && !self.probing(path) {
            self.stale_probes.insert(path.to_owned());
        }
    }

    pub fn take_stale_probe(&mut self, path: &str) -> bool {
        self.stale_probes.remove(path)
    }

    pub fn clear_stale_probe(&mut self, path: &str) {
        self.stale_probes.remove(path);
    }

    pub fn claim(&mut self, id: usize, project: &str, token: u32) -> Option<Action> {
        let pending = self.pending.get(&token)?;
        if pending.id != id || pending.project != project {
            return None;
        }
        if matches!(pending.action, Action::List) {
            self.watch_session = Some(id);
        }
        self.pending.remove(&token).map(|p| p.action)
    }
}

/// Reject traversal before sending a request. The service and host additionally
/// check aliases, reserved names, the registered root and real symlink targets.
pub(crate) fn relative_path(root: &str, input: &str) -> Option<String> {
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    let path = input.replace('\\', "/");
    let path = if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        let prefix = path.get(..root.len())?;
        if prefix != root && !(cfg!(windows) && prefix.eq_ignore_ascii_case(root)) {
            return None;
        }
        path.get(root.len()..)?.strip_prefix('/')?
    } else {
        path.strip_prefix("./").unwrap_or(&path)
    };
    if path.is_empty()
        || path.len() > 4096
        || path.contains("<redacted>")
        || path
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        || path
            .split('/')
            .any(|s| s.is_empty() || s.ends_with(['.', ' ']) || s.eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    Some(path.to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    paths: Vec<String>,
    folders: Vec<String>,
    ignored: Vec<String>,
    ignored_folders: Vec<String>,
    external_symlinks: Vec<String>,
    truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Kind {
    Folder,
    External,
    File,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub path: SharedString,
    pub kind: Kind,
    pub ignored: bool,
}

pub(crate) struct Visible {
    pub expanded: BTreeSet<String>,
    pub query: String,
    pub show_ignored: bool,
    pub rows: Rc<Vec<Row>>,
}

pub(crate) struct Row {
    pub entry: Entry,
    pub depth: usize,
    pub expanded: bool,
    pub note: Option<Note>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Note {
    Outside,
    Retry,
    Loading,
    Empty,
}

#[derive(Default)]
pub(crate) struct Tree {
    pub children: HashMap<String, Vec<Entry>>,
    pub lazy: BTreeSet<String>,
    pub truncated: bool,
    names: Vec<(String, Entry)>,
    mentions: Option<Matches>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

fn score_path(needle: &[char], lower_path: &str) -> Option<i32> {
    let chars: Vec<char> = lower_path.chars().collect();
    if needle.len() > chars.len() {
        return None;
    }
    let name_start = chars
        .iter()
        .rposition(|&c| c == '/')
        .map_or(0, |pos| pos + 1);
    let mut at = 0usize;
    for &ch in needle {
        let found = chars[at..].iter().position(|&c| c == ch)?;
        at += found + 1;
    }
    let mut positions = vec![0usize; needle.len()];
    let mut back = at - 1;
    for idx in (0..needle.len()).rev() {
        while chars[back] != needle[idx] {
            back -= 1;
        }
        positions[idx] = back;
        if idx > 0 {
            back -= 1;
        }
    }
    let mut score = 0i32;
    for (idx, &pos) in positions.iter().enumerate() {
        score += 10;
        if idx > 0 && positions[idx - 1] + 1 == pos {
            score += 50;
        }
        if pos == 0 || matches!(chars[pos - 1], '/' | '-' | '_' | '.' | ' ') {
            score += 40;
        }
        if pos >= name_start {
            score += 20;
        }
    }
    Some(score - (chars.len().min(500) as i32))
}

impl Tree {
    // Run in the background. A project may contain tens of thousands of paths.
    pub fn parse(value: Value, folder: Option<&str>) -> Result<Self, Failure> {
        let list: Listing = serde_json::from_value(value).map_err(|_| Failure::Failed)?;
        let mut tree = Self {
            truncated: list.truncated,
            ..Self::default()
        };
        let mut entries = HashMap::<String, (Kind, bool)>::new();
        let root = folder.unwrap_or_default();
        tree.children.entry(root.to_owned()).or_default();
        for (paths, kind, ignored) in [
            (list.paths, Kind::File, false),
            (list.folders, Kind::Folder, false),
            (list.ignored, Kind::File, true),
            (list.ignored_folders, Kind::Folder, true),
            (list.external_symlinks, Kind::External, false),
        ] {
            for path in paths {
                if folder.is_some() && parent(&path) != root {
                    return Err(Failure::Invalid);
                }
                let ignored = ignored || folder.is_some();
                if kind == Kind::Folder && ignored {
                    tree.lazy.insert(path.clone());
                }
                let mut ancestor = parent(&path);
                while ancestor != root {
                    if entries.contains_key(ancestor) {
                        break;
                    }
                    entries.insert(ancestor.to_owned(), (Kind::Folder, false));
                    ancestor = parent(ancestor);
                }
                entries.entry(path).or_insert((kind, ignored));
            }
        }
        for (path, (kind, ignored)) in entries {
            let entry = Entry {
                path: path.into(),
                kind,
                ignored,
            };
            if kind == Kind::File {
                tree.names.push((entry.path.to_lowercase(), entry.clone()));
            }
            tree.children
                .entry(parent(&entry.path).to_owned())
                .or_default()
                .push(entry);
        }
        for children in tree.children.values_mut() {
            children.sort_by_cached_key(|e| (e.kind, e.path.to_lowercase(), e.path.clone()));
        }
        tree.names.sort_by(|a, b| a.1.path.cmp(&b.1.path));
        Ok(tree)
    }

    pub fn merge(&mut self, other: Self) {
        self.truncated |= other.truncated;
        self.lazy.extend(other.lazy);
        self.children.extend(other.children);
        self.names.extend(other.names);
    }

    /// Ranks matching files by fuzzy subsequence score (favoring consecutive runs,
    /// word boundaries, and basename hits) and returns `(top_entries, total_matches)`.
    pub fn filter_ranked(
        &self,
        query: &str,
        show_ignored: bool,
        limit: usize,
    ) -> (Vec<Entry>, usize) {
        let needle: Vec<char> = query
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        if needle.is_empty() || limit == 0 {
            return (Vec::new(), 0);
        }
        let mut scored: Vec<(i32, &Entry)> = Vec::new();
        for (lower, entry) in &self.names {
            if entry.ignored && !show_ignored {
                continue;
            }
            if let Some(score) = score_path(&needle, lower) {
                scored.push((score, entry));
            }
        }
        let total = scored.len();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
        scored.truncate(limit);
        (
            scored.into_iter().map(|(_, entry)| entry.clone()).collect(),
            total,
        )
    }

    pub fn is_ignored(&self, path: &str) -> bool {
        self.children
            .get(parent(path))
            .and_then(|entries| entries.iter().find(|e| e.path.as_ref() == path))
            .is_some_and(|e| e.ignored)
    }

    pub fn kind(&self, path: &str) -> Option<Kind> {
        self.children
            .get(parent(path))?
            .iter()
            .find(|e| e.path.as_ref() == path)
            .map(|e| e.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_are_relative_to_the_exact_project() {
        let root = r"E:\repo";
        assert_eq!(
            relative_path(root, r"E:\repo\dir\a.rs").as_deref(),
            Some("dir/a.rs")
        );
        assert_eq!(
            relative_path(root, "./src/lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        for path in [
            "E:/repo2/a",
            "E:/repo",
            "C:/else",
            "//server/share",
            "../a",
            "a/../b",
            "a/.git/config",
            "b:ads",
            "a//b",
            "a/./b",
            "a/<redacted>",
            "a/.. ",
        ] {
            assert!(relative_path(root, path).is_none(), "{path}");
        }
        assert!(!inside("src2/f", "src"));
        assert!(inside("src/f", "src"));
    }

    #[test]
    fn delayed_replies_cannot_cross_projects_or_reopen_closed_files() {
        let mut ws = Workspace::default();
        ws.pending.insert(
            4,
            Pending {
                id: 7,
                project: "a".into(),
                action: Action::Read("d/f".into()),
            },
        );
        assert!(ws.claim(8, "a", 4).is_none());
        assert!(ws.claim(7, "b", 4).is_none());
        assert!(ws.claim(7, "a", 1).is_none());
        ws.forget("d");
        assert!(ws.claim(7, "a", 4).is_none());
        ws.pending.insert(
            5,
            Pending {
                id: 7,
                project: "a".into(),
                action: Action::List,
            },
        );
        assert!(ws.claim(7, "a", 5).is_some());
        assert!(ws.claim(7, "a", 5).is_none());
    }

    #[test]
    fn refresh_only_retires_directory_reads_and_disconnect_invalidates_every_request() {
        let mut state = State::default();
        let ws = state.projects.entry(0).or_default();
        for (token, action) in [
            (1, Action::List),
            (2, Action::Folder("cache".into())),
            (3, Action::Read("note.md".into())),
            (4, Action::Preview("img/logo.png".into())),
            (5, Action::Search("needle".into())),
            (
                6,
                Action::Write {
                    path: "src/a.rs".into(),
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
        ws.clipboard = Some(FileClipboard {
            path: "note.md".into(),
            cut: false,
        });
        ws.pending_lines.insert("note.md".into(), 12);
        ws.confirm = Some(Confirm::Delete {
            id: 3,
            project: "repo".into(),
            path: "old".into(),
            nonce: "once".into(),
            permanently: true,
            generation: 0,
        });
        ws.reset_tree();
        assert!(ws.claim(3, "repo", 1).is_none());
        assert!(ws.claim(3, "repo", 2).is_none());
        assert!(ws.reading("note.md"));
        assert!(ws.reading("img/logo.png"));
        assert!(ws.searching("needle"));
        assert!(ws.saving("src/a.rs"));
        ws.cancel_searches();
        assert!(!ws.searching("needle"));
        state.disconnect();
        let ws = &state.projects[&0];
        assert!(ws.pending.is_empty());
        assert!(ws.confirm.is_none());
        assert!(ws.clipboard.is_none());
        assert!(ws.pending_lines.is_empty());
        assert!(!ws.busy());
    }

    #[test]
    fn file_failures_and_non_text_responses_stay_distinct() {
        assert_eq!(Failure::from_code("conflict"), Failure::Conflict);
        assert_eq!(
            Failure::from_code("operation_restricted"),
            Failure::Restricted
        );
        assert_eq!(Failure::from_code("private-host-field"), Failure::Failed);
        assert!(matches!(
            serde_json::from_value::<Content>(json!({"kind":"too-large", "size":1234567})),
            Ok(Content::TooLarge {
                size: 1_234_567,
                limit: None
            })
        ));
        assert!(matches!(
            serde_json::from_value::<Content>(json!({"kind":"binary", "size":23})),
            Ok(Content::Binary { size: 23 })
        ));
        assert!(serde_json::from_value::<Content>(json!({"kind":"text","size":2})).is_err());
    }

    #[test]
    fn listing_keeps_empty_ignored_and_external_folders_distinct() {
        let mut tree = Tree::parse(
            json!({
                "paths":["src/a.rs", "README.md"], "folders":["empty"],
                "ignored":["src/private"], "ignoredFolders":["cache"],
                "externalSymlinks":["link"], "truncated":false
            }),
            None,
        )
        .unwrap();
        assert_eq!(tree.kind("src"), Some(Kind::Folder));
        assert_eq!(tree.kind("empty"), Some(Kind::Folder));
        assert_eq!(tree.kind("link"), Some(Kind::External));
        assert!(tree.children["src"].iter().any(|e| e.ignored));
        assert!(tree.lazy.contains("cache"));
        let (hidden, hidden_total) = tree.filter_ranked("private", false, 10);
        assert!(hidden.is_empty());
        assert_eq!(hidden_total, 0);
        let (shown, shown_total) = tree.filter_ranked("private", true, 10);
        assert_eq!(shown_total, 1);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].path, "src/private");
        assert!(shown[0].ignored);
        let (readme, readme_total) = tree.filter_ranked("read", false, 10);
        assert_eq!(readme_total, 1);
        assert_eq!(readme.len(), 1);
        assert_eq!(readme[0].path, "README.md");
        let folder = json!({
            "paths":["cache/log"], "folders":["cache/sub"], "ignored":[],
            "ignoredFolders":[], "externalSymlinks":[], "truncated":true
        });
        assert!(Tree::parse(folder.clone(), Some("else")).is_err());
        tree.merge(Tree::parse(folder, Some("cache")).unwrap());
        assert!(tree.lazy.contains("cache/sub"));
        assert!(tree.truncated);
        assert_eq!(tree.kind("cache/log"), Some(Kind::File));
        let (log_hidden, log_hidden_total) = tree.filter_ranked("log", false, 10);
        assert!(log_hidden.is_empty());
        assert_eq!(log_hidden_total, 0);
        let (log_shown, log_shown_total) = tree.filter_ranked("log", true, 10);
        assert_eq!(log_shown_total, 1);
        assert_eq!(log_shown.len(), 1);
        assert_eq!(log_shown[0].path, "cache/log");
        assert!(log_shown[0].ignored);
    }

    #[test]
    fn worktree_subfolder_paths_and_tokens_stay_isolated_from_main_project() {
        let main_root = r"E:\project";
        let worktree_cwd = r"E:\worktrees\feat-1\packages\app";
        assert_eq!(
            relative_path(worktree_cwd, r"E:\worktrees\feat-1\packages\app\src\lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert!(relative_path(worktree_cwd, r"E:\project\src\lib.rs").is_none());
        assert!(relative_path(worktree_cwd, r"E:\worktrees\feat-1\README.md").is_none());

        let mut ws = Workspace::default();
        ws.pending.insert(
            10,
            Pending {
                id: 2,
                project: worktree_cwd.into(),
                action: Action::Read("src/lib.rs".into()),
            },
        );
        assert!(ws.claim(2, main_root, 10).is_none());
        assert!(ws.claim(1, worktree_cwd, 10).is_none());
        assert!(matches!(
            ws.claim(2, worktree_cwd, 10),
            Some(Action::Read(ref p)) if p == "src/lib.rs"
        ));
    }

    #[test]
    fn files_changed_refreshes_clean_active_doc_once_and_preserves_writes_and_watch_rebind() {
        let mut ws = Workspace::default();
        ws.pending.insert(
            1,
            Pending {
                id: 3,
                project: "wt".into(),
                action: Action::List,
            },
        );
        assert!(matches!(ws.claim(3, "wt", 1), Some(Action::List)));
        assert!(!ws.watch_session_stale(|id| id == 3));
        assert!(ws.watch_session_stale(|id| id != 3));

        ws.documents
            .insert("active.bin".into(), Document::Binary(10));
        ws.documents
            .insert("background.bin".into(), Document::Binary(20));
        ws.documents
            .insert("saving.bin".into(), Document::Binary(30));
        ws.pending.insert(
            2,
            Pending {
                id: 3,
                project: "wt".into(),
                action: Action::Write {
                    path: "saving.bin".into(),
                    sent: "draft".into(),
                },
            },
        );
        ws.confirm = Some(Confirm::Delete {
            id: 3,
            project: "wt".into(),
            path: "old.txt".into(),
            nonce: "n1".into(),
            permanently: false,
            generation: 0,
        });

        ws.mark_changed(Some("active.bin"));
        assert!(ws.refresh);
        assert!(ws.confirm.is_none());
        assert_eq!(ws.error, Some(Failure::Changed));
        assert!(ws.documents.contains_key("active.bin"));
        assert!(ws.documents.contains_key("saving.bin"));
        assert!(!ws.documents.contains_key("background.bin"));
        assert!(ws.stale_docs.contains("active.bin"));
        assert!(!ws.stale_docs.contains("saving.bin"));

        // Consuming stale marker happens once (no refresh loop).
        assert!(ws.take_stale_doc("active.bin"));
        assert!(!ws.take_stale_doc("active.bin"));

        // Active doc that is currently saving is never marked stale; discard prompt is preserved.
        ws.confirm = Some(Confirm::Discard {
            path: "saving.bin".into(),
            close: false,
        });
        ws.mark_changed(Some("saving.bin"));
        assert!(!ws.stale_docs.contains("saving.bin"));
        assert!(matches!(
            ws.confirm,
            Some(Confirm::Discard { ref path, close: false }) if path == "saving.bin"
        ));

        // Overwrite confirmation is invalidated when disk changes again.
        ws.confirm = Some(Confirm::Overwrite {
            path: "active.bin".into(),
            disk_version: "b".repeat(64),
        });
        ws.mark_changed(Some("active.bin"));
        assert!(ws.confirm.is_none());

        // Controlled probe queue consumes once (no polling/refresh loop).
        ws.queue_probe("active.bin");
        assert!(ws.take_stale_probe("active.bin"));
        assert!(!ws.take_stale_probe("active.bin"));
    }

    #[test]
    fn ranked_filter_prefers_basename_and_word_boundary_matches_with_total_count() {
        let tree = Tree::parse(
            json!({
                "paths": [
                    "docs/architecture/file_notes.md",
                    "src/panes/files/live.rs",
                    "src/features/filter_list.rs",
                    "src/live.rs"
                ],
                "folders": [],
                "ignored": ["ignored/live.rs"],
                "ignoredFolders": [],
                "externalSymlinks": [],
                "truncated": false
            }),
            None,
        )
        .unwrap();
        let (hits, total) = tree.filter_ranked("live", false, 2);
        assert_eq!(total, 2);
        assert_eq!(hits[0].path, "src/live.rs");
        assert_eq!(hits[1].path, "src/panes/files/live.rs");

        // Subsequence match ("pfl" -> src/panes/files/live.rs) works and respects show_ignored.
        let (fuzzy, fuzzy_total) = tree.filter_ranked("pfl", false, 10);
        assert_eq!(fuzzy_total, 1);
        assert_eq!(fuzzy[0].path, "src/panes/files/live.rs");
        assert_eq!(tree.filter_ranked("live", true, 10).1, 3);
    }

    #[test]
    fn delete_prepare_and_confirm_bind_path_mode_project_and_reject_stale_callbacks() {
        let mut ws = Workspace::default();
        let gen_trash = ws.begin_delete_prepare();
        ws.pending.insert(
            1,
            Pending {
                id: 2,
                project: "repo".into(),
                action: Action::PrepareDelete {
                    path: "a.rs".into(),
                    permanently: false,
                    generation: gen_trash,
                },
            },
        );
        assert!(ws.preparing_delete());
        assert!(ws.busy());

        // Switching to permanent mode retires the prior recycle prepare and bumps generation.
        let gen_perm = ws.begin_delete_prepare();
        assert_ne!(gen_trash, gen_perm);
        assert!(ws.claim(2, "repo", 1).is_none());
        assert!(!ws.accept_delete_prepare(
            2,
            "repo".into(),
            "a.rs".into(),
            false,
            gen_trash,
            "stale-nonce".into(),
        ));
        assert!(ws.confirm.is_none());

        // Accepting the current permanent prepare binds exact path, project, and mode.
        assert!(ws.accept_delete_prepare(
            2,
            "repo".into(),
            "a.rs".into(),
            true,
            gen_perm,
            "perm-nonce".into(),
        ));
        // Wrong mode, wrong path, wrong project, or wrong session must fail closed and clear confirm.
        assert!(ws.take_delete_confirm(2, "repo", "a.rs", false).is_none());
        assert!(ws.confirm.is_none());

        // Valid one-time consumption succeeds once and rejects replay.
        let gen_next = ws.begin_delete_prepare();
        assert!(ws.accept_delete_prepare(
            2,
            "repo".into(),
            "a.rs".into(),
            false,
            gen_next,
            "trash-nonce".into(),
        ));
        assert_eq!(
            ws.take_delete_confirm(2, "repo", "a.rs", false).as_deref(),
            Some("trash-nonce")
        );
        assert!(ws.take_delete_confirm(2, "repo", "a.rs", false).is_none());
    }

    #[test]
    fn files_changed_invalidates_inflight_prepare_delete_and_reveal_stays_non_blocking() {
        let mut ws = Workspace::default();
        ws.pending.insert(
            10,
            Pending {
                id: 1,
                project: "repo".into(),
                action: Action::Reveal,
            },
        );
        assert!(ws.revealing());
        assert!(!ws.busy());

        let delete_gen = ws.begin_delete_prepare();
        ws.pending.insert(
            11,
            Pending {
                id: 1,
                project: "repo".into(),
                action: Action::PrepareDelete {
                    path: "src/lib.rs".into(),
                    permanently: false,
                    generation: delete_gen,
                },
            },
        );
        ws.mark_changed(None);
        assert_eq!(ws.error, Some(Failure::Changed));
        assert!(!ws.preparing_delete());
        assert!(ws.claim(1, "repo", 11).is_none());
        assert!(!ws.accept_delete_prepare(
            1,
            "repo".into(),
            "src/lib.rs".into(),
            false,
            delete_gen,
            "late-nonce".into(),
        ));
        assert!(ws.revealing());
    }
}
