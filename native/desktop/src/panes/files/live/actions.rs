use super::*;
use crate::files_live::{
    AttachmentMeta, BatchClipboard, ChangesIndex, ConflictState, DiffViewStyle, DirectDeletePrompt,
    DirectDeleteStatus, DirectDeleted, ExtendedAction, FILE_HOVER_MAX_FOLDER_ITEMS,
    FileCommitEntry, HoverEntry, HoverTarget, HtmlPreviewUrl, Moved, PendingExtended,
    ProjectLinkTarget, ReplaceChoice, SavedCopy, TextEncoding, UploadItem, UploadSource,
    UploadStep, Uploaded, WorkspaceRoot, find_duplicate_batch_move_target,
    find_self_contained_batch_target, is_audio_preview_sequence_active, is_html_path,
    outermost_paths, parse_diff, parse_file_history, parse_link_target, parse_outside_stat,
    parse_root_file_tab_id, remap_moved_path, resolve_moved_pairs, root_file_display_path,
    root_file_tab_id, should_restore_cut_clipboard, slice_preview_text,
    start_audio_preview_playback, stop_audio_preview_playback, validate_html_preview_url,
};
use gpui::PathPromptOptions;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

const MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

pub(super) fn attach_root_path(primary: &str, tab_id: &str, payload: &mut Value) {
    let parsed = parse_root_file_tab_id(primary, tab_id);
    payload["path"] = json!(parsed.path);
    if parsed.is_external {
        payload["root"] = json!(parsed.root);
    }
}

pub(super) fn open_tab_at_line(
    this: &mut Workbench,
    index: usize,
    tab_id: &str,
    line: u32,
    pin: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let parsed = parse_root_file_tab_id(&primary, tab_id);
    if relative_path("", parsed.path).as_deref() != Some(parsed.path) {
        return;
    }
    let prev_active = this.panes.files.per_project[index]
        .active_tab
        .and_then(|i| this.panes.files.per_project[index].tabs.get(i))
        .map(|tab| tab.path.clone());
    if let Some(prev) = prev_active.as_deref()
        && prev != tab_id
    {
        stop_audio_preview_playback();
        auto_save_tab(this, index, prev, cx);
    }
    let jump_editor = {
        let ws = this.live_files.projects.entry(index).or_default();
        let ui = &mut this.panes.files.per_project[index];
        ws.cancel_delete();
        ws.confirm = None;
        ws.error = None;
        ui.tree_edit = None;
        if parsed.is_external {
            ws.multi_root.expanded_roots.insert(parsed.root.to_owned());
            ws.multi_root
                .secondary_expanded
                .entry(parsed.root.to_owned())
                .or_default()
                .extend(ancestor_folders(parsed.path));
        }
        select_tab(ui, tab_id, pin, false);
        if let Some(active) = ui.active_tab.and_then(|i| ui.tabs.get_mut(i))
            && (active.view_mode == DocViewMode::Diff || is_html_path(parsed.path))
        {
            active.view_mode = DocViewMode::Code;
        }
        if ws.wide == Some(false) {
            ui.rail_open = false;
        }
        if line > 1 {
            match ws.documents.get(tab_id) {
                Some(Document::Text(text)) => Some(text.editor.clone()),
                _ => {
                    ws.pending_lines.insert(tab_id.to_owned(), line);
                    None
                }
            }
        } else {
            None
        }
    };
    if let Some(editor) = jump_editor {
        jump_to_line(&editor, line, window, cx);
    }
    this.show_pane(Some(Pane::Files), cx);
    cx.notify();
}

pub(super) fn open_terminal_in_folder(
    this: &mut Workbench,
    index: usize,
    folder: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let clean = if folder.is_empty() {
        None
    } else {
        relative_path("", folder)
    };
    this.create_live_terminal_with(false, clean, None, cx);
    this.show_pane(Some(Pane::Terminal), cx);
    this.focus_terminal_pane(window, cx);
    cx.notify();
}

pub(super) fn files_ext_request(
    this: &mut Workbench,
    index: usize,
    action: ExtendedAction,
    mut data: Value,
    cx: &mut Context<Workbench>,
) {
    let id = this.active;
    let Some(project) = this
        .sessions
        .get(id)
        .and_then(|session| session.workspace_folder())
        .map(str::to_owned)
    else {
        return;
    };
    if project != this.panes.projects[index].key || this.live.is_none() {
        return;
    }
    data["project"] = json!(project);
    let token = this.send_service("files", id, data, cx);
    if let Some(token) = token {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.ext_pending.insert(
            token,
            PendingExtended {
                id,
                project,
                action,
            },
        );
    } else {
        handle_ext_failure(this, index, action, Failure::Disconnected, cx);
    }
    cx.notify();
}

pub(super) fn receive_extended(
    this: &mut Workbench,
    id: usize,
    token: u32,
    result: Result<Value, String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> bool {
    let Some(session) = this.sessions.get(id) else {
        return false;
    };
    let Some((&index, ws)) = this
        .live_files
        .projects
        .iter_mut()
        .find(|(_, ws)| ws.ext_pending.get(&token).is_some_and(|p| p.id == id))
    else {
        return false;
    };
    let Some(pending) = ws.ext_pending.get(&token) else {
        return false;
    };
    if session.workspace_folder() != Some(pending.project.as_str())
        || pending.project != this.panes.projects[index].key
    {
        ws.ext_pending.remove(&token);
        ws.refresh = true;
        return true;
    }
    let project = pending.project.clone();
    let result = result.map_err(|code| Failure::from_code(&code));

    // Parse Git changes off the UI thread.
    if matches!(pending.action, ExtendedAction::Changes) {
        let task = cx
            .background_executor()
            .spawn(async move { result.and_then(ChangesIndex::parse) });
        cx.spawn(async move |this, cx| {
            let parsed = task.await;
            _ = this.update(cx, |this, cx| {
                let Some(ws) = this.live_files.projects.get_mut(&index) else {
                    return;
                };
                if ws.claim_ext(id, &project, token).is_none() {
                    return;
                }
                ws.changes_loaded = true;
                match parsed {
                    Ok(changes) => ws.changes = changes,
                    Err(_) => ws.changes.clear(),
                }
                cx.notify();
            });
        })
        .detach();
        return true;
    }

    // Parse file comparison diffs off the UI thread.
    if matches!(pending.action, ExtendedAction::Diff { .. }) {
        let style = match this.panes.files.per_project[index].diff_layout {
            DiffLayout::Unified => DiffViewStyle::Unified,
            DiffLayout::Split => DiffViewStyle::Split,
        };
        let task = cx
            .background_executor()
            .spawn(async move { result.and_then(|val| parse_diff(val, style)) });
        cx.spawn(async move |this, cx| {
            let parsed = task.await;
            _ = this.update(cx, |this, cx| {
                let Some(ws) = this.live_files.projects.get_mut(&index) else {
                    return;
                };
                let Some(ExtendedAction::Diff {
                    path,
                    old_path,
                    git_ref,
                }) = ws.claim_ext(id, &project, token)
                else {
                    return;
                };
                match parsed {
                    Ok(doc) => {
                        ws.diffs.insert(path, doc);
                    }
                    Err(error) => {
                        ws.diffs.insert(
                            path.clone(),
                            crate::files_live::DiffDoc {
                                path: path.into(),
                                old_path: old_path.map(SharedString::from),
                                git_ref: git_ref.map(SharedString::from),
                                content: crate::files_live::DiffContent::Failed(error),
                                style,
                                folded_hunks: BTreeSet::new(),
                                active_hunk: None,
                            },
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        return true;
    }

    // Parse secondary workspace trees and hover previews off the UI thread.
    if matches!(
        pending.action,
        ExtendedAction::RootList(_)
            | ExtendedAction::RootFolder { .. }
            | ExtendedAction::FileHistory { .. }
            | ExtendedAction::HoverRead { .. }
            | ExtendedAction::HoverFolder { .. }
    ) {
        match &pending.action {
            ExtendedAction::RootList(_) => {
                let task = cx
                    .background_executor()
                    .spawn(async move { result.and_then(|val| Tree::parse(val, None)) });
                cx.spawn(async move |this, cx| {
                    let parsed = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(ExtendedAction::RootList(root)) =
                            ws.claim_ext(id, &project, token)
                        else {
                            return;
                        };
                        match parsed {
                            Ok(tree) => {
                                ws.multi_root.secondary_errors.remove(&root);
                                ws.multi_root.secondary_trees.insert(root, tree);
                            }
                            Err(err) => {
                                ws.multi_root.secondary_errors.insert(root, err);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
                return true;
            }
            ExtendedAction::RootFolder { path, .. } => {
                let sub = path.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { result.and_then(|val| Tree::parse(val, Some(&sub))) });
                cx.spawn(async move |this, cx| {
                    let parsed = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(ExtendedAction::RootFolder { root, path }) =
                            ws.claim_ext(id, &project, token)
                        else {
                            return;
                        };
                        match parsed {
                            Ok(sub_tree) => {
                                if let Some(errs) =
                                    ws.multi_root.secondary_folder_errors.get_mut(&root)
                                {
                                    errs.remove(&path);
                                }
                                if let Some(tree) = ws.multi_root.secondary_trees.get_mut(&root) {
                                    tree.merge(sub_tree);
                                }
                            }
                            Err(err) => {
                                ws.multi_root
                                    .secondary_folder_errors
                                    .entry(root)
                                    .or_default()
                                    .insert(path, err);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
                return true;
            }
            ExtendedAction::FileHistory { .. } => {
                let task = cx
                    .background_executor()
                    .spawn(async move { result.and_then(parse_file_history) });
                cx.spawn(async move |this, cx| {
                    let parsed = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(ExtendedAction::FileHistory { tab_id, append }) =
                            ws.claim_ext(id, &project, token)
                        else {
                            return;
                        };
                        if ws.history.tab_id != tab_id {
                            return;
                        }
                        match parsed {
                            Ok(page) => ws.history.apply_page(page, append),
                            Err(err) => {
                                ws.history.loading = false;
                                ws.history.error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
                return true;
            }
            ExtendedAction::HoverRead { range, .. } => {
                let range = *range;
                let task = cx.background_executor().spawn(async move {
                    match result {
                        Err(err) => HoverEntry::Failed(err),
                        Ok(val) => match serde_json::from_value::<Content>(val) {
                            Ok(Content::Text {
                                text,
                                size,
                                redacted,
                                ..
                            }) => HoverEntry::Text {
                                slice: slice_preview_text(&text, range),
                                size,
                                redacted,
                            },
                            Ok(Content::Binary { size }) => HoverEntry::Binary { size },
                            Ok(Content::TooLarge { size, limit }) => {
                                HoverEntry::TooLarge { size, limit }
                            }
                            Err(_) => HoverEntry::Failed(Failure::Failed),
                        },
                    }
                });
                cx.spawn(async move |this, cx| {
                    let entry = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(ExtendedAction::HoverRead { key, .. }) =
                            ws.claim_ext(id, &project, token)
                        else {
                            return;
                        };
                        ws.hover.insert(key, entry);
                        cx.notify();
                    });
                })
                .detach();
                return true;
            }
            ExtendedAction::HoverFolder { .. } => {
                let task = cx.background_executor().spawn(async move {
                    match result {
                        Err(err) => HoverEntry::Failed(err),
                        Ok(val) => {
                            let mut entries = Vec::new();
                            if let Some(folders) = val.get("folders").and_then(Value::as_array) {
                                for f in folders {
                                    if let Some(p) = f.as_str() {
                                        entries.push((p.to_owned(), true));
                                    }
                                }
                            }
                            if let Some(paths) = val.get("paths").and_then(Value::as_array) {
                                for p in paths {
                                    if let Some(s) = p.as_str() {
                                        entries.push((s.to_owned(), false));
                                    }
                                }
                            }
                            let mut truncated = val
                                .get("truncated")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if entries.len() > FILE_HOVER_MAX_FOLDER_ITEMS {
                                entries.truncate(FILE_HOVER_MAX_FOLDER_ITEMS);
                                truncated = true;
                            }
                            HoverEntry::Folder { entries, truncated }
                        }
                    }
                });
                cx.spawn(async move |this, cx| {
                    let entry = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(ws) = this.live_files.projects.get_mut(&index) else {
                            return;
                        };
                        let Some(ExtendedAction::HoverFolder { key }) =
                            ws.claim_ext(id, &project, token)
                        else {
                            return;
                        };
                        ws.hover.insert(key, entry);
                        cx.notify();
                    });
                })
                .detach();
                return true;
            }
            _ => {}
        }
    }

    let Some(action) = ws.claim_ext(id, &project, token) else {
        return true;
    };
    let data = match result {
        Ok(data) => data,
        Err(error) => {
            handle_ext_failure(this, index, action, error, cx);
            cx.notify();
            return true;
        }
    };

    match action {
        ExtendedAction::Move { paths, folder } => {
            if let Ok(moved) = serde_json::from_value::<Moved>(data) {
                let pairs = resolve_moved_pairs(&paths, &folder, &moved.paths);
                let ws = this.live_files.projects.entry(index).or_default();
                ws.last_cut_clipboard = None;
                ws.remap_moved_documents(&pairs);
                ws.operations.apply_moves(&pairs);
                ws.reviews.apply_moves(&pairs);
                if let Some(clip) = &ws.clipboard
                    && pairs.iter().any(|(from, _)| inside(&clip.path, from))
                {
                    ws.clipboard = None;
                }
                let ui = &mut this.panes.files.per_project[index];
                for tab in &mut ui.tabs {
                    tab.path = remap_moved_path(&tab.path, &pairs);
                }
                ui.expanded_folders = ui
                    .expanded_folders
                    .iter()
                    .map(|p| remap_moved_path(p, &pairs))
                    .collect();
                if !folder.is_empty() {
                    ui.expanded_folders.extend(ancestor_folders(&folder));
                    ui.expanded_folders.insert(folder.clone());
                }
                if let Some(first) = moved.paths.first().cloned() {
                    ui.expanded_folders.extend(ancestor_folders(&first));
                    ui.selected_path = Some(first.clone());
                    let msg = if moved.paths.len() == 1 {
                        if this.theme.zh {
                            format!("已移动到 {first}")
                        } else {
                            format!("Moved to {first}")
                        }
                    } else if this.theme.zh {
                        format!("已移动 {} 个项目", moved.paths.len())
                    } else {
                        format!("Moved {} items", moved.paths.len())
                    };
                    this.notice(msg, cx);
                }
                let ws = this.live_files.projects.entry(index).or_default();
                ws.reset_tree();
                ws.changes_loaded = false;
            }
        }
        ExtendedAction::Upload { target_path } => {
            let uploaded_path = serde_json::from_value::<Uploaded>(data)
                .map(|u| u.path)
                .unwrap_or(target_path);
            let ws = this.live_files.projects.entry(index).or_default();
            ws.upload.on_uploaded(uploaded_path);
            ws.refresh = true;
            ws.changes_loaded = false;
            pump_upload_queue(this, index, cx);
        }
        ExtendedAction::DirectDelete { paths, permanently } => {
            match serde_json::from_value::<DirectDeleted>(data) {
                Ok(DirectDeleted {
                    status: DirectDeleteStatus::NoTrash,
                    paths: rejected,
                }) => {
                    let ws = this.live_files.projects.entry(index).or_default();
                    let targets = if rejected.is_empty() { paths } else { rejected };
                    let unsaved = dirty_paths_under(ws, &targets);
                    let mut prompt = DirectDeletePrompt::new(&targets, true, unsaved);
                    if let Some(ref mut p) = prompt {
                        p.escalate_to_permanent();
                    }
                    ws.operations.direct_delete = prompt;
                    this.notice(
                        this.theme.tr(
                            "System trash is unavailable here. Confirm to delete permanently.",
                            "当前无法移到回收站，请确认是否永久删除。",
                        ),
                        cx,
                    );
                }
                Ok(DirectDeleted {
                    status: DirectDeleteStatus::Done,
                    paths: deleted,
                }) => {
                    let targets = if deleted.is_empty() { paths } else { deleted };
                    let ws = this.live_files.projects.entry(index).or_default();
                    for p in &targets {
                        ws.forget(p);
                    }
                    if let Some(clip) = &ws.clipboard
                        && targets.iter().any(|del| inside(&clip.path, del))
                    {
                        ws.clipboard = None;
                    }
                    ws.operations.apply_removed(&targets);
                    ws.reviews.apply_removed(&targets);
                    ws.operations.direct_delete = None;
                    let ui = &mut this.panes.files.per_project[index];
                    for idx in (0..ui.tabs.len()).rev() {
                        if targets.iter().any(|del| inside(&ui.tabs[idx].path, del)) {
                            close_tab_at(ui, idx);
                        }
                    }
                    ui.expanded_folders
                        .retain(|p| !targets.iter().any(|del| inside(p, del)));
                    ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
                    ws.reset_tree();
                    ws.changes_loaded = false;
                    let msg = if targets.len() == 1 {
                        delete_done_notice(&targets[0], permanently, this.theme.zh)
                    } else if permanently {
                        if this.theme.zh {
                            format!("已永久删除 {} 个项目", targets.len())
                        } else {
                            format!("Permanently deleted {} items", targets.len())
                        }
                    } else if this.theme.zh {
                        format!("已将 {} 个项目移到{}", targets.len(), trash_name(true))
                    } else {
                        format!("Moved {} items to {}", targets.len(), trash_name(false))
                    };
                    this.notice(msg, cx);
                }
                Err(_) => {
                    handle_ext_failure(
                        this,
                        index,
                        ExtendedAction::DirectDelete { paths, permanently },
                        Failure::Failed,
                        cx,
                    );
                }
            }
        }
        ExtendedAction::SaveCopy { source_path } => {
            if let Ok(saved) = serde_json::from_value::<SavedCopy>(data)
                && relative_path("", &saved.path).as_deref() == Some(saved.path.as_str())
            {
                let ws = this.live_files.projects.entry(index).or_default();
                if let Some(conflict) = ws.conflicts.get_mut(&source_path) {
                    conflict.saving_copy = false;
                }
                let source = parse_root_file_tab_id(&project, &source_path);
                let tab = root_file_tab_id(&project, source.root, &saved.path);
                let ui = &mut this.panes.files.per_project[index];
                select_tab(ui, &tab, true, false);
                if source.is_external {
                    ws.invalidate_secondary_tree(source.root);
                    ws.multi_root.expanded_roots.insert(source.root.to_owned());
                    ws.multi_root
                        .secondary_expanded
                        .entry(source.root.to_owned())
                        .or_default()
                        .extend(ancestor_folders(&saved.path));
                } else {
                    ws.reset_tree();
                    ws.changes_loaded = false;
                }
                let display = root_file_display_path(&project, &tab);
                let msg = if this.theme.zh {
                    format!("已另存副本 {display}")
                } else {
                    format!("Saved copy to {display}")
                };
                this.notice(msg, cx);
            } else {
                handle_ext_failure(
                    this,
                    index,
                    ExtendedAction::SaveCopy { source_path },
                    Failure::Failed,
                    cx,
                );
            }
        }
        ExtendedAction::SetEncoding { path, .. } => {
            let ws = this.live_files.projects.entry(index).or_default();
            ws.stage_menu_open = false;
            ws.encoding_menu_open = false;
            if ws.saving(&path) || has_local_edits(ws, &path, cx) {
                this.notice(
                    this.theme.tr(
                        "Encoding updated. Your edits were kept without reloading.",
                        "已切换编码。为保留你的修改，文件未重新加载。",
                    ),
                    cx,
                );
            } else {
                ws.forget(&path);
                this.notice(this.theme.tr("Encoding updated", "已切换文件编码"), cx);
            }
        }
        ExtendedAction::LinkTarget(_) => match parse_link_target(data) {
            Ok(Some(target @ ProjectLinkTarget::Outside { .. })) => {
                let ws = this.live_files.projects.entry(index).or_default();
                ws.operations.link_target = Some(target);
            }
            Ok(Some(ProjectLinkTarget::Loop)) => {
                this.notice(
                    this.theme.tr(
                        "This symlink forms a loop and cannot be opened.",
                        "此符号链接形成循环，无法打开。",
                    ),
                    cx,
                );
            }
            Ok(Some(ProjectLinkTarget::Missing)) => {
                this.notice(
                    this.theme.tr(
                        "The target of this symlink no longer exists.",
                        "此符号链接指向的目标已不存在。",
                    ),
                    cx,
                );
            }
            Ok(None | Some(ProjectLinkTarget::Inside | ProjectLinkTarget::File)) => {
                this.notice(
                    this.theme.tr(
                        "This symlink points outside the project.",
                        "此符号链接指向项目之外。",
                    ),
                    cx,
                );
            }
            Err(err) => {
                this.notice(err.message(this.theme), cx);
            }
        },
        ExtendedAction::Open(_) => {}
        ExtendedAction::HtmlPreview(_) => {
            if let Ok(HtmlPreviewUrl { url }) = serde_json::from_value::<HtmlPreviewUrl>(data)
                && validate_html_preview_url(&url)
            {
                cx.open_url(&url);
            } else {
                this.notice(
                    this.theme
                        .tr("Could not open HTML preview.", "无法打开 HTML 预览。"),
                    cx,
                );
            }
        }
        ExtendedAction::StatOutside(raw) => {
            if let Ok(stat) = parse_outside_stat(data) {
                let ws = this.live_files.projects.entry(index).or_default();
                ws.operations.outside_stats.insert(raw, stat.clone());
                if let Some(found) = stat {
                    ws.outside_focus = Some(found);
                    this.panes.files.per_project[index].rail_open = true;
                } else {
                    this.notice(
                        this.theme.tr(
                            "This outside path was not found on the host.",
                            "宿主上未找到该项目外路径。",
                        ),
                        cx,
                    );
                }
            }
        }
        ExtendedAction::AgentFolder => {
            let folder = data
                .get("folder")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let ws = this.live_files.projects.entry(index).or_default();
            ws.agent_folder = Some(folder);
        }
        ExtendedAction::ReadAgentFile(path) => {
            let wrap = this.panes.files.per_project[index].soft_wrap;
            let jump_editor = {
                let ws = this.live_files.projects.entry(index).or_default();
                if !this.panes.files.per_project[index]
                    .tabs
                    .iter()
                    .any(|t| t.path == path)
                {
                    ws.pending_lines.remove(&path);
                    None
                } else {
                    match serde_json::from_value::<Content>(data) {
                        Ok(Content::Text {
                            size,
                            redacted,
                            text,
                            ..
                        }) => install_text_document(
                            ws,
                            index,
                            path,
                            wrap,
                            TextSource {
                                text,
                                size,
                                version: None,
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
                    }
                }
            };
            if let Some((editor, line)) = jump_editor {
                jump_to_line(&editor, line, window, cx);
            }
        }
        ExtendedAction::RevealOutside(_) | ExtendedAction::OpenOutside(_) => {}
        ExtendedAction::MediaOpen(path) => {
            let status = data.get("status").and_then(Value::as_str).unwrap_or("");
            match status {
                "granted" => {
                    if let Some(preview_val) = data.get("preview").filter(|v| !v.is_null()).cloned()
                    {
                        let path_owned = path.clone();
                        let task = cx
                            .background_executor()
                            .spawn(async move { decode_preview(preview_val) });
                        cx.spawn(async move |this, cx| {
                            let decoded = task.await;
                            _ = this.update(cx, |this, cx| {
                                let doc = match decoded {
                                    Ok(DecodedPreview::Image(img)) => Document::Image(img),
                                    Ok(DecodedPreview::Audio(audio)) => Document::Audio(audio),
                                    Ok(DecodedPreview::Video(video)) => Document::Video(video),
                                    Ok(DecodedPreview::Pdf(pdf)) => Document::Pdf(pdf),
                                    Ok(DecodedPreview::Office(office)) => Document::Office(office),
                                    Ok(DecodedPreview::Media(media)) => Document::Media(media),
                                    Ok(_) | Err(_) => {
                                        let local = supports_local_file_actions(this, index);
                                        let msg = if local {
                                            this.theme.tr(
                                                "Media verified. Open with default app to view.",
                                                "媒体已校验，请使用默认应用打开查看。",
                                            )
                                        } else {
                                            this.theme.tr(
                                                "Media verified on remote host.",
                                                "已在远端主机完成媒体校验。",
                                            )
                                        };
                                        this.notice(msg, cx);
                                        return;
                                    }
                                };
                                let ws = this.live_files.projects.entry(index).or_default();
                                install_non_text_document(ws, path_owned.clone(), doc);
                                let ui = &mut this.panes.files.per_project[index];
                                select_tab(ui, &path_owned, true, false);
                                if ws.wide == Some(false) {
                                    ui.rail_open = false;
                                }
                                this.show_pane(Some(Pane::Files), cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    } else {
                        let mime = data
                            .get("grant")
                            .and_then(|g| g.get("mimeType"))
                            .and_then(Value::as_str)
                            .unwrap_or("media");
                        let local = supports_local_file_actions(this, index);
                        let msg = match (this.theme.zh, local) {
                            (true, true) => {
                                format!("已通过媒体授权（{mime}），可使用默认应用打开。")
                            }
                            (true, false) => format!("已在远端主机通过媒体授权（{mime}）。"),
                            (false, true) => {
                                format!("Media authorized ({mime}). Open with default app to view.")
                            }
                            (false, false) => {
                                format!("Media authorized on remote host ({mime}).")
                            }
                        };
                        this.notice(msg, cx);
                    }
                }
                "forbidden" => {
                    this.notice(
                        this.theme.tr(
                            "This media file is not authorized for the current session.",
                            "当前会话无权访问此媒体文件。",
                        ),
                        cx,
                    );
                }
                "not_found" => {
                    this.notice(
                        this.theme.tr("Media file not found.", "未找到该媒体文件。"),
                        cx,
                    );
                }
                _ => {
                    this.notice(
                        this.theme.tr(
                            "This file is not a supported media format.",
                            "此文件不是受支持的媒体格式。",
                        ),
                        cx,
                    );
                }
            }
        }
        ExtendedAction::AttachmentRead(_) => {
            let task = cx
                .background_executor()
                .spawn(async move { crate::composer::attachments::decode_attachment_read(data) });
            cx.spawn(async move |this, cx| {
                let decoded = task.await;
                _ = this.update(cx, |this, cx| {
                    if let Some(inspector) = decoded {
                        this.live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .attachment_inspector = Some(inspector);
                    } else {
                        this.notice(
                            this.theme
                                .tr("Could not preview this attachment.", "无法预览此附件。"),
                            cx,
                        );
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        ExtendedAction::AttachmentUpdate(_) => {
            if let Ok(reply) =
                serde_json::from_value::<crate::composer::attachments::AttachmentUpdateReply>(data)
            {
                let name = reply.name.clone();
                this.apply_live_attachment_update(reply, cx);
                let msg = if this.theme.zh {
                    format!("已更新附件 {name}")
                } else {
                    format!("Updated attachment {name}")
                };
                this.notice(msg, cx);
            }
        }
        ExtendedAction::AttachmentHeld(queried_ids) => {
            if let Ok(reply) =
                serde_json::from_value::<crate::composer::attachments::AttachmentHeldReply>(data)
            {
                this.on_live_attachments_held_result(queried_ids, reply.ids, cx);
            }
        }
        ExtendedAction::AttachmentMeta {
            path: req_path,
            outside,
        } => {
            if let Ok(meta) = serde_json::from_value::<AttachmentMeta>(data) {
                if !meta.within_limit {
                    this.notice(
                        this.theme.tr(
                            "This image exceeds the 20 MiB processing limit.",
                            "图片超过 20 MiB 处理上限。",
                        ),
                        cx,
                    );
                } else if let Some(abs) = meta.absolute_path {
                    let active = this.active;
                    this.attach_paths(active, vec![PathBuf::from(abs)], cx);
                } else if !outside && !parse_root_file_tab_id(&project, &req_path).is_external {
                    // Remote workspace: attach validated project-relative selection directly
                    // without touching local disk; the remote host verifies containment on send.
                    let active = this.active;
                    let is_image = !meta.is_directory
                        && meta.mime_type.as_deref().is_some_and(|mime| {
                            matches!(
                                mime,
                                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                            )
                        });
                    if this.attach_remote_project_entry(
                        active,
                        meta.path.clone(),
                        meta.is_directory,
                        is_image,
                        cx,
                    ) {
                        let msg = if this.theme.zh {
                            format!("已附加远端 {} 到聊天", meta.name)
                        } else {
                            format!("Attached remote {} to chat", meta.name)
                        };
                        this.notice(msg, cx);
                    }
                } else if let Some((owner, ws_root)) = can_reference_in_chat(this, index)
                    && relative_path("", &meta.path).as_deref() == Some(meta.path.as_str())
                {
                    let inserted = this.insert_live_file_mention(
                        crate::composer::mentions::FileMentionRequest {
                            session: owner,
                            workspace: &ws_root,
                            path: &meta.path,
                            folder: meta.is_directory,
                            lines: None,
                        },
                        window,
                        cx,
                    );
                    if inserted {
                        let msg = if this.theme.zh {
                            format!("已将远端路径 {} 引用到聊天", meta.name)
                        } else {
                            format!("Referenced remote path {} in chat", meta.name)
                        };
                        this.notice(msg, cx);
                    }
                } else {
                    this.notice(
                        this.theme.tr(
                            "Open an active session in this remote project to attach files.",
                            "请先打开此远端项目的活跃会话后再附加文件。",
                        ),
                        cx,
                    );
                }
            }
        }
        ExtendedAction::Roots => {
            #[derive(Deserialize)]
            struct RootsReply {
                roots: Vec<WorkspaceRoot>,
            }
            let ws = this.live_files.projects.entry(index).or_default();
            if let Ok(reply) = serde_json::from_value::<RootsReply>(data) {
                ws.multi_root.set_roots(reply.roots);
            } else {
                ws.multi_root.loaded = true;
            }
        }
        ExtendedAction::EditorsList
        | ExtendedAction::EditorsOpen
        | ExtendedAction::EditorsChoose => {
            #[derive(Deserialize)]
            struct EditorsReply {
                editors: Vec<crate::files_live::ExternalEditor>,
                #[serde(default)]
                last: Option<String>,
            }
            this.live_files.editors.loading = false;
            if let Ok(reply) = serde_json::from_value::<EditorsReply>(data) {
                this.live_files.editors.editors = reply.editors;
                this.live_files.editors.last = reply.last;
                this.live_files.editors.loaded = true;
            } else {
                this.live_files.editors.loaded = true;
            }
        }
        ExtendedAction::Stat(_)
        | ExtendedAction::Changes
        | ExtendedAction::Diff { .. }
        | ExtendedAction::RootList(_)
        | ExtendedAction::RootFolder { .. }
        | ExtendedAction::FileHistory { .. }
        | ExtendedAction::HoverRead { .. }
        | ExtendedAction::HoverFolder { .. } => {}
    }
    cx.notify();
    true
}

fn handle_ext_failure(
    this: &mut Workbench,
    index: usize,
    action: ExtendedAction,
    error: Failure,
    cx: &mut Context<Workbench>,
) {
    let ws = this.live_files.projects.entry(index).or_default();
    match action {
        ExtendedAction::Move { .. } => {
            if should_restore_cut_clipboard(0, true)
                && ws.operations.batch_clipboard.is_none()
                && let Some(prev) = ws.last_cut_clipboard.take()
            {
                ws.operations.batch_clipboard = Some(prev);
            }
            let mapped = if error == Failure::Conflict {
                Failure::Taken
            } else {
                error
            };
            ws.error = Some(mapped);
            this.notice(mapped.message(this.theme), cx);
        }
        ExtendedAction::Upload { .. } => {
            if error == Failure::Conflict {
                ws.upload.on_conflict();
            } else if error == Failure::Unavailable {
                ws.upload.on_failed(error);
                if let Some(summary) = ws.upload.stop() {
                    this.notice(summary.notice(this.theme.zh), cx);
                }
            } else {
                ws.upload.on_failed(error);
                pump_upload_queue(this, index, cx);
            }
        }
        ExtendedAction::DirectDelete { permanently, .. } => {
            let mapped = map_delete_failure(permanently, error);
            ws.operations.direct_delete = None;
            ws.error = Some(mapped);
            this.notice(mapped.message(this.theme), cx);
        }
        ExtendedAction::SaveCopy { source_path } => {
            if let Some(conflict) = ws.conflicts.get_mut(&source_path) {
                conflict.saving_copy = false;
                conflict.error = Some(error);
            }
            this.notice(error.message(this.theme), cx);
        }
        ExtendedAction::Open(_) => {
            this.notice(
                this.theme.tr(
                    "Couldn't open this file in the default app.",
                    "无法用系统默认应用打开此文件。",
                ),
                cx,
            );
        }
        ExtendedAction::HtmlPreview(_) => {
            this.notice(
                this.theme.tr(
                    "HTML preview is unavailable here.",
                    "当前无法打开 HTML 预览。",
                ),
                cx,
            );
        }
        ExtendedAction::SetEncoding { .. } => {
            ws.encoding_menu_open = false;
            this.notice(error.message(this.theme), cx);
        }
        ExtendedAction::Changes => {
            ws.changes_loaded = true;
        }
        ExtendedAction::AgentFolder => {
            ws.agent_folder = Some(None);
        }
        ExtendedAction::ReadAgentFile(path) => {
            install_non_text_document(ws, path, Document::Failed(error));
        }
        ExtendedAction::Roots => {
            ws.multi_root.loaded = true;
        }
        ExtendedAction::RootList(root) => {
            ws.multi_root.secondary_errors.insert(root, error);
        }
        ExtendedAction::RootFolder { root, path } => {
            ws.multi_root
                .secondary_folder_errors
                .entry(root)
                .or_default()
                .insert(path, error);
        }
        ExtendedAction::FileHistory { tab_id, .. } => {
            if ws.history.tab_id == tab_id {
                ws.history.loading = false;
                ws.history.error = Some(error);
            }
        }
        ExtendedAction::HoverRead { key, .. } | ExtendedAction::HoverFolder { key } => {
            ws.hover.insert(key, HoverEntry::Failed(error));
        }
        ExtendedAction::EditorsList => {
            this.live_files.editors.loading = false;
            this.live_files.editors.loaded = true;
        }
        ExtendedAction::EditorsOpen | ExtendedAction::EditorsChoose => {
            this.notice(
                this.theme
                    .tr("Couldn't open in that editor.", "无法在该编辑器中打开。"),
                cx,
            );
        }
        ExtendedAction::RevealOutside(_)
        | ExtendedAction::OpenOutside(_)
        | ExtendedAction::MediaOpen(_)
        | ExtendedAction::AttachmentRead(_)
        | ExtendedAction::AttachmentUpdate(_)
        | ExtendedAction::AttachmentHeld(_)
        | ExtendedAction::AttachmentMeta { .. } => {
            this.notice(error.message(this.theme), cx);
        }
        _ => {
            ws.error = Some(error);
        }
    }
}

pub(super) fn dirty_paths_under(ws: &Workspace, targets: &[String]) -> Vec<String> {
    let mut out: Vec<String> = ws
        .documents
        .iter()
        .filter(|(p, doc)| doc.dirty() && targets.iter().any(|t| inside(p, t)))
        .map(|(p, _)| p.clone())
        .collect();
    out.sort();
    out
}

pub(super) fn request_workspace_roots(
    this: &mut Workbench,
    index: usize,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.multi_root.loaded
            || ws
                .ext_pending
                .values()
                .any(|p| matches!(p.action, ExtendedAction::Roots))
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::Roots,
        json!({ "action": "roots" }),
        cx,
    );
}

pub(super) fn request_secondary_root_list(
    this: &mut Workbench,
    index: usize,
    root: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending
            .values()
            .any(|p| matches!(&p.action, ExtendedAction::RootList(r) if r == &root))
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::RootList(root.clone()),
        json!({ "action": "list", "root": root }),
        cx,
    );
}

pub(super) fn request_secondary_root_folder(
    this: &mut Workbench,
    index: usize,
    root: String,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending.values().any(|p| {
            matches!(
                &p.action,
                ExtendedAction::RootFolder { root: r, path: fp } if r == &root && fp == &path
            )
        })
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::RootFolder {
            root: root.clone(),
            path: path.clone(),
        },
        json!({ "action": "folder", "root": root, "path": path }),
        cx,
    );
}

pub(super) fn request_hover_preview(
    this: &mut Workbench,
    index: usize,
    target: &HoverTarget,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let key = target.cache_key();
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending.values().any(|p| match &p.action {
            ExtendedAction::HoverRead { key: k, .. } | ExtendedAction::HoverFolder { key: k } => {
                k == &key
            }
            _ => false,
        })
    });
    if already {
        return;
    }
    let mut payload = if target.is_folder {
        json!({ "action": "folder", "path": target.path })
    } else {
        json!({ "action": "read", "path": target.path })
    };
    if let Some(root) = &target.root {
        payload["root"] = json!(root);
    }
    let action = if target.is_folder {
        ExtendedAction::HoverFolder { key }
    } else {
        ExtendedAction::HoverRead {
            key,
            range: target.range,
        }
    };
    files_ext_request(this, index, action, payload, cx);
}

pub(super) fn request_file_history(
    this: &mut Workbench,
    index: usize,
    tab_id: &str,
    append: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending.values().any(
            |p| matches!(&p.action, ExtendedAction::FileHistory { tab_id: t, .. } if t == tab_id),
        )
    });
    if already {
        return;
    }
    let skip = {
        let ws = this.live_files.projects.entry(index).or_default();
        if !append || ws.history.tab_id != tab_id {
            ws.history.reset_for_tab(tab_id.to_owned());
            0
        } else {
            ws.history.loading = true;
            ws.history.error = None;
            ws.history.next_skip
        }
    };
    let mut payload = json!({ "action": "fileHistory", "limit": 15, "skip": skip });
    attach_root_path(&primary, tab_id, &mut payload);
    files_ext_request(
        this,
        index,
        ExtendedAction::FileHistory {
            tab_id: tab_id.to_owned(),
            append,
        },
        payload,
        cx,
    );
}

pub(super) fn toggle_file_history(
    this: &mut Workbench,
    index: usize,
    tab_id: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let should_load = {
        let ws = this.live_files.projects.entry(index).or_default();
        if ws.history.open && ws.history.tab_id == tab_id {
            ws.history.open = false;
            false
        } else {
            let needs = ws.history.tab_id != tab_id || ws.history.commits.is_empty();
            ws.history.open = true;
            needs
        }
    };
    if should_load {
        request_file_history(this, index, tab_id, false, cx);
    } else {
        cx.notify();
    }
}

pub(super) fn open_commit_diff_for_file(
    this: &mut Workbench,
    index: usize,
    tab_id: &str,
    commit: FileCommitEntry,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let parsed = parse_root_file_tab_id(&primary, tab_id);
    if let Some(ws) = this.live_files.projects.get_mut(&index) {
        ws.history.selected_oid = Some(commit.oid.clone());
        ws.diffs.remove(tab_id);
    }
    let ui = &mut this.panes.files.per_project[index];
    if let Some(tab) = ui.tabs.iter_mut().find(|t| t.path == tab_id) {
        tab.view_mode = DocViewMode::Diff;
    }
    let mut payload = json!({
        "action": "diff",
        "path": commit.path,
        "ref": commit.oid,
    });
    if let Some(ref old) = commit.old_path {
        payload["oldPath"] = json!(old);
    }
    if parsed.is_external {
        payload["root"] = json!(parsed.root);
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::Diff {
            path: tab_id.to_owned(),
            old_path: commit.old_path,
            git_ref: Some(commit.oid),
        },
        payload,
        cx,
    );
}

pub(super) fn open_working_diff_for_file(
    this: &mut Workbench,
    index: usize,
    tab_id: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    if let Some(ws) = this.live_files.projects.get_mut(&index) {
        ws.history.selected_oid = None;
        ws.diffs.remove(tab_id);
    }
    let old_path = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.changes.get(tab_id))
        .and_then(|c| c.old_path.as_deref())
        .map(str::to_owned);
    let ui = &mut this.panes.files.per_project[index];
    if let Some(tab) = ui.tabs.iter_mut().find(|t| t.path == tab_id) {
        tab.view_mode = DocViewMode::Diff;
    }
    request_diff(this, index, tab_id.to_owned(), old_path, None, cx);
}

pub(super) fn request_changes(this: &mut Workbench, index: usize, cx: &mut Context<Workbench>) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending
            .values()
            .any(|p| matches!(p.action, ExtendedAction::Changes))
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::Changes,
        json!({ "action": "changes" }),
        cx,
    );
}

pub(super) fn request_diff(
    this: &mut Workbench,
    index: usize,
    path: String,
    old_path: Option<String>,
    git_ref: Option<String>,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending.values().any(
            |p| matches!(&p.action, ExtendedAction::Diff { path: p_path, .. } if p_path == &path),
        )
    });
    if already {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({ "action": "diff" });
    attach_root_path(&primary, &path, &mut payload);
    if let Some(ref old) = old_path {
        payload["oldPath"] = json!(old);
    }
    if let Some(ref r) = git_ref {
        payload["ref"] = json!(r);
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::Diff {
            path,
            old_path,
            git_ref,
        },
        payload,
        cx,
    );
}

pub(super) fn open_diff_for_file(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let old_path = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.changes.get(path))
        .and_then(|c| c.old_path.as_deref())
        .map(str::to_owned);
    let ui = &mut this.panes.files.per_project[index];
    if let Some(tab) = ui.tabs.iter_mut().find(|t| t.path == path) {
        tab.view_mode = if tab.view_mode == DocViewMode::Diff {
            DocViewMode::Code
        } else {
            DocViewMode::Diff
        };
        if tab.view_mode == DocViewMode::Diff {
            request_diff(this, index, path.to_owned(), old_path, None, cx);
        }
    }
    cx.notify();
}

fn has_local_edits(ws: &Workspace, path: &str, cx: &gpui::App) -> bool {
    matches!(ws.documents.get(path), Some(Document::Text(text))
        if text.dirty || text.editor.read(cx).is_composing() || text.editor.read(cx).value() != text.baseline)
}

pub(super) fn set_file_encoding(
    this: &mut Workbench,
    index: usize,
    path: String,
    encoding: Option<TextEncoding>,
    repository: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    if let Some(ws) = this.live_files.projects.get(&index)
        && (ws.saving(&path) || ws.changing_encoding(&path) || has_local_edits(ws, &path, cx))
    {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let enc_value = encoding.map_or(Value::Null, |e| Value::String(e.wire_label().to_owned()));
    let mut payload = json!({
        "action": "setEncoding",
        "encoding": enc_value,
    });
    attach_root_path(&primary, &path, &mut payload);
    if repository {
        payload["repository"] = json!(true);
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::SetEncoding {
            path,
            encoding,
            repository,
        },
        payload,
        cx,
    );
}

pub(super) fn open_in_default_app(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({ "action": "open" });
    attach_root_path(&primary, &path, &mut payload);
    files_ext_request(this, index, ExtendedAction::Open(path), payload, cx);
}

fn attach_editor_target_path(primary: &str, target: &str, payload: &mut Value) {
    if target.is_empty() {
        payload["path"] = json!("");
        return;
    }
    if let Some((sec_root, rel)) = target.split_once('\0')
        && !sec_root.is_empty()
    {
        payload["path"] = json!(rel);
        if sec_root != primary {
            payload["root"] = json!(sec_root);
        }
        return;
    }
    attach_root_path(primary, target, payload);
}

pub(super) fn request_editors_list(
    this: &mut Workbench,
    index: usize,
    force: bool,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    if this.live_files.editors.loading || (!force && this.live_files.editors.loaded) {
        return;
    }
    this.live_files.editors.loading = true;
    files_ext_request(
        this,
        index,
        ExtendedAction::EditorsList,
        json!({ "action": "editorsList" }),
        cx,
    );
}

pub(super) fn open_in_editor(
    this: &mut Workbench,
    index: usize,
    editor_id: String,
    target_path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({
        "action": "editorsOpen",
        "editorId": editor_id,
    });
    attach_editor_target_path(&primary, &target_path, &mut payload);
    files_ext_request(this, index, ExtendedAction::EditorsOpen, payload, cx);
}

pub(super) fn choose_editor_app(
    this: &mut Workbench,
    index: usize,
    target_path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: cfg!(target_os = "macos"),
        multiple: false,
        prompt: Some(
            this.theme
                .tr("Choose an application", "选择应用程序")
                .into(),
        ),
    });
    cx.spawn(async move |this, cx| {
        let result = rx.await;
        _ = this.update(cx, |this, cx| {
            if let Ok(Ok(Some(paths))) = result
                && let Some(picked) = paths.into_iter().next()
                && this.file_project_index() == Some(index)
                && supports_local_file_actions(this, index)
            {
                let primary = this
                    .panes
                    .projects
                    .get(index)
                    .map(|p| p.key.clone())
                    .unwrap_or_default();
                let mut payload = json!({
                    "action": "editorsChoose",
                    "programPath": picked.to_string_lossy().into_owned(),
                });
                attach_editor_target_path(&primary, &target_path, &mut payload);
                files_ext_request(this, index, ExtendedAction::EditorsChoose, payload, cx);
            }
        });
    })
    .detach();
}

pub(super) fn open_html_preview(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !is_html_path(&path) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::HtmlPreview(path.clone()),
        json!({ "action": "htmlPreview", "path": path }),
        cx,
    );
}

pub(super) fn inspect_link_target(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({ "action": "linkTarget" });
    attach_root_path(&primary, &path, &mut payload);
    files_ext_request(this, index, ExtendedAction::LinkTarget(path), payload, cx);
}

pub(super) fn request_agent_folder(
    this: &mut Workbench,
    index: usize,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.agent_folder.is_some()
            || ws
                .ext_pending
                .values()
                .any(|p| matches!(p.action, ExtendedAction::AgentFolder))
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::AgentFolder,
        json!({ "action": "agentFolder" }),
        cx,
    );
}

pub(super) fn request_read_agent_file(
    this: &mut Workbench,
    index: usize,
    abs_path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let already = this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.ext_pending.values().any(
            |p| matches!(&p.action, ExtendedAction::ReadAgentFile(p_path) if p_path == &abs_path),
        )
    });
    if already {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::ReadAgentFile(abs_path.clone()),
        json!({ "action": "readAgentFile", "path": abs_path }),
        cx,
    );
}

pub(super) fn request_stat_outside(
    this: &mut Workbench,
    index: usize,
    raw_path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::StatOutside(raw_path.clone()),
        json!({ "action": "statOutside", "path": raw_path }),
        cx,
    );
}

pub(super) fn reveal_outside_path(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::RevealOutside(path.clone()),
        json!({ "action": "revealOutside", "path": path }),
        cx,
    );
}

pub(super) fn open_outside_path(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || !supports_local_file_actions(this, index) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::OpenOutside(path.clone()),
        json!({ "action": "openOutside", "path": path }),
        cx,
    );
}

pub(super) fn request_media_open(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::MediaOpen(path.clone()),
        json!({ "action": "mediaOpen", "path": path }),
        cx,
    );
}

pub(super) fn attach_project_file_to_chat(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({ "action": "attachmentMeta" });
    attach_root_path(&primary, &path, &mut payload);
    files_ext_request(
        this,
        index,
        ExtendedAction::AttachmentMeta {
            path,
            outside: false,
        },
        payload,
        cx,
    );
}

pub(super) fn attach_outside_path_to_chat(
    this: &mut Workbench,
    index: usize,
    path: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::AttachmentMeta {
            path: path.clone(),
            outside: true,
        },
        json!({ "action": "attachmentMeta", "path": path, "outside": true }),
        cx,
    );
}

pub(super) fn toggle_audio_playback(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    let was_playing = matches!(
        ws.documents.get(path),
        Some(Document::Audio(a)) if a.playing_seq.is_some()
    );
    // Always stop any active preview clip first so only one plays at a time.
    stop_audio_preview_playback();
    for doc in ws.documents.values_mut() {
        if let Document::Audio(a) = doc {
            a.playing_seq = None;
        }
    }
    if was_playing {
        cx.notify();
        return;
    }
    let Some(Document::Audio(audio)) = ws.documents.get_mut(path) else {
        return;
    };
    let wav = audio.wav.clone();
    let duration_ms = audio.duration_ms.max(200);
    let seq = start_audio_preview_playback(wav);
    audio.playing_seq = Some(seq);
    let path_owned = path.to_owned();
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(duration_ms.saturating_add(150)))
            .await;
        _ = this.update(cx, |this, cx| {
            if !is_audio_preview_sequence_active(seq) {
                return;
            }
            if let Some(ws) = this.live_files.projects.get_mut(&index)
                && let Some(Document::Audio(doc)) = ws.documents.get_mut(&path_owned)
                && doc.playing_seq == Some(seq)
            {
                doc.playing_seq = None;
                cx.notify();
            }
        });
    })
    .detach();
    cx.notify();
}

/// Directly resolves a conflict by saving with the verified disk version in one click,
/// matching upstream `keepEdits` + `files.write` without an extra confirmation dialog.
pub(super) fn keep_mine_and_save(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let (disk_version, sent) = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        if ws.busy_any() {
            return;
        }
        let Some(Document::Text(text)) = ws.documents.get(path) else {
            return;
        };
        if text.version.is_none()
            || text.redacted
            || !text.dirty
            || text.editor.read(cx).is_composing()
        {
            return;
        }
        let sent = text.editor.read(cx).value();
        let limit = file_read_limit(path) as usize;
        if sent.len() > limit {
            if let Some(Document::Text(doc)) = ws.documents.get_mut(path) {
                doc.error = Some(Failure::Large);
            }
            cx.notify();
            return;
        }
        let verified = ws
            .conflicts
            .get_mut(path)
            .and_then(ConflictState::keep_mine)
            .or_else(|| {
                ws.documents.get(path).and_then(|doc| match doc {
                    Document::Text(t) => t
                        .disk_status
                        .as_ref()
                        .and_then(DiskStatus::overwrite_version)
                        .map(str::to_owned),
                    _ => None,
                })
            });
        let Some(disk_version) = verified else {
            return;
        };
        if let Some(Document::Text(doc)) = ws.documents.get_mut(path) {
            doc.disk_status = None;
            doc.error = None;
        }
        ws.confirm = None;
        (disk_version, sent)
    };
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut data = json!({
        "action": "write",
        "editor": true,
        "version": disk_version,
        "text": &*sent,
    });
    attach_root_path(&primary, path, &mut data);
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

pub(super) fn save_edits_as_copy(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let text_value = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        if ws.busy_any() {
            return;
        }
        let Some(Document::Text(text)) = ws.documents.get(path) else {
            return;
        };
        if text.redacted || text.editor.read(cx).is_composing() {
            return;
        }
        let val = text.editor.read(cx).value().to_string();
        ws.conflicts.entry(path.to_owned()).or_default().saving_copy = true;
        val
    };
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let mut payload = json!({
        "action": "saveCopy",
        "editor": true,
        "text": text_value,
    });
    attach_root_path(&primary, path, &mut payload);
    files_ext_request(
        this,
        index,
        ExtendedAction::SaveCopy {
            source_path: path.to_owned(),
        },
        payload,
        cx,
    );
}

/// Auto-saves a dirty non-conflicted tab when switching tabs (never overwrites disk conflicts).
pub(in crate::panes::files) fn auto_save_tab(
    this: &mut Workbench,
    index: usize,
    path: &str,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let can_save = this.live_files.projects.get(&index).is_some_and(|ws| {
        if ws.busy_any() {
            return false;
        }
        if ws.conflicts.get(path).is_some_and(|c| !c.can_auto_save()) {
            return false;
        }
        matches!(
            ws.documents.get(path),
            Some(Document::Text(t))
                if t.dirty
                    && t.version.is_some()
                    && !t.redacted
                    && t.error != Some(Failure::Conflict)
                    && t.disk_status.is_none()
                    && !t.editor.read(cx).is_composing()
        )
    });
    if can_save {
        save(this, index, path, cx);
    }
}

/// Single-confirmation delete prompt aligned with upstream `DeletePrompt` (no `prepareDelete` round-trip).
/// Starts with trash mode on both local and remote hosts; headless hosts return `no-trash` to escalate.
pub(super) fn prompt_direct_delete(
    this: &mut Workbench,
    index: usize,
    targets: Vec<String>,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy_any() {
        return;
    }
    let valid: Vec<String> = targets
        .into_iter()
        .filter(|p| {
            relative_path("", p).as_deref() == Some(p.as_str())
                && ws
                    .tree
                    .as_ref()
                    .and_then(|tree| tree.kind(p))
                    .is_some_and(|k| k != Kind::External)
        })
        .collect();
    let outer = outermost_paths(&valid);
    if outer.is_empty() {
        return;
    }
    let unsaved = dirty_paths_under(ws, &outer);
    ws.error = None;
    ws.cancel_delete();
    ws.confirm = None;
    this.panes.files.per_project[index].tree_edit = None;
    ws.operations.direct_delete = DirectDeletePrompt::new(&outer, false, unsaved);
    cx.notify();
}

pub(super) fn confirm_direct_delete(
    this: &mut Workbench,
    index: usize,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let prompt = {
        let ws = this.live_files.projects.entry(index).or_default();
        if ws.busy_any() {
            return;
        }
        ws.operations.direct_delete.take()
    };
    let Some(prompt) = prompt else {
        return;
    };
    files_ext_request(
        this,
        index,
        ExtendedAction::DirectDelete {
            paths: prompt.paths.clone(),
            permanently: prompt.permanently,
        },
        json!({
            "action": "delete",
            "paths": prompt.paths,
            "permanently": prompt.permanently,
            "confirmed": true,
        }),
        cx,
    );
}

pub(super) fn active_selection_paths(this: &Workbench, index: usize) -> Vec<String> {
    let ui = &this.panes.files.per_project[index];
    if let Some(ws) = this.live_files.projects.get(&index)
        && !ws.operations.selection.is_empty()
    {
        return ws.operations.selection.iter().cloned().collect();
    }
    ui.selected_path.iter().cloned().collect()
}

pub(super) fn is_windows_project_path(project_root: &str) -> bool {
    let bare = crate::files_live::strip_host_prefix(project_root);
    let bytes = bare.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || bare.starts_with(r"\\")
}

pub(super) fn set_batch_clipboard(
    this: &mut Workbench,
    index: usize,
    paths: Vec<String>,
    cut: bool,
    cx: &mut Context<Workbench>,
) {
    let ws = this.live_files.projects.entry(index).or_default();
    let Some(clip) = BatchClipboard::new(&paths, cut) else {
        return;
    };
    if cut && clip.paths.iter().any(|p| ws.saving_under(p)) {
        ws.error = Some(Failure::Dirty);
        cx.notify();
        return;
    }
    ws.error = None;
    ws.clipboard = None;
    let count = clip.paths.len();
    let first = file_name(&clip.paths[0]).to_owned();
    ws.operations.batch_clipboard = Some(clip);
    let msg = match (this.theme.zh, cut, count) {
        (true, true, 1) => format!("已剪切 {first}，选择目标目录粘贴"),
        (true, false, 1) => format!("已复制 {first}，选择目标目录粘贴"),
        (true, true, n) => format!("已剪切 {n} 个项目，选择目标目录粘贴"),
        (true, false, n) => format!("已复制 {n} 个项目，选择目标目录粘贴"),
        (false, true, 1) => format!("Cut {first}. Choose a folder to paste."),
        (false, false, 1) => format!("Copied {first}. Choose a folder to paste."),
        (false, true, n) => format!("Cut {n} items. Choose a folder to paste."),
        (false, false, n) => format!("Copied {n} items. Choose a folder to paste."),
    };
    this.notice(msg, cx);
    cx.notify();
}

/// Moves one or more project paths into `target_folder` (shared by clipboard Cut/Paste and
/// in-tree drag-and-drop), honoring the target host's path case-sensitivity.
pub(super) fn move_paths_to_folder(
    this: &mut Workbench,
    index: usize,
    paths: Vec<String>,
    target_folder: String,
    restore_clip: Option<BatchClipboard>,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let outer = outermost_paths(&paths);
    if outer.is_empty() {
        return;
    }
    let case_insensitive = this
        .panes
        .projects
        .get(index)
        .is_some_and(|p| is_windows_project_path(&p.key));
    if find_self_contained_batch_target(&outer, &target_folder).is_some() {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = Some(Failure::Invalid);
        cx.notify();
        return;
    }
    if find_duplicate_batch_move_target(&outer, &target_folder, case_insensitive).is_some() {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = Some(Failure::Taken);
        cx.notify();
        return;
    }
    // Skip no-op drops where every item is already directly in target_folder.
    if outer.iter().all(|p| parent_folder(p) == target_folder) {
        return;
    }
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy_any() {
        return;
    }
    if outer.iter().any(|p| ws.saving_under(p)) {
        ws.error = Some(Failure::Dirty);
        cx.notify();
        return;
    }
    ws.error = None;
    ws.last_cut_clipboard = restore_clip;
    if ws.last_cut_clipboard.is_some() {
        ws.operations.batch_clipboard = None;
        ws.clipboard = None;
    }
    files_ext_request(
        this,
        index,
        ExtendedAction::Move {
            paths: outer.clone(),
            folder: target_folder.clone(),
        },
        json!({
            "action": "move",
            "paths": outer,
            "folder": target_folder,
        }),
        cx,
    );
}

pub(super) fn paste_batch_clipboard(
    this: &mut Workbench,
    index: usize,
    target_folder: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let clip = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        if ws.busy_any() {
            return;
        }
        if let Some(batch) = ws.operations.batch_clipboard.clone() {
            batch
        } else if let Some(single) = ws.clipboard.clone() {
            BatchClipboard {
                paths: vec![single.path],
                cut: single.cut,
            }
        } else {
            return;
        }
    };
    if clip.cut {
        let paths = clip.paths.clone();
        move_paths_to_folder(this, index, paths, target_folder, Some(clip), cx);
    } else {
        if find_self_contained_batch_target(&clip.paths, &target_folder).is_some() {
            let ws = this.live_files.projects.entry(index).or_default();
            ws.error = Some(Failure::Invalid);
            cx.notify();
            return;
        }
        let ws = this.live_files.projects.entry(index).or_default();
        ws.error = None;
        this.files_request(
            index,
            Action::Copy {
                folder: target_folder.clone(),
            },
            json!({
                "action": "copy",
                "paths": clip.paths,
                "folder": target_folder,
            }),
            cx,
        );
    }
}

pub(super) fn prompt_import_files(
    this: &mut Workbench,
    index: usize,
    folder: String,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: None,
    });
    cx.spawn(async move |this, cx| {
        let result = rx.await;
        _ = this.update(cx, |this, cx| match result {
            Ok(Ok(Some(paths))) if !paths.is_empty() => {
                enqueue_external_paths(this, index, folder, paths, cx);
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => {
                this.notice(
                    this.theme
                        .tr("Could not open the file picker.", "无法打开文件选择器。"),
                    cx,
                );
            }
        });
    })
    .detach();
}

pub(super) fn enqueue_external_paths(
    this: &mut Workbench,
    index: usize,
    folder: String,
    paths: Vec<PathBuf>,
    cx: &mut Context<Workbench>,
) {
    if paths.is_empty() || this.file_project_index() != Some(index) {
        return;
    }
    let local_actions = supports_local_file_actions(this, index);
    let target = if this.is_remote_workspace() {
        let Some(target) =
            this.remote_upload_target(this.panes.projects[index].key.clone(), folder.clone(), cx)
        else {
            return;
        };
        Some(target)
    } else {
        None
    };
    let place = if folder.is_empty() {
        this.panes
            .projects
            .get(index)
            .map(|p| {
                let bare = crate::files_live::strip_host_prefix(&p.key);
                file_name(&bare.replace('\\', "/")).to_owned()
            })
            .unwrap_or_default()
    } else {
        folder.clone()
    };

    // Inspect / read dropped files strictly off the UI thread.
    let task = cx.background_executor().spawn(async move {
        let mut items = Vec::new();
        let mut skipped_non_file = 0usize;
        let mut skipped_large = 0usize;
        for path in paths {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                skipped_non_file += 1;
                continue;
            };
            if meta.file_type().is_symlink() {
                skipped_non_file += 1;
                continue;
            }
            let is_dir = meta.is_dir();
            if !meta.is_file() && !(local_actions && is_dir) {
                skipped_non_file += 1;
                continue;
            }
            if !local_actions && meta.len() > MAX_UPLOAD_BYTES {
                skipped_large += 1;
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                skipped_non_file += 1;
                continue;
            };
            if let Some(target) = &target {
                let Ok(selection) =
                    kettu_host_core::desktop::ssh::workspace::uploads::Upload::select(
                        target.clone(),
                        &path,
                    )
                else {
                    skipped_non_file += 1;
                    continue;
                };
                items.push(UploadItem {
                    name,
                    folder_entry: false,
                    source: UploadSource::Remote(selection),
                });
            } else if local_actions {
                items.push(UploadItem {
                    name,
                    folder_entry: is_dir,
                    source: UploadSource::LocalPath(path.to_string_lossy().into_owned()),
                });
            } else {
                let Ok(bytes) = std::fs::read(&path) else {
                    skipped_non_file += 1;
                    continue;
                };
                if bytes.len() as u64 > MAX_UPLOAD_BYTES {
                    skipped_large += 1;
                    continue;
                }
                items.push(UploadItem {
                    name,
                    folder_entry: false,
                    source: UploadSource::Base64 {
                        size: bytes.len() as u64,
                        data: encode_base64(&bytes),
                    },
                });
            }
        }
        (items, skipped_non_file, skipped_large)
    });

    cx.spawn(async move |this, cx| {
        let (items, skipped_non_file, skipped_large) = task.await;
        _ = this.update(cx, |this, cx| {
            if this.file_project_index() != Some(index) {
                return;
            }
            if items.is_empty() {
                let msg = if skipped_large > 0 {
                    this.theme.tr(
                        "Files larger than 20 MB cannot be imported here.",
                        "大于 20 MB 的文件无法在此导入。",
                    )
                } else if skipped_non_file > 0 {
                    this.theme.tr(
                        "Only regular files can be imported here.",
                        "仅支持导入普通文件。",
                    )
                } else {
                    this.theme
                        .tr("No files selected to import.", "未选择可导入的文件。")
                };
                this.notice(msg, cx);
                return;
            }
            let ws = this.live_files.projects.entry(index).or_default();
            ws.upload.start(folder, place, items);
            pump_upload_queue(this, index, cx);
        });
    })
    .detach();
}

pub(super) fn pump_upload_queue(this: &mut Workbench, index: usize, cx: &mut Context<Workbench>) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let step = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        let tree = ws.tree.as_ref();
        ws.upload
            .next_step(|target| tree.is_some_and(|t| t.has_entry(target)))
    };
    match step {
        UploadStep::Idle | UploadStep::AskConflict(_) => {
            cx.notify();
        }
        UploadStep::Done(summary) => {
            if !summary.uploaded.is_empty()
                && let Some(ws) = this.live_files.projects.get_mut(&index)
            {
                ws.reset_tree();
                ws.changes_loaded = false;
            }
            this.notice(summary.notice(this.theme.zh), cx);
            cx.notify();
        }
        UploadStep::Send(req) => {
            let mut payload = json!({
                "action": "upload",
                "folder": req.folder,
                "name": req.name,
                "replace": req.replace,
            });
            match req.source {
                UploadSource::Remote(selection) => {
                    payload["uploadTicket"] = json!(selection.issue(req.replace));
                }
                UploadSource::LocalPath(local_path) => {
                    payload["localPath"] = json!(local_path);
                }
                UploadSource::Base64 { data, .. } => {
                    payload["dataBase64"] = json!(data);
                }
            }
            files_ext_request(
                this,
                index,
                ExtendedAction::Upload {
                    target_path: req.target_path,
                },
                payload,
                cx,
            );
        }
    }
}

pub(super) fn answer_upload_conflict(
    this: &mut Workbench,
    index: usize,
    choice: ReplaceChoice,
    apply_to_rest: bool,
    cx: &mut Context<Workbench>,
) {
    if let Some(ws) = this.live_files.projects.get_mut(&index) {
        ws.upload.answer_conflict(choice, apply_to_rest);
    }
    pump_upload_queue(this, index, cx);
}

pub(super) fn answer_unsaved_close(
    this: &mut Workbench,
    index: usize,
    answer: crate::files_live::UnsavedAnswer,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let current = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        ws.operations.unsaved_close.current.clone()
    };
    let Some(path) = current else {
        return;
    };
    match answer {
        crate::files_live::UnsavedAnswer::Cancel => {
            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                ws.operations.unsaved_close.clear();
            }
            cx.notify();
        }
        crate::files_live::UnsavedAnswer::Discard => {
            {
                let ws = this.live_files.projects.entry(index).or_default();
                ws.forget(&path);
                let next = ws.operations.unsaved_close.advance();
                let ui = &mut this.panes.files.per_project[index];
                if let Some(idx) = ui.tabs.iter().position(|t| t.path == path) {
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
                    } else {
                        this.focus.focus(window, cx);
                    }
                }
            }
            cx.notify();
        }
        crate::files_live::UnsavedAnswer::Save => {
            let conflicted = this.live_files.projects.get(&index).is_some_and(|ws| {
                ws.conflicts
                    .get(&path)
                    .is_some_and(|c| c.changed_on_disk)
                    || matches!(
                        ws.documents.get(&path),
                        Some(Document::Text(t)) if t.error == Some(Failure::Conflict) || t.disk_status.is_some()
                    )
            });
            if conflicted {
                this.notice(
                    this.theme.tr(
                        "Resolve the disk conflict before saving.",
                        "请先解决磁盘冲突后再保存。",
                    ),
                    cx,
                );
                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                    ws.operations.unsaved_close.clear();
                }
                cx.notify();
                return;
            }
            save(this, index, &path, cx);
        }
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(a >> 2) as usize] as char);
        out.push(TABLE[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        out.push(if chunk.len() >= 2 {
            TABLE[(((b & 0x0F) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() == 3 {
            TABLE[(c & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encoder_matches_standard_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn conflict_keep_mine_resolves_in_single_step_and_blocks_auto_save() {
        let mut conflict = ConflictState::default();
        conflict.apply_probe(
            Some("v1"),
            Ok(json!({ "kind": "text", "version": "v2", "size": 42, "redacted": false })),
        );
        assert!(conflict.changed_on_disk);
        assert!(conflict.can_keep_mine());
        assert!(!conflict.can_auto_save());
        // Single-step keep_mine yields verified disk version without extra confirm modal.
        assert_eq!(conflict.keep_mine().as_deref(), Some("v2"));
        assert!(!conflict.changed_on_disk);
        assert!(conflict.can_auto_save());
    }

    #[test]
    fn direct_delete_escalates_on_no_trash_without_losing_targets() {
        let mut prompt = DirectDeletePrompt::new(
            &[
                "src".to_owned(),
                "src/a.rs".to_owned(),
                "README.md".to_owned(),
            ],
            false,
            vec!["src/a.rs".to_owned()],
        )
        .expect("prompt");
        assert_eq!(prompt.paths, vec!["src", "README.md"]);
        assert!(!prompt.permanently);
        prompt.escalate_to_permanent();
        assert!(prompt.permanently);
        assert_eq!(prompt.paths, vec!["src", "README.md"]);
        assert_eq!(prompt.unsaved, vec!["src/a.rs"]);
    }

    #[test]
    fn infers_windows_vs_posix_case_rules_for_local_and_remote_roots() {
        assert!(is_windows_project_path(r"E:\code\Kettu"));
        assert!(is_windows_project_path(
            r"kettu-host:0123456789abcdef0123456789abcdef:C:\Users\dev\repo"
        ));
        assert!(!is_windows_project_path("/home/dev/repo"));
        assert!(!is_windows_project_path(
            "kettu-host:0123456789abcdef0123456789abcdef:/srv/repo"
        ));
    }
}
