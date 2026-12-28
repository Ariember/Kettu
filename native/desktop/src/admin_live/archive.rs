//! Settings' archived session library has independent filters, page cursor and
//! selection. Only handles issued by the current local host are sent back.
mod filter;
mod view;
pub(super) use view::{project_actions, project_sessions, project_toggle, render};

use crate::{
    Workbench,
    actions::Overlay,
    settings::{SectionId, SubPage},
    ui::Theme,
};
use gpui::{AppContext as _, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Group {
    #[default]
    Date,
    Project,
}

#[derive(Deserialize)]
struct Facet {
    key: usize,
    label: String,
    count: usize,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Item {
    key: usize,
    title: String,
    project: usize,
    project_name: String,
    agent: String,
    archived_at: i64,
    parent: String,
    sub_sessions: usize,
    deletable: bool,
    bot: Option<String>,
    main_bot: Option<String>,
    #[serde(default)]
    branch: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    revision: u64,
    group: Group,
    more: bool,
    total: usize,
    total_archived: usize,
    #[serde(default)]
    selected_project: Option<usize>,
    projects: Vec<Facet>,
    agents: Vec<Facet>,
    items: Vec<Item>,
}
struct Content {
    link: crate::search::ArchivedSearchLink,
    item: Item,
}
struct Search {
    input: Entity<InputState>,
    _subscription: Subscription,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArchivedTask {
    pub(super) id: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) workflow_name: String,
    pub(super) status: String,
    #[serde(default)]
    pub(super) project_name: String,
    pub(super) archived_at: i64,
    #[serde(default)]
    pub(super) step_done: usize,
    #[serde(default)]
    pub(super) step_total: usize,
}

pub(super) enum TaskArchiveRequest {
    List,
    Restore(String),
}

#[derive(Default)]
pub(super) struct Library {
    search: Option<Search>,
    generation: u64,
    dirty: bool,
    project: usize,
    agent: usize,
    project_label: Option<String>,
    agent_label: Option<String>,
    pending_project_handle: Option<Option<String>>,
    picker: Option<filter::Picker>,
    catalog: Catalog,
    collapsed: HashSet<String>,
    selected: HashSet<usize>,
    projects: HashMap<String, Vec<Item>>,
    transcript: Option<Transcript>,
    content: Option<Content>,
    pending: Option<(usize, u32, Request)>,
    review: Option<Review>,
    removal: Option<ProjectReview>,
    failed: bool,
    pub(super) archived_tasks: Vec<ArchivedTask>,
    archived_tasks_revision: u64,
    pub(super) archived_tasks_failed: bool,
    pub(super) tasks_pending: Option<(usize, u32, TaskArchiveRequest)>,
}
#[derive(Deserialize)]
struct Review {
    nonce: String,
    keys: Vec<usize>,
    #[serde(default)]
    bots: Vec<String>,
}
#[derive(Deserialize)]
struct Message {
    kind: String,
    text: String,
}
#[derive(Deserialize)]
struct Transcript {
    key: usize,
    entries: Vec<Message>,
    more: bool,
}
#[derive(Deserialize)]
struct ProjectReview {
    nonce: String,
    handle: String,
    sessions: usize,
    running: usize,
}

enum Request {
    List(bool),
    ReviewProject(String),
    RemoveProject,
    Project(String),
    Read(usize, bool),
    Group,
    Review(Vec<usize>),
    Restore,
    Delete,
    Cancel,
}

impl Library {
    fn item(&self, key: usize) -> Option<&Item> {
        self.catalog
            .items
            .iter()
            .chain(self.projects.values().flatten())
            .chain(self.content.iter().map(|content| &content.item))
            .find(|item| item.key == key)
    }

    fn apply_transcript(&mut self, key: usize, older: bool, mut transcript: Transcript) -> bool {
        if transcript.key != key || self.item(key).is_none() || transcript.entries.len() > 60 {
            return false;
        }
        if older {
            let Some(current) = self
                .transcript
                .as_mut()
                .filter(|current| current.key == key && current.more)
            else {
                return false;
            };
            transcript.entries.append(&mut current.entries);
        }
        self.transcript = Some(transcript);
        true
    }

    fn apply_page(&mut self, mut page: Catalog, more: bool) -> bool {
        if page.revision <= self.catalog.revision
            || page.total > page.total_archived
            || page.items.len() > 50
        {
            return false;
        }
        let mut keys = HashSet::new();
        if more {
            keys.extend(self.catalog.items.iter().map(|r| r.key));
        }
        if page.items.iter().any(|r| r.key == 0 || !keys.insert(r.key)) {
            return false;
        }
        if more {
            let mut existing = std::mem::take(&mut self.catalog.items);
            existing.append(&mut page.items);
            page.items = existing;
        } else {
            self.collapsed.clear();
            self.projects.clear();
            self.transcript = None;
            self.content = None;
        }
        if !more && let Some(selected) = page.selected_project {
            self.project = selected;
        }
        self.selected.retain(|k| keys.contains(k));
        self.catalog = page;
        true
    }
    fn toggle_selection(&mut self, keys: &[usize]) {
        if self.pending.is_some() || self.review.is_some() || self.content.is_some() || self.dirty {
            return;
        }
        if keys.iter().all(|k| self.selected.contains(k)) {
            self.selected.retain(|k| !keys.contains(k));
        } else {
            self.selected.extend(
                self.catalog
                    .items
                    .iter()
                    .map(|r| r.key)
                    .filter(|k| keys.contains(k)),
            );
        }
    }
    fn apply_review(&mut self, expected: &[usize], review: Review) -> bool {
        if review.nonce.is_empty()
            || review.keys.is_empty()
            || review.keys != expected
            || review.keys.iter().any(|&k| {
                !self
                    .catalog
                    .items
                    .iter()
                    .any(|item| item.key == k && item.deletable)
            })
        {
            return false;
        }
        self.review = Some(review);
        true
    }
}

impl Workbench {
    pub(crate) fn handle_archives_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.archive_settings_open() {
            return false;
        }
        if self.close_archive_filter(window, cx) {
            return true;
        }
        if self.settings.has_settings_overlay_focus(window, cx) {
            return false;
        }
        let lib = &self.live_admin.library;
        if lib.transcript.is_some() {
            self.leave_archive_transcript(window, cx);
            return true;
        }
        if lib.review.is_some()
            || lib.removal.is_some()
            || matches!(
                &lib.pending,
                Some((
                    _,
                    _,
                    Request::Review(_)
                        | Request::ReviewProject(_)
                        | Request::Read(..)
                        | Request::Project(_)
                ))
            )
        {
            self.cancel_archive_delete(cx);
            return true;
        }
        if let Some(search) = &lib.search {
            let input = search.input.read(cx);
            if input.focus_handle(cx).is_focused(window) {
                if input.is_composing() {
                    return true;
                }
                if input.value().is_empty() {
                    window.blur(cx);
                } else {
                    search
                        .input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                }
                return true;
            }
        }
        if !lib.selected.is_empty() {
            self.live_admin.library.selected.clear();
            cx.notify();
            return true;
        }
        // Settings::consume_escape backs out of the subpage. Release the
        // independent handles and subscriptions before it changes the route.
        self.leave_settings_archives(cx);
        false
    }

    pub(crate) fn leave_settings_archives(&mut self, cx: &mut Context<Self>) {
        let lib = &mut self.live_admin.library;
        let discard = lib.transcript.is_some()
            || lib.content.is_some()
            || lib.review.is_some()
            || lib.removal.is_some()
            || matches!(
                &lib.pending,
                Some((
                    _,
                    _,
                    Request::Review(_) | Request::ReviewProject(_) | Request::Read(..)
                ))
            );
        let revision = lib.catalog.revision;
        let pending = lib.pending.take().filter(|(_, _, request)| {
            matches!(
                request,
                Request::Restore | Request::Delete | Request::RemoveProject
            )
        });
        let tasks_pending = lib
            .tasks_pending
            .take()
            .filter(|(_, _, req)| matches!(req, TaskArchiveRequest::Restore(_)));
        *lib = Library {
            pending,
            tasks_pending,
            ..Library::default()
        };
        if discard && self.live.is_some() {
            let _ = self.send_service(
                "sessions",
                self.active,
                json!({"action":"archives","request":"cancel","revision":revision}),
                cx,
            );
        }
    }

    fn archive_settings_open(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self.settings.host_scope.is_none()
            && self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Storage
            && self.settings.subpage == Some(SubPage::ArchivedSessions)
    }

    pub(super) fn ensure_settings_archives(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_admin.library.search.is_some()
            || self.live_admin.library.content.is_some()
            || self.live_admin.library.pending.is_some()
            || !self.archive_settings_open()
        {
            return;
        }
        let prompt = self.theme.setting("archived.searchPlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(prompt));
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) || !this.archive_settings_open() {
                    return;
                }
                let library = &mut this.live_admin.library;
                if !library
                    .search
                    .as_ref()
                    .is_some_and(|search| &search.input == input)
                {
                    return;
                }
                library.generation = library.generation.wrapping_add(1);
                library.review = None;
                library.dirty = true;
                let generation = library.generation;
                let entity = input.entity_id();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(160))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let library = &this.live_admin.library;
                        if library.generation == generation
                            && library.dirty
                            && library
                                .search
                                .as_ref()
                                .is_some_and(|s| s.input.entity_id() == entity)
                        {
                            this.load_settings_archives(false, cx);
                        }
                    });
                })
                .detach();
                cx.notify();
            });
        self.live_admin.library.search = Some(Search {
            input,
            _subscription: subscription,
        });
        self.load_settings_archives(false, cx);
        self.load_settings_archived_tasks(cx);
    }

    pub(crate) fn refresh_settings_archived_tasks_if_open(&mut self, cx: &mut Context<Self>) {
        if self.archive_settings_open() {
            self.load_settings_archived_tasks(cx);
        }
    }

    pub(super) fn load_settings_archived_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.archive_settings_open() {
            return;
        }
        if matches!(
            &self.live_admin.library.tasks_pending,
            Some((_, _, TaskArchiveRequest::Restore(_)))
        ) {
            return;
        }
        let id = self.active;
        let token = self.send_service(
            "sessions",
            id,
            json!({"action": "archives", "request": "listTasks"}),
            cx,
        );
        self.live_admin.mark_bound(id);
        let lib = &mut self.live_admin.library;
        lib.archived_tasks_failed = token.is_none();
        lib.tasks_pending = token.map(|t| (id, t, TaskArchiveRequest::List));
        cx.notify();
    }

    pub(super) fn restore_settings_archived_task(
        &mut self,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.archive_settings_open()
            || self.live_admin.library.tasks_pending.is_some()
            || !self
                .live_admin
                .library
                .archived_tasks
                .iter()
                .any(|t| t.id == task_id)
        {
            return;
        }
        let id = self.active;
        let token = self.send_service(
            "sessions",
            id,
            json!({
                "action": "archives",
                "request": "restoreTask",
                "taskId": task_id,
                "confirmed": true,
            }),
            cx,
        );
        self.live_admin.mark_bound(id);
        let lib = &mut self.live_admin.library;
        if let Some(t) = token {
            lib.archived_tasks_failed = false;
            lib.tasks_pending = Some((id, t, TaskArchiveRequest::Restore(task_id)));
        } else {
            self.notice(crate::host::live::label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    pub(super) fn open_archived_task_from_settings(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_settings(window, cx);
        if self.overlay == Some(Overlay::Settings) {
            return;
        }
        self.open_live_tasks(Some(task_id), window, cx);
    }

    fn archive_request(&mut self, kind: Request, mut data: Value, cx: &mut Context<Self>) {
        if !self.archive_settings_open() {
            return;
        }
        let library = &self.live_admin.library;
        if let Some((_, _, pending)) = &library.pending
            && !matches!(
                (&kind, pending),
                (Request::List(false), Request::List(_) | Request::Cancel)
                    | (
                        Request::Cancel,
                        Request::Review(_)
                            | Request::ReviewProject(_)
                            | Request::Read(..)
                            | Request::Project(_)
                            | Request::Cancel
                    )
            )
        {
            return;
        }
        data["action"] = json!("archives");
        data["revision"] = json!(library.catalog.revision);
        let id = self.active;
        let token = self.send_service("sessions", id, data, cx);
        self.live_admin.mark_bound(id);
        let library = &mut self.live_admin.library;
        library.failed = token.is_none();
        library.pending = token.map(|t| (id, t, kind));
        library.review = None;
        library.removal = None;
        cx.notify();
    }

    fn load_settings_archives(&mut self, more: bool, cx: &mut Context<Self>) {
        if !self.archive_settings_open() {
            return;
        }
        let library = &mut self.live_admin.library;
        let Some(search) = library.search.as_ref() else {
            return;
        };
        let query = search.input.read(cx).value().to_string();
        library.dirty = false;
        let pending_handle = if !more && library.project == 0 {
            library.pending_project_handle.take()
        } else {
            None
        };
        let mut request = json!({"request":"list","query":query,"project":library.project,"agent":library.agent,"more":more});
        if let Some(handle) = pending_handle {
            request["projectHandle"] = match handle {
                Some(h) => json!(h),
                None => Value::Null,
            };
        }
        self.archive_request(Request::List(more), request, cx);
    }

    pub(crate) fn open_archived_for_project(
        &mut self,
        project_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() {
            self.load_archives(0, cx);
            self.load_live_projects_meta(cx);
            return;
        }
        let (handle_opt, label) = match project_path.as_deref() {
            Some(path) if !path.trim().is_empty() => {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let handle = live.project_handle(path).map(str::to_owned);
                let name = live.project_name(path).to_owned();
                (handle.map(Some), Some(name))
            }
            _ => (
                Some(None),
                Some(self.theme.tr("No project", "无项目").to_owned()),
            ),
        };
        self.leave_settings_host(window, cx);
        self.leave_settings_archives(cx);
        self.live_admin.library.project_label = label;
        self.live_admin.library.pending_project_handle = handle_opt;
        self.settings.open_section(SectionId::Storage);
        self.settings.subpage = Some(SubPage::ArchivedSessions);
        self.settings.scroll_epoch += 1;
        self.load_live_projects_meta(cx);
        self.navigate(crate::Page::Settings, window, cx);
        cx.notify();
    }

    fn open_archive_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive_project_busy() || self.live_admin.library.dirty {
            return;
        }
        let Some(search) = &self.live_admin.library.search else {
            return;
        };
        let query = search.input.read(cx).value().trim().to_owned();
        self.search_archived_conversations(query, window, cx);
    }

    pub(crate) fn open_read_only_archive(
        &mut self,
        link: crate::search::ArchivedSearchLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || !self.services_ready()
            || self.live_admin.library.pending.is_some()
        {
            self.notice(
                crate::host::live::label("operation_restricted", self.theme),
                cx,
            );
            return;
        }
        self.leave_settings_host(window, cx);
        self.settings.open_section(SectionId::Storage);
        self.settings.subpage = Some(SubPage::ArchivedSessions);
        self.settings.scroll_epoch += 1;
        self.navigate(crate::Page::Settings, window, cx);
        if !self.archive_settings_open() {
            return;
        }
        let key = link.key;
        self.live_admin.library = Library {
            catalog: Catalog {
                revision: link.revision,
                ..Catalog::default()
            },
            content: Some(Content {
                item: Item {
                    key,
                    title: link.title.clone(),
                    project_name: link.project_name.clone(),
                    ..Item::default()
                },
                link,
            }),
            transcript: Some(Transcript {
                key,
                entries: Vec::new(),
                more: false,
            }),
            ..Library::default()
        };
        self.archive_transcript(key, false, cx);
    }

    fn review_archive_project(&mut self, handle: &str, cx: &mut Context<Self>) {
        let request = json!({"request":"reviewProject","handle":handle});
        self.archive_request(Request::ReviewProject(handle.to_owned()), request, cx);
    }
    fn remove_archive_project(&mut self, cx: &mut Context<Self>) {
        let Some(removal) = &self.live_admin.library.removal else {
            return;
        };
        let request = json!({"request":"removeProject","nonce":removal.nonce,"confirmed":true});
        self.archive_request(Request::RemoveProject, request, cx);
    }
    pub(super) fn archive_project_busy(&self) -> bool {
        let lib = &self.live_admin.library;
        lib.pending.is_some() || lib.review.is_some() || lib.removal.is_some()
    }

    fn archive_project_sessions(&mut self, handle: &str, cx: &mut Context<Self>) {
        let lib = &mut self.live_admin.library;
        if lib.projects.remove(handle).is_some() {
            cx.notify();
            return;
        }
        self.archive_request(
            Request::Project(handle.to_owned()),
            json!({"request":"project","handle":handle}),
            cx,
        );
    }
    fn archive_transcript(&mut self, key: usize, older: bool, cx: &mut Context<Self>) {
        self.archive_request(
            Request::Read(key, older),
            json!({"request":"read","key":key,"older":older}),
            cx,
        );
    }
    fn leave_archive_transcript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(content) = self.live_admin.library.content.take() {
            self.return_to_archive_search(content.link, window, cx);
            return;
        }
        self.live_admin.library.transcript = None;
        self.settings.scroll_epoch += 1;
        self.archive_request(Request::Cancel, json!({"request":"cancel"}), cx);
    }

    fn open_archived_bot_record(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.archive_settings_open()
            || !self.services_ready()
            || !self
                .live_admin
                .library
                .review
                .as_ref()
                .is_some_and(|r| r.bots.contains(&bot_id))
            || !self.live_bots.bots.iter().any(|bot| bot.id == bot_id)
        {
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        if self.live_bots_has_unsaved_draft(Some(&bot_id), cx) {
            self.notice(
                self.theme.tr(
                    "Save or discard your unsaved Bot draft before switching Bots.",
                    "切换 Bot 前请先保存或放弃当前未保存的 Bot 草稿。",
                ),
                cx,
            );
            return;
        }
        self.close_settings(window, cx);
        if self.overlay == Some(Overlay::Settings) {
            return;
        }
        self.navigate(crate::Page::Bots, window, cx);
        self.select_live_bot(bot_id, window, cx);
        self.live_bots.detail_tab = crate::bots_live::LiveDetailTab::Work;
        self.live_bots.work_filter = crate::bots_live::WorkFilter::All;
        self.live_bots.renaming_chat = None;
        self.live_bots.clear_history_view();
        cx.notify();
    }
    fn clear_archive_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive_project_busy() {
            return;
        }
        let library = &mut self.live_admin.library;
        library.project = 0;
        library.agent = 0;
        library.project_label = None;
        library.agent_label = None;
        if let Some(search) = &library.search
            && !search.input.read(cx).value().is_empty()
        {
            search
                .input
                .update(cx, |field, cx| field.set_value("", window, cx));
        } else {
            self.load_settings_archives(false, cx);
        }
    }

    fn review_settings_archives(&mut self, keys: Vec<usize>, cx: &mut Context<Self>) {
        if keys.is_empty() {
            return;
        }
        let request = json!({"request":"review","keys":keys});
        self.archive_request(Request::Review(keys), request, cx);
    }
    fn restore_settings_archives(&mut self, keys: Vec<usize>, cx: &mut Context<Self>) {
        if keys.is_empty() {
            return;
        }
        self.archive_request(
            Request::Restore,
            json!({"request":"restore","keys":keys,"confirmed":true}),
            cx,
        );
    }
    fn delete_settings_archives(&mut self, cx: &mut Context<Self>) {
        let Some(review) = &self.live_admin.library.review else {
            return;
        };
        let request = json!({"request":"delete","nonce":review.nonce,"confirmed":true});
        self.archive_request(Request::Delete, request, cx);
    }
    fn cancel_archive_delete(&mut self, cx: &mut Context<Self>) {
        self.archive_request(Request::Cancel, json!({"request":"cancel"}), cx);
    }
    fn set_archive_filter(&mut self, projects: bool, key: usize, cx: &mut Context<Self>) {
        if self.archive_project_busy() {
            return;
        }
        let library = &mut self.live_admin.library;
        if projects {
            library.project = key;
        } else {
            library.agent = key;
        }
        self.settings.open_menu = None;
        self.load_settings_archives(false, cx);
    }

    pub(crate) fn receive_settings_archives(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((_, _, task_req)) = self
            .live_admin
            .library
            .tasks_pending
            .take_if(|(row, t, _)| *row == id && *t == token)
        {
            match task_req {
                TaskArchiveRequest::List => {
                    let applied = result.as_ref().ok().is_some_and(|data| {
                        let rev = data["revision"].as_u64().unwrap_or(0);
                        if data["action"] != "archives"
                            || data["request"] != "listTasks"
                            || rev <= self.live_admin.library.archived_tasks_revision
                        {
                            return false;
                        }
                        if let Ok(tasks) =
                            serde_json::from_value::<Vec<ArchivedTask>>(data["tasks"].clone())
                        {
                            self.live_admin.library.archived_tasks_revision = rev;
                            self.live_admin.library.archived_tasks = tasks;
                            self.live_admin.library.archived_tasks_failed = false;
                            true
                        } else {
                            false
                        }
                    });
                    if !applied {
                        self.live_admin.library.archived_tasks_failed = true;
                    }
                    cx.notify();
                    return true;
                }
                TaskArchiveRequest::Restore(expected_id) => {
                    let restored_project = result.as_ref().ok().and_then(|data| {
                        let rev = data["revision"].as_u64().unwrap_or(0);
                        if data["action"] != "archives"
                            || data["request"] != "restoreTask"
                            || data["taskId"].as_str() != Some(expected_id.as_str())
                            || rev <= self.live_admin.library.archived_tasks_revision
                        {
                            return None;
                        }
                        let tasks =
                            serde_json::from_value::<Vec<ArchivedTask>>(data["tasks"].clone())
                                .ok()?;
                        self.live_admin.library.archived_tasks_revision = rev;
                        self.live_admin.library.archived_tasks = tasks;
                        self.live_admin.library.archived_tasks_failed = false;
                        Some(data["projectName"].as_str().unwrap_or_default().to_owned())
                    });
                    if let Some(project) = restored_project {
                        let label = view::project_name(self.theme, &project);
                        let msg = self
                            .theme
                            .setting("archived.restored")
                            .replace("{{project}}", label);
                        self.notice(msg, cx);
                        self.request_live_tasks_list(false, cx);
                    } else {
                        let code = result
                            .as_ref()
                            .err()
                            .map(String::as_str)
                            .unwrap_or("request_failed");
                        self.notice(crate::host::live::label(code, self.theme), cx);
                    }
                    cx.notify();
                    return true;
                }
            }
        }

        let Some((_, _, request)) = self
            .live_admin
            .library
            .pending
            .take_if(|(row, t, _)| *row == id && *t == token)
        else {
            return false;
        };
        let Ok(data) = result.as_ref() else {
            self.live_admin.library.failed = true;
            cx.notify();
            return true;
        };
        if data["action"] != "archives" || self.live.is_none() {
            self.live_admin.library.failed = true;
            cx.notify();
            return true;
        }
        let revision = data["revision"].as_u64().unwrap_or(0);
        let same = revision == self.live_admin.library.catalog.revision;
        let applied = match request {
            Request::List(more) => {
                data["request"] == "list"
                    && serde_json::from_value::<Catalog>(data.clone())
                        .is_ok_and(|p| self.live_admin.library.apply_page(p, more))
            }
            Request::Group => {
                same && data["request"] == "group"
                    && serde_json::from_value::<Group>(data["group"].clone()).is_ok_and(|group| {
                        self.live_admin.library.catalog.group = group;
                        self.live_admin.library.collapsed.clear();
                        true
                    })
            }
            Request::Review(keys) => {
                same && data["request"] == "review"
                    && self.archive_settings_open()
                    && serde_json::from_value::<Review>(data.clone())
                        .is_ok_and(|r| self.live_admin.library.apply_review(&keys, r))
            }
            Request::ReviewProject(handle) => {
                if same
                    && data["request"] == "reviewProject"
                    && self.archive_settings_open()
                    && let Ok(review) = serde_json::from_value::<ProjectReview>(data.clone())
                    && review.handle == handle
                    && !review.nonce.is_empty()
                    && self
                        .sidebar
                        .projects
                        .meta
                        .archived_projects
                        .iter()
                        .any(|row| row.handle == handle)
                {
                    self.live_admin.library.removal = Some(review);
                    true
                } else {
                    false
                }
            }
            Request::RemoveProject => {
                if revision <= self.live_admin.library.catalog.revision
                    || data["request"] != "removeProject"
                {
                    false
                } else {
                    self.live_admin.library.selected.clear();
                    self.load_live_projects_meta(cx);
                    self.refresh_admin_storage_stats(cx);
                    self.load_settings_archives(false, cx);
                    true
                }
            }
            Request::Project(handle) => {
                if !same
                    || data["request"] != "project"
                    || data["handle"] != handle
                    || !self
                        .sidebar
                        .projects
                        .meta
                        .archived_projects
                        .iter()
                        .any(|row| row.handle == handle)
                {
                    false
                } else if let Ok(items) = serde_json::from_value::<Vec<Item>>(data["items"].clone())
                    && items.len() <= 2000
                {
                    self.live_admin.library.projects.insert(handle, items);
                    true
                } else {
                    false
                }
            }
            Request::Read(key, older) => {
                let accepted = same
                    && data["request"] == "read"
                    && self.archive_settings_open()
                    && serde_json::from_value::<Transcript>(data.clone())
                        .is_ok_and(|tr| self.live_admin.library.apply_transcript(key, older, tr));
                if accepted && !older {
                    self.settings.scroll_epoch += 1;
                }
                accepted
            }
            Request::Cancel => same && data["request"] == "cancel",
            Request::Delete | Request::Restore => {
                let deleting = matches!(request, Request::Delete);
                if revision <= self.live_admin.library.catalog.revision
                    || data["request"] != if deleting { "delete" } else { "restore" }
                    || !self.apply_restored_archives(&data["restored"], cx)
                {
                    false
                } else {
                    let count = data["done"].as_array().map_or(0, Vec::len);
                    let total = data["total"].as_u64().unwrap_or(0) as usize;
                    self.live_admin.library.selected.clear();
                    let restored = (!deleting && count == 1 && total == 1)
                        .then(|| data["done"][0].as_u64())
                        .flatten()
                        .and_then(|id| self.live_admin.library.item(id as usize))
                        .map(|item| view::restored_notice(self.theme, item));
                    let notice = restored
                        .unwrap_or_else(|| result_notice(self.theme, deleting, count, total));
                    self.notice(notice, cx);
                    self.load_live_projects_meta(cx);
                    self.refresh_admin_storage_stats(cx);
                    self.load_settings_archives(false, cx);
                    true
                }
            }
        };
        if !applied {
            self.live_admin.library.failed = true;
        }
        cx.notify();
        true
    }
}

fn result_notice(t: Theme, deleting: bool, done: usize, total: usize) -> String {
    let key = match (deleting, done == total) {
        (true, true) if done == 1 => "archived.deleted",
        (true, true) => "archived.deletedCount",
        (true, false) => "archived.deletedSome",
        (false, true) => "archived.restoredCount",
        (false, false) => "archived.restoredSome",
    };
    t.setting(key)
        .replace("{{count}}", &done.to_string())
        .replace("{{done}}", &done.to_string())
        .replace("{{total}}", &total.to_string())
        .replace(
            "{{error}}",
            t.tr("Refresh the list and try again.", "请刷新列表后重试。"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(revision: u64, keys: &[usize]) -> Catalog {
        serde_json::from_value(json!({
            "revision":revision,
            "group":"date",
            "more":false,
            "total":3,
            "totalArchived":3,
            "projects":[],
            "agents":[],
            "items":keys.iter().map(|key|json!({
                "key":key,"title":"Test","agent":"codex","project":1,"projectName":"Docs",
                "archivedAt":9,"parent":"","subSessions":0,"deletable":*key!=2,
            })).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn filtered_pages_reject_stale_duplicates_and_prune_selection() {
        let mut library = Library::default();
        assert!(library.apply_page(page(1, &[1, 2]), false));
        library.toggle_selection(&[1, 2, 99]);
        assert_eq!(library.selected, HashSet::from([1, 2]));
        assert!(!library.apply_page(page(1, &[3]), true));
        assert!(!library.apply_page(page(2, &[1]), true));
        assert!(library.apply_page(page(2, &[3]), true));
        assert_eq!(library.catalog.items.len(), 3);
        assert!(library.apply_page(page(3, &[2, 3]), false));
        assert_eq!(library.selected, HashSet::from([2]));
        library.toggle_selection(&[2]);
        assert!(library.selected.is_empty());
    }

    #[test]
    fn read_only_transcript_prepends_valid_pages_only_for_the_open_row() {
        let mut library = Library::default();
        assert!(library.apply_page(page(1, &[1, 2]), false));
        let read = |key: usize, text: &str, more: bool| Transcript {
            key,
            entries: vec![Message {
                kind: "user".into(),
                text: text.to_owned(),
            }],
            more,
        };
        assert!(!library.apply_transcript(1, true, read(1, "ignored", false)));
        assert!(!library.apply_transcript(9, false, read(9, "unknown", false)));
        assert!(library.apply_transcript(1, false, read(1, "latest", true)));
        assert!(!library.apply_transcript(2, true, read(2, "wrong session", false)));
        assert!(library.apply_transcript(1, true, read(1, "earlier", false)));
        assert!(!library.apply_transcript(1, true, read(1, "exhausted", false)));
        let messages = &library.transcript.as_ref().unwrap().entries;
        assert_eq!(
            messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["earlier", "latest"]
        );
    }

    #[test]
    fn delete_review_requires_unchanged_visible_deletable_selection() {
        let mut library = Library::default();
        assert!(library.apply_page(page(1, &[1, 2]), false));
        let review = |id| Review {
            nonce: "bound".into(),
            keys: vec![id],
            bots: vec![],
        };
        assert!(!library.apply_review(&[2], review(2)));
        assert!(!library.apply_review(&[1], review(2)));
        assert!(!library.apply_review(&[3], review(3)));
        assert!(library.apply_review(&[1], review(1)));
        library.toggle_selection(&[1]);
        assert!(library.selected.is_empty());
    }

    #[test]
    fn archived_task_deserializes_with_step_counts() {
        let task: ArchivedTask = serde_json::from_value(json!({
            "id": "t-arch-1",
            "title": "Ship release",
            "workflowName": "Release Flow",
            "status": "done",
            "projectName": "Kettu",
            "archivedAt": 1_700_000_000_000i64,
            "stepDone": 3,
            "stepTotal": 3
        }))
        .unwrap();
        assert_eq!(task.id, "t-arch-1");
        assert_eq!(task.step_done, 3);
        assert_eq!(task.step_total, 3);
    }
}
