//! Per-connection routes for plugin requests from the local desktop adapter.
use super::*;
use serde_json::{Value, json};

pub(super) struct Notice {
    key: u64,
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
        if !self.system_notifications_available() || self.is_remote_workspace() {
            return;
        }
        let Some(key) = data["key"].as_u64().filter(|k| *k > 0 && *k < (1 << 53)) else {
            return;
        };
        // The OS backend still owns notification delivery and global shortcuts on
        // Windows. The desktop only supplies focus and plays approved sound presets.
        match data["op"].as_str() {
            Some("noticeSupport") => {
                self.live_settings.plugin_notice_support = data["enabled"].as_bool() == Some(true);
                cx.notify();
                return;
            }
            Some("noticeBackground") => {
                let allow = self.live_settings.plugin_notice_support
                    && self.settings.notify_plugins
                    && !window.is_window_active()
                    && cx.active_window().is_none();
                self.plugin_desktop_event(key, if allow { "ready" } else { "failed" }, cx);
                return;
            }
            Some("noticeTone") => {
                if self.live_settings.plugin_notice_support
                    && self.settings.notify_plugins
                    && let Ok(tone) = serde_json::from_value::<Preset>(data["preset"].clone())
                {
                    let mut prefs = Preferences::from_settings(&self.settings);
                    prefs.sounds[Scenario::TurnEnded] = tone;
                    if let Some(preset) = prefs.tone(
                        Scenario::TurnEnded,
                        window.is_window_active() || cx.active_window().is_some(),
                    ) {
                        self.play_notification_tone(Scenario::TurnEnded, preset, cx);
                    }
                }
                return;
            }
            _ if cfg!(windows) => return,
            _ => {}
        }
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

    pub(crate) fn preview_plugin_notice_sound(&mut self, preset: Preset, cx: &mut Context<Self>) {
        self.stop_sound_preview(cx);
        if preset != Preset::None
            && self.live_settings.plugin_notice_support
            && !self.is_remote_workspace()
        {
            self.play_test_tone(Scenario::TurnEnded, preset, cx);
        }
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
}
