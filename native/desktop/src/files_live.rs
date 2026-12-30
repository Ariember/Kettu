//! Project-scoped live Files state. Nothing in this module accesses the filesystem.
mod conflict;
mod diff;
mod history;
mod hover;
mod markdown_find;
mod media;
mod media_audio;
mod mentions;
mod multi_root;
mod operations;
mod plugin_slot;
mod preview;
mod review;
mod search;
mod upload;
pub(crate) mod viewer;

#[allow(unused_imports)]
pub(crate) use conflict::{
    ConflictState, DiskKind, DiskStatus, copy_file_name, evaluate_probe, next_copy_path,
    short_version,
};
#[allow(unused_imports)]
pub(crate) use diff::{
    ChangeStatus, ChangesIndex, DiffContent, DiffDoc, DiffHunk, DiffLine, DiffLineKind,
    DiffViewStyle, FileChange, ShownDiffEncoding, SplitRow, TooLargeReason, parse_diff,
    project_split_rows,
};
pub(crate) use history::{
    FileCommitEntry, FileHistoryState, format_commit_time, parse_file_history,
};
pub(crate) use hover::{
    FILE_HOVER_CLOSE_DELAY_MS, FILE_HOVER_MAX_FOLDER_ITEMS, FILE_HOVER_OPEN_DELAY_MS, HoverEntry,
    HoverState, HoverTarget, slice_preview_text,
};
pub(crate) use markdown_find::{
    MAX_MARKDOWN_FIND_MATCHES, MarkdownFindState, MarkdownPreviewFindGate,
    can_trigger_markdown_preview_find, clamp_markdown_match, find_markdown_matches,
    step_markdown_match,
};
#[allow(unused_imports)]
pub(crate) use media::{
    AttachmentMeta, AudioDoc, DocxBlock, DocxPreview, OfficeArtifactFormat, OfficeDoc, PdfDoc,
    PdfPage, PptxPreview, SheetPreview, SlidePreview, VideoDoc, XlsxPreview, format_duration_ms,
    office_artifact_format,
};
#[allow(unused_imports)]
pub(crate) use media_audio::{
    is_audio_preview_sequence_active, start_audio_preview_playback, stop_audio_preview_playback,
};
pub(crate) use mentions::Matches;
pub(crate) use multi_root::{
    MultiRootBuildCtx, MultiRootRow, MultiRootState, WorkspaceRoot, parse_root_file_tab_id,
    root_file_display_path, root_file_tab_id,
};
#[allow(unused_imports)]
pub(crate) use operations::{
    BatchClipboard, DirectDeletePrompt, ExtendedAction, LinkFolderAdd, OperationsState,
    OutsidePathStat, PendingExtended, ProjectLinkTarget, ShownEncoding, StatKind, TextEncoding,
    TreeEditResolution, UnsavedAnswer, UnsavedCloseQueue, find_duplicate_batch_move_target,
    find_self_contained_batch_target, outermost_paths, parse_link_target, parse_outside_stat,
    remap_moved_path, resolve_moved_pairs, resolve_tree_edit_target, should_restore_cut_clipboard,
};
pub(crate) use plugin_slot::{
    KETTU_NATIVE_PREVIEW, PLUGIN_CODE_CHARS, PluginSlotUiState, SlotFacts, document_byte_size,
    file_exceeds_plugin_bytes, file_preview_revision, file_preview_subject,
    match_file_preview_entries, preview_extension_key, resolve_file_preview_choice, slot_shows,
    strip_host_prefix,
};
#[allow(unused_imports)]
pub(crate) use preview::{
    DEFAULT_FILE_READ_LIMIT, DecodedPreview, HTML_PREVIEW_LIMIT, HTML_PREVIEW_WARN_BYTES, ImageDoc,
    ImageSurface, ImageViewport, MediaDoc, MediaKind, PANE_FIT_MARGIN, PreviewReason,
    decode_preview, file_read_limit, image_surface, is_html_path, is_large_html_preview,
    is_media_preview_path, is_svg_path, validate_html_preview_url,
};
pub(crate) use review::{
    FileReviewItem, FileReviewState, QUOTE_LIMIT, ReviewComposer, extract_lines_text,
    format_file_reviews_prompt, line_ref,
};
#[allow(unused_imports)]
pub(crate) use search::{
    SearchRow, SearchState, SearchStatus, TruncationNotice, parse_search, split_all_highlights,
    split_highlight, truncation_notice, visible_search_rows,
};
#[allow(unused_imports)]
pub(crate) use upload::{
    ReplaceAsk, ReplaceChoice, UploadFailure, UploadItem, UploadQueue, UploadRequest, UploadSource,
    UploadStep, UploadSummary,
};

use gpui::{Entity, Pixels, Point, SharedString, Subscription, UniformListScrollHandle};
use gpui_component::input::EditorState;
use serde::Deserialize;
use serde_json::Value;
use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ExternalEditor {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
pub(crate) struct ExternalEditorsState {
    pub loading: bool,
    pub loaded: bool,
    pub editors: Vec<ExternalEditor>,
    pub last: Option<String>,
}

impl ExternalEditorsState {
    pub(crate) fn last_editor_name(&self) -> Option<&str> {
        let last = self.last.as_deref()?;
        self.editors
            .iter()
            .find(|e| e.id == last)
            .map(|e| e.name.as_str())
    }

    pub(crate) fn clear(&mut self) {
        self.loading = false;
        self.loaded = false;
        self.editors.clear();
        self.last = None;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FilesContextMenu {
    Tree {
        target: Option<String>,
        is_folder: bool,
        root: Option<String>,
        position: Point<Pixels>,
        editors_open: bool,
    },
    Tab {
        tab_index: usize,
        path: String,
        position: Point<Pixels>,
    },
}

#[derive(Default)]
pub(crate) struct State {
    pub projects: HashMap<usize, Workspace>,
    pub viewer: Option<viewer::Viewer>,
    pub plugin_slots: PluginSlotUiState,
    pub editors: ExternalEditorsState,
}

impl State {
    pub(crate) fn disconnect(&mut self) {
        stop_audio_preview_playback();
        self.viewer = None;
        self.editors.clear();
        for workspace in self.projects.values_mut() {
            workspace.pending.clear();
            workspace.ext_pending.clear();
            workspace.reset_tree();
            workspace.search.clear();
            workspace.pending_lines.clear();
            workspace.clipboard = None;
            workspace.cancel_delete();
            workspace.confirm = None;
            workspace.stale_docs.clear();
            workspace.stale_probes.clear();
            workspace.pending_reveal = None;
            workspace.changes.clear();
            workspace.changes_loaded = false;
            workspace.diffs.clear();
            workspace.upload.clear();
            workspace.operations.clear_transient();
            workspace.conflicts.clear();
            workspace.image_viewports.clear();
            workspace.close_stage_menu();
            workspace.preview_menu_open = false;
            workspace.context_menu = None;
            workspace.external_notice_open = false;
            workspace.closing_after_save.clear();
            workspace.rail_scope = RailScope::All;
            workspace.last_cut_clipboard = None;
            workspace.agent_folder = None;
            workspace.agent_tabs.clear();
            workspace.outside_focus = None;
            workspace.attachment_inspector = None;
            workspace.last_held_attachments = None;
            workspace.multi_root.clear();
            workspace.reviews.clear_transient();
            workspace.hover.clear();
            workspace.history.clear();
            workspace.documents.retain(|_, doc| doc.dirty());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileClipboard {
    pub path: String,
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TreeMoveDrag {
    pub(crate) index: usize,
    pub(crate) workspace: SharedString,
    pub(crate) paths: Rc<[String]>,
    pub(crate) folders: Rc<[bool]>,
    pub(crate) tab_from_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RailScope {
    #[default]
    All,
    Changed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StageMenu {
    #[default]
    More,
    Document,
    Editors,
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
    #[allow(dead_code)]
    pub ext_pending: HashMap<u32, PendingExtended>,
    #[allow(dead_code)]
    pub changes: ChangesIndex,
    #[allow(dead_code)]
    pub changes_loaded: bool,
    #[allow(dead_code)]
    pub diffs: HashMap<String, DiffDoc>,
    #[allow(dead_code)]
    pub upload: UploadQueue,
    #[allow(dead_code)]
    pub operations: OperationsState,
    #[allow(dead_code)]
    pub conflicts: HashMap<String, ConflictState>,
    #[allow(dead_code)]
    pub html_large_dismissed: BTreeSet<String>,
    #[allow(dead_code)]
    pub svg_source: bool,
    #[allow(dead_code)]
    pub collapsed_search_files: BTreeSet<String>,
    #[allow(dead_code)]
    pub image_viewports: HashMap<String, ImageViewport>,
    pub stage_menu_open: bool,
    pub stage_menu: StageMenu,
    pub stage_menu_anchor: gpui::Bounds<Pixels>,
    pub encoding_anchor: gpui::Bounds<Pixels>,
    pub encoding_menu_open: bool,
    pub editors_menu_open: bool,
    pub preview_menu_open: bool,
    pub context_menu: Option<FilesContextMenu>,
    pub rail_scope: RailScope,
    pub closing_after_save: BTreeSet<String>,
    #[allow(dead_code)]
    pub external_notice_open: bool,
    #[allow(dead_code)]
    pub last_cut_clipboard: Option<BatchClipboard>,
    #[allow(dead_code)]
    pub agent_folder: Option<Option<String>>,
    #[allow(dead_code)]
    pub agent_tabs: BTreeSet<String>,
    #[allow(dead_code)]
    pub outside_focus: Option<OutsidePathStat>,
    #[allow(dead_code)]
    pub attachment_inspector: Option<crate::composer::attachments::AttachmentInspector>,
    #[allow(dead_code)]
    pub last_held_attachments: Option<Vec<String>>,
    pub multi_root: MultiRootState,
    pub reviews: FileReviewState,
    pub hover: HoverState,
    pub history: FileHistoryState,
    pub markdown_find: MarkdownFindState,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Conflict,
    Taken,
    Invalid,
    Restricted,
    Unavailable,
    HostUpdateRequired,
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
            "unsupported_version" => Self::HostUpdateRequired,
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

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct Moved {
    pub paths: Vec<String>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum DirectDeleteStatus {
    Done,
    NoTrash,
}

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct DirectDeleted {
    pub status: DirectDeleteStatus,
    pub paths: Vec<String>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct SavedCopy {
    pub path: String,
    pub version: String,
    pub size: u64,
}

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct Uploaded {
    pub path: String,
    pub size: u64,
}

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct StatResult {
    pub kind: StatKind,
    pub path: String,
}

#[allow(dead_code)]
#[derive(Deserialize)]
pub(crate) struct HtmlPreviewUrl {
    pub url: String,
}

pub(crate) enum Document {
    Text(Text),
    Image(ImageDoc),
    Audio(AudioDoc),
    Video(VideoDoc),
    Pdf(PdfDoc),
    Office(OfficeDoc),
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
    pub preview_edits: OnceCell<SharedString>,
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
    pub(crate) fn close_stage_menu(&mut self) {
        self.stage_menu_open = false;
        self.encoding_menu_open = false;
        self.editors_menu_open = false;
    }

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

    pub fn changing_encoding(&self, path: &str) -> bool {
        self.ext_pending.values().any(|p| {
            matches!(&p.action, ExtendedAction::SetEncoding { path: target, .. } if target == path)
        })
    }

    pub fn saving(&self, path: &str) -> bool {
        self.pending
            .values()
            .any(|p| matches!(&p.action, Action::Write{path: file, ..} if file == path))
    }

    pub fn saving_under(&self, path: &str) -> bool {
        self.pending
            .values()
            .any(|p| matches!(&p.action, Action::Write { path: file, .. } if inside(file, path)))
    }

    pub fn reading(&self, path: &str) -> bool {
        self.pending.values().any(|p| {
            matches!(
                &p.action,
                Action::Read(file) | Action::Preview(file) if file == path
            )
        }) || self.ext_pending.values().any(|p| {
            matches!(
                &p.action,
                ExtendedAction::ReadAgentFile(file) | ExtendedAction::MediaOpen(file)
                    if file == path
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
        if self.documents.iter().any(|(p, doc)| {
            inside(p, path) && matches!(doc, Document::Audio(a) if a.playing_seq.is_some())
        }) {
            stop_audio_preview_playback();
        }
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
        self.conflicts.retain(|p, _| !inside(p, path));
        self.diffs.retain(|p, _| !inside(p, path));
        self.image_viewports.retain(|p, _| !inside(p, path));
        self.agent_tabs.retain(|p| !inside(p, path));
        self.closing_after_save.retain(|p| !inside(p, path));
    }

    /// Remaps open dirty documents and auxiliary per-path state after rename/move,
    /// while dropping clean documents so they reload cleanly under their new names.
    pub fn remap_moved_documents(&mut self, pairs: &[(String, String)]) {
        if pairs.is_empty() {
            return;
        }
        let mut next_docs = HashMap::with_capacity(self.documents.len());
        for (path, doc) in std::mem::take(&mut self.documents) {
            let mapped = remap_moved_path(&path, pairs);
            if mapped == path {
                next_docs.insert(path, doc);
            } else if doc.dirty() {
                next_docs.insert(mapped, doc);
            }
        }
        self.documents = next_docs;
        self.stale_docs = std::mem::take(&mut self.stale_docs)
            .into_iter()
            .map(|p| remap_moved_path(&p, pairs))
            .collect();
        self.stale_probes = std::mem::take(&mut self.stale_probes)
            .into_iter()
            .map(|p| remap_moved_path(&p, pairs))
            .collect();
        self.pending_lines = std::mem::take(&mut self.pending_lines)
            .into_iter()
            .map(|(p, line)| (remap_moved_path(&p, pairs), line))
            .collect();
        self.conflicts = std::mem::take(&mut self.conflicts)
            .into_iter()
            .map(|(p, state)| (remap_moved_path(&p, pairs), state))
            .collect();
        self.image_viewports = std::mem::take(&mut self.image_viewports)
            .into_iter()
            .map(|(p, vp)| (remap_moved_path(&p, pairs), vp))
            .collect();
        self.html_large_dismissed = std::mem::take(&mut self.html_large_dismissed)
            .into_iter()
            .map(|p| remap_moved_path(&p, pairs))
            .collect();
        self.closing_after_save = std::mem::take(&mut self.closing_after_save)
            .into_iter()
            .map(|p| remap_moved_path(&p, pairs))
            .collect();
        for (from, _) in pairs {
            self.diffs.retain(|p, _| !inside(p, from));
        }
    }

    #[allow(dead_code)]
    pub fn claim_ext(&mut self, id: usize, project: &str, token: u32) -> Option<ExtendedAction> {
        let pending = self.ext_pending.get(&token)?;
        if pending.id != id || pending.project != project {
            return None;
        }
        self.ext_pending.remove(&token).map(|p| p.action)
    }

    #[allow(dead_code)]
    pub fn busy_any(&self) -> bool {
        self.busy()
            || self.ext_pending.values().any(|p| {
                matches!(
                    p.action,
                    ExtendedAction::Move { .. }
                        | ExtendedAction::Upload { .. }
                        | ExtendedAction::DirectDelete { .. }
                        | ExtendedAction::SaveCopy { .. }
                )
            })
    }

    pub fn watch_session_stale(&self, owner_current: impl Fn(usize) -> bool) -> bool {
        self.watch_session.is_some_and(|id| !owner_current(id))
    }

    pub fn invalidate_secondary_tree(&mut self, root: &str) {
        self.multi_root.secondary_trees.remove(root);
        self.multi_root.secondary_errors.remove(root);
        self.multi_root.secondary_folder_errors.remove(root);
        self.ext_pending.retain(|_, p| {
            !matches!(&p.action, ExtendedAction::RootList(r) | ExtendedAction::RootFolder { root: r, .. } if r == root)
        });
    }

    pub fn mark_changed(&mut self, active_path: Option<&str>, secondary_root: Option<&str>) {
        self.hover.invalidate_cache();
        if let Some(root) = secondary_root {
            self.invalidate_secondary_tree(root);
        } else {
            self.refresh = true;
            self.changes_loaded = false;
            self.diffs.clear();
            if matches!(self.confirm, Some(Confirm::Delete { .. })) || self.preparing_delete() {
                self.cancel_delete();
                self.error = Some(Failure::Changed);
            }
        }
        let affected = |path: &str| path.split_once('\0').map(|(root, _)| root) == secondary_root;
        let active_path = active_path.filter(|path| affected(path));
        let saving_paths: BTreeSet<String> = self
            .pending
            .values()
            .filter_map(|p| match &p.action {
                Action::Write { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        self.stale_docs.retain(|path| !affected(path));
        self.stale_probes
            .retain(|path| self.documents.get(path).is_some_and(Document::dirty));
        self.documents.retain(|path, doc| {
            if !affected(path) || saving_paths.contains(path) {
                return true;
            }
            if doc.dirty() {
                self.stale_probes.insert(path.clone());
                return true;
            }
            if active_path != Some(path.as_str()) {
                return false;
            }
            if !matches!(doc, Document::Text(text) if text.error == Some(Failure::Conflict)) {
                self.stale_docs.insert(path.clone());
            }
            true
        });
        // A read started before the notification may still return the previous contents.
        for p in self.pending.values() {
            if let Action::Read(path) | Action::Preview(path) = &p.action
                && affected(path)
                && !saving_paths.contains(path)
            {
                self.stale_docs.insert(path.clone());
            }
        }
        if let Some(path) = active_path
            && self.reading(path)
            && !saving_paths.contains(path)
        {
            self.stale_docs.insert(path.to_owned());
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
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    ignored: Vec<String>,
    #[serde(default)]
    ignored_folders: Vec<String>,
    #[serde(default)]
    partial_folders: Vec<String>,
    #[serde(default)]
    external_symlinks: Vec<String>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    digest: Option<String>,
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
    #[allow(dead_code)]
    pub partial_folders: BTreeSet<String>,
    #[allow(dead_code)]
    pub external_symlinks: Vec<String>,
    #[allow(dead_code)]
    pub digest: Option<String>,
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
            digest: list.digest,
            ..Self::default()
        };
        let mut entries = HashMap::<String, (Kind, bool)>::new();
        let root = folder.unwrap_or_default();
        tree.children.entry(root.to_owned()).or_default();
        for partial in &list.partial_folders {
            tree.lazy.insert(partial.clone());
            tree.partial_folders.insert(partial.clone());
        }
        tree.external_symlinks = list.external_symlinks.clone();
        tree.external_symlinks.sort();
        tree.external_symlinks.dedup();
        for (paths, kind, ignored) in [
            (list.paths, Kind::File, false),
            (list.folders, Kind::Folder, false),
            (list.partial_folders, Kind::Folder, false),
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

    /// Returns `Ok(None)` when the host confirmed the previously cached `digest` is unchanged.
    #[allow(dead_code)]
    pub fn parse_if_changed(value: Value) -> Result<Option<Self>, Failure> {
        if value.get("unchanged").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        Self::parse(value, None).map(Some)
    }

    pub fn merge(&mut self, other: Self) {
        self.truncated |= other.truncated;
        self.lazy.extend(other.lazy);
        self.partial_folders.extend(other.partial_folders);
        for link in other.external_symlinks {
            if !self.external_symlinks.contains(&link) {
                self.external_symlinks.push(link);
            }
        }
        self.external_symlinks.sort();
        self.children.extend(other.children);
        self.names.extend(other.names);
    }

    #[allow(dead_code)]
    pub fn has_entry(&self, path: &str) -> bool {
        self.kind(path).is_some()
            || self.partial_folders.contains(path)
            || self.lazy.contains(path)
            || self.children.contains_key(path)
    }

    #[allow(dead_code)]
    pub fn visible_external_symlinks(&self, show_ignored: bool) -> Vec<String> {
        let mut out: Vec<String> = self
            .external_symlinks
            .iter()
            .filter(|link| show_ignored || !self.is_ignored(link))
            .cloned()
            .collect();
        out.sort();
        out.dedup();
        out
    }

    #[allow(dead_code)]
    pub fn format_external_symlink_preview(
        paths: &[String],
        max_items: usize,
    ) -> (Vec<String>, usize) {
        if max_items == 0 {
            return (Vec::new(), paths.len());
        }
        let visible = paths.iter().take(max_items).cloned().collect();
        let overflow = paths.len().saturating_sub(max_items);
        (visible, overflow)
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

        ws.mark_changed(Some("active.bin"), None);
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
        ws.mark_changed(Some("saving.bin"), None);
        assert!(!ws.stale_docs.contains("saving.bin"));
        assert!(matches!(
            ws.confirm,
            Some(Confirm::Discard { ref path, close: false }) if path == "saving.bin"
        ));

        // Controlled probe queue consumes once (no polling/refresh loop).
        ws.queue_probe("active.bin");
        assert!(ws.take_stale_probe("active.bin"));
        assert!(!ws.take_stale_probe("active.bin"));

        // Remapping moved paths preserves auxiliary state for moved entries and clears diffs.
        ws.pending_lines.insert("src/a.rs".into(), 42);
        ws.closing_after_save.insert("src/a.rs".into());
        ws.remap_moved_documents(&[("src".into(), "pkg/src".into())]);
        assert_eq!(ws.pending_lines.get("pkg/src/a.rs"), Some(&42));
        assert!(ws.closing_after_save.contains("pkg/src/a.rs"));
        assert!(!ws.pending_lines.contains_key("src/a.rs"));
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
        ws.mark_changed(None, None);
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

    #[test]
    fn parses_partial_folders_optional_fields_unchanged_digest_and_ext_pending() {
        // Minimal listing without optional ignored/external fields must parse cleanly.
        let minimal =
            Tree::parse(json!({"paths": ["README.md"], "truncated": false}), None).unwrap();
        assert_eq!(minimal.kind("README.md"), Some(Kind::File));

        // Unchanged digest short-circuits tree rebuild.
        assert!(
            Tree::parse_if_changed(json!({"unchanged": true, "digest": "d1"}))
                .unwrap()
                .is_none()
        );

        // Partial folders register as lazy non-ignored folders.
        let with_partial = Tree::parse(
            json!({
                "paths": ["src/a.rs"],
                "partialFolders": ["huge"],
                "externalSymlinks": ["ext-a", "ext-b"],
                "truncated": true,
                "digest": "d2"
            }),
            None,
        )
        .unwrap();
        assert_eq!(with_partial.digest.as_deref(), Some("d2"));
        assert!(with_partial.lazy.contains("huge"));
        assert!(with_partial.partial_folders.contains("huge"));
        assert!(with_partial.has_entry("huge"));
        let (shown, overflow) = Tree::format_external_symlink_preview(
            &with_partial.visible_external_symlinks(false),
            1,
        );
        assert_eq!(shown, vec!["ext-a"]);
        assert_eq!(overflow, 1);

        // Extended pending tokens enforce exact session & project isolation and clear on disconnect.
        let mut state = State::default();
        let ws = state.projects.entry(0).or_default();
        ws.ext_pending.insert(
            77,
            PendingExtended {
                id: 2,
                project: "wt".into(),
                action: ExtendedAction::Move {
                    paths: vec!["a.rs".into()],
                    folder: "dst".into(),
                },
            },
        );
        assert!(ws.busy_any());
        assert!(ws.claim_ext(1, "wt", 77).is_none());
        assert!(ws.claim_ext(2, "other", 77).is_none());
        assert!(matches!(
            ws.claim_ext(2, "wt", 77),
            Some(ExtendedAction::Move { .. })
        ));
        ws.ext_pending.insert(
            78,
            PendingExtended {
                id: 2,
                project: "wt".into(),
                action: ExtendedAction::MediaOpen("/tmp/shot.png".into()),
            },
        );
        ws.ext_pending.insert(
            79,
            PendingExtended {
                id: 2,
                project: "wt".into(),
                action: ExtendedAction::ReadAgentFile("/home/u/.agent/plan.md".into()),
            },
        );
        assert!(ws.reading("/tmp/shot.png"));
        assert!(ws.reading("/home/u/.agent/plan.md"));
        assert!(!ws.reading("other.png"));
        assert!(!ws.busy_any());
    }
}
