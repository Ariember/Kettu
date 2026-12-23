#![allow(dead_code)]

use super::{Failure, inside, relative_path};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BatchClipboard {
    pub paths: Vec<String>,
    pub cut: bool,
}

impl BatchClipboard {
    pub(crate) fn new(paths: &[String], cut: bool) -> Option<Self> {
        let outer = outermost_paths(paths);
        if outer.is_empty() {
            return None;
        }
        Some(Self { paths: outer, cut })
    }

    pub(crate) fn sync_for_moves(&mut self, moves: &[(String, String)]) {
        if moves.is_empty() {
            return;
        }
        let remapped: Vec<String> = self
            .paths
            .iter()
            .map(|p| remap_moved_path(p, moves))
            .collect();
        self.paths = outermost_paths(&remapped);
    }

    pub(crate) fn prune_for_removal(&mut self, removed: &[String]) -> bool {
        if removed.is_empty() {
            return !self.paths.is_empty();
        }
        self.paths
            .retain(|p| !removed.iter().any(|del| inside(p, del)));
        !self.paths.is_empty()
    }
}

pub(crate) fn should_restore_cut_clipboard(moved_count: usize, failed: bool) -> bool {
    failed && moved_count == 0
}

pub(crate) fn outermost_paths(paths: &[String]) -> Vec<String> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for p in paths {
        if !p.is_empty() && seen.insert(p.clone()) {
            unique.push(p.clone());
        }
    }
    let snapshot = unique.clone();
    unique.retain(|item| {
        !snapshot
            .iter()
            .any(|other| other != item && inside(item, other))
    });
    unique
}

pub(crate) fn find_self_contained_batch_target(paths: &[String], folder: &str) -> Option<String> {
    if folder.is_empty() {
        return None;
    }
    paths
        .iter()
        .find(|src| !src.is_empty() && inside(folder, src))
        .cloned()
}

pub(crate) fn find_duplicate_batch_move_target(
    paths: &[String],
    folder: &str,
    case_insensitive: bool,
) -> Option<String> {
    let mut seen_sources = HashSet::new();
    let mut seen_targets = HashSet::new();
    for src in paths {
        if src.is_empty() || !seen_sources.insert(src.as_str()) {
            continue;
        }
        let name = src.rsplit_once('/').map_or(src.as_str(), |(_, n)| n);
        let key = if case_insensitive {
            name.to_lowercase()
        } else {
            name.to_owned()
        };
        if !seen_targets.insert(key) {
            let target = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            return Some(target);
        }
    }
    None
}

pub(crate) fn resolve_moved_pairs(
    paths: &[String],
    folder: &str,
    arrived: &[String],
) -> Vec<(String, String)> {
    if arrived.is_empty() {
        return Vec::new();
    }
    let arrived_set: HashSet<&str> = arrived.iter().map(String::as_str).collect();
    let mut moves = Vec::new();
    for from in paths {
        let name = from.rsplit_once('/').map_or(from.as_str(), |(_, n)| n);
        let to = if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        };
        if to != *from && arrived_set.contains(to.as_str()) {
            moves.push((from.clone(), to));
        }
    }
    moves
}

pub(crate) fn remap_moved_path(path: &str, moves: &[(String, String)]) -> String {
    for (from, to) in moves {
        if path == from {
            return to.clone();
        }
        if let Some(rest) = path.strip_prefix(from).and_then(|s| s.strip_prefix('/')) {
            return format!("{to}/{rest}");
        }
    }
    path.to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TreeEditResolution {
    Path(String),
    Unchanged,
    Empty,
    Invalid,
}

/// Resolves user-typed input for New File/Folder or Rename, matching upstream `resolveTreeEditTarget`.
pub(crate) fn resolve_tree_edit_target(
    typed: &str,
    folder: &str,
    rename_from: Option<&str>,
) -> TreeEditResolution {
    if let Some(from) = rename_from {
        let original_name = from.rsplit_once('/').map_or(from, |(_, n)| n);
        if typed == original_name {
            return TreeEditResolution::Unchanged;
        }
    }
    let trimmed = typed.trim();
    if trimmed.is_empty() {
        return TreeEditResolution::Empty;
    }
    let segments: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return TreeEditResolution::Empty;
    }
    if segments
        .iter()
        .any(|s| *s == "." || *s == ".." || s.eq_ignore_ascii_case(".git"))
    {
        return TreeEditResolution::Invalid;
    }
    let joined = segments.join("/");
    let candidate = if folder.is_empty() {
        joined
    } else {
        format!("{folder}/{joined}")
    };
    let Some(checked) = relative_path("", &candidate) else {
        return TreeEditResolution::Invalid;
    };
    if rename_from == Some(checked.as_str()) {
        return TreeEditResolution::Unchanged;
    }
    TreeEditResolution::Path(checked)
}

/// Single-confirmation delete prompt aligned with upstream `DeletePrompt`.
/// Eliminates extra `prepareDelete` round-trips and supports multi-selection + `no-trash` fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectDeletePrompt {
    pub paths: Vec<String>,
    pub permanently: bool,
    pub unsaved: Vec<String>,
}

impl DirectDeletePrompt {
    pub(crate) fn new(paths: &[String], permanently: bool, unsaved: Vec<String>) -> Option<Self> {
        let outer = outermost_paths(paths);
        if outer.is_empty() {
            return None;
        }
        Some(Self {
            paths: outer,
            permanently,
            unsaved,
        })
    }

    pub(crate) fn escalate_to_permanent(&mut self) {
        self.permanently = true;
    }

    pub(crate) fn title(&self, zh: bool) -> String {
        let count = self.paths.len();
        if count == 1 {
            let name = self.paths[0]
                .rsplit_once('/')
                .map_or(self.paths[0].as_str(), |(_, n)| n);
            if self.permanently {
                if zh {
                    format!("永久删除“{name}”？")
                } else {
                    format!("Delete “{name}” permanently?")
                }
            } else if zh {
                format!("删除“{name}”？")
            } else {
                format!("Delete “{name}”?")
            }
        } else if self.permanently {
            if zh {
                format!("永久删除 {count} 个项目？")
            } else {
                format!("Delete {count} items permanently?")
            }
        } else if zh {
            format!("删除 {count} 个项目？")
        } else {
            format!("Delete {count} items?")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnsavedAnswer {
    Save,
    Discard,
    Cancel,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct UnsavedCloseQueue {
    pub current: Option<String>,
    pub queue: Vec<String>,
}

impl UnsavedCloseQueue {
    pub(crate) fn clear(&mut self) {
        self.current = None;
        self.queue.clear();
    }

    pub(crate) fn enqueue_batch(&mut self, paths: Vec<String>) -> Option<String> {
        for path in paths {
            if self.current.as_deref() == Some(path.as_str())
                || self.queue.iter().any(|p| p == &path)
            {
                continue;
            }
            if self.current.is_none() {
                self.current = Some(path);
            } else {
                self.queue.push(path);
            }
        }
        self.current.clone()
    }

    pub(crate) fn advance(&mut self) -> Option<String> {
        self.current = if self.queue.is_empty() {
            None
        } else {
            Some(self.queue.remove(0))
        };
        self.current.clone()
    }

    pub(crate) fn remap_moves(&mut self, moves: &[(String, String)]) {
        if let Some(cur) = &mut self.current {
            *cur = remap_moved_path(cur, moves);
        }
        for item in &mut self.queue {
            *item = remap_moved_path(item, moves);
        }
    }

    pub(crate) fn prune_removed(&mut self, removed: &[String]) {
        if let Some(cur) = &self.current
            && removed.iter().any(|del| inside(cur, del))
        {
            self.clear();
            return;
        }
        self.queue
            .retain(|item| !removed.iter().any(|del| inside(item, del)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum TextEncoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "gb18030")]
    Gb18030,
    #[serde(rename = "big5")]
    Big5,
    #[serde(rename = "shift_jis")]
    ShiftJis,
    #[serde(rename = "euc-jp")]
    EucJp,
    #[serde(rename = "euc-kr")]
    EucKr,
    #[serde(rename = "utf-16le")]
    Utf16Le,
    #[serde(rename = "utf-16be")]
    Utf16Be,
    #[serde(rename = "windows-1252")]
    Windows1252,
    #[serde(rename = "windows-1251")]
    Windows1251,
}

impl TextEncoding {
    pub(crate) const ALL: &'static [Self] = &[
        Self::Utf8,
        Self::Gb18030,
        Self::Big5,
        Self::ShiftJis,
        Self::EucJp,
        Self::EucKr,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Windows1252,
        Self::Windows1251,
    ];

    pub(crate) fn wire_label(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Gb18030 => "gb18030",
            Self::Big5 => "big5",
            Self::ShiftJis => "shift_jis",
            Self::EucJp => "euc-jp",
            Self::EucKr => "euc-kr",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
            Self::Windows1252 => "windows-1252",
            Self::Windows1251 => "windows-1251",
        }
    }

    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Gb18030 => "GB18030 (GBK)",
            Self::Big5 => "Big5",
            Self::ShiftJis => "Shift_JIS",
            Self::EucJp => "EUC-JP",
            Self::EucKr => "EUC-KR",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Windows1252 => "Windows-1252",
            Self::Windows1251 => "Windows-1251",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ShownEncoding {
    pub used: Option<TextEncoding>,
    pub chosen: Option<TextEncoding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub(crate) enum LinkFolderAdd {
    Ok,
    Added { within: String },
    OtherProject { name: String },
    Restricted,
    NoProject,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum ProjectLinkTarget {
    Outside {
        path: String,
        target: String,
        add: LinkFolderAdd,
    },
    Inside,
    File,
    Missing,
    Loop,
}

pub(crate) fn parse_link_target(value: Value) -> Result<Option<ProjectLinkTarget>, Failure> {
    if value.is_null() {
        return Ok(None);
    }
    let parsed: ProjectLinkTarget = serde_json::from_value(value).map_err(|_| Failure::Failed)?;
    if let ProjectLinkTarget::Outside { ref path, .. } = parsed
        && relative_path("", path).as_deref() != Some(path.as_str())
    {
        return Err(Failure::Invalid);
    }
    Ok(Some(parsed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StatKind {
    File,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct OutsidePathStat {
    pub kind: StatKind,
    pub path: String,
}

pub(crate) fn parse_outside_stat(value: Value) -> Result<Option<OutsidePathStat>, Failure> {
    if value.is_null() {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|_| Failure::Failed)
}

pub(crate) enum ExtendedAction {
    Stat(String),
    StatOutside(String),
    LinkTarget(String),
    SetEncoding {
        path: String,
        encoding: Option<TextEncoding>,
        repository: bool,
    },
    Move {
        paths: Vec<String>,
        folder: String,
    },
    Upload {
        target_path: String,
    },
    DirectDelete {
        paths: Vec<String>,
        permanently: bool,
    },
    SaveCopy {
        source_path: String,
    },
    Changes,
    Diff {
        path: String,
        old_path: Option<String>,
        git_ref: Option<String>,
    },
    Open(String),
    HtmlPreview(String),
    AgentFolder,
    ReadAgentFile(String),
    RevealOutside(String),
    OpenOutside(String),
    MediaOpen(String),
    AttachmentMeta {
        path: String,
        outside: bool,
    },
    AttachmentRead(String),
    AttachmentUpdate(String),
    AttachmentHeld(Vec<String>),
    Roots,
    RootList(String),
    RootFolder {
        root: String,
        path: String,
    },
    FileHistory {
        tab_id: String,
        append: bool,
    },
    HoverRead {
        key: String,
        range: Option<(u32, u32)>,
    },
    HoverFolder {
        key: String,
    },
    EditorsList,
    EditorsOpen,
    EditorsChoose,
}

pub(crate) struct PendingExtended {
    pub id: usize,
    pub project: String,
    pub action: ExtendedAction,
}

#[derive(Default)]
pub(crate) struct OperationsState {
    pub selection: BTreeSet<String>,
    pub batch_clipboard: Option<BatchClipboard>,
    pub direct_delete: Option<DirectDeletePrompt>,
    pub unsaved_close: UnsavedCloseQueue,
    pub link_target: Option<ProjectLinkTarget>,
    pub outside_stats: HashMap<String, Option<OutsidePathStat>>,
    pub encodings: HashMap<String, ShownEncoding>,
}

impl OperationsState {
    pub(crate) fn clear_transient(&mut self) {
        self.batch_clipboard = None;
        self.direct_delete = None;
        self.unsaved_close.clear();
        self.link_target = None;
        self.outside_stats.clear();
    }

    pub(crate) fn apply_moves(&mut self, moves: &[(String, String)]) {
        if moves.is_empty() {
            return;
        }
        self.selection = self
            .selection
            .iter()
            .map(|p| remap_moved_path(p, moves))
            .collect();
        if let Some(clip) = &mut self.batch_clipboard {
            clip.sync_for_moves(moves);
        }
        self.unsaved_close.remap_moves(moves);
    }

    pub(crate) fn apply_removed(&mut self, removed: &[String]) {
        if removed.is_empty() {
            return;
        }
        self.selection
            .retain(|p| !removed.iter().any(|del| inside(p, del)));
        if let Some(clip) = &mut self.batch_clipboard
            && !clip.prune_for_removal(removed)
        {
            self.batch_clipboard = None;
        }
        self.unsaved_close.prune_removed(removed);
        self.encodings
            .retain(|p, _| !removed.iter().any(|del| inside(p, del)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_clipboard_outermost_move_and_prune_sync() {
        let mut clip = BatchClipboard::new(
            &[
                "dir".into(),
                "dir/sub.rs".into(),
                "other.rs".into(),
                "dir".into(),
            ],
            true,
        )
        .unwrap();
        assert_eq!(clip.paths, vec!["dir", "other.rs"]);
        clip.sync_for_moves(&[("dir".into(), "pkg/dir".into())]);
        assert_eq!(clip.paths, vec!["pkg/dir", "other.rs"]);
        assert!(clip.prune_for_removal(&["pkg".into()]));
        assert_eq!(clip.paths, vec!["other.rs"]);
        assert!(!clip.prune_for_removal(&["other.rs".into()]));
        assert!(should_restore_cut_clipboard(0, true));
        assert!(!should_restore_cut_clipboard(1, true));
        assert!(!should_restore_cut_clipboard(0, false));
    }

    #[test]
    fn batch_move_validation_and_tree_edit_resolution() {
        assert_eq!(
            find_self_contained_batch_target(&["src".into()], "src/sub").as_deref(),
            Some("src")
        );
        assert!(find_self_contained_batch_target(&["src".into()], "src2").is_none());
        assert_eq!(
            find_duplicate_batch_move_target(&["a/Foo.rs".into(), "b/foo.rs".into()], "dest", true)
                .as_deref(),
            Some("dest/foo.rs")
        );
        assert!(
            find_duplicate_batch_move_target(
                &["a/Foo.rs".into(), "b/foo.rs".into()],
                "dest",
                false
            )
            .is_none()
        );
        let pairs = resolve_moved_pairs(
            &["a/one.rs".into(), "dest/stay.rs".into()],
            "dest",
            &["dest/one.rs".into()],
        );
        assert_eq!(pairs, vec![("a/one.rs".into(), "dest/one.rs".into())]);

        assert_eq!(
            resolve_tree_edit_target("file.rs", "src", Some("src/file.rs")),
            TreeEditResolution::Unchanged
        );
        assert_eq!(
            resolve_tree_edit_target("  ", "src", None),
            TreeEditResolution::Empty
        );
        assert_eq!(
            resolve_tree_edit_target("../bad.rs", "src", None),
            TreeEditResolution::Invalid
        );
        assert_eq!(
            resolve_tree_edit_target("sub/new.rs", "src", None),
            TreeEditResolution::Path("src/sub/new.rs".into())
        );
    }

    #[test]
    fn direct_delete_unsaved_queue_link_target_and_encoding() {
        let mut del = DirectDeletePrompt::new(
            &["src/a.rs".into(), "src/b.rs".into()],
            false,
            vec!["src/a.rs".into()],
        )
        .unwrap();
        assert!(del.title(false).contains("2 items"));
        del.escalate_to_permanent();
        assert!(del.permanently);
        assert!(del.title(true).contains("永久删除 2 个项目"));

        let mut q = UnsavedCloseQueue::default();
        assert_eq!(
            q.enqueue_batch(vec!["a.rs".into(), "b.rs".into()])
                .as_deref(),
            Some("a.rs")
        );
        q.remap_moves(&[("b.rs".into(), "dir/b.rs".into())]);
        assert_eq!(q.advance().as_deref(), Some("dir/b.rs"));
        q.prune_removed(&["dir".into()]);
        assert!(q.current.is_none());

        let link = parse_link_target(json!({
            "kind": "outside",
            "path": "ext",
            "target": "/opt/lib",
            "add": {"state": "ok"}
        }))
        .unwrap()
        .unwrap();
        assert!(matches!(
            link,
            ProjectLinkTarget::Outside {
                add: LinkFolderAdd::Ok,
                ..
            }
        ));
        assert!(parse_link_target(Value::Null).unwrap().is_none());
        let outside = parse_outside_stat(json!({"kind": "file", "path": "/tmp/a.txt"}))
            .unwrap()
            .unwrap();
        assert_eq!(outside.kind, StatKind::File);
        assert_eq!(TextEncoding::Gb18030.display_name(), "GB18030 (GBK)");
        assert_eq!(TextEncoding::Gb18030.wire_label(), "gb18030");
    }
}
