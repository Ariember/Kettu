//! Resolve a navigation target outside the initial sidebar catalog.
use super::Summary;
use crate::{Page, Workbench};
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Source {
    pub(crate) origin: Option<String>,
    pub(crate) task_id: Option<String>,
    pub(crate) step_name: Option<String>,
    pub(crate) routine_id: Option<String>,
    pub(crate) bot_id: Option<String>,
}

pub(super) struct Pending {
    id: usize,
    page: Page,
    token: u32,
    session_id: String,
}

#[derive(Deserialize)]
struct LinkedReply {
    action: String,
    session: Summary,
}

impl Pending {
    fn resolve(self, value: &Value) -> Option<Summary> {
        let reply: LinkedReply = serde_json::from_value(value.clone()).ok()?;
        (reply.action == "openLinked"
            && reply.session.id == self.session_id
            && (reply.session.archived_at.is_none() || reply.session.source.listed()))
        .then_some(reply.session)
    }
}

impl Source {
    pub(crate) fn listed(&self) -> bool {
        matches!(self.origin.as_deref(), None | Some("user"))
    }
}

#[derive(Clone)]
enum Target {
    Bot(String),
    Routine(String),
    Task(String),
}

impl super::Live {
    pub(crate) fn linked_row(&self, session: &str) -> Option<usize> {
        self.rows.get(session).copied()
    }
}

impl Workbench {
    pub(crate) fn session_source_link(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use crate::ui::{icon, row};
        use gpui::{prelude::*, px};
        let source = &self.sessions.get(index)?.live.source;
        let t = self.theme;
        let (target, glyph, label) = match source.origin.as_deref()? {
            "task" => (
                Target::Task(source.task_id.clone()?),
                "Layers01Icon",
                source
                    .step_name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| t.tr("Task", "任务").into()),
            ),
            "routine" => (
                Target::Routine(source.routine_id.clone()?),
                "Clock01Icon",
                t.tr("Routine", "例程").to_owned(),
            ),
            "bot_work" | "bot_main" => {
                let bot_id = source.bot_id.clone()?;
                let name = self
                    .live_bots
                    .bots
                    .iter()
                    .find(|b| b.id == bot_id)
                    .map(|bot| bot.name.clone())
                    .unwrap_or_else(|| "Bot".to_owned());
                (Target::Bot(bot_id), "RoboticIcon", name)
            }
            _ => return None,
        };
        Some(
            row()
                .id(("session-parent", index))
                .tab_stop(true)
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .h(px(26.))
                .px(px(5.))
                .gap(px(4.))
                .rounded(px(6.))
                .max_w(px((width * 0.24).clamp(56., 198.)))
                .min_w_0()
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-secondary"))
                .child(icon(glyph, 14., t.c("text-secondary")))
                .when(width >= 460., |d| {
                    d.child(gpui::div().min_w_0().truncate().child(label))
                })
                .child(icon("ArrowRight01Icon", 12., t.c("text-tertiary")))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    match &target {
                        Target::Task(id) => app.open_live_tasks(Some(id.clone()), window, cx),
                        Target::Bot(id) => {
                            app.navigate(Page::Bots, window, cx);
                            app.select_live_bot(id.clone(), window, cx);
                            app.ensure_live_bots_loaded(cx);
                        }
                        Target::Routine(id) => {
                            app.navigate(Page::Routines, window, cx);
                            if let Some(live) = app.live.as_mut() {
                                live.target_routine = Some(id.clone());
                            }
                            app.ensure_live_routines_loaded(cx);
                            cx.notify();
                        }
                    }
                }))
                .into_any_element(),
        )
    }

    fn linked_conversation_session_id(&self) -> Option<&str> {
        self.live_tasks_conversation_session_id()
            .or_else(|| self.bot_terminal_session_id())
    }

    pub(crate) fn sync_linked_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(routine) = self
            .live
            .as_mut()
            .and_then(|live| live.target_routine.take())
            && self.page == Page::Routines
        {
            if self.live_routines.routine(&routine).is_some() {
                self.open_live_routine_detail(&routine, window, cx);
            } else if !self.live_routines.loaded && self.live_routines.load_error.is_none() {
                if let Some(live) = self.live.as_mut() {
                    live.target_routine = Some(routine);
                }
            } else {
                self.notice(self.theme.tr("Routine unavailable.", "例程不可用。"), cx);
            }
        }
        let target = self.linked_conversation_session_id();
        if self
            .live
            .as_ref()
            .and_then(|live| live.task_conversation.as_deref())
            == target
        {
            return;
        }
        let key = target.map(str::to_owned);
        let Some(live) = self.live.as_mut() else {
            return;
        };
        live.task_conversation = key.clone();
        live.task_link = None;
        if let Some(session_id) = key
            && !live.rows.contains_key(&session_id)
        {
            let id = self.active;
            if let Some(token) = self.send_service(
                "sessions",
                id,
                json!({"action":"openLinked","sessionId":session_id}),
                cx,
            ) {
                self.live.as_mut().unwrap().task_link = Some(Pending {
                    id,
                    token,
                    page: self.page,
                    session_id,
                });
            } else if self.page != Page::Bots {
                self.notice(
                    self.theme.tr(
                        "Could not subscribe to task updates.",
                        "无法订阅任务对话更新。",
                    ),
                    cx,
                );
            }
        }
        self.sync_live_sessions(cx);
    }

    pub(crate) fn open_linked_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if session_id.is_empty() || self.live.is_none() {
            return false;
        }
        if let Some(index) = self
            .sessions
            .iter()
            .position(|row| row.can_open_thread() && row.live.session_key() == Some(session_id))
        {
            if let Some(live) = self.live.as_mut() {
                live.linked = None;
            }
            self.open_session(index, window, cx);
            return true;
        }
        let id = self.active;
        let Some(token) = self.send_service(
            "sessions",
            id,
            json!({"action":"openLinked","sessionId":session_id}),
            cx,
        ) else {
            self.notice(
                self.theme
                    .tr("The host is disconnected.", "主机已断开连接。"),
                cx,
            );
            return false;
        };
        self.live.as_mut().unwrap().linked = Some(Pending {
            id,
            token,
            page: self.page,
            session_id: session_id.to_owned(),
        });
        true
    }

    pub(crate) fn receive_linked_session(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self
            .live
            .as_mut()
            .and_then(|live| live.task_link.take_if(|p| p.token == token && p.id == id))
        {
            if self.page == pending.page
                && self.linked_conversation_session_id() == Some(&pending.session_id)
            {
                if let Ok(data) = result
                    && let Some(summary) = pending.resolve(data)
                    && (self.page != Page::Bots
                        || (summary.source.origin.as_deref() == Some("bot_main")
                            && summary.source.bot_id.as_deref()
                                == self.live_bots.selected_bot().map(|bot| bot.id.as_str())))
                    && self.upsert_session_summary(summary, window, cx).is_ok()
                {
                    self.sync_live_sessions(cx);
                } else if self.page != Page::Bots {
                    self.notice(
                        self.theme.tr(
                            "Could not follow the live task conversation.",
                            "无法实时更新任务对话。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            }
            return true;
        }
        let Some(pending) = self.live.as_mut().and_then(|live| {
            live.linked
                .take_if(|pending| pending.token == token && pending.id == id)
        }) else {
            return false;
        };
        if pending.page != self.page || self.active != id {
            return true;
        }
        let key = pending.session_id.clone();
        if let Ok(value) = result
            && let Some(session) = pending.resolve(value)
            && self.upsert_session_summary(session, window, cx).is_ok()
            && let Some(index) = self
                .live
                .as_ref()
                .and_then(|live| live.rows.get(&key))
                .copied()
            && self.sessions[index].can_open_thread()
        {
            self.open_session(index, window, cx);
        } else {
            let t = self.theme;
            let message = match result.as_ref().err().map(String::as_str) {
                Some("not_found" | "session_closed") => t.tr(
                    "This session is archived or no longer available.",
                    "此会话已归档或已不存在。",
                ),
                _ => t.tr(
                    "Could not load the session from its host.",
                    "未能从所属主机加载会话。",
                ),
            };
            self.notice(message, cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Pending {
        Pending {
            id: 3,
            token: 8,
            page: Page::Bots,
            session_id: "run-9".into(),
        }
    }

    #[test]
    fn linked_sessions_preserve_task_context_and_only_preview_archived_user_rows() {
        let mut value = json!({
            "action":"openLinked",
            "session":{
                "id":"run-9", "projectPath":"/orbit","title":"Review","agentId":"codex",
                "permissionCount":0,"status":"ready","createdAt":5,"updatedAt":10,
                "handle":"a", "origin":"task","taskId":"task-1","stepName":"Review"
            }
        });
        let source = request().resolve(&value).unwrap().source;
        assert_eq!(source.task_id.as_deref(), Some("task-1"));
        assert_eq!(source.step_name.as_deref(), Some("Review"));
        value["session"]["id"] = json!("run-10");
        assert!(request().resolve(&value).is_none());
        value["session"]["id"] = json!("run-9");
        value["session"]["archivedAt"] = json!(7);
        assert!(request().resolve(&value).is_none());
        value["session"]["origin"] = json!("user");
        assert_eq!(request().resolve(&value).unwrap().archived_at, Some(7));
    }
}
