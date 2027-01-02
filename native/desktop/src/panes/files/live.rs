//! Live mode shares the native tab strip and split pane but never reads demo data.
mod actions;
pub(super) mod context_menu;
mod diff_view;
mod history_view;
mod hover_view;
mod markdown_find;
mod media_view;
mod navigation;
mod review_view;
mod tree_input;
mod view;

pub(super) use actions::auto_save_tab;
pub(super) use diff_view::live_change_badge;
pub(super) use hover_view::{hover_preview_overlay, schedule_hover_close, schedule_hover_open};
pub(super) use navigation::{BatchCloseKind, close_tabs_batch, handle_code_editor_search_keydown};
use navigation::{
    handle_draft_keydown, handle_rail_keydown, handle_search_keydown, handle_stage_keydown,
    reveal_in_tree,
};
pub(super) use view::{rail, stage};

use super::*;
use crate::files_live::{
    Action, Confirm, Content, Copied, DecodedPreview, DiskStatus, Document, Failure, Kind, Pending,
    Saved, SearchStatus, ShownEncoding, Text, Tree, Workspace, decode_preview, evaluate_probe,
    file_read_limit, inside, is_media_preview_path, parse_search, relative_path, short_version,
};
use crate::links::{
    FileLinkAction,
    local::{LinkResolution, RejectReason, reject_message},
};
use gpui_component::input::{Position, RopeExt as _};
use serde_json::{Value, json};
use std::{rc::Rc, time::Duration};

const SEARCH_DEBOUNCE_MS: u64 = 220;
const SEARCH_QUERY_MAX_CHARS: usize = 256;
const SEARCH_QUERY_MAX_BYTES: usize = 512;
pub(super) const LIVE_FILTER_LIMIT: usize = 500;

fn thread_file_path(
    workspace: &str,
    target: LinkResolution,
    action: FileLinkAction,
) -> Result<String, RejectReason> {
    let path = match target {
        LinkResolution::InWorkspace(file) if action == FileLinkAction::CopyPath => {
            diff_view::join_project_path(workspace, &file.relative_path)
        }
        LinkResolution::InWorkspace(file) => file.relative_path,
        LinkResolution::InAgentFolder(file) => file.absolute_path,
        LinkResolution::OutsideCandidate(file) => file.path,
        LinkResolution::Rejected(reason) => return Err(reason),
    };
    if action == FileLinkAction::CopyPath && actions::is_windows_project_path(&path) {
        Ok(path.replace('/', "\\"))
    } else {
        Ok(path)
    }
}

impl Workbench {
    pub(crate) fn thread_local_actions_available(&self, workspace: &str) -> bool {
        local_file_actions_allowed(
            self.live.is_some(),
            self.is_remote_workspace(),
            Some(workspace),
        )
    }

    pub(crate) fn run_thread_file_action(
        &mut self,
        workspace: &str,
        target: LinkResolution,
        action: FileLinkAction,
        cx: &mut Context<Self>,
    ) {
        let in_workspace = matches!(target, LinkResolution::InWorkspace(_));
        let path = match thread_file_path(workspace, target, action) {
            Ok(path) => path,
            Err(reason) => {
                self.notice(reject_message(reason, self.theme), cx);
                return;
            }
        };
        let run = match action {
            FileLinkAction::CopyPath => {
                cx.write_to_clipboard(ClipboardItem::new_string(path));
                self.notice(self.theme.tr("Path copied", "已复制路径"), cx);
                return;
            }
            FileLinkAction::Open if in_workspace => actions::open_in_default_app,
            FileLinkAction::Reveal if in_workspace => reveal_in_file_manager,
            FileLinkAction::Open => actions::open_outside_path,
            FileLinkAction::Reveal => actions::reveal_outside_path,
        };
        if !self.thread_local_actions_available(workspace) {
            self.notice(Failure::Unavailable.message(self.theme), cx);
            return;
        }
        let index = self.panes.ensure_project(workspace);
        run(self, index, path, cx);
    }

    pub(crate) fn resume_file_upload(&mut self, cx: &mut Context<Self>) {
        if !self.live_files.projects.is_empty()
            && let Some(index) = self.file_project_index()
            && self
                .live_files
                .projects
                .get(&index)
                .is_some_and(|ws| ws.upload.ready())
        {
            actions::pump_upload_queue(self, index, cx);
        }
    }

    pub(crate) fn sync_file_viewer(&mut self) {
        let Some(viewer) = self.live_files.viewer.as_ref() else {
            return;
        };
        let active = self.file_project_index().filter(|&index| {
            let ui = &self.panes.files.per_project[index];
            let Some(tab) = ui.active_tab.and_then(|i| ui.tabs.get(i)) else {
                return false;
            };
            self.active == viewer.id
                && self.pane == Some(Pane::Files)
                && self.page == crate::Page::Chat
                && self.panes.projects[index].key == viewer.project
                && tab.path == viewer.path
                && tab.view_mode != DocViewMode::Diff
                && self.live_files.projects.get(&index).is_some_and(|ws| {
                    !ws.stale_docs.contains(&tab.path)
                        && ws
                            .documents
                            .get(&tab.path)
                            .and_then(crate::files_live::viewer::Kind::for_document)
                            == Some(viewer.kind)
                })
        });
        if active.is_none() {
            self.live_files.viewer = None
        }
    }

    pub(crate) fn open_live_file(&mut self, path: &str, pin: bool, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let Some(root) = session.workspace_folder().map(str::to_owned) else {
            return false;
        };
        if !self.live.as_ref().is_some_and(|live| {
            live.projects
                .iter()
                .any(|p| p.path == session.project && !p.missing)
        }) {
            return false;
        }
        let Some(path) = relative_path(&root, path) else {
            self.notice(Failure::Invalid.message(self.theme), cx);
            return false;
        };
        let index = self.panes.ensure_project(&root);
        let prev_active = self.panes.files.per_project[index]
            .active_tab
            .and_then(|i| self.panes.files.per_project[index].tabs.get(i))
            .map(|tab| tab.path.clone());
        if let Some(prev) = prev_active.as_deref()
            && prev != path
        {
            crate::files_live::stop_audio_preview_playback();
            actions::auto_save_tab(self, index, prev, cx);
        }
        let ws = self.live_files.projects.entry(index).or_default();
        let ui = &mut self.panes.files.per_project[index];
        ws.cancel_delete();
        ws.confirm = None;
        ws.close_stage_menu();
        ws.operations.direct_delete = None;
        ui.tree_edit = None;
        if ui.selected_path.as_deref() != Some(path.as_str()) {
            ws.operations.selection.clear();
            ui.tree_anchor = None;
        }
        if ws.tree.as_ref().and_then(|tree| tree.kind(&path)) == Some(Kind::Folder) {
            ui.rail_open = true;
            ui.expanded_folders.extend(ancestor_folders(&path));
            ui.expanded_folders.insert(path.clone());
            ui.selected_path = Some(path);
        } else {
            select_tab(ui, &path, pin, false);
            ws.pending_reveal = Some(path.clone());
            if ws.wide == Some(false) {
                ui.rail_open = false;
            }
            // Replacing a single-click preview retires its outstanding read.
            ws.documents
                .retain(|path, _| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.stale_docs
                .retain(|path| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.stale_probes
                .retain(|path| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.pending_lines
                .retain(|path, _| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.pending.retain(|_, p| {
                !matches!(
                    &p.action,
                    Action::Read(path) | Action::Probe(path) | Action::Preview(path)
                    if !ui.tabs.iter().any(|tab| tab.path == *path)
                )
            });
        }
        self.show_pane(Some(Pane::Files), cx);
        cx.notify();
        true
    }

    pub(crate) fn open_live_file_at_line(
        &mut self,
        path: &str,
        line: u32,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.open_live_file(path, pin, cx) {
            return false;
        }
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let Some(root) = session.workspace_folder().map(str::to_owned) else {
            return false;
        };
        let Some(rel) = relative_path(&root, path) else {
            return false;
        };
        let index = self.panes.ensure_project(&root);
        let ui = &mut self.panes.files.per_project[index];
        if (is_markdown_path(&rel)
            || is_mermaid_path(&rel)
            || crate::files_live::is_html_path(&rel))
            && let Some(tab) = ui.tabs.iter_mut().find(|tab| tab.path == rel)
        {
            tab.view_mode = DocViewMode::Code;
        }
        let editor = {
            let ws = self.live_files.projects.entry(index).or_default();
            if let Some(Document::Text(text)) = ws.documents.get(&rel) {
                ws.pending_lines.remove(&rel);
                Some(text.editor.clone())
            } else {
                ws.pending_lines.insert(rel, line);
                None
            }
        };
        if let Some(editor) = editor {
            jump_to_line(&editor, line, window, cx);
        }
        cx.notify();
        true
    }

    /// Returns the cached read-only agent folder for a workspace if already fetched.
    pub(crate) fn cached_agent_folder(&self, workspace: &str) -> Option<&str> {
        let proj_idx = self
            .panes
            .projects
            .iter()
            .position(|p| p.key == workspace)?;
        self.live_files
            .projects
            .get(&proj_idx)?
            .agent_folder
            .as_ref()?
            .as_deref()
    }

    /// Opens a read-only file inside the active session agent's own folder (`files.readAgentFile`).
    pub(crate) fn open_live_agent_file(
        &mut self,
        abs_path: &str,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let Some(root) = session.workspace_folder().map(str::to_owned) else {
            return false;
        };
        if !self.live.as_ref().is_some_and(|live| {
            live.projects
                .iter()
                .any(|p| p.path == session.project && !p.missing)
        }) {
            return false;
        }
        let Some(parsed) = crate::links::local::parse_outside_target(abs_path) else {
            self.notice(Failure::Invalid.message(self.theme), cx);
            return false;
        };
        let index = self.panes.ensure_project(&root);
        crate::files_live::stop_audio_preview_playback();
        let tab_path = parsed.path;
        let ws = self.live_files.projects.entry(index).or_default();
        let ui = &mut self.panes.files.per_project[index];
        ws.agent_tabs.insert(tab_path.clone());
        select_tab(ui, &tab_path, true, false);
        if let Some(line) = line.or(parsed.line) {
            ws.pending_lines.insert(tab_path.clone(), line);
        }
        if ws.wide == Some(false) {
            ui.rail_open = false;
        }
        self.show_pane(Some(Pane::Files), cx);
        actions::request_read_agent_file(self, index, tab_path, cx);
        cx.notify();
        true
    }

    /// Probes a validated outside-project path via `files.statOutside` and displays its action card.
    pub(crate) fn inspect_outside_path(&mut self, raw_path: &str, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let Some(root) = session.workspace_folder().map(str::to_owned) else {
            return false;
        };
        let Some(parsed) = crate::links::local::parse_outside_target(raw_path) else {
            self.notice(Failure::Invalid.message(self.theme), cx);
            return false;
        };
        let index = self.panes.ensure_project(&root);
        self.show_pane(Some(Pane::Files), cx);
        actions::request_stat_outside(self, index, parsed.path, cx);
        cx.notify();
        true
    }

    /// Requests a host `media.open` grant for a project or thread-named media path.
    #[allow(dead_code)]
    pub(crate) fn open_live_media(&mut self, raw_path: &str, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let Some(root) = session.workspace_folder().map(str::to_owned) else {
            return false;
        };
        let path = relative_path(&root, raw_path)
            .or_else(|| crate::links::local::parse_outside_target(raw_path).map(|t| t.path));
        let Some(path) = path else {
            self.notice(Failure::Invalid.message(self.theme), cx);
            return false;
        };
        let index = self.panes.ensure_project(&root);
        actions::request_media_open(self, index, path, cx);
        true
    }

    fn files_request(
        &mut self,
        index: usize,
        action: Action,
        mut data: Value,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let Some(project) = self
            .sessions
            .get(id)
            .and_then(|session| session.workspace_folder())
            .map(str::to_owned)
        else {
            return;
        };
        if project != self.panes.projects[index].key || self.live.is_none() {
            return;
        }
        data["project"] = json!(project);
        let token = self.send_service("files", id, data, cx);
        let notify = {
            let ws = self.live_files.projects.entry(index).or_default();
            if let Some(token) = token {
                ws.pending.insert(
                    token,
                    Pending {
                        id,
                        project,
                        action,
                    },
                );
                None
            } else {
                ws.failed(action, Failure::Disconnected)
            }
        };
        if let Some(failure) = notify {
            self.notice(failure.message(self.theme), cx);
        }
        cx.notify();
    }

    pub(crate) fn receive_files(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.receive_launcher_preview(id, token, &result, cx) {
            return;
        }
        if self
            .live_files
            .viewer
            .as_ref()
            .is_some_and(|viewer| viewer.accepts(id, token))
        {
            self.receive_viewer_part(result, cx);
            return;
        }
        let allow_local_window = self.live.is_some() && !self.is_remote_workspace();
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if token == 0 {
            if let Ok(value) = result
                && value["event"] == "changed"
                && let Some(project) = value["project"].as_str()
                && !project.is_empty()
                && session.workspace_folder() == Some(project)
                && let Some(index) = self.panes.projects.iter().position(|p| p.key == project)
                && let Some(ws) = self.live_files.projects.get_mut(&index)
            {
                let secondary = value["root"]
                    .as_str()
                    .filter(|root| !root.is_empty() && *root != project);
                let active_path = self.panes.files.per_project[index]
                    .active_tab
                    .and_then(|i| self.panes.files.per_project[index].tabs.get(i))
                    .map(|tab| tab.path.clone());
                ws.mark_changed(active_path.as_deref(), secondary);
                cx.notify();
            }
            return;
        }
        if self
            .live_files
            .projects
            .values()
            .any(|ws| ws.ext_pending.get(&token).is_some_and(|p| p.id == id))
        {
            actions::receive_extended(self, id, token, result, window, cx);
            return;
        }
        let Some((&index, ws)) = self
            .live_files
            .projects
            .iter_mut()
            .find(|(_, ws)| ws.pending.get(&token).is_some_and(|p| p.id == id))
        else {
            return;
        };
        let Some(pending) = ws.pending.get(&token) else {
            return;
        };
        if session.workspace_folder() != Some(pending.project.as_str())
            || pending.project != self.panes.projects[index].key
        {
            ws.pending.remove(&token);
            ws.refresh = true;
            return;
        }
        let project = pending.project.clone();
        let result = result.map_err(|code| Failure::from_code(&code));

        // Parse directory trees off the UI thread.
        if matches!(pending.action, Action::List | Action::Folder(_)) {
            let folder = match &pending.action {
                Action::Folder(path) => Some(path.clone()),
                _ => None,
            };
            let task = cx.background_executor().spawn(async move {
                result.and_then(|data| match folder.as_deref() {
                    None => Tree::parse_if_changed(data),
                    Some(sub) => Tree::parse(data, Some(sub)).map(Some),
                })
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                _ = this.update(cx, |this, cx| {
                    let Some(ws) = this.live_files.projects.get_mut(&index) else {
                        return;
                    };
                    let Some(action) = ws.claim(id, &project, token) else {
                        return;
                    };
                    ws.visible = None;
                    if this.sessions.get(id).and_then(|s| s.workspace_folder())
                        != Some(project.as_str())
                        || this
                            .panes
                            .projects
                            .get(index)
                            .is_none_or(|p| p.key != project)
                    {
                        ws.refresh = true;
                    } else {
                        match (action, result) {
                            (Action::List, Ok(Some(tree))) => {
                                ws.tree = Some(tree);
                                ws.tree_error = None;
                            }
                            (Action::List, Ok(None)) => {
                                ws.tree_error = None;
                            }
                            (Action::Folder(path), Ok(Some(subtree))) => {
                                if let Some(tree) = &mut ws.tree {
                                    tree.merge(subtree);
                                    ws.folder_errors.remove(&path);
                                }
                            }
                            (action, Err(error)) => {
                                ws.failed(action, error);
                            }
                            _ => return,
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        // Parse and group content search hits off the UI thread.
        if matches!(pending.action, Action::Search(_)) {
            let task = cx
                .background_executor()
                .spawn(async move { result.and_then(parse_search) });
            cx.spawn(async move |this, cx| {
                let parsed = task.await;
                _ = this.update(cx, |this, cx| {
                    let Some(ws) = this.live_files.projects.get_mut(&index) else {
                        return;
                    };
                    let Some(Action::Search(query)) = ws.claim(id, &project, token) else {
                        return;
                    };
                    if this.sessions.get(id).and_then(|s| s.workspace_folder())
                        != Some(project.as_str())
                        || this
                            .panes
                            .projects
                            .get(index)
                            .is_none_or(|p| p.key != project)
                        || ws.search.query != query
                    {
                        return;
                    }
                    match parsed {
                        Ok(out) => {
                            ws.search
                                .set_ready(Rc::new(out.rows), out.match_count, out.truncated);
                        }
                        Err(error) => {
                            ws.search.status = SearchStatus::Failed(error);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        // Base64 decode, image dimension/pixel/animation checks, and gpui::Image creation
        // all happen off the UI thread so large media replies never stall frames.
        if matches!(pending.action, Action::Preview(_)) {
            let task = cx
                .background_executor()
                .spawn(async move { result.and_then(decode_preview) });
            cx.spawn_in(window, async move |this, cx| {
                let decoded = task.await;
                _ = cx.update(|window, cx| {
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(Action::Preview(path)) = ws.claim(id, &project, token) else {
                            return;
                        };
                        if this.sessions.get(id).and_then(|s| s.workspace_folder())
                            != Some(project.as_str())
                            || this
                                .panes
                                .projects
                                .get(index)
                                .is_none_or(|p| p.key != project)
                        {
                            return;
                        }
                        let ui = &this.panes.files.per_project[index];
                        if !ui.tabs.iter().any(|t| t.path == path) {
                            ws.pending_lines.remove(&path);
                            return;
                        }
                        let wrap = ui.soft_wrap;
                        let jump_editor = match decoded {
                            Ok(DecodedPreview::Text {
                                text,
                                size,
                                version,
                                redacted,
                            }) => install_text_document(
                                ws,
                                index,
                                path,
                                wrap,
                                TextSource {
                                    text,
                                    size,
                                    version,
                                    redacted,
                                },
                                window,
                                cx,
                            ),
                            Ok(DecodedPreview::Image(img)) => {
                                install_non_text_document(ws, path, Document::Image(img));
                                None
                            }
                            Ok(DecodedPreview::Audio(audio)) => {
                                install_non_text_document(ws, path, Document::Audio(audio));
                                None
                            }
                            Ok(DecodedPreview::Video(video)) => {
                                install_non_text_document(ws, path, Document::Video(video));
                                None
                            }
                            Ok(DecodedPreview::Pdf(pdf)) => {
                                install_non_text_document(ws, path, Document::Pdf(pdf));
                                None
                            }
                            Ok(DecodedPreview::Office(office)) => {
                                install_non_text_document(ws, path, Document::Office(office));
                                None
                            }
                            Ok(DecodedPreview::Media(media)) => {
                                install_non_text_document(ws, path, Document::Media(media));
                                None
                            }
                            Ok(DecodedPreview::Binary(size)) => {
                                install_non_text_document(ws, path, Document::Binary(size));
                                None
                            }
                            Ok(DecodedPreview::TooLarge { size, limit }) => {
                                install_non_text_document(
                                    ws,
                                    path,
                                    Document::TooLarge { size, limit },
                                );
                                None
                            }
                            Err(error) => {
                                install_non_text_document(ws, path, Document::Failed(error));
                                None
                            }
                        };
                        if let Some((editor, line)) = jump_editor {
                            jump_to_line(&editor, line, window, cx);
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
            return;
        }

        let allow_local =
            allow_local_window && !project.is_empty() && !project.starts_with("kettu-host:");
        let Some(action) = ws.claim(id, &project, token) else {
            return;
        };
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                let notify = ws.failed(action, error);
                if let Some(failure) = notify {
                    self.notice(failure.message(self.theme), cx);
                }
                cx.notify();
                return;
            }
        };
        let ui = &mut self.panes.files.per_project[index];
        let mut feedback: Option<String> = None;
        match action {
            Action::Read(path) => {
                if !ui.tabs.iter().any(|t| t.path == path) {
                    ws.pending_lines.remove(&path);
                    return;
                }
                if let Some(enc) = data
                    .get("encoding")
                    .and_then(|v| serde_json::from_value::<ShownEncoding>(v.clone()).ok())
                {
                    ws.operations.encodings.insert(path.clone(), enc);
                } else {
                    ws.operations.encodings.remove(&path);
                }
                let jump_editor = match serde_json::from_value::<Content>(data) {
                    Ok(Content::Text {
                        size,
                        version,
                        redacted,
                        text,
                    }) => install_text_document(
                        ws,
                        index,
                        path,
                        ui.soft_wrap,
                        TextSource {
                            text,
                            size,
                            version,
                            redacted,
                        },
                        window,
                        cx,
                    ),
                    Ok(Content::Binary { size }) => {
                        install_non_text_document(ws, path, Document::Binary(size));
                        None
                    }
                    Ok(Content::TooLarge { size, limit }) => {
                        install_non_text_document(ws, path, Document::TooLarge { size, limit });
                        None
                    }
                    Err(_) => {
                        install_non_text_document(ws, path, Document::Failed(Failure::Failed));
                        None
                    }
                };
                if let Some((editor, line)) = jump_editor {
                    jump_to_line(&editor, line, window, cx);
                }
            }
            Action::Probe(path) => {
                if ws.saving(&path) {
                    return;
                }
                let baseline = match ws.documents.get(&path) {
                    Some(Document::Text(text)) if text.dirty => text.version.clone(),
                    _ => return,
                };
                ws.conflicts
                    .entry(path.clone())
                    .or_default()
                    .apply_probe(baseline.as_deref(), Ok(data.clone()));
                if let Some(Document::Text(text)) = ws.documents.get_mut(&path)
                    && text.dirty
                {
                    let status = evaluate_probe(text.version.as_deref(), Ok(data));
                    match status {
                        None => {
                            text.disk_status = None;
                            ws.conflicts.remove(&path);
                            if text.error == Some(Failure::Conflict) {
                                text.error = None;
                            }
                        }
                        Some(next_status) => {
                            text.disk_status = Some(next_status);
                            text.error = Some(Failure::Conflict);
                        }
                    }
                }
            }
            Action::Write { path, sent } => {
                ws.clear_stale_doc(&path);
                ws.clear_stale_probe(&path);
                ws.conflicts.remove(&path);
                ws.changes_loaded = false;
                ws.diffs.remove(&path);
                let mut saved_clean = false;
                if let Some(Document::Text(text)) = ws.documents.get_mut(&path) {
                    if let Ok(saved) = serde_json::from_value::<Saved>(data) {
                        text.size = saved.size;
                        text.version = Some(saved.version);
                        text.baseline = sent;
                        text.preview_edits.take();
                        text.dirty = text.editor.read(cx).value() != text.baseline;
                        text.error = None;
                        text.disk_status = None;
                        saved_clean = !text.dirty;
                    } else {
                        text.error = Some(Failure::Failed);
                    }
                }
                let close_pending = ws.closing_after_save.remove(&path);
                let in_unsaved_queue =
                    ws.operations.unsaved_close.current.as_deref() == Some(path.as_str());
                if saved_clean && (close_pending || in_unsaved_queue) {
                    ws.forget(&path);
                    ws.reviews.apply_removed(std::slice::from_ref(&path));
                    let next = if in_unsaved_queue {
                        ws.operations.unsaved_close.advance()
                    } else {
                        None
                    };
                    if let Some(idx) = ui.tabs.iter().position(|t| t.path == path) {
                        if ui.active_tab == Some(idx) {
                            ws.close_stage_menu();
                        }
                        close_tab_at(ui, idx);
                    }
                    if let Some(next_path) = next
                        && let Some(next_idx) = ui.tabs.iter().position(|t| t.path == next_path)
                    {
                        ui.active_tab = Some(next_idx);
                        ui.selected_path = Some(next_path);
                    } else {
                        ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
                        if ui.tabs.is_empty() {
                            ui.rail_open = true;
                        }
                    }
                } else if close_pending && !saved_clean {
                    // Auto-save on close did not settle cleanly; fall back to upstream's unsaved prompt.
                    if let Some(idx) = ui.tabs.iter().position(|t| t.path == path) {
                        ui.active_tab = Some(idx);
                        ui.selected_path = Some(path.clone());
                    }
                    ws.operations.unsaved_close.enqueue_batch(vec![path]);
                }
            }
            Action::Create { path, folder } => {
                ui.tree_edit = None;
                ui.expanded_folders.extend(ancestor_folders(&path));
                ui.selected_path = Some(path.clone());
                if folder {
                    ui.expanded_folders.insert(path);
                } else {
                    select_tab(ui, &path, true, false);
                    if ws.wide == Some(false) {
                        ui.rail_open = false;
                    }
                }
                ws.reset_tree();
                ws.changes_loaded = false;
            }
            Action::Rename { from, to } => {
                ui.tree_edit = None;
                let pairs = vec![(from.clone(), to.clone())];
                // Keep dirty open documents under their new paths; reload clean ones.
                ws.remap_moved_documents(&pairs);
                ws.operations.apply_moves(&pairs);
                ws.reviews.apply_moves(&pairs);
                if ws
                    .clipboard
                    .as_ref()
                    .is_some_and(|clip| inside(&clip.path, &from))
                {
                    ws.clipboard = None;
                }
                for tab in &mut ui.tabs {
                    if inside(&tab.path, &from) {
                        tab.path.replace_range(..from.len(), &to);
                    }
                }
                ui.expanded_folders = ui
                    .expanded_folders
                    .iter()
                    .map(|path| {
                        if inside(path, &from) {
                            format!("{to}{}", &path[from.len()..])
                        } else {
                            path.clone()
                        }
                    })
                    .collect();
                ui.expanded_folders.extend(ancestor_folders(&to));
                ui.selected_path = Some(to.clone());
                ws.reset_tree();
                ws.changes_loaded = false;
                feedback = Some(if self.theme.zh {
                    format!("已移动到 {to}")
                } else {
                    format!("Moved to {to}")
                });
            }
            Action::Copy { folder } => {
                if !folder.is_empty() {
                    ui.expanded_folders.extend(ancestor_folders(&folder));
                    ui.expanded_folders.insert(folder);
                }
                if let Ok(copied) = serde_json::from_value::<Copied>(data)
                    && let Some(first) = copied.paths.first().cloned()
                {
                    ui.expanded_folders.extend(ancestor_folders(&first));
                    ui.selected_path = Some(first.clone());
                    feedback = Some(if copied.paths.len() > 1 {
                        if self.theme.zh {
                            format!("已复制 {} 个项目", copied.paths.len())
                        } else {
                            format!("Copied {} items", copied.paths.len())
                        }
                    } else if self.theme.zh {
                        format!("已复制到 {first}")
                    } else {
                        format!("Copied to {first}")
                    });
                }
                ws.reset_tree();
                ws.changes_loaded = false;
            }
            Action::PrepareDelete {
                path,
                permanently,
                generation,
            } => {
                if id == self.active
                    && ui.selected_path.as_ref() == Some(&path)
                    && !ws.dirty_under(&path)
                    && (permanently || allow_local)
                {
                    if let Some(nonce) = data["nonce"].as_str().filter(|s| !s.is_empty()) {
                        ws.accept_delete_prepare(
                            id,
                            project,
                            path,
                            permanently,
                            generation,
                            nonce.to_owned(),
                        );
                    } else if generation == ws.delete_generation {
                        let mapped = map_delete_failure(permanently, Failure::Failed);
                        ws.cancel_delete();
                        ws.error = Some(mapped);
                        feedback = Some(mapped.message(self.theme).to_owned());
                    }
                }
            }
            Action::Delete { path, permanently } => {
                ws.forget(&path);
                ws.reviews.apply_removed(std::slice::from_ref(&path));
                if ws
                    .clipboard
                    .as_ref()
                    .is_some_and(|clip| inside(&clip.path, &path))
                {
                    ws.clipboard = None;
                }
                for idx in (0..ui.tabs.len()).rev() {
                    if inside(&ui.tabs[idx].path, &path) {
                        if ui.active_tab == Some(idx) {
                            ws.close_stage_menu();
                        }
                        close_tab_at(ui, idx);
                    }
                }
                ui.expanded_folders.retain(|p| !inside(p, &path));
                ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
                ws.reset_tree();
                feedback = Some(delete_done_notice(&path, permanently, self.theme.zh));
            }
            Action::Reveal => {
                if matches!(
                    ws.error,
                    Some(Failure::RevealFailed | Failure::RevealUnavailable)
                ) {
                    ws.error = None;
                }
            }
            Action::List | Action::Folder(_) | Action::Search(_) | Action::Preview(_) => {
                unreachable!()
            }
        }
        if let Some(message) = feedback {
            self.notice(message, cx);
        }
        cx.notify();
    }
}

fn jump_to_line(
    editor: &Entity<EditorState>,
    line: u32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    editor.update(cx, |state, cx| {
        let max_row = state.text().lines_len().saturating_sub(1);
        let row = (line.saturating_sub(1) as usize).min(max_row);
        state.set_cursor_position(Position::new(row as u32, 0), window, cx);
    });
}

pub(super) fn schedule_search(
    this: &mut Workbench,
    index: usize,
    immediate: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ui = &this.panes.files.per_project[index];
    if ui.search_mode != SearchMode::Content {
        return;
    }
    let query = ui
        .search_input
        .as_ref()
        .map(|input| input.read(cx).value().trim().to_owned())
        .unwrap_or_default();
    let ws = this.live_files.projects.entry(index).or_default();
    if query.is_empty() {
        ws.cancel_searches();
        ws.search.clear();
        cx.notify();
        return;
    }
    if query.chars().count() > SEARCH_QUERY_MAX_CHARS || query.len() > SEARCH_QUERY_MAX_BYTES {
        ws.cancel_searches();
        ws.search.query = query;
        ws.search.debounce = None;
        ws.search.status = SearchStatus::Failed(Failure::Large);
        cx.notify();
        return;
    }
    if !immediate
        && ws.search.query == query
        && (matches!(ws.search.status, SearchStatus::Ready { .. }) || ws.searching(&query))
    {
        return;
    }
    ws.cancel_searches();
    ws.search.begin(query.clone());
    if immediate {
        ws.search.debounce = None;
        this.files_request(
            index,
            Action::Search(query.clone()),
            json!({"action": "search", "query": query}),
            cx,
        );
        return;
    }
    let queued = query;
    let task = cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(SEARCH_DEBOUNCE_MS))
            .await;
        _ = this.update(cx, |this, cx| {
            if this.file_project_index() != Some(index)
                || this.panes.files.per_project[index].search_mode != SearchMode::Content
            {
                return;
            }
            let Some(ws) = this.live_files.projects.get_mut(&index) else {
                return;
            };
            if ws.search.query != queued || ws.searching(&queued) {
                return;
            }
            ws.search.debounce = None;
            this.files_request(
                index,
                Action::Search(queued.clone()),
                json!({"action": "search", "query": queued}),
                cx,
            );
        });
    });
    ws.search.debounce = Some(task);
    cx.notify();
}

pub(super) fn trash_name(zh: bool) -> &'static str {
    if cfg!(target_os = "macos") {
        if zh { "废纸篓" } else { "Trash" }
    } else if cfg!(target_os = "windows") {
        if zh { "回收站" } else { "Recycle Bin" }
    } else if zh {
        "回收站"
    } else {
        "Trash"
    }
}

pub(super) fn delete_done_notice(path: &str, permanently: bool, zh: bool) -> String {
    let name = file_name(path);
    if permanently {
        if zh {
            format!("已永久删除 {name}")
        } else {
            format!("Permanently deleted {name}")
        }
    } else if zh {
        format!("已将 {name} 移到{}", trash_name(true))
    } else {
        format!("Moved {name} to {}", trash_name(false))
    }
}

fn local_file_actions_allowed(
    live_active: bool,
    remote_workspace: bool,
    workspace_key: Option<&str>,
) -> bool {
    live_active
        && !remote_workspace
        && workspace_key.is_some_and(|key| !key.is_empty() && !key.starts_with("kettu-host:"))
}

pub(super) fn supports_local_file_actions(this: &Workbench, index: usize) -> bool {
    local_file_actions_allowed(
        this.live.is_some(),
        this.is_remote_workspace(),
        this.panes.projects.get(index).map(|p| p.key.as_str()),
    )
}

pub(super) fn map_delete_failure(permanently: bool, error: Failure) -> Failure {
    match error {
        Failure::Missing | Failure::Disconnected | Failure::Changed | Failure::Dirty => error,
        Failure::Restricted | Failure::Unavailable => {
            if permanently {
                Failure::Restricted
            } else {
                Failure::TrashUnavailable
            }
        }
        _ => {
            if permanently {
                Failure::DeleteFailed
            } else {
                Failure::TrashFailed
            }
        }
    }
}

pub(super) fn map_reveal_failure(error: Failure) -> Failure {
    match error {
        Failure::Missing | Failure::Disconnected => error,
        Failure::Restricted | Failure::Unavailable => Failure::RevealUnavailable,
        _ => Failure::RevealFailed,
    }
}

pub(super) fn request_delete_prepare(
    this: &mut Workbench,
    index: usize,
    path: String,
    permanently: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    if relative_path("", &path).as_deref() != Some(path.as_str()) {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = Some(Failure::Invalid);
        cx.notify();
        return;
    }
    let allow_local = supports_local_file_actions(this, index);
    if !permanently && !allow_local {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.cancel_delete();
        ws.error = Some(Failure::TrashUnavailable);
        this.notice(Failure::TrashUnavailable.message(this.theme), cx);
        cx.notify();
        return;
    }
    let valid_entry = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.tree.as_ref()?.kind(&path))
        .is_some_and(|kind| kind != Kind::External);
    if !valid_entry {
        return;
    }
    let generation = {
        let ui = &mut this.panes.files.per_project[index];
        let ws = this.live_files.projects.entry(index).or_default();
        if ws.busy() {
            return;
        }
        if ws.dirty_under(&path) {
            ws.cancel_delete();
            ws.error = Some(Failure::Dirty);
            cx.notify();
            return;
        }
        ws.error = None;
        ui.tree_edit = None;
        ui.selected_path = Some(path.clone());
        ws.begin_delete_prepare()
    };
    this.files_request(
        index,
        Action::PrepareDelete {
            path: path.clone(),
            permanently,
            generation,
        },
        json!({
            "action": "prepareDelete",
            "path": path,
            "permanently": permanently,
        }),
        cx,
    );
}

pub(super) fn confirm_delete(
    this: &mut Workbench,
    index: usize,
    path: String,
    permanently: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let Some(project) = this
        .sessions
        .get(this.active)
        .and_then(|session| session.workspace_folder())
        .map(str::to_owned)
    else {
        return;
    };
    let allow_local = supports_local_file_actions(this, index);
    if !permanently && !allow_local {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.cancel_delete();
        ws.error = Some(Failure::TrashUnavailable);
        this.notice(Failure::TrashUnavailable.message(this.theme), cx);
        cx.notify();
        return;
    }
    let active_id = this.active;
    let selected_matches =
        this.panes.files.per_project[index].selected_path.as_ref() == Some(&path);
    let nonce = {
        let ws = this.live_files.projects.entry(index).or_default();
        if ws.busy() || !selected_matches {
            ws.cancel_delete();
            cx.notify();
            return;
        }
        if ws.dirty_under(&path) {
            ws.cancel_delete();
            ws.error = Some(Failure::Dirty);
            cx.notify();
            return;
        }
        let Some(nonce) = ws.take_delete_confirm(active_id, &project, &path, permanently) else {
            cx.notify();
            return;
        };
        ws.error = None;
        nonce
    };
    this.files_request(
        index,
        Action::Delete {
            path: path.clone(),
            permanently,
        },
        json!({
            "action": "delete",
            "path": path,
            "nonce": nonce,
            "permanently": permanently,
        }),
        cx,
    );
}

pub(super) fn reveal_in_file_manager(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    if !supports_local_file_actions(this, index) {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = Some(Failure::RevealUnavailable);
        this.notice(Failure::RevealUnavailable.message(this.theme), cx);
        cx.notify();
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let parsed = crate::files_live::parse_root_file_tab_id(&primary, &path);
    if relative_path("", parsed.path).as_deref() != Some(parsed.path) {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = Some(Failure::Invalid);
        this.notice(Failure::Invalid.message(this.theme), cx);
        cx.notify();
        return;
    }
    {
        let ws = this.live_files.projects.entry(index).or_default();
        if !parsed.is_external
            && ws
                .tree
                .as_ref()
                .is_some_and(|tree| tree.kind(parsed.path) == Some(Kind::External))
        {
            ws.error = Some(Failure::Restricted);
            this.notice(Failure::Restricted.message(this.theme), cx);
            cx.notify();
            return;
        }
        if ws.revealing() {
            return;
        }
        if matches!(
            ws.error,
            Some(Failure::RevealFailed | Failure::RevealUnavailable)
        ) {
            ws.error = None;
        }
    }
    let mut payload = json!({ "action": "reveal" });
    actions::attach_root_path(&primary, &path, &mut payload);
    this.files_request(index, Action::Reveal, payload, cx);
}

impl Workspace {
    fn failed(&mut self, action: Action, error: Failure) -> Option<Failure> {
        match action {
            Action::List => {
                self.tree_error = Some(error);
                None
            }
            Action::Folder(path) => {
                self.folder_errors.insert(path, error);
                None
            }
            Action::Read(path) | Action::Preview(path) => {
                self.pending_lines.remove(&path);
                if self.saving(&path) {
                    return None;
                }
                if let Some(Document::Text(doc)) = self.documents.get_mut(&path)
                    && doc.dirty
                {
                    let next_error = if error == Failure::Missing {
                        Failure::Conflict
                    } else {
                        error
                    };
                    if doc.error != Some(Failure::Conflict) {
                        doc.error = Some(next_error);
                    }
                } else {
                    self.documents.insert(path, Document::Failed(error));
                }
                None
            }
            Action::Probe(path) => {
                if self.saving(&path) {
                    return None;
                }
                let baseline = match self.documents.get(&path) {
                    Some(Document::Text(doc)) if doc.dirty => doc.version.clone(),
                    _ => return None,
                };
                self.conflicts
                    .entry(path.clone())
                    .or_default()
                    .apply_probe(baseline.as_deref(), Err(error));
                if let Some(Document::Text(doc)) = self.documents.get_mut(&path)
                    && doc.dirty
                {
                    let status = evaluate_probe(doc.version.as_deref(), Err(error));
                    doc.disk_status = status;
                    if error == Failure::Missing || doc.error == Some(Failure::Conflict) {
                        doc.error = Some(Failure::Conflict);
                    }
                }
                None
            }
            Action::Search(query) => {
                if self.search.query == query {
                    self.search.status = SearchStatus::Failed(error);
                }
                None
            }
            Action::Write { path, .. } => {
                if let Some(conflict) = self.conflicts.get_mut(&path) {
                    conflict.kept_version = None;
                }
                if let Some(Document::Text(doc)) = self.documents.get_mut(&path) {
                    doc.error = Some(error);
                    if error == Failure::Conflict {
                        doc.disk_status = Some(DiskStatus::Probing);
                    }
                }
                if error == Failure::Conflict {
                    self.queue_probe(&path);
                }
                if self.closing_after_save.remove(&path) {
                    self.operations.unsaved_close.enqueue_batch(vec![path]);
                }
                None
            }
            Action::Create { .. } | Action::Rename { .. } if error == Failure::Conflict => {
                self.error = Some(Failure::Taken);
                None
            }
            Action::PrepareDelete { permanently, .. } => {
                let mapped = map_delete_failure(permanently, error);
                self.cancel_delete();
                self.error = Some(mapped);
                Some(mapped)
            }
            Action::Delete { permanently, .. } => {
                let mapped = map_delete_failure(permanently, error);
                if error == Failure::Missing {
                    self.refresh = true;
                }
                self.cancel_delete();
                self.error = Some(mapped);
                Some(mapped)
            }
            Action::Reveal => {
                let mapped = map_reveal_failure(error);
                self.error = Some(mapped);
                Some(mapped)
            }
            _ => {
                self.error = Some(error);
                None
            }
        }
    }
}

struct TextSource {
    text: String,
    size: u64,
    version: Option<String>,
    redacted: bool,
}

fn install_text_document(
    ws: &mut Workspace,
    index: usize,
    path: String,
    wrap: bool,
    source: TextSource,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<(Entity<EditorState>, u32)> {
    let saving = ws.saving(&path);
    let redacted = source.redacted;
    let incoming_version = source.version.filter(|_| !redacted);
    if let Some(Document::Text(existing)) = ws.documents.get_mut(&path) {
        if saving {
            return None;
        }
        if existing.dirty {
            if existing.version.as_deref() != incoming_version.as_deref() {
                existing.error = Some(Failure::Conflict);
                existing.disk_status = Some(match incoming_version {
                    Some(disk_version) if !redacted => DiskStatus::Changed {
                        disk_version,
                        size: source.size,
                    },
                    _ => DiskStatus::ReadOnly { redacted },
                });
            }
            ws.pending_lines.remove(&path);
            return None;
        }
        if existing.version.is_some()
            && existing.version == incoming_version
            && existing.baseline.as_ref() == source.text.as_str()
            && existing.redacted == redacted
        {
            existing.size = source.size;
            existing.error = None;
            return ws
                .pending_lines
                .remove(&path)
                .map(|line| (existing.editor.clone(), line));
        }
    }
    let doc = make_editor(
        index,
        &path,
        wrap,
        TextSource {
            text: source.text,
            size: source.size,
            version: incoming_version,
            redacted,
        },
        window,
        cx,
    );
    let jump = if let Document::Text(ref text_doc) = doc {
        ws.pending_lines
            .remove(&path)
            .map(|line| (text_doc.editor.clone(), line))
    } else {
        None
    };
    ws.documents.insert(path, doc);
    jump
}

fn install_non_text_document(ws: &mut Workspace, path: String, doc: Document) {
    ws.pending_lines.remove(&path);
    if ws.saving(&path) {
        return;
    }
    if let Some(Document::Text(existing)) = ws.documents.get_mut(&path)
        && existing.dirty
    {
        let (next_error, next_status) = match doc {
            Document::Failed(Failure::Missing) => (Failure::Conflict, Some(DiskStatus::Missing)),
            Document::Failed(error) => (error, Some(DiskStatus::ProbeFailed(error))),
            _ => (Failure::Conflict, Some(DiskStatus::NonText)),
        };
        if existing.error != Some(Failure::Conflict) {
            existing.error = Some(next_error);
        }
        if let Some(status) = next_status {
            existing.disk_status = Some(status);
        }
        return;
    }
    ws.documents.insert(path, doc);
}

fn make_editor(
    index: usize,
    path: &str,
    wrap: bool,
    source: TextSource,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Document {
    let baseline: SharedString = source.text.into();
    let editor = cx.new(|cx| {
        EditorState::new(window, cx)
            .language(infer_language(path))
            .soft_wrap(wrap)
            .default_value(baseline.clone())
    });
    let subscription = cx.subscribe(&editor, move |this, editor, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        // A move preserves the editor but changes the key of its document.
        let Some((path, text)) = ws.documents.iter_mut().find_map(|(path, doc)| match doc {
            Document::Text(text) if text.editor.entity_id() == editor.entity_id() => {
                Some((path, text))
            }
            _ => None,
        }) else {
            return;
        };
        if text.version.is_none() {
            return;
        }
        let rope = editor.read(cx).text();
        text.preview_edits.take();
        text.dirty = rope.len() != text.baseline.len() || editor.read(cx).value() != text.baseline;
        if !text.dirty {
            text.disk_status = None;
            if text.error == Some(Failure::Conflict) {
                text.error = None;
            }
        }
        if text.dirty
            && let Some(tab) = this.panes.files.per_project[index]
                .tabs
                .iter_mut()
                .find(|t| t.path == *path)
        {
            tab.preview = false;
        }
        cx.notify();
    });
    let redacted = source.redacted;
    Document::Text(Text {
        editor,
        _subscription: subscription,
        version: source.version.filter(|_| !redacted),
        baseline,
        preview_edits: Default::default(),
        size: source.size,
        dirty: false,
        redacted,
        error: None,
        disk_status: None,
    })
}

fn workspace_unavailable(this: &Workbench, index: usize) -> Option<(&'static str, bool)> {
    let t = this.theme;
    let live = this.live.as_ref()?;
    if let Some(error) = live.error.as_deref() {
        return Some((crate::host::live::label(error, t), false));
    }
    let session = this.sessions.get(this.active)?;
    if session.project.is_empty() {
        return Some((
            t.tr(
                "Choose a project to see its files.",
                "选择一个项目以查看文件。",
            ),
            false,
        ));
    }
    if this.host.as_ref().is_some_and(|host| host.disconnected()) {
        return Some((Failure::Disconnected.message(t), false));
    }
    if !this.services_ready() {
        return Some((
            t.tr(
                "Waiting for the local file service…",
                "正在等待本机文件服务连接…",
            ),
            false,
        ));
    }
    let Some(workspace) = session.workspace_folder() else {
        if let Some(wt) = session.worktree.as_ref() {
            if wt.path.is_empty() || wt.branch.is_empty() {
                return Some((
                    t.tr(
                        "This session's worktree metadata is unreadable.",
                        "此会话的工作树信息已损坏，无法访问文件。",
                    ),
                    false,
                ));
            }
            let msg = match wt.state.as_str() {
                "creating" => t.tr(
                    "Preparing worktree… Files will appear when ready.",
                    "正在准备工作树，就绪后显示文件。",
                ),
                "setup" => t.tr(
                    "Running worktree setup… Files will appear when ready.",
                    "正在初始化工作树，就绪后显示文件。",
                ),
                "setup-failed" => t.tr(
                    "Worktree setup failed. Open Worktree info to retry or skip.",
                    "工作树初始化失败，请打开工作树信息重试或跳过。",
                ),
                "missing" | "removed" | "gone" => t.tr(
                    "This session's worktree is no longer available.",
                    "此会话的工作树已不存在，无法查看文件。",
                ),
                _ => t.tr(
                    "This session's worktree is unavailable.",
                    "此会话的工作树当前不可用。",
                ),
            };
            return Some((msg, true));
        }
        return Some((
            t.tr("This project is unavailable.", "此项目当前不可用。"),
            false,
        ));
    };
    if !live
        .projects
        .iter()
        .any(|p| p.path == session.project && !p.missing)
        || this
            .panes
            .projects
            .get(index)
            .is_none_or(|p| p.key != workspace)
    {
        return Some((
            t.tr("This project is unavailable.", "此项目当前不可用。"),
            false,
        ));
    }
    None
}

pub(super) fn prepare(
    this: &mut Workbench,
    index: usize,
    wide: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let t = this.theme;
    if let Some((label, show_worktree)) = workspace_unavailable(this, index) {
        return Some(
            col()
                .size_full()
                .justify_center()
                .items_center()
                .gap(px(8.))
                .px(px(16.))
                .child(icon("Folder01Icon", 22., t.c("text-disabled")))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(label),
                )
                .when(show_worktree, |d| {
                    d.child(
                        pane_btn(
                            "live-files-worktree-info",
                            Some("GitForkIcon"),
                            t.tr("Worktree info", "工作树信息"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_live_worktree_info(window, cx);
                        })),
                    )
                })
                .into_any_element(),
        );
    }
    let workspace = this
        .sessions
        .get(this.active)
        .and_then(|session| session.workspace_folder())?
        .to_owned();
    inputs(this, index, window, cx);
    let watch_stale = {
        let sessions = &this.sessions;
        this.live_files.projects.get(&index).is_some_and(|ws| {
            ws.tree.is_some()
                && ws.watch_session_stale(|id| {
                    sessions.get(id).and_then(|s| s.workspace_folder()) == Some(workspace.as_str())
                })
        })
    };
    let allow_local = supports_local_file_actions(this, index);
    let active_id = this.active;
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if !wide && ws.wide != Some(false) && !ui.tabs.is_empty() {
        ui.rail_open = false;
    }
    ws.wide = Some(wide);
    let selected_path = ui.selected_path.as_deref();
    let stale_confirm = matches!(
        &ws.confirm,
        Some(Confirm::Delete {
            id,
            project,
            path,
            permanently,
            ..
        }) if *id != active_id
            || *project != workspace
            || selected_path != Some(path.as_str())
            || (!*permanently && !allow_local)
    );
    let stale_prepare = ws.pending.values().any(|p| {
        matches!(
            &p.action,
            Action::PrepareDelete {
                path,
                permanently,
                ..
            } if p.id != active_id
                || p.project != workspace
                || selected_path != Some(path.as_str())
                || (!*permanently && !allow_local)
        )
    });
    if stale_confirm || stale_prepare {
        ws.cancel_delete();
    }
    let listing = ws
        .pending
        .values()
        .any(|p| matches!(p.action, Action::List));
    if (ws.refresh || watch_stale) && !listing && !ws.busy() {
        ws.reset_tree();
    }
    let load = ws.tree.is_none() && ws.tree_error.is_none() && !listing;
    let load_roots = !ws.multi_root.loaded;
    let load_changes = ws.tree.is_some()
        && !ws.changes_loaded
        && !ws
            .ext_pending
            .values()
            .any(|p| matches!(p.action, crate::files_live::ExtendedAction::Changes));
    let load_agent_folder = ws.agent_folder.is_none()
        && !ws
            .ext_pending
            .values()
            .any(|p| matches!(p.action, crate::files_live::ExtendedAction::AgentFolder));
    let mut secondary_root_loads = Vec::new();
    let mut secondary_folder_loads = Vec::new();
    if ws.multi_root.is_multi() {
        for root in &ws.multi_root.roots {
            if root.is_primary || !ws.multi_root.is_root_expanded(&root.path) {
                continue;
            }
            if !ws.multi_root.secondary_trees.contains_key(&root.path)
                && !ws.multi_root.secondary_errors.contains_key(&root.path)
            {
                secondary_root_loads.push(root.path.clone());
            } else if let Some(sec_tree) = ws.multi_root.secondary_trees.get(&root.path)
                && let Some(sec_expanded) = ws.multi_root.secondary_expanded.get(&root.path)
            {
                let sec_errs = ws.multi_root.secondary_folder_errors.get(&root.path);
                for folder in sec_expanded {
                    let needs = sec_tree.partial_folders.contains(folder)
                        || (ui.show_ignored && sec_tree.lazy.contains(folder));
                    if needs
                        && !sec_tree.children.contains_key(folder)
                        && !sec_errs.is_some_and(|e| e.contains_key(folder))
                    {
                        secondary_folder_loads.push((root.path.clone(), folder.clone()));
                    }
                }
            }
        }
    }
    let load_diff = ui.active_tab.and_then(|i| ui.tabs.get(i)).and_then(|tab| {
        if tab.view_mode != DocViewMode::Diff || ws.diffs.contains_key(&tab.path) {
            return None;
        }
        let old_path = ws
            .changes
            .get(&tab.path)
            .and_then(|c| c.old_path.as_deref())
            .map(str::to_owned);
        Some((tab.path.clone(), old_path))
    });
    let read = ui.active_tab.and_then(|i| ui.tabs.get(i)).and_then(|tab| {
        if ws.reading(&tab.path) || ws.saving(&tab.path) {
            return None;
        }
        let missing = !ws.documents.contains_key(&tab.path);
        let stale = ws.stale_docs.contains(&tab.path)
            && !ws.documents.get(&tab.path).is_some_and(Document::dirty);
        (missing || stale).then(|| tab.path.clone())
    });
    let probe = ui.active_tab.and_then(|i| ui.tabs.get(i)).and_then(|tab| {
        if ws.probing(&tab.path) || ws.saving(&tab.path) {
            return None;
        }
        let dirty = ws.documents.get(&tab.path).is_some_and(Document::dirty);
        (dirty && ws.stale_probes.contains(&tab.path)).then(|| tab.path.clone())
    });
    let mut folders = Vec::new();
    if let Some(tree) = &ws.tree {
        for path in &ui.expanded_folders {
            let needs_load = tree.partial_folders.contains(path)
                || (ui.show_ignored && tree.lazy.contains(path));
            if needs_load
                && !tree.children.contains_key(path)
                && !ws.folder_errors.contains_key(path)
                && !ws
                    .pending
                    .values()
                    .any(|p| matches!(&p.action, Action::Folder(f) if f == path))
            {
                folders.push(path.clone());
            }
        }
    }
    if load {
        this.files_request(index, Action::List, json!({"action":"list"}), cx);
    }
    if load_roots {
        actions::request_workspace_roots(this, index, cx);
    }
    for sec_root in secondary_root_loads {
        actions::request_secondary_root_list(this, index, sec_root, cx);
    }
    for (sec_root, sec_folder) in secondary_folder_loads {
        actions::request_secondary_root_folder(this, index, sec_root, sec_folder, cx);
    }
    if load_changes {
        actions::request_changes(this, index, cx);
    }
    if load_agent_folder {
        actions::request_agent_folder(this, index, cx);
    }
    if let Some((diff_path, old_path)) = load_diff {
        actions::request_diff(this, index, diff_path, old_path, None, cx);
    }
    if let Some(path) = read {
        let is_agent = this
            .live_files
            .projects
            .get(&index)
            .is_some_and(|ws| ws.agent_tabs.contains(&path));
        if let Some(ws) = this.live_files.projects.get_mut(&index) {
            ws.take_stale_doc(&path);
        }
        if is_agent {
            actions::request_read_agent_file(this, index, path, cx);
        } else {
            let parsed = crate::files_live::parse_root_file_tab_id(&workspace, &path);
            if !parsed.is_external && crate::links::local::parse_outside_target(&path).is_some() {
                actions::request_media_open(this, index, path, cx);
            } else if is_media_preview_path(parsed.path) {
                let mut payload = json!({"action":"preview","editor":true});
                actions::attach_root_path(&workspace, &path, &mut payload);
                this.files_request(index, Action::Preview(path), payload, cx);
            } else {
                let mut payload = json!({"action":"read","editor":true});
                actions::attach_root_path(&workspace, &path, &mut payload);
                this.files_request(index, Action::Read(path), payload, cx);
            }
        }
    }
    if let Some(path) = probe {
        if let Some(ws) = this.live_files.projects.get_mut(&index) {
            ws.take_stale_probe(&path);
            if let Some(Document::Text(text)) = ws.documents.get_mut(&path)
                && text.dirty
            {
                text.disk_status = Some(DiskStatus::Probing);
            }
        }
        let mut payload = json!({"action":"probe","editor":true});
        actions::attach_root_path(&workspace, &path, &mut payload);
        this.files_request(index, Action::Probe(path), payload, cx);
    }
    for path in folders {
        this.files_request(
            index,
            Action::Folder(path.clone()),
            json!({"action":"folder","path":path}),
            cx,
        );
    }
    None
}

pub(super) fn inputs(
    this: &mut Workbench,
    index: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let ui = &mut this.panes.files.per_project[index];
    ui.tree_focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
    if ui.search_input.is_some() {
        return;
    }
    let t = this.theme;
    let placeholder = if ui.search_mode == SearchMode::Content {
        t.tr("Search in files…", "在文件内容中搜索…")
    } else {
        t.tr("Filter files…", "筛选文件名…")
    };
    let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    let draft =
        cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Enter a name…", "输入名称…")));
    ui.subscriptions.push(cx.subscribe_in(
        &search,
        window,
        move |this, state, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                if this.file_project_index() != Some(index) {
                    cx.notify();
                    return;
                }
                let raw = state.read(cx).value().to_string();
                let ui = &mut this.panes.files.per_project[index];
                ui.tree_anchor = None;
                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                    ws.operations.selection.clear();
                }
                if ui.search_mode == SearchMode::File
                    && let Some(stripped) = raw.strip_prefix('?')
                {
                    ui.search_mode = SearchMode::Content;
                    let next = stripped.to_owned();
                    let pl = this.theme.tr("Search in files…", "在文件内容中搜索…");
                    state.update(cx, |s, cx| {
                        s.set_value(next, window, cx);
                        s.set_placeholder(pl, window, cx);
                    });
                }
                if this.panes.files.per_project[index].search_mode == SearchMode::Content {
                    schedule_search(this, index, false, cx);
                } else {
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.filter_cursor = 0;
                    }
                    cx.notify();
                }
            } else if matches!(event, InputEvent::PressEnter { .. })
                && !state.read(cx).is_composing()
                && this.file_project_index() == Some(index)
            {
                let mode = this.panes.files.per_project[index].search_mode;
                match mode {
                    SearchMode::File => {
                        let query = state.read(cx).value().trim().to_lowercase();
                        if query.is_empty() {
                            return;
                        }
                        if let Some(ws) = this.live_files.projects.get(&index)
                            && let Some(tree) = &ws.tree
                        {
                            let ui = &this.panes.files.per_project[index];
                            let (ranked, _) =
                                tree.filter_ranked(&query, ui.show_ignored, LIVE_FILTER_LIMIT);
                            let picked = ranked
                                .get(ws.filter_cursor.min(ranked.len().saturating_sub(1)))
                                .map(|file| file.path.clone());
                            if let Some(path) = picked {
                                this.open_live_file(&path, false, cx);
                            }
                        }
                    }
                    SearchMode::Content => {
                        let trimmed = state.read(cx).value().trim().to_owned();
                        if trimmed.is_empty() {
                            return;
                        }
                        let picked = this
                            .live_files
                            .projects
                            .get(&index)
                            .filter(|ws| ws.search.query == trimmed)
                            .and_then(|ws| ws.search.current_hit());
                        if let Some((_, path, line)) = picked {
                            this.open_live_file_at_line(&path, line, false, window, cx);
                        } else {
                            schedule_search(this, index, true, cx);
                        }
                    }
                }
            }
        },
    ));
    ui.subscriptions.push(
        cx.subscribe(&draft, move |this, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing() {
                commit(this, index, cx);
            }
        }),
    );
    ui.search_input = Some(search);
    ui.draft_input = Some(draft);
}

pub(super) fn close_tab(
    this: &mut Workbench,
    index: usize,
    idx: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> bool {
    let path = {
        let ui = &this.panes.files.per_project[index];
        let Some(tab) = ui.tabs.get(idx) else {
            return false;
        };
        tab.path.clone()
    };
    let (saving, dirty, can_auto_save) = {
        let ws = this.live_files.projects.entry(index).or_default();
        if this.panes.files.per_project[index].active_tab == Some(idx) {
            ws.close_stage_menu();
        }
        let saving = ws.saving(&path);
        let dirty = ws.dirty_under(&path);
        let can_auto_save = dirty
            && !saving
            && !ws.busy()
            && !ws.agent_tabs.contains(&path)
            && ws
                .conflicts
                .get(&path)
                .is_none_or(crate::files_live::ConflictState::can_auto_save)
            && matches!(
                ws.documents.get(&path),
                Some(Document::Text(t))
                    if t.dirty
                        && t.version.is_some()
                        && !t.redacted
                        && t.error != Some(Failure::Conflict)
                        && t.disk_status.is_none()
                        && !t.editor.read(cx).is_composing()
            );
        (saving, dirty, can_auto_save)
    };
    if saving {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.closing_after_save.insert(path);
        cx.notify();
        return true;
    }
    if can_auto_save {
        // Match upstream file-tabbar: auto-save clean non-conflicted edits on close without an extra prompt.
        let ws = this.live_files.projects.entry(index).or_default();
        ws.closing_after_save.insert(path.clone());
        save(this, index, &path, cx);
        cx.notify();
        return true;
    }
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if dirty {
        ui.active_tab = Some(idx);
        ui.selected_path = Some(path.clone());
        if ws.wide == Some(false) {
            ui.rail_open = false;
        }
        ws.confirm = None;
        ws.operations.unsaved_close.enqueue_batch(vec![path]);
    } else {
        ws.forget(&path);
        let active = ui.active_tab == Some(idx);
        close_tab_at(ui, idx);
        if active {
            ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
            this.focus.focus(window, cx);
        }
        if ui.tabs.is_empty() {
            ui.rail_open = true;
        }
    }
    cx.notify();
    true
}

pub(super) fn commit(this: &mut Workbench, index: usize, cx: &mut Context<Workbench>) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ui = &this.panes.files.per_project[index];
    let (Some(edit), Some(draft)) = (&ui.tree_edit, &ui.draft_input) else {
        return;
    };
    let input = draft.read(cx);
    if input.is_composing() {
        return;
    }
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy() {
        return;
    }
    let parent = match edit {
        TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder } => folder.as_str(),
        TreeEditKind::Rename { path } => parent_folder(path),
    };
    let typed = input.value();
    let typed = typed.as_str();
    if typed.trim().is_empty() || typed.starts_with(['/', '\\']) || typed.starts_with("./") {
        ws.error = Some(Failure::Invalid);
        cx.notify();
        return;
    }
    let name = if parent.is_empty() {
        typed.to_owned()
    } else {
        format!("{parent}/{typed}")
    };
    let Some(path) = relative_path("", &name) else {
        ws.error = Some(Failure::Invalid);
        cx.notify();
        return;
    };
    ws.error = None;
    match edit {
        TreeEditKind::Rename { path: from } => {
            if ws.saving_under(from) || ws.saving_under(&path) {
                ws.error = Some(Failure::Dirty);
                cx.notify();
                return;
            }
            this.files_request(
                index,
                Action::Rename {
                    from: from.clone(),
                    to: path.clone(),
                },
                json!({"action":"rename","from":from,"to":path}),
                cx,
            );
        }
        _ => {
            let folder = matches!(edit, TreeEditKind::NewFolder { .. });
            let kind = if folder { "folder" } else { "file" };
            this.files_request(
                index,
                Action::Create {
                    path: path.clone(),
                    folder,
                },
                json!({"action":"create","path":path,"kind":kind}),
                cx,
            );
        }
    }
}

fn save(this: &mut Workbench, index: usize, path: &str, cx: &mut Context<Workbench>) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    if ws.busy() {
        return;
    }
    if ws.conflicts.get(path).is_some_and(|c| c.changed_on_disk) {
        return;
    }
    let kept_version = ws.conflicts.get(path).and_then(|c| c.kept_version.clone());
    let Some(Document::Text(text)) = ws.documents.get_mut(path) else {
        return;
    };
    let Some(version) = kept_version.or_else(|| text.version.clone()) else {
        return;
    };
    if !text.dirty
        || text.editor.read(cx).is_composing()
        || text.error == Some(Failure::Conflict)
        || text.disk_status.is_some()
    {
        return;
    }
    let sent = text.editor.read(cx).value();
    // Honor fileReadLimit: 10 MB for HTML files, 1 MB for other text files.
    let limit = file_read_limit(path) as usize;
    if sent.len() > limit {
        text.error = Some(Failure::Large);
        cx.notify();
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut data = json!({"action":"write","editor":true,"version":version,"text":&*sent});
    actions::attach_root_path(&primary, path, &mut data);
    ws.confirm = None;
    this.files_request(
        index,
        Action::Write {
            path: path.into(),
            sent,
        },
        data,
        cx,
    );
}

pub(super) fn retry_probe(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    if ws.saving(path) || ws.probing(path) {
        return;
    }
    if let Some(Document::Text(text)) = ws.documents.get_mut(path)
        && text.dirty
    {
        text.disk_status = Some(DiskStatus::Probing);
        ws.queue_probe(path);
        cx.notify();
    }
}

#[derive(Clone, Copy)]
struct ReferenceTargetCheck<'a> {
    live_active: bool,
    on_chat: bool,
    blocked_overlay: bool,
    same_project_index: bool,
    archived: bool,
    project_available: bool,
    workspace_folder: Option<&'a str>,
    pane_project_key: Option<&'a str>,
}

fn validate_live_reference_target(check: ReferenceTargetCheck<'_>) -> Option<String> {
    if !check.live_active
        || !check.on_chat
        || check.blocked_overlay
        || !check.same_project_index
        || check.archived
        || !check.project_available
    {
        return None;
    }
    let workspace = check.workspace_folder?;
    if workspace.trim() != workspace || check.pane_project_key != Some(workspace) {
        return None;
    }
    Some(workspace.to_owned())
}

pub(super) fn can_reference_in_chat(this: &Workbench, index: usize) -> Option<(usize, String)> {
    let session_ix = this.active;
    let session = this.sessions.get(session_ix)?;
    let project_available = this.live.as_ref().is_some_and(|live| {
        live.error.is_none()
            && live
                .projects
                .iter()
                .any(|p| !p.missing && p.path == session.project)
    });
    let workspace = validate_live_reference_target(ReferenceTargetCheck {
        live_active: this.live.is_some(),
        on_chat: this.page == crate::Page::Chat,
        blocked_overlay: this.onboarding.is_some() || this.overlay.is_some(),
        same_project_index: this.file_project_index() == Some(index),
        archived: session.archived,
        project_available,
        workspace_folder: session.workspace_folder(),
        pane_project_key: this.panes.projects.get(index).map(|p| p.key.as_str()),
    })?;
    Some((session_ix, workspace))
}

pub(super) fn active_editor_line_range(
    editor: &Entity<EditorState>,
    cx: &gpui::App,
) -> Option<(u32, u32)> {
    let state = editor.read(cx);
    let rope = state.text();
    let len = rope.len();
    let range = state.selected_range();
    let start = range.start.min(len);
    let end = range.end.min(len);
    let (lo, hi) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let start_pos = rope.offset_to_position(lo);
    let end_pos = rope.offset_to_position(hi);
    crate::composer::mentions::editor_line_range(
        lo != hi,
        start_pos.line,
        end_pos.line,
        end_pos.character,
    )
}

pub(super) fn reference_in_chat(
    this: &mut Workbench,
    index: usize,
    request: crate::composer::mentions::FileMentionRequest<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> bool {
    let Some((session_ix, workspace)) = can_reference_in_chat(this, index) else {
        return false;
    };
    if session_ix != request.session || workspace != request.workspace {
        return false;
    }
    let Some(clean) = relative_path(&workspace, request.path) else {
        return false;
    };
    if clean != request.path {
        return false;
    }
    let tree_kind = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.tree.as_ref())
        .and_then(|tree| tree.kind(&clean));
    if request.folder {
        if tree_kind != Some(Kind::Folder) {
            return false;
        }
    } else if matches!(tree_kind, Some(Kind::Folder | Kind::External)) {
        return false;
    }
    this.insert_live_file_mention(
        crate::composer::mentions::FileMentionRequest {
            session: session_ix,
            workspace: &workspace,
            path: &clean,
            folder: request.folder,
            lines: request.lines,
        },
        window,
        cx,
    )
}

#[cfg(test)]
mod reference_tests {
    use super::{
        Action, Confirm, Failure, FileLinkAction, ReferenceTargetCheck, Workspace,
        delete_done_notice, local_file_actions_allowed, map_delete_failure, map_reveal_failure,
        thread_file_path, validate_live_reference_target,
    };
    use crate::links::local::resolve_link_scope;

    #[test]
    fn thread_file_actions_keep_host_paths_scoped_and_copy_native_paths() {
        let workspace = r"C:\repo";
        for (link, host, clipboard) in [
            ("src/main.rs:8:2", "src/main.rs", r"C:\repo\src\main.rs"),
            (
                "file:///C:/repo/My%20File.md#L7",
                "My File.md",
                r"C:\repo\My File.md",
            ),
            (
                "C:/agent/plan.md#L2",
                "C:/agent/plan.md",
                r"C:\agent\plan.md",
            ),
            ("D:/notes.md:3", "D:/notes.md", r"D:\notes.md"),
        ] {
            let target = resolve_link_scope(link, workspace, Some("C:/agent"));
            for action in [FileLinkAction::Open, FileLinkAction::Reveal] {
                assert_eq!(
                    thread_file_path(workspace, target.clone(), action).unwrap(),
                    host
                );
            }
            assert_eq!(
                thread_file_path(workspace, target, FileLinkAction::CopyPath).unwrap(),
                clipboard
            );
        }
        let remote = "kettu-host:0123456789abcdef0123456789abcdef:/home/repo";
        let target = resolve_link_scope("src/main.rs:5", remote, None);
        assert_eq!(
            thread_file_path(remote, target, FileLinkAction::CopyPath).unwrap(),
            "/home/repo/src/main.rs"
        );
        let blocked = resolve_link_scope("../escape.md", workspace, None);
        assert!(thread_file_path(workspace, blocked, FileLinkAction::Open).is_err());
    }

    #[test]
    fn local_file_actions_are_disabled_for_remote_workspaces() {
        assert!(local_file_actions_allowed(true, false, Some("/repo")));
        assert!(!local_file_actions_allowed(true, true, Some("/repo")));
        assert!(!local_file_actions_allowed(false, false, Some("/repo")));
        assert!(!local_file_actions_allowed(
            true,
            false,
            Some("kettu-host:abc:/repo")
        ));
        assert!(!local_file_actions_allowed(true, false, Some("")));
        assert!(!local_file_actions_allowed(true, false, None));
    }

    #[test]
    fn trash_and_reveal_failures_report_explicit_errors_without_escalating_delete() {
        assert_eq!(
            map_delete_failure(false, Failure::Restricted),
            Failure::TrashUnavailable
        );
        assert_eq!(
            map_delete_failure(false, Failure::Unavailable),
            Failure::TrashUnavailable
        );
        assert_eq!(
            map_delete_failure(false, Failure::Failed),
            Failure::TrashFailed
        );
        assert_eq!(
            map_delete_failure(true, Failure::Restricted),
            Failure::Restricted
        );
        assert_eq!(
            map_delete_failure(true, Failure::Failed),
            Failure::DeleteFailed
        );
        assert_eq!(
            map_reveal_failure(Failure::Restricted),
            Failure::RevealUnavailable
        );
        assert_eq!(map_reveal_failure(Failure::Failed), Failure::RevealFailed);
        assert_eq!(map_reveal_failure(Failure::Missing), Failure::Missing);

        // Failing a trash delete never installs a permanent-delete confirmation.
        let mut ws = Workspace::default();
        let delete_gen = ws.begin_delete_prepare();
        ws.confirm = Some(Confirm::Delete {
            id: 0,
            project: "/repo".into(),
            path: "a.rs".into(),
            nonce: "n1".into(),
            permanently: false,
            generation: delete_gen,
        });
        let notified = ws.failed(
            Action::Delete {
                path: "a.rs".into(),
                permanently: false,
            },
            Failure::Unavailable,
        );
        assert_eq!(notified, Some(Failure::TrashUnavailable));
        assert_eq!(ws.error, Some(Failure::TrashUnavailable));
        assert!(ws.confirm.is_none());

        assert!(delete_done_notice("src/a.rs", true, false).contains("Permanently deleted a.rs"));
        assert!(delete_done_notice("src/a.rs", true, true).contains("已永久删除 a.rs"));
        assert!(delete_done_notice("src/a.rs", false, false).contains("Moved a.rs to"));
        assert!(delete_done_notice("src/a.rs", false, true).contains("已将 a.rs 移到"));
    }

    #[test]
    fn reference_target_requires_matching_active_session_and_workspace_folder() {
        let base = ReferenceTargetCheck {
            live_active: true,
            on_chat: true,
            blocked_overlay: false,
            same_project_index: true,
            archived: false,
            project_available: true,
            workspace_folder: Some("/repo/wt-a"),
            pane_project_key: Some("/repo/wt-a"),
        };
        assert_eq!(
            validate_live_reference_target(base).as_deref(),
            Some("/repo/wt-a")
        );
        // Switched worktree, unready worktree, archived session, or non-live mode fail closed.
        assert!(
            validate_live_reference_target(ReferenceTargetCheck {
                workspace_folder: Some("/repo/wt-b"),
                ..base
            })
            .is_none()
        );
        assert!(
            validate_live_reference_target(ReferenceTargetCheck {
                workspace_folder: None,
                ..base
            })
            .is_none()
        );
        assert!(
            validate_live_reference_target(ReferenceTargetCheck {
                archived: true,
                ..base
            })
            .is_none()
        );
        assert!(
            validate_live_reference_target(ReferenceTargetCheck {
                live_active: false,
                ..base
            })
            .is_none()
        );
    }
}
