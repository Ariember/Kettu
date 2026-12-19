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
    settings::controls::{card, group_head, nav_row, row_label, secondary_btn, switch_btn},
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

impl Kind {
    const ALL: [Self; 5] = [
        Self::Permission,
        Self::TurnEnded,
        Self::Error,
        Self::Routines,
        Self::PlanLimits,
    ];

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
    kinds: Vec<Kind>,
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
    fn line(&self, channel: &Channel, t: Theme) -> String {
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
        format!("{message} · {}", self.title)
    }
}

impl Workbench {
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
            let mut index = 0usize;
            for source in sources {
                for channel in &source.channels {
                    let pid = source.id.clone();
                    let label = t
                        .setting("notifications.alsoSent.open")
                        .replace("{{plugin}}", &source.title)
                        .replace("{{channel}}", &channel.title);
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
                            (&channel.title, Some(&source.line(channel, t))),
                            None,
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
        let mut list = col().gap(px(12.));
        for (i, channel) in plugin.channels.iter().enumerate() {
            let mut block = card(t, false).child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-strong"))
                    .font_weight(FontWeight::MEDIUM)
                    .child(channel.title.clone()),
            );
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
}
