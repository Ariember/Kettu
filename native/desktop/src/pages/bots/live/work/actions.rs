//! Real host action dispatchers and fallback response handler for the Bot `Work` tab.
//! Delegates primary delivery, memory proposal, bulk delete, and channel actions to
//! `bots_live::space` and `bots_live::channels`; keeps fallback `space.*` dispatch only for
//! requests not yet hydrated in `space.tasks`.

use gpui::{Context, Window};
use serde_json::{Value, json};

use crate::{
    Workbench,
    bots_live::LiveDetailTab,
    pages::bots::live::work::model::{
        BulkDeleteConfirmState, CleanupConfirmState, WorkPendingOp, WorkRichRequest, WorkSubView,
        WorkUiRegistry, WorkUiState, safe_external_http_url,
    },
};

impl Workbench {
    pub(super) fn work_ui_snapshot(&self, bot_id: &str, cx: &Context<Self>) -> WorkUiState {
        let key = cx.entity_id();
        cx.try_global::<WorkUiRegistry>()
            .and_then(|reg| reg.by_workbench.get(&key))
            .cloned()
            .map(|mut st| {
                st.sync_bot(bot_id);
                st
            })
            .unwrap_or_else(|| {
                let mut st = WorkUiState::default();
                st.sync_bot(bot_id);
                st
            })
    }

    pub(super) fn update_work_ui<R>(
        &mut self,
        bot_id: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut WorkUiState) -> R,
    ) -> R {
        let key = cx.entity_id();
        let res = {
            let reg = cx.default_global::<WorkUiRegistry>();
            let st = reg.by_workbench.entry(key).or_default();
            st.sync_bot(bot_id);
            f(st)
        };
        cx.notify();
        res
    }

    fn send_work_fallback_op(
        &mut self,
        bot_id: &str,
        payload: Value,
        op: WorkPendingOp,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service("bots", row_id, payload, cx) {
            self.update_work_ui(bot_id, cx, |st| {
                st.work_error = None;
                st.pending_ops.insert(token, (row_id, op));
            });
        }
    }

    /// Opens a validated external PR URL, or falls back to opening the linked work session when
    /// the host has not projected a direct PR URL.
    pub(super) fn work_open_pr_or_session(
        &mut self,
        pr_url: Option<&str>,
        session_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = pr_url.and_then(safe_external_http_url) {
            cx.open_url(url);
            return;
        }
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            self.open_live_bot_session_in_thread(sid, window, cx);
        }
    }

    /// Fallback host-move for `waiting_host` requests not yet present in `bots_live::space`.
    pub(super) fn work_send_move_request(
        &mut self,
        bot_id: &str,
        request_id: String,
        target_host_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.update_work_ui(bot_id, cx, |st| {
            st.move_picker_req_id = None;
        });
        self.send_work_fallback_op(
            bot_id,
            json!({
                "action": "space.moveRequest",
                "botId": bot_id,
                "requestId": request_id,
                "hostId": target_host_id,
            }),
            WorkPendingOp::MoveRequest {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    /// Fallback cleanup for requests not yet hydrated in `bots_live::space`. Opens an inline
    /// confirmation card whenever `needs_cleanup_confirm` is true.
    pub(super) fn work_request_cleanup(
        &mut self,
        bot_id: &str,
        req: &WorkRichRequest,
        cx: &mut Context<Self>,
    ) {
        if req.needs_cleanup_confirm {
            self.update_work_ui(bot_id, cx, |st| {
                st.confirm_cleanup = Some(CleanupConfirmState {
                    bot_id: bot_id.to_owned(),
                    request_id: req.id.clone(),
                    title: req.title.clone(),
                    branch: req.branch.clone(),
                    has_undelivered_worktree: req.has_undelivered_worktree,
                });
            });
            return;
        }
        self.send_work_fallback_op(
            bot_id,
            json!({
                "action": "space.cleanupRequests",
                "botId": bot_id,
                "requestIds": [req.id],
            }),
            WorkPendingOp::CleanupRequests {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    /// Executes a confirmed fallback worktree/task cleanup (`space.cleanupRequests`).
    pub(super) fn work_confirm_cleanup(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let confirm = self.update_work_ui(bot_id, cx, |st| st.confirm_cleanup.take());
        let Some(confirm) = confirm else {
            return;
        };
        let target_bot = confirm.bot_id;
        self.send_work_fallback_op(
            &target_bot,
            json!({
                "action": "space.cleanupRequests",
                "botId": target_bot,
                "requestIds": [confirm.request_id],
                "confirmed": true,
            }),
            WorkPendingOp::CleanupRequests {
                bot_id: target_bot.clone(),
            },
            cx,
        );
    }

    /// Fallback detach for work sessions not yet present in `bots_live::space`.
    pub(super) fn work_send_detach_session(
        &mut self,
        bot_id: &str,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_work_fallback_op(
            bot_id,
            json!({
                "action": "space.detachSession",
                "botId": bot_id,
                "requestId": request_id,
            }),
            WorkPendingOp::DetachSession {
                bot_id: bot_id.to_owned(),
            },
            cx,
        );
    }

    /// Opens an inline confirmation card for permanently deleting one or more finished work
    /// records from the `Archived` or `Record` view.
    pub(super) fn work_begin_bulk_delete(
        &mut self,
        bot_id: &str,
        from_view: WorkSubView,
        items: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        self.update_work_ui(bot_id, cx, |st| {
            st.confirm_bulk_delete = Some(BulkDeleteConfirmState {
                bot_id: bot_id.to_owned(),
                from_view,
                items,
            });
        });
    }

    /// Confirms permanent deletion of selected finished work records through `bots_live::space`
    /// so `receive_bot_space` updates `space.tasks` and shows the completion notice.
    pub(super) fn work_confirm_bulk_delete(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        let confirm = self.update_work_ui(bot_id, cx, |st| st.confirm_bulk_delete.take());
        let Some(confirm) = confirm else {
            return;
        };
        let target_bot = confirm.bot_id;
        let ids: Vec<String> = confirm.items.into_iter().map(|(id, _)| id).collect();
        if ids.is_empty() {
            return;
        }
        self.update_work_ui(&target_bot, cx, |st| {
            for id in &ids {
                st.selected_archived.remove(id);
                st.selected_record.remove(id);
            }
        });
        self.delete_bot_space_requests_confirmed(target_bot, ids, cx);
    }

    /// Opens a waiting Bot chat inside the `Chat` tab (selecting the target chat).
    pub(super) fn work_open_bot_chat(
        &mut self,
        chat_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.detail_tab = LiveDetailTab::Chat;
        self.live_bots.inspect_work_session_id = None;
        self.select_live_bot_chat(chat_id, window, cx);
    }

    /// Receives fallback `space.*` responses issued by `work/actions.rs` when `bots_live::space`
    /// had not yet loaded the request. Wired from `bots_live.rs::receive_bots` after
    /// `receive_bot_space`.
    pub(crate) fn receive_bot_work(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            return false;
        }
        let key = cx.entity_id();
        let slot = {
            let Some(reg) = cx.try_global::<WorkUiRegistry>() else {
                return false;
            };
            if !reg
                .by_workbench
                .get(&key)
                .is_some_and(|st| st.pending_ops.contains_key(&token))
            {
                return false;
            }
            let reg_mut = cx.default_global::<WorkUiRegistry>();
            reg_mut
                .by_workbench
                .get_mut(&key)
                .and_then(|st| st.pending_ops.remove(&token))
        };
        let Some((row_id, op)) = slot else {
            return false;
        };
        if row_id != id {
            return true;
        }

        let t = self.theme;
        let val = match result {
            Ok(v) => v,
            Err(code) => {
                let reg = cx.default_global::<WorkUiRegistry>();
                let st = reg.by_workbench.entry(key).or_default();
                st.work_error = Some(code.clone());
                cx.notify();
                return true;
            }
        };

        {
            let reg = cx.default_global::<WorkUiRegistry>();
            let st = reg.by_workbench.entry(key).or_default();
            st.work_error = None;
        }

        match op {
            WorkPendingOp::MoveRequest { bot_id } => {
                self.refresh_bot_space_work(&bot_id, cx);
            }
            WorkPendingOp::CleanupRequests { bot_id } => {
                let count = val["requests"].as_array().map_or(1, Vec::len);
                let msg = if t.zh {
                    format!("已清理 {count} 件任务 · 工作记录仍保留")
                } else {
                    format!("Cleaned up {count} task(s) · Kept in work record")
                };
                self.notice(msg, cx);
                self.refresh_bot_space_work(&bot_id, cx);
            }
            WorkPendingOp::DetachSession { bot_id } => {
                self.notice(
                    t.tr(
                        "Detached work session into regular project sessions.",
                        "已将该工作会话移到项目列表。",
                    ),
                    cx,
                );
                self.refresh_bot_space_work(&bot_id, cx);
            }
        }

        cx.notify();
        true
    }
}
