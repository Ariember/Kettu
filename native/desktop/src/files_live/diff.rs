#![allow(dead_code)]

use super::{Failure, relative_path};
use gpui::SharedString;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Typechange,
    Untracked,
    Conflicted,
}

impl ChangeStatus {
    pub(crate) fn short_badge(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::Typechange => "T",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }

    pub(crate) fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Added, true) => "已添加",
            (Self::Added, false) => "Added",
            (Self::Modified, true) => "已修改",
            (Self::Modified, false) => "Modified",
            (Self::Deleted, true) => "已删除",
            (Self::Deleted, false) => "Deleted",
            (Self::Renamed, true) => "已重命名",
            (Self::Renamed, false) => "Renamed",
            (Self::Copied, true) => "已复制",
            (Self::Copied, false) => "Copied",
            (Self::Typechange, true) => "类型已更改",
            (Self::Typechange, false) => "Type changed",
            (Self::Untracked, true) => "未跟踪",
            (Self::Untracked, false) => "Untracked",
            (Self::Conflicted, true) => "有冲突",
            (Self::Conflicted, false) => "Conflicted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileChange {
    pub path: SharedString,
    pub old_path: Option<SharedString>,
    pub status: ChangeStatus,
    pub insertions: Option<u32>,
    pub deletions: Option<u32>,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct ChangesIndex {
    pub files: Vec<FileChange>,
    by_path: HashMap<String, usize>,
    pub truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChangesResponse {
    files: Vec<WireChangedFile>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChangedFile {
    path: String,
    #[serde(default)]
    old_path: Option<String>,
    status: ChangeStatus,
    #[serde(default)]
    insertions: Option<u32>,
    #[serde(default)]
    deletions: Option<u32>,
}

impl ChangesIndex {
    pub(crate) fn parse(value: Value) -> Result<Self, Failure> {
        let wire: WireChangesResponse =
            serde_json::from_value(value).map_err(|_| Failure::Failed)?;
        let mut out = Self {
            files: Vec::with_capacity(wire.files.len()),
            by_path: HashMap::with_capacity(wire.files.len()),
            truncated: wire.truncated,
        };
        for item in wire.files {
            if relative_path("", &item.path).as_deref() != Some(item.path.as_str()) {
                continue;
            }
            let old_path = item
                .old_path
                .filter(|p| relative_path("", p).as_deref() == Some(p.as_str()))
                .map(SharedString::from);
            let idx = out.files.len();
            out.by_path.entry(item.path.clone()).or_insert(idx);
            out.files.push(FileChange {
                path: item.path.into(),
                old_path,
                status: item.status,
                insertions: item.insertions,
                deletions: item.deletions,
            });
        }
        Ok(out)
    }

    pub(crate) fn get(&self, path: &str) -> Option<&FileChange> {
        self.by_path.get(path).and_then(|&idx| self.files.get(idx))
    }

    pub(crate) fn status_of(&self, path: &str) -> Option<ChangeStatus> {
        self.get(path).map(|entry| entry.status)
    }

    pub(crate) fn clear(&mut self) {
        self.files.clear();
        self.by_path.clear();
        self.truncated = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DiffLineKind {
    Context,
    Add,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

impl DiffHunk {
    pub(crate) fn header(&self) -> String {
        format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_lines, self.new_start, self.new_lines
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DiffViewStyle {
    #[default]
    Unified,
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SplitRow {
    pub left: Option<DiffLine>,
    pub right: Option<DiffLine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TooLargeReason {
    FileTooLarge,
    DiffTooLarge,
    LongLines,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ShownDiffEncoding {
    pub before: Option<String>,
    pub after: Option<String>,
    pub chosen: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffContent {
    Text {
        partial: bool,
        additions: usize,
        deletions: usize,
        hunks: Vec<DiffHunk>,
        truncated: bool,
        encoding: Option<ShownDiffEncoding>,
    },
    Binary {
        encoding: Option<ShownDiffEncoding>,
    },
    TooLarge {
        reason: TooLargeReason,
    },
    Same {
        encoding: Option<ShownDiffEncoding>,
    },
    Failed(Failure),
}

#[derive(Clone, Debug)]
pub(crate) struct DiffDoc {
    pub path: SharedString,
    pub old_path: Option<SharedString>,
    pub git_ref: Option<SharedString>,
    pub content: DiffContent,
    pub style: DiffViewStyle,
    pub folded_hunks: BTreeSet<usize>,
    pub active_hunk: Option<usize>,
}

impl DiffDoc {
    pub(crate) fn hunk_count(&self) -> usize {
        match &self.content {
            DiffContent::Text { hunks, .. } => hunks.len(),
            _ => 0,
        }
    }

    pub(crate) fn step_hunk(&mut self, forward: bool) -> Option<(usize, usize)> {
        let total = self.hunk_count();
        if total == 0 {
            self.active_hunk = None;
            return None;
        }
        let next = match self.active_hunk {
            Some(cur) if cur < total => {
                if forward {
                    (cur + 1) % total
                } else {
                    (cur + total - 1) % total
                }
            }
            _ if forward => 0,
            _ => total - 1,
        };
        self.active_hunk = Some(next);
        self.folded_hunks.remove(&next);
        Some((next + 1, total))
    }

    pub(crate) fn toggle_hunk_fold(&mut self, idx: usize) {
        if !self.folded_hunks.remove(&idx) {
            self.folded_hunks.insert(idx);
        }
    }

    pub(crate) fn split_rows(&self, hunk_idx: usize) -> Vec<SplitRow> {
        let DiffContent::Text { hunks, .. } = &self.content else {
            return Vec::new();
        };
        let Some(hunk) = hunks.get(hunk_idx) else {
            return Vec::new();
        };
        project_split_rows(&hunk.lines)
    }
}

/// Pairs consecutive remove and add runs side-by-side for split diff rendering.
pub(crate) fn project_split_rows(lines: &[DiffLine]) -> Vec<SplitRow> {
    let mut rows = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    while i < lines.len() {
        match lines[i].kind {
            DiffLineKind::Context => {
                rows.push(SplitRow {
                    left: Some(lines[i].clone()),
                    right: Some(lines[i].clone()),
                });
                i += 1;
            }
            DiffLineKind::Remove | DiffLineKind::Add => {
                let mut removes = Vec::new();
                let mut adds = Vec::new();
                while i < lines.len() && lines[i].kind != DiffLineKind::Context {
                    match lines[i].kind {
                        DiffLineKind::Remove => removes.push(lines[i].clone()),
                        DiffLineKind::Add => adds.push(lines[i].clone()),
                        DiffLineKind::Context => break,
                    }
                    i += 1;
                }
                let paired = removes.len().max(adds.len());
                for idx in 0..paired {
                    rows.push(SplitRow {
                        left: removes.get(idx).cloned(),
                        right: adds.get(idx).cloned(),
                    });
                }
            }
        }
    }
    rows
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireDiffLine {
    kind: DiffLineKind,
    old_line: Option<u32>,
    new_line: Option<u32>,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireDiffHunk {
    old_start: u32,
    old_lines: u32,
    new_start: u32,
    new_lines: u32,
    lines: Vec<WireDiffLine>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum WireDiff {
    Text {
        path: String,
        #[serde(rename = "oldPath", default)]
        old_path: Option<String>,
        #[serde(rename = "ref", default)]
        git_ref: Option<String>,
        #[serde(default)]
        partial: bool,
        additions: usize,
        deletions: usize,
        hunks: Vec<WireDiffHunk>,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        encoding: Option<ShownDiffEncoding>,
    },
    Binary {
        path: String,
        #[serde(default)]
        encoding: Option<ShownDiffEncoding>,
    },
    TooLarge {
        path: String,
        #[serde(default = "default_too_large_reason")]
        reason: TooLargeReason,
    },
    Same {
        path: String,
        #[serde(default)]
        encoding: Option<ShownDiffEncoding>,
    },
}

fn default_too_large_reason() -> TooLargeReason {
    TooLargeReason::FileTooLarge
}

pub(crate) fn parse_diff(value: Value, style: DiffViewStyle) -> Result<DiffDoc, Failure> {
    let wire: WireDiff = serde_json::from_value(value).map_err(|_| Failure::Failed)?;
    match wire {
        WireDiff::Text {
            path,
            old_path,
            git_ref,
            partial,
            additions,
            deletions,
            hunks,
            truncated,
            encoding,
        } => {
            if relative_path("", &path).as_deref() != Some(path.as_str()) {
                return Err(Failure::Invalid);
            }
            let safe_old = old_path
                .filter(|p| relative_path("", p).as_deref() == Some(p.as_str()))
                .map(SharedString::from);
            let mapped_hunks: Vec<DiffHunk> = hunks
                .into_iter()
                .map(|h| DiffHunk {
                    old_start: h.old_start,
                    old_lines: h.old_lines,
                    new_start: h.new_start,
                    new_lines: h.new_lines,
                    lines: h
                        .lines
                        .into_iter()
                        .map(|l| DiffLine {
                            kind: l.kind,
                            old_line: l.old_line,
                            new_line: l.new_line,
                            text: l.text.into(),
                        })
                        .collect(),
                })
                .collect();
            Ok(DiffDoc {
                path: path.into(),
                old_path: safe_old,
                git_ref: git_ref.map(SharedString::from),
                content: DiffContent::Text {
                    partial,
                    additions,
                    deletions,
                    hunks: mapped_hunks,
                    truncated,
                    encoding,
                },
                style,
                folded_hunks: BTreeSet::new(),
                active_hunk: None,
            })
        }
        WireDiff::Binary { path, encoding } => {
            if relative_path("", &path).as_deref() != Some(path.as_str()) {
                return Err(Failure::Invalid);
            }
            Ok(DiffDoc {
                path: path.into(),
                old_path: None,
                git_ref: None,
                content: DiffContent::Binary { encoding },
                style,
                folded_hunks: BTreeSet::new(),
                active_hunk: None,
            })
        }
        WireDiff::TooLarge { path, reason } => {
            if relative_path("", &path).as_deref() != Some(path.as_str()) {
                return Err(Failure::Invalid);
            }
            Ok(DiffDoc {
                path: path.into(),
                old_path: None,
                git_ref: None,
                content: DiffContent::TooLarge { reason },
                style,
                folded_hunks: BTreeSet::new(),
                active_hunk: None,
            })
        }
        WireDiff::Same { path, encoding } => {
            if relative_path("", &path).as_deref() != Some(path.as_str()) {
                return Err(Failure::Invalid);
            }
            Ok(DiffDoc {
                path: path.into(),
                old_path: None,
                git_ref: None,
                content: DiffContent::Same { encoding },
                style,
                folded_hunks: BTreeSet::new(),
                active_hunk: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_changes_index_and_filters_unsafe_paths() {
        let index = ChangesIndex::parse(json!({
            "files": [
                {"path": "src/main.rs", "oldPath": null, "status": "modified", "insertions": 4, "deletions": 2},
                {"path": "../escape.rs", "oldPath": null, "status": "added", "insertions": 1, "deletions": 0},
                {"path": "src/new.rs", "oldPath": "src/old.rs", "status": "renamed", "insertions": 0, "deletions": 0}
            ],
            "truncated": false
        }))
        .unwrap();
        assert_eq!(index.files.len(), 2);
        assert_eq!(index.status_of("src/main.rs"), Some(ChangeStatus::Modified));
        assert_eq!(ChangeStatus::Modified.short_badge(), "M");
        assert_eq!(ChangeStatus::Renamed.label(true), "已重命名");
        assert_eq!(
            index.get("src/new.rs").and_then(|c| c.old_path.as_deref()),
            Some("src/old.rs")
        );
        assert!(index.get("../escape.rs").is_none());
    }

    #[test]
    fn parses_diff_projects_split_rows_and_steps_hunks_with_unfold() {
        let mut doc = parse_diff(
            json!({
                "kind": "text",
                "path": "src/app.rs",
                "oldPath": null,
                "ref": null,
                "partial": false,
                "additions": 2,
                "deletions": 1,
                "truncated": false,
                "hunks": [
                    {
                        "oldStart": 1,
                        "oldLines": 3,
                        "newStart": 1,
                        "newLines": 4,
                        "lines": [
                            {"kind": "context", "oldLine": 1, "newLine": 1, "text": "fn main() {"},
                            {"kind": "remove", "oldLine": 2, "newLine": null, "text": "    old();"},
                            {"kind": "add", "oldLine": null, "newLine": 2, "text": "    new_a();"},
                            {"kind": "add", "oldLine": null, "newLine": 3, "text": "    new_b();"},
                            {"kind": "context", "oldLine": 3, "newLine": 4, "text": "}"}
                        ]
                    },
                    {
                        "oldStart": 20,
                        "oldLines": 1,
                        "newStart": 21,
                        "newLines": 1,
                        "lines": [
                            {"kind": "context", "oldLine": 20, "newLine": 21, "text": "// end"}
                        ]
                    }
                ]
            }),
            DiffViewStyle::Split,
        )
        .unwrap();

        assert_eq!(doc.hunk_count(), 2);
        let split = doc.split_rows(0);
        assert_eq!(split.len(), 4);
        assert!(split[1].left.is_some() && split[1].right.is_some());
        assert!(split[2].left.is_none() && split[2].right.is_some());

        doc.toggle_hunk_fold(1);
        assert!(doc.folded_hunks.contains(&1));
        assert_eq!(doc.step_hunk(true), Some((1, 2)));
        assert_eq!(doc.step_hunk(true), Some((2, 2)));
        assert!(!doc.folded_hunks.contains(&1));
        assert_eq!(doc.step_hunk(true), Some((1, 2)));
        assert_eq!(doc.step_hunk(false), Some((2, 2)));
    }
}
