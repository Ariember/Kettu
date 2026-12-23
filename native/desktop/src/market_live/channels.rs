//! Notification settings list the local plugin channels without discovering remote listings.
//! The installed plugin page owns changes to which notices a channel receives.
use gpui::{Context, Div, FontWeight, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    LiveDetailTarget, LiveInstalledPlugin, PendingSlot, ReceiveOutcome, market_error_label,
};
use crate::{
    Page, Workbench,
    settings::controls::{
        card, group_head, nav_row, row_label, secondary_btn, secondary_btn_small, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Permission,
    TurnEnded,
    Error,
    Routines,
    PlanLimits,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SystemNoticeFlags {
    permission: bool,
    turn_ended: bool,
    error: bool,
    routines: bool,
    plan_limits: bool,
}

impl SystemNoticeFlags {
    fn enabled_kinds(self) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|kind| kind.system_enabled(self))
            .collect()
    }
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Permission,
        Self::TurnEnded,
        Self::Error,
        Self::Routines,
        Self::PlanLimits,
    ];

    fn system_enabled(self, flags: SystemNoticeFlags) -> bool {
        match self {
            Self::Permission => flags.permission,
            Self::TurnEnded => flags.turn_ended,
            Self::Error => flags.error,
            Self::Routines => flags.routines,
            Self::PlanLimits => flags.plan_limits,
        }
    }

    fn copy(self, t: Theme) -> (&'static str, &'static str) {
        match self {
            Self::Permission => (
                t.setting("notifications.permission.name"),
                t.setting("notifications.permission.description"),
            ),
            Self::TurnEnded => (
                t.setting("notifications.turnEnded.name"),
                t.setting("notifications.turnEnded.description"),
            ),
            Self::Error => (
                t.setting("notifications.error.name"),
                t.setting("notifications.error.description"),
            ),
            Self::Routines => (
                t.setting("notifications.routines.name"),
                t.setting("notifications.routines.description"),
            ),
            Self::PlanLimits => (
                t.setting("notifications.planLimits.name"),
                t.setting("notifications.planLimits.description"),
            ),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Channel {
    id: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    kinds: Vec<Kind>,
}

impl Channel {
    fn disabled_in_system(&self, flags: SystemNoticeFlags) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|kind| self.kinds.contains(kind) && !kind.system_enabled(flags))
            .collect()
    }

    fn matches_system(&self, flags: SystemNoticeFlags) -> bool {
        Kind::ALL
            .into_iter()
            .all(|kind| self.kinds.contains(&kind) == kind.system_enabled(flags))
    }
}

fn set_channel_kinds_request(plugin_id: &str, channel_id: &str, kinds: &[Kind]) -> Value {
    json!({
        "action": "setPluginChannelKinds",
        "pluginId": plugin_id,
        "channel": channel_id,
        "kinds": kinds,
    })
}

#[derive(Deserialize)]
struct Source {
    id: String,
    title: String,
    state: String,
    channels: Vec<Channel>,
}

#[derive(Deserialize)]
struct Listing {
    action: String,
    sources: Vec<Source>,
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<PendingSlot>,
    sources: Option<Vec<Source>>,
    error: Option<String>,
    language: Option<bool>,
}

impl State {
    pub(super) fn take_request(&mut self, id: usize, token: u32) -> bool {
        self.pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
    }

    pub(super) fn receive(
        &mut self,
        active: bool,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if !active {
            return ReceiveOutcome::Ignored;
        }
        match result {
            Ok(value) => match serde_json::from_value::<Listing>(value) {
                Ok(list) if list.action == "getPluginChannels" => {
                    self.sources = Some(list.sources);
                    self.error = None;
                }
                _ => self.error = Some("request_failed".into()),
            },
            Err(code) => self.error = Some(code),
        }
        ReceiveOutcome::Updated
    }
}

fn conjunction(names: &[&str], zh: bool) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, leading)) if zh => format!("{}和{last}", leading.join("、")),
        Some((last, [first])) => format!("{first} and {last}"),
        Some((last, leading)) => format!("{}, and {last}", leading.join(", ")),
    }
}

impl Source {
    fn line_with_flags(
        &self,
        channel: &Channel,
        flags: SystemNoticeFlags,
        t: Theme,
    ) -> (String, bool) {
        let message = match self.state.as_str() {
            "ready" if channel.kinds.is_empty() => {
                t.setting("notifications.alsoSent.none").to_owned()
            }
            "ready" => conjunction(
                &channel
                    .kinds
                    .iter()
                    .map(|k| k.copy(t).0)
                    .collect::<Vec<_>>(),
                t.zh,
            ),
            "needsSetup" => t.tr("Needs setup", "需要配置").to_owned(),
            "error" => t.tr("Error", "异常").to_owned(),
            _ => t.tr("Off", "已关闭").to_owned(),
        };
        let mut line = format!("{message} · {}", self.title);
        let disabled = if self.state == "ready" {
            channel.disabled_in_system(flags)
        } else {
            Vec::new()
        };
        let has_mismatch = !disabled.is_empty();
        if has_mismatch {
            let names: Vec<_> = disabled.iter().map(|k| k.copy(t).0).collect();
            let list = conjunction(&names, t.zh);
            let note = if t.zh {
                format!("上方关闭时仍会发送：{list}")
            } else {
                format!("Still sent even when off above: {list}")
            };
            line = format!("{line} · {note}");
        }
        (line, has_mismatch)
    }
}

impl Workbench {
    fn system_notice_flags(&self) -> SystemNoticeFlags {
        SystemNoticeFlags {
            permission: self.settings.notify_permission,
            turn_ended: self.settings.notify_turn_done,
            error: self.settings.notify_failure,
            routines: self.settings.notify_routines,
            plan_limits: self.settings.notify_plan_limits,
        }
    }
    pub(crate) fn load_notification_channels(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.rebind_live_market_row(id, cx);
        let state = &mut self.live_market.channels;
        if state.language != Some(self.theme.zh) {
            *state = State {
                language: Some(self.theme.zh),
                ..State::default()
            };
        }
        if state.pending.is_some() || state.sources.is_some() || state.error.is_some() {
            return;
        }
        if let Some(token) =
            self.send_service("market", id, json!({"action":"getPluginChannels"}), cx)
        {
            self.live_market.channels.pending = Some(PendingSlot { id, token });
        } else {
            self.live_market.channels.error = Some("request_failed".into());
        }
    }

    pub(crate) fn notification_channels_visible(&self) -> bool {
        let state = &self.live_market.channels;
        self.live.is_some()
            && self.services_ready()
            && self.live_market.bound_row == Some(self.active)
            && state.language == Some(self.theme.zh)
            && (state.error.is_some()
                || state.sources.as_ref().is_some_and(|sources| {
                    sources.iter().any(|source| !source.channels.is_empty())
                }))
    }

    pub(crate) fn notification_channels(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.notification_channels_visible() {
            return None;
        }
        let t = self.theme;
        let state = &self.live_market.channels;
        let mut panel = card(t, false);
        if let Some(code) = &state.error {
            panel = panel.child(
                row()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(10.))
                    .child(row_label(
                        t,
                        t.setting("notifications.groups.alsoSent"),
                        Some(market_error_label(code, t)),
                    ))
                    .child(secondary_btn(
                        t,
                        "retry-plugin-channels",
                        t.tr("Retry", "重试"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.live_market.channels = State::default();
                            this.load_notification_channels(cx);
                            cx.notify();
                        },
                    )),
            );
        } else {
            let sources = state.sources.as_ref()?;
            let flags = self.system_notice_flags();
            let mut index = 0usize;
            for source in sources {
                for channel in &source.channels {
                    let pid = source.id.clone();
                    let label = t
                        .setting("notifications.alsoSent.open")
                        .replace("{{plugin}}", &source.title)
                        .replace("{{channel}}", &channel.title);
                    let (summary, has_mismatch) = source.line_with_flags(channel, flags, t);
                    let badge = has_mismatch.then(|| t.tr("Extra notices on", "包含系统已关闭项"));
                    let lead = row()
                        .size(px(24.))
                        .rounded(px(6.))
                        .justify_center()
                        .bg(t.c("shell-chip"))
                        .child(icon("PuzzleIcon", 16., t.c("shell-muted")));
                    panel = panel.child(
                        nav_row(
                            t,
                            (
                                ("notification-channel", index),
                                index == 0,
                                self.settings.narrow_page,
                            ),
                            Some(lead.into_any_element()),
                            (&channel.title, Some(&summary)),
                            badge,
                            cx,
                            move |this, window, cx| {
                                this.close_settings(window, cx);
                                this.navigate(Page::Marketplace, window, cx);
                                this.ensure_live_market_loaded(cx);
                                this.open_live_market_detail(
                                    LiveDetailTarget::InstalledPlugin(pid.clone()),
                                    cx,
                                );
                            },
                        )
                        .aria_label(label),
                    );
                    index += 1;
                }
            }
            if index == 0 {
                return None;
            }
        }
        let group = col()
            .child(group_head(
                t,
                t.setting("notifications.groups.alsoSent"),
                None,
                None,
                Some(t.setting("notifications.alsoSent.description")),
            ))
            .child(panel);
        Some(col().child(self.settings.row_state().apply(
            group.id("notify-plugin-channels"),
            "notify-plugin-channels",
            t,
            true,
            t.setting("notifications.groups.alsoSent"),
        )))
    }

    pub(crate) fn plugin_channel_controls(
        &self,
        plugin: &LiveInstalledPlugin,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let flags = self.system_notice_flags();
        let mut list = col().gap(px(12.)).child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Only applies to this plugin channel. Configured separately from Settings › Notifications.",
                    "仅作用于当前插件渠道，与「设置 › 通知」中的系统通知开关相互独立。",
                )),
        );
        for (i, channel) in plugin.channels.iter().enumerate() {
            let disabled = channel.disabled_in_system(flags);
            let matches_system = channel.matches_system(flags);
            let mut title_col = col().flex_1().min_w(px(140.)).gap(px(2.)).child(
                div()
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-strong"))
                    .font_weight(FontWeight::MEDIUM)
                    .child(channel.title.clone()),
            );
            if let Some(desc) = channel.description.as_deref().filter(|s| !s.is_empty()) {
                title_col = title_col.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(desc.to_owned()),
                );
            }
            if !disabled.is_empty() {
                let names: Vec<_> = disabled.iter().map(|k| k.copy(t).0).collect();
                let list_text = conjunction(&names, t.zh);
                let warn = if t.zh {
                    format!("即使系统通知已关闭，仍会发送：{list_text}")
                } else {
                    format!("Still sent even while off in Settings › Notifications: {list_text}")
                };
                title_col = title_col.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("warning"))
                        .child(warn),
                );
            }
            let match_label = t.tr("Match system notifications", "照系统通知的选择");
            let match_aria = if matches_system {
                t.tr(
                    "Already matches Settings › Notifications",
                    "当前已与系统通知的选择一致",
                )
            } else {
                t.tr(
                    "Copy the kinds currently turned on in Settings › Notifications once; later changes stay independent.",
                    "单次复制「设置 › 通知」中当前打开的通知类型，后续修改仍互不影响。",
                )
            };
            let match_disabled = busy || !self.services_ready() || matches_system;
            let match_btn = if match_disabled {
                row()
                    .id(("market-channel-match-system", i))
                    .role(gpui::Role::Button)
                    .aria_label(match_aria)
                    .h(px(24.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .opacity(0.55)
                    .cursor_default()
                    .child(match_label)
            } else {
                let pid = plugin.id.clone();
                let cid = channel.id.clone();
                secondary_btn_small(
                    t,
                    ("market-channel-match-system", i),
                    match_label,
                    None,
                    cx,
                    move |this, _, cx| {
                        if this.live_market.active_detail.as_ref()
                            != Some(&LiveDetailTarget::InstalledPlugin(pid.clone()))
                        {
                            return;
                        }
                        let kinds = this.system_notice_flags().enabled_kinds();
                        this.live_market.channels.sources = None;
                        this.live_market.channels.error = None;
                        let request = set_channel_kinds_request(&pid, &cid, &kinds);
                        this.send_live_plugin_change(pid.clone(), request, cx);
                    },
                )
                .aria_label(match_aria)
            };
            let head = row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .px(px(16.))
                .py(px(12.))
                .child(title_col)
                .child(match_btn.flex_shrink_0());
            let mut block = card(t, false).child(head);
            for (j, kind) in Kind::ALL.into_iter().enumerate() {
                let (label, desc) = kind.copy(t);
                let on = channel.kinds.contains(&kind);
                let pid = plugin.id.clone();
                let cid = channel.id.clone();
                block = block.child(row()
                    .min_h(px(60.)).border_t(px(0.5)).border_color(t.c("border-subtle"))
                    .py(px(10.)).px(px(16.)).gap(px(12.))
                    .child(row_label(t, label, Some(desc)))
                    .child(switch_btn(t, ("market-channel-kind", i * Kind::ALL.len() + j), on,
                        busy || !self.services_ready(), cx, move |this, _, cx| {
                            if this.live_market.active_detail.as_ref() != Some(&LiveDetailTarget::InstalledPlugin(pid.clone())) {
                                return;
                            }
                            // Invalidate Settings > Notifications channel cache so toggling a notice
                            // reflects immediately when the user navigates back.
                            this.live_market.channels.sources = None;
                            this.live_market.channels.error = None;
                            let request = json!({
                                "action":"setPluginChannel", "pluginId":pid, "channel":cid, "kind":kind, "enabled":!on,
                            });
                            this.send_live_plugin_change(pid.clone(), request, cx);
                        }).aria_label(label)));
            }
            list = list.child(block);
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_metadata_requires_the_matching_host_and_never_accepts_update_notices() {
        let mut state = State {
            pending: Some(PendingSlot { id: 3, token: 15 }),
            ..State::default()
        };
        assert!(!state.take_request(4, 15));
        assert!(!state.take_request(3, 16));
        assert!(state.take_request(3, 15));
        let list = json!({"action":"getPluginChannels","sources":[
            {"id":"plugin","title":"Inbox","state":"ready","channels":[
                {"id":"pager","title":"Pager","kinds":["permission","planLimits"]}
            ]}
        ]});
        state.receive(false, Ok(list.clone()));
        assert!(state.sources.is_none());
        state.receive(true, Ok(list.clone()));
        assert_eq!(
            state.sources.as_ref().unwrap()[0].channels[0].kinds,
            vec![Kind::Permission, Kind::PlanLimits]
        );
        let mut bad = list;
        bad["sources"][0]["channels"][0]["kinds"] = json!(["updates"]);
        state.receive(true, Ok(bad));
        assert_eq!(state.error.as_deref(), Some("request_failed"));
        assert_eq!(json!(Kind::TurnEnded), json!("turnEnded"));
    }

    #[test]
    fn selected_channel_names_follow_the_ui_locale() {
        assert_eq!(conjunction(&["A", "B"], false), "A and B");
        assert_eq!(conjunction(&["A", "B", "C"], false), "A, B, and C");
        assert_eq!(conjunction(&["甲", "乙", "丙"], true), "甲、乙和丙");
    }

    #[test]
    fn disabled_in_system_reports_only_enabled_channel_kinds_turned_off_in_system() {
        let channel = Channel {
            id: "pager".into(),
            title: "Pager".into(),
            description: Some("On-call alerts".into()),
            kinds: vec![Kind::PlanLimits, Kind::Permission, Kind::Error],
        };
        let flags = SystemNoticeFlags {
            permission: true,
            turn_ended: false,
            error: false,
            routines: true,
            plan_limits: false,
        };
        assert_eq!(
            channel.disabled_in_system(flags),
            vec![Kind::Error, Kind::PlanLimits]
        );
        let all_on = SystemNoticeFlags {
            permission: true,
            turn_ended: true,
            error: true,
            routines: true,
            plan_limits: true,
        };
        assert!(channel.disabled_in_system(all_on).is_empty());
    }

    #[test]
    fn match_system_compares_sets_and_serializes_bulk_kinds_payload() {
        let flags = SystemNoticeFlags {
            permission: true,
            turn_ended: false,
            error: true,
            routines: false,
            plan_limits: true,
        };
        let expected_kinds = flags.enabled_kinds();
        assert_eq!(
            expected_kinds,
            vec![Kind::Permission, Kind::Error, Kind::PlanLimits]
        );

        let matched = Channel {
            id: "pager".into(),
            title: "Pager".into(),
            description: None,
            kinds: vec![Kind::PlanLimits, Kind::Permission, Kind::Error],
        };
        assert!(matched.matches_system(flags));

        let missing = Channel {
            id: "pager".into(),
            title: "Pager".into(),
            description: None,
            kinds: vec![Kind::Permission, Kind::Error],
        };
        assert!(!missing.matches_system(flags));

        let extra = Channel {
            id: "pager".into(),
            title: "Pager".into(),
            description: None,
            kinds: vec![
                Kind::Permission,
                Kind::TurnEnded,
                Kind::Error,
                Kind::PlanLimits,
            ],
        };
        assert!(!extra.matches_system(flags));

        let all_off = SystemNoticeFlags {
            permission: false,
            turn_ended: false,
            error: false,
            routines: false,
            plan_limits: false,
        };
        assert!(all_off.enabled_kinds().is_empty());
        let empty_ch = Channel {
            id: "pager".into(),
            title: "Pager".into(),
            description: None,
            kinds: Vec::new(),
        };
        assert!(empty_ch.matches_system(all_off));

        assert_eq!(
            set_channel_kinds_request("plug-1", "pager", &expected_kinds),
            json!({
                "action": "setPluginChannelKinds",
                "pluginId": "plug-1",
                "channel": "pager",
                "kinds": ["permission", "error", "planLimits"]
            })
        );
    }

    #[test]
    fn channel_deserializes_optional_description() {
        let with_desc: Channel = serde_json::from_value(json!({
            "id": "pager",
            "title": "Pager",
            "description": "Sends urgent alerts",
            "kinds": ["permission"]
        }))
        .unwrap();
        assert_eq!(
            with_desc.description.as_deref(),
            Some("Sends urgent alerts")
        );

        let without_desc: Channel = serde_json::from_value(json!({
            "id": "pager",
            "title": "Pager",
            "kinds": []
        }))
        .unwrap();
        assert_eq!(without_desc.description, None);
    }
}
