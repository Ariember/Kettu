use super::*;
use crate::{Page, bots_live::BotTakeoverRequest};
use gpui::WeakEntity;

pub(super) struct Takeover {
    id: usize,
    bot_id: String,
    owner: WeakEntity<Workbench>,
    name: String,
}

fn accepted(reply: &Value, bot_id: &str) -> bool {
    reply["action"] == "takeoverBot" && reply["botId"] == bot_id
}

fn takeover_error_message(zh: bool, code: &str) -> &'static str {
    match code {
        "not_found" => {
            if zh {
                "未找到该 Bot 的同步备份或接管信息。"
            } else {
                "No synced backup or fallback was found for this Bot."
            }
        }
        "session_busy" => {
            if zh {
                "当前有其他同步操作正在进行，请稍后重试。"
            } else {
                "Another sync operation is in progress. Try again in a moment."
            }
        }
        "operation_restricted" => {
            if zh {
                "当前宿主状态无法接管 Bot。"
            } else {
                "Bot takeover is unavailable in the current host state."
            }
        }
        "conflict" => {
            if zh {
                "接管期间同步状态发生变化，请刷新后重试。"
            } else {
                "Sync state changed during takeover. Refresh and try again."
            }
        }
        "invalid_request" => {
            if zh {
                "接管请求参数无效。"
            } else {
                "The takeover request data is invalid."
            }
        }
        _ => {
            if zh {
                "宿主未能完成 Bot 接管。"
            } else {
                "The host could not complete Bot takeover."
            }
        }
    }
}

impl Workbench {
    pub(crate) fn request_local_takeover(
        &mut self,
        request: BotTakeoverRequest,
        source: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.active;
        if self
            .live_account
            .takeovers
            .values()
            .any(|p| p.bot_id == request.raw_bot_id)
        {
            return true;
        }
        let Some(token) = self.send_service(
            "account",
            id,
            json!({"action":"takeoverBot","botId":request.raw_bot_id,"fallback":request.fallback}),
            cx,
        ) else {
            return false;
        };
        self.live_account.takeovers.insert(
            token,
            Takeover {
                id,
                bot_id: request.raw_bot_id,
                owner: source,
                name: request.name,
            },
        );
        true
    }

    pub(super) fn receive_bot_takeover(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let takeovers = &mut self.live_account.takeovers;
        if takeovers.get(&token).is_none_or(|p| p.id != id) {
            return false;
        }
        let Some(request) = takeovers.remove(&token) else {
            return false;
        };
        let success = result
            .as_ref()
            .is_ok_and(|reply| accepted(reply, &request.bot_id));
        let message = if success {
            if let Ok(reply) = result
                && let Some(sync_snap) = reply.get("sync").filter(|v| v.is_object())
            {
                let ctx = self.live_sync_context();
                self.live_account
                    .sync
                    .receive(0, 0, None, ctx, Ok(sync_snap.clone()));
            }
            if self.page != Page::Bots {
                self.navigate(Page::Bots, window, cx);
            }
            self.select_live_bot(request.bot_id, window, cx);
            self.refresh_live_bots(cx);
            window.activate_window();
            if self.theme.zh {
                format!("已在本机接管「{}」。", request.name)
            } else {
                format!("Took over {} on this computer.", request.name)
            }
        } else {
            let reason = match result {
                Err(code) => takeover_error_message(self.theme.zh, code),
                Ok(_) => self.theme.tr("Unexpected response", "返回的结果不正确"),
            };
            if self.theme.zh {
                format!("无法接管「{}」，{reason}", request.name)
            } else {
                format!("Could not take over {}. {reason}", request.name)
            }
        };
        self.notice(message.clone(), cx);
        let _ = request
            .owner
            .update(cx, |remote, cx| remote.notice(message, cx));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_taken_bot_before_opening_it_on_the_local_host() {
        let reply =
            json!({"action":"takeoverBot","botId":"bot_a","source":"fallback","synced":false});
        assert!(accepted(&reply, "bot_a"));
        assert!(!accepted(&reply, "bot_b"));
        assert!(!accepted(
            &json!({"action":"moveHome","botId":"bot_a"}),
            "bot_a"
        ));
    }

    #[test]
    fn maps_host_takeover_error_codes_to_safe_user_messages() {
        assert!(takeover_error_message(false, "not_found").contains("No synced backup"));
        assert!(takeover_error_message(true, "session_busy").contains("同步操作"));
        assert!(!takeover_error_message(false, "secret-token-raw").contains("secret-token"));
    }
}
