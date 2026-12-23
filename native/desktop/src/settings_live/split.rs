//! Validated persistence and startup restoration of local GPUI split layouts.
//!
//! Only stable session keys, split structure, normalized positive ratios, and
//! focus are persisted inside the local GPUI profile. Draft text, project paths,
//! and absolute file paths are never stored or accepted.
use std::time::Duration;

use gpui::{Context, Task, Window};
use serde_json::{Map, Value, json};

use crate::{
    Page, Workbench,
    split::{PaneItem, SplitModel, SplitTreeNode},
};

const MAX_SPLIT_PANES: usize = 9;
const MAX_SPLIT_DEPTH: usize = 9;
const SPLIT_SHARE_UNITS: u32 = 10_000;
const SPLIT_DEBOUNCE_MS: u64 = 250;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SavedSplitDirection {
    Row,
    Column,
}

impl SavedSplitDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Column => "column",
        }
    }

    fn is_row(self) -> bool {
        matches!(self, Self::Row)
    }

    fn from_row(row: bool) -> Self {
        if row { Self::Row } else { Self::Column }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SavedSplitNode {
    Pane {
        session: String,
        units: u16,
    },
    Split {
        direction: SavedSplitDirection,
        units: u16,
        children: Vec<SavedSplitNode>,
    },
}

impl SavedSplitNode {
    fn with_units(self, units: u16) -> Self {
        match self {
            Self::Pane { session, .. } => Self::Pane { session, units },
            Self::Split {
                direction,
                children,
                ..
            } => Self::Split {
                direction,
                units,
                children,
            },
        }
    }

    fn to_wire_value(&self) -> Value {
        match self {
            Self::Pane { session, units } => json!({
                "kind": "pane",
                "session": session,
                "share": f64::from(*units) / f64::from(SPLIT_SHARE_UNITS),
            }),
            Self::Split {
                direction,
                units,
                children,
            } => json!({
                "kind": "split",
                "direction": direction.as_str(),
                "share": f64::from(*units) / f64::from(SPLIT_SHARE_UNITS),
                "children": children.iter().map(Self::to_wire_value).collect::<Vec<_>>(),
            }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SavedSplitLayout {
    pub(crate) root: SavedSplitNode,
    pub(crate) focus: String,
}

impl SavedSplitLayout {
    pub(crate) fn to_wire_value(&self) -> Value {
        json!({
            "root": self.root.to_wire_value(),
            "focus": self.focus,
        })
    }
}

pub(crate) enum RestoredSplit {
    None,
    Single(usize),
    Split { model: SplitModel, focus: usize },
}

#[derive(Default)]
pub(crate) struct LiveSplitState {
    pub(super) last_split: Option<SavedSplitLayout>,
    remembering: Option<(u32, Option<SavedSplitLayout>)>,
    debounce: Option<Task<()>>,
}

impl LiveSplitState {
    pub(super) fn clear_remembered(&mut self) {
        self.last_split = None;
        self.debounce = None;
    }

    pub(super) fn disconnected(&mut self) {
        self.remembering = None;
        self.debounce = None;
    }
}

fn is_valid_session_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 512 {
        return false;
    }
    if key.chars().any(char::is_control) {
        return false;
    }
    let bytes = key.as_bytes();
    if bytes.starts_with(b"/") || bytes.starts_with(b"\\\\") {
        return false;
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return false;
    }
    true
}

#[derive(Clone)]
enum RawNode {
    Pane {
        session: String,
        share: f64,
    },
    Split {
        direction: SavedSplitDirection,
        share: f64,
        children: Vec<RawNode>,
    },
}

impl RawNode {
    fn set_share(&mut self, next: f64) {
        match self {
            Self::Pane { share, .. } | Self::Split { share, .. } => *share = next,
        }
    }
}

fn quantize_nodes(items: Vec<(SavedSplitNode, f64)>) -> Option<Vec<SavedSplitNode>> {
    if items.len() < 2 || items.len() > MAX_SPLIT_PANES {
        return None;
    }
    let total: f64 = items.iter().map(|(_, share)| *share).sum();
    if !total.is_finite() || total <= 0.0 {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    let mut used: u32 = 0;
    let count = items.len();
    for (idx, (node, share)) in items.into_iter().enumerate() {
        let units = if idx + 1 == count {
            SPLIT_SHARE_UNITS.checked_sub(used)?
        } else {
            let scaled = ((share / total) * f64::from(SPLIT_SHARE_UNITS)).round();
            if !scaled.is_finite() || scaled <= 0.0 || scaled >= f64::from(SPLIT_SHARE_UNITS) {
                return None;
            }
            scaled as u32
        };
        if units == 0 || units >= SPLIT_SHARE_UNITS {
            return None;
        }
        used = used.checked_add(units)?;
        out.push(node.with_units(u16::try_from(units).ok()?));
    }
    (used == SPLIT_SHARE_UNITS).then_some(out)
}

fn normalize_raw_node(node: RawNode) -> Option<(SavedSplitNode, f64)> {
    match node {
        RawNode::Pane { session, share } => Some((
            SavedSplitNode::Pane {
                session,
                units: SPLIT_SHARE_UNITS as u16,
            },
            share,
        )),
        RawNode::Split {
            direction,
            share,
            children,
        } => {
            let mut flat = Vec::new();
            for child in children {
                let (norm, child_share) = normalize_raw_node(child)?;
                match norm {
                    SavedSplitNode::Split {
                        direction: child_dir,
                        children: grandchildren,
                        ..
                    } if child_dir == direction => {
                        for grand in grandchildren {
                            let grand_share = match &grand {
                                SavedSplitNode::Pane { units, .. }
                                | SavedSplitNode::Split { units, .. } => {
                                    f64::from(*units) / f64::from(SPLIT_SHARE_UNITS) * child_share
                                }
                            };
                            flat.push((grand, grand_share));
                        }
                    }
                    other => flat.push((other, child_share)),
                }
            }
            if flat.len() == 1 {
                let (only, _) = flat.pop()?;
                return Some((only, share));
            }
            let quantized = quantize_nodes(flat)?;
            Some((
                SavedSplitNode::Split {
                    direction,
                    units: SPLIT_SHARE_UNITS as u16,
                    children: quantized,
                },
                share,
            ))
        }
    }
}

fn exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|key| obj.contains_key(*key))
}

fn parse_raw_node(raw: &Value, depth: usize, seen: &mut Vec<String>) -> Option<RawNode> {
    if depth > MAX_SPLIT_DEPTH {
        return None;
    }
    let obj = raw.as_object()?;
    let share = obj.get("share")?.as_f64()?;
    if !share.is_finite() || share <= 0.0 || share > 1.0 {
        return None;
    }
    match obj.get("kind")?.as_str()? {
        "pane" => {
            if !exact_keys(obj, &["kind", "session", "share"]) {
                return None;
            }
            let session = obj.get("session")?.as_str()?;
            if !is_valid_session_key(session)
                || seen.len() >= MAX_SPLIT_PANES
                || seen.iter().any(|existing| existing == session)
            {
                return None;
            }
            seen.push(session.to_owned());
            Some(RawNode::Pane {
                session: session.to_owned(),
                share,
            })
        }
        "split" => {
            if !exact_keys(obj, &["kind", "direction", "share", "children"]) {
                return None;
            }
            let direction = match obj.get("direction")?.as_str()? {
                "row" => SavedSplitDirection::Row,
                "column" => SavedSplitDirection::Column,
                _ => return None,
            };
            let raw_children = obj.get("children")?.as_array()?;
            if raw_children.len() < 2 || raw_children.len() > MAX_SPLIT_PANES {
                return None;
            }
            let mut children = Vec::with_capacity(raw_children.len());
            for child in raw_children {
                children.push(parse_raw_node(child, depth + 1, seen)?);
            }
            Some(RawNode::Split {
                direction,
                share,
                children,
            })
        }
        _ => None,
    }
}

pub(crate) fn parse_saved_split(raw: &Value) -> Option<SavedSplitLayout> {
    let obj = raw.as_object()?;
    if !exact_keys(obj, &["root", "focus"]) {
        return None;
    }
    let focus = obj.get("focus")?.as_str()?;
    if !is_valid_session_key(focus) {
        return None;
    }
    let mut seen = Vec::new();
    let parsed = parse_raw_node(obj.get("root")?, 0, &mut seen)?;
    if seen.len() < 2
        || seen.len() > MAX_SPLIT_PANES
        || !seen.iter().any(|existing| existing == focus)
    {
        return None;
    }
    let (normalized, _) = normalize_raw_node(parsed)?;
    if !matches!(normalized, SavedSplitNode::Split { .. }) {
        return None;
    }
    Some(SavedSplitLayout {
        root: normalized.with_units(SPLIT_SHARE_UNITS as u16),
        focus: focus.to_owned(),
    })
}

fn filter_live_tree<'a, T: Copy>(
    node: &SplitTreeNode<T>,
    session_key: &impl Fn(T) -> Option<&'a str>,
    seen: &mut Vec<String>,
) -> Option<RawNode> {
    match node {
        SplitTreeNode::Pane { item, share } => {
            let share = f64::from(*share);
            if !share.is_finite() || share <= 0.0 {
                return None;
            }
            let key = session_key(*item)?;
            if !is_valid_session_key(key)
                || seen.len() >= MAX_SPLIT_PANES
                || seen.iter().any(|existing| existing == key)
            {
                return None;
            }
            seen.push(key.to_owned());
            Some(RawNode::Pane {
                session: key.to_owned(),
                share,
            })
        }
        SplitTreeNode::Split {
            row,
            share,
            children,
        } => {
            let share = f64::from(*share);
            if !share.is_finite() || share <= 0.0 {
                return None;
            }
            let mut kept = Vec::new();
            for child in children {
                if let Some(node) = filter_live_tree(child, session_key, seen) {
                    kept.push(node);
                }
            }
            if kept.is_empty() {
                return None;
            }
            if kept.len() == 1 {
                let mut only = kept.pop()?;
                only.set_share(share);
                return Some(only);
            }
            Some(RawNode::Split {
                direction: SavedSplitDirection::from_row(*row),
                share,
                children: kept,
            })
        }
    }
}

/// Convert a typed live split tree into a canonical saved layout containing
/// only persisted `Session` panes, always pruning standalone `NewChat` panes
/// and unsent drafts while falling back focus cleanly.
pub(crate) fn capture_saved_split_typed<'a>(
    tree: &SplitTreeNode<PaneItem>,
    active: PaneItem,
    session_key: impl Fn(usize) -> Option<&'a str>,
) -> Option<SavedSplitLayout> {
    let key_for = |item: PaneItem| match item {
        PaneItem::Session(idx) => session_key(idx),
        PaneItem::NewChat(_) => None,
    };
    let mut seen = Vec::new();
    let filtered = filter_live_tree(tree, &key_for, &mut seen)?;
    if seen.len() < 2 || seen.len() > MAX_SPLIT_PANES {
        return None;
    }
    let focus = key_for(active)
        .filter(|key| seen.iter().any(|existing| existing == key))
        .map(str::to_owned)
        .unwrap_or_else(|| seen[0].clone());
    let (normalized, _) = normalize_raw_node(filtered)?;
    if !matches!(normalized, SavedSplitNode::Split { .. }) {
        return None;
    }
    Some(SavedSplitLayout {
        root: normalized.with_units(SPLIT_SHARE_UNITS as u16),
        focus,
    })
}

/// Convert a live split tree into a canonical saved layout containing only
/// stable session keys, pruning unsent drafts and unavailable panes.
#[cfg(test)]
pub(crate) fn capture_saved_split<'a>(
    tree: &SplitTreeNode<usize>,
    active: usize,
    session_key: impl Fn(usize) -> Option<&'a str>,
) -> Option<SavedSplitLayout> {
    let mut seen = Vec::new();
    let filtered = filter_live_tree(tree, &session_key, &mut seen)?;
    if seen.len() < 2 || seen.len() > MAX_SPLIT_PANES {
        return None;
    }
    let focus = session_key(active)
        .filter(|key| seen.iter().any(|existing| existing == key))
        .map(str::to_owned)
        .unwrap_or_else(|| seen[0].clone());
    let (normalized, _) = normalize_raw_node(filtered)?;
    if !matches!(normalized, SavedSplitNode::Split { .. }) {
        return None;
    }
    Some(SavedSplitLayout {
        root: normalized.with_units(SPLIT_SHARE_UNITS as u16),
        focus,
    })
}

fn resolve_node(
    node: &SavedSplitNode,
    find_session: &impl Fn(&str) -> Option<usize>,
    seen: &mut Vec<usize>,
) -> Option<SplitTreeNode<usize>> {
    match node {
        SavedSplitNode::Pane { session, units } => {
            let index = find_session(session)?;
            if seen.len() >= MAX_SPLIT_PANES || seen.contains(&index) {
                return None;
            }
            seen.push(index);
            Some(SplitTreeNode::Pane {
                item: index,
                share: f32::from(*units) / SPLIT_SHARE_UNITS as f32,
            })
        }
        SavedSplitNode::Split {
            direction,
            units,
            children,
        } => {
            let share = f32::from(*units) / SPLIT_SHARE_UNITS as f32;
            let mut kept = Vec::new();
            for child in children {
                if let Some(resolved) = resolve_node(child, find_session, seen) {
                    kept.push(resolved);
                }
            }
            if kept.is_empty() {
                return None;
            }
            if kept.len() == 1 {
                let only = match kept.pop()? {
                    SplitTreeNode::Pane { item, .. } => SplitTreeNode::Pane { item, share },
                    SplitTreeNode::Split { row, children, .. } => SplitTreeNode::Split {
                        row,
                        share,
                        children,
                    },
                };
                return Some(only);
            }
            let total: f32 = kept
                .iter()
                .map(|child| match child {
                    SplitTreeNode::Pane { share, .. } | SplitTreeNode::Split { share, .. } => {
                        *share
                    }
                })
                .sum();
            if !total.is_finite() || total <= 0. {
                return None;
            }
            for child in &mut kept {
                match child {
                    SplitTreeNode::Pane { share, .. } | SplitTreeNode::Split { share, .. } => {
                        *share /= total;
                    }
                }
            }
            Some(SplitTreeNode::Split {
                row: direction.is_row(),
                share,
                children: kept,
            })
        }
    }
}

/// Resolve a saved split layout against currently available, non-archived
/// sessions, pruning deleted/archived panes and falling back focus cleanly.
pub(crate) fn resolve_saved_split(
    saved: &SavedSplitLayout,
    find_session: impl Fn(&str) -> Option<usize>,
) -> RestoredSplit {
    let mut seen = Vec::new();
    let Some(root) = resolve_node(&saved.root, &find_session, &mut seen) else {
        return RestoredSplit::None;
    };
    if seen.is_empty() {
        return RestoredSplit::None;
    }
    if seen.len() == 1 {
        return RestoredSplit::Single(seen[0]);
    }
    let focus = find_session(&saved.focus)
        .filter(|idx| seen.contains(idx))
        .unwrap_or(seen[0]);
    let root = match root {
        SplitTreeNode::Split { row, children, .. } => SplitTreeNode::Split {
            row,
            share: 1.0,
            children,
        },
        SplitTreeNode::Pane { item, .. } => return RestoredSplit::Single(item),
    };
    match SplitModel::from_tree(root, focus) {
        Some(model) => RestoredSplit::Split { model, focus },
        None => RestoredSplit::Single(focus),
    }
}

impl Workbench {
    fn capture_live_split(&self) -> Option<SavedSplitLayout> {
        let (tree, active) = self.split.export_typed_tree()?;
        capture_saved_split_typed(&tree, active, |idx| {
            self.sessions
                .get(idx)
                .and_then(super::available_session_key)
        })
    }

    pub(crate) fn schedule_live_split_save(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.live_settings.loaded()
            || !self.settings.restore_last_session
        {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SPLIT_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remember_live_split(cx);
            });
        });
        self.live_settings.split.debounce = Some(task);
    }

    pub(crate) fn remember_live_split(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.live_settings.loaded()
            || self.live_settings.pending.is_some()
            || self.live_settings.split.remembering.is_some()
            || !self.settings.restore_last_session
            || self.page != Page::Chat
            || self.split.is_resizing()
        {
            return;
        }
        self.live_settings.split.debounce = None;
        let desired = self.capture_live_split();
        if desired == self.live_settings.split.last_split {
            return;
        }
        let wire = desired.as_ref().map(SavedSplitLayout::to_wire_value);
        let data = json!({ "action": "rememberSplit", "split": wire });
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.split.remembering = Some((token, desired));
        }
    }

    pub(super) fn handle_remember_split_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, sent)) = self
            .live_settings
            .split
            .remembering
            .take_if(|(id, _)| *id == token)
        else {
            return false;
        };
        if result.as_ref().is_ok_and(|data| data["remembered"] == true) {
            self.live_settings.split.last_split = sent;
            self.remember_live_split(cx);
        } else {
            self.notice(
                self.theme
                    .tr("Could not save the split layout.", "无法保存分屏布局。"),
                cx,
            );
        }
        true
    }

    pub(super) fn try_restore_live_split(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(saved) = self.live_settings.split.last_split.as_ref() else {
            return false;
        };
        let resolved = resolve_saved_split(saved, |key| {
            self.sessions
                .iter()
                .position(|s| super::available_session_key(s) == Some(key))
        });
        match resolved {
            RestoredSplit::Split { model, focus } => {
                self.split.install_restored(model);
                self.open_session(focus, window, cx);
                true
            }
            RestoredSplit::Single(index) => {
                self.open_session(index, window, cx);
                true
            }
            RestoredSplit::None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn pane(session: &str, share: f64) -> Value {
        json!({ "kind": "pane", "session": session, "share": share })
    }

    fn split(direction: &str, share: f64, children: Vec<Value>) -> Value {
        json!({
            "kind": "split",
            "direction": direction,
            "share": share,
            "children": children,
        })
    }

    #[test]
    fn parse_and_roundtrip_nested_split_preserves_shares_and_focus() {
        let raw = json!({
            "root": split("row", 1.0, vec![
                pane("s1", 0.35),
                split("column", 0.65, vec![
                    pane("s2", 1.0 / 3.0),
                    pane("s3", 2.0 / 3.0),
                ]),
            ]),
            "focus": "s2",
        });
        let parsed = parse_saved_split(&raw).expect("valid split");
        assert_eq!(parsed.focus, "s2");
        let reparsed = parse_saved_split(&parsed.to_wire_value()).expect("roundtrip");
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn parse_rejects_over_limit_deep_duplicate_bad_share_and_path_payloads() {
        // > 9 panes
        let too_many = json!({
            "root": split("row", 1.0, (0..10).map(|i| pane(&format!("s{i}"), 0.1)).collect()),
            "focus": "s0",
        });
        assert_eq!(parse_saved_split(&too_many), None);

        // Depth > 9
        let mut deep = split("row", 1.0, vec![pane("s0", 0.5), pane("s1", 0.5)]);
        for i in 0..10 {
            deep = split(
                if i % 2 == 0 { "column" } else { "row" },
                1.0,
                vec![deep, pane(&format!("extra-{i}"), 0.5)],
            );
        }
        assert_eq!(
            parse_saved_split(&json!({ "root": deep, "focus": "s0" })),
            None
        );

        // Duplicate session keys
        let dup = json!({
            "root": split("row", 1.0, vec![pane("s1", 0.5), pane("s1", 0.5)]),
            "focus": "s1",
        });
        assert_eq!(parse_saved_split(&dup), None);

        // Invalid shares (zero, negative, >1, degenerate)
        for bad_share in [0.0, -0.2, 1.5, 1e-8] {
            let bad = json!({
                "root": split("row", 1.0, vec![pane("s1", bad_share), pane("s2", 1.0)]),
                "focus": "s1",
            });
            assert_eq!(parse_saved_split(&bad), None);
        }

        // Focus absent from tree
        let missing_focus = json!({
            "root": split("row", 1.0, vec![pane("s1", 0.5), pane("s2", 0.5)]),
            "focus": "s9",
        });
        assert_eq!(parse_saved_split(&missing_focus), None);

        // Extra fields (draft / projectPath) and absolute paths rejected
        let with_draft = json!({
            "root": split("row", 1.0, vec![
                json!({ "kind": "pane", "session": "s1", "share": 0.5, "draft": "secret" }),
                pane("s2", 0.5),
            ]),
            "focus": "s1",
        });
        assert_eq!(parse_saved_split(&with_draft), None);

        let with_abs_path = json!({
            "root": split("row", 1.0, vec![pane("C:\\Users\\demo\\proj", 0.5), pane("s2", 0.5)]),
            "focus": "s2",
        });
        assert_eq!(parse_saved_split(&with_abs_path), None);

        let with_posix_path = json!({
            "root": split("row", 1.0, vec![pane("/home/demo/proj", 0.5), pane("s2", 0.5)]),
            "focus": "s2",
        });
        assert_eq!(parse_saved_split(&with_posix_path), None);
    }

    #[test]
    fn capture_prunes_drafts_and_returns_none_when_single_real_session_remains() {
        let tree = SplitTreeNode::Split {
            row: true,
            share: 1.0,
            children: vec![
                SplitTreeNode::Pane {
                    item: 0,
                    share: 0.3,
                },
                SplitTreeNode::Pane {
                    item: 1,
                    share: 0.3,
                },
                SplitTreeNode::Pane {
                    item: 2,
                    share: 0.4,
                },
            ],
        };
        // Session 0 is an unsent draft (None), 1 and 2 are real sessions.
        let captured = capture_saved_split(&tree, 0, |idx| match idx {
            1 => Some("sess-1"),
            2 => Some("sess-2"),
            _ => None,
        })
        .expect("two real sessions remain");
        // Focus fell back from pruned draft to first remaining real session.
        assert_eq!(captured.focus, "sess-1");
        assert_eq!(
            captured.to_wire_value(),
            json!({
                "root": split("row", 1.0, vec![
                    pane("sess-1", 0.4286),
                    pane("sess-2", 0.5714),
                ]),
                "focus": "sess-1",
            })
        );

        // Only 1 real session + draft collapses to None (not saved as a split).
        assert_eq!(
            capture_saved_split(&tree, 1, |idx| (idx == 1).then_some("sess-1")),
            None
        );
    }

    #[test]
    fn resolve_prunes_deleted_or_archived_sessions_and_folds_narrow_windows() {
        let saved = parse_saved_split(&json!({
            "root": split("row", 1.0, vec![
                pane("s1", 0.3),
                split("column", 0.7, vec![
                    pane("s2", 0.4),
                    pane("s3", 0.6),
                ]),
            ]),
            "focus": "s2",
        }))
        .unwrap();

        // Full restore preserves ratios, focus, and automatic narrow single-column folding.
        let RestoredSplit::Split { model, focus } = resolve_saved_split(&saved, |k| match k {
            "s1" => Some(1),
            "s2" => Some(2),
            "s3" => Some(3),
            _ => None,
        }) else {
            panic!("expected full split restore");
        };
        assert_eq!(focus, 2);
        assert_eq!(model.active(), 2);
        let (wide, wide_bars) = model.layout_summary(1200., 800.);
        assert_eq!(wide.len(), 3);
        assert_eq!(wide_bars, 2);
        // 640x600 fits the vertically stacked column [2, 3] (360x488 <= 640x600).
        let (stacked, stacked_bars) = model.layout_summary(640., 600.);
        assert_eq!(
            stacked.iter().map(|&(id, _, _)| id).collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(model.active(), 2);
        assert_eq!(stacked_bars, 1);
        // 640x400 folds to the single focused pane with no divider.
        let (narrow, narrow_bars) = model.layout_summary(640., 400.);
        assert_eq!(narrow.len(), 1);
        assert_eq!(narrow_bars, 0);
        assert_eq!(narrow[0].0, 2);

        // Deleted focused session s2 prunes cleanly and shifts focus to s1.
        let RestoredSplit::Split { model, focus } = resolve_saved_split(&saved, |k| match k {
            "s1" => Some(1),
            "s3" => Some(3),
            _ => None,
        }) else {
            panic!("expected 2-pane pruned split");
        };
        assert_eq!(focus, 1);
        let (cells, _) = model.layout_summary(1400., 800.);
        assert_eq!(cells.len(), 2);
        assert!((cells[0].1 / (1400. - 8.) - 0.3).abs() < 0.002);

        // Full Model export -> capture -> wire JSON -> parse -> resolve round-trip.
        let (exported_tree, exported_active) = model.export_tree();
        let captured = capture_saved_split(&exported_tree, exported_active, |idx| match idx {
            1 => Some("s1"),
            3 => Some("s3"),
            _ => None,
        })
        .expect("captured split");
        let reparsed = parse_saved_split(&captured.to_wire_value()).expect("reparsed split");
        assert_eq!(captured, reparsed);
        assert!(matches!(
            resolve_saved_split(&reparsed, |k| match k {
                "s1" => Some(10),
                "s3" => Some(30),
                _ => None,
            }),
            RestoredSplit::Split { focus: 10, .. }
        ));

        // Only one surviving session collapses to Single.
        let single = resolve_saved_split(&saved, |k| (k == "s3").then_some(3));
        assert!(matches!(single, RestoredSplit::Single(3)));

        // Zero surviving sessions returns None.
        let none = resolve_saved_split(&saved, |_| None);
        assert!(matches!(none, RestoredSplit::None));
    }

    #[test]
    fn corrupt_last_split_does_not_fail_snapshot_deserialization() {
        let mut payload = super::super::capture(&Settings::default());
        payload["lastSplit"] = json!({ "root": "broken", "extra": 123 });
        let snap: super::super::Snapshot = serde_json::from_value(payload).unwrap();
        assert!(snap.last_split.is_some());
        assert_eq!(parse_saved_split(snap.last_split.as_ref().unwrap()), None);
    }

    #[test]
    fn capture_typed_prunes_standalone_new_chat_panes_and_falls_back_focus() {
        let tree = SplitTreeNode::Split {
            row: true,
            share: 1.0,
            children: vec![
                SplitTreeNode::Pane {
                    item: PaneItem::Session(1),
                    share: 0.4,
                },
                SplitTreeNode::Pane {
                    item: PaneItem::NewChat(2),
                    share: 0.2,
                },
                SplitTreeNode::Pane {
                    item: PaneItem::Session(3),
                    share: 0.4,
                },
            ],
        };
        // Even if slot 2 had a key in a mock map, PaneItem::NewChat is never persisted.
        let saved = capture_saved_split_typed(&tree, PaneItem::NewChat(2), |idx| match idx {
            1 => Some("sess-1"),
            2 => Some("should-not-persist"),
            3 => Some("sess-3"),
            _ => None,
        })
        .expect("two real sessions remain");
        assert_eq!(saved.focus, "sess-1");
        assert_eq!(
            saved.to_wire_value(),
            json!({
                "root": split("row", 1.0, vec![
                    pane("sess-1", 0.5),
                    pane("sess-3", 0.5),
                ]),
                "focus": "sess-1",
            })
        );

        // One real session + one standalone NewChat collapses to None.
        let single_real = SplitTreeNode::Split {
            row: true,
            share: 1.0,
            children: vec![
                SplitTreeNode::Pane {
                    item: PaneItem::Session(1),
                    share: 0.5,
                },
                SplitTreeNode::Pane {
                    item: PaneItem::NewChat(2),
                    share: 0.5,
                },
            ],
        };
        assert_eq!(
            capture_saved_split_typed(&single_real, PaneItem::NewChat(2), |idx| {
                (idx == 1).then_some("sess-1")
            }),
            None
        );
    }
}
