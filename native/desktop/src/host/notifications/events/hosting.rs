//! Account-discovery requests and newly paired devices. The local service
//! supplies a separate event for a successful join. Existing device snapshots
//! and reconnections must never be interpreted as fresh joins.
use super::*;
use crate::hosts_live::incoming::{Snapshot, now_unix_ms};
use gpui::SystemNotificationAction;

impl Targets {
    fn update_hosting(&mut self, snapshot: &Snapshot, now: i64) -> (Vec<String>, Option<u64>) {
        let request = snapshot
            .discovery
            .as_ref()
            .filter(|q| snapshot.enabled && !q.approved && q.request_id != 0 && q.expires_at > now)
            .map(|q| q.request_id);
        let mut dismissed = Vec::new();
        self.posted.retain(|(tag, target)| {
            let retain = match target {
                Target::Pairing(id) => request == Some(*id),
                Target::Joined { id, added_at } => {
                    snapshot.enabled
                        && snapshot
                            .device(id)
                            .is_some_and(|device| device.added_at == *added_at)
                }
                _ => true,
            };
            if !retain {
                dismissed.push(tag.clone());
            }
            retain
        });
        let new_request = request.filter(|&id| Some(id) != self.last_discovery);
        self.last_discovery = request;
        (dismissed, new_request)
    }

    fn joined_target(&mut self, snapshot: &Snapshot, event: &Value) -> Option<Target> {
        let revision = event.get("revision")?.as_u64()?;
        if event.get("event")?.as_str()? != "deviceJoined"
            || !snapshot.enabled
            || revision != snapshot.revision
            || revision <= self.last_joined_revision
        {
            return None;
        }
        let device = snapshot.device(event.get("deviceId")?.as_str()?)?;
        self.last_joined_revision = revision;
        Some(Target::Joined {
            id: device.id.clone(),
            added_at: device.added_at,
        })
    }
}

// A peer controls its display name. Keep identifiers, links and challenge-like
// codes out of the operating system's notification history.
pub(super) fn display_label<'a>(name: &'a str, private_id: &str, fallback: &'a str) -> &'a str {
    let name = name.trim();
    if name.is_empty()
        || name == private_id
        || name.chars().count() > 48
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_’.()".contains(c))
        || name.chars().filter(char::is_ascii_digit).count() >= 6
        || name
            .split([' ', '-', '_'])
            .any(|s| s.is_ascii() && s.len() > 24)
    {
        fallback
    } else {
        name
    }
}

impl Workbench {
    pub(crate) fn notify_hosting_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_hosting_presence_if_needed(window, cx);
        if !self.system_notifications_available() || self.is_remote_workspace() {
            return;
        }
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        let Some(host) = &mut self.host else { return };
        let targets = &mut host.notifications.other_targets;
        let (dismissed, request) = targets.update_hosting(snapshot, now_unix_ms());
        for tag in dismissed {
            cx.dismiss_system_notification(&tag).detach();
        }
        let Some(request_id) = request else { return };
        let focused = window.is_window_active() || cx.active_window().is_some();
        if !focused && let Some(request) = &snapshot.discovery {
            let t = self.theme;
            let name = display_label(&request.name, &request.code, t.tr("A device", "一台设备"));
            let body = if t.zh {
                format!("{name} 登录了你的 Kettu 账号，请求添加为这台电脑的设备。")
            } else {
                format!(
                    "{name}, signed in to your Kettu account, asks to be added as a device of this computer."
                )
            };
            ensure_app_identity(cx);
            cx.show_system_notification(SystemNotification {
                tag: targets.post(Target::Pairing(request_id)).into(),
                title: t.tr("A device asks to be added", "有设备请求添加").into(),
                body: body.into(),
                actions: Vec::new(),
            });
        }
        if let Some(preset) =
            Preferences::from_settings(&self.settings).tone(Scenario::Approval, focused)
        {
            self.play_notification_tone(Scenario::Approval, preset, cx);
        }
    }

    pub(crate) fn notify_joined_device(
        &mut self,
        event: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.system_notifications_available() || self.is_remote_workspace() {
            return;
        }
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        let Some(host) = &mut self.host else { return };
        let targets = &mut host.notifications.other_targets;
        let Some(target) = targets.joined_target(snapshot, event) else {
            return;
        };
        let Target::Joined { id, .. } = &target else {
            return;
        };
        let Some(device) = snapshot.device(id) else {
            return;
        };
        let t = self.theme;
        let name = display_label(&device.name, id, t.tr("A device", "一台设备"));
        let computer = display_label(&snapshot.name, "", t.tr("this computer", "这台电脑"));
        let title = if t.zh {
            format!("{name} 已加入 {computer}")
        } else {
            format!("{name} joined {computer}")
        };
        ensure_app_identity(cx);
        cx.show_system_notification(SystemNotification {
            tag: targets.post(target).into(),
            title: title.into(),
            body: t
                .tr(
                    "It can now use this computer. Remove it if you did not add it.",
                    "它现在能用这台电脑了。不是你加的就移除。",
                )
                .into(),
            actions: vec![SystemNotificationAction {
                id: "review-device".into(),
                label: t.tr("Review device", "查看设备").into(),
            }],
        });
        let focused = window.is_window_active() || cx.active_window().is_some();
        if let Some(preset) =
            Preferences::from_settings(&self.settings).tone(Scenario::TurnEnded, focused)
        {
            self.play_notification_tone(Scenario::TurnEnded, preset, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot() -> Snapshot {
        serde_json::from_value(json!({
            "revision":8, "enabled":true, "state":"listening",
            "discovery":{"requestId":7, "name":"Phone","platform":"ios","kind":"ios","code":"123456",
                "deviceConfirmed":false,"approved":false,"expiresAt":500},
            "devices":[{"id":"private-id","name":"Phone","platform":"ios","addedAt":23}]
        })).unwrap()
    }

    #[test]
    fn discovery_deduplicates_until_the_request_is_approved_or_expires() {
        let mut targets = Targets::default();
        let mut snap = snapshot();
        assert_eq!(targets.update_hosting(&snap, 100), (vec![], Some(7)));
        let tag = targets.post(Target::Pairing(7));
        snap.discovery.as_mut().unwrap().device_confirmed = true;
        assert_eq!(targets.update_hosting(&snap, 200), (vec![], None));
        assert_eq!(
            targets.update_hosting(&snap, 500),
            (vec![tag.clone()], None)
        );
        assert!(targets.take(&tag).is_none());
        snap.discovery.as_mut().unwrap().approved = true;
        assert_eq!(targets.update_hosting(&snap, 201), (vec![], None));
    }

    #[test]
    fn only_current_one_shot_join_events_navigate_to_a_device() {
        let mut targets = Targets::default();
        let mut snap = snapshot();
        let event = json!({"event":"deviceJoined","deviceId":"private-id","revision":8});
        for bad in [
            json!({"event":"deviceJoined","deviceId":"private-id","revision":7}),
            json!({"event":"deviceJoined","deviceId":"unlisted","revision":8}),
            json!({"event":"online","deviceId":"private-id","revision":8}),
        ] {
            assert!(targets.joined_target(&snap, &bad).is_none());
        }
        let target = targets.joined_target(&snap, &event).unwrap();
        let tag = targets.post(target);
        assert!(!tag.contains("private-id"));
        assert!(targets.joined_target(&snap, &event).is_none());
        snap.devices[0].added_at = Some(42);
        assert_eq!(
            targets.update_hosting(&snap, 600).0,
            std::slice::from_ref(&tag)
        );
        assert!(targets.take(&tag).is_none());
        assert_eq!(display_label("Phone", "private-id", "Device"), "Phone");
        for unsafe_name in [
            "private-id",
            "123 456",
            "https://example.invalid/token",
            "x\nkey",
        ] {
            assert_eq!(display_label(unsafe_name, "private-id", "Device"), "Device");
        }
    }
}
