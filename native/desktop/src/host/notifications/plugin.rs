//! Per-connection routes for plugin requests from the local desktop adapter.
use super::*;
use serde_json::{Value, json};

pub(super) struct Notice {
    key: u64,
    #[cfg(target_os = "linux")]
    _cancel: async_channel::Sender<()>,
    #[cfg(not(target_os = "linux"))]
    _expiry: gpui::Task<()>,
}

impl Workbench {
    pub(crate) fn plugin_desktop_event(&mut self, key: u64, event: &str, cx: &mut Context<Self>) {
        self.send_service(
            "market",
            0,
            json!({
                "action": "pluginDesktopEvent", "key": key, "event": event,
            }),
            cx,
        );
    }

    pub(crate) fn receive_plugin_desktop(
        &mut self,
        data: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() || self.is_remote_workspace() || cfg!(windows) {
            return;
        }
        let Some(key) = data["key"]
            .as_u64()
            .filter(|k| *k > 0 && *k <= (1 << 53) - 1)
        else {
            return;
        };
        let ok = match data["op"].as_str() {
            Some("register") => data["accelerator"].as_str().is_some_and(|combo| {
                combo.len() <= 96
                    && self
                        .live_settings
                        .hotkeys
                        .bind_plugin(key, combo, window, cx)
            }),
            Some("notify") => {
                let (Some(title), Some(body)) = (data["title"].as_str(), data["body"].as_str())
                else {
                    return;
                };
                if title.len() <= 2048
                    && body.len() <= 2048
                    && self
                        .host
                        .as_ref()
                        .is_some_and(|h| h.notifications.plugin_notices.len() < 256)
                {
                    self.show_plugin_notice(key, title.to_owned(), body.to_owned(), cx);
                    return;
                }
                false
            }
            Some("release") => {
                self.live_settings.hotkeys.release_plugin(key);
                if let Some(host) = &mut self.host {
                    host.notifications.plugin_notices.retain(|tag, notice| {
                        if notice.key != key {
                            return true;
                        }
                        cx.dismiss_system_notification(tag).detach();
                        false
                    });
                }
                return;
            }
            _ => false,
        };
        self.plugin_desktop_event(key, if ok { "ready" } else { "failed" }, cx);
    }

    pub(crate) fn handle_plugin_notice(
        &mut self,
        tag: &str,
        action: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(notice) = self
            .host
            .as_mut()
            .and_then(|h| h.notifications.plugin_notices.remove(tag))
        else {
            return false;
        };
        cx.dismiss_system_notification(tag).detach();
        self.plugin_desktop_event(
            notice.key,
            if action.is_none() {
                "clicked"
            } else {
                "closed"
            },
            cx,
        );
        true
    }

    #[cfg(not(target_os = "linux"))]
    fn show_plugin_notice(
        &mut self,
        key: u64,
        title: String,
        body: String,
        cx: &mut Context<Self>,
    ) {
        ensure_app_identity(cx);
        let tag = notification_tag();
        let expiry_tag = tag.clone();
        // macOS may silently remove a banner without delivering a response.
        // Retire both the notification and its callback after five minutes.
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(300))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.handle_plugin_notice(&expiry_tag, Some("expired"), cx)
            });
        });
        let Some(host) = &mut self.host else { return };
        host.notifications.plugin_notices.insert(
            tag.clone(),
            Notice {
                key,
                _expiry: expiry,
            },
        );
        cx.show_system_notification(SystemNotification {
            tag: tag.into(),
            title: title.into(),
            body: body.into(),
            actions: vec![gpui::SystemNotificationAction {
                id: "close".into(),
                label: self.theme.tr("Close", "关闭").into(),
            }],
        });
        self.plugin_desktop_event(key, "ready", cx);
    }

    #[cfg(target_os = "linux")]
    fn show_plugin_notice(
        &mut self,
        key: u64,
        title: String,
        body: String,
        cx: &mut Context<Self>,
    ) {
        use notify_rust::{Notification, NotificationResponse};
        let Some(host) = &mut self.host else { return };
        let tag = notification_tag();
        let (cancel, cancelled) = async_channel::bounded::<()>(1);
        host.notifications.plugin_notices.insert(
            tag.clone(),
            Notice {
                key,
                _cancel: cancel,
            },
        );
        let (tx, rx) = async_channel::bounded(2);
        // GPUI omits the freedesktop close signal. Keep the handle for revocation
        // when the host disconnects or replaces a notice while it is visible.
        cx.background_executor()
            .spawn(async move {
                let body = body
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                let Ok(handle) = Notification::new()
                    .appname("Kettu")
                    .summary(&title)
                    .body(&body)
                    .action("default", "")
                    .show_async()
                    .await
                else {
                    let _ = tx.try_send("failed");
                    return;
                };
                let _ = tx.try_send("ready");
                futures_lite::future::race(
                    async {
                        let mut clicked = false;
                        handle
                            .wait_for_action_async(|r| {
                                clicked = matches!(r, NotificationResponse::Default)
                            })
                            .await;
                        let _ = tx.try_send(if clicked { "clicked" } else { "closed" });
                    },
                    async {
                        let _ = cancelled.recv().await;
                        handle.close_async().await;
                    },
                )
                .await;
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let Some(host) = &mut this.host else { return };
                    if !host.notifications.plugin_notices.contains_key(&tag) {
                        return;
                    }
                    if event != "ready" {
                        host.notifications.plugin_notices.remove(&tag);
                    }
                    this.plugin_desktop_event(key, event, cx);
                });
            }
        })
        .detach();
    }
}
