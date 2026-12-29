use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Preferences {
    initialized: bool,
    enabled: bool,
    pub(super) touched: bool,
    busy: Option<(usize, u32)>,
    pub(super) watermark: i64,
    pub(super) dismissed: Vec<String>,
}

#[derive(Deserialize)]
struct Layout {
    inbox: bool,
    watermark: i64,
    dismissed: Vec<String>,
}

#[derive(Deserialize)]
struct Response {
    available: bool,
    layout: Option<Layout>,
}

pub(super) fn wait_key(key: &Key) -> String {
    match key {
        Key::Session(id) => format!("wait:session:{id}"),
        Key::Task(id) => format!("wait:task:{id}"),
        Key::Routine(id) => format!("wait:routine:{id}"),
        Key::Bot(id) => format!("wait:bot:{id}"),
        Key::Sender(sender) => format!("wait:inbox:{:?}:{}", sender.kind, sender.id),
    }
}

impl Preferences {
    pub(super) fn dismiss(&mut self, ids: &[String], now: i64) {
        self.watermark = self.watermark.max(now);
        for id in ids {
            if !self.dismissed.contains(id) {
                self.dismissed.push(id.clone());
            }
        }
        self.dismissed
            .drain(..self.dismissed.len().saturating_sub(200));
        self.touched = true;
    }
}

impl Workbench {
    pub(super) fn sync_overview_layout(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let ui = &self.pages.overview.live.dashboard;
        let layout = &ui.preferences;
        if layout.busy.is_some() {
            return;
        }
        let payload = if !layout.initialized {
            json!({"action":"overviewLayout"})
        } else if layout.enabled && layout.touched {
            json!({"action":"saveOverviewLayout","inbox":ui.inbox,
                "watermark":layout.watermark,"dismissed":layout.dismissed})
        } else {
            return;
        };
        let row = self.active;
        let token = self.send_service("inbox", row, payload, cx);
        let layout = &mut self.pages.overview.live.dashboard.preferences;
        if let Some(token) = token {
            layout.busy = Some((row, token));
            if layout.initialized {
                layout.touched = false;
            }
        } else {
            layout.initialized = true;
            layout.enabled = false;
            self.notice(
                self.theme
                    .tr("Overview preferences unavailable.", "总览偏好暂不可用。"),
                cx,
            );
        }
    }

    pub(crate) fn receive_overview_layout(
        &mut self,
        row: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let ui = &mut self.pages.overview.live.dashboard;
        let prefs = &mut ui.preferences;
        if prefs.busy != Some((row, token)) {
            return false;
        }
        prefs.busy = None;
        let reading = !prefs.initialized;
        prefs.initialized = true;
        let response = result
            .as_ref()
            .ok()
            .and_then(|v| Response::deserialize(v).ok());
        match response {
            Some(Response {
                available: false, ..
            }) => prefs.enabled = false,
            Some(Response {
                available: true,
                layout: Some(saved),
            }) if reading => {
                prefs.enabled = true;
                if !prefs.touched {
                    ui.inbox = saved.inbox;
                    prefs.dismissed = saved.dismissed;
                    prefs.watermark = saved.watermark;
                } else {
                    let watermark = prefs.watermark;
                    prefs.dismiss(&saved.dismissed, saved.watermark.max(watermark));
                }
            }
            Some(Response {
                available: true, ..
            }) if !reading => {}
            _ => {
                if reading {
                    prefs.enabled = false;
                }
                self.notice(
                    self.theme
                        .tr("Couldn't sync Overview preferences.", "总览偏好同步失败。"),
                    cx,
                );
            }
        }
        self.sync_overview_layout(cx);
        cx.notify();
        true
    }
}
