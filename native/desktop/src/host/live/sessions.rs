//! Saved rows retain their indices, drafts and panels across archive and restore.
//! Only the host's catalog, summary events and verified write replies change them.
use super::{Slot, Status, Summary};
use crate::{Page, Session, Theme, Workbench};
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Archives {
    pub visible: bool,
    pub ids: Vec<usize>,
    pub page: u32,
    pub more: bool,
    pub pending: Option<u32>,
    pub failed: bool,
}

#[derive(Deserialize)]
struct ArchivePage {
    action: String,
    page: u32,
    sessions: Vec<Summary>,
    more: bool,
}

#[derive(Deserialize)]
struct Reply {
    action: String,
    session: Summary,
    project: Option<super::Project>,
    #[serde(default, rename = "projectFailed")]
    project_failed: bool,
}

enum Change {
    Rename(Option<String>),
    Pin(bool),
    Archive,
    Restore {
        active: usize,
        page: Page,
        archive_page: u32,
    },
}

impl Change {
    fn request(&self, handle: &str) -> Value {
        match self {
            Self::Rename(title) => json!({"action":"rename", "handle":handle, "title":title}),
            Self::Pin(pinned) => json!({"action":"pin", "handle":handle, "pinned":pinned}),
            Self::Archive => json!({"action":"archive", "handle":handle}),
            Self::Restore { .. } => json!({"action":"restore", "handle":handle}),
        }
    }

    fn confirmed(&self, reply: &Reply) -> bool {
        let s = &reply.session;
        if s.archived_at.is_some() != matches!(self, Self::Archive)
            || reply.project.as_ref().is_some_and(|project| {
                !matches!(self, Self::Restore { .. }) || project.path != s.project_path
            })
        {
            return false;
        }
        match self {
            Self::Rename(title) => {
                reply.action == "rename" && (title.is_none() || s.title == *title)
            }
            Self::Pin(value) => reply.action == "pin" && s.pinned_at.is_some() == *value,
            Self::Archive => reply.action == "archive",
            Self::Restore { .. } => reply.action == "restore",
        }
    }

    fn failed(&self, t: Theme) -> &'static str {
        match self {
            Self::Rename(_) => t.tr("Could not save the session title.", "未能保存会话标题。"),
            Self::Pin(_) => t.tr(
                "Could not update the pinned session.",
                "未能更新会话置顶状态。",
            ),
            Self::Archive => t.tr("Could not archive the session.", "未能归档会话。"),
            Self::Restore { .. } => t.tr("Could not restore the session.", "未能恢复会话。"),
        }
    }
}

pub(super) struct Pending {
    token: u32,
    change: Change,
}

impl Slot {
    pub(super) fn archiving(&self) -> bool {
        self.change
            .as_ref()
            .is_some_and(|p| matches!(p.change, Change::Archive))
    }

    pub(crate) fn changing(&self) -> bool {
        self.change.is_some()
    }

    pub(crate) fn can_pin(&self) -> bool {
        !self.child
    }

    fn take_change(&mut self, token: u32) -> Option<Change> {
        self.change.take_if(|p| p.token == token).map(|p| p.change)
    }
}

impl Session {
    pub(crate) fn session_available(&self) -> bool {
        !self.archived && !self.live.unlisted
    }

    fn archive_busy(&self) -> bool {
        self.running
            || self.waiting
            || self.queue.has_messages()
            || (self.live.key.is_some()
                && (self.live.summary_busy
                    || self.live.permissions > 0
                    || matches!(
                        self.host_info.status,
                        Some(Status::Starting | Status::Running | Status::AwaitingPermission)
                    )
                    || self.side_chat.pending()
                    || !self.side_chat.chat.queue.is_empty()
                    || self
                        .side_chat
                        .chat
                        .entries
                        .iter()
                        .any(|e| e.status == crate::sidechat::Status::Answering)))
    }

    pub(crate) fn archive_blocker(&self, sending: bool, t: Theme) -> Option<&'static str> {
        (sending || self.archive_busy()).then(|| super::label("archive_busy", t))
    }

    fn same_session(&self, s: &Summary) -> bool {
        self.live.session_key() == Some(s.id.as_str())
            && self.live.agent_id == s.agent_id
            && self.live.created_at == s.created_at
            && self.project == s.project_path
    }

    fn owns_summary(&self, s: &Summary) -> bool {
        self.live.handle == s.handle && self.same_session(s)
    }
}

impl Workbench {
    pub(crate) fn session_change_blocker(&self, id: usize) -> Option<&'static str> {
        self.live.as_ref()?;
        let row = &self.sessions[id];
        let t = self.theme;
        if !self.services_ready() {
            Some(t.tr("Connect to local services first.", "请先连接本机服务。"))
        } else if row.live.unlisted {
            Some(super::label("not_found", t))
        } else if row.live.handle.is_none() {
            Some(t.tr("Wait for the session to be saved.", "请等待会话保存完成。"))
        } else if row.live.changing() {
            Some(t.tr("Saving session changes…", "正在保存会话更改…"))
        } else {
            None
        }
    }

    fn change_session(&mut self, id: usize, change: Change, cx: &mut Context<Self>) -> bool {
        if let Some(reason) = self.session_change_blocker(id) {
            self.notice(reason, cx);
            return false;
        }
        let row = &self.sessions[id];
        let Some(handle) = row.live.handle.as_deref() else {
            return false;
        };
        if row.archived != matches!(change, Change::Restore { .. }) {
            self.notice(super::label("not_found", self.theme), cx);
            return false;
        }
        let Some(token) = self.send_service("sessions", id, change.request(handle), cx) else {
            self.notice(change.failed(self.theme), cx);
            return false;
        };
        self.sessions[id].live.change = Some(Pending { token, change });
        cx.notify();
        true
    }

    pub(crate) fn rename_live_session(
        &mut self,
        id: usize,
        value: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let title = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if !title.is_empty() && self.sessions[id].title == title {
            return true;
        }
        self.change_session(id, Change::Rename((!title.is_empty()).then_some(title)), cx)
    }

    pub(crate) fn toggle_session_pin(&mut self, id: usize, cx: &mut Context<Self>) {
        let pinned = !self.sessions[id].pinned;
        if self.live.is_some() {
            if !self.sessions[id].live.can_pin() {
                self.notice(
                    self.theme.tr(
                        "Only top-level sessions can be pinned.",
                        "只能置顶顶层会话。",
                    ),
                    cx,
                );
                return;
            }
            self.change_session(id, Change::Pin(pinned), cx);
            return;
        }
        self.sessions[id].pinned = pinned;
        if pinned {
            self.sidebar.pinned_collapsed = false;
        }
        cx.notify();
    }

    pub(crate) fn archive_live_session(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        self.change_session(id, Change::Archive, cx)
    }

    pub(crate) fn restore_live_session(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        let change = Change::Restore {
            active: self.active,
            page: self.page,
            archive_page: live.archives.page,
        };
        self.change_session(id, change, cx);
    }

    pub(crate) fn load_archives(&mut self, page: u32, cx: &mut Context<Self>) {
        let pending = self.send_service("sessions", 0, json!({"action":"list", "page":page}), cx);
        if let Some(live) = &mut self.live {
            live.archives = Archives {
                visible: true,
                pending,
                page,
                failed: pending.is_none(),
                ..Default::default()
            };
            cx.notify();
        }
    }

    pub(crate) fn disconnect_sessions(&mut self) {
        if let Some(live) = &mut self.live {
            live.archives = Archives {
                visible: live.archives.visible,
                failed: true,
                ..Default::default()
            };
        }
        for row in &mut self.sessions {
            row.live.change = None;
            row.live.handle = None;
        }
    }

    fn catalog_row(&mut self, summary: Summary) -> usize {
        let live = self.live.as_mut().unwrap();
        let id = *live.rows.entry(summary.id.clone()).or_insert_with(|| {
            self.sessions
                .push(Session::blank(String::new(), self.theme));
            self.sessions.len() - 1
        });
        let row = &mut self.sessions[id];
        row.live.error = None;
        row.apply_summary(summary, self.theme.tr("Untitled session", "未命名会话"));
        id
    }

    fn valid_catalog(&self, summaries: &[Summary], archived: bool) -> bool {
        let live = self.live.as_ref().unwrap();
        let mut seen = HashSet::new();
        summaries.iter().all(|s| {
            s.archived_at.is_some() == archived
                && s.handle.as_ref().is_some_and(|h| !h.is_empty())
                && seen.insert(&s.id)
                && live.rows.get(&s.id).is_none_or(|&id| {
                    let row = &self.sessions[id];
                    // Only a new connection can issue a new handle for a saved row.
                    row.same_session(s)
                        && (row.live.handle.is_none() || row.live.handle == s.handle)
                })
        })
    }

    pub(super) fn update_session_catalog(
        &mut self,
        sessions: Vec<Summary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !self.valid_catalog(&sessions, false) {
            return Err("invalid_session_id");
        }
        let live = self.live.as_ref().unwrap();
        let reload_archives = live.archives.visible;
        let mut missing: HashSet<_> = live
            .rows
            .values()
            .copied()
            .filter(|&id| self.sessions[id].session_available())
            .collect();
        for summary in sessions {
            missing.remove(&self.catalog_row(summary));
        }
        // A disconnect may have lost the archive acknowledgement. The new
        // catalog is authoritative. Do not subscribe to the old active row.
        let mut missing: Vec<_> = missing.into_iter().collect();
        missing.sort_by_key(|&id| id == self.active);
        for &id in &missing {
            self.mark_session_missing(id);
        }
        for id in missing {
            self.leave_removed_session(id, window, cx);
        }
        if reload_archives {
            self.load_archives(0, cx);
        }
        Ok(())
    }

    fn mark_session_missing(&mut self, id: usize) {
        let row = &mut self.sessions[id];
        row.live.unlisted = true;
        row.live.error = Some("not_found".into());
        row.live.handle = None;
        row.live.change = None;
        row.live.permissions = 0;
        row.running = false;
        row.waiting = false;
        self.live
            .as_mut()
            .unwrap()
            .archives
            .ids
            .retain(|&i| i != id);
    }

    pub(super) fn update_saved_session(
        &mut self,
        id: usize,
        summary: Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let row = &mut self.sessions[id];
        if !row.owns_summary(&summary) {
            return Err("invalid_session_id");
        }
        let was_running = row.running;
        let was_waiting = row.waiting;
        let was_archived = row.archived;
        row.apply_summary(summary, self.theme.tr("Untitled session", "未命名会话"));
        if row.archived {
            if !was_archived {
                self.leave_removed_session(id, window, cx);
                if self.live.as_ref().unwrap().archives.visible {
                    self.load_archives(0, cx);
                }
            }
            return Ok(());
        }
        if was_running && !row.running && (id != self.active || self.page != Page::Chat) {
            row.unread = true;
        }
        if was_archived {
            self.live
                .as_mut()
                .unwrap()
                .archives
                .ids
                .retain(|&i| i != id);
        }
        if was_archived || (self.page == Page::Overview && was_waiting != row.waiting) {
            self.sync_live_sessions(cx);
        }
        Ok(())
    }

    fn receive_archives(
        &mut self,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self.live.as_mut().unwrap();
        live.archives.pending = None;
        let expected = live.archives.page;
        let Some(page) = result
            .ok()
            .and_then(|v| serde_json::from_value::<ArchivePage>(v).ok())
            .filter(|p| {
                p.action == "list"
                    && p.page == expected
                    && p.sessions.len() <= 25
                    && self.valid_catalog(&p.sessions, true)
            })
        else {
            self.live.as_mut().unwrap().archives.failed = true;
            return;
        };
        // A fresh archive page can arrive before a summary event from another window.
        let live = self.live.as_ref().unwrap();
        let mut removed: Vec<_> = page
            .sessions
            .iter()
            .filter_map(|s| live.rows.get(&s.id).copied())
            .filter(|&id| self.sessions[id].session_available())
            .collect();
        let ids = page
            .sessions
            .into_iter()
            .map(|s| self.catalog_row(s))
            .collect();
        let archives = &mut self.live.as_mut().unwrap().archives;
        archives.ids = ids;
        archives.more = page.more;
        removed.sort_by_key(|&id| id == self.active);
        for id in removed {
            self.leave_removed_session(id, window, cx);
        }
    }

    pub(crate) fn receive_sessions(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = &self.live else { return };
        if token == 0 {
            if id == 0
                && let Ok(data) = result
                && data["event"] == "removed"
                && let Some(key) = data["key"].as_str()
                && let Some(&index) = live.rows.get(key)
            {
                self.mark_session_missing(index);
                self.leave_removed_session(index, window, cx);
            }
            return;
        }
        if id == 0 && live.archives.pending == Some(token) {
            self.receive_archives(result, window, cx);
            return;
        }
        let Some(change) = self.sessions[id].live.take_change(token) else {
            return;
        };
        let t = self.theme;
        let mut project_failed = false;
        let reply = result
            .and_then(|data| serde_json::from_value::<Reply>(data).map_err(|_| "conflict".into()))
            .and_then(|reply| {
                if !change.confirmed(&reply) {
                    return Err("conflict".into());
                }
                self.update_saved_session(id, reply.session, window, cx)
                    .map_err(String::from)?;
                project_failed = reply.project_failed;
                if let Some(project) = reply.project {
                    let projects = &mut self.live.as_mut().unwrap().projects;
                    if let Some(known) = projects.iter_mut().find(|p| p.path == project.path) {
                        *known = project;
                    } else {
                        projects.push(project);
                    }
                }
                Ok(())
            });
        if let Err(error) = reply {
            let message = match error.as_str() {
                "session_busy" if matches!(change, Change::Archive) => {
                    super::label("archive_busy", t)
                }
                "session_busy" | "not_found" => super::label(&error, t),
                "invalid_session_id" | "conflict" => t.tr(
                    "Could not confirm this change. Reconnect to check the session.",
                    "未能确认更改，请重新连接并核对会话。",
                ),
                _ => change.failed(t),
            };
            self.notice(message, cx);
            if matches!(change, Change::Archive) {
                self.sync_live_sessions(cx);
            }
            return;
        }
        match change {
            Change::Pin(true) => self.sidebar.pinned_collapsed = false,
            Change::Restore {
                active,
                page,
                archive_page,
            } => {
                let archives = &mut self.live.as_mut().unwrap().archives;
                if archives.visible
                    && archives.page == archive_page
                    && archives.pending.is_none()
                    && self.active == active
                    && self.page == page
                    && self.overlay.is_none()
                {
                    archives.visible = false;
                    self.open_session(id, window, cx);
                    self.locate_active_session(cx);
                } else if !project_failed {
                    self.notice(t.tr("Session restored.", "已恢复会话。"), cx);
                }
                if project_failed {
                    self.notice(t.tr(
                        "Session restored. Its project is unavailable. Check the folder and reconnect.",
                        "会话已恢复，但所属项目不可用。请检查文件夹并重新连接。",
                    ), cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(fields: Value) -> Summary {
        let mut record = json!({
            "id": "saved", "agentId": "codex", "projectPath": "/project",
            "title": "Original", "createdAt": 1, "updatedAt": 2,
            "permissionCount": 0, "status": "closed", "handle": "current",
        });
        record
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(record).unwrap()
    }

    fn saved() -> Session {
        let mut row = Session::new(String::new(), "Draft", "CodexMark", Vec::new());
        row.apply_summary(summary(json!({})), "Untitled");
        row
    }

    #[test]
    fn archive_retains_the_draft_and_restore_requires_a_fresh_replica() {
        let mut row = saved();
        row.draft = "unsent".into();
        row.apply_summary(
            summary(json!({"pinnedAt":2,"title":"Saved title"})),
            "Untitled",
        );
        assert_eq!(row.title, "Saved title");
        assert!(row.pinned && row.session_available());
        row.live.epoch = Some(1);
        assert_eq!(row.live.accept(Some(1), 0), Ok(true));
        row.apply_summary(summary(json!({"archivedAt":3})), "Untitled");
        assert!(!row.pinned && !row.session_available());
        assert!(!row.needs_live_thread(Page::Chat, true));
        assert!(!row.needs_live_thread(Page::Overview, true));
        assert_eq!(row.live_blocker(), Some("not_found"));
        row.live.disconnect();
        row.apply_summary(summary(json!({"title":null,"handle":"new"})), "Untitled");
        assert_eq!(row.title, "Untitled");
        assert_eq!(row.draft, "unsent");
        assert!(row.session_available() && !row.is_draft());
        assert_eq!(row.live_blocker(), Some("opening"));
        row.live.epoch = Some(2);
        assert_eq!(row.live.accept(Some(1), 0), Ok(false));
        assert_eq!(row.live.accept(Some(2), 0), Ok(true));
        assert_eq!(row.live_blocker(), None);
    }

    #[test]
    fn archive_checks_unwatched_summaries_and_in_flight_messages() {
        let mut row = saved();
        for fields in [
            json!({"status":"starting"}),
            json!({"status":"running"}),
            json!({"status":"awaiting_permission"}),
            json!({"permissionCount":1}),
            json!({"background":true}),
        ] {
            row.apply_summary(summary(fields), "Untitled");
            assert!(row.archive_busy());
        }
        row.apply_summary(summary(json!({"child":true})), "Untitled");
        assert!(!row.archive_busy() && !row.live.can_pin());
        row.queue.pending.insert(7, "queued".into());
        assert!(row.archive_busy());
        row.queue.pending.clear();
        row.queue.editing.insert("item".into(), "editing".into());
        assert!(row.archive_busy());
    }

    #[test]
    fn an_old_reply_cannot_confirm_or_consume_a_different_change() {
        let mut row = saved();
        row.live.change = Some(Pending {
            token: 8,
            change: Change::Archive,
        });
        assert_eq!(row.live_blocker(), Some("archiving"));
        assert!(row.live.take_change(7).is_none());
        assert!(row.live.changing() && !row.archived);
        assert!(!row.owns_summary(&summary(json!({"id":"other"}))));
        assert!(!row.owns_summary(&summary(json!({"projectPath":"/other"}))));
        assert!(!row.owns_summary(&summary(json!({"createdAt":999}))));
        assert!(!row.owns_summary(&summary(json!({"handle":"previous"}))));
        assert!(row.owns_summary(&summary(json!({}))));
        let change = row.live.take_change(8).unwrap();
        assert!(!change.confirmed(&Reply {
            action: "archive".into(),
            session: summary(json!({})),
            project: None,
            project_failed: false,
        }));
        assert!(change.confirmed(&Reply {
            action: "archive".into(),
            session: summary(json!({"archivedAt":3})),
            project: None,
            project_failed: false,
        }));
        assert!(row.live.take_change(8).is_none());
        row.live.change = Some(Pending {
            token: 9,
            change: Change::Pin(true),
        });
        row.live.disconnect();
        assert!(row.live.take_change(9).is_none());
        assert!(!row.pinned && !row.archived);
        assert_eq!(row.live.session_key(), Some("saved"));
        assert!(row.live.handle.is_none());
    }
}
