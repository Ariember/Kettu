//! Settings > Remote > one computer. Bind the dialog, its file picker,
//! delivery acknowledgements and file operations to one connection generation.
mod local;
mod transfer;
mod view;

use super::HostItem;
use crate::{Workbench, settings::SubPage, ui::Theme};
use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use transfer::{Batch, Delivery};

#[derive(Default)]
pub(super) struct State {
    page: u32,
    dialog: Option<Browser>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Scope {
    host_id: String,
    generation: u64,
    page: u32,
}
impl Scope {
    fn attached(&self, host: &HostItem) -> bool {
        host.id == self.host_id && host.online && host.generation == Some(self.generation)
    }
    fn payload(&self, op: &'static str, mut body: Value) -> Value {
        body["action"] = json!("hostFiles");
        body["op"] = json!(op);
        body["hostId"] = json!(self.host_id);
        body["generation"] = json!(self.generation);
        body["page"] = json!(self.page);
        body
    }
}

#[derive(Deserialize)]
struct Reply {
    #[serde(flatten)]
    scope: Scope,
    #[serde(flatten)]
    body: Body,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
enum Body {
    Directory(Directory),
    Preview(Preview),
    Changed,
    Transfer(Progress),
    Released,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    File,
    Dir,
    Symlink,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    kind: Kind,
    size: u64,
    mtime_ms: f64,
    hidden: bool,
    readable: bool,
    protected: bool,
}

#[derive(Deserialize)]
struct Directory {
    revision: u64,
    folder: String,
    roots: Vec<String>,
    parent: bool,
    hidden: bool,
    truncated: bool,
    skipped: usize,
    writable: bool,
    entries: Vec<Entry>,
}

impl Directory {
    fn valid(&self) -> bool {
        !self.folder.is_empty()
            && self.folder.len() <= 4096
            && self.revision > 0
            && self.entries.len() <= 2000
            && self.roots.len() <= 64
            && self.entries.iter().all(|row| {
                !row.name.is_empty()
                    && row.name.len() <= 255
                    && !row.name.contains(['/', '\\'])
                    && !matches!(row.name.as_str(), "." | "..")
            })
    }

    fn filter(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                (query.is_empty() || e.name.to_lowercase().contains(&query)).then_some(i)
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct Preview {
    index: usize,
    preview: u64,
    format: String,
    text: Option<String>,
    #[serde(default)]
    redacted: bool,
    #[serde(default)]
    editable: bool,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Stage,
    Running,
    Save,
    Done,
    Failed,
    Oversize,
}

#[derive(Deserialize)]
struct Progress {
    ticket: String,
    phase: Phase,
    bytes: u64,
    total: Option<u64>,
    directory: Option<PathBuf>,
}

enum Intent {
    Delivery(Vec<Delivery>),
    Name {
        index: Option<usize>,
        input: Entity<InputState>,
    },
    Save,
    Trash(usize),
    Discard,
}

#[derive(Clone, Copy)]
enum Notice {
    Failure(local::Failure),
    Remote(&'static str),
    Completed(usize),
    Saved,
    Copied,
    Changed,
    Unsaved,
}

impl Notice {
    fn message(self, t: Theme) -> String {
        match self {
            Self::Completed(n) => return format!("{} · {n}", t.tr("Completed", "已完成")),
            Self::Saved => t.tr("File saved", "已保存文件"),
            Self::Copied => t.tr("Path copied", "已复制路径"),
            Self::Changed => t.tr("Folder updated.", "目录已更新。"),
            Self::Unsaved => t.tr(
                "Save or discard the current edits first.",
                "请先保存或放弃当前更改。",
            ),
            Self::Failure(error) => error.message(t),
            Self::Remote(code) => match code {
                "conflict" => t.tr(
                    "This item changed. Refresh and review it again.",
                    "条目已更改，请刷新后重新核对。",
                ),
                "invalid_path" | "invalid_request" => {
                    t.tr("Check the filename and try again.", "请检查文件名后重试。")
                }
                "not_found" => t.tr("The item no longer exists.", "条目已不存在。"),
                "operation_restricted" => {
                    t.tr("Access denied or protected file.", "没有权限或文件受保护。")
                }
                "agent_unavailable" => t.tr(
                    "File transfer is unavailable on this computer.",
                    "此电脑暂不支持文件传输。",
                ),
                "session_closed" => t.tr(
                    "Connection changed. Reopen the file browser.",
                    "连接已变化，请重新打开文件浏览器。",
                ),
                "text_too_long" => {
                    t.tr("Text edits are limited to 1 MiB.", "文本编辑上限为 1 MiB。")
                }
                _ => t.tr(
                    "File operation failed. Check the connection and permissions.",
                    "文件操作失败，请检查连接与权限。",
                ),
            },
        }
        .to_owned()
    }
    fn error(self) -> bool {
        matches!(self, Self::Failure(_) | Self::Remote(_) | Self::Unsaved)
    }
    fn remote(code: &str) -> Self {
        Self::Remote(match code {
            "conflict" => "conflict",
            "invalid_path" => "invalid_path",
            "invalid_request" => "invalid_request",
            "not_found" => "not_found",
            "operation_restricted" => "operation_restricted",
            "session_closed" => "session_closed",
            "agent_unavailable" => "agent_unavailable",
            "text_too_long" => "text_too_long",
            _ => "request_failed",
        })
    }
}

struct Browser {
    scope: Scope,
    name: String,
    browse: bool,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    filter: Entity<InputState>,
    _filter_change: Subscription,
    folder: Option<Arc<Directory>>,
    selected: Option<usize>,
    preview: Option<Preview>,
    editor: Option<(Entity<TextareaState>, Subscription)>,
    intent: Option<Intent>,
    pending: Option<(u32, &'static str)>,
    picking: bool,
    transfer: Option<Batch>,
    stop: Arc<AtomicBool>,
    notice: Option<Notice>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Browser {
    fn busy(&self) -> bool {
        self.picking || self.pending.is_some() || self.transfer.is_some()
    }
    fn writing_file(&self) -> bool {
        matches!(
            self.pending,
            Some((_, "rename" | "mkdir" | "save" | "trash"))
        )
    }
    fn dirty(&self, cx: &App) -> bool {
        self.preview.as_ref().is_some_and(|preview| {
            preview.editable
                && !preview.redacted
                && self.editor.as_ref().is_some_and(|(editor, _)| {
                    editor.read(cx).value().as_ref() != preview.text.as_deref().unwrap_or_default()
                })
        })
    }
    fn composing(&self, cx: &App) -> bool {
        self.filter.read(cx).is_composing()
            || self
                .editor
                .as_ref()
                .is_some_and(|(editor, _)| editor.read(cx).is_composing())
            || matches!(&self.intent,Some(Intent::Name{input,..})if input.read(cx).is_composing())
    }
    fn drop_selection(&mut self) {
        self.selected = None;
        self.preview = None;
        self.editor = None;
    }
    fn failed(&mut self, notice: Notice) {
        self.transfer = None;
        self.picking = false;
        self.notice = Some(notice);
    }
    fn refresh(&self) -> Option<Value> {
        let folder = self.folder.as_ref()?;
        Some(json!({"revision":folder.revision,"navigation":"refresh","hidden":folder.hidden}))
    }
    fn can_leave_selection(&mut self, cx: &mut Context<Workbench>) -> bool {
        if self.busy() || self.intent.is_some() {
            return false;
        }
        if self.dirty(cx) {
            self.notice = Some(Notice::Unsaved);
            cx.notify();
            return false;
        }
        true
    }
    fn edit(&self, cx: &App) -> Option<(&'static str, Value)> {
        let folder = self.folder.as_ref()?;
        let revision = folder.revision;
        let mut body = json!({"revision":revision,"confirmed":true});
        let op = match self.intent.as_ref()? {
            Intent::Name { index, input } => {
                let name = input.read(cx).value();
                let name = name.trim();
                if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
                    return None;
                }
                body["name"] = json!(name);
                if let Some(index) = index {
                    if name == folder.entries.get(*index)?.name {
                        return None;
                    }
                    body["index"] = json!(index);
                    "rename"
                } else {
                    "mkdir"
                }
            }
            Intent::Trash(index) => {
                body["index"] = json!(index);
                "trash"
            }
            Intent::Save => {
                let preview = self.preview.as_ref()?;
                if !self.dirty(cx) {
                    return None;
                }
                body["index"] = json!(preview.index);
                body["preview"] = json!(preview.preview);
                body["text"] = json!(self.editor.as_ref()?.0.read(cx).value().to_string());
                "save"
            }
            _ => return None,
        };
        Some((op, body))
    }
}

impl Workbench {
    fn files_current(&self, scope: &Scope) -> bool {
        self.overlay == Some(crate::actions::Overlay::Settings)
            && self.settings.host_scope.is_none()
            && !self.is_remote_workspace()
            && matches!(&self.settings.subpage,Some(SubPage::HostDetail(id)) if *id==scope.host_id)
            && self
                .live_hosts
                .online_host(&scope.host_id)
                .is_some_and(|host| scope.attached(host))
            && self
                .live_hosts
                .files
                .dialog
                .as_ref()
                .is_some_and(|dialog| dialog.scope == *scope)
    }

    fn files_open(&mut self, id: &str, browse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.files.dialog.is_some() {
            return;
        }
        let Some(host) = self.live_hosts.online_host(id) else {
            return;
        };
        let Some(generation) = host.generation else {
            return;
        };
        let name = host.name.clone();
        let page = self.live_hosts.files.page.wrapping_add(1).max(1);
        self.live_hosts.files.page = page;
        let scope = Scope {
            host_id: id.into(),
            generation,
            page,
        };
        let placeholder = self.theme.tr("Filter this folder…", "筛选当前目录…");
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let change = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify()
            }
        });
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.live_hosts.files.dialog = Some(Browser {
            scope,
            name,
            browse,
            focus,
            previous,
            filter,
            _filter_change: change,
            folder: None,
            selected: None,
            preview: None,
            editor: None,
            intent: None,
            pending: None,
            picking: false,
            transfer: None,
            stop: Arc::new(AtomicBool::new(false)),
            notice: None,
        });
        if browse {
            self.request_computer_files("open", json!({}), cx)
        } else {
            self.files_pick_uploads(cx)
        }
        cx.notify();
    }

    fn files_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.live_hosts.files.dialog.take() {
            dialog.stop.store(true, Ordering::Release);
            let body = dialog.scope.payload("dismiss", json!({}));
            if self.services_ready() && self.send_service("hosts", 0, body, cx).is_none() {
                self.notice(
                    self.theme.tr(
                        "Could not release the remote file session.",
                        "未能关闭远程文件会话。",
                    ),
                    cx,
                );
            }
            if let Some(previous) = &dialog.previous {
                previous.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn computer_files_focus(&self) -> Option<&FocusHandle> {
        self.live_hosts
            .files
            .dialog
            .as_ref()
            .map(|dialog| &dialog.focus)
    }

    pub(crate) fn focus_computer_files_filter(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &self.live_hosts.files.dialog else {
            return false;
        };
        if dialog.browse
            && !dialog.composing(cx)
            && dialog.intent.is_none()
            && !dialog.busy()
            && dialog.folder.is_some()
            && self.files_current(&dialog.scope)
        {
            dialog.filter.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
            cx.notify();
        }
        true
    }

    pub(crate) fn computer_file_exit_risks(&self, cx: &App) -> (bool, bool) {
        self.live_hosts
            .files
            .dialog
            .as_ref()
            .map_or((false, false), |dialog| {
                (
                    dialog.dirty(cx),
                    dialog.transfer.is_some() || dialog.writing_file(),
                )
            })
    }

    pub(crate) fn close_computer_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return false;
        };
        if dialog.composing(cx) || dialog.picking || dialog.writing_file() {
            return true;
        }
        if dialog.intent.take().is_some() && dialog.browse {
            dialog.focus.focus(window, cx);
            cx.notify();
        } else if dialog.dirty(cx) {
            dialog.focus.focus(window, cx);
            dialog.intent = Some(Intent::Discard);
            cx.notify();
        } else {
            self.files_dismiss(window, cx);
        }
        true
    }

    fn request_computer_files(&mut self, op: &'static str, body: Value, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_ref() else {
            return;
        };
        if dialog.pending.is_some() {
            return;
        }
        let scope = dialog.scope.clone();
        let token = if self.files_current(&scope) {
            self.send_service("hosts", 0, scope.payload(op, body), cx)
        } else {
            None
        };
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if let Some(token) = token {
            dialog.pending = Some((token, op));
        } else {
            dialog.failed(Notice::Remote("session_closed"));
        }
        cx.notify();
    }

    fn files_navigate(
        &mut self,
        navigation: &'static str,
        index: Option<usize>,
        toggle_hidden: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if !dialog.can_leave_selection(cx) {
            return;
        }
        let Some(dir) = &dialog.folder else { return };
        let mut body = json!({"revision":dir.revision,"navigation":navigation,"hidden":dir.hidden ^ toggle_hidden});
        if let Some(index) = index {
            body["index"] = json!(index)
        }
        dialog.notice = None;
        self.request_computer_files("list", body, cx);
    }

    fn files_select(&mut self, revision: u64, index: usize, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if !dialog.can_leave_selection(cx) {
            return;
        }
        let Some(dir) = dialog.folder.as_ref().filter(|d| d.revision == revision) else {
            return;
        };
        let Some(entry) = dir.entries.get(index) else {
            return;
        };
        if entry.protected || !entry.readable {
            dialog.notice = Some(Notice::Remote("operation_restricted"));
            cx.notify();
            return;
        }
        if entry.kind == Kind::Dir {
            self.files_navigate("child", Some(index), false, cx);
            return;
        }
        dialog.drop_selection();
        dialog.selected = Some(index);
        dialog.notice = None;
        self.request_computer_files("inspect", json!({"revision":revision,"index":index}), cx);
    }

    fn files_rename(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if !dialog.can_leave_selection(cx) {
            return;
        }
        let Some(folder) = &dialog.folder else { return };
        let value = index
            .and_then(|i| folder.entries.get(i))
            .map(|row| row.name.clone())
            .unwrap_or_default();
        let title = self.theme.tr("New folder name…", "输入新文件夹名称…");
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .placeholder(title)
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        dialog.intent = Some(Intent::Name { index, input });
        dialog.notice = None;
        cx.notify();
    }

    fn files_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if dialog.busy() || dialog.composing(cx) {
            return;
        }
        if matches!(dialog.intent, Some(Intent::Discard)) {
            self.files_dismiss(window, cx);
            return;
        }
        if matches!(dialog.intent, Some(Intent::Delivery(_))) {
            let Some(Intent::Delivery(deliveries)) = dialog.intent.take() else {
                return;
            };
            dialog.transfer = Some(Batch::new(deliveries));
            self.files_next_delivery(cx);
            return;
        }
        if let Some((op, data)) = dialog.edit(cx) {
            dialog.notice = None;
            self.request_computer_files(op, data, cx);
        } else {
            dialog.notice = Some(Notice::Remote("invalid_path"));
            cx.notify();
        }
    }

    pub(crate) fn receive_host_files(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.live_hosts.files.dialog.as_ref() else {
            return false;
        };
        let Some((expected, op)) = dialog.pending else {
            return false;
        };
        if token != expected {
            return false;
        }
        let active = self.files_current(&dialog.scope);
        let dialog = self
            .live_hosts
            .files
            .dialog
            .as_mut()
            .expect("dialog exists");
        dialog.pending = None;
        let reply = match result {
            Ok(data) => serde_json::from_value::<Reply>(data.clone())
                .map_err(|_| Notice::Remote("request_failed")),
            Err(code) => Err(Notice::remote(code)),
        };
        let scope = dialog.scope.clone();
        let reply = reply.and_then(|reply| {
            if active && reply.scope == scope {
                Ok(reply.body)
            } else {
                Err(Notice::Remote("session_closed"))
            }
        });
        match reply {
            Ok(Body::Directory(directory))
                if matches!(op, "open" | "list") && directory.valid() =>
            {
                // The directory's old list (and its focused entry) is unmounted.
                // Keep the next keystroke inside the surviving modal.
                if !dialog.filter.read(cx).focus_handle(cx).is_focused(window) {
                    dialog.focus.focus(window, cx);
                }
                dialog.drop_selection();
                dialog.folder = Some(Arc::new(directory));
                dialog.intent = None;
            }
            Ok(Body::Preview(preview))
                if op == "inspect" && Some(preview.index) == dialog.selected =>
            {
                dialog.preview = Some(preview);
                dialog.editor = None;
            }
            Ok(Body::Changed) if matches!(op, "save" | "mkdir" | "rename" | "trash") => {
                dialog.intent = None;
                dialog.drop_selection();
                dialog.notice = Some(if op == "save" {
                    Notice::Saved
                } else {
                    Notice::Changed
                });
                if let Some(data) = dialog.refresh() {
                    self.request_computer_files("list", data, cx)
                }
            }
            Ok(Body::Transfer(progress))
                if matches!(op, "prepare" | "download" | "start" | "status") =>
            {
                self.files_progress(progress, cx)
            }
            Ok(Body::Released) if op == "release" => self.files_released(cx),
            Err(notice) => dialog.failed(notice),
            _ => dialog.failed(Notice::Remote("request_failed")),
        }
        cx.notify();
        true
    }
}

#[cfg(feature = "visual-tests")]
impl Workbench {
    pub(crate) fn fixture_file_change(&self, cx: &App) -> Option<(String, bool)> {
        let dialog = self.live_hosts.files.dialog.as_ref()?;
        let editor = &dialog.editor.as_ref()?.0;
        Some((
            editor.read(cx).value().to_string(),
            matches!(dialog.intent, Some(Intent::Discard)),
        ))
    }

    pub(crate) fn fixture_filter_focused(&self, window: &Window, cx: &App) -> bool {
        self.live_hosts
            .files
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.filter.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn fixture_file_filter(&self, cx: &App) -> Option<String> {
        let dialog = self.live_hosts.files.dialog.as_ref()?;
        Some(dialog.filter.read(cx).value().to_string())
    }

    pub(crate) fn fixture_file_selection(&self) -> Option<(u64, Option<usize>, bool)> {
        self.live_hosts.files.dialog.as_ref().map(|dialog| {
            (
                dialog
                    .folder
                    .as_ref()
                    .map_or(0, |directory| directory.revision),
                dialog.preview.as_ref().map(|preview| preview.index),
                dialog.editor.is_some(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_filter_keeps_original_handles_and_empty_lists_are_valid() {
        let reply:Reply=serde_json::from_value(json!({
            "hostId":"fixture","generation":5,"page":12,"kind":"directory","folder":"/home/f",
            "revision":6,"roots":["Home"],"hidden":false,"parent":true,"truncated":false,
            "skipped":0,"writable":true,
            "entries":[
                {"kind":"dir","name":"first","size":0,"mtimeMs":1.0,"readable":true,"protected":false,"hidden":false},
                {"kind":"file","name":"Second.txt","size":5,"mtimeMs":1.0,"readable":true,"protected":false,"hidden":false}
            ],
        })).unwrap();
        assert_eq!(reply.scope.generation, 5);
        let Body::Directory(mut dir) = reply.body else {
            panic!()
        };
        assert!(dir.valid());
        assert_eq!(dir.filter(" secOND "), vec![1]);
        assert_eq!(dir.filter(""), vec![0, 1]);
        dir.entries[0].name = "../outside".into();
        assert!(!dir.valid());
        dir.entries.clear();
        assert!(dir.valid());
    }
}
