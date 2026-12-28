mod live;
mod tab_strip;

use super::{
    Panes,
    data::{ChangeKind, ProjectData, SyntheticFile},
    local_fs::{
        self, FsErrorKind, LocalFilePreview, LocalFolderSnapshot, LocalScanSnapshot, format_bytes,
    },
    markdown::{
        FilePreviewOptions, preview_scope, render_file_preview, render_mermaid_file_preview,
    },
    widgets::{
        DiffLayout, MONO_FONT, change_badge, file_kind_icon, file_name, icon_tool_btn,
        is_double_click, isolation_badge, line_counts, pane_btn, parent_folder, readonly_badge,
        render_diff_hunks, segmented_pair, toggle_keyed_index,
    },
};
use crate::{
    Pane, Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, FontWeight, KeyDownEvent,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Editor, EditorState, GutterStyle, Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

const WIDE_FILES_PX: f32 = 540.0;
const MAX_FILTERED_RESULTS_SHOWN: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DocViewMode {
    Code,
    Preview,
    Diff,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    File,
    Content,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RailScope {
    All,
    ThisTurn,
}

#[derive(Clone, PartialEq, Eq)]
enum TreeEditKind {
    NewFile { folder: String },
    NewFolder { folder: String },
    Rename { path: String },
}

#[derive(Clone)]
pub(super) struct OpenTab {
    pub(super) path: String,
    pub(super) preview: bool,
    pub(super) view_mode: DocViewMode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalRootStatus {
    Loading,
    Ready,
    Failed(FsErrorKind),
}

#[derive(Clone)]
struct LocalFolderMeta {
    ignored: bool,
    loaded: bool,
    loading: bool,
    error: Option<FsErrorKind>,
}

#[derive(Clone)]
enum LocalPreviewSlot {
    Loading(u64),
    Loaded(LocalFilePreview),
}

pub(super) struct LocalWorkspaceState {
    generation: u64,
    canonical_root: Option<PathBuf>,
    status: LocalRootStatus,
    folders: BTreeMap<String, LocalFolderMeta>,
    files: BTreeMap<String, bool>,
    external_links: BTreeMap<String, bool>,
    truncated: bool,
    external_notice_open: bool,
    previews: HashMap<String, LocalPreviewSlot>,
    next_read: u64,
}

impl LocalWorkspaceState {
    fn new_loading(generation: u64) -> Self {
        Self {
            generation,
            canonical_root: None,
            status: LocalRootStatus::Loading,
            folders: BTreeMap::new(),
            files: BTreeMap::new(),
            external_links: BTreeMap::new(),
            truncated: false,
            external_notice_open: false,
            previews: HashMap::new(),
            next_read: 0,
        }
    }

    fn apply_root_snapshot(&mut self, outcome: Result<LocalScanSnapshot, FsErrorKind>) {
        match outcome {
            Ok(snap) => {
                self.canonical_root = Some(snap.canonical_root);
                self.status = LocalRootStatus::Ready;
                self.folders.clear();
                for folder in snap.folders {
                    self.folders.insert(
                        folder.path,
                        LocalFolderMeta {
                            ignored: folder.ignored,
                            loaded: folder.loaded,
                            loading: false,
                            error: None,
                        },
                    );
                }
                self.files.clear();
                for file in snap.files {
                    self.files.insert(file.path, file.ignored);
                }
                self.external_links.clear();
                for link in snap.external_links {
                    self.external_links.insert(link.path, link.ignored);
                }
                self.truncated = snap.truncated;
            }
            Err(kind) => {
                self.status = LocalRootStatus::Failed(kind);
            }
        }
    }

    fn apply_folder_snapshot(
        &mut self,
        folder_rel: &str,
        outcome: Result<LocalFolderSnapshot, FsErrorKind>,
    ) {
        match outcome {
            Ok(snap) => {
                if let Some(meta) = self.folders.get_mut(folder_rel) {
                    meta.loading = false;
                    meta.loaded = true;
                    meta.error = None;
                }
                if snap.truncated {
                    self.truncated = true;
                }
                for folder in snap.folders {
                    self.folders.entry(folder.path).or_insert(LocalFolderMeta {
                        ignored: folder.ignored,
                        loaded: folder.loaded,
                        loading: false,
                        error: None,
                    });
                }
                for file in snap.files {
                    self.files.insert(file.path, file.ignored);
                }
                for link in snap.external_links {
                    self.external_links.insert(link.path, link.ignored);
                }
            }
            Err(kind) => {
                if let Some(meta) = self.folders.get_mut(folder_rel) {
                    meta.loading = false;
                    meta.error = Some(kind);
                }
            }
        }
    }
}

pub(super) struct ProjectFilesUi {
    pub(super) tabs: Vec<OpenTab>,
    pub(super) active_tab: Option<usize>,
    pub(super) expanded_folders: BTreeSet<String>,
    pub(super) selected_path: Option<String>,
    tree_focus: Option<FocusHandle>,
    tree_anchor: Option<SharedString>,
    pub(super) rail_open: bool,
    pub(super) rail_wide: bool,
    pub(super) show_ignored: bool,
    search_mode: SearchMode,
    scope: RailScope,
    soft_wrap: bool,
    diff_layout: DiffLayout,
    folded_hunks: BTreeMap<String, BTreeSet<usize>>,
    expanded_contexts: BTreeMap<String, BTreeSet<usize>>,
    copied_path: Option<String>,
    tree_edit: Option<TreeEditKind>,
    local: Option<LocalWorkspaceState>,
    editors: HashMap<String, Entity<EditorState>>,
    pub(super) editor_focus: Option<FocusHandle>,
    search_input: Option<Entity<InputState>>,
    draft_input: Option<Entity<InputState>>,
    pub(super) review_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

#[derive(Debug, PartialEq, Eq)]
enum FileClose {
    Missing,
    Unsaved,
    Closed,
}

impl ProjectFilesUi {
    pub(super) fn is_local(&self) -> bool {
        self.local.is_some()
    }

    fn request_close(&mut self, project: &ProjectData, idx: usize) -> FileClose {
        let Some(tab) = self.tabs.get(idx) else {
            return FileClose::Missing;
        };
        if !self.is_local()
            && project
                .files
                .iter()
                .find(|f| f.path == tab.path)
                .is_some_and(SyntheticFile::is_dirty)
        {
            // Bring the existing Save / Revert controls into view and keep the edited tab pinned.
            self.selected_path = Some(tab.path.clone());
            self.active_tab = Some(idx);
            self.tabs[idx].preview = false;
            return FileClose::Unsaved;
        }
        let active = self.active_tab == Some(idx);
        close_tab_at(self, idx);
        if active {
            self.selected_path = self.active_tab.map(|i| self.tabs[i].path.clone());
        }
        FileClose::Closed
    }
}

#[derive(Default)]
pub(super) struct FilesPaneState {
    next_generation: u64,
    pub(super) per_project: Vec<ProjectFilesUi>,
}

impl FilesPaneState {
    pub(super) fn push_project(&mut self, data: &ProjectData) {
        let is_local = data.local_root.is_some();
        let mut expanded = BTreeSet::new();
        let mut tabs = Vec::new();
        let mut first_path = None;

        if !is_local {
            for f in &data.folders {
                if !f.starts_with("dist") && !f.starts_with("target") {
                    expanded.insert(f.clone());
                }
            }
            first_path = data
                .files
                .iter()
                .find(|f| !f.ignored)
                .map(|f| f.path.clone());
            if let Some(ref p) = first_path {
                let mode = if is_markdown_path(p) || is_mermaid_path(p) {
                    DocViewMode::Preview
                } else {
                    DocViewMode::Code
                };
                tabs.push(OpenTab {
                    path: p.clone(),
                    preview: false,
                    view_mode: mode,
                });
            }
            if let Some(readme) = data.files.iter().find(|f| f.path == "README.md")
                && first_path.as_deref() != Some("README.md")
            {
                tabs.push(OpenTab {
                    path: readme.path.clone(),
                    preview: true,
                    view_mode: DocViewMode::Preview,
                });
            }
        }

        let active_tab = if tabs.is_empty() { None } else { Some(0) };
        let local = if is_local {
            self.next_generation += 1;
            Some(LocalWorkspaceState::new_loading(self.next_generation))
        } else {
            None
        };

        self.per_project.push(ProjectFilesUi {
            tabs,
            active_tab,
            expanded_folders: expanded,
            selected_path: first_path,
            tree_focus: None,
            tree_anchor: None,
            rail_open: true,
            rail_wide: false,
            show_ignored: false,
            search_mode: SearchMode::File,
            scope: RailScope::All,
            soft_wrap: true,
            diff_layout: DiffLayout::Unified,
            folded_hunks: BTreeMap::new(),
            expanded_contexts: BTreeMap::new(),
            copied_path: None,
            tree_edit: None,
            local,
            editors: HashMap::new(),
            editor_focus: None,
            search_input: None,
            draft_input: None,
            review_input: None,
            subscriptions: Vec::new(),
        });
    }

    pub(super) fn reset_for_local(&mut self, idx: usize) -> u64 {
        self.next_generation += 1;
        let generation = self.next_generation;
        if let Some(ui) = self.per_project.get_mut(idx) {
            ui.tabs.clear();
            ui.active_tab = None;
            ui.expanded_folders.clear();
            ui.selected_path = None;
            ui.rail_open = true;
            ui.scope = RailScope::All;
            ui.folded_hunks.clear();
            ui.expanded_contexts.clear();
            ui.copied_path = None;
            ui.tree_edit = None;
            ui.editors.clear();
            ui.local = Some(LocalWorkspaceState::new_loading(generation));
        }
        generation
    }
}

pub(super) fn spawn_local_root_scan(
    project_key: String,
    folder: PathBuf,
    generation: u64,
    cx: &mut Context<Workbench>,
) {
    let background = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        let outcome = background
            .spawn(async move { local_fs::scan_project_root(&folder) })
            .await;
        _ = this.update(cx, |this, cx| {
            let Some(idx) = this
                .panes
                .projects
                .iter()
                .position(|p| p.key == project_key)
            else {
                return;
            };
            let Some(local) = this.panes.files.per_project[idx].local.as_mut() else {
                return;
            };
            if local.generation != generation {
                return;
            }
            local.apply_root_snapshot(outcome);
            cx.notify();
        });
    })
    .detach();
}

fn reload_local_root(this: &mut Workbench, proj_idx: usize, cx: &mut Context<Workbench>) {
    let Some(folder) = this.panes.projects[proj_idx].local_root.clone() else {
        return;
    };
    let project_key = this.panes.projects[proj_idx].key.clone();
    this.panes.files.next_generation += 1;
    let generation = this.panes.files.next_generation;

    let ui = &mut this.panes.files.per_project[proj_idx];
    ui.editors.clear();
    // Do not permit a file read against a stale canonical root. The active
    // tab is read again by ensure_files_inputs after this scan succeeds.
    ui.local = Some(LocalWorkspaceState::new_loading(generation));
    spawn_local_root_scan(project_key, folder, generation, cx);
    cx.notify();
}

fn spawn_local_folder_scan(
    project_key: String,
    canonical_root: PathBuf,
    folder_rel: String,
    generation: u64,
    cx: &mut Context<Workbench>,
) {
    let background = cx.background_executor().clone();
    let rel_for_task = folder_rel.clone();
    cx.spawn(async move |this, cx| {
        let outcome = background
            .spawn(async move { local_fs::scan_single_folder(&canonical_root, &rel_for_task) })
            .await;
        _ = this.update(cx, |this, cx| {
            let Some(idx) = this
                .panes
                .projects
                .iter()
                .position(|p| p.key == project_key)
            else {
                return;
            };
            let Some(local) = this.panes.files.per_project[idx].local.as_mut() else {
                return;
            };
            if local.generation != generation {
                return;
            }
            local.apply_folder_snapshot(&folder_rel, outcome);
            cx.notify();
        });
    })
    .detach();
}

fn request_local_file_preview(
    panes: &mut Panes,
    proj_idx: usize,
    rel_path: &str,
    force_reload: bool,
    cx: &mut Context<Workbench>,
) {
    let project_key = panes.projects[proj_idx].key.clone();
    let ui = &mut panes.files.per_project[proj_idx];
    let Some(local) = ui.local.as_mut() else {
        return;
    };
    if !force_reload && local.previews.contains_key(rel_path) {
        return;
    }
    let Some(canonical_root) = local.canonical_root.clone() else {
        return;
    };
    let generation = local.generation;
    ui.editors.remove(rel_path);
    local.next_read += 1;
    let read = local.next_read;
    local
        .previews
        .insert(rel_path.to_string(), LocalPreviewSlot::Loading(read));
    let path_owned = rel_path.to_string();
    let path_for_task = path_owned.clone();
    let background = cx.background_executor().clone();
    cx.spawn(async move |this, cx| {
        let preview = background
            .spawn(async move { local_fs::read_file_preview(&canonical_root, &path_for_task) })
            .await;
        _ = this.update(cx, |this, cx| {
            let Some(idx) = this
                .panes
                .projects
                .iter()
                .position(|p| p.key == project_key)
            else {
                return;
            };
            let ui = &mut this.panes.files.per_project[idx];
            let Some(local) = ui.local.as_mut() else {
                return;
            };
            if local.generation != generation ||
                !matches!(local.previews.get(&path_owned),Some(LocalPreviewSlot::Loading(current)) if *current==read) {
                return;
            }
            ui.editors.remove(&path_owned);
            local
                .previews
                .insert(path_owned, LocalPreviewSlot::Loaded(preview));
            cx.notify();
        });
    })
    .detach();
}

pub(super) fn open_file_at(
    panes: &mut Panes,
    proj_idx: usize,
    path: &str,
    pin: bool,
    show_diff: bool,
    _window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(project) = panes.projects.get(proj_idx) else {
        return;
    };
    let is_local = panes.files.per_project[proj_idx].is_local();
    if is_local {
        let exists = panes.files.per_project[proj_idx]
            .local
            .as_ref()
            .is_some_and(|l| l.files.contains_key(path));
        if !exists {
            return;
        }
    } else if !project.files.iter().any(|f| f.path == path) {
        return;
    }

    select_tab(
        &mut panes.files.per_project[proj_idx],
        path,
        pin,
        !is_local && show_diff,
    );
    if is_local {
        request_local_file_preview(panes, proj_idx, path, false, cx);
    }
}

fn select_tab(ui: &mut ProjectFilesUi, path: &str, pin: bool, show_diff: bool) {
    if !path.contains('\0') {
        ui.expanded_folders.extend(ancestor_folders(path));
    }
    ui.selected_path = Some(path.to_string());

    let default_mode = if show_diff {
        DocViewMode::Diff
    } else if is_markdown_path(path) || is_mermaid_path(path) {
        DocViewMode::Preview
    } else {
        DocViewMode::Code
    };

    if let Some(existing_idx) = ui.tabs.iter().position(|t| t.path == path) {
        if pin {
            ui.tabs[existing_idx].preview = false;
        }
        if show_diff {
            ui.tabs[existing_idx].view_mode = DocViewMode::Diff;
        }
        ui.active_tab = Some(existing_idx);
    } else if !pin && let Some(preview_idx) = ui.tabs.iter().position(|t| t.preview) {
        ui.tabs[preview_idx] = OpenTab {
            path: path.to_string(),
            preview: true,
            view_mode: default_mode,
        };
        ui.active_tab = Some(preview_idx);
    } else {
        ui.tabs.push(OpenTab {
            path: path.to_string(),
            preview: !pin,
            view_mode: default_mode,
        });
        ui.active_tab = Some(ui.tabs.len() - 1);
    }
}

fn ensure_files_inputs(
    this: &mut Workbench,
    proj_idx: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let t = this.theme;
    let placeholder_search = if matches!(
        this.panes.files.per_project[proj_idx].search_mode,
        SearchMode::Content
    ) {
        t.tr("Search in files…", "在文件内容中搜索…")
    } else {
        t.tr(
            "Filter files, or ? for content…",
            "筛选文件名，或输入 ? 搜内容…",
        )
    };

    if this.panes.files.per_project[proj_idx]
        .search_input
        .is_none()
    {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder_search));
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Workbench, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing()
                {
                    let query = state.read(cx).value().trim().to_ascii_lowercase();
                    let ui = &this.panes.files.per_project[proj_idx];
                    if !query.is_empty() && ui.search_mode == SearchMode::File {
                        let matches = |path: &str, ignored: bool| {
                            (!ignored || ui.show_ignored)
                                && path.to_ascii_lowercase().contains(&query)
                        };
                        let hit = if let Some(local) = &ui.local {
                            local.files.iter().find_map(|(path, &ignored)| {
                                matches(path, ignored).then(|| path.to_owned())
                            })
                        } else {
                            this.panes.projects[proj_idx]
                                .files
                                .iter()
                                .find(|f| matches(&f.path, f.ignored))
                                .map(|f| f.path.clone())
                        };
                        if let Some(path) = hit {
                            open_file_at(
                                &mut this.panes,
                                proj_idx,
                                &path,
                                false,
                                false,
                                window,
                                cx,
                            );
                            if this
                                .layout
                                .frame(
                                    window.viewport_size().width.as_f32(),
                                    window.viewport_size().height.as_f32(),
                                    this.pane,
                                )
                                .panel
                                < WIDE_FILES_PX
                            {
                                this.panes.files.per_project[proj_idx].rail_open = false;
                            }
                            this.focus.focus(window, cx);
                            cx.notify();
                        }
                    }
                } else if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    let ui = &mut this.panes.files.per_project[proj_idx];
                    if matches!(ui.search_mode, SearchMode::File)
                        && let Some(stripped) = val.strip_prefix('?')
                    {
                        ui.search_mode = SearchMode::Content;
                        let next = stripped.to_string();
                        state.update(cx, |s, cx| {
                            s.set_value(next, window, cx);
                            s.set_placeholder(
                                this.theme.tr("Search in files…", "在文件内容中搜索…"),
                                window,
                                cx,
                            );
                        });
                    }
                    cx.notify();
                }
            },
        );
        let ui = &mut this.panes.files.per_project[proj_idx];
        ui.search_input = Some(input);
        ui.subscriptions.push(sub);
    }

    if !this.panes.files.per_project[proj_idx].is_local()
        && this.panes.files.per_project[proj_idx].draft_input.is_none()
    {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.tr("Enter name & press Enter…", "输入名称后按回车…"))
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Workbench, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing()
                {
                    commit_tree_edit(this, proj_idx, window, cx);
                }
            },
        );
        let ui = &mut this.panes.files.per_project[proj_idx];
        ui.draft_input = Some(input);
        ui.subscriptions.push(sub);
    }

    // If a local root scan finished after a tab was kept open across a reload, trigger its read now.
    if let Some(active_local_missing) = {
        let ui = &this.panes.files.per_project[proj_idx];
        ui.local.as_ref().and_then(|local| {
            local.canonical_root.as_ref()?;
            let active_path = ui
                .active_tab
                .and_then(|idx| ui.tabs.get(idx))
                .map(|t| &t.path)?;
            (!local.previews.contains_key(active_path)).then(|| active_path.clone())
        })
    } {
        request_local_file_preview(&mut this.panes, proj_idx, &active_local_missing, false, cx);
    }

    let active_code_path = {
        let ui = &this.panes.files.per_project[proj_idx];
        ui.active_tab
            .and_then(|idx| ui.tabs.get(idx))
            .filter(|tab| matches!(tab.view_mode, DocViewMode::Code))
            .map(|tab| tab.path.clone())
    };

    let Some(path) = active_code_path else {
        return;
    };
    if this.panes.files.per_project[proj_idx]
        .editors
        .contains_key(&path)
    {
        return;
    }

    let wrap = this.panes.files.per_project[proj_idx].soft_wrap;
    if this.panes.files.per_project[proj_idx].is_local() {
        let loaded_text = this.panes.files.per_project[proj_idx]
            .local
            .as_ref()
            .and_then(|l| l.previews.get(&path))
            .and_then(|slot| match slot {
                LocalPreviewSlot::Loaded(LocalFilePreview::Text { text, .. }) => Some(text.clone()),
                _ => None,
            });
        if let Some(initial) = loaded_text {
            let lang = infer_language(&path);
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(lang)
                    .soft_wrap(wrap)
                    .searchable(true)
                    .replaceable(false)
                    .default_value(initial)
            });
            let ui = &mut this.panes.files.per_project[proj_idx];
            if ui.editor_focus.is_none() {
                ui.editor_focus = Some(cx.focus_handle());
            }
            ui.editors.insert(path, editor);
        }
    } else if let Some(file) = this.panes.projects[proj_idx]
        .files
        .iter()
        .find(|f| f.path == path)
    {
        let lang = file.language;
        let initial = file.current_content.clone();
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .soft_wrap(wrap)
                .searchable(true)
                .replaceable(true)
                .default_value(initial)
        });
        if this.panes.files.per_project[proj_idx]
            .editor_focus
            .is_none()
        {
            this.panes.files.per_project[proj_idx].editor_focus = Some(cx.focus_handle());
        }
        let sub = cx.subscribe(
            &editor,
            move |this: &mut Workbench, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    // A renamed file keeps its editor. Resolve the current path so edits
                    // still pin the tab and participate in the unsaved-close check.
                    let ui = &mut this.panes.files.per_project[proj_idx];
                    let Some((path, _)) = ui
                        .editors
                        .iter()
                        .find(|(_, editor)| editor.entity_id() == state.entity_id())
                    else {
                        return;
                    };
                    if let Some(f) = this.panes.projects[proj_idx]
                        .files
                        .iter_mut()
                        .find(|f| f.path == *path)
                    {
                        f.current_content = state.read(cx).value().to_string();
                    }
                    if let Some(tab) = ui.tabs.iter_mut().find(|t| t.path == *path) {
                        tab.preview = false;
                    }
                    cx.notify();
                }
            },
        );
        let ui = &mut this.panes.files.per_project[proj_idx];
        ui.editors.insert(path, editor);
        ui.subscriptions.push(sub);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TreeNameError {
    Invalid,
    Taken,
    ParentFile,
    MoveIntoSelf,
    Missing,
}

impl TreeNameError {
    fn message(&self, t: Theme) -> &'static str {
        match self {
            Self::Invalid => t.tr(
                "Enter a relative name without ., .. or .git path components.",
                "请填写相对名称，路径中不能包含 .、.. 或 .git 目录。",
            ),
            Self::Taken => t.tr(
                "A file or folder with this name already exists. Choose a different name.",
                "已有同名文件或文件夹，请换一个名称。",
            ),
            Self::ParentFile => t.tr(
                "Part of the path is a file. Choose a folder instead.",
                "路径中的上级目录已被同名文件占用，请另选文件夹。",
            ),
            Self::MoveIntoSelf => t.tr(
                "A folder cannot be moved inside itself.",
                "不能将文件夹移入自身。",
            ),
            Self::Missing => t.tr(
                "This item no longer exists in the sample project.",
                "示例项目中已没有此项。",
            ),
        }
    }
}

/// Validate the entire destination before changing any paths or editor keys.
fn tree_edit_target(
    project: &ProjectData,
    edit: &TreeEditKind,
    typed: &str,
) -> Result<String, TreeNameError> {
    let (parent, source) = match edit {
        TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder } => {
            if !folder.is_empty() && !project.folders.contains(folder) {
                return Err(TreeNameError::Missing);
            }
            (folder.as_str(), None)
        }
        TreeEditKind::Rename { path } => {
            if !project.folders.contains(path) && !project.files.iter().any(|f| f.path == *path) {
                return Err(TreeNameError::Missing);
            }
            (parent_folder(path), Some(path.as_str()))
        }
    };
    let mut segments = typed
        .trim()
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .peekable();
    if segments.peek().is_none() {
        return Err(TreeNameError::Invalid);
    }
    let mut dest = parent.to_owned();
    while let Some(part) = segments.next() {
        if matches!(part, "." | "..") || part.eq_ignore_ascii_case(".git") || part.contains(':') {
            return Err(TreeNameError::Invalid);
        }
        if !dest.is_empty() {
            dest.push('/');
        }
        dest.push_str(part);
        let key = dest.to_lowercase();
        let leaf = segments.peek().is_none();
        if leaf && source.is_some_and(|src| src.to_lowercase() == key) {
            // Renaming the same entry with different capitalization is valid.
            return Ok(dest);
        }
        if project.files.iter().any(|f| f.path.to_lowercase() == key) {
            return Err(if leaf {
                TreeNameError::Taken
            } else {
                TreeNameError::ParentFile
            });
        }
        if let Some(folder) = project.folders.iter().find(|f| f.to_lowercase() == key) {
            if leaf {
                return Err(TreeNameError::Taken);
            }
            if source == Some(folder.as_str()) {
                return Err(TreeNameError::MoveIntoSelf);
            }
            dest.clone_from(folder);
        }
    }
    Ok(dest)
}

fn commit_tree_edit(
    this: &mut Workbench,
    proj_idx: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.live.is_some() {
        return live::commit(this, proj_idx, cx);
    }
    if this.panes.files.per_project[proj_idx].is_local() {
        this.panes.files.per_project[proj_idx].tree_edit = None;
        return;
    }
    let t = this.theme;
    let Some(edit) = this.panes.files.per_project[proj_idx].tree_edit.clone() else {
        return;
    };
    let typed = this.panes.files.per_project[proj_idx]
        .draft_input
        .as_ref()
        .map(|inp| inp.read(cx).value().trim().to_string())
        .unwrap_or_default();

    let target = match tree_edit_target(&this.panes.projects[proj_idx], &edit, &typed) {
        Ok(path) => path,
        Err(reason) => {
            this.notice(reason.message(t), cx);
            return;
        }
    };
    let ui = &mut this.panes.files.per_project[proj_idx];
    ui.tree_edit = None;
    for ancestor in ancestor_folders(&target) {
        let folders = &mut this.panes.projects[proj_idx].folders;
        if !folders.contains(&ancestor) {
            folders.push(ancestor.clone());
        }
        ui.expanded_folders.insert(ancestor);
    }
    match edit {
        TreeEditKind::NewFile { .. } => {
            let full_path = target;
            let lang = infer_language(&full_path);
            let starter = String::new();
            this.panes.projects[proj_idx].files.push(SyntheticFile {
                path: full_path.clone(),
                language: lang,
                saved_content: starter.clone(),
                current_content: starter,
                change: Some(ChangeKind::Added),
                touched_this_turn: true,
                ignored: false,
                insertions: 0,
                deletions: 0,
                hunks: &[],
            });
            open_file_at(
                &mut this.panes,
                proj_idx,
                &full_path,
                true,
                false,
                window,
                cx,
            );
            this.notice(
                if t.zh {
                    format!("已在内存文件树创建 {full_path}（不写磁盘）")
                } else {
                    format!("Created {full_path} in isolated memory (disk untouched)")
                },
                cx,
            );
        }
        TreeEditKind::NewFolder { .. } => {
            this.panes.projects[proj_idx].folders.push(target.clone());
            ui.expanded_folders.insert(target.clone());
            ui.selected_path = Some(target);
        }
        TreeEditKind::Rename { path } => {
            let new_path = target;
            if new_path == path {
                cx.notify();
                return;
            }
            let is_folder = this.panes.projects[proj_idx]
                .folders
                .iter()
                .any(|f| f == &path);
            if is_folder {
                let prefix = format!("{path}/");
                for f in &mut this.panes.projects[proj_idx].folders {
                    if f == &path {
                        *f = new_path.clone();
                    } else if let Some(rest) = f.strip_prefix(&prefix) {
                        *f = format!("{new_path}/{rest}");
                    }
                }
                for file in &mut this.panes.projects[proj_idx].files {
                    if let Some(rest) = file.path.strip_prefix(&prefix) {
                        let updated = format!("{new_path}/{rest}");
                        rename_open_refs(
                            &mut this.panes.files.per_project[proj_idx],
                            &file.path,
                            &updated,
                        );
                        file.path = updated;
                    }
                }
                this.panes.files.per_project[proj_idx]
                    .expanded_folders
                    .remove(&path);
                this.panes.files.per_project[proj_idx]
                    .expanded_folders
                    .insert(new_path.clone());
                this.panes.files.per_project[proj_idx].selected_path = Some(new_path);
            } else if let Some(file) = this.panes.projects[proj_idx]
                .files
                .iter_mut()
                .find(|f| f.path == path)
            {
                file.path = new_path.clone();
                file.language = infer_language(&new_path);
                file.change = Some(ChangeKind::Renamed);
                rename_open_refs(
                    &mut this.panes.files.per_project[proj_idx],
                    &path,
                    &new_path,
                );
                this.panes.files.per_project[proj_idx].selected_path = Some(new_path);
            }
        }
    }
    cx.notify();
}

fn rename_open_refs(ui: &mut ProjectFilesUi, old_path: &str, new_path: &str) {
    for tab in &mut ui.tabs {
        if tab.path == old_path {
            tab.path = new_path.to_string();
        }
    }
    if let Some(ed) = ui.editors.remove(old_path) {
        ui.editors.insert(new_path.to_string(), ed);
    }
}

impl Workbench {
    pub(crate) fn file_project_index(&self) -> Option<usize> {
        let session = self.sessions.get(self.active)?;
        let key = if self.live.is_some() {
            session.workspace_folder()?
        } else {
            session.project.trim()
        };
        self.panes.projects.iter().position(|p| p.key == key)
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn file_tab_state(&self) -> (usize, Option<&str>) {
        let Some(index) = self.file_project_index() else {
            return (0, None);
        };
        let ui = &self.panes.files.per_project[index];
        let active = ui.active_tab.and_then(|i| ui.tabs.get(i));
        (ui.tabs.len(), active.map(|tab| file_name(&tab.path)))
    }

    pub(crate) fn close_active_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.file_project_index() else {
            return false;
        };
        let Some(idx) = self.panes.files.per_project[index].active_tab else {
            return false;
        };
        self.close_file_tab(index, idx, window, cx)
    }

    fn close_file_tab(
        &mut self,
        index: usize,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_some() {
            return live::close_tab(self, index, idx, window, cx);
        }
        let ui = &mut self.panes.files.per_project[index];
        let active = ui.active_tab == Some(idx);
        match ui.request_close(&self.panes.projects[index], idx) {
            FileClose::Missing => return false,
            FileClose::Unsaved => self.notice(
                self.theme.tr(
                    "Unsaved edits. Save to memory or revert before closing.",
                    "有未保存的更改。请先保存到内存或还原，再关闭文件。",
                ),
                cx,
            ),
            FileClose::Closed => {
                if active {
                    self.focus.focus(window, cx);
                }
            }
        }
        cx.notify();
        true
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn local_file_state(&self, expected: &str) -> Option<(usize, bool, bool)> {
        let index = self.file_project_index()?;
        let ui = &self.panes.files.per_project[index];
        let local = ui.local.as_ref()?;
        if local.status != LocalRootStatus::Ready {
            return None;
        }
        Some((
            local.previews.len(),
            local.files.contains_key(expected),
            matches!(
                local.previews.get(expected),
                Some(LocalPreviewSlot::Loaded(LocalFilePreview::Text { .. }))
            ),
        ))
    }

    pub(crate) fn focus_file_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_pane(Some(Pane::Files), cx);
        let key = if self.live.is_some() {
            let Some(folder) = self
                .sessions
                .get(self.active)
                .and_then(|session| session.workspace_folder())
                .map(str::to_owned)
            else {
                cx.notify();
                return;
            };
            folder
        } else {
            self.sessions[self.active].project.clone()
        };
        let index = self.panes.ensure_project(&key);
        let ui = &mut self.panes.files.per_project[index];
        ui.rail_open = true;
        ui.scope = RailScope::All;
        if self.live.is_some() {
            live::inputs(self, index, window, cx);
        } else {
            ensure_files_inputs(self, index, window, cx);
        }
        if let Some(input) = &self.panes.files.per_project[index].search_input {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }
}

pub(super) fn render_files_pane(
    this: &mut Workbench,
    proj_idx: usize,
    has_messages: bool,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let wide = width >= WIDE_FILES_PX;
    let is_live = this.live.is_some();
    if is_live {
        if let Some(status) = live::prepare(this, proj_idx, wide, window, cx) {
            return status;
        }
    } else {
        ensure_files_inputs(this, proj_idx, window, cx);
    }
    let rail_open = this.panes.files.per_project[proj_idx].rail_open;
    let rail_wide = this.panes.files.per_project[proj_idx].rail_wide;
    let rail_w = if wide {
        if rail_wide { 264.0 } else { 222.0 }
    } else {
        (width * 0.78).clamp(210.0, 272.0)
    };

    let tabbar = render_file_tabbar(this, proj_idx, t, window, cx);
    let stage = if is_live {
        live::stage(this, proj_idx, t, cx)
    } else if this.panes.files.per_project[proj_idx].is_local() {
        render_local_file_stage(this, proj_idx, t, cx)
    } else {
        render_synthetic_file_stage(this, proj_idx, width, t, cx)
    };
    let rail = if rail_open && is_live {
        Some(live::rail(this, proj_idx, rail_w, wide, t, cx))
    } else if rail_open {
        Some(render_files_rail(
            this,
            proj_idx,
            has_messages,
            rail_w,
            wide,
            t,
            cx,
        ))
    } else {
        None
    };

    let body_h = (height - 34. * t.ui_scale()).max(120.);

    let body = if wide {
        row()
            .w_full()
            .h(px(body_h))
            .items_stretch()
            .overflow_hidden()
            .child(stage)
            .when_some(rail, |d, r| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(1.))
                        .h_full()
                        .bg(t.c("border-subtle")),
                )
                .child(r)
            })
    } else {
        div()
            .relative()
            .w_full()
            .h(px(body_h))
            .overflow_hidden()
            .when(
                !(is_live
                    && rail_open
                    && this.panes.files.per_project[proj_idx].active_tab.is_none()),
                |d| d.child(row().size_full().items_stretch().child(stage)),
            )
            .when_some(rail, |d, r| {
                d.child(
                    div()
                        .id("files-narrow-scrim")
                        .occlude()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .bg(t.c("scrim").opacity(0.35))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.panes.files.per_project[proj_idx].rail_open = false;
                            cx.notify();
                        })),
                )
                .child(
                    // Keep clicks inside the floating tree off the dismiss target behind it.
                    crate::ui::test_target(div(), "files-narrow-rail")
                        .occlude()
                        .absolute()
                        .top(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .w(px(rail_w))
                        .border_l_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(r),
                )
            })
    };

    let hover_overlay = is_live
        .then(|| live::hover_preview_overlay(this, proj_idx, width, t, cx))
        .flatten();

    col()
        .relative()
        .w(px(width))
        .h(px(height))
        .bg(t.c("bg-surface"))
        .overflow_hidden()
        .child(tabbar)
        .child(body)
        .when_some(hover_overlay, |d, card| d.child(card))
        .when_some(
            is_live
                .then(|| live::context_menu::context_menu_overlay(this, proj_idx, t, cx))
                .flatten(),
            |d, menu| d.child(menu),
        )
        .into_any_element()
}

struct FileTabDragGhost {
    theme: Theme,
    label: SharedString,
}

impl gpui::Render for FileTabDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        let t = self.theme;
        row()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(11.5))
            .text_color(t.c("text-primary"))
            .child(self.label.clone())
    }
}

fn reorder_file_tab(ui: &mut ProjectFilesUi, from_idx: usize, to_idx: usize) {
    if from_idx == to_idx || from_idx >= ui.tabs.len() || to_idx >= ui.tabs.len() {
        return;
    }
    let active_path = ui
        .active_tab
        .and_then(|i| ui.tabs.get(i))
        .map(|t| t.path.clone());
    let tab = ui.tabs.remove(from_idx);
    ui.tabs.insert(to_idx, tab);
    if let Some(path) = active_path {
        ui.active_tab = ui.tabs.iter().position(|t| t.path == path);
    }
}

struct FileTabSnapshot {
    idx: usize,
    path: String,
    icon_path: String,
    name: String,
    note: String,
    is_preview: bool,
    dirty: bool,
    selected: bool,
    change_status: Option<crate::files_live::ChangeStatus>,
    review_count: usize,
}

fn render_file_tabbar(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let ui = &this.panes.files.per_project[proj_idx];
    let project = &this.panes.projects[proj_idx];
    let project_key = SharedString::new(&project.key);
    let is_local = ui.is_local();
    let rail_open = ui.rail_open;
    let rail_wide = ui.rail_wide;
    let active_idx = ui.active_tab;

    let mut basename_counts: HashMap<String, usize> = HashMap::new();
    for tab in &ui.tabs {
        let display = crate::files_live::root_file_display_path(&project_key, &tab.path);
        *basename_counts
            .entry(file_name(&display).to_owned())
            .or_insert(0) += 1;
    }

    let tab_snapshots: Vec<FileTabSnapshot> = ui
        .tabs
        .iter()
        .enumerate()
        .map(|(idx, tab)| {
            let parsed = crate::files_live::parse_root_file_tab_id(&project_key, &tab.path);
            let display = crate::files_live::root_file_display_path(&project_key, &tab.path);
            let base = file_name(&display).to_string();
            let dup = basename_counts.get(base.as_str()).copied().unwrap_or(0) > 1;
            let folder_note = if parsed.is_external || dup {
                file_name(parent_folder(&display)).to_string()
            } else {
                String::new()
            };
            let dirty = if this.live.is_some() {
                this.live_files
                    .projects
                    .get(&proj_idx)
                    .and_then(|workspace| workspace.documents.get(&tab.path))
                    .is_some_and(crate::files_live::Document::dirty)
            } else {
                !is_local
                    && project
                        .files
                        .iter()
                        .find(|f| f.path == tab.path)
                        .is_some_and(SyntheticFile::is_dirty)
            };
            let change_status = if this.live.is_some() && !parsed.is_external {
                this.live_files
                    .projects
                    .get(&proj_idx)
                    .and_then(|workspace| workspace.changes.status_of(&tab.path))
            } else {
                None
            };
            let review_count = if this.live.is_some() {
                this.live_files
                    .projects
                    .get(&proj_idx)
                    .map_or(0, |workspace| workspace.reviews.count_for_tab(&tab.path))
            } else {
                0
            };
            let selected = active_idx == Some(idx);
            FileTabSnapshot {
                idx,
                path: tab.path.clone(),
                icon_path: parsed.path.to_owned(),
                name: base,
                note: folder_note,
                is_preview: tab.preview,
                dirty,
                selected,
                change_status,
                review_count,
            }
        })
        .collect();

    let mut strip = row().flex_1().min_w(px(0.)).h_full().gap(px(3.));

    if tab_snapshots.is_empty() {
        strip = strip.child(
            div()
                .px(px(6.))
                .text_size(px(12.))
                .text_color(t.c("text-disabled"))
                .child(t.tr("No open files", "暂无打开的文件")),
        );
    } else {
        let scroll = tab_strip::scroll_handle(proj_idx, ui, window, cx);
        let mut scroll_tabs = row()
            .id(("files-tab-strip", proj_idx))
            .role(gpui::Role::TabList)
            .aria_label(t.tr("Open files", "已打开的文件"))
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(2.))
            .overflow_x_scroll()
            .track_scroll(&scroll);
        let is_live_tab = this.live.is_some();
        for tab in tab_snapshots {
            let state = tab_strip::Tab::state(proj_idx, &tab.path, window, cx);
            let close = state.close_slot(proj_idx, &tab, &scroll, t, window, cx);
            let FileTabSnapshot {
                idx,
                path,
                icon_path,
                name,
                note,
                is_preview,
                dirty,
                selected,
                change_status,
                review_count,
            } = tab;
            let tab_id: SharedString = format!("ftab-{proj_idx}-{idx}").into();
            let drag_label: SharedString = name.clone().into();
            let hover_tab_path = path.clone();
            let menu_path = path.clone();
            let hover_project_key = project_key.clone();
            let button = div();
            #[cfg(feature = "visual-tests")]
            let button = crate::ui::test_target(button, &format!("files-tab-{idx}"));
            scroll_tabs = scroll_tabs.child(
                button
                    .id(tab_id)
                    .role(gpui::Role::Tab)
                    .aria_label(path.clone())
                    .aria_selected(selected)
                    .when(dirty, |d| d.aria_description(t.tr("Unsaved", "未保存")))
                    .track_focus(&state.focus)
                    .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .h(px(26. * t.ui_scale()))
                    .pl(px(7.))
                    .pr(px(4.))
                    .max_w(px(184. * t.ui_scale()))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .when(is_live_tab, |d| {
                        d.on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                live::context_menu::open_tab_context_menu(
                                    this,
                                    proj_idx,
                                    idx,
                                    menu_path.clone(),
                                    event.position,
                                    cx,
                                );
                            }),
                        )
                    })
                    .on_hover(cx.listener(move |this, &over, _, cx| {
                        state.hovered.set(over);
                        cx.notify();
                        if !is_live_tab || selected {
                            return;
                        }
                        if over {
                            let parsed = crate::files_live::parse_root_file_tab_id(
                                &hover_project_key,
                                &hover_tab_path,
                            );
                            live::schedule_hover_open(
                                this,
                                proj_idx,
                                crate::files_live::HoverTarget {
                                    root: parsed.is_external.then(|| parsed.root.to_owned()),
                                    path: parsed.path.to_owned(),
                                    is_folder: false,
                                    range: None,
                                },
                                cx,
                            );
                        } else {
                            live::schedule_hover_close(this, proj_idx, cx);
                        }
                    }))
                    .when(selected, |d| {
                        d.bg(t.c("bg-surface"))
                            .border_color(t.c("border-default"))
                            .text_color(t.c("text-primary"))
                    })
                    .when(!selected, |d| {
                        d.text_color(t.c("text-tertiary"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    })
                    .on_drag(
                        crate::files_live::TreeMoveDrag {
                            index: proj_idx,
                            workspace: project_key.clone(),
                            paths: [path.clone()].into(),
                            folders: [false].into(),
                            tab_from_idx: Some(idx),
                        },
                        move |_, _, _, cx| {
                            cx.new(|_| FileTabDragGhost {
                                theme: t,
                                label: drag_label.clone(),
                            })
                        },
                    )
                    .drag_over::<crate::files_live::TreeMoveDrag>(move |s, drag, _, _| {
                        if drag.index == proj_idx
                            && drag.tab_from_idx.is_some_and(|from| from != idx)
                        {
                            s.bg(t.c("control-on-tint"))
                        } else {
                            s
                        }
                    })
                    .on_drop(cx.listener(
                        move |this, drag: &crate::files_live::TreeMoveDrag, _, cx| {
                            if drag.index == proj_idx
                                && let Some(from_idx) = drag.tab_from_idx
                                && from_idx != idx
                            {
                                cx.stop_propagation();
                                reorder_file_tab(
                                    &mut this.panes.files.per_project[proj_idx],
                                    from_idx,
                                    idx,
                                );
                                cx.notify();
                            }
                        },
                    ))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.is_middle_click() {
                            this.close_file_tab(proj_idx, idx, window, cx);
                        } else {
                            let (prev_path, switched_path) = {
                                let ui = &mut this.panes.files.per_project[proj_idx];
                                let prev = ui
                                    .active_tab
                                    .and_then(|a| ui.tabs.get(a))
                                    .map(|tab| tab.path.clone());
                                ui.active_tab = Some(idx);
                                ui.tree_anchor = None;
                                let next = if let Some(tab) = ui.tabs.get_mut(idx) {
                                    ui.selected_path = Some(tab.path.clone());
                                    if is_double_click(ev) {
                                        tab.preview = false;
                                    }
                                    Some(tab.path.clone())
                                } else {
                                    None
                                };
                                (prev, next)
                            };
                            if let Some(ref p) = switched_path {
                                if this.live.is_some() {
                                    if let Some(prev) = prev_path.as_deref()
                                        && prev != p.as_str()
                                    {
                                        live::auto_save_tab(this, proj_idx, prev, cx);
                                    }
                                    let ws = this.live_files.projects.entry(proj_idx).or_default();
                                    ws.operations.selection.clear();
                                    ws.hover.dismiss();
                                    ws.pending_reveal = Some(p.clone());
                                    if ws.wide == Some(false) {
                                        this.panes.files.per_project[proj_idx].rail_open = false;
                                    }
                                } else if this.panes.files.per_project[proj_idx].is_local() {
                                    request_local_file_preview(
                                        &mut this.panes,
                                        proj_idx,
                                        p,
                                        false,
                                        cx,
                                    );
                                }
                            }
                            cx.notify();
                        }
                    }))
                    .child(file_kind_icon(&icon_path, t))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.5 * t.ui_scale()))
                            .font_weight(FontWeight::MEDIUM)
                            .when(is_preview, |d| d.italic())
                            .child(name),
                    )
                    .when(!note.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11. * t.ui_scale()))
                                .text_color(t.c("text-tertiary"))
                                .child(note),
                        )
                    })
                    .when(review_count > 0, |d| {
                        d.child(
                            row()
                                .flex_none()
                                .px(px(4.))
                                .gap(px(2.))
                                .rounded(px(999.))
                                .bg(t.c("control-on").opacity(0.14))
                                .text_size(px(10.))
                                .font_family(MONO_FONT)
                                .text_color(t.c("control-on"))
                                .child(icon("Comment01Icon", 10., t.c("control-on")))
                                .child(format!("{review_count}")),
                        )
                    })
                    .when_some(change_status, |d, status| {
                        d.child(live::live_change_badge(status, t))
                    })
                    .child(close),
            );
        }
        strip = strip.child(scroll_tabs);
    }

    let tab_count = this.panes.files.per_project[proj_idx].tabs.len();
    let is_live = this.live.is_some();

    row()
        .flex_none()
        .w_full()
        .h(px(34. * t.ui_scale()))
        .px(px(6.))
        .gap(px(4.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(strip)
        .child(
            row()
                .flex_none()
                .gap(px(2.))
                .when(is_live && tab_count > 1, |d| {
                    let close_others = active_idx.map(|active| {
                        let label = t.tr("Close other clean tabs", "关闭其他未修改标签");
                        icon_tool_btn("files-close-others", "CancelCircleIcon", false, false, t)
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                live::close_tabs_batch(
                                    this,
                                    proj_idx,
                                    active,
                                    live::BatchCloseKind::Others,
                                    window,
                                    cx,
                                );
                            }))
                    });
                    let close_right = active_idx.filter(|&a| a + 1 < tab_count).map(|active| {
                        let label = t.tr("Close clean tabs to the right", "关闭右侧未修改标签");
                        icon_tool_btn("files-close-right", "ArrowRight01Icon", false, false, t)
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                live::close_tabs_batch(
                                    this,
                                    proj_idx,
                                    active,
                                    live::BatchCloseKind::Right,
                                    window,
                                    cx,
                                );
                            }))
                    });
                    d.when_some(close_others, |el, btn| el.child(btn))
                        .when_some(close_right, |el, btn| el.child(btn))
                })
                .when(rail_open, |d| {
                    d.child(
                        icon_tool_btn("files-rail-width", "Layout2ColumnIcon", rail_wide, false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let ui = &mut this.panes.files.per_project[proj_idx];
                                ui.rail_wide = !ui.rail_wide;
                                cx.notify();
                            })),
                    )
                })
                .child(
                    icon_tool_btn("files-toggle-rail", "FolderOpenIcon", rail_open, false, t)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ui = &mut this.panes.files.per_project[proj_idx];
                            ui.rail_open = !ui.rail_open;
                            cx.notify();
                        })),
                ),
        )
}

fn close_tab_at(ui: &mut ProjectFilesUi, idx: usize) {
    if idx >= ui.tabs.len() {
        return;
    }
    ui.tabs.remove(idx);
    if ui.tabs.is_empty() {
        ui.active_tab = None;
    } else if let Some(curr) = ui.active_tab {
        if curr >= ui.tabs.len() {
            ui.active_tab = Some(ui.tabs.len() - 1);
        } else if curr > idx {
            ui.active_tab = Some(curr - 1);
        }
    }
}

fn fs_error_description(kind: FsErrorKind, is_folder: bool, t: Theme) -> &'static str {
    match kind {
        FsErrorKind::NotFound => {
            if is_folder {
                t.tr(
                    "This folder is no longer on disk.",
                    "这个文件夹已不在磁盘上。",
                )
            } else {
                t.tr("This file is no longer on disk.", "这个文件已不在磁盘上。")
            }
        }
        FsErrorKind::PermissionDenied => t.tr(
            "Permission denied while reading from disk.",
            "没有读取此项目路径的操作系统权限。",
        ),
        FsErrorKind::NotADirectory => t.tr(
            "The selected path is not a directory.",
            "所选路径不是有效的文件夹。",
        ),
        FsErrorKind::NotAFile => t.tr(
            "This entry is not a regular file.",
            "该条目不是可预览的普通文件。",
        ),
        FsErrorKind::BoundaryEscape => t.tr(
            "Blocked: link target resolves outside the selected project folder.",
            "已拦截：符号链接或重解析点指向所选项目目录之外。",
        ),
        FsErrorKind::RootChanged => t.tr(
            "This path now points to another folder. Select the project folder again to continue.",
            "此路径已指向其他目录。请重新选择项目文件夹后再继续。",
        ),
        FsErrorKind::InvalidPath => t.tr(
            "Blocked: path is invalid or restricted in read-only mode.",
            "已拦截：路径无效或在只读浏览模式下受限。",
        ),
        FsErrorKind::IoError => t.tr(
            "An I/O error occurred while reading from disk.",
            "读取磁盘时发生输入/输出错误。",
        ),
    }
}

fn render_local_file_stage(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let root_status = this.panes.files.per_project[proj_idx]
        .local
        .as_ref()
        .map(|l| l.status)
        .unwrap_or(LocalRootStatus::Loading);

    if let LocalRootStatus::Failed(err_kind) = root_status {
        return col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .items_center()
            .justify_center()
            .p(px(24.))
            .gap(px(8.))
            .bg(t.c("bg-surface"))
            .child(icon("Alert02Icon", 22., t.c("danger")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Couldn't read this project folder", "无法读取此项目文件夹")),
            )
            .child(
                div()
                    .max_w(px(300.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(fs_error_description(err_kind, true, t)),
            )
            .child(
                pane_btn(
                    "local-root-retry-stage",
                    Some("RotateClockwiseIcon"),
                    t.tr("Retry", "重试"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    reload_local_root(this, proj_idx, cx);
                })),
            );
    }

    let active_tab = {
        let ui = &this.panes.files.per_project[proj_idx];
        ui.active_tab.and_then(|idx| ui.tabs.get(idx)).cloned()
    };

    let Some(tab) = active_tab else {
        let rail_open = this.panes.files.per_project[proj_idx].rail_open;
        let is_loading_root = matches!(root_status, LocalRootStatus::Loading);
        let quick_paths: Vec<String> = this.panes.files.per_project[proj_idx]
            .local
            .as_ref()
            .map(|local| {
                local
                    .files
                    .iter()
                    .filter(|&(_, &ignored)| !ignored)
                    .take(3)
                    .map(|(p, _)| p.clone())
                    .collect()
            })
            .unwrap_or_default();

        return col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .items_center()
            .justify_center()
            .p(px(24.))
            .gap(px(8.))
            .bg(t.c("bg-surface"))
            .child(icon("Folder01Icon", 22., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(if is_loading_root {
                        t.tr("Scanning folder entries…", "正在异步读取目录结构…")
                    } else {
                        t.tr("Select a file to inspect", "选择一个文件按需预览")
                    }),
            )
            .child(
                div()
                    .max_w(px(300.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Files are read from disk on demand in read-only mode only when you click them.",
                        "本地目录处于只读浏览模式，仅在您点击具体文件时才会按需异步读取小文本内容。",
                    )),
            )
            .child(
                row()
                    .pt(px(4.))
                    .gap(px(6.))
                    .flex_wrap()
                    .justify_center()
                    .when(!rail_open, |d| {
                        d.child(
                            pane_btn(
                                "local-empty-open-rail",
                                Some("FolderOpenIcon"),
                                t.tr("Show file list", "展开文件列表"),
                                true,
                                false,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.panes.files.per_project[proj_idx].rail_open = true;
                                cx.notify();
                            })),
                        )
                    })
                    .children(quick_paths.into_iter().enumerate().map(|(i, p)| {
                        let label = file_name(&p).to_string();
                        let id: SharedString = format!("local-quick-open-{i}").into();
                        pane_btn(id, Some("File01Icon"), label, false, false, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                open_file_at(
                                    &mut this.panes,
                                    proj_idx,
                                    &p,
                                    false,
                                    false,
                                    window,
                                    cx,
                                );
                                cx.notify();
                            }),
                        )
                    })),
            );
    };

    let path_str = tab.path.clone();
    let is_markdown = is_markdown_path(&path_str);
    let is_mermaid = is_mermaid_path(&path_str);
    let is_copied = this.panes.files.per_project[proj_idx]
        .copied_path
        .as_deref()
        == Some(path_str.as_str());
    let soft_wrap = this.panes.files.per_project[proj_idx].soft_wrap;
    let active_idx = this.panes.files.per_project[proj_idx]
        .active_tab
        .unwrap_or(0);
    let preview_slot = this.panes.files.per_project[proj_idx]
        .local
        .as_ref()
        .and_then(|l| l.previews.get(&path_str))
        .cloned();
    let is_text_loaded = matches!(
        preview_slot,
        Some(LocalPreviewSlot::Loaded(LocalFilePreview::Text { .. }))
    );

    let path_for_copy = path_str.clone();
    let path_for_reload = path_str.clone();

    let ctx_bar = row()
        .flex_none()
        .w_full()
        .h(px(32.))
        .px(px(8.))
        .gap(px(6.))
        .bg(t.c("bg-surface"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .id("local-doc-path-copy")
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w(px(0.))
                .h(px(24.))
                .px(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path_for_copy.clone()));
                    this.panes.files.per_project[proj_idx].copied_path =
                        Some(path_for_copy.clone());
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(if is_copied {
                            t.c("success")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(path_str.clone()),
                )
                .child(icon(
                    if is_copied {
                        "Tick02Icon"
                    } else {
                        "Copy01Icon"
                    },
                    12.,
                    if is_copied {
                        t.c("success")
                    } else {
                        t.c("text-disabled")
                    },
                )),
        )
        .child(div().flex_1())
        .when((is_markdown || is_mermaid) && is_text_loaded, |d| {
            let in_source = !matches!(tab.view_mode, DocViewMode::Preview);
            d.child(segmented_pair(
                "local-md-preview",
                t.tr("Preview", "预览"),
                None,
                "local-md-source",
                t.tr("Source", "源码"),
                None,
                in_source,
                t,
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) = this.panes.files.per_project[proj_idx]
                        .tabs
                        .get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Preview;
                    }
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) = this.panes.files.per_project[proj_idx]
                        .tabs
                        .get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Code;
                    }
                    cx.notify();
                }),
            ))
        })
        .when(
            matches!(tab.view_mode, DocViewMode::Code) && is_text_loaded,
            |d| {
                d.child(
                    div()
                        .id("local-doc-toggle-wrap")
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .px(px(6.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(soft_wrap, |s| {
                            s.bg(t.c("bg-selected")).text_color(t.c("text-primary"))
                        })
                        .when(!soft_wrap, |s| {
                            s.text_color(t.c("text-tertiary"))
                                .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                        })
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let ui = &mut this.panes.files.per_project[proj_idx];
                            ui.soft_wrap = !ui.soft_wrap;
                            let wrap = ui.soft_wrap;
                            for ed in ui.editors.values() {
                                ed.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
                            }
                            cx.notify();
                        }))
                        .child(t.tr("Wrap", "换行")),
                )
            },
        )
        .child(
            icon_tool_btn("local-doc-reload", "RefreshIcon", false, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    request_local_file_preview(
                        &mut this.panes,
                        proj_idx,
                        &path_for_reload,
                        true,
                        cx,
                    );
                    cx.notify();
                }),
            ),
        );

    let lang = infer_language(&path_str);
    let mut footer_meta = format!("{lang} · {}", t.tr("Read-only", "只读"));

    let main_content: AnyElement = match preview_slot {
        None | Some(LocalPreviewSlot::Loading(_)) => col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(t.c("bg-surface"))
            .child(
                div()
                    .w(px(180.))
                    .h(px(10.))
                    .rounded(px(5.))
                    .bg(t.c("bg-subtle")),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Reading file…", "正在按需读取文件…")),
            )
            .into_any_element(),
        Some(LocalPreviewSlot::Loaded(LocalFilePreview::Text { size, text })) => {
            let line_total = text.lines().count().max(1);
            footer_meta = format!(
                "{lang} · {line_total} {} · {}",
                t.tr("lines", "行"),
                format_bytes(size)
            );
            if matches!(tab.view_mode, DocViewMode::Preview) && (is_markdown || is_mermaid) {
                let scope = preview_scope(proj_idx, &path_str);
                let content_el = if is_mermaid {
                    render_mermaid_file_preview(
                        &text,
                        scope,
                        file_name(&path_str),
                        this.settings.prose_family(),
                        this.settings.code_family(),
                        t,
                        cx,
                    )
                } else {
                    let image_root = this.panes.files.per_project[proj_idx]
                        .local
                        .as_ref()
                        .and_then(|l| l.canonical_root.clone());
                    let image_dir = image_root.as_deref().and_then(|root| {
                        root.join(&path_str)
                            .parent()
                            .map(std::path::Path::to_path_buf)
                    });
                    render_file_preview(
                        &text,
                        FilePreviewOptions {
                            scope,
                            body_font: this.settings.prose_family(),
                            mono_font: this.settings.code_family(),
                            image_directory: image_dir.as_deref(),
                            image_root: image_root.as_deref(),
                        },
                        t,
                        cx,
                    )
                };
                div()
                    .id(("local-md-preview-scroll", active_idx))
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .bg(t.c("bg-surface"))
                    .overflow_y_scrollbar()
                    .child(content_el)
                    .into_any_element()
            } else if let Some(editor) = this.panes.files.per_project[proj_idx]
                .editors
                .get(&path_str)
                .cloned()
            {
                let gutter = GutterStyle::default()
                    .with_gap(px(10.))
                    .with_line_number_font_family(this.settings.code_family())
                    .with_line_number_font_size(px(this.settings.code_px() - 1.))
                    .with_line_number_color(crate::settings::themes::syntax_color(
                        t,
                        "gutter",
                        "syntax-comment",
                    ))
                    .with_active_line_number_color(t.c("text-primary"));

                let editor_key = editor.clone();
                let editor_focus = this.panes.files.per_project[proj_idx].editor_focus.clone();
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .bg(t.c("bg-code-block"))
                    .when_some(editor_focus, |d, handle| d.track_focus(&handle))
                    .capture_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                        live::handle_code_editor_search_keydown(&editor_key, event, window, cx);
                    }))
                    .child(
                        Editor::new(&editor)
                            .readonly(true)
                            .gutter_style(gutter)
                            .with_size(Size::Small)
                            .appearance(false)
                            .bordered(false)
                            .font(this.settings.code_font())
                            .text_size(px(this.settings.code_px()))
                            .text_color(crate::settings::themes::syntax_color(
                                t,
                                "editor",
                                "text-primary",
                            ))
                            .size_full(),
                    )
                    .into_any_element()
            } else {
                div().flex_1().bg(t.c("bg-code-block")).into_any_element()
            }
        }
        Some(LocalPreviewSlot::Loaded(LocalFilePreview::Binary { size })) => {
            let formatted = format_bytes(size);
            footer_meta = format!("{formatted} · {}", t.tr("Binary", "二进制"));
            col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .items_center()
                .justify_center()
                .p(px(24.))
                .gap(px(6.))
                .bg(t.c("bg-surface"))
                .child(icon("File01Icon", 22., t.c("text-disabled")))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Binary file", "二进制文件")),
                )
                .child(
                    div()
                        .max_w(px(280.))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("{formatted}，二进制或非 UTF-8 文件不显示文本预览。")
                        } else {
                            format!("{formatted}, binary or non-UTF-8 content is not shown.")
                        }),
                )
                .into_any_element()
        }
        Some(LocalPreviewSlot::Loaded(LocalFilePreview::TooLarge { size, limit })) => {
            let formatted_size = format_bytes(size);
            let formatted_limit = format_bytes(limit);
            footer_meta = formatted_size.clone();
            col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .items_center()
                .justify_center()
                .p(px(24.))
                .gap(px(6.))
                .bg(t.c("bg-surface"))
                .child(icon("File01Icon", 22., t.c("text-disabled")))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Too large to preview", "文件过大，无法预览")),
                )
                .child(
                    div()
                        .max_w(px(300.))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!(
                                "{formatted_size}；小文本按需预览上限为 {formatted_limit}。"
                            )
                        } else {
                            format!(
                                "{formatted_size}; on-demand text preview shows files up to {formatted_limit}."
                            )
                        }),
                )
                .into_any_element()
        }
        Some(LocalPreviewSlot::Loaded(LocalFilePreview::Failed(err_kind))) => {
            let retry_path = path_str;
            col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .items_center()
                .justify_center()
                .p(px(24.))
                .gap(px(8.))
                .bg(t.c("bg-surface"))
                .child(icon("Alert02Icon", 22., t.c("danger")))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Couldn't open this file", "无法打开此文件")),
                )
                .child(
                    div()
                        .max_w(px(300.))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(fs_error_description(err_kind, false, t)),
                )
                .child(
                    pane_btn(
                        "local-file-retry",
                        Some("RotateClockwiseIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        request_local_file_preview(
                            &mut this.panes,
                            proj_idx,
                            &retry_path,
                            true,
                            cx,
                        );
                        cx.notify();
                    })),
                )
                .into_any_element()
        }
    };

    let status_foot = row()
        .flex_none()
        .w_full()
        .h(px(25.))
        .px(px(10.))
        .gap(px(8.))
        .bg(t.c("bg-app"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(readonly_badge(t))
        .child(div().flex_1())
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(footer_meta),
        );

    col()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .bg(t.c("bg-surface"))
        .overflow_hidden()
        .child(ctx_bar)
        .child(main_content)
        .child(status_foot)
}

fn render_synthetic_file_stage(
    this: &mut Workbench,
    proj_idx: usize,
    pane_width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let active_tab = {
        let ui = &this.panes.files.per_project[proj_idx];
        ui.active_tab.and_then(|idx| ui.tabs.get(idx)).cloned()
    };

    let Some(tab) = active_tab else {
        let rail_open = this.panes.files.per_project[proj_idx].rail_open;
        let quick_paths: Vec<String> = this.panes.projects[proj_idx]
            .files
            .iter()
            .filter(|f| !f.ignored)
            .take(3)
            .map(|f| f.path.clone())
            .collect();

        return col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .items_center()
            .justify_center()
            .p(px(24.))
            .gap(px(8.))
            .bg(t.c("bg-surface"))
            .child(icon("Folder01Icon", 22., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Select a file to view or edit", "选择文件开始查看或编辑")),
            )
            .child(
                row()
                    .pt(px(4.))
                    .gap(px(6.))
                    .flex_wrap()
                    .justify_center()
                    .when(!rail_open, |d| {
                        d.child(
                            pane_btn(
                                "empty-open-rail",
                                Some("FolderOpenIcon"),
                                t.tr("Show file list", "展开文件列表"),
                                true,
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.panes.files.per_project[proj_idx].rail_open = true;
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .children(quick_paths.into_iter().enumerate().map(|(i, p)| {
                        let label = file_name(&p).to_string();
                        let id: SharedString = format!("quick-open-{i}").into();
                        pane_btn(id, Some("File01Icon"), label, false, false, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                open_file_at(
                                    &mut this.panes,
                                    proj_idx,
                                    &p,
                                    false,
                                    false,
                                    window,
                                    cx,
                                );
                                cx.notify();
                            }),
                        )
                    })),
            );
    };

    let Some(file_snapshot) = this.panes.projects[proj_idx]
        .files
        .iter()
        .find(|f| f.path == tab.path)
        .cloned()
    else {
        return col().flex_1().h_full().bg(t.c("bg-surface"));
    };

    let path_str = file_snapshot.path.clone();
    let is_markdown = is_markdown_path(&path_str);
    let is_mermaid = is_mermaid_path(&path_str);
    let has_diff = !file_snapshot.hunks.is_empty() || file_snapshot.is_dirty();
    let dirty = file_snapshot.is_dirty();
    let is_copied = this.panes.files.per_project[proj_idx]
        .copied_path
        .as_deref()
        == Some(path_str.as_str());
    let soft_wrap = this.panes.files.per_project[proj_idx].soft_wrap;
    let diff_layout = this.panes.files.per_project[proj_idx].diff_layout;
    let active_idx = this.panes.files.per_project[proj_idx]
        .active_tab
        .unwrap_or(0);

    let path_for_copy = path_str.clone();
    let path_for_save = path_str.clone();
    let path_for_revert = path_str.clone();
    let path_for_git = path_str.clone();

    let ctx_bar = row()
        .flex_none()
        .w_full()
        .when(!dirty, |d| d.h(px(32.)))
        // Save and Revert must stay reachable even beside an open file tree.
        .when(dirty, |d| d.flex_wrap().min_h(px(32.)).py(px(3.)))
        .px(px(8.))
        .gap(px(6.))
        .bg(t.c("bg-surface"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .id("doc-path-copy")
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w(px(0.))
                .h(px(24.))
                .px(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path_for_copy.clone()));
                    this.panes.files.per_project[proj_idx].copied_path =
                        Some(path_for_copy.clone());
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(if is_copied {
                            t.c("success")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(path_str.clone()),
                )
                .child(icon(
                    if is_copied {
                        "Tick02Icon"
                    } else {
                        "Copy01Icon"
                    },
                    12.,
                    if is_copied {
                        t.c("success")
                    } else {
                        t.c("text-disabled")
                    },
                )),
        )
        .when_some(file_snapshot.change, |d, st| {
            d.child(
                div()
                    .id("doc-jump-git")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panes.git.expand_path(proj_idx, &path_for_git);
                        this.show_pane(Some(Pane::Git), cx);
                    }))
                    .child(change_badge(st, t)),
            )
        })
        .child(div().flex_1())
        .when(is_markdown || is_mermaid, |d| {
            let in_edit = !matches!(tab.view_mode, DocViewMode::Preview);
            d.child(segmented_pair(
                "md-mode-preview",
                t.tr("Preview", "预览"),
                None,
                "md-mode-edit",
                t.tr("Edit", "编辑"),
                None,
                in_edit,
                t,
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) =
                        this.panes.files.per_project[proj_idx].tabs.get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Preview;
                    }
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) =
                        this.panes.files.per_project[proj_idx].tabs.get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Code;
                    }
                    cx.notify();
                }),
            ))
        })
        .when(!is_markdown && !is_mermaid && has_diff, |d| {
            let in_diff = matches!(tab.view_mode, DocViewMode::Diff);
            d.child(segmented_pair(
                "doc-mode-code",
                t.tr("Edit", "编辑"),
                None,
                "doc-mode-diff",
                t.tr("Changes", "看改动"),
                None,
                in_diff,
                t,
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) =
                        this.panes.files.per_project[proj_idx].tabs.get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Code;
                    }
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    if let Some(t_ref) =
                        this.panes.files.per_project[proj_idx].tabs.get_mut(active_idx)
                    {
                        t_ref.view_mode = DocViewMode::Diff;
                    }
                    cx.notify();
                }),
            ))
        })
        .when(
            matches!(tab.view_mode, DocViewMode::Diff) && pane_width >= 440.0,
            |d| {
                d.child(segmented_pair(
                    "doc-diff-unified",
                    t.tr("Unified", "统一"),
                    None,
                    "doc-diff-split",
                    t.tr("Split", "并排"),
                    None,
                    matches!(diff_layout, DiffLayout::Split),
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.files.per_project[proj_idx].diff_layout = DiffLayout::Unified;
                        cx.notify();
                    }),
                    cx.listener(move |this, _, _, cx| {
                        this.panes.files.per_project[proj_idx].diff_layout = DiffLayout::Split;
                        cx.notify();
                    }),
                ))
            },
        )
        .when(matches!(tab.view_mode, DocViewMode::Code), |d| {
            d.child(
                div()
                    .id("doc-toggle-wrap")
                    .flex()
                    .items_center()
                    .h(px(22.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(soft_wrap, |s| {
                        s.bg(t.c("bg-selected")).text_color(t.c("text-primary"))
                    })
                    .when(!soft_wrap, |s| {
                        s.text_color(t.c("text-tertiary"))
                            .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    })
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let ui = &mut this.panes.files.per_project[proj_idx];
                        ui.soft_wrap = !ui.soft_wrap;
                        let wrap = ui.soft_wrap;
                        for ed in ui.editors.values() {
                            ed.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
                        }
                        cx.notify();
                    }))
                    .child(t.tr("Wrap", "换行")),
            )
        })
        .when(dirty, |d| {
            d.child(
                pane_btn(
                    "doc-revert",
                    Some("RotateClockwiseIcon"),
                    t.tr("Revert", "还原"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(f) = this.panes.projects[proj_idx]
                        .files
                        .iter_mut()
                        .find(|f| f.path == path_for_revert)
                    {
                        f.current_content = f.saved_content.clone();
                        let restored = f.saved_content.clone();
                        if let Some(ed) = this.panes.files.per_project[proj_idx]
                            .editors
                            .get(&path_for_revert)
                        {
                            ed.update(cx, |s, cx| s.set_value(restored, window, cx));
                        }
                    }
                    cx.notify();
                })),
            )
            .child(
                pane_btn(
                    "doc-save-mem",
                    Some("FloppyDiskIcon"),
                    t.tr("Save", "保存"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.panes.projects[proj_idx]
                        .files
                        .iter_mut()
                        .find(|f| f.path == path_for_save)
                    {
                        f.saved_content = f.current_content.clone();
                        if f.change.is_none() {
                            f.change = Some(ChangeKind::Modified);
                            f.insertions = f.insertions.max(1);
                        }
                    }
                    this.notice(
                        this.theme.tr(
                            "Saved to isolated in-memory buffer; local disk was not touched.",
                            "已保存至隔离内存缓冲区，未写入本地磁盘。",
                        ),
                        cx,
                    );
                    cx.notify();
                })),
            )
        })
        .child(
            icon_tool_btn("doc-external-editor", "LinkSquare02Icon", false, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.notice(
                        this.theme.tr(
                            "Isolated preview: opening an external desktop editor is disabled while host IPC is disconnected.",
                            "隔离预览模式：未接入宿主 IPC，无法调用外部桌面编辑器。",
                        ),
                        cx,
                    );
                }),
            ),
        );

    let main_content: AnyElement = match tab.view_mode {
        DocViewMode::Preview => {
            let scope = preview_scope(proj_idx, &path_str);
            let content_el = if is_mermaid {
                render_mermaid_file_preview(
                    &file_snapshot.current_content,
                    scope,
                    file_name(&path_str),
                    this.settings.prose_family(),
                    this.settings.code_family(),
                    t,
                    cx,
                )
            } else {
                render_file_preview(
                    &file_snapshot.current_content,
                    FilePreviewOptions {
                        scope,
                        body_font: this.settings.prose_family(),
                        mono_font: this.settings.code_family(),
                        image_directory: None,
                        image_root: None,
                    },
                    t,
                    cx,
                )
            };
            div()
                .id(("md-preview-scroll", active_idx))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .bg(t.c("bg-surface"))
                .overflow_y_scrollbar()
                .child(content_el)
                .into_any_element()
        }
        DocViewMode::Diff => {
            let folded = this.panes.files.per_project[proj_idx]
                .folded_hunks
                .get(&path_str)
                .cloned()
                .unwrap_or_default();
            let expanded_ctx = this.panes.files.per_project[proj_idx]
                .expanded_contexts
                .get(&path_str)
                .cloned()
                .unwrap_or_default();
            let path_h = path_str.clone();
            let path_c = path_str.clone();
            let diff_el = render_diff_hunks(
                "files-diff",
                file_snapshot.hunks,
                diff_layout,
                &folded,
                &expanded_ctx,
                t,
                cx,
                move |this, h_idx, cx| {
                    toggle_keyed_index(
                        &mut this.panes.files.per_project[proj_idx].folded_hunks,
                        &path_h,
                        h_idx,
                    );
                    cx.notify();
                },
                move |this, h_idx, cx| {
                    toggle_keyed_index(
                        &mut this.panes.files.per_project[proj_idx].expanded_contexts,
                        &path_c,
                        h_idx,
                    );
                    cx.notify();
                },
            );
            div()
                .id(("file-diff-scroll", active_idx))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .bg(t.c("bg-code-block"))
                .overflow_y_scrollbar()
                .child(diff_el)
                .into_any_element()
        }
        DocViewMode::Code => {
            if let Some(editor) = this.panes.files.per_project[proj_idx]
                .editors
                .get(&path_str)
                .cloned()
            {
                let gutter = GutterStyle::default()
                    .with_gap(px(10.))
                    .with_line_number_font_family(this.settings.code_family())
                    .with_line_number_font_size(px(this.settings.code_px() - 1.))
                    .with_line_number_color(crate::settings::themes::syntax_color(
                        t,
                        "gutter",
                        "syntax-comment",
                    ))
                    .with_active_line_number_color(t.c("text-primary"));

                let editor_key = editor.clone();
                let editor_focus = this.panes.files.per_project[proj_idx].editor_focus.clone();
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .bg(t.c("bg-code-block"))
                    .when_some(editor_focus, |d, handle| d.track_focus(&handle))
                    .capture_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                        live::handle_code_editor_search_keydown(&editor_key, event, window, cx);
                    }))
                    .child(
                        Editor::new(&editor)
                            .gutter_style(gutter)
                            .with_size(Size::Small)
                            .appearance(false)
                            .bordered(false)
                            .font(this.settings.code_font())
                            .text_size(px(this.settings.code_px()))
                            .text_color(crate::settings::themes::syntax_color(
                                t,
                                "editor",
                                "text-primary",
                            ))
                            .size_full(),
                    )
                    .into_any_element()
            } else {
                div().flex_1().bg(t.c("bg-code-block")).into_any_element()
            }
        }
    };

    let line_total = file_snapshot.current_content.lines().count().max(1);
    let byte_total = file_snapshot.current_content.len();

    let status_foot = row()
        .flex_none()
        .w_full()
        .h(px(25.))
        .px(px(10.))
        .gap(px(8.))
        .bg(t.c("bg-app"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(isolation_badge(t))
        .when(dirty, |d| {
            d.child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("attention"))
                    .child(t.tr("Unsaved memory edits", "内存更改未保存")),
            )
        })
        .child(div().flex_1())
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(format!(
                    "{} · {} {} · {} B",
                    file_snapshot.language,
                    line_total,
                    t.tr("lines", "行"),
                    byte_total
                )),
        );

    col()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .bg(t.c("bg-surface"))
        .overflow_hidden()
        .child(ctx_bar)
        .child(main_content)
        .child(status_foot)
}

fn render_files_rail(
    this: &mut Workbench,
    proj_idx: usize,
    has_messages: bool,
    rail_w: f32,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let is_local = this.panes.files.per_project[proj_idx].is_local();
    let show_ignored = this.panes.files.per_project[proj_idx].show_ignored;
    let search_mode = this.panes.files.per_project[proj_idx].search_mode;
    let scope = if !is_local && has_messages {
        this.panes.files.per_project[proj_idx].scope
    } else {
        RailScope::All
    };
    let selected_path = this.panes.files.per_project[proj_idx].selected_path.clone();
    let active_open_path = this.panes.files.per_project[proj_idx]
        .active_tab
        .and_then(|i| this.panes.files.per_project[proj_idx].tabs.get(i))
        .map(|t| t.path.clone());
    let search_input = this.panes.files.per_project[proj_idx].search_input.clone();
    let draft_input = this.panes.files.per_project[proj_idx].draft_input.clone();
    let tree_edit = this.panes.files.per_project[proj_idx].tree_edit.clone();

    let query = search_input
        .as_ref()
        .map(|inp| inp.read(cx).value().trim().to_string())
        .unwrap_or_default();

    let turn_count = if !is_local && has_messages {
        this.panes.projects[proj_idx]
            .files
            .iter()
            .filter(|f| f.touched_this_turn && (!f.ignored || show_ignored))
            .count()
    } else {
        0
    };

    let target_folder_for_new = if is_local {
        String::new()
    } else {
        let project = &this.panes.projects[proj_idx];
        if let Some(ref sel) = selected_path {
            if project.folders.iter().any(|f| f == sel) {
                sel.clone()
            } else {
                parent_folder(sel).to_string()
            }
        } else {
            String::new()
        }
    };

    let folder_for_new_file = target_folder_for_new.clone();
    let folder_for_new_dir = target_folder_for_new;
    let sel_for_rename = selected_path.clone();
    let sel_for_delete = selected_path.clone();

    let mut rail_head = row()
        .flex_none()
        .w_full()
        .h(px(32.))
        .pl(px(10.))
        .pr(px(6.))
        .gap(px(2.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(t.tr("Files", "文件")),
        );

    if is_local {
        rail_head = rail_head.child(
            icon_tool_btn("rail-local-refresh", "RefreshIcon", false, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    reload_local_root(this, proj_idx, cx);
                }),
            ),
        );
    } else {
        rail_head = rail_head
            .child(
                icon_tool_btn("rail-new-file", "FileAddIcon", false, false, t).on_click(
                    cx.listener(move |this, _, window, cx| {
                        let ui = &mut this.panes.files.per_project[proj_idx];
                        ui.scope = RailScope::All;
                        if !folder_for_new_file.is_empty() {
                            ui.expanded_folders.insert(folder_for_new_file.clone());
                        }
                        ui.tree_edit = Some(TreeEditKind::NewFile {
                            folder: folder_for_new_file.clone(),
                        });
                        if let Some(ref inp) = ui.draft_input {
                            inp.update(cx, |s, cx| {
                                s.set_value("untitled.ts", window, cx);
                                s.focus(window, cx);
                            });
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_tool_btn("rail-new-folder", "FolderAddIcon", false, false, t).on_click(
                    cx.listener(move |this, _, window, cx| {
                        let ui = &mut this.panes.files.per_project[proj_idx];
                        ui.scope = RailScope::All;
                        if !folder_for_new_dir.is_empty() {
                            ui.expanded_folders.insert(folder_for_new_dir.clone());
                        }
                        ui.tree_edit = Some(TreeEditKind::NewFolder {
                            folder: folder_for_new_dir.clone(),
                        });
                        if let Some(ref inp) = ui.draft_input {
                            inp.update(cx, |s, cx| {
                                s.set_value("new-folder", window, cx);
                                s.focus(window, cx);
                            });
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_tool_btn(
                    "rail-rename",
                    "PencilEdit02Icon",
                    false,
                    sel_for_rename.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(ref target) = sel_for_rename else {
                        return;
                    };
                    let current_base = file_name(target).to_string();
                    let ui = &mut this.panes.files.per_project[proj_idx];
                    ui.tree_edit = Some(TreeEditKind::Rename {
                        path: target.clone(),
                    });
                    if let Some(ref inp) = ui.draft_input {
                        inp.update(cx, |s, cx| {
                            s.set_value(current_base, window, cx);
                            s.focus(window, cx);
                        });
                    }
                    cx.notify();
                })),
            )
            .child(
                icon_tool_btn(
                    "rail-delete",
                    "Delete02Icon",
                    false,
                    sel_for_delete.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(ref target) = sel_for_delete else {
                        return;
                    };
                    delete_synthetic_entry(this, proj_idx, target, window, cx);
                })),
            );
    }

    rail_head = rail_head
        .child(
            icon_tool_btn("rail-collapse-all", "MinusSignSquareIcon", false, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.panes.files.per_project[proj_idx]
                        .expanded_folders
                        .clear();
                    cx.notify();
                }),
            ),
        )
        .child(
            icon_tool_btn("rail-toggle-ignored", "ViewIcon", show_ignored, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.files.per_project[proj_idx];
                    ui.show_ignored = !ui.show_ignored;
                    cx.notify();
                }),
            ),
        )
        .when(!wide, |d| {
            d.child(
                icon_tool_btn("rail-close-narrow", "Cancel01Icon", false, false, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.panes.files.per_project[proj_idx].rail_open = false;
                        cx.notify();
                    }),
                ),
            )
        });

    let search_section = col()
        .flex_none()
        .w_full()
        .p(px(7.))
        .gap(px(6.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .h(px(28.))
                .pl(px(7.))
                .pr(px(3.))
                .gap(px(5.))
                .rounded(px(7.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(icon("Search01Icon", 13., t.c("text-tertiary")))
                .when_some(search_input.clone(), |d, inp| {
                    d.child(
                        div().flex_1().min_w(px(0.)).child(
                            Input::new(&inp)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(12.))
                                .text_color(t.c("text-primary")),
                        ),
                    )
                })
                .when(!query.is_empty(), |d| {
                    let inp_clear = search_input.clone();
                    d.child(
                        div()
                            .id("rail-search-clear")
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(18.))
                            .h(px(18.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                if let Some(ref inp) = inp_clear {
                                    inp.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                    )
                })
                .child(
                    row()
                        .flex_none()
                        .p(px(1.5))
                        .gap(px(1.))
                        .rounded(px(5.))
                        .bg(t.c("bg-hover"))
                        .child(mode_chip(
                            "rail-mode-file",
                            t.tr("Files", "文件"),
                            matches!(search_mode, SearchMode::File),
                            t,
                            cx.listener({
                                let inp_m = search_input.clone();
                                move |this, _, window, cx| {
                                    this.panes.files.per_project[proj_idx].search_mode =
                                        SearchMode::File;
                                    if let Some(ref inp) = inp_m {
                                        let pl = this.theme.tr("Filter files…", "筛选文件名…");
                                        inp.update(cx, |s, cx| s.set_placeholder(pl, window, cx));
                                    }
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(mode_chip(
                            "rail-mode-content",
                            t.tr("Content", "内容"),
                            matches!(search_mode, SearchMode::Content),
                            t,
                            cx.listener({
                                let inp_m = search_input;
                                move |this, _, window, cx| {
                                    this.panes.files.per_project[proj_idx].search_mode =
                                        SearchMode::Content;
                                    if let Some(ref inp) = inp_m {
                                        let pl =
                                            this.theme.tr("Search in files…", "在文件内容中搜索…");
                                        inp.update(cx, |s, cx| s.set_placeholder(pl, window, cx));
                                    }
                                    cx.notify();
                                }
                            }),
                        )),
                ),
        )
        .when(query.is_empty() && turn_count > 0, |d| {
            d.child(segmented_pair(
                "rail-scope-all",
                t.tr("All files", "全部文件"),
                None,
                "rail-scope-turn",
                t.tr("This turn", "本轮 AI"),
                Some(turn_count),
                matches!(scope, RailScope::ThisTurn),
                t,
                cx.listener(move |this, _, _, cx| {
                    this.panes.files.per_project[proj_idx].scope = RailScope::All;
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    this.panes.files.per_project[proj_idx].scope = RailScope::ThisTurn;
                    cx.notify();
                }),
            ))
        });

    let list_body = if is_local {
        if !query.is_empty() {
            match search_mode {
                SearchMode::File => render_local_filtered_files(
                    this,
                    proj_idx,
                    &query,
                    active_open_path.as_deref(),
                    wide,
                    t,
                    cx,
                ),
                SearchMode::Content => {
                    render_local_content_search(this, proj_idx, &query, wide, t, cx)
                }
            }
        } else {
            render_local_file_tree(
                this,
                proj_idx,
                active_open_path.as_deref(),
                selected_path.as_deref(),
                wide,
                t,
                cx,
            )
        }
    } else if !query.is_empty() {
        match search_mode {
            SearchMode::File => render_filtered_files(
                this,
                proj_idx,
                &query,
                active_open_path.as_deref(),
                wide,
                t,
                cx,
            ),
            SearchMode::Content => render_content_search(this, proj_idx, &query, wide, t, cx),
        }
    } else {
        render_file_tree(
            this,
            proj_idx,
            active_open_path.as_deref(),
            selected_path.as_deref(),
            &tree_edit,
            draft_input,
            wide,
            t,
            cx,
        )
    };

    col()
        .flex_none()
        .w(px(rail_w))
        .h_full()
        .bg(t.c("bg-app"))
        .overflow_hidden()
        .child(rail_head)
        .child(search_section)
        .child(
            div()
                .id(("files-rail-scroll", proj_idx))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scrollbar()
                .child(list_body),
        )
}

#[derive(Clone)]
enum LocalTreeRowKind {
    Folder {
        loading: bool,
        error: Option<FsErrorKind>,
    },
    File,
    ExternalLink,
}

#[derive(Clone)]
struct LocalTreeRow {
    path: String,
    depth: usize,
    ignored: bool,
    kind: LocalTreeRowKind,
}

fn build_local_tree_rows(local: &LocalWorkspaceState, ui: &ProjectFilesUi) -> Vec<LocalTreeRow> {
    let mut out = Vec::new();
    append_local_children("", 0, local, ui, &mut out);
    out
}

fn append_local_children(
    parent: &str,
    depth: usize,
    local: &LocalWorkspaceState,
    ui: &ProjectFilesUi,
    out: &mut Vec<LocalTreeRow>,
) {
    let mut child_folders: Vec<(&String, &LocalFolderMeta)> = local
        .folders
        .iter()
        .filter(|(p, meta)| (!meta.ignored || ui.show_ignored) && parent_folder(p) == parent)
        .collect();
    child_folders.sort_by_key(|(p, _)| file_name(p).to_ascii_lowercase());

    for (folder_path, meta) in child_folders {
        out.push(LocalTreeRow {
            path: folder_path.clone(),
            depth,
            ignored: meta.ignored,
            kind: LocalTreeRowKind::Folder {
                loading: meta.loading,
                error: meta.error,
            },
        });
        if ui.expanded_folders.contains(folder_path) {
            append_local_children(folder_path, depth + 1, local, ui, out);
        }
    }

    let mut child_links: Vec<(&String, bool)> = local
        .external_links
        .iter()
        .filter(|&(p, &ignored)| (!ignored || ui.show_ignored) && parent_folder(p) == parent)
        .map(|(p, &ig)| (p, ig))
        .collect();
    child_links.sort_by_key(|(p, _)| file_name(p).to_ascii_lowercase());

    for (link_path, ignored) in child_links {
        out.push(LocalTreeRow {
            path: link_path.clone(),
            depth,
            ignored,
            kind: LocalTreeRowKind::ExternalLink,
        });
    }

    let mut child_files: Vec<(&String, bool)> = local
        .files
        .iter()
        .filter(|&(p, &ignored)| (!ignored || ui.show_ignored) && parent_folder(p) == parent)
        .map(|(p, &ig)| (p, ig))
        .collect();
    child_files.sort_by_key(|(p, _)| file_name(p).to_ascii_lowercase());

    for (file_path, ignored) in child_files {
        out.push(LocalTreeRow {
            path: file_path.clone(),
            depth,
            ignored,
            kind: LocalTreeRowKind::File,
        });
    }
}

fn render_local_file_tree(
    this: &mut Workbench,
    proj_idx: usize,
    active_open_path: Option<&str>,
    selected_path: Option<&str>,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let ui = &this.panes.files.per_project[proj_idx];
    let Some(local) = ui.local.as_ref() else {
        return col().w_full();
    };

    match local.status {
        LocalRootStatus::Loading => {
            return col().w_full().p(px(12.)).gap(px(6.)).child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading files…", "正在读取目录…")),
            );
        }
        LocalRootStatus::Failed(err_kind) => {
            return col()
                .w_full()
                .p(px(12.))
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("Alert02Icon", 14., t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(t.c("text-primary"))
                                .child(fs_error_description(err_kind, true, t)),
                        ),
                )
                .child(
                    pane_btn(
                        "local-rail-retry",
                        Some("RotateClockwiseIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        reload_local_root(this, proj_idx, cx);
                    })),
                );
        }
        LocalRootStatus::Ready => {}
    }

    let rows = build_local_tree_rows(local, ui);
    let truncated = local.truncated;
    let external_notice_open = local.external_notice_open;
    let visible_external_links: Vec<String> = local
        .external_links
        .iter()
        .filter(|&(_, &ignored)| !ignored || ui.show_ignored)
        .map(|(p, _)| p.clone())
        .collect();

    let mut list = col().w_full().p(px(5.)).gap(px(1.5));

    if rows.is_empty() {
        return list.p(px(14.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No files in this project.", "此项目中没有文件。")),
        );
    }

    for (idx, item) in rows.into_iter().enumerate() {
        let indent = 6.0 + (item.depth as f32) * 14.0;
        let row_id: SharedString = format!("local-tree-{proj_idx}-{idx}").into();

        match item.kind {
            LocalTreeRowKind::ExternalLink => {
                list = list.child(
                    div()
                        .id(row_id)
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .w_full()
                        .h(px(28.))
                        .pl(px(indent))
                        .pr(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .opacity(0.75)
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(local) =
                                this.panes.files.per_project[proj_idx].local.as_mut()
                            {
                                local.external_notice_open = true;
                                cx.notify();
                            }
                        }))
                        .child(div().flex_none().w(px(12.)))
                        .child(icon("Folder01Icon", 14., t.c("text-disabled")))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(t.c("text-tertiary"))
                                .child(file_name(&item.path).to_string()),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(3.))
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .child(icon("Link01Icon", 10., t.c("text-tertiary")))
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("link", "链接")),
                                ),
                        ),
                );
            }
            LocalTreeRowKind::Folder { loading, error } => {
                let is_open_folder = this.panes.files.per_project[proj_idx]
                    .expanded_folders
                    .contains(&item.path);
                let is_selected = selected_path == Some(item.path.as_str());
                let path_click = item.path.clone();

                list = list.child(
                    div()
                        .id(row_id)
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .w_full()
                        .h(px(28.))
                        .pl(px(indent))
                        .pr(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_selected, |d| d.bg(t.c("bg-hover")))
                        .when(!is_selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            toggle_local_folder(this, proj_idx, &path_click, cx);
                        }))
                        .child(
                            div()
                                .flex_none()
                                .w(px(12.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(crate::ui::chevron(
                                    SharedString::from(format!("local-folder-chev:{}", item.path)),
                                    is_open_folder,
                                    11.,
                                    t.c("text-disabled"),
                                    t,
                                )),
                        )
                        .child(icon(
                            if is_open_folder {
                                "FolderOpenIcon"
                            } else {
                                "FolderMark"
                            },
                            14.,
                            if item.ignored {
                                t.c("text-disabled")
                            } else {
                                t.c("project-folder-body")
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(if item.ignored {
                                    t.c("text-disabled")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(file_name(&item.path).to_string()),
                        )
                        .when(loading, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child("…"),
                            )
                        })
                        .when(error.is_some(), |d| {
                            d.child(icon("Alert02Icon", 12., t.c("danger")))
                        }),
                );

                if is_open_folder && let Some(err_kind) = error {
                    let retry_folder = item.path.clone();
                    let err_id: SharedString = format!("local-fld-err-{proj_idx}-{idx}").into();
                    list = list.child(
                        div()
                            .id(err_id)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .w_full()
                            .py(px(4.))
                            .pl(px(indent + 18.0))
                            .pr(px(6.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(t.c("danger-tint"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                retry_local_folder(this, proj_idx, &retry_folder, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(t.c("danger"))
                                    .child(fs_error_description(err_kind, true, t)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Retry", "重试")),
                            ),
                    );
                }
            }
            LocalTreeRowKind::File => {
                let is_current = active_open_path == Some(item.path.as_str());
                let is_selected = selected_path == Some(item.path.as_str());
                let path_click = item.path.clone();

                list = list.child(
                    div()
                        .id(row_id)
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .w_full()
                        .h(px(28.))
                        .pl(px(indent))
                        .pr(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_current && is_selected, |d| d.bg(t.c("bg-selected")))
                        .when(
                            (is_current || is_selected) && !(is_current && is_selected),
                            |d| d.bg(t.c("bg-hover")),
                        )
                        .when(!is_current && !is_selected, |d| {
                            d.hover(|s| s.bg(t.c("bg-hover")))
                        })
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            let pin = is_double_click(ev);
                            open_file_at(
                                &mut this.panes,
                                proj_idx,
                                &path_click,
                                pin,
                                false,
                                window,
                                cx,
                            );
                            if !wide {
                                this.panes.files.per_project[proj_idx].rail_open = false;
                            }
                            cx.notify();
                        }))
                        .child(div().flex_none().w(px(12.)))
                        .child(file_kind_icon(&item.path, t))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(if item.ignored {
                                    t.c("text-disabled")
                                } else {
                                    t.c("text-primary")
                                })
                                .child(file_name(&item.path).to_string()),
                        ),
                );
            }
        }
    }

    if !visible_external_links.is_empty() {
        let link_count = visible_external_links.len();
        let mut ext_box = col()
            .w_full()
            .mt(px(4.))
            .rounded(px(7.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .id("local-ext-symlink-toggle")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .w_full()
                    .h(px(26.))
                    .px(px(7.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(local) = this.panes.files.per_project[proj_idx].local.as_mut() {
                            local.external_notice_open = !local.external_notice_open;
                            cx.notify();
                        }
                    }))
                    .child(crate::ui::chevron(
                        "files-external-notice-chev",
                        external_notice_open,
                        11.,
                        t.c("text-tertiary"),
                        t,
                    ))
                    .child(icon("Link01Icon", 12., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("text-secondary"))
                            .child(if t.zh {
                                format!("{link_count} 个符号链接/重解析点未展开")
                            } else {
                                format!("{link_count} symlink / reparse folder(s) not expanded")
                            }),
                    ),
            );
        if external_notice_open {
            ext_box = ext_box.child(
                div()
                    .px(px(8.))
                    .pb(px(7.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Symlinked or reparse directories are not traversed to protect workspace boundaries and prevent cycles.",
                        "为保护工作区目录边界并防止循环引用，符号链接与重解析点目录不会自动递归展开。",
                    )),
            );
        }
        list = list.child(ext_box);
    }

    if truncated {
        list = list.child(
            div()
                .w_full()
                .mt(px(4.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Large project: directory index capped; expand subfolders to load more.",
                    "大型项目已启用有界索引限制；点击子目录可按需展开。",
                )),
        );
    }

    list
}

fn toggle_local_folder(
    this: &mut Workbench,
    proj_idx: usize,
    folder_rel: &str,
    cx: &mut Context<Workbench>,
) {
    let project_key = this.panes.projects[proj_idx].key.clone();
    let ui = &mut this.panes.files.per_project[proj_idx];
    ui.selected_path = Some(folder_rel.to_string());
    if ui.expanded_folders.remove(folder_rel) {
        cx.notify();
        return;
    }
    ui.expanded_folders.insert(folder_rel.to_string());

    let spawn_args = ui.local.as_mut().and_then(|local| {
        let canonical_root = local.canonical_root.clone()?;
        let meta = local.folders.get_mut(folder_rel)?;
        if meta.loaded || meta.loading {
            return None;
        }
        meta.loading = true;
        meta.error = None;
        Some((canonical_root, local.generation))
    });

    if let Some((canonical_root, generation)) = spawn_args {
        spawn_local_folder_scan(
            project_key,
            canonical_root,
            folder_rel.to_string(),
            generation,
            cx,
        );
    }
    cx.notify();
}

fn retry_local_folder(
    this: &mut Workbench,
    proj_idx: usize,
    folder_rel: &str,
    cx: &mut Context<Workbench>,
) {
    let project_key = this.panes.projects[proj_idx].key.clone();
    let spawn_args = this.panes.files.per_project[proj_idx]
        .local
        .as_mut()
        .and_then(|local| {
            let canonical_root = local.canonical_root.clone()?;
            let meta = local.folders.get_mut(folder_rel)?;
            if meta.loading {
                return None;
            }
            meta.loading = true;
            meta.error = None;
            Some((canonical_root, local.generation))
        });

    if let Some((canonical_root, generation)) = spawn_args {
        spawn_local_folder_scan(
            project_key,
            canonical_root,
            folder_rel.to_string(),
            generation,
            cx,
        );
    }
    cx.notify();
}

fn render_local_filtered_files(
    this: &mut Workbench,
    proj_idx: usize,
    query: &str,
    active_open_path: Option<&str>,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let ui = &this.panes.files.per_project[proj_idx];
    let show_ignored = ui.show_ignored;
    let needle = query.to_ascii_lowercase();
    let all_matches: Vec<(String, bool)> = ui
        .local
        .as_ref()
        .map(|local| {
            local
                .files
                .iter()
                .filter(|&(path, &ignored)| {
                    (!ignored || show_ignored) && path.to_ascii_lowercase().contains(&needle)
                })
                .map(|(p, &ig)| (p.clone(), ig))
                .collect()
        })
        .unwrap_or_default();

    let mut list = col().w_full().p(px(5.)).gap(px(1.5));
    if all_matches.is_empty() {
        return list.p(px(12.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("没有匹配“{query}”的文件。")
                } else {
                    format!("No file matches “{query}”.")
                }),
        );
    }

    let overflow = all_matches.len().saturating_sub(MAX_FILTERED_RESULTS_SHOWN);

    for (idx, (path, ignored)) in all_matches
        .into_iter()
        .take(MAX_FILTERED_RESULTS_SHOWN)
        .enumerate()
    {
        let selected = active_open_path == Some(path.as_str());
        let base = file_name(&path).to_string();
        let parent = parent_folder(&path).to_string();
        let path_open = path.clone();
        let id: SharedString = format!("local-flt-file-{idx}").into();

        list = list.child(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .h(px(28.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(t.c("bg-selected")))
                .when(!selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    open_file_at(
                        &mut this.panes,
                        proj_idx,
                        &path_open,
                        is_double_click(ev),
                        false,
                        window,
                        cx,
                    );
                    if !wide {
                        this.panes.files.per_project[proj_idx].rail_open = false;
                    }
                    cx.notify();
                }))
                .child(file_kind_icon(&path, t))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if ignored {
                            t.c("text-disabled")
                        } else {
                            t.c("text-primary")
                        })
                        .child(base),
                )
                .when(!parent.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("text-disabled"))
                            .child(parent),
                    )
                }),
        );
    }

    if overflow > 0 {
        list = list.child(
            div()
                .px(px(8.))
                .py(px(6.))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("还有 {overflow} 个文件，输入更多字符可缩小范围。")
                } else {
                    format!("{overflow} more; type more to narrow it down.")
                }),
        );
    }

    list
}

fn render_local_content_search(
    this: &mut Workbench,
    proj_idx: usize,
    query: &str,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let needle = query.to_ascii_lowercase();
    let mut grouped: Vec<(String, Vec<(usize, String)>)> = Vec::new();

    if let Some(local) = this.panes.files.per_project[proj_idx].local.as_ref() {
        let mut previewed_paths: Vec<&String> = local.previews.keys().collect();
        previewed_paths.sort();
        for path in previewed_paths {
            let Some(LocalPreviewSlot::Loaded(LocalFilePreview::Text { text, .. })) =
                local.previews.get(path)
            else {
                continue;
            };
            let mut hits = Vec::new();
            for (line_idx, line) in text.lines().enumerate() {
                if line.to_ascii_lowercase().contains(&needle) {
                    hits.push((line_idx + 1, line.trim().to_string()));
                    if hits.len() >= 8 {
                        break;
                    }
                }
            }
            if !hits.is_empty() {
                grouped.push((path.clone(), hits));
            }
        }
    }

    let mut list = col()
        .w_full()
        .p(px(5.))
        .gap(px(2.))
        .child(
            div()
                .w_full()
                .px(px(7.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Searches already-previewed files only (unopened files on disk are not read automatically).",
                    "仅检索已点开预览的文件（不会自动读取未打开的磁盘文件内容）。",
                )),
        );

    if grouped.is_empty() {
        return list.child(
            div()
                .p(px(10.))
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("已预览的文件中没有包含“{query}”的行。")
                } else {
                    format!("No previewed file line contains “{query}”.")
                }),
        );
    }

    for (g_idx, (path, hits)) in grouped.into_iter().enumerate() {
        list = list.child(
            row()
                .w_full()
                .h(px(25.))
                .px(px(6.))
                .gap(px(6.))
                .child(file_kind_icon(&path, t))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(path.clone()),
                )
                .child(line_counts(hits.len(), 0, t)),
        );

        for (h_idx, (line_no, snippet)) in hits.into_iter().enumerate() {
            let path_open = path.clone();
            let row_id: SharedString = format!("local-cnt-hit-{g_idx}-{h_idx}").into();
            list = list.child(
                div()
                    .id(row_id)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .h(px(25.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        open_file_at(
                            &mut this.panes,
                            proj_idx,
                            &path_open,
                            true,
                            false,
                            window,
                            cx,
                        );
                        if !wide {
                            this.panes.files.per_project[proj_idx].rail_open = false;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("text-disabled"))
                            .child(format!("{line_no:>3}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(snippet),
                    ),
            );
        }
    }

    list
}

fn mode_chip(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    active: bool,
    t: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(20.))
        .px(px(6.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| {
            d.bg(t.c("bg-surface")).text_color(t.c("text-primary"))
        })
        .when(!active, |d| {
            d.text_color(t.c("text-tertiary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_click(on_click)
        .child(label)
}

#[derive(Debug, PartialEq, Eq)]
enum DeleteError {
    Missing,
    Unsaved(String),
}

fn remove_sample_entry(
    project: &mut ProjectData,
    ui: &mut ProjectFilesUi,
    target: &str,
) -> Result<(), DeleteError> {
    let folder = project.folders.iter().any(|f| f == target);
    if ui.is_local() || (!folder && !project.files.iter().any(|f| f.path == target)) {
        return Err(DeleteError::Missing);
    }
    let prefix = format!("{target}/");
    let affected = |path: &str| path == target || (folder && path.starts_with(&prefix));
    // Check the entire subtree before dropping even a single editor or tab.
    if let Some(file) = project
        .files
        .iter()
        .find(|f| affected(&f.path) && f.is_dirty())
    {
        return Err(DeleteError::Unsaved(file.path.clone()));
    }
    project.folders.retain(|path| !affected(path));
    project.files.retain(|f| !affected(&f.path));
    for idx in (0..ui.tabs.len()).rev() {
        if affected(&ui.tabs[idx].path) {
            close_tab_at(ui, idx);
        }
    }
    ui.editors.retain(|path, _| !affected(path));
    ui.expanded_folders.retain(|path| !affected(path));
    ui.selected_path = None;
    Ok(())
}

fn delete_synthetic_entry(
    this: &mut Workbench,
    proj_idx: usize,
    target: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let t = this.theme;
    match remove_sample_entry(
        &mut this.panes.projects[proj_idx],
        &mut this.panes.files.per_project[proj_idx],
        target,
    ) {
        Err(DeleteError::Missing) => {
            this.notice(TreeNameError::Missing.message(t), cx);
            return;
        }
        Err(DeleteError::Unsaved(path)) => {
            open_file_at(&mut this.panes, proj_idx, &path, true, false, window, cx);
            if this
                .layout
                .frame(
                    window.viewport_size().width.as_f32(),
                    window.viewport_size().height.as_f32(),
                    this.pane,
                )
                .panel
                < WIDE_FILES_PX
            {
                this.panes.files.per_project[proj_idx].rail_open = false;
            }
            this.notice(
                if t.zh {
                    format!("未删除。请先保存到内存或还原「{path}」的更改。")
                } else {
                    format!(
                        "Nothing was deleted. Save {path} to memory or revert its changes first."
                    )
                },
                cx,
            );
            return;
        }
        Ok(()) => {}
    }
    this.notice(
        if t.zh {
            format!("已从内存文件树移除 {target}（真实磁盘不受影响）")
        } else {
            format!("Removed {target} from isolated memory tree (disk untouched)")
        },
        cx,
    );
    cx.notify();
}

#[derive(Clone)]
struct TreeEntryRow {
    path: String,
    depth: usize,
    is_folder: bool,
    ignored: bool,
    change: Option<ChangeKind>,
    touched_turn: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_file_tree(
    this: &mut Workbench,
    proj_idx: usize,
    active_open_path: Option<&str>,
    selected_path: Option<&str>,
    tree_edit: &Option<TreeEditKind>,
    draft_input: Option<Entity<InputState>>,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let rows = build_tree_rows(
        &this.panes.projects[proj_idx],
        &this.panes.files.per_project[proj_idx],
    );

    let mut list = col().w_full().p(px(5.)).gap(px(1.5));

    if let Some(TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder }) = tree_edit
        && folder.is_empty()
        && let Some(ref inp) = draft_input
    {
        list = list.child(render_draft_row(
            0,
            matches!(tree_edit, Some(TreeEditKind::NewFolder { .. })),
            inp,
            proj_idx,
            t,
            cx,
        ));
    }

    if rows.is_empty() {
        let project_empty = this.panes.projects[proj_idx].files.is_empty()
            && this.panes.projects[proj_idx].folders.is_empty();
        return list.p(px(14.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(if project_empty {
                    t.tr("No files yet", "还没有文件")
                } else {
                    t.tr("No files in this view.", "当前筛选下没有文件。")
                }),
        );
    }

    for (idx, item) in rows.into_iter().enumerate() {
        let renaming_this = matches!(
            tree_edit,
            Some(TreeEditKind::Rename { path }) if path == &item.path
        );
        if renaming_this && let Some(ref inp) = draft_input {
            list = list.child(render_draft_row(
                item.depth,
                item.is_folder,
                inp,
                proj_idx,
                t,
                cx,
            ));
            continue;
        }

        let is_open_folder = item.is_folder
            && this.panes.files.per_project[proj_idx]
                .expanded_folders
                .contains(&item.path);
        let is_current = active_open_path == Some(item.path.as_str());
        let is_selected = selected_path == Some(item.path.as_str());
        let indent = 6.0 + (item.depth as f32) * 14.0;
        let row_id: SharedString = format!("tree-node-{proj_idx}-{idx}").into();
        let path_click = item.path.clone();
        let is_folder = item.is_folder;

        let node = div()
            .id(row_id)
            .flex()
            .items_center()
            .gap(px(5.))
            .w_full()
            .h(px(28.))
            .pl(px(indent))
            .pr(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(is_current && is_selected, |d| d.bg(t.c("bg-selected")))
            .when(
                (is_current || is_selected) && !(is_current && is_selected),
                |d| d.bg(t.c("bg-hover")),
            )
            .when(!is_current && !is_selected, |d| {
                d.hover(|s| s.bg(t.c("bg-hover")))
            })
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if is_folder {
                    let ui = &mut this.panes.files.per_project[proj_idx];
                    ui.selected_path = Some(path_click.clone());
                    if !ui.expanded_folders.remove(&path_click) {
                        ui.expanded_folders.insert(path_click.clone());
                    }
                } else {
                    let pin = is_double_click(ev);
                    open_file_at(
                        &mut this.panes,
                        proj_idx,
                        &path_click,
                        pin,
                        false,
                        window,
                        cx,
                    );
                    if !wide {
                        this.panes.files.per_project[proj_idx].rail_open = false;
                    }
                }
                cx.notify();
            }))
            .child(if item.is_folder {
                div()
                    .flex_none()
                    .w(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::ui::chevron(
                        SharedString::from(format!("demo-folder-chev:{}", item.path)),
                        is_open_folder,
                        11.,
                        t.c("text-disabled"),
                        t,
                    ))
            } else {
                div().flex_none().w(px(12.))
            })
            .child(if item.is_folder {
                icon(
                    if is_open_folder {
                        "FolderOpenIcon"
                    } else {
                        "FolderMark"
                    },
                    14.,
                    if item.ignored {
                        t.c("text-disabled")
                    } else {
                        t.c("project-folder-body")
                    },
                )
                .for_path(&item.path, true, is_open_folder)
            } else {
                file_kind_icon(&item.path, t)
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(if item.ignored {
                        t.c("text-disabled")
                    } else if item.is_folder {
                        t.c("text-secondary")
                    } else {
                        t.c("text-primary")
                    })
                    .child(file_name(&item.path).to_string()),
            )
            .when(item.touched_turn && !item.is_folder, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(5.))
                        .h(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("control-on")),
                )
            })
            .when_some(item.change, |d, st| d.child(change_badge(st, t)));

        list = list.child(node);

        if item.is_folder
            && is_open_folder
            && let Some(TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder }) =
                tree_edit
            && folder == &item.path
            && let Some(ref inp) = draft_input
        {
            list = list.child(render_draft_row(
                item.depth + 1,
                matches!(tree_edit, Some(TreeEditKind::NewFolder { .. })),
                inp,
                proj_idx,
                t,
                cx,
            ));
        }
    }

    list
}

fn render_draft_row(
    depth: usize,
    is_folder: bool,
    draft_input: &Entity<InputState>,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let indent = 6.0 + (depth as f32) * 14.0;
    row()
        .w_full()
        .h(px(28.))
        .pl(px(indent + 12.0))
        .pr(px(4.))
        .gap(px(4.))
        .rounded(px(6.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("focus"))
        .child(icon(
            if is_folder {
                "FolderAddIcon"
            } else {
                "FileAddIcon"
            },
            13.,
            t.c("control-on"),
        ))
        .child(
            div().flex_1().min_w(px(0.)).child(
                Input::new(draft_input)
                    .with_size(Size::XSmall)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .text_size(px(12.))
                    .text_color(t.c("text-primary")),
            ),
        )
        .child(
            icon_tool_btn("draft-confirm", "Tick02Icon", false, false, t).on_click(cx.listener(
                move |this, _, window, cx| {
                    commit_tree_edit(this, proj_idx, window, cx);
                },
            )),
        )
        .child(
            icon_tool_btn("draft-cancel", "Cancel01Icon", false, false, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.panes.files.per_project[proj_idx].tree_edit = None;
                    cx.notify();
                },
            )),
        )
}

fn render_filtered_files(
    this: &mut Workbench,
    proj_idx: usize,
    query: &str,
    active_open_path: Option<&str>,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let show_ignored = this.panes.files.per_project[proj_idx].show_ignored;
    let needle = query.to_ascii_lowercase();
    let matches: Vec<(String, Option<ChangeKind>, bool)> = this.panes.projects[proj_idx]
        .files
        .iter()
        .filter(|f| (!f.ignored || show_ignored) && f.path.to_ascii_lowercase().contains(&needle))
        .map(|f| (f.path.clone(), f.change, f.ignored))
        .collect();

    let mut list = col().w_full().p(px(5.)).gap(px(1.5));
    if matches.is_empty() {
        return list.p(px(12.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("没有匹配“{query}”的文件。")
                } else {
                    format!("No file matches “{query}”.")
                }),
        );
    }

    for (idx, (path, change, ignored)) in matches.into_iter().enumerate() {
        let selected = active_open_path == Some(path.as_str());
        let base = file_name(&path).to_string();
        let parent = parent_folder(&path).to_string();
        let path_open = path.clone();
        let id: SharedString = format!("flt-file-{idx}").into();

        list = list.child(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .h(px(28.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(t.c("bg-selected")))
                .when(!selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    open_file_at(
                        &mut this.panes,
                        proj_idx,
                        &path_open,
                        is_double_click(ev),
                        false,
                        window,
                        cx,
                    );
                    if !wide {
                        this.panes.files.per_project[proj_idx].rail_open = false;
                    }
                    cx.notify();
                }))
                .child(file_kind_icon(&path, t))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if ignored {
                            t.c("text-disabled")
                        } else {
                            t.c("text-primary")
                        })
                        .child(base),
                )
                .when(!parent.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("text-disabled"))
                            .child(parent),
                    )
                })
                .when_some(change, |d, st| d.child(change_badge(st, t))),
        );
    }
    list
}

fn render_content_search(
    this: &mut Workbench,
    proj_idx: usize,
    query: &str,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let show_ignored = this.panes.files.per_project[proj_idx].show_ignored;
    let needle = query.to_ascii_lowercase();

    let mut grouped: Vec<(String, Vec<(usize, String)>)> = Vec::new();
    for file in &this.panes.projects[proj_idx].files {
        if file.ignored && !show_ignored {
            continue;
        }
        let mut hits = Vec::new();
        for (line_idx, line) in file.current_content.lines().enumerate() {
            if line.to_ascii_lowercase().contains(&needle) {
                hits.push((line_idx + 1, line.trim().to_string()));
                if hits.len() >= 8 {
                    break;
                }
            }
        }
        if !hits.is_empty() {
            grouped.push((file.path.clone(), hits));
        }
    }

    let mut list = col().w_full().p(px(5.)).gap(px(2.));
    if grouped.is_empty() {
        return list.p(px(12.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("没有包含“{query}”的代码行。")
                } else {
                    format!("No line contains “{query}”.")
                }),
        );
    }

    for (g_idx, (path, hits)) in grouped.into_iter().enumerate() {
        list = list.child(
            row()
                .w_full()
                .h(px(25.))
                .px(px(6.))
                .gap(px(6.))
                .child(file_kind_icon(&path, t))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(path.clone()),
                )
                .child(line_counts(hits.len(), 0, t)),
        );

        for (h_idx, (line_no, snippet)) in hits.into_iter().enumerate() {
            let path_open = path.clone();
            let row_id: SharedString = format!("cnt-hit-{g_idx}-{h_idx}").into();
            list = list.child(
                div()
                    .id(row_id)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .h(px(25.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        open_file_at(
                            &mut this.panes,
                            proj_idx,
                            &path_open,
                            true,
                            false,
                            window,
                            cx,
                        );
                        if !wide {
                            this.panes.files.per_project[proj_idx].rail_open = false;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("text-disabled"))
                            .child(format!("{line_no:>3}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(snippet),
                    ),
            );
        }
    }

    list
}

fn build_tree_rows(project: &ProjectData, ui: &ProjectFilesUi) -> Vec<TreeEntryRow> {
    let only_turn = matches!(ui.scope, RailScope::ThisTurn);
    let visible_files: Vec<&SyntheticFile> = project
        .files
        .iter()
        .filter(|f| (!f.ignored || ui.show_ignored) && (!only_turn || f.touched_this_turn))
        .collect();

    let mut folder_set: BTreeSet<String> = BTreeSet::new();
    let mut non_ignored_folders: BTreeSet<String> = BTreeSet::new();
    for file in &visible_files {
        for anc in ancestor_folders(&file.path) {
            folder_set.insert(anc.clone());
            if !file.ignored {
                non_ignored_folders.insert(anc);
            }
        }
    }
    if !only_turn {
        for folder in &project.folders {
            let folder_ignored = folder.starts_with("dist") || folder.starts_with("target");
            if !folder_ignored || ui.show_ignored {
                folder_set.insert(folder.clone());
                if !folder_ignored {
                    non_ignored_folders.insert(folder.clone());
                }
            }
        }
    }

    let mut out = Vec::new();
    append_folder_children(
        "",
        0,
        &folder_set,
        &non_ignored_folders,
        &visible_files,
        &ui.expanded_folders,
        &mut out,
    );
    out
}

fn append_folder_children(
    parent: &str,
    depth: usize,
    folders: &BTreeSet<String>,
    non_ignored_folders: &BTreeSet<String>,
    files: &[&SyntheticFile],
    expanded: &BTreeSet<String>,
    out: &mut Vec<TreeEntryRow>,
) {
    let mut child_folders: Vec<&String> = folders
        .iter()
        .filter(|f| parent_folder(f) == parent)
        .collect();
    child_folders.sort_by_key(|f| f.to_ascii_lowercase());

    for folder in child_folders {
        let ignored = !non_ignored_folders.contains(folder);
        out.push(TreeEntryRow {
            path: folder.clone(),
            depth,
            is_folder: true,
            ignored,
            change: None,
            touched_turn: false,
        });
        if expanded.contains(folder) {
            append_folder_children(
                folder,
                depth + 1,
                folders,
                non_ignored_folders,
                files,
                expanded,
                out,
            );
        }
    }

    let mut child_files: Vec<&&SyntheticFile> = files
        .iter()
        .filter(|f| parent_folder(&f.path) == parent)
        .collect();
    child_files.sort_by_key(|f| file_name(&f.path).to_ascii_lowercase());

    for file in child_files {
        out.push(TreeEntryRow {
            path: file.path.clone(),
            depth,
            is_folder: false,
            ignored: file.ignored,
            change: file.change,
            touched_turn: file.touched_this_turn,
        });
    }
}

fn ancestor_folders(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = parent_folder(path);
    while !current.is_empty() {
        out.push(current.to_string());
        current = parent_folder(current);
    }
    out.reverse();
    out
}

fn is_markdown_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}

pub(super) fn is_mermaid_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".mmd") || lower.ends_with(".mermaid")
}

fn tsx_language() -> &'static str {
    use gpui_component::highlighter::LanguageRegistry;

    // The bundled TSX query covers only TypeScript additions. Use the full
    // TypeScript query with the TSX parser so imports, strings and comments work too.
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let registry = LanguageRegistry::singleton();
        let mut tsx = registry.language("tsx").expect("bundled TSX grammar");
        let ts = registry
            .language("typescript")
            .expect("bundled TypeScript grammar");
        tsx.highlights = format!(
            "{}\n(jsx_opening_element name: (identifier) @tag)\n\
             (jsx_closing_element name: (identifier) @tag)\n\
             (jsx_self_closing_element name: (identifier) @tag)\n\
             (jsx_attribute (property_identifier) @attribute)",
            ts.highlights
        )
        .into();
        registry.register("tsx", &tsx);
    });
    "tsx"
}

fn infer_language(path: &str) -> &'static str {
    let Some((_, extension)) = path.rsplit_once('.') else {
        return "plaintext";
    };
    match extension.to_ascii_lowercase().as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => tsx_language(),
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "rs" => "rust",
        "py" | "pyi" => "python",
        "go" => "go",
        "java" => "java",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "csharp",
        "sh" | "bash" => "bash",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" | "mdx" => "markdown",
        "css" => "css",
        "html" | "htm" => "html",
        "diff" | "patch" => "diff",
        _ => "plaintext",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::local_fs::{ExternalLinkEntry, LocalFileItem, LocalFolderItem},
        *,
    };

    #[test]
    fn detects_mermaid_file_extensions_case_insensitively() {
        assert!(is_mermaid_path("docs/flow.mmd"));
        assert!(is_mermaid_path("ARCH.MERMAID"));
        assert!(!is_mermaid_path("README.md"));
        assert!(!is_mermaid_path("src/main.rs"));
    }

    #[test]
    fn file_editor_languages_have_grammars() {
        use gpui_component::highlighter::LanguageRegistry;

        for path in [
            "live-settings.ts",
            "index.TSX",
            "module.cjs",
            "lib.rs",
            "main.go",
            "app.py",
            "Main.java",
            "lib.c",
            "lib.hpp",
            "App.cs",
            "build.sh",
            "settings.jsonc",
            "Cargo.toml",
            "config.yml",
            "README.md",
            "style.css",
            "index.html",
            "fix.patch",
        ] {
            assert!(
                LanguageRegistry::singleton()
                    .language(infer_language(path))
                    .is_some_and(|config| config.language.is_some()),
                "{path}"
            );
        }
        assert_eq!(infer_language("src/a.mts"), "typescript");
        assert_eq!(infer_language("src/a.cts"), "typescript");
        assert_eq!(infer_language("notes.txt"), "plaintext");
    }

    #[test]
    fn file_editor_colors_typescript_tokens_in_both_themes() {
        use gpui_component::{
            highlighter::{HighlightTheme, SyntaxHighlighter},
            input::Rope,
        };

        for path in ["src/live-settings.ts", "src/index.tsx"] {
            let mut syntax = SyntaxHighlighter::new(infer_language(path));
            let code = "// settings\nimport { join } from 'node:path'\nconst count: number = 42";
            assert!(syntax.update(None, &Rope::from(code), None));
            for theme in [
                HighlightTheme::default_light(),
                HighlightTheme::default_dark(),
            ] {
                let styles = syntax.styles(&(0..code.len()), theme.as_ref());
                for (token, role) in [
                    ("//", "comment"),
                    ("import", "keyword"),
                    ("node:path", "string"),
                    ("42", "number"),
                ] {
                    let start = code.find(token).unwrap();
                    let color = styles
                        .iter()
                        .find(|(range, _)| range.contains(&start))
                        .and_then(|(_, style)| style.color);
                    assert!(color.is_some(), "{path}: {token}");
                    assert_eq!(
                        color,
                        theme.style.syntax.style(role).unwrap().color,
                        "{token}"
                    );
                }
            }
        }
    }

    #[test]
    fn builds_local_tree_rows_with_expand_ignored_filter_and_external_links() {
        let mut state = FilesPaneState::default();
        let proj = ProjectData::seed_local("local-demo", PathBuf::from("demo"));
        state.push_project(&proj);
        let ui = &mut state.per_project[0];

        let snap = LocalScanSnapshot {
            canonical_root: PathBuf::from("demo"),
            folders: vec![
                LocalFolderItem {
                    path: "src".to_string(),
                    ignored: false,
                    loaded: true,
                },
                LocalFolderItem {
                    path: "node_modules".to_string(),
                    ignored: true,
                    loaded: false,
                },
            ],
            files: vec![
                LocalFileItem {
                    path: "README.md".to_string(),
                    ignored: false,
                },
                LocalFileItem {
                    path: "src/lib.rs".to_string(),
                    ignored: false,
                },
            ],
            external_links: vec![ExternalLinkEntry {
                path: "ext_link".to_string(),
                ignored: false,
            }],
            truncated: false,
        };

        ui.local.as_mut().unwrap().apply_root_snapshot(Ok(snap));

        // Collapsed root hides `src/lib.rs` and `node_modules` (ignored by default), shows `src`, `ext_link`, `README.md`.
        let collapsed = build_local_tree_rows(ui.local.as_ref().unwrap(), ui);
        let collapsed_paths: Vec<&str> = collapsed.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(collapsed_paths, vec!["src", "ext_link", "README.md"]);

        // Expanding `src` reveals `src/lib.rs`.
        ui.expanded_folders.insert("src".to_string());
        let expanded = build_local_tree_rows(ui.local.as_ref().unwrap(), ui);
        let expanded_paths: Vec<&str> = expanded.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            expanded_paths,
            vec!["src", "src/lib.rs", "ext_link", "README.md"]
        );

        // Enabling `show_ignored` reveals `node_modules` and lazy folder snapshot merges children.
        ui.show_ignored = true;
        ui.expanded_folders.insert("node_modules".to_string());
        ui.local.as_mut().unwrap().apply_folder_snapshot(
            "node_modules",
            Ok(LocalFolderSnapshot {
                folders: Vec::new(),
                files: vec![LocalFileItem {
                    path: "node_modules/pkg.json".to_string(),
                    ignored: true,
                }],
                external_links: Vec::new(),
                truncated: true,
            }),
        );
        assert!(ui.local.as_ref().unwrap().truncated);
        let with_ignored = build_local_tree_rows(ui.local.as_ref().unwrap(), ui);
        assert!(
            with_ignored
                .iter()
                .any(|r| r.path == "node_modules/pkg.json")
        );
    }

    #[test]
    fn sample_tree_rejects_rename_collisions_and_keeps_case_only_renames() {
        let project = ProjectData::seed("habit-tracker", true);
        let file = TreeEditKind::Rename {
            path: "src/streaks.ts".into(),
        };
        assert_eq!(
            tree_edit_target(&project, &file, "CALENDAR.ts"),
            Err(TreeNameError::Taken)
        );
        assert_eq!(
            tree_edit_target(&project, &file, "Streaks.ts").unwrap(),
            "src/Streaks.ts"
        );
        let dir = TreeEditKind::Rename { path: "src".into() };
        for conflict in ["tests", "README.md", "dist"] {
            assert_eq!(
                tree_edit_target(&project, &dir, conflict),
                Err(TreeNameError::Taken)
            );
        }
        assert_eq!(
            tree_edit_target(&project, &dir, "SRC/child"),
            Err(TreeNameError::MoveIntoSelf)
        );
        assert_eq!(tree_edit_target(&project, &dir, "Src").unwrap(), "Src");
    }

    #[test]
    fn sample_tree_creation_checks_nested_paths_and_both_kinds_of_entries() {
        let project = ProjectData::seed("habit-tracker", true);
        for edit in [
            TreeEditKind::NewFile {
                folder: String::new(),
            },
            TreeEditKind::NewFolder {
                folder: String::new(),
            },
        ] {
            for conflict in ["SRC", "src/calendar.ts", "readme.md"] {
                assert_eq!(
                    tree_edit_target(&project, &edit, conflict),
                    Err(TreeNameError::Taken)
                );
            }
            assert_eq!(
                tree_edit_target(&project, &edit, "src/calendar.ts/sub"),
                Err(TreeNameError::ParentFile)
            );
            for restricted in ["src/../x", "src/.git/config"] {
                assert_eq!(
                    tree_edit_target(&project, &edit, restricted),
                    Err(TreeNameError::Invalid)
                );
            }
            assert_eq!(
                tree_edit_target(&project, &edit, r"SRC\new/item").unwrap(),
                "src/new/item"
            );
        }
    }

    #[test]
    fn sample_deletion_keeps_the_entire_subtree_while_any_file_is_dirty() {
        let mut project = ProjectData::seed("habit-tracker", true);
        let mut state = FilesPaneState::default();
        state.push_project(&project);
        let ui = &mut state.per_project[0];
        let path = "src/calendar.ts";
        let dirty = project.files.iter().position(|f| f.path == path).unwrap();
        project.files[dirty].current_content.push_str("pending");
        let file_count = project.files.len();
        let tab_count = ui.tabs.len();
        for target in [path, "src"] {
            assert_eq!(
                remove_sample_entry(&mut project, ui, target),
                Err(DeleteError::Unsaved(path.into()))
            );
            assert_eq!(project.files.len(), file_count);
            assert!(project.folders.iter().any(|folder| folder == "src"));
            assert!(project.files[dirty].current_content.ends_with("pending"));
            assert_eq!(ui.tabs.len(), tab_count);
            assert_eq!(ui.selected_path.as_deref(), Some("src/streaks.ts"));
        }
        project.files[dirty].current_content = project.files[dirty].saved_content.clone();
        remove_sample_entry(&mut project, ui, "src").unwrap();
        assert!(!project.files.iter().any(|f| f.path.starts_with("src/")));
        assert!(project.files.iter().any(|f| f.path == "README.md"));
        assert_eq!(ui.tabs[ui.active_tab.unwrap()].path, "README.md");
        assert_eq!(
            remove_sample_entry(&mut project, ui, "src"),
            Err(DeleteError::Missing)
        );
    }

    #[test]
    fn closing_a_dirty_preview_selects_it_and_waits_for_explicit_resolution() {
        let mut project = ProjectData::seed("habit-tracker", true);
        let mut state = FilesPaneState::default();
        state.push_project(&project);
        let ui = &mut state.per_project[0];
        let preview = ui.tabs.iter().position(|tab| tab.preview).unwrap();
        let original = ui.active_tab.unwrap();
        let path = ui.tabs[preview].path.clone();
        let file = project.files.iter().position(|f| f.path == path).unwrap();
        project.files[file].current_content.push_str("pending");

        assert_eq!(ui.request_close(&project, preview), FileClose::Unsaved);
        assert_eq!(ui.active_tab, Some(preview));
        assert_eq!(ui.selected_path.as_deref(), Some(path.as_str()));
        assert!(!ui.tabs[preview].preview);
        assert_eq!(ui.request_close(&project, preview), FileClose::Unsaved);
        assert!(project.files[file].current_content.ends_with("pending"));
        assert!(project.files[file].is_dirty());

        project.files[file].saved_content = project.files[file].current_content.clone();
        assert_eq!(ui.request_close(&project, preview), FileClose::Closed);
        assert_eq!(ui.active_tab, Some(original));
        assert_eq!(
            ui.selected_path.as_deref(),
            Some(ui.tabs[original].path.as_str())
        );
        assert!(project.files[file].saved_content.ends_with("pending"));
    }

    #[test]
    fn tab_close_updates_active_selection_cleanly() {
        let mut state = FilesPaneState::default();
        let proj = ProjectData::seed_local("tabs-demo", PathBuf::from("demo"));
        state.push_project(&proj);
        let ui = &mut state.per_project[0];

        ui.tabs.push(OpenTab {
            path: "a.rs".to_string(),
            preview: false,
            view_mode: DocViewMode::Code,
        });
        ui.tabs.push(OpenTab {
            path: "b.md".to_string(),
            preview: true,
            view_mode: DocViewMode::Preview,
        });
        ui.tabs.push(OpenTab {
            path: "c.ts".to_string(),
            preview: false,
            view_mode: DocViewMode::Code,
        });
        ui.active_tab = Some(2);

        assert_eq!(ui.request_close(&proj, 1), FileClose::Closed);
        assert_eq!(ui.tabs.len(), 2);
        assert_eq!(ui.active_tab, Some(1));
        assert_eq!(ui.tabs[1].path, "c.ts");

        assert_eq!(ui.request_close(&proj, 1), FileClose::Closed);
        assert_eq!(ui.active_tab, Some(0));
        assert_eq!(ui.selected_path.as_deref(), Some("a.rs"));
        assert_eq!(ui.request_close(&proj, 0), FileClose::Closed);
        assert_eq!(ui.active_tab, None);
        assert_eq!(ui.selected_path, None);
        assert_eq!(ui.request_close(&proj, 0), FileClose::Missing);
    }

    #[test]
    fn tab_drag_reorder_preserves_active_tab_identity() {
        let mut state = FilesPaneState::default();
        let proj = ProjectData::seed_local("reorder-demo", PathBuf::from("demo"));
        state.push_project(&proj);
        let ui = &mut state.per_project[0];
        for name in ["a.rs", "b.rs", "c.rs"] {
            ui.tabs.push(OpenTab {
                path: name.to_string(),
                preview: false,
                view_mode: DocViewMode::Code,
            });
        }
        ui.active_tab = Some(0);
        reorder_file_tab(ui, 0, 2);
        let names: Vec<&str> = ui.tabs.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(names, vec!["b.rs", "c.rs", "a.rs"]);
        assert_eq!(ui.active_tab, Some(2));
        reorder_file_tab(ui, 2, 1);
        let names: Vec<&str> = ui.tabs.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(names, vec!["b.rs", "a.rs", "c.rs"]);
        assert_eq!(ui.active_tab, Some(1));
    }
}
