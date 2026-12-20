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

fn valid_anchor(anchor: &str) -> bool {
    anchor.len() == 64
        && anchor
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn valid_live_agent_id(agent_id: &str) -> bool {
    let mut parts = agent_id.split('~');
    let Some(harness) = parts.next() else {
        return false;
    };
    let slug = parts.next();
    if parts.next().is_some()
        || harness.is_empty()
        || harness == "fake-agent"
        || harness.len() > 64
        || !harness.as_bytes()[0].is_ascii_lowercase()
        || !harness
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return false;
    }
    match slug {
        None => true,
        Some(slug) => {
            !slug.is_empty()
                && slug.len() <= 40
                && (slug.as_bytes()[0].is_ascii_lowercase() || slug.as_bytes()[0].is_ascii_digit())
                && slug
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForkWorktree {
    New,
    Same,
}

enum Change {
    Rename(Option<String>),
    Pin(bool),
    MarkUnread(bool),
    RegenerateTitle(String),
    Fork {
        worktree: Option<ForkWorktree>,
        anchor: Option<String>,
    },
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
            Self::MarkUnread(unread) => {
                json!({"action":"markUnread", "handle":handle, "unread":unread})
            }
            Self::RegenerateTitle(language) => {
                json!({"action":"regenerateTitle", "handle":handle, "language":language})
            }
            Self::Fork { worktree, anchor } => {
                let mut payload = json!({"action":"fork", "handle":handle});
                let object = payload.as_object_mut().unwrap();
                if let Some(worktree) = worktree {
                    object.insert(
                        "worktree".into(),
                        json!(match worktree {
                            ForkWorktree::New => "new",
                            ForkWorktree::Same => "same",
                        }),
                    );
                }
                if let Some(anchor) = anchor {
                    object.insert("anchor".into(), json!(anchor));
                }
                payload
            }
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
            Self::MarkUnread(unread) => {
                reply.action == "markUnread"
                    && s.unread.is_some_and(|value| {
                        value == *unread
                            || (*unread
                                && (s.permission_count > 0 || matches!(s.status, Status::Failed)))
                    })
            }
            Self::RegenerateTitle(_) => {
                reply.action == "regenerateTitle"
                    && s.title
                        .as_deref()
                        .is_some_and(|title| !title.trim().is_empty())
            }
            Self::Fork { .. } => {
                reply.action == "fork"
                    && !reply.project_failed
                    && reply.project.is_none()
                    && s.pinned_at.is_none()
                    && !s.child
                    && s.handle.as_ref().is_some_and(|handle| !handle.is_empty())
            }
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
            Self::MarkUnread(_) => t.tr(
                "Could not update the unread state.",
                "未能更新会话未读状态。",
            ),
            Self::RegenerateTitle(_) => t.tr(
                "Could not regenerate the session title.",
                "未能重新生成会话标题。",
            ),
            Self::Fork { .. } => t.tr("Could not fork the session.", "未能复制为新会话。"),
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

    pub(crate) fn regenerating(&self) -> bool {
        self.change
            .as_ref()
            .is_some_and(|p| matches!(p.change, Change::RegenerateTitle(_)))
    }

    pub(crate) fn forking(&self) -> bool {
        self.change
            .as_ref()
            .is_some_and(|p| matches!(p.change, Change::Fork { .. }))
    }

    pub(crate) fn can_pin(&self) -> bool {
        !self.child
    }

    pub(crate) fn can_fork(&self) -> bool {
        !self.child
    }

    pub(crate) fn parent_key(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }

    pub(crate) fn is_scratch(&self) -> bool {
        self.scratch
    }

    #[cfg(test)]
    pub(crate) fn bind_test_hierarchy(
        &mut self,
        key: &str,
        parent_id: Option<&str>,
        scratch: bool,
    ) {
        self.key = Some(key.to_owned());
        self.parent_id = parent_id.map(str::to_owned);
        self.child = parent_id.is_some();
        self.scratch = scratch;
    }

    pub(crate) fn is_unlisted(&self) -> bool {
        self.unlisted
    }

    pub(crate) fn copy_id(&self) -> Option<&str> {
        if self.unlisted {
            None
        } else {
            self.session_key()
        }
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

    pub(crate) fn has_live_worktree(&self) -> bool {
        self.worktree.as_ref().is_some_and(|worktree| {
            !worktree.path.is_empty() && worktree.state != "removed" && worktree.state != "gone"
        })
    }

    pub(crate) fn fork_blocker(&self, t: Theme) -> Option<&'static str> {
        matches!(
            self.host_info.status,
            Some(Status::Starting | Status::Failed | Status::AuthRequired)
        )
        .then(|| {
            t.tr(
                "Wait for the session to be ready before forking.",
                "请等待会话就绪后再复制。",
            )
        })
    }

    fn same_session_identity(&self, s: &Summary) -> bool {
        self.live.session_key() == Some(s.id.as_str())
            && valid_live_agent_id(&s.agent_id)
            && self.live.created_at == s.created_at
            && self.live.scratch == s.scratch
            && s.scratch == s.project_path.is_empty()
            && self.project == s.project_path
    }

    fn same_session(&self, s: &Summary) -> bool {
        self.same_session_identity(s) && self.live.agent_id == s.agent_id
    }

    fn owns_summary(&self, s: &Summary) -> bool {
        self.live.handle.is_some() && self.live.handle == s.handle && self.same_session(s)
    }

    fn owns_handoff_summary(&self, s: &Summary) -> bool {
        self.live.handle.is_some()
            && self.live.handle == s.handle
            && self.same_session_identity(s)
            && (self.live.agent_id == s.agent_id || (!self.archived && s.archived_at.is_none()))
    }

    fn accepts_fork(&self, s: &Summary, by_reply: bool) -> bool {
        self.live
            .session_key()
            .is_some_and(|key| key != s.id.as_str())
            && valid_live_agent_id(&s.agent_id)
            && (by_reply || self.live.agent_id == s.agent_id)
            && self.live.scratch == s.scratch
            && s.scratch == s.project_path.is_empty()
            && self.project == s.project_path
    }

    fn accepts_delegate_child(&self, s: &Summary, expected_agent_id: &str) -> bool {
        self.live.handle.is_some()
            && !self.archived
            && !self.live.unlisted
            && !self.live.child
            && self
                .live
                .session_key()
                .is_some_and(|key| key != s.id.as_str())
            && s.child
            && s.archived_at.is_none()
            && s.pinned_at.is_none()
            && s.agent_id == expected_agent_id
            && valid_live_agent_id(&s.agent_id)
            && self.live.scratch == s.scratch
            && s.scratch == s.project_path.is_empty()
            && self.project == s.project_path
            && s.handle
                .as_deref()
                .is_some_and(|h| !h.is_empty() && Some(h) != self.live.handle.as_deref())
    }

    fn apply_catalog_summary(&mut self, summary: Summary, untitled: &'static str, visible: bool) {
        self.live.error = None;
        self.apply_summary(summary, untitled);
        if visible {
            self.unread = false;
        }
    }

    fn apply_saved_summary(&mut self, summary: Summary, untitled: &'static str, visible: bool) {
        let was_running = self.running;
        let explicit_unread = summary.unread;
        self.apply_summary(summary, untitled);
        if self.archived {
            return;
        }
        if visible {
            self.unread = false;
        } else if explicit_unread.is_none() && was_running && !self.running {
            self.unread = true;
        }
    }
}

impl Workbench {
    fn is_session_visible(&self, id: usize) -> bool {
        self.page == Page::Chat && (self.active == id || self.split.contains(id))
    }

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
        } else if row.live.regenerating() {
            Some(t.tr("Regenerating title…", "正在重新生成标题…"))
        } else if row.live.forking() {
            Some(t.tr("Forking session…", "正在复制会话…"))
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

    pub(crate) fn toggle_session_unread(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        if self.is_session_visible(id) {
            self.notice(
                self.theme
                    .tr("This session is in view.", "此会话当前可见。"),
                cx,
            );
            return false;
        }
        let unread = !self.sessions[id].unread;
        if self.live.is_some() {
            return self.change_session(id, Change::MarkUnread(unread), cx);
        }
        self.sessions[id].unread = unread;
        cx.notify();
        true
    }

    pub(crate) fn regenerate_live_session_title(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() {
            return false;
        }
        let language = self.theme.tr("en", "zh-CN").to_owned();
        if self.change_session(id, Change::RegenerateTitle(language), cx) {
            self.notice(
                self.theme.tr("Regenerating title…", "正在重新生成标题…"),
                cx,
            );
            true
        } else {
            false
        }
    }

    pub(crate) fn fork_live_session(
        &mut self,
        id: usize,
        same_worktree: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() {
            return false;
        }
        let t = self.theme;
        if !self.sessions[id].live.can_fork() {
            self.notice(
                t.tr(
                    "Only top-level sessions can be forked.",
                    "只能复制顶层会话。",
                ),
                cx,
            );
            return false;
        }
        if let Some(reason) = self.sessions[id].fork_blocker(t) {
            self.notice(reason, cx);
            return false;
        }
        let live_worktree = self.sessions[id].has_live_worktree();
        if same_worktree && !live_worktree {
            self.notice(super::label("not_found", t), cx);
            return false;
        }
        let worktree = if same_worktree {
            Some(ForkWorktree::Same)
        } else if live_worktree {
            Some(ForkWorktree::New)
        } else {
            None
        };
        if self.change_session(
            id,
            Change::Fork {
                worktree,
                anchor: None,
            },
            cx,
        ) {
            self.notice(t.tr("Forking session…", "正在复制会话…"), cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn live_reply_anchor(&self, id: usize, index: usize) -> Option<String> {
        self.live.as_ref()?;
        let row = self.sessions.get(id)?;
        if self.session_change_blocker(id).is_some()
            || !row.live.current()
            || !row.live.can_fork()
            || row.fork_blocker(self.theme).is_some()
        {
            return None;
        }
        if !matches!(
            row.messages.get(index),
            Some(crate::session::Message::Assistant(_))
        ) {
            return None;
        }
        let anchor = self.host.as_ref()?.message_anchor(id, index)?;
        valid_anchor(anchor).then(|| anchor.to_owned())
    }

    pub(crate) fn fork_live_reply(
        &mut self,
        id: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || id >= self.sessions.len() {
            return false;
        }
        let t = self.theme;
        if let Some(reason) = self.session_change_blocker(id) {
            self.notice(reason, cx);
            return false;
        }
        if !self.sessions[id].live.can_fork() {
            self.notice(
                t.tr(
                    "Only top-level sessions can be forked.",
                    "只能复制顶层会话。",
                ),
                cx,
            );
            return false;
        }
        if let Some(reason) = self.sessions[id].fork_blocker(t) {
            self.notice(reason, cx);
            return false;
        }
        let verified = self.sessions[id].live.current()
            && valid_anchor(&anchor)
            && self
                .host
                .as_ref()
                .and_then(|host| host.message_index(id, &anchor))
                .is_some_and(|index| {
                    self.host
                        .as_ref()
                        .and_then(|host| host.message_anchor(id, index))
                        == Some(anchor.as_str())
                        && matches!(
                            self.sessions[id].messages.get(index),
                            Some(crate::session::Message::Assistant(_))
                        )
                });
        if !verified {
            self.notice(
                t.tr(
                    "This reply can no longer be forked. Refresh the conversation and try again.",
                    "无法从这条回复复制会话，请刷新会话后重试。",
                ),
                cx,
            );
            return false;
        }
        let worktree = self.sessions[id]
            .has_live_worktree()
            .then_some(ForkWorktree::New);
        if self.change_session(
            id,
            Change::Fork {
                worktree,
                anchor: Some(anchor),
            },
            cx,
        ) {
            self.notice(t.tr("Forking session…", "正在复制会话…"), cx);
            true
        } else {
            false
        }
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

    pub(crate) fn parent_session(&self, id: usize) -> Option<usize> {
        let live = self.live.as_ref()?;
        let child = self.sessions.get(id)?;
        if !child.session_available() || child.is_draft() {
            return None;
        }
        let parent_key = child.live.parent_key()?;
        let &parent_id = live.rows.get(parent_key)?;
        let parent = self.sessions.get(parent_id)?;
        if parent_id == id
            || !parent.session_available()
            || parent.is_draft()
            || parent.project != child.project
            || parent.live.is_scratch() != child.live.is_scratch()
        {
            return None;
        }
        // Reject cyclic ancestor chains so navigation never loops.
        let mut seen = HashSet::from([id]);
        let mut cursor = parent_id;
        loop {
            if !seen.insert(cursor) {
                return None;
            }
            let current = self.sessions.get(cursor)?;
            let Some(next_key) = current.live.parent_key() else {
                break;
            };
            let Some(&next_id) = live.rows.get(next_key) else {
                break;
            };
            let Some(next) = self.sessions.get(next_id) else {
                break;
            };
            if !next.session_available()
                || next.is_draft()
                || next.project != current.project
                || next.live.is_scratch() != current.live.is_scratch()
            {
                break;
            }
            cursor = next_id;
        }
        Some(parent_id)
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
        let visible = self.is_session_visible(id);
        self.sessions[id].apply_catalog_summary(
            summary,
            self.theme.tr("Untitled session", "未命名会话"),
            visible,
        );
        id
    }

    fn valid_catalog(&self, summaries: &[Summary], archived: bool) -> bool {
        let live = self.live.as_ref().unwrap();
        let mut seen = HashSet::new();
        summaries.iter().all(|s| {
            s.archived_at.is_some() == archived
                && valid_live_agent_id(&s.agent_id)
                && s.scratch == s.project_path.is_empty()
                && s.handle.as_ref().is_some_and(|h| !h.is_empty())
                && seen.insert(&s.id)
                && live.rows.get(&s.id).is_none_or(|&id| {
                    let row = &self.sessions[id];
                    // Only a new connection can issue a new handle for a saved row.
                    let matches = if archived {
                        row.same_session(s)
                    } else {
                        row.same_session_identity(s)
                    };
                    matches && (row.live.handle.is_none() || row.live.handle == s.handle)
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

    pub(crate) fn register_delegated_session(
        &mut self,
        parent_id: usize,
        expected_agent_id: &str,
        value: Value,
    ) -> Result<usize, &'static str> {
        let Some(live) = &self.live else {
            return Err("unsupported_op");
        };
        let Some(parent) = self.sessions.get(parent_id) else {
            return Err("invalid_session_id");
        };
        let summary: Summary = serde_json::from_value(value).map_err(|_| "conflict")?;
        if !self.valid_catalog(std::slice::from_ref(&summary), false)
            || !parent.accepts_delegate_child(&summary, expected_agent_id)
            || live.rows.contains_key(&summary.id)
        {
            return Err("conflict");
        }
        Ok(self.catalog_row(summary))
    }

    fn mark_session_missing(&mut self, id: usize) {
        self.live_drafts.drop_row(id);
        let removed_key = self.sessions[id].live.key.clone();
        let row = &mut self.sessions[id];
        row.live.unlisted = true;
        row.live.error = Some("not_found".into());
        row.live.handle = None;
        row.live.parent_id = None;
        row.live.change = None;
        row.live.permissions = 0;
        row.running = false;
        row.waiting = false;
        if let Some(key) = removed_key.as_deref() {
            for other in &mut self.sessions {
                if other.live.parent_id.as_deref() == Some(key) {
                    other.live.parent_id = None;
                }
            }
        }
        self.live
            .as_mut()
            .unwrap()
            .archives
            .ids
            .retain(|&i| i != id);
    }

    pub(super) fn upsert_session_summary(
        &mut self,
        summary: Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if let Some(&id) = self.live.as_ref().unwrap().rows.get(&summary.id) {
            return self.apply_saved_session_update(id, summary, true, window, cx);
        }
        // Another device can start a session without a local draft or create reply.
        if !self.valid_catalog(std::slice::from_ref(&summary), false) {
            return Err("invalid_session_id");
        }
        let id = self.catalog_row(summary);
        if self.page == Page::Overview && self.sessions[id].waiting {
            self.sync_live_sessions(cx);
        }
        Ok(())
    }

    fn apply_saved_session_update(
        &mut self,
        id: usize,
        summary: Summary,
        allow_handoff: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let owns = if allow_handoff {
            self.sessions[id].owns_handoff_summary(&summary)
        } else {
            self.sessions[id].owns_summary(&summary)
        };
        if !owns {
            return Err("invalid_session_id");
        }
        let visible = self.is_session_visible(id);
        let row = &mut self.sessions[id];
        let agent_changed = row.live.agent_id != summary.agent_id;
        let was_waiting = row.waiting;
        let was_archived = row.archived;
        row.apply_saved_summary(
            summary,
            self.theme.tr("Untitled session", "未命名会话"),
            visible,
        );
        if agent_changed
            && self.active == id
            && matches!(
                self.composer.open_menu,
                Some(
                    crate::composer::ComposerMenu::Model
                        | crate::composer::ComposerMenu::Permission
                )
            )
        {
            self.composer.open_menu = None;
        }
        if self.sessions[id].archived {
            self.live_drafts.drop_row(id);
            if !was_archived {
                self.leave_removed_session(id, window, cx);
                if self.live.as_ref().unwrap().archives.visible {
                    self.load_archives(0, cx);
                }
            }
            return Ok(());
        }
        if was_archived {
            self.live_drafts.drop_row(id);
            self.live
                .as_mut()
                .unwrap()
                .archives
                .ids
                .retain(|&i| i != id);
        }
        if was_archived || (self.page == Page::Overview && was_waiting != self.sessions[id].waiting)
        {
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

    pub(crate) fn apply_restored_archives(
        &mut self,
        value: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ok(summaries) = serde_json::from_value::<Vec<Summary>>(value.clone()) else {
            return false;
        };
        if self.live.is_none() || !self.valid_catalog(&summaries, false) {
            return false;
        }
        for summary in summaries {
            // A summary event can restore this row before the settings reply.
            // Preserve any draft started after that host event.
            let was_archived = self
                .live
                .as_ref()
                .and_then(|live| live.rows.get(&summary.id))
                .is_some_and(|&index| self.sessions[index].archived);
            let index = self.catalog_row(summary);
            if was_archived {
                self.live_drafts.drop_row(index);
            }
            if let Some(live) = &mut self.live {
                live.archives.ids.retain(|id| *id != index);
            }
        }
        self.sync_live_sessions(cx);
        true
    }

    pub(crate) fn receive_sessions(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token != 0 && self.receive_settings_archives(id, token, &result, cx) {
            return;
        }
        let Some(live) = &self.live else { return };
        if token == 0 {
            if id == 0
                && let Ok(data) = result
            {
                if data["event"] == "removed"
                    && let Some(key) = data["key"].as_str()
                    && let Some(&index) = live.rows.get(key)
                {
                    self.mark_session_missing(index);
                    self.leave_removed_session(index, window, cx);
                } else if data["event"] == "children"
                    && let Ok(summaries) =
                        serde_json::from_value::<Vec<Summary>>(data["sessions"].clone())
                {
                    let mut changed = false;
                    for summary in summaries {
                        let Some(&index) = self
                            .live
                            .as_ref()
                            .and_then(|live| live.rows.get(&summary.id))
                        else {
                            continue;
                        };
                        if self
                            .apply_saved_session_update(index, summary, false, window, cx)
                            .is_ok()
                        {
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                }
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
        let mut forked_id = None;
        let reply = result
            .and_then(|data| serde_json::from_value::<Reply>(data).map_err(|_| "conflict".into()))
            .and_then(|reply| {
                if !change.confirmed(&reply) {
                    return Err("conflict".into());
                }
                if let Change::Fork { anchor, .. } = &change {
                    if !self.sessions[id].accepts_fork(&reply.session, anchor.is_some())
                        || self
                            .live
                            .as_ref()
                            .unwrap()
                            .rows
                            .contains_key(&reply.session.id)
                    {
                        return Err("conflict".into());
                    }
                    forked_id = Some(self.catalog_row(reply.session));
                    return Ok(());
                }
                self.apply_saved_session_update(id, reply.session, false, window, cx)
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
                "session_busy" if matches!(change, Change::Fork { .. }) => t.tr(
                    "Wait for the session to be ready before forking.",
                    "请等待会话就绪后再复制。",
                ),
                "invalid_entry" | "invalid_request"
                    if matches!(
                        change,
                        Change::Fork {
                            anchor: Some(_),
                            ..
                        }
                    ) =>
                {
                    t.tr(
                        "This reply can no longer be forked. Refresh the conversation and try again.",
                        "无法从这条回复复制会话，请刷新会话后重试。",
                    )
                }
                "empty_text" if matches!(change, Change::RegenerateTitle(_)) => t.tr(
                    "Send a message before regenerating the title.",
                    "请先发送消息再重新生成标题。",
                ),
                "agent_unavailable" if matches!(change, Change::Fork { .. }) => t.tr(
                    "This agent is unavailable or does not support forking.",
                    "当前智能体不可用或不支持复制会话。",
                ),
                "agent_unavailable" if matches!(change, Change::RegenerateTitle(_)) => t.tr(
                    "No lightweight model is available to regenerate the title.",
                    "没有可用于重新生成标题的轻量模型。",
                ),
                "operation_restricted" if matches!(change, Change::Fork { .. }) => t.tr(
                    "Only top-level sessions can be forked.",
                    "只能复制顶层会话。",
                ),
                "auth_required" | "session_busy" | "not_found" => super::label(&error, t),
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
            Change::RegenerateTitle(_) => {
                self.notice(t.tr("Title updated.", "已更新会话标题。"), cx);
            }
            Change::Fork { .. } => {
                if let Some(new_id) = forked_id {
                    if self.overlay.is_none() {
                        self.open_session(new_id, window, cx);
                        self.locate_active_session(cx);
                    } else {
                        self.notice(t.tr("Forked session created.", "已复制为新会话。"), cx);
                    }
                }
            }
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
    fn summary_deserializes_prompt_cache_states() {
        let mut row = saved();
        assert_eq!(
            row.live.summary_cache(),
            crate::session::SummaryCache::Unknown
        );

        row.apply_summary(summary(json!({"cache":{"state":"none"}})), "Untitled");
        assert_eq!(row.live.summary_cache(), crate::session::SummaryCache::None);

        row.apply_summary(
            summary(json!({
                "cache": {
                    "state": "known",
                    "lastRequestAt": 1000,
                    "ttl": 300000,
                    "expiresAt": 301000,
                    "estimate": true
                }
            })),
            "Untitled",
        );
        assert_eq!(
            row.live.summary_cache(),
            crate::session::SummaryCache::Known {
                last_request_at: 1000,
                ttl: 300_000,
                expires_at: 301_000,
                estimate: true,
            }
        );

        row.apply_summary(summary(json!({})), "Untitled");
        assert_eq!(
            row.live.summary_cache(),
            crate::session::SummaryCache::Unknown
        );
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

    #[test]
    fn unread_and_regenerate_and_fork_replies_require_exact_confirmation() {
        let mut row = saved();
        assert_eq!(row.live.copy_id(), Some("saved"));
        assert!(row.live.can_fork());

        let mark_unread = Change::MarkUnread(true);
        assert_eq!(
            mark_unread.request("current"),
            json!({"action": "markUnread", "handle": "current", "unread": true})
        );
        assert!(!mark_unread.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({})),
            project: None,
            project_failed: false,
        }));
        assert!(!mark_unread.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({"unread": false})),
            project: None,
            project_failed: false,
        }));
        assert!(mark_unread.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({"unread": true})),
            project: None,
            project_failed: false,
        }));
        assert!(mark_unread.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({"unread": false, "permissionCount": 1})),
            project: None,
            project_failed: false,
        }));
        let mark_read = Change::MarkUnread(false);
        assert!(!mark_read.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({"unread": true})),
            project: None,
            project_failed: false,
        }));
        assert!(mark_read.confirmed(&Reply {
            action: "markUnread".into(),
            session: summary(json!({"unread": false})),
            project: None,
            project_failed: false,
        }));

        let regen = Change::RegenerateTitle("zh-CN".into());
        assert_eq!(
            regen.request("current"),
            json!({"action": "regenerateTitle", "handle": "current", "language": "zh-CN"})
        );
        assert!(!regen.confirmed(&Reply {
            action: "regenerateTitle".into(),
            session: summary(json!({"title": "   "})),
            project: None,
            project_failed: false,
        }));
        assert!(regen.confirmed(&Reply {
            action: "regenerateTitle".into(),
            session: summary(json!({"title": "AI 标题"})),
            project: None,
            project_failed: false,
        }));

        let fork = Change::Fork {
            worktree: Some(ForkWorktree::Same),
            anchor: None,
        };
        assert_eq!(
            fork.request("current"),
            json!({"action": "fork", "handle": "current", "worktree": "same"})
        );
        let reply_anchor = "a".repeat(64);
        assert!(valid_anchor(&reply_anchor));
        assert!(!valid_anchor("not-a-hex-anchor"));
        assert!(!valid_anchor(&"A".repeat(64)));
        let reply_fork = Change::Fork {
            worktree: Some(ForkWorktree::New),
            anchor: Some(reply_anchor.clone()),
        };
        assert_eq!(
            reply_fork.request("current"),
            json!({
                "action": "fork",
                "handle": "current",
                "worktree": "new",
                "anchor": reply_anchor,
            })
        );
        let valid_fork = summary(json!({
            "id": "forked",
            "handle": "fork-handle",
            "title": "Original (fork)",
            "createdAt": 10,
            "updatedAt": 10,
            "unread": false
        }));
        assert!(fork.confirmed(&Reply {
            action: "fork".into(),
            session: summary(json!({
                "id": "forked",
                "handle": "fork-handle",
                "title": "Original (fork)",
                "createdAt": 10,
                "updatedAt": 10,
                "unread": false
            })),
            project: None,
            project_failed: false,
        }));
        assert!(row.accepts_fork(&valid_fork, false));
        assert!(!row.accepts_fork(
            &summary(json!({"id": "saved", "handle": "fork-handle"})),
            false
        ));
        assert!(!row.accepts_fork(
            &summary(json!({
                "id": "forked",
                "handle": "fork-handle",
                "projectPath": "/other"
            })),
            false
        ));
        let takeover_fork = summary(json!({
            "id": "forked",
            "handle": "fork-handle",
            "agentId": "claude-code"
        }));
        assert!(!row.accepts_fork(&takeover_fork, false));
        assert!(row.accepts_fork(&takeover_fork, true));
        assert!(!fork.confirmed(&Reply {
            action: "fork".into(),
            session: summary(json!({"id": "forked", "handle": "fork-handle", "pinnedAt": 2})),
            project: None,
            project_failed: false,
        }));
        assert!(!fork.confirmed(&Reply {
            action: "fork".into(),
            session: summary(json!({"id": "forked", "handle": "fork-handle", "child": true})),
            project: None,
            project_failed: false,
        }));
        assert!(!fork.confirmed(&Reply {
            action: "fork".into(),
            session: summary(json!({"id": "forked", "handle": ""})),
            project: None,
            project_failed: false,
        }));
        row.live.unlisted = true;
        assert_eq!(row.live.copy_id(), None);
    }

    #[test]
    fn unread_reconciles_visible_sessions_reconnects_and_legacy_fallback() {
        let mut hidden = saved();
        hidden.apply_catalog_summary(summary(json!({"unread": true})), "Untitled", false);
        assert!(hidden.unread);

        // Visible active/split rows must never be marked unread on reconnect or summary push.
        let mut active = saved();
        active.apply_catalog_summary(summary(json!({"unread": true})), "Untitled", true);
        assert!(!active.unread);
        active.apply_saved_summary(
            summary(json!({"status": "running", "unread": false})),
            "Untitled",
            true,
        );
        active.apply_saved_summary(
            summary(json!({"status": "ready", "unread": true})),
            "Untitled",
            true,
        );
        assert!(!active.unread);

        // Explicit `unread: false` prevents false unread when a turn finishes already read elsewhere.
        hidden.apply_saved_summary(
            summary(json!({"status": "running", "unread": false})),
            "Untitled",
            false,
        );
        assert!(!hidden.unread && hidden.running);
        hidden.apply_saved_summary(
            summary(json!({"status": "ready", "unread": false})),
            "Untitled",
            false,
        );
        assert!(!hidden.unread);

        // Legacy payload without `unread` keeps turn-completion inference for hidden rows only.
        hidden.apply_saved_summary(summary(json!({"status": "running"})), "Untitled", false);
        hidden.apply_saved_summary(summary(json!({"status": "ready"})), "Untitled", false);
        assert!(hidden.unread);
        // Reconnect with explicit `unread: false` clears persisted unread.
        hidden.apply_catalog_summary(summary(json!({"unread": false})), "Untitled", false);
        assert!(!hidden.unread);
    }

    #[test]
    fn handoff_summary_updates_agent_preserves_draft_and_rejects_invalid_or_rpc_mismatches() {
        let mut row = saved();
        row.draft = "keep my unsent text".into();
        let handoff = summary(json!({"agentId": "claude-code"}));
        // Write RPC replies still require the exact existing agentId.
        assert!(!row.owns_summary(&handoff));
        // Live summary push accepts a real non-fake agent handoff when immutable fields match.
        assert!(row.owns_handoff_summary(&handoff));
        for bad in [
            summary(json!({"agentId": "fake-agent"})),
            summary(json!({"agentId": "fake-agent~work"})),
            summary(json!({"agentId": ""})),
            summary(json!({"agentId": "Bad Agent"})),
            summary(json!({"agentId": "claude-code", "handle": "wrong"})),
            summary(json!({"agentId": "claude-code", "id": "other"})),
            summary(json!({"agentId": "claude-code", "createdAt": 999})),
            summary(json!({"agentId": "claude-code", "projectPath": "/other"})),
            summary(json!({"agentId": "claude-code", "scratch": true, "projectPath": ""})),
            summary(json!({"agentId": "claude-code", "archivedAt": 5})),
        ] {
            assert!(!row.owns_handoff_summary(&bad));
        }

        row.apply_saved_summary(handoff, "Untitled", false);
        assert_eq!(row.live.agent_id, "claude-code");
        assert_eq!(row.agent, "ClaudeMark");
        assert_eq!(row.live.handle.as_deref(), Some("current"));
        assert_eq!(row.draft, "keep my unsent text");
        assert!(row.owns_summary(&summary(json!({"agentId": "claude-code"}))));

        // Disconnected rows without a handle must never match a summary push.
        row.live.disconnect();
        assert!(!row.owns_handoff_summary(&summary(json!({"agentId": "codex", "handle": null}))));

        // Parent link preserves child status, ignores self-reference, and clears on archive.
        let mut child_row = saved();
        child_row.apply_summary(
            summary(json!({"id": "child", "parentId": "saved", "child": true})),
            "Untitled",
        );
        assert_eq!(child_row.live.parent_key(), Some("saved"));
        assert!(!child_row.live.can_pin() && !child_row.live.can_fork());
        child_row.apply_summary(
            summary(json!({"id": "child", "parentId": "child", "child": true})),
            "Untitled",
        );
        assert_eq!(child_row.live.parent_key(), None);
        child_row.apply_summary(
            summary(json!({"id": "child", "parentId": "saved", "child": true, "archivedAt": 9})),
            "Untitled",
        );
        assert_eq!(child_row.live.parent_key(), None);
    }

    #[test]
    fn delegate_child_validation_enforces_parent_ownership_and_immutables() {
        let parent = saved();
        let valid_child = summary(json!({
            "id": "child-1",
            "agentId": "claude-code",
            "projectPath": "/project",
            "handle": "child-handle",
            "child": true,
            "archivedAt": null,
            "pinnedAt": null,
        }));
        assert!(parent.accepts_delegate_child(&valid_child, "claude-code"));

        for bad in [
            summary(
                json!({"id": "saved", "agentId": "claude-code", "handle": "child-handle", "child": true}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "codex", "handle": "child-handle", "child": true}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "fake-agent", "handle": "child-handle", "child": true}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "child-handle", "child": false}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "current", "child": true}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "", "child": true}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "child-handle", "child": true, "projectPath": "/other"}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "child-handle", "child": true, "scratch": true, "projectPath": ""}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "child-handle", "child": true, "archivedAt": 10}),
            ),
            summary(
                json!({"id": "child-1", "agentId": "claude-code", "handle": "child-handle", "child": true, "pinnedAt": 10}),
            ),
        ] {
            assert!(!parent.accepts_delegate_child(&bad, "claude-code"));
        }

        // Child or disconnected parents cannot accept delegated children.
        let mut child_parent = saved();
        child_parent.live.child = true;
        assert!(!child_parent.accepts_delegate_child(&valid_child, "claude-code"));

        let mut disconnected_parent = saved();
        disconnected_parent.live.disconnect();
        assert!(!disconnected_parent.accepts_delegate_child(&valid_child, "claude-code"));
    }
}
