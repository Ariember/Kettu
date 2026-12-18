//! Live mode shares the native tab strip and split pane but never reads demo data.
mod view;

pub(super) use view::{rail, stage};

use super::*;
use crate::files_live::{
    Action, Confirm, Content, Copied, DecodedPreview, Document, Failure, FileClipboard, Kind,
    Pending, Saved, SearchStatus, Text, Tree, Workspace, decode_preview, inside,
    is_media_preview_path, parse_search, relative_path,
};
use gpui_component::input::{Position, RopeExt as _};
use serde_json::{Value, json};
use std::{rc::Rc, time::Duration};

const SEARCH_DEBOUNCE_MS: u64 = 220;
const SEARCH_QUERY_MAX_CHARS: usize = 256;
const SEARCH_QUERY_MAX_BYTES: usize = 512;

impl Workbench {
    pub(crate) fn open_live_file(&mut self, path: &str, pin: bool, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        let root = &session.project;
        if !self
            .live
            .as_ref()
            .is_some_and(|live| live.projects.iter().any(|p| p.path == *root && !p.missing))
        {
            return false;
        }
        let Some(path) = relative_path(root, path) else {
            self.notice(Failure::Invalid.message(self.theme), cx);
            return false;
        };
        let index = self.panes.ensure_project(root);
        let ws = self.live_files.projects.entry(index).or_default();
        let ui = &mut self.panes.files.per_project[index];
        ws.confirm = None;
        ui.tree_edit = None;
        if ws.tree.as_ref().and_then(|tree| tree.kind(&path)) == Some(Kind::Folder) {
            ui.rail_open = true;
            ui.expanded_folders.extend(ancestor_folders(&path));
            ui.expanded_folders.insert(path.clone());
            ui.selected_path = Some(path);
        } else {
            select_tab(ui, &path, pin, false);
            if ws.wide == Some(false) {
                ui.rail_open = false;
            }
            // Replacing a single-click preview retires its outstanding read.
            ws.documents
                .retain(|path, _| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.pending_lines
                .retain(|path, _| ui.tabs.iter().any(|tab| tab.path == *path));
            ws.pending.retain(|_, p| {
                !matches!(
                    &p.action,
                    Action::Read(path) | Action::Preview(path)
                    if !ui.tabs.iter().any(|tab| tab.path == *path)
                )
            });
        }
        self.show_pane(Some(Pane::Files), cx);
        cx.notify();
        true
    }

    pub(super) fn open_live_file_at_line(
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
        let root = session.project.clone();
        let Some(rel) = relative_path(&root, path) else {
            return false;
        };
        let index = self.panes.ensure_project(&root);
        let ui = &mut self.panes.files.per_project[index];
        if is_markdown_path(&rel)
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

    fn files_request(
        &mut self,
        index: usize,
        action: Action,
        mut data: Value,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let project = self.sessions[id].project.clone();
        if project != self.panes.projects[index].key || self.live.is_none() {
            return;
        }
        data["project"] = json!(project);
        let token = self.send_service("files", id, data, cx);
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
        } else {
            ws.failed(action, Failure::Disconnected);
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
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if token == 0 {
            if let Ok(value) = result
                && value["event"] == "changed"
                && value["project"].as_str() == Some(session.project.as_str())
                && let Some(index) = self
                    .panes
                    .projects
                    .iter()
                    .position(|p| p.key == session.project)
                && let Some(ws) = self.live_files.projects.get_mut(&index)
            {
                ws.refresh = true;
                if matches!(ws.confirm, Some(Confirm::Delete { .. })) {
                    ws.confirm = None;
                    ws.error = Some(Failure::Changed);
                }
                cx.notify();
            }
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
        if pending.project != session.project || pending.project != self.panes.projects[index].key {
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
            let task = cx
                .background_executor()
                .spawn(async move { result.and_then(|data| Tree::parse(data, folder.as_deref())) });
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
                    if this.sessions.get(id).is_none_or(|s| s.project != project) {
                        ws.refresh = true;
                    } else {
                        match (action, result) {
                            (Action::List, Ok(tree)) => {
                                ws.tree = Some(tree);
                                ws.tree_error = None;
                            }
                            (Action::Folder(path), Ok(subtree)) => {
                                if let Some(tree) = &mut ws.tree {
                                    tree.merge(subtree);
                                    ws.folder_errors.remove(&path);
                                }
                            }
                            (action, Err(error)) => ws.failed(action, error),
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
                    if this.sessions.get(id).is_none_or(|s| s.project != project)
                        || ws.search.query != query
                    {
                        return;
                    }
                    match parsed {
                        Ok(out) => {
                            ws.search.status = SearchStatus::Ready {
                                rows: Rc::new(out.rows),
                                match_count: out.match_count,
                                truncated: out.truncated,
                            };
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
                        if this.sessions.get(id).is_none_or(|s| s.project != project) {
                            return;
                        }
                        let ui = &this.panes.files.per_project[index];
                        if !ui.tabs.iter().any(|t| t.path == path) {
                            ws.pending_lines.remove(&path);
                            return;
                        }
                        let wrap = ui.soft_wrap;
                        let mut jump_editor: Option<(Entity<EditorState>, u32)> = None;
                        let doc = match decoded {
                            Ok(DecodedPreview::Text {
                                text,
                                size,
                                version,
                                redacted,
                            }) => {
                                let doc = make_editor(
                                    index,
                                    &path,
                                    wrap,
                                    TextSource {
                                        text,
                                        size,
                                        version,
                                        redacted,
                                    },
                                    window,
                                    cx,
                                );
                                if let Document::Text(ref text_doc) = doc
                                    && let Some(line) = ws.pending_lines.remove(&path)
                                {
                                    jump_editor = Some((text_doc.editor.clone(), line));
                                }
                                doc
                            }
                            Ok(DecodedPreview::Image(img)) => {
                                ws.pending_lines.remove(&path);
                                Document::Image(img)
                            }
                            Ok(DecodedPreview::Media(media)) => {
                                ws.pending_lines.remove(&path);
                                Document::Media(media)
                            }
                            Ok(DecodedPreview::Binary(size)) => {
                                ws.pending_lines.remove(&path);
                                Document::Binary(size)
                            }
                            Ok(DecodedPreview::TooLarge { size, limit }) => {
                                ws.pending_lines.remove(&path);
                                Document::TooLarge { size, limit }
                            }
                            Err(error) => {
                                ws.pending_lines.remove(&path);
                                Document::Failed(error)
                            }
                        };
                        ws.documents.insert(path, doc);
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

        let Some(action) = ws.claim(id, &project, token) else {
            return;
        };
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                ws.failed(action, error);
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
                let mut jump_editor: Option<(Entity<EditorState>, u32)> = None;
                let doc = match serde_json::from_value::<Content>(data) {
                    Ok(Content::Text {
                        size,
                        version,
                        redacted,
                        text,
                    }) => {
                        let doc = make_editor(
                            index,
                            &path,
                            ui.soft_wrap,
                            TextSource {
                                text,
                                size,
                                version,
                                redacted,
                            },
                            window,
                            cx,
                        );
                        if let Document::Text(ref text_doc) = doc
                            && let Some(line) = ws.pending_lines.remove(&path)
                        {
                            jump_editor = Some((text_doc.editor.clone(), line));
                        }
                        doc
                    }
                    Ok(Content::Binary { size }) => {
                        ws.pending_lines.remove(&path);
                        Document::Binary(size)
                    }
                    Ok(Content::TooLarge { size, limit }) => {
                        ws.pending_lines.remove(&path);
                        Document::TooLarge { size, limit }
                    }
                    Err(_) => {
                        ws.pending_lines.remove(&path);
                        Document::Failed(Failure::Failed)
                    }
                };
                ws.documents.insert(path, doc);
                if let Some((editor, line)) = jump_editor {
                    jump_to_line(&editor, line, window, cx);
                }
            }
            Action::Write { path, sent } => {
                if let Some(Document::Text(text)) = ws.documents.get_mut(&path) {
                    if let Ok(saved) = serde_json::from_value::<Saved>(data) {
                        text.size = saved.size;
                        text.version = Some(saved.version);
                        text.baseline = sent;
                        text.dirty = text.editor.read(cx).value() != text.baseline;
                        text.error = None;
                    } else {
                        text.error = Some(Failure::Failed);
                    }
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
            }
            Action::Rename { from, to } => {
                ui.tree_edit = None;
                // Dirty descendants block rename. Reload clean documents under
                // their new names, with the appropriate language and version.
                ws.forget(&from);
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
                    feedback = Some(if self.theme.zh {
                        format!("已复制到 {first}")
                    } else {
                        format!("Copied to {first}")
                    });
                }
                ws.reset_tree();
            }
            Action::PrepareDelete(path) => {
                if id == self.active
                    && ui.selected_path.as_ref() == Some(&path)
                    && let Some(nonce) = data["nonce"].as_str()
                {
                    ws.confirm = Some(Confirm::Delete {
                        id,
                        path,
                        nonce: nonce.to_owned(),
                    });
                }
            }
            Action::Delete(path) => {
                ws.forget(&path);
                if ws
                    .clipboard
                    .as_ref()
                    .is_some_and(|clip| inside(&clip.path, &path))
                {
                    ws.clipboard = None;
                }
                for idx in (0..ui.tabs.len()).rev() {
                    if inside(&ui.tabs[idx].path, &path) {
                        close_tab_at(ui, idx);
                    }
                }
                ui.expanded_folders.retain(|p| !inside(p, &path));
                ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
                ws.reset_tree();
                feedback = Some(if self.theme.zh {
                    format!("已删除 {}", file_name(&path))
                } else {
                    format!("Deleted {}", file_name(&path))
                });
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

pub(super) fn paste_clipboard(
    this: &mut Workbench,
    index: usize,
    target_folder: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    if ws.busy() {
        return;
    }
    let Some(clip) = ws.clipboard.clone() else {
        return;
    };
    ws.error = None;
    ws.confirm = None;
    if !target_folder.is_empty() && inside(&target_folder, &clip.path) {
        ws.error = Some(Failure::Invalid);
        cx.notify();
        return;
    }
    if clip.cut {
        let name = file_name(&clip.path);
        let to = if target_folder.is_empty() {
            name.to_owned()
        } else {
            format!("{target_folder}/{name}")
        };
        if to == clip.path || relative_path("", &to).is_none() {
            ws.error = Some(Failure::Invalid);
            cx.notify();
            return;
        }
        if ws.dirty_under(&clip.path) || ws.dirty_under(&to) {
            ws.error = Some(Failure::Dirty);
            cx.notify();
            return;
        }
        ws.clipboard = None;
        this.files_request(
            index,
            Action::Rename {
                from: clip.path.clone(),
                to: to.clone(),
            },
            json!({"action": "rename", "from": clip.path, "to": to}),
            cx,
        );
    } else {
        if ws.dirty_under(&clip.path) {
            ws.error = Some(Failure::Dirty);
            cx.notify();
            return;
        }
        this.files_request(
            index,
            Action::Copy {
                folder: target_folder.clone(),
            },
            json!({"action": "copy", "paths": [clip.path], "folder": target_folder}),
            cx,
        );
    }
}

pub(super) fn set_clipboard(
    this: &mut Workbench,
    index: usize,
    path: String,
    cut: bool,
    cx: &mut Context<Workbench>,
) {
    let ws = this.live_files.projects.entry(index).or_default();
    if cut && ws.dirty_under(&path) {
        ws.error = Some(Failure::Dirty);
        cx.notify();
        return;
    }
    ws.error = None;
    let base = file_name(&path).to_owned();
    ws.clipboard = Some(FileClipboard { path, cut });
    let msg = match (this.theme.zh, cut) {
        (true, true) => format!("已剪切 {base}，选择目标目录粘贴"),
        (true, false) => format!("已复制 {base}，选择目标目录粘贴"),
        (false, true) => format!("Cut {base}. Choose a folder to paste."),
        (false, false) => format!("Copied {base}. Choose a folder to paste."),
    };
    this.notice(msg, cx);
    cx.notify();
}

impl Workspace {
    fn failed(&mut self, action: Action, error: Failure) {
        match action {
            Action::List => self.tree_error = Some(error),
            Action::Folder(path) => {
                self.folder_errors.insert(path, error);
            }
            Action::Read(path) | Action::Preview(path) => {
                self.pending_lines.remove(&path);
                self.documents.insert(path, Document::Failed(error));
            }
            Action::Search(query) => {
                if self.search.query == query {
                    self.search.status = SearchStatus::Failed(error);
                }
            }
            Action::Write { path, .. } => {
                if let Some(Document::Text(doc)) = self.documents.get_mut(&path) {
                    doc.error = Some(error);
                }
            }
            Action::Create { .. } | Action::Rename { .. } if error == Failure::Conflict => {
                self.error = Some(Failure::Taken);
            }
            _ => self.error = Some(error),
        }
    }
}

struct TextSource {
    text: String,
    size: u64,
    version: Option<String>,
    redacted: bool,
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
    let path = path.to_owned();
    let subscription = cx.subscribe(&editor, move |this, editor, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        let Some(Document::Text(text)) = ws.documents.get_mut(&path) else {
            return;
        };
        if text.editor.entity_id() != editor.entity_id() || text.version.is_none() {
            return;
        }
        let rope = editor.read(cx).text();
        text.dirty = rope.len() != text.baseline.len() || editor.read(cx).value() != text.baseline;
        if text.dirty
            && let Some(tab) = this.panes.files.per_project[index]
                .tabs
                .iter_mut()
                .find(|t| t.path == path)
        {
            tab.preview = false;
        }
        cx.notify();
    });
    let redacted = source.redacted || baseline.contains("<redacted>");
    Document::Text(Text {
        editor,
        _subscription: subscription,
        version: source.version.filter(|_| !redacted),
        baseline,
        size: source.size,
        dirty: false,
        redacted,
        error: None,
    })
}

pub(super) fn prepare(
    this: &mut Workbench,
    index: usize,
    wide: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let t = this.theme;
    let project = &this.sessions[this.active].project;
    let unavailable = if let Some(error) = this.live.as_ref()?.error.as_deref() {
        Some(crate::host::live::label(error, t))
    } else if project.is_empty() {
        Some(t.tr(
            "Choose a project to see its files.",
            "选择一个项目以查看文件。",
        ))
    } else if this.host.as_ref().is_some_and(|host| host.disconnected()) {
        Some(Failure::Disconnected.message(t))
    } else if !this.services_ready() {
        Some(t.tr(
            "Waiting for the local file service…",
            "正在等待本机文件服务连接…",
        ))
    } else if !this
        .live
        .as_ref()?
        .projects
        .iter()
        .any(|p| p.path == *project && !p.missing)
        || this.panes.projects[index].key != *project
    {
        Some(t.tr("This project is unavailable.", "此项目当前不可用。"))
    } else {
        None
    };
    if let Some(label) = unavailable {
        return Some(
            col()
                .size_full()
                .justify_center()
                .items_center()
                .gap(px(8.))
                .child(icon("Folder01Icon", 22., t.c("text-disabled")))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(label),
                )
                .into_any_element(),
        );
    }
    inputs(this, index, window, cx);
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if !wide && ws.wide != Some(false) && !ui.tabs.is_empty() {
        ui.rail_open = false;
    }
    ws.wide = Some(wide);
    if matches!(&ws.confirm, Some(Confirm::Delete { id, path, .. })
        if *id != this.active || ui.selected_path.as_ref() != Some(path))
    {
        ws.confirm = None;
    }
    let listing = ws
        .pending
        .values()
        .any(|p| matches!(p.action, Action::List));
    if ws.refresh && !listing && !ws.busy() {
        ws.reset_tree();
    }
    let load = ws.tree.is_none() && ws.tree_error.is_none() && !listing;
    let read = ui
        .active_tab
        .and_then(|i| ui.tabs.get(i))
        .filter(|tab| !ws.documents.contains_key(&tab.path) && !ws.reading(&tab.path))
        .map(|tab| tab.path.clone());
    let mut folders = Vec::new();
    if ui.show_ignored
        && let Some(tree) = &ws.tree
    {
        for path in &ui.expanded_folders {
            if tree.lazy.contains(path)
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
    if let Some(path) = read {
        if is_media_preview_path(&path) {
            this.files_request(
                index,
                Action::Preview(path.clone()),
                json!({"action":"preview","path":path}),
                cx,
            );
        } else {
            this.files_request(
                index,
                Action::Read(path.clone()),
                json!({"action":"read","path":path}),
                cx,
            );
        }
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
    if ui.search_input.is_some() {
        return;
    }
    let t = this.theme;
    let placeholder = if ui.search_mode == SearchMode::Content {
        t.tr("Search in files…", "在文件内容中搜索…")
    } else {
        t.tr(
            "Filter files, or ? for content…",
            "筛选文件名，或输入 ? 搜内容…",
        )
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
                            let first = tree
                                .filter(&query, ui.show_ignored)
                                .next()
                                .map(|file| file.path.clone());
                            if let Some(path) = first {
                                this.open_live_file(&path, false, cx);
                            }
                        }
                    }
                    SearchMode::Content => {
                        let trimmed = state.read(cx).value().trim().to_owned();
                        if trimmed.is_empty() {
                            return;
                        }
                        let first = this
                            .live_files
                            .projects
                            .get(&index)
                            .filter(|ws| ws.search.query == trimmed)
                            .and_then(|ws| ws.search.first_match());
                        if let Some((path, line)) = first {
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
    let ui = &mut this.panes.files.per_project[index];
    let Some(tab) = ui.tabs.get(idx) else {
        return false;
    };
    let path = tab.path.clone();
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.saving(&path) {
        return true;
    }
    if ws.dirty_under(&path) {
        ui.active_tab = Some(idx);
        ui.selected_path = Some(path.clone());
        if ws.wide == Some(false) {
            ui.rail_open = false;
        }
        ws.confirm = Some(Confirm::Discard { path, close: true });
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
            if ws.dirty_under(from) || ws.dirty_under(&path) {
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
    let Some(Document::Text(text)) = ws.documents.get_mut(path) else {
        return;
    };
    let Some(version) = &text.version else { return };
    if !text.dirty || text.editor.read(cx).is_composing() || text.error == Some(Failure::Conflict) {
        return;
    }
    let sent = text.editor.read(cx).value();
    // Match FILE_READ_LIMIT. The pipe allows for JSON escaping on the writer thread.
    if sent.len() > 1024 * 1024 {
        text.error = Some(Failure::Large);
        cx.notify();
        return;
    }
    let data = json!({"action":"write","path":path,"version":version,"text":&*sent});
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
