//! Service request/response wiring, background file I/O, inline image decoding,
//! Bot memory CRUD, and upstream-aligned confirmations.

use std::path::{Path, PathBuf};

use gpui::{
    Context, ExternalPaths, PathPromptOptions, PromptButton, PromptLevel, Window, prelude::*,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use super::model::{
    BotMemoryEntry, BotMemoryListSnapshot, BotSpaceNeedsYouSummary, DetectedMigrationSource,
    FilePreviewSnapshot, FolderListSnapshot, HostTarget, ImportPreview, MAX_DROPPED_FILES,
    MAX_IMPORT_FILE_BYTES, MAX_IMPORT_FILES, MAX_IMPORT_TOTAL_BYTES, MAX_IMPORT_ZIP_BYTES,
    MAX_SPACE_ADD_BYTES, MemoryDocMode, MemoryDocView, MemoryProposal, MigrationScanSnapshot,
    PendingOp, PendingSlot, RichBotRequest, SpaceListSnapshot, SpaceSection, TasksSnapshot,
    decode_space_image_data_url, normalize_space_relative_path, space_parent_folder,
    validate_memory_draft,
};
use crate::{
    Page, Workbench,
    base64::encode_base64,
    bots_live::{LiveDetailTab, is_valid_bot_handle},
};

struct FolderReadResult {
    folder_name: String,
    files: Vec<Value>,
    skipped_symlinks: usize,
}

struct DroppedFilesRead {
    files: Vec<(String, String)>,
    skipped: usize,
    oversized: usize,
    truncated_count: usize,
}

fn read_folder_for_import(root: &Path) -> Result<FolderReadResult, &'static str> {
    let folder_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bot-folder")
        .to_owned();
    let mut files = Vec::new();
    let mut skipped_symlinks = 0usize;
    let mut total_bytes = 0usize;
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];

    while let Some((dir, rel_prefix, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let entries = std::fs::read_dir(&dir).map_err(|_| "read_failed")?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                skipped_symlinks += 1;
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.is_empty() || name == "." || name == ".." || name == ".git" {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name
            } else {
                format!("{rel_prefix}/{name}")
            };
            if meta.is_dir() {
                stack.push((path, rel, depth + 1));
            } else if meta.is_file() {
                if files.len() >= MAX_IMPORT_FILES {
                    break;
                }
                if meta.len() as usize > MAX_IMPORT_FILE_BYTES {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                if total_bytes.saturating_add(bytes.len()) > MAX_IMPORT_TOTAL_BYTES {
                    return Err("too_large");
                }
                total_bytes += bytes.len();
                files.push(json!({
                    "path": rel,
                    "base64": encode_base64(&bytes),
                }));
            }
        }
    }

    if files.is_empty() {
        return Err("empty");
    }
    Ok(FolderReadResult {
        folder_name,
        files,
        skipped_symlinks,
    })
}

fn read_dropped_space_files(paths: Vec<PathBuf>) -> DroppedFilesRead {
    let mut files = Vec::new();
    let mut skipped = 0usize;
    let mut oversized = 0usize;
    let mut truncated_count = 0usize;

    for path in paths {
        if files.len() >= MAX_DROPPED_FILES {
            truncated_count += 1;
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            skipped += 1;
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            skipped += 1;
            continue;
        }
        if meta.len() as usize > MAX_SPACE_ADD_BYTES {
            oversized += 1;
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            skipped += 1;
            continue;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            skipped += 1;
            continue;
        };
        files.push((name, encode_base64(&bytes)));
    }

    DroppedFilesRead {
        files,
        skipped,
        oversized,
        truncated_count,
    }
}

impl Workbench {
    #[allow(dead_code)]
    pub(crate) fn bot_space_needs_you_summary(&self, bot_id: &str) -> BotSpaceNeedsYouSummary {
        self.live_bots.space.needs_you_summary(bot_id)
    }

    #[allow(dead_code)]
    pub(crate) fn open_bot_space_section(
        &mut self,
        bot_id: &str,
        section: SpaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bot_id = bot_id.trim().to_owned();
        if bot_id.is_empty() {
            return;
        }
        self.navigate(Page::Bots, window, cx);
        self.ensure_live_bots_loaded(cx);
        self.select_live_bot(bot_id.clone(), window, cx);
        self.live_bots.detail_tab = LiveDetailTab::Space;
        self.live_bots.space.section = section;
        self.ensure_bot_space_loaded(&bot_id, window, cx);
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn open_bot_memory_section(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_bot_space_section(bot_id, SpaceSection::Memory, window, cx);
    }

    #[allow(dead_code)]
    pub(crate) fn open_bot_memory_create(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bot_id = bot_id.trim().to_owned();
        if bot_id.is_empty() {
            return;
        }
        self.open_bot_space_section(&bot_id, SpaceSection::Memory, window, cx);
        self.begin_create_bot_memory(&bot_id, window, cx);
    }

    pub(crate) fn ensure_bot_space_loaded(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bot_space_inputs(window, cx);
        let switching = self.live_bots.space.bot_id.as_deref() != Some(bot_id);
        if switching {
            self.live_bots.space.reset_for_bot(bot_id);
            if let Some(input) = self.live_bots.space.file_search_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
            if let Some(input) = self.live_bots.space.memory_search_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
            if let Some(input) = self.live_bots.space.handoff_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
        }

        if self.live_bots.space.dirty_space
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::SpaceList { .. }))
        {
            self.live_bots.space.dirty_space = false;
            self.send_space_op(
                json!({ "action": "space.list", "botId": bot_id }),
                PendingOp::SpaceList {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        if self.live_bots.space.dirty_tasks
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::ListTasks { .. }))
        {
            self.live_bots.space.dirty_tasks = false;
            self.send_space_op(
                json!({ "action": "space.listTasks", "botId": bot_id }),
                PendingOp::ListTasks {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        if self.live_bots.space.dirty_proposals
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::MemoryProposals { .. }))
        {
            self.live_bots.space.dirty_proposals = false;
            self.send_space_op(
                json!({ "action": "space.memoryProposals", "botId": bot_id }),
                PendingOp::MemoryProposals {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        if self.live_bots.space.dirty_memory
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::MemoryList { .. }))
        {
            self.live_bots.space.dirty_memory = false;
            self.send_space_op(
                json!({ "action": "space.memoryList", "botId": bot_id }),
                PendingOp::MemoryList {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
    }

    fn ensure_bot_space_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.live_bots.space.file_search_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t.tr("Search files…", "搜索文件…"))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.file_search_input = Some(ent);
        }
        if self.live_bots.space.memory_search_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t.tr("Search memories…", "搜索记忆…"))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.memory_search_input = Some(ent);
        }
        if self.live_bots.space.memory_title_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t.tr("Memory title", "记忆标题"))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.memory_title_input = Some(ent);
        }
        if self.live_bots.space.memory_desc_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Short summary for the memory index", "供索引检索的简短摘要"))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.memory_desc_input = Some(ent);
        }
        if self.live_bots.space.memory_body_input.is_none() {
            let ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(6, 18)
                    .placeholder(t.tr(
                        "Write facts, rules, or references this Bot should remember…",
                        "写下需要此 Bot 长期记住的事实、约定或参考内容…",
                    ))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.memory_body_input = Some(ent);
        }
        if self.live_bots.space.handoff_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Describe the task to hand off…", "输入要交接的任务说明…"))
            });
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.handoff_input = Some(ent);
        }
        if self.live_bots.space.import_name_input.is_none() {
            let ent =
                cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Bot name", "Bot 名称")));
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.import_name_input = Some(ent);
        }
        if self.live_bots.space.import_handle_input.is_none() {
            let ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("bot-handle", "bot-代号")));
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_bots.space.subscriptions.push(sub);
            self.live_bots.space.import_handle_input = Some(ent);
        }
    }

    pub(super) fn send_space_op(&mut self, payload: Value, op: PendingOp, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service("bots", row_id, payload, cx) {
            self.live_bots
                .space
                .pending
                .insert(token, PendingSlot { row_id, op });
            cx.notify();
        }
    }

    pub(super) fn refresh_bot_space(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        self.live_bots.space.error = None;
        self.send_space_op(
            json!({ "action": "space.list", "botId": bot_id }),
            PendingOp::SpaceList {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
        if let Some(folder) = self.live_bots.space.current_folder.clone() {
            self.send_space_op(
                json!({ "action": "space.folderList", "botId": bot_id, "path": folder }),
                PendingOp::FolderList {
                    bot_id: bot_id.to_owned(),
                    path: folder,
                },
                cx,
            );
        }
        self.send_space_op(
            json!({ "action": "space.listTasks", "botId": bot_id }),
            PendingOp::ListTasks {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
        self.send_space_op(
            json!({ "action": "space.memoryProposals", "botId": bot_id }),
            PendingOp::MemoryProposals {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
        self.refresh_bot_memories(bot_id, None, cx);
    }

    pub(super) fn clear_space_preview(&mut self) {
        self.live_bots.space.preview_file = None;
        self.live_bots.space.preview_image = None;
        self.live_bots.space.preview_image_path = None;
        self.live_bots.space.preview_image_decoding = false;
        self.live_bots.space.pending_preview_path = None;
    }

    pub(super) fn open_space_folder(
        &mut self,
        bot_id: &str,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.clear_space_preview();
        self.live_bots.space.current_folder = path.clone();
        self.live_bots.space.folder_list = None;
        if let Some(folder) = path {
            self.send_space_op(
                json!({ "action": "space.folderList", "botId": bot_id, "path": folder }),
                PendingOp::FolderList {
                    bot_id: bot_id.to_owned(),
                    path: folder,
                },
                cx,
            );
        } else {
            self.send_space_op(
                json!({ "action": "space.list", "botId": bot_id }),
                PendingOp::SpaceList {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn read_space_file(&mut self, bot_id: &str, path: String, cx: &mut Context<Self>) {
        self.clear_space_preview();
        self.live_bots.space.pending_preview_path = Some(path.clone());
        self.send_space_op(
            json!({ "action": "space.read", "botId": bot_id, "path": path }),
            PendingOp::SpaceRead {
                bot_id: bot_id.to_owned(),
                path,
            },
            cx,
        );
    }

    /// Navigates to `bot_id`'s Space Files tab and opens the inline preview for `path`.
    pub(crate) fn open_live_bot_space_file(
        &mut self,
        bot_id: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bot_id = bot_id.trim().to_owned();
        if bot_id.is_empty() {
            return;
        }
        self.navigate(Page::Bots, window, cx);
        self.ensure_live_bots_loaded(cx);
        self.select_live_bot(bot_id.clone(), window, cx);
        self.live_bots.detail_tab = LiveDetailTab::Space;
        self.live_bots.space.section = SpaceSection::Files;
        self.ensure_bot_space_loaded(&bot_id, window, cx);

        let Some(normalized) = normalize_space_relative_path(&path) else {
            self.live_bots.space.error = Some("invalid_path".into());
            cx.notify();
            return;
        };
        let parent = space_parent_folder(&normalized);
        self.live_bots.space.error = None;
        self.clear_space_preview();
        self.live_bots.space.current_folder = parent.clone();
        self.live_bots.space.folder_list = None;
        if let Some(folder) = parent {
            self.send_space_op(
                json!({ "action": "space.folderList", "botId": bot_id, "path": folder }),
                PendingOp::FolderList {
                    bot_id: bot_id.clone(),
                    path: folder,
                },
                cx,
            );
        }
        self.read_space_file(&bot_id, normalized, cx);
        cx.notify();
    }

    pub(super) fn reveal_space_path(
        &mut self,
        bot_id: &str,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({ "action": "space.reveal", "botId": bot_id });
        if let Some(p) = path {
            payload["path"] = json!(p);
        }
        self.send_space_op(
            payload,
            PendingOp::SpaceReveal {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn pick_and_add_space_file(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live_bots.space.local_busy {
            return;
        }
        let t = self.theme;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.live_bots.space.local_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => Some(paths.remove(0)),
                _ => None,
            };
            let Some(path) = chosen else {
                let _ = this.update(cx, |app, cx| {
                    app.live_bots.space.local_busy = false;
                    cx.notify();
                });
                return;
            };
            let read_res = cx
                .background_executor()
                .spawn(async move {
                    let meta = std::fs::symlink_metadata(&path).map_err(|_| "read_failed")?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err("invalid_file");
                    }
                    if meta.len() as usize > MAX_SPACE_ADD_BYTES {
                        return Err("too_large");
                    }
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or("invalid_file")?
                        .to_owned();
                    let bytes = std::fs::read(&path).map_err(|_| "read_failed")?;
                    Ok((name, encode_base64(&bytes)))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_bots.space.local_busy = false;
                match read_res {
                    Ok((name, base64)) => {
                        app.send_space_op(
                            json!({
                                "action": "space.add",
                                "botId": bot_id,
                                "name": name,
                                "base64": base64,
                            }),
                            PendingOp::SpaceAdd { bot_id },
                            cx,
                        );
                    }
                    Err("too_large") => app.notice(
                        t.tr(
                            "File exceeds the 8 MB upload limit.",
                            "文件超过 8 MB 上传上限。",
                        ),
                        cx,
                    ),
                    Err(_) => app.notice(
                        t.tr("Could not read the selected file.", "无法读取所选文件。"),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn upload_dropped_space_files(
        &mut self,
        bot_id: String,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        let dropped = paths.paths().to_vec();
        if dropped.is_empty() || self.live_bots.space.local_busy {
            return;
        }
        let t = self.theme;
        self.live_bots.space.local_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { read_dropped_space_files(dropped) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.live_bots.space.local_busy = false;
                if result.files.is_empty() {
                    if result.oversized > 0 {
                        app.notice(
                            t.tr(
                                "Dropped file exceeds the 8 MB upload limit.",
                                "拖入的文件超过 8 MB 上传上限。",
                            ),
                            cx,
                        );
                    } else {
                        app.notice(
                            t.tr(
                                "Drop regular files to add them to this Bot's workspace.",
                                "请拖入普通文件以添加到 Bot 工作区。",
                            ),
                            cx,
                        );
                    }
                    cx.notify();
                    return;
                }
                for (name, base64) in result.files {
                    app.send_space_op(
                        json!({
                            "action": "space.add",
                            "botId": bot_id,
                            "name": name,
                            "base64": base64,
                        }),
                        PendingOp::SpaceAdd {
                            bot_id: bot_id.clone(),
                        },
                        cx,
                    );
                }
                let ignored = result.skipped + result.oversized + result.truncated_count;
                if ignored > 0 {
                    app.notice(
                        if t.zh {
                            format!(
                                "已跳过 {ignored} 个文件夹、超限或超出单次上限（{MAX_DROPPED_FILES} 个）的条目。"
                            )
                        } else {
                            format!(
                                "Skipped {ignored} folder, oversized, or excess item(s) (max {MAX_DROPPED_FILES} files per drop)."
                            )
                        },
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Single-file or folder deletion runs immediately without an extra modal,
    /// matching upstream `BotSpaceSection` (`space.clean` with `path`).
    pub(super) fn clean_space_item(&mut self, bot_id: &str, path: String, cx: &mut Context<Self>) {
        self.send_space_op(
            json!({
                "action": "space.clean",
                "botId": bot_id,
                "path": path,
            }),
            PendingOp::SpaceClean {
                bot_id: bot_id.to_owned(),
                path: Some(path),
            },
            cx,
        );
    }

    /// Clearing the entire Bot workspace keeps an explicit confirmation dialog.
    pub(super) fn confirm_clean_space_all(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let prompt = window.prompt(
            PromptLevel::Warning,
            t.tr("Clear Bot workspace?", "清空 Bot 工作区？"),
            Some(t.tr(
                "All files inside this Bot's workspace will be permanently deleted.",
                "该 Bot 工作区内的全部文件都会永久删除，无法找回。",
            )),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Delete", "删除")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    app.send_space_op(
                        json!({
                            "action": "space.clean",
                            "botId": bot_id,
                            "confirmed": true,
                        }),
                        PendingOp::SpaceClean { bot_id, path: None },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn save_preview_text_locally(
        &mut self,
        file_name: String,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let dir = std::env::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let dialog = cx.prompt_for_new_path(&dir, Some(&file_name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = dialog.await else {
                return;
            };
            let ok = cx
                .background_executor()
                .spawn(async move { std::fs::write(&dest, content).is_ok() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.notice(
                    if ok {
                        t.tr("Saved file.", "已保存文件。")
                    } else {
                        t.tr("Could not save file.", "保存文件失败。")
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(super) fn answer_memory_proposal(
        &mut self,
        bot_id: &str,
        session_id: String,
        entry_id: String,
        decision: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.answerMemoryProposal",
                "botId": bot_id,
                "sessionId": session_id,
                "entryId": entry_id,
                "decision": decision,
            }),
            PendingOp::AnswerProposal {
                bot_id: bot_id.to_owned(),
                entry_id,
            },
            cx,
        );
    }

    pub(super) fn refresh_bot_memories(
        &mut self,
        bot_id: &str,
        query: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({ "action": "space.memoryList", "botId": bot_id });
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            payload["query"] = json!(q);
        }
        self.send_space_op(
            payload,
            PendingOp::MemoryList {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn open_bot_memory_entry(
        &mut self,
        bot_id: &str,
        entry: BotMemoryEntry,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = entry.id.clone();
        self.live_bots.space.memory_doc = Some(MemoryDocView {
            mode: MemoryDocMode::Read,
            entry_id: Some(id.clone()),
            entry: Some(entry),
        });
        self.live_bots.space.memory_doc_loading = true;
        self.send_space_op(
            json!({
                "action": "space.memoryGet",
                "botId": bot_id,
                "id": id,
            }),
            PendingOp::MemoryGet {
                bot_id: bot_id.to_owned(),
                id,
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn begin_create_bot_memory(
        &mut self,
        _bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bot_space_inputs(window, cx);
        if let Some(ent) = self.live_bots.space.memory_title_input.clone() {
            ent.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        if let Some(ent) = self.live_bots.space.memory_desc_input.clone() {
            ent.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        if let Some(ent) = self.live_bots.space.memory_body_input.clone() {
            ent.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        self.live_bots.space.section = SpaceSection::Memory;
        self.live_bots.space.memory_doc_loading = false;
        self.live_bots.space.memory_doc = Some(MemoryDocView {
            mode: MemoryDocMode::Create,
            entry_id: None,
            entry: None,
        });
        cx.notify();
    }

    pub(super) fn begin_edit_bot_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_bot_space_inputs(window, cx);
        let Some(entry) = self
            .live_bots
            .space
            .memory_doc
            .as_ref()
            .and_then(|d| d.entry.clone())
        else {
            return;
        };
        if let Some(ent) = self.live_bots.space.memory_title_input.clone() {
            let title = entry.title.clone();
            ent.update(cx, |st, cx| st.set_value(title, window, cx));
        }
        if let Some(ent) = self.live_bots.space.memory_desc_input.clone() {
            let desc = entry.description.clone();
            ent.update(cx, |st, cx| st.set_value(desc, window, cx));
        }
        if let Some(ent) = self.live_bots.space.memory_body_input.clone() {
            let body = entry.body.clone();
            ent.update(cx, |st, cx| st.set_value(body, window, cx));
        }
        if let Some(doc) = self.live_bots.space.memory_doc.as_mut() {
            doc.mode = MemoryDocMode::Edit;
        }
        cx.notify();
    }

    pub(super) fn save_bot_memory_doc(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.live_bots.space.memory_doc.clone() else {
            return;
        };
        let title = self
            .live_bots
            .space
            .memory_title_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let description = self
            .live_bots
            .space
            .memory_desc_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let body = self
            .live_bots
            .space
            .memory_body_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if let Err(code) = validate_memory_draft(&title, &description, &body) {
            self.live_bots.space.error = Some(code.to_owned());
            cx.notify();
            return;
        }

        let created = doc.mode == MemoryDocMode::Create;
        let existing_id = if created {
            None
        } else {
            doc.entry
                .as_ref()
                .map(|e| e.id.clone())
                .or_else(|| doc.entry_id.clone())
        };
        let expected_updated_at = if created {
            None
        } else {
            doc.entry
                .as_ref()
                .map(|e| e.updated_at)
                .filter(|ts| *ts > 0)
        };

        let mut payload = json!({
            "action": "space.memorySave",
            "botId": bot_id,
            "id": existing_id,
            "title": title.trim(),
            "description": description.trim(),
            "body": body.trim(),
        });
        if let Some(ts) = expected_updated_at {
            payload["expectedUpdatedAt"] = json!(ts);
        }
        self.send_space_op(
            payload,
            PendingOp::MemorySave {
                bot_id: bot_id.to_owned(),
                created,
            },
            cx,
        );
    }

    pub(super) fn confirm_delete_bot_memory(
        &mut self,
        bot_id: String,
        entry: BotMemoryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let title = if t.zh {
            format!("删除记忆「{}」？", entry.title)
        } else {
            format!("Delete memory \"{}\"?", entry.title)
        };
        let detail = t.tr(
            "This Bot will no longer recall this memory in future chats or work sessions.",
            "删除后，此 Bot 在后续对话与工作会话中将不再记得该条目。",
        );
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Delete", "删除")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    let mut payload = json!({
                        "action": "space.memoryRemove",
                        "botId": bot_id,
                        "id": entry.id,
                        "confirmed": true,
                    });
                    if entry.updated_at > 0 {
                        payload["expectedUpdatedAt"] = json!(entry.updated_at);
                    }
                    app.send_space_op(
                        payload,
                        PendingOp::MemoryRemove {
                            bot_id,
                            id: entry.id,
                        },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn send_delivery_action(
        &mut self,
        bot_id: &str,
        request_id: String,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.deliveryAction",
                "botId": bot_id,
                "requestId": request_id,
                "deliveryAction": action,
            }),
            PendingOp::DeliveryAction {
                bot_id: bot_id.to_owned(),
                request_id,
            },
            cx,
        );
    }

    pub(super) fn send_retry_pending(
        &mut self,
        bot_id: &str,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.retryPending",
                "botId": bot_id,
                "requestId": request_id,
            }),
            PendingOp::RetryPending {
                bot_id: bot_id.to_owned(),
                request_id,
            },
            cx,
        );
    }

    pub(super) fn send_move_to_front(
        &mut self,
        bot_id: &str,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.moveToFront",
                "botId": bot_id,
                "requestId": request_id,
            }),
            PendingOp::MoveToFront {
                bot_id: bot_id.to_owned(),
                request_id,
            },
            cx,
        );
    }

    pub(super) fn send_move_request(
        &mut self,
        bot_id: &str,
        request_id: String,
        host_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.moveRequest",
                "botId": bot_id,
                "requestId": request_id,
                "hostId": host_id,
            }),
            PendingOp::MoveRequest {
                bot_id: bot_id.to_owned(),
                request_id,
            },
            cx,
        );
    }

    pub(super) fn send_archive_done(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        self.send_space_op(
            json!({ "action": "space.archiveDone", "botId": bot_id }),
            PendingOp::ArchiveDone {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn send_space_archive(
        &mut self,
        bot_id: &str,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        self.send_space_op(
            json!({
                "action": "space.archiveRequests",
                "botId": bot_id,
                "requestIds": ids,
            }),
            PendingOp::ArchiveRequests {
                bot_id: bot_id.to_owned(),
                ids,
            },
            cx,
        );
    }

    pub(super) fn send_space_unarchive(
        &mut self,
        bot_id: &str,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        self.send_space_op(
            json!({
                "action": "space.unarchiveRequests",
                "botId": bot_id,
                "requestIds": ids,
            }),
            PendingOp::UnarchiveRequests {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn cleanup_space_request(
        &mut self,
        bot_id: String,
        req: &RichBotRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let req_id = req.id.clone();
        if !req.needs_cleanup_confirm {
            self.send_space_op(
                json!({
                    "action": "space.cleanupRequests",
                    "botId": bot_id,
                    "requestIds": [req_id],
                }),
                PendingOp::CleanupRequests { bot_id },
                cx,
            );
            return;
        }

        let t = self.theme;
        let title = t.tr("Stop and clean up task?", "确认停止并清理此任务？");
        let detail = if req.has_undelivered_worktree {
            match req.branch.as_deref() {
                Some(b) if t.zh => format!(
                    "将停止残余会话、删除未交付工作树 {b}，并将此任务清理出清单。"
                ),
                Some(b) => format!(
                    "Stops any residual session, removes undelivered worktree {b}, and clears this task from the list."
                ),
                None => t
                    .tr(
                        "Stops any residual session, removes the undelivered worktree, and clears this task.",
                        "将停止残余会话、删除未交付工作树，并将此任务清理出清单。",
                    )
                    .to_owned(),
            }
        } else {
            t.tr(
                "Stops active execution, cancels pending approvals, and removes this task from the list.",
                "将立即停止运行、取消待批请求，并将此任务清理出清单。",
            )
            .to_owned()
        };
        let prompt = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Stop & clean up", "确认停止并清理")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    app.send_space_op(
                        json!({
                            "action": "space.cleanupRequests",
                            "botId": bot_id,
                            "requestIds": [req_id],
                            "confirmed": true,
                        }),
                        PendingOp::CleanupRequests { bot_id },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn confirm_delete_requests(
        &mut self,
        bot_id: String,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        let t = self.theme;
        let count = ids.len();
        let title = if t.zh {
            format!("永久删除 {count} 条工作记录？")
        } else if count == 1 {
            "Permanently delete 1 work record?".to_owned()
        } else {
            format!("Permanently delete {count} work records?")
        };
        let detail = t.tr(
            "These records and their linked archived work sessions will be permanently deleted.",
            "这些记录和对应的归档会话会一起永久删掉，找不回来。",
        );
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Delete", "删除")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    app.send_space_op(
                        json!({
                            "action": "space.deleteRequests",
                            "botId": bot_id,
                            "requestIds": ids,
                            "confirmed": true,
                        }),
                        PendingOp::DeleteRequests { bot_id },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn confirm_copy_as_my_session(
        &mut self,
        bot_id: String,
        request_id: String,
        project_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let detail = if project_name.is_empty() {
            t.tr(
                "Creates a new user-owned session with the full conversation and stops the Bot's original work session.",
                "你会得到带完整对话的新会话，由你继续；Bot 的原工作会话会停止并留在它名下。",
            )
            .to_owned()
        } else if t.zh {
            format!(
                "你会在「{project_name}」里得到带完整对话的新会话，由你继续；Bot 的原会话会停止并留在它名下。"
            )
        } else {
            format!(
                "Creates a new user-owned session in \"{project_name}\" with the full conversation and stops the Bot's original session."
            )
        };
        let prompt = window.prompt(
            PromptLevel::Info,
            t.tr("Copy as my own session?", "复制为你自己的会话？"),
            Some(&detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Copy", "复制")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |app, cx| {
                    app.send_space_op(
                        json!({
                            "action": "space.copyAsMySession",
                            "botId": bot_id,
                            "requestId": request_id,
                            "confirmed": true,
                        }),
                        PendingOp::CopyAsMySession { bot_id },
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub(super) fn send_detach_session(
        &mut self,
        bot_id: &str,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.detachSession",
                "botId": bot_id,
                "requestId": request_id,
            }),
            PendingOp::DetachSession {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn submit_bot_handoff(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let Some(target_id) = self.live_bots.space.handoff_target_bot_id.clone() else {
            return;
        };
        let text = self
            .live_bots
            .space
            .handoff_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if text.is_empty() {
            return;
        }
        self.send_space_op(
            json!({
                "action": "space.handoff",
                "botId": bot_id,
                "targetBotId": target_id,
                "text": text,
            }),
            PendingOp::Handoff {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn refresh_space_targets(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        self.send_space_op(
            json!({ "action": "space.listTargets", "botId": bot_id, "force": true }),
            PendingOp::ListTargets {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    pub(super) fn pick_import_zip(&mut self, cx: &mut Context<Self>) {
        if self.live_bots.space.local_busy {
            return;
        }
        let t = self.theme;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.live_bots.space.local_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => Some(paths.remove(0)),
                _ => None,
            };
            let Some(path) = chosen else {
                let _ = this.update(cx, |app, cx| {
                    app.live_bots.space.local_busy = false;
                    cx.notify();
                });
                return;
            };
            let res = cx
                .background_executor()
                .spawn(async move {
                    let meta = std::fs::symlink_metadata(&path).map_err(|_| "read_failed")?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err("invalid");
                    }
                    if meta.len() as usize > MAX_IMPORT_ZIP_BYTES {
                        return Err("too_large");
                    }
                    let label = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("bot.zip")
                        .to_owned();
                    let bytes = std::fs::read(&path).map_err(|_| "read_failed")?;
                    Ok((label, encode_base64(&bytes)))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_bots.space.local_busy = false;
                match res {
                    Ok((label, base64)) => {
                        app.send_space_op(
                            json!({
                                "action": "space.inspectImport",
                                "kind": "zip",
                                "label": label,
                                "base64": base64,
                            }),
                            PendingOp::InspectImport,
                            cx,
                        );
                    }
                    Err("too_large") => app.notice(
                        t.tr(
                            "The .zip archive exceeds the 8 MB import limit.",
                            "所选 .zip 归档超过 8 MB 导入上限。",
                        ),
                        cx,
                    ),
                    Err(_) => app.notice(
                        t.tr(
                            "Could not read the selected .zip file.",
                            "无法读取所选 .zip 文件。",
                        ),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn pick_import_folder(&mut self, cx: &mut Context<Self>) {
        if self.live_bots.space.local_busy {
            return;
        }
        let t = self.theme;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        self.live_bots.space.local_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => Some(paths.remove(0)),
                _ => None,
            };
            let Some(path) = chosen else {
                let _ = this.update(cx, |app, cx| {
                    app.live_bots.space.local_busy = false;
                    cx.notify();
                });
                return;
            };
            let res = cx
                .background_executor()
                .spawn(async move { read_folder_for_import(&path) })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_bots.space.local_busy = false;
                match res {
                    Ok(folder) => {
                        app.send_space_op(
                            json!({
                                "action": "space.inspectImport",
                                "kind": "folder",
                                "label": folder.folder_name,
                                "files": folder.files,
                                "skippedSymlinks": folder.skipped_symlinks,
                            }),
                            PendingOp::InspectImport,
                            cx,
                        );
                    }
                    Err("too_large") => app.notice(
                        t.tr(
                            "Folder contents exceed the 10 MB import limit.",
                            "所选文件夹内容超过 10 MB 导入上限。",
                        ),
                        cx,
                    ),
                    Err(_) => app.notice(
                        t.tr(
                            "No importable Bot files (bot.json, ROLE.md, SOUL.md) found in folder.",
                            "文件夹中未找到可导入的 Bot 文件（bot.json、ROLE.md 或 SOUL.md）。",
                        ),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn detect_migration_sources(&mut self, cx: &mut Context<Self>) {
        self.send_space_op(
            json!({ "action": "space.migrationDetect" }),
            PendingOp::MigrationDetect,
            cx,
        );
    }

    pub(super) fn scan_migration_source(&mut self, source: String, cx: &mut Context<Self>) {
        self.send_space_op(
            json!({ "action": "space.migrationScan", "source": source }),
            PendingOp::MigrationScan,
            cx,
        );
    }

    pub(super) fn apply_migration_bot(
        &mut self,
        plan_id: String,
        bot_id: String,
        name: String,
        handle: String,
        cx: &mut Context<Self>,
    ) {
        self.send_space_op(
            json!({
                "action": "space.migrationApply",
                "planId": plan_id,
                "botId": bot_id,
                "name": name,
                "handle": handle,
                "confirmed": true,
            }),
            PendingOp::MigrationApply,
            cx,
        );
    }

    pub(super) fn apply_staged_import(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.live_bots.space.import_preview.clone() else {
            return;
        };
        let name = self
            .live_bots
            .space
            .import_name_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| preview.proposed_name.clone());
        let handle = self
            .live_bots
            .space
            .import_handle_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| preview.proposed_handle.clone());
        if !is_valid_bot_handle(&handle) {
            self.notice(
                self.theme.tr(
                    "Handle must start with a lowercase letter or digit and use only a-z, 0-9, - or _.",
                    "代号须以小写字母或数字开头，且只能包含小写字母、数字、- 和 _。",
                ),
                cx,
            );
            return;
        }
        let mut payload = json!({
            "action": "space.applyImport",
            "importId": preview.import_id,
            "name": name,
            "handle": handle,
            "confirmed": true,
        });
        if let Some(agent_id) = preview.agent_id {
            payload["agentId"] = json!(agent_id);
        }
        self.send_space_op(payload, PendingOp::ApplyImport, cx);
    }

    pub(crate) fn receive_bot_space(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if let Ok(val) = result
                && let Some(event) = val["event"].as_str()
            {
                let active_bot = self.live_bots.space.bot_id.as_deref();
                match event {
                    "space.memoryProposals" => {
                        if let Some(bid) = val["botId"].as_str()
                            && active_bot == Some(bid)
                            && let Ok(props) = serde_json::from_value::<Vec<MemoryProposal>>(
                                val["proposals"].clone(),
                            )
                        {
                            self.live_bots.space.proposals = props;
                            self.live_bots.space.dirty_proposals = false;
                            cx.notify();
                        }
                    }
                    "space.memoryChanged" => {
                        if let Some(bid) = val["botId"].as_str()
                            && active_bot == Some(bid)
                        {
                            let bid_owned = bid.to_owned();
                            self.live_bots.space.dirty_memory = true;
                            if !self
                                .live_bots
                                .space
                                .has_pending_op(|op| matches!(op, PendingOp::MemoryList { .. }))
                            {
                                self.live_bots.space.dirty_memory = false;
                                self.refresh_bot_memories(&bid_owned, None, cx);
                            }
                            cx.notify();
                        }
                    }
                    "requestChanged" | "requestsRemoved" => {
                        self.live_bots.space.dirty_tasks = true;
                        cx.notify();
                    }
                    "botChanged" => {
                        self.live_bots.space.dirty_space = true;
                        self.live_bots.space.dirty_tasks = true;
                        cx.notify();
                    }
                    "botRemoved" => {
                        if let Some(bid) = val["botId"].as_str()
                            && active_bot == Some(bid)
                        {
                            self.live_bots.space.bot_id = None;
                            self.live_bots.space.space_list = None;
                            self.clear_space_preview();
                            self.live_bots.space.tasks = None;
                            self.live_bots.space.proposals.clear();
                            self.live_bots.space.memory_list = None;
                            self.live_bots.space.memory_doc = None;
                            self.live_bots.space.memory_doc_loading = false;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }
            return false;
        }

        let Some(slot) = self.live_bots.space.pending.remove(&token) else {
            return false;
        };
        if slot.row_id != id {
            return true;
        }

        let t = self.theme;
        let val = match result {
            Ok(v) => v,
            Err(code) => {
                match &slot.op {
                    PendingOp::SpaceRead { path, .. }
                        if self.live_bots.space.pending_preview_path.as_deref()
                            == Some(path.as_str()) =>
                    {
                        self.live_bots.space.pending_preview_path = None;
                    }
                    PendingOp::MemoryGet { .. } => {
                        self.live_bots.space.memory_doc_loading = false;
                    }
                    _ => {}
                }
                self.live_bots.space.error = Some(code.clone());
                cx.notify();
                return true;
            }
        };

        self.live_bots.space.error = None;
        let current_bot = self.live_bots.space.bot_id.clone();

        match slot.op {
            PendingOp::SpaceList { bot_id } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(snap) = serde_json::from_value::<SpaceListSnapshot>(val.clone())
                    && snap.bot_id == bot_id
                {
                    self.live_bots.space.space_list = Some(snap);
                }
            }
            PendingOp::FolderList { bot_id, path } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && self.live_bots.space.current_folder.as_deref() == Some(path.as_str())
                    && let Ok(snap) = serde_json::from_value::<FolderListSnapshot>(val.clone())
                    && snap.bot_id == bot_id
                {
                    self.live_bots.space.folder_list = Some(snap);
                }
            }
            PendingOp::SpaceRead { bot_id, path } => {
                if self.live_bots.space.pending_preview_path.as_deref() == Some(path.as_str()) {
                    self.live_bots.space.pending_preview_path = None;
                }
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(snap) = serde_json::from_value::<FilePreviewSnapshot>(val.clone())
                    && snap.bot_id == bot_id
                    && snap.path == path
                {
                    let image_url = snap.image_data_url.clone();
                    self.live_bots.space.preview_file = Some(snap);
                    self.live_bots.space.preview_image = None;
                    self.live_bots.space.preview_image_path = None;
                    self.live_bots.space.preview_image_decoding = false;

                    if let Some(url) = image_url {
                        let decode_bot = bot_id.clone();
                        let decode_path = path.clone();
                        self.live_bots.space.preview_image_path = Some(decode_path.clone());
                        self.live_bots.space.preview_image_decoding = true;
                        cx.spawn(async move |this, cx| {
                            let decoded = cx
                                .background_executor()
                                .spawn(async move { decode_space_image_data_url(&url) })
                                .await;
                            let _ = this.update(cx, |app, cx| {
                                let still_viewing = app.live_bots.space.bot_id.as_deref()
                                    == Some(decode_bot.as_str())
                                    && app
                                        .live_bots
                                        .space
                                        .preview_file
                                        .as_ref()
                                        .is_some_and(|p| p.path == decode_path);
                                if still_viewing {
                                    app.live_bots.space.preview_image_decoding = false;
                                    app.live_bots.space.preview_image = decoded;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                }
            }
            PendingOp::SpaceAdd { bot_id } => {
                self.notice(
                    t.tr("File added to Bot inbox.", "已将文件添加到 Bot 工作区。"),
                    cx,
                );
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.refresh_bot_space(&bot_id, cx);
                }
            }
            PendingOp::SpaceClean { bot_id, path } => {
                let removed = val["removed"].as_u64().unwrap_or(0);
                if self
                    .live_bots
                    .space
                    .preview_file
                    .as_ref()
                    .is_some_and(|f| path.as_deref() == Some(f.path.as_str()) || path.is_none())
                {
                    self.clear_space_preview();
                }
                self.notice(
                    if t.zh {
                        format!("已清理 {removed} 项工作区内容。")
                    } else {
                        format!("Removed {removed} workspace item(s).")
                    },
                    cx,
                );
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.refresh_bot_space(&bot_id, cx);
                }
            }
            PendingOp::SpaceReveal { bot_id } => {
                if val["botId"].as_str() == Some(bot_id.as_str())
                    && val["ok"].as_bool() != Some(true)
                {
                    self.notice(
                        t.tr(
                            "Could not open this folder in the local file manager.",
                            "无法在本机文件管理器中打开该目录。",
                        ),
                        cx,
                    );
                }
            }
            PendingOp::MemoryProposals { bot_id } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(props) =
                        serde_json::from_value::<Vec<MemoryProposal>>(val["proposals"].clone())
                {
                    self.live_bots.space.proposals = props;
                }
            }
            PendingOp::AnswerProposal { bot_id, .. } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(props) =
                        serde_json::from_value::<Vec<MemoryProposal>>(val["proposals"].clone())
                {
                    self.live_bots.space.proposals = props;
                }
                let remembered = val["decision"].as_str() == Some("remember");
                if remembered {
                    self.live_bots.dirty = true;
                    if current_bot.as_deref() == Some(bot_id.as_str()) {
                        self.refresh_bot_memories(&bot_id, None, cx);
                    }
                }
                self.notice(
                    if remembered {
                        t.tr("Saved proposed memory to Bot.", "已记下该条 Bot 记忆。")
                    } else {
                        t.tr("Skipped proposed memory.", "已忽略该条记忆提议。")
                    },
                    cx,
                );
            }
            PendingOp::MemoryList { bot_id } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(snap) = serde_json::from_value::<BotMemoryListSnapshot>(val.clone())
                    && snap.bot_id == bot_id
                {
                    self.live_bots.space.memory_list = Some(snap);
                }
            }
            PendingOp::MemoryGet { bot_id, id } => {
                self.live_bots.space.memory_doc_loading = false;
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(entry) =
                        serde_json::from_value::<BotMemoryEntry>(val["entry"].clone())
                    && entry.id == id
                {
                    self.live_bots.space.upsert_memory_entry(entry.clone());
                    if let Some(doc) = self.live_bots.space.memory_doc.as_mut()
                        && doc.entry_id.as_deref() == Some(id.as_str())
                    {
                        doc.entry = Some(entry);
                    }
                }
            }
            PendingOp::MemorySave { bot_id, created } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(entry) =
                        serde_json::from_value::<BotMemoryEntry>(val["entry"].clone())
                {
                    self.live_bots.space.upsert_memory_entry(entry.clone());
                    self.live_bots.space.memory_doc = Some(MemoryDocView {
                        mode: MemoryDocMode::Read,
                        entry_id: Some(entry.id.clone()),
                        entry: Some(entry),
                    });
                    self.live_bots.space.memory_doc_loading = false;
                }
                self.live_bots.dirty = true;
                self.notice(
                    if created {
                        t.tr("Created Bot memory.", "已新建 Bot 记忆。")
                    } else {
                        t.tr("Saved Bot memory.", "已保存 Bot 记忆。")
                    },
                    cx,
                );
            }
            PendingOp::MemoryRemove { bot_id, id } => {
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.live_bots.space.remove_memory_entry(&id);
                    if self
                        .live_bots
                        .space
                        .memory_doc
                        .as_ref()
                        .and_then(|d| d.entry_id.as_deref())
                        == Some(id.as_str())
                    {
                        self.live_bots.space.memory_doc = None;
                        self.live_bots.space.memory_doc_loading = false;
                    }
                }
                self.live_bots.dirty = true;
                self.notice(t.tr("Deleted Bot memory.", "已删除 Bot 记忆。"), cx);
            }
            PendingOp::ListTasks { bot_id } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(snap) = serde_json::from_value::<TasksSnapshot>(val.clone())
                    && snap.bot_id == bot_id
                {
                    if self.live_bots.space.handoff_target_bot_id.is_none()
                        && let Some(first) = snap.other_bots.iter().find(|b| !b.paused)
                    {
                        self.live_bots.space.handoff_target_bot_id = Some(first.id.clone());
                    }
                    self.live_bots.space.tasks = Some(snap);
                }
            }
            PendingOp::DeliveryAction { bot_id, request_id }
            | PendingOp::RetryPending { bot_id, request_id }
            | PendingOp::MoveToFront { bot_id, request_id }
            | PendingOp::MoveRequest { bot_id, request_id } => {
                if let Ok(req) = serde_json::from_value::<RichBotRequest>(val["request"].clone())
                    && req.bot_id == bot_id
                    && req.id == request_id
                {
                    self.live_bots.space.upsert_request(req);
                }
                self.live_bots.dirty = true;
            }
            PendingOp::ArchiveDone { bot_id } => {
                let count = val["archived"].as_u64().unwrap_or(0);
                self.live_bots.dirty = true;
                self.notice(
                    if t.zh {
                        format!("已归档 {count} 件已完成任务。")
                    } else {
                        format!("Archived {count} completed task(s).")
                    },
                    cx,
                );
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.refresh_bot_space(&bot_id, cx);
                }
            }
            PendingOp::ArchiveRequests { bot_id, ids } => {
                if let Ok(reqs) =
                    serde_json::from_value::<Vec<RichBotRequest>>(val["requests"].clone())
                {
                    for req in reqs {
                        if req.bot_id == bot_id {
                            self.live_bots.space.upsert_request(req);
                        }
                    }
                }
                if !ids.is_empty() {
                    self.live_bots.space.last_archived = Some(ids);
                }
                self.live_bots.dirty = true;
            }
            PendingOp::UnarchiveRequests { bot_id } => {
                if let Ok(reqs) =
                    serde_json::from_value::<Vec<RichBotRequest>>(val["requests"].clone())
                {
                    for req in reqs {
                        if req.bot_id == bot_id {
                            self.live_bots.space.upsert_request(req);
                        }
                    }
                }
                self.live_bots.space.last_archived = None;
                self.live_bots.dirty = true;
                self.notice(t.tr("Restored task(s).", "已恢复任务。"), cx);
            }
            PendingOp::CleanupRequests { bot_id } => {
                if let Ok(reqs) =
                    serde_json::from_value::<Vec<RichBotRequest>>(val["requests"].clone())
                {
                    let mut count = 0usize;
                    for req in reqs {
                        if req.bot_id == bot_id {
                            self.live_bots.space.upsert_request(req);
                            count += 1;
                        }
                    }
                    self.live_bots.dirty = true;
                    self.notice(
                        if t.zh {
                            format!("已清理 {count} 件任务 · 工作记录仍保留")
                        } else {
                            format!("Cleaned up {count} task(s) · Kept in work record")
                        },
                        cx,
                    );
                }
            }
            PendingOp::DeleteRequests { bot_id } => {
                if val["botId"].as_str() == Some(bot_id.as_str())
                    && let Ok(deleted) =
                        serde_json::from_value::<Vec<String>>(val["deletedRequestIds"].clone())
                {
                    let count = deleted.len();
                    self.live_bots.space.remove_requests(&deleted);
                    self.live_bots.dirty = true;
                    self.notice(
                        if t.zh {
                            format!("已永久删除 {count} 条工作记录。")
                        } else {
                            format!("Permanently deleted {count} work record(s).")
                        },
                        cx,
                    );
                }
            }
            PendingOp::CopyAsMySession { bot_id } => {
                if val["botId"].as_str() == Some(bot_id.as_str()) {
                    self.notice(
                        t.tr(
                            "Copied as your own project session.",
                            "已复制为你自己的项目会话。",
                        ),
                        cx,
                    );
                }
            }
            PendingOp::DetachSession { bot_id } => {
                self.live_bots.dirty = true;
                self.notice(
                    t.tr(
                        "Detached work session into regular project sessions.",
                        "已将该工作会话移到项目列表。",
                    ),
                    cx,
                );
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.refresh_bot_space(&bot_id, cx);
                }
            }
            PendingOp::Handoff { bot_id } => {
                if let Some(input) = self.live_bots.space.handoff_input.clone() {
                    input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                }
                self.notice(
                    t.tr("Work handed off to target Bot.", "已交接给目标 Bot。"),
                    cx,
                );
                if current_bot.as_deref() == Some(bot_id.as_str()) {
                    self.refresh_bot_space(&bot_id, cx);
                }
            }
            PendingOp::ListTargets { bot_id } => {
                if current_bot.as_deref() == Some(bot_id.as_str())
                    && let Ok(targets) =
                        serde_json::from_value::<Vec<HostTarget>>(val["targets"].clone())
                {
                    self.live_bots.space.targets_override = Some(targets);
                }
            }
            PendingOp::InspectImport => {
                if let Ok(preview) = serde_json::from_value::<ImportPreview>(val.clone()) {
                    if let Some(name_ent) = self.live_bots.space.import_name_input.clone() {
                        let name_val = preview.proposed_name.clone();
                        name_ent.update(cx, |st, cx| st.set_value(name_val, window, cx));
                    }
                    if let Some(handle_ent) = self.live_bots.space.import_handle_input.clone() {
                        let handle_val = preview.proposed_handle.clone();
                        handle_ent.update(cx, |st, cx| st.set_value(handle_val, window, cx));
                    }
                    self.live_bots.space.import_preview = Some(preview);
                }
            }
            PendingOp::ApplyImport => {
                let name = val["name"].as_str().unwrap_or("Bot");
                let mems = val["memoriesImported"].as_u64().unwrap_or(0);
                let files = val["filesImported"].as_u64().unwrap_or(0);
                self.live_bots.space.import_preview = None;
                self.live_bots.dirty = true;
                self.notice(
                    if t.zh {
                        format!("已导入「{name}」（{mems} 条记忆，{files} 个工作区文件）。")
                    } else {
                        format!("Imported \"{name}\" ({mems} memories, {files} workspace files).")
                    },
                    cx,
                );
            }
            PendingOp::MigrationDetect => {
                if let Ok(sources) =
                    serde_json::from_value::<Vec<DetectedMigrationSource>>(val["sources"].clone())
                {
                    self.live_bots.space.migration_sources = sources;
                }
            }
            PendingOp::MigrationScan => {
                if let Ok(scan) = serde_json::from_value::<MigrationScanSnapshot>(val.clone()) {
                    if scan.bots.is_empty() {
                        self.notice(
                            t.tr(
                                "No importable Bots found in that source.",
                                "未在该外部来源中找到可导入的 Bot。",
                            ),
                            cx,
                        );
                    }
                    self.live_bots.space.migration_scan = Some(scan);
                }
            }
            PendingOp::MigrationApply => {
                let created = val["botsCreated"].as_u64().unwrap_or(0);
                let mems = val["botMemoriesImported"].as_u64().unwrap_or(0);
                let routines = val["botRoutinesCreatedPaused"].as_u64().unwrap_or(0);
                self.live_bots.space.migration_scan = None;
                self.live_bots.dirty = true;
                self.notice(
                    if t.zh {
                        format!(
                            "已迁移导入 {created} 个 Bot（{mems} 条记忆，{routines} 个已暂停定时任务）。"
                        )
                    } else {
                        format!(
                            "Migrated {created} Bot(s) ({mems} memories, {routines} paused routines)."
                        )
                    },
                    cx,
                );
            }
        }

        cx.notify();
        true
    }
}
