//! Live mode shares the native tab strip and split pane but never reads demo data.
mod view;

pub(super) use view::{rail, stage};

use super::*;
use crate::files_live::{
    Action, Confirm, Content, Document, Failure, Kind, Pending, Saved, Text, Tree, Workspace,
    inside, relative_path,
};
use serde_json::{Value, json};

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
            ws.pending.retain(|_, p| {
                !matches!(&p.action, Action::Read(path)
                if !ui.tabs.iter().any(|tab| tab.path == *path))
            });
        }
        self.show_pane(Some(Pane::Files), cx);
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
        match action {
            Action::Read(path) => {
                if !ui.tabs.iter().any(|t| t.path == path) {
                    return;
                }
                let doc = match serde_json::from_value::<Content>(data) {
                    Ok(Content::Text {
                        size,
                        version,
                        redacted,
                        text,
                    }) => make_editor(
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
                    ),
                    Ok(Content::Binary { size }) => Document::Binary(size),
                    Ok(Content::TooLarge { size }) => Document::TooLarge(size),
                    Err(_) => Document::Failed(Failure::Failed),
                };
                ws.documents.insert(path, doc);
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
                ui.selected_path = Some(to);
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
                for idx in (0..ui.tabs.len()).rev() {
                    if inside(&ui.tabs[idx].path, &path) {
                        close_tab_at(ui, idx);
                    }
                }
                ui.expanded_folders.retain(|p| !inside(p, &path));
                ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
                ws.reset_tree();
            }
            Action::List | Action::Folder(_) => unreachable!(),
        }
        cx.notify();
    }
}

impl Workspace {
    fn failed(&mut self, action: Action, error: Failure) {
        match action {
            Action::List => self.tree_error = Some(error),
            Action::Folder(path) => {
                self.folder_errors.insert(path, error);
            }
            Action::Read(path) => {
                self.documents.insert(path, Document::Failed(error));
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
        this.files_request(
            index,
            Action::Read(path.clone()),
            json!({"action":"read","path":path}),
            cx,
        );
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
    let search =
        cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Filter files…", "筛选文件名…")));
    let draft =
        cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Enter a name…", "输入名称…")));
    ui.subscriptions.push(
        cx.subscribe(&search, move |this, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
            if matches!(event, InputEvent::PressEnter { .. })
                && !state.read(cx).is_composing()
                && this.file_project_index() == Some(index)
                && let Some(ws) = this.live_files.projects.get(&index)
                && let Some(tree) = &ws.tree
            {
                let query = state.read(cx).value().trim().to_lowercase();
                if query.is_empty() {
                    return;
                }
                let ui = &this.panes.files.per_project[index];
                let first = tree
                    .filter(&query, ui.show_ignored)
                    .next()
                    .map(|file| file.path.clone());
                if let Some(path) = first {
                    this.open_live_file(&path, false, cx);
                }
            }
        }),
    );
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
