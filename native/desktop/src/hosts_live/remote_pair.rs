//! Headless host device pairing (`remotePair`) initiated from a paired computer's detail page.
//! Drives `remotePairStart`, `remotePairAnswer`, `remotePairClose`, and `{ event: "remotePair" }`.

use std::sync::Arc;

use gpui::{
    AppContext as _, Bounds, ClipboardItem, Context, Div, Entity, FontWeight, Role, SharedString,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use gpui_component::input::InputState;
use qrcode::{Color, EcLevel, QrCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    HostItem, format_confirm_code,
    incoming::{
        device_platform_icon, device_platform_label, format_invite_expiry, now_unix_ms,
        void_reason_message,
    },
    view::{
        BannerTone, PillTone, danger_btn, ghost_btn, primary_btn, render_banner, secondary_btn,
        status_pill, styled_input,
    },
};
use crate::{
    Workbench,
    settings::controls::{
        card, group_head, inline_select_menu, segmented_enabled, select_trigger, setting_row,
    },
    ui::{Theme, col, icon, row},
};

const REMOTE_ADDRESS_MENU: &str = "remote-pair-browser-address";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RemoteBrowserKind {
    Hosted,
    Relay,
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RemotePairBrowser {
    pub(crate) kind: RemoteBrowserKind,
    pub(crate) label: String,
    pub(crate) origin: String,
    pub(crate) link: String,
}

impl RemotePairBrowser {
    pub(crate) fn valid(&self) -> bool {
        let Ok(parsed) = url::Url::parse(&self.origin) else {
            return false;
        };
        !self.label.trim().is_empty()
            && self.label.chars().count() <= 256
            && !self.label.chars().any(char::is_control)
            && parsed.origin().ascii_serialization() == self.origin
            && self.link.len() <= super::MAX_LINK_CHARS
            && match self.kind {
                RemoteBrowserKind::Hosted => self.origin == "https://app.kettu.sh",
                RemoteBrowserKind::Direct => parsed.scheme() == "http",
                RemoteBrowserKind::Relay => matches!(parsed.scheme(), "https" | "http"),
            }
            && self
                .link
                .strip_prefix(&self.origin)
                .and_then(|s| s.strip_prefix("/pair#"))
                .is_some_and(super::valid_pairing_fragment)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteShortCode {
    pub(crate) host_id: String,
    pub(crate) code_id: u64,
    pub(crate) code: String,
    pub(crate) expires_at: i64,
}

impl RemoteShortCode {
    pub(crate) fn valid(&self, host_id: &str, code_id: u64, now: i64) -> bool {
        self.host_id == host_id
            && self.code_id == code_id
            && self.expires_at > now
            && self.code.len() == 9
            && self.code.bytes().enumerate().all(|(i, c)| {
                if i == 4 {
                    c == b'-'
                } else {
                    b"23456789ABCDEFGHJKMNPQRSTUVWXYZ".contains(&c)
                }
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RemotePairPhase {
    Loading,
    Waiting,
    Confirm,
    Added,
    Void,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemotePairSession {
    pub(crate) host_id: String,
    pub(crate) generation: u64,
    #[serde(default)]
    pub(crate) code_id: Option<u64>,
    pub(crate) phase: RemotePairPhase,
    #[serde(default)]
    pub(crate) link: Option<String>,
    #[serde(default)]
    pub(crate) expires_at: Option<i64>,
    #[serde(default)]
    pub(crate) browsers: Vec<RemotePairBrowser>,
    #[serde(default)]
    pub(crate) can_short_code: bool,
    #[serde(default)]
    pub(crate) code: Option<String>,
    #[serde(default)]
    pub(crate) attempt: Option<String>,
    #[serde(default)]
    pub(crate) device_name: Option<String>,
    #[serde(default)]
    pub(crate) device_kind: Option<String>,
    #[serde(default)]
    pub(crate) device_platform: Option<String>,
    #[serde(default)]
    pub(crate) device_model: Option<String>,
    #[serde(default)]
    pub(crate) known_device: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) added_device_id: Option<String>,
    #[serde(default)]
    pub(crate) added_device_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct RemotePairPush {
    event: String,
    session: RemotePairSession,
}

struct QrMatrix {
    side: usize,
    runs: Vec<(usize, usize, usize)>,
}

impl QrMatrix {
    fn encode(link: &str) -> Option<Self> {
        let qr = QrCode::with_error_correction_level(link, EcLevel::M)
            .or_else(|_| QrCode::with_error_correction_level(link, EcLevel::L))
            .ok()?;
        let side = qr.width();
        let mut runs = Vec::new();
        for (y, line) in qr.into_colors().chunks_exact(side).enumerate() {
            let mut x = 0;
            while x < side {
                if line[x] == Color::Light {
                    x += 1;
                    continue;
                }
                let left = x;
                while x < side && line[x] == Color::Dark {
                    x += 1;
                }
                runs.push((left, y, x - left));
            }
        }
        Some(Self { side, runs })
    }

    fn view(self: &Arc<Self>, t: Theme, edge: f32) -> Div {
        let matrix = Arc::clone(self);
        div()
            .size(px(edge))
            .flex_shrink_0()
            .rounded(px(8.))
            .bg(rgb(0xffffff))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let scale = window.scale_factor();
                        let step = (edge * scale / (matrix.side + 8) as f32).floor().max(1.);
                        let padding = (edge * scale - step * matrix.side as f32) / 2.;
                        let x0 = (f32::from(bounds.origin.x) * scale + padding).round();
                        let y0 = (f32::from(bounds.origin.y) * scale + padding).round();
                        for &(x, y, n) in &matrix.runs {
                            let origin = point(
                                px((x0 + x as f32 * step) / scale),
                                px((y0 + y as f32 * step) / scale),
                            );
                            let rect = Bounds::new(
                                origin,
                                size(px(n as f32 * step / scale), px(step / scale)),
                            );
                            window.paint_quad(fill(rect, rgb(0x000000)));
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .id("remote-host-pair-qr")
                    .aria_label(SharedString::from(t.setting("remote.pair.qr").to_owned())),
            )
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) session: Option<RemotePairSession>,
    pub(crate) pending_token: Option<u32>,
    pub(crate) busy: bool,
    pub(crate) copied_link: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) confirm_name_input: Option<Entity<InputState>>,
    pub(crate) target_browser: bool,
    pub(crate) selected_browser: usize,
    pub(crate) short_code: Option<RemoteShortCode>,
    pub(crate) short_token: Option<u32>,
    pub(crate) short_failed: bool,
    pub(crate) copied_code: bool,
    qr_link: Option<String>,
    qr_matrix: Option<Arc<QrMatrix>>,
}

impl State {
    pub(crate) fn active_link(&self) -> Option<&str> {
        let session = self
            .session
            .as_ref()
            .filter(|s| s.phase == RemotePairPhase::Waiting)?;
        if !self.target_browser {
            return session.link.as_deref();
        }
        session
            .browsers
            .get(self.selected_browser)
            .filter(|b| b.valid())
            .map(|b| b.link.as_str())
    }

    fn sync_qr(&mut self) {
        let link = self.active_link().map(str::to_owned);
        match link.as_deref() {
            Some(url) if self.qr_link.as_deref() == Some(url) => {}
            Some(url) => {
                self.qr_link = Some(url.to_owned());
                self.qr_matrix = QrMatrix::encode(url).map(Arc::new);
            }
            None => {
                self.qr_link = None;
                self.qr_matrix = None;
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.session = None;
        self.pending_token = None;
        self.busy = false;
        self.copied_link = false;
        self.last_error = None;
        self.target_browser = false;
        self.selected_browser = 0;
        self.short_code = None;
        self.short_token = None;
        self.short_failed = false;
        self.copied_code = false;
        self.qr_link = None;
        self.qr_matrix = None;
    }
}

pub(crate) fn remote_pair_answer_payload(
    host_id: &str,
    code_id: u64,
    add: bool,
    name: &str,
    attempt: Option<&str>,
) -> Value {
    let mut payload = json!({
        "action": "remotePairAnswer",
        "hostId": host_id,
        "codeId": code_id,
        "add": add,
        "name": if add { name } else { "" },
    });
    if let Some(attempt) = attempt {
        payload["attempt"] = json!(attempt);
    }
    payload
}

pub(crate) fn remote_pair_close_payload(host_id: &str, code_id: Option<u64>) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("action".to_owned(), json!("remotePairClose"));
    obj.insert("hostId".to_owned(), json!(host_id));
    if let Some(code) = code_id {
        obj.insert("codeId".to_owned(), json!(code));
    }
    Value::Object(obj)
}

pub(crate) fn remote_pair_short_code_payload(host_id: &str, code_id: u64) -> Value {
    json!({
        "action": "remotePairShortCode",
        "hostId": host_id,
        "codeId": code_id,
    })
}

impl Workbench {
    pub(crate) fn start_remote_host_pair(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live_hosts.remote_pair.busy {
            return;
        }
        if let Some(token) = self.send_service(
            "hosts",
            0,
            json!({ "action": "remotePairStart", "hostId": host_id }),
            cx,
        ) {
            self.live_hosts.remote_pair.busy = true;
            self.live_hosts.remote_pair.copied_link = false;
            self.live_hosts.remote_pair.last_error = None;
            self.live_hosts.remote_pair.target_browser = false;
            self.live_hosts.remote_pair.selected_browser = 0;
            self.live_hosts.remote_pair.short_code = None;
            self.live_hosts.remote_pair.short_token = None;
            self.live_hosts.remote_pair.short_failed = false;
            self.live_hosts.remote_pair.copied_code = false;
            self.live_hosts.remote_pair.pending_token = Some(token);
            self.live_hosts.remote_pair.session = Some(RemotePairSession {
                host_id,
                generation: 0,
                code_id: None,
                phase: RemotePairPhase::Loading,
                link: None,
                expires_at: None,
                browsers: Vec::new(),
                can_short_code: false,
                code: None,
                attempt: None,
                device_name: None,
                device_kind: None,
                device_platform: None,
                device_model: None,
                known_device: false,
                reason: None,
                added_device_id: None,
                added_device_name: None,
            });
            self.live_hosts.remote_pair.sync_qr();
            cx.notify();
        }
    }

    pub(crate) fn choose_remote_pair_target(
        &mut self,
        browser: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_hosts.remote_pair;
        state.target_browser = browser;
        let max_len = state
            .session
            .as_ref()
            .map_or(0, |session| session.browsers.len());
        state.selected_browser = if index < max_len { index } else { 0 };
        state.copied_link = false;
        state.sync_qr();
        cx.notify();
    }

    pub(crate) fn mint_remote_host_short_code(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.remote_pair.short_token.is_some() {
            return;
        }
        let Some((host_id, code_id)) = self
            .live_hosts
            .remote_pair
            .session
            .as_ref()
            .filter(|s| s.phase == RemotePairPhase::Waiting && s.can_short_code)
            .and_then(|s| s.code_id.map(|id| (s.host_id.clone(), id)))
        else {
            return;
        };
        let payload = remote_pair_short_code_payload(&host_id, code_id);
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.remote_pair.short_token = Some(token);
            self.live_hosts.remote_pair.short_failed = false;
            self.live_hosts.remote_pair.copied_code = false;
            cx.notify();
        }
    }

    pub(crate) fn copy_remote_host_short_code(&mut self, cx: &mut Context<Self>) {
        let now = now_unix_ms();
        let Some(code) = self
            .live_hosts
            .remote_pair
            .session
            .as_ref()
            .filter(|s| s.phase == RemotePairPhase::Waiting)
            .and_then(|s| {
                let code_id = s.code_id?;
                self.live_hosts
                    .remote_pair
                    .short_code
                    .as_ref()
                    .filter(|short| short.valid(&s.host_id, code_id, now))
                    .map(|short| short.code.clone())
            })
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.live_hosts.remote_pair.copied_code = true;
        cx.notify();
    }

    pub(crate) fn copy_remote_host_pair_link(&mut self, cx: &mut Context<Self>) {
        let Some(link) = self.live_hosts.remote_pair.active_link().map(str::to_owned) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        self.live_hosts.remote_pair.copied_link = true;
        cx.notify();
    }

    pub(crate) fn answer_remote_host_pair(&mut self, add: bool, cx: &mut Context<Self>) {
        if self.live_hosts.remote_pair.busy {
            return;
        }
        let Some(session) = self.live_hosts.remote_pair.session.clone() else {
            return;
        };
        let Some(code_id) = session.code_id else {
            return;
        };
        let chosen_name = if add {
            let typed = self
                .live_hosts
                .remote_pair
                .confirm_name_input
                .as_ref()
                .map(|input| input.read(cx).value().trim().to_owned())
                .unwrap_or_default();
            if !typed.is_empty() {
                typed
            } else {
                session
                    .device_name
                    .clone()
                    .unwrap_or_else(|| "Device".to_owned())
            }
        } else {
            String::new()
        };

        let payload = remote_pair_answer_payload(
            &session.host_id,
            code_id,
            add,
            &chosen_name,
            session.attempt.as_deref(),
        );
        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.remote_pair.busy = true;
            self.live_hosts.remote_pair.pending_token = Some(token);
            self.live_hosts.remote_pair.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn close_remote_host_pair(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.live_hosts.remote_pair.session.take() else {
            return;
        };
        self.live_hosts.remote_pair.clear();
        if session.code_id.is_some()
            || matches!(
                session.phase,
                RemotePairPhase::Loading | RemotePairPhase::Waiting | RemotePairPhase::Confirm
            )
        {
            let payload = remote_pair_close_payload(&session.host_id, session.code_id);
            let _ = self.send_service("hosts", 0, payload, cx);
        }
        cx.notify();
    }

    pub(super) fn receive_remote_pair(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Ok(data) = result else {
                return false;
            };
            let Ok(push) = serde_json::from_value::<RemotePairPush>(data.clone()) else {
                return false;
            };
            if push.event != "remotePair" {
                return false;
            }
            self.apply_remote_pair_session(push.session, window, cx);
            return true;
        }

        if self.live_hosts.remote_pair.short_token == Some(token) {
            self.live_hosts.remote_pair.short_token = None;
            let now = now_unix_ms();
            let accepted = result.as_ref().ok().and_then(|data| {
                let parsed: RemoteShortCode = serde_json::from_value(data.clone()).ok()?;
                let session = self.live_hosts.remote_pair.session.as_ref()?;
                let code_id = session.code_id?;
                (session.phase == RemotePairPhase::Waiting
                    && parsed.valid(&session.host_id, code_id, now))
                .then_some(parsed)
            });
            if let Some(short) = accepted {
                self.live_hosts.remote_pair.short_code = Some(short);
                self.live_hosts.remote_pair.short_failed = false;
                self.live_hosts.remote_pair.copied_code = false;
            } else {
                self.live_hosts.remote_pair.short_failed = true;
            }
            cx.notify();
            return true;
        }

        if self.live_hosts.remote_pair.pending_token != Some(token) {
            return false;
        }
        self.live_hosts.remote_pair.pending_token = None;
        self.live_hosts.remote_pair.busy = false;
        match result {
            Ok(data) => match serde_json::from_value::<RemotePairSession>(data.clone()) {
                Ok(session) => {
                    self.apply_remote_pair_session(session, window, cx);
                }
                Err(_) => {
                    self.live_hosts.remote_pair.last_error = Some("request_failed".to_owned());
                    cx.notify();
                }
            },
            Err(code) => {
                self.live_hosts.remote_pair.last_error = Some(code.clone());
                if let Some(session) = &mut self.live_hosts.remote_pair.session {
                    session.phase = RemotePairPhase::Failed;
                    session.reason = Some(code.clone());
                }
                self.live_hosts.remote_pair.sync_qr();
                cx.notify();
            }
        }
        true
    }

    fn apply_remote_pair_session(
        &mut self,
        mut session: RemotePairSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(current) = &self.live_hosts.remote_pair.session
            && current.host_id == session.host_id
            && session.generation > 0
            && current.generation > session.generation
        {
            return;
        }
        session.browsers.retain(RemotePairBrowser::valid);
        let same_code = self
            .live_hosts
            .remote_pair
            .session
            .as_ref()
            .is_some_and(|c| {
                c.host_id == session.host_id
                    && c.code_id.is_some()
                    && c.code_id == session.code_id
                    && session.phase == RemotePairPhase::Waiting
            });
        if !same_code {
            self.live_hosts.remote_pair.short_code = None;
            self.live_hosts.remote_pair.short_token = None;
            self.live_hosts.remote_pair.short_failed = false;
            self.live_hosts.remote_pair.copied_code = false;
            if session.phase != RemotePairPhase::Waiting {
                self.live_hosts.remote_pair.target_browser = false;
                self.live_hosts.remote_pair.selected_browser = 0;
            }
        }
        if self.live_hosts.remote_pair.selected_browser >= session.browsers.len() {
            self.live_hosts.remote_pair.selected_browser = 0;
        }
        if session.phase == RemotePairPhase::Confirm {
            let default_name = session.device_name.clone().unwrap_or_default();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(default_name));
            self.live_hosts.remote_pair.confirm_name_input = Some(input);
        }
        let host_for_refresh =
            (session.phase == RemotePairPhase::Added).then(|| session.host_id.clone());
        self.live_hosts.remote_pair.session = Some(session);
        self.live_hosts.remote_pair.copied_link = false;
        self.live_hosts.remote_pair.last_error = None;
        self.live_hosts.remote_pair.sync_qr();
        if let Some(host_id) = host_for_refresh {
            self.load_remote_devices(host_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn render_remote_pair_section(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !host.online || !self.live_hosts.remote_devices.can_pair_for(&host.id) {
            return None;
        }
        let t = self.theme;
        let rows = self.settings.row_state();
        let host_id = host.id.clone();
        let desc = t
            .setting("hosts.page.pairDevice.description")
            .replace("{{name}}", &host.name);

        let mut section = col()
            .child(group_head(
                t,
                t.setting("hosts.page.pairDevice.name"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "host-remote-pair",
                rows,
                true,
                t.setting("hosts.page.pairDevice.name"),
                Some(&desc),
                primary_btn(
                    t,
                    "host-remote-pair-start",
                    t.setting("remote.devices.add"),
                    Some("QrCodeIcon"),
                    cx,
                    move |this, _, cx| this.start_remote_host_pair(host_id.clone(), cx),
                ),
            )));

        if let Some(panel) = self.render_remote_pair_panel(host, cx) {
            section = section.child(panel);
        } else if let Some(err) = self.live_hosts.remote_pair.last_error.as_deref() {
            section = section.child(render_banner(
                t,
                self.settings.narrow_page,
                BannerTone {
                    bg: t.c("settings-warn-bg"),
                    border: t.c("border-subtle"),
                    fg: t.c("settings-warn-ink"),
                    glyph: "Alert02Icon",
                },
                t.setting("hosts.page.pairDevice.name"),
                Some(void_reason_message(t, Some(err))),
                None,
                row(),
            ));
        }

        Some(section)
    }

    pub(crate) fn render_remote_pair_panel(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let session = self.live_hosts.remote_pair.session.as_ref()?;
        if session.host_id != host.id {
            return None;
        }
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_hosts.remote_pair.busy;
        let host_id_retry = host.id.clone();

        match session.phase {
            RemotePairPhase::Loading => Some(render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("info-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("shell-strong"),
                    glyph: "QrCodeIcon",
                },
                &t.setting("remote.pair.titleFor")
                    .replace("{{host}}", &host.name),
                Some(t.setting("remote.pair.waiting")),
                None,
                row().child(ghost_btn(
                    t,
                    "remote-pair-cancel-loading",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| this.close_remote_host_pair(cx),
                )),
            )),
            RemotePairPhase::Waiting => {
                let now = now_unix_ms();
                let expiry = format_invite_expiry(t, session.expires_at, now);
                let title = t
                    .setting("remote.pair.titleFor")
                    .replace("{{host}}", &host.name);
                let rp = &self.live_hosts.remote_pair;
                let browser = rp.target_browser;
                let selected = rp.selected_browser;
                let browser_unavailable = browser && session.browsers.is_empty();
                let target_switch = row()
                    .id("remote-pair-targets")
                    .role(Role::Group)
                    .aria_label(t.setting("remote.pair.target"))
                    .child(segmented_enabled(
                        t,
                        "remote-pair-target",
                        browser,
                        &[
                            (false, t.setting("remote.pair.targets.app")),
                            (true, t.setting("remote.pair.targets.browser")),
                        ],
                        !busy,
                        cx,
                        move |this, next_browser, _, cx| {
                            this.choose_remote_pair_target(next_browser, selected, cx)
                        },
                    ));

                let mut qr_block = col().mt(px(8.)).gap(px(8.)).child(target_switch);
                if browser_unavailable {
                    qr_block = qr_block.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(
                                t.setting("remote.pair.browserUnavailable").to_owned(),
                            )),
                    );
                } else {
                    if let Some(qr) = rp.qr_matrix.as_ref() {
                        qr_block = qr_block.child(qr.view(t, 180.));
                    }
                    if browser {
                        if let Some(item) = session.browsers.get(selected) {
                            let kind_key = match item.kind {
                                RemoteBrowserKind::Hosted => "remote.pair.browserHintHosted",
                                RemoteBrowserKind::Relay => "remote.pair.browserHintOwnRelay",
                                RemoteBrowserKind::Direct => "remote.pair.browserHint",
                            };
                            qr_block = qr_block.child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(format!(
                                        "{} {}",
                                        t.setting("remote.pair.browserScan"),
                                        t.setting(kind_key)
                                    ))),
                            );
                            if session.browsers.len() > 1 {
                                let options: Vec<(usize, &str, Option<&str>)> = session
                                    .browsers
                                    .iter()
                                    .enumerate()
                                    .map(|(index, target)| (index, target.label.as_str(), None))
                                    .collect();
                                let mut address = row()
                                    .gap(px(8.))
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(t.setting("remote.pair.address")),
                                    )
                                    .child(select_trigger(
                                        t,
                                        REMOTE_ADDRESS_MENU,
                                        self.settings.open_menu,
                                        None,
                                        &item.label,
                                        cx,
                                    ));
                                if self.settings.open_menu == Some(REMOTE_ADDRESS_MENU) {
                                    address = address.child(inline_select_menu(
                                        t,
                                        REMOTE_ADDRESS_MENU,
                                        selected,
                                        &options,
                                        cx,
                                        |this, idx, _, cx| {
                                            this.choose_remote_pair_target(true, idx, cx)
                                        },
                                    ));
                                }
                                qr_block = qr_block.child(address);
                            }
                        }
                    } else {
                        qr_block = qr_block.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(
                                    t.setting("remote.pair.otherComputer").to_owned(),
                                )),
                        );
                        if session.can_short_code
                            && let Some(code_id) = session.code_id
                        {
                            if let Some(short) = rp
                                .short_code
                                .as_ref()
                                .filter(|s| s.valid(&session.host_id, code_id, now))
                            {
                                qr_block = qr_block.child(
                                    row()
                                        .gap(px(8.))
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(22.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.c("shell-strong"))
                                                .child(SharedString::new(&short.code)),
                                        )
                                        .child(secondary_btn(
                                            t,
                                            "remote-pair-copy-short",
                                            if rp.copied_code {
                                                t.setting("remote.pair.copied")
                                            } else {
                                                t.setting("remote.pair.copyCode")
                                            },
                                            Some("Copy01Icon"),
                                            cx,
                                            |this, _, cx| this.copy_remote_host_short_code(cx),
                                        )),
                                );
                            } else if rp.short_token.is_some() {
                                qr_block = qr_block.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(t.tr("Requesting short code…", "正在申请短码…")),
                                );
                            } else {
                                let hint_text = if rp.short_failed {
                                    t.tr(
                                        "Short code unavailable. Scan the QR code or use the link.",
                                        "短码暂不可用，仍可扫码或使用链接。",
                                    )
                                } else {
                                    t.tr(
                                        "Requesting a short code sends this invitation to Kettu.",
                                        "申请短码时会将本次邀请提交给 Kettu。",
                                    )
                                };
                                qr_block = qr_block.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(hint_text),
                                );
                            }
                        }
                    }
                    qr_block = qr_block.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(expiry)),
                    );
                }

                let copy_label = if rp.copied_link {
                    t.setting("remote.pair.copied")
                } else {
                    t.setting("remote.pair.copy")
                };
                let mut actions = row().gap(px(6.)).flex_wrap();
                if !browser
                    && session.can_short_code
                    && let Some(code_id) = session.code_id
                    && rp.short_token.is_none()
                    && rp
                        .short_code
                        .as_ref()
                        .is_none_or(|s| !s.valid(&session.host_id, code_id, now))
                {
                    actions = actions.child(secondary_btn(
                        t,
                        "remote-pair-short-code",
                        t.tr("Get 8-character code", "获取 8 位短码"),
                        None,
                        cx,
                        |this, _, cx| this.mint_remote_host_short_code(cx),
                    ));
                }
                if !browser_unavailable {
                    actions = actions.child(secondary_btn(
                        t,
                        "remote-pair-copy-link",
                        copy_label,
                        Some("Copy01Icon"),
                        cx,
                        |this, _, cx| this.copy_remote_host_pair_link(cx),
                    ));
                }
                actions = actions.child(ghost_btn(
                    t,
                    "remote-pair-close-waiting",
                    t.tr("Close", "关闭"),
                    cx,
                    |this, _, cx| this.close_remote_host_pair(cx),
                ));

                Some(render_banner(
                    t,
                    narrow,
                    BannerTone {
                        bg: t.c("shell-card"),
                        border: t.c("border-default"),
                        fg: t.c("shell-strong"),
                        glyph: "QrCodeIcon",
                    },
                    &title,
                    Some(if browser {
                        t.setting("remote.pair.browserScan")
                    } else {
                        t.setting("remote.pair.scan")
                    }),
                    Some(qr_block.into_any_element()),
                    actions,
                ))
            }
            RemotePairPhase::Confirm => {
                let title = t
                    .setting("remote.pair.confirm.titleFor")
                    .replace("{{host}}", &host.name);
                let body = t
                    .setting("remote.pair.confirm.bodyFor")
                    .replace("{{host}}", &host.name);
                let platform = session
                    .device_platform
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .or(session.device_kind.as_deref())
                    .unwrap_or("");
                let dev_glyph = device_platform_icon(platform);
                let dev_desc = format!(
                    "{}{}",
                    device_platform_label(platform),
                    session
                        .device_model
                        .as_deref()
                        .map(|m| format!(" · {m}"))
                        .unwrap_or_default()
                );

                let extra = col()
                    .mt(px(8.))
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon(dev_glyph, 16., t.c("shell-muted")))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(dev_desc)),
                            )
                            .when(session.known_device, |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Neutral,
                                    t.setting("remote.pair.confirm.again"),
                                ))
                            }),
                    )
                    .when_some(session.code.as_deref(), |el, code| {
                        el.child(
                            row().gap(px(8.)).child(
                                div()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(t.c("bg-app"))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(t.ui + 6.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(format_confirm_code(code))),
                            ),
                        )
                    })
                    .when_some(
                        self.live_hosts.remote_pair.confirm_name_input.as_ref(),
                        |el, input| el.child(styled_input(t, input, false, false).max_w(px(280.))),
                    )
                    .into_any_element();

                let actions = row()
                    .gap(px(6.))
                    .child(
                        danger_btn(
                            t,
                            "remote-pair-reject",
                            t.setting("remote.pair.confirm.reject"),
                            false,
                            cx,
                            |this, _, cx| this.answer_remote_host_pair(false, cx),
                        )
                        .when(busy, |el| el.opacity(0.5)),
                    )
                    .child(
                        primary_btn(
                            t,
                            "remote-pair-approve",
                            t.setting("remote.pair.confirm.add"),
                            Some("CheckmarkCircle02Icon"),
                            cx,
                            |this, _, cx| this.answer_remote_host_pair(true, cx),
                        )
                        .when(busy, |el| el.opacity(0.5)),
                    );

                Some(render_banner(
                    t,
                    narrow,
                    BannerTone {
                        bg: t.c("shell-accent-soft"),
                        border: t.c("border-subtle"),
                        fg: t.c("control-on"),
                        glyph: "SmartPhone01Icon",
                    },
                    &title,
                    Some(&body),
                    Some(extra),
                    actions,
                ))
            }
            RemotePairPhase::Added => {
                let name = session
                    .added_device_name
                    .as_deref()
                    .or(session.added_device_id.as_deref())
                    .unwrap_or("Device");
                let title = t.setting("remote.pair.added").replace("{{name}}", name);
                Some(render_banner(
                    t,
                    narrow,
                    BannerTone {
                        bg: t.c("success-tint"),
                        border: t.c("border-subtle"),
                        fg: t.c("success"),
                        glyph: "CheckmarkCircle02Icon",
                    },
                    &title,
                    None,
                    None,
                    row().child(secondary_btn(
                        t,
                        "remote-pair-done",
                        t.setting("hosts.add.done"),
                        None,
                        cx,
                        |this, _, cx| this.close_remote_host_pair(cx),
                    )),
                ))
            }
            RemotePairPhase::Void | RemotePairPhase::Failed => {
                let detail = void_reason_message(t, session.reason.as_deref());
                let actions = row()
                    .gap(px(6.))
                    .child(secondary_btn(
                        t,
                        "remote-pair-new-code",
                        t.setting("remote.pair.newCode"),
                        Some("RefreshIcon"),
                        cx,
                        move |this, _, cx| this.start_remote_host_pair(host_id_retry.clone(), cx),
                    ))
                    .child(ghost_btn(
                        t,
                        "remote-pair-dismiss-void",
                        t.tr("Dismiss", "关闭"),
                        cx,
                        |this, _, cx| this.close_remote_host_pair(cx),
                    ));
                Some(render_banner(
                    t,
                    narrow,
                    BannerTone {
                        bg: t.c("settings-warn-bg"),
                        border: t.c("border-subtle"),
                        fg: t.c("settings-warn-ink"),
                        glyph: "Alert02Icon",
                    },
                    &t.setting("remote.pair.titleFor")
                        .replace("{{host}}", &host.name),
                    Some(detail),
                    None,
                    actions,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_pair_wire_protocol_and_qr_encoding_work() {
        let waiting: RemotePairSession = serde_json::from_value(json!({
            "action": "remotePair",
            "hostId": "12121212121212121212121212121212",
            "generation": 4,
            "codeId": 91,
            "phase": "waiting",
            "link": "https://kettu.sh/pair#AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "expiresAt": 1800000000000_i64
        }))
        .unwrap();
        assert_eq!(waiting.phase, RemotePairPhase::Waiting);
        assert_eq!(waiting.code_id, Some(91));

        let qr = QrMatrix::encode(waiting.link.as_deref().unwrap()).unwrap();
        assert!(qr.side >= 21);
        assert!(!qr.runs.is_empty());

        let push: RemotePairPush = serde_json::from_value(json!({
            "event": "remotePair",
            "session": {
                "action": "remotePair",
                "hostId": "12121212121212121212121212121212",
                "generation": 4,
                "codeId": 91,
                "phase": "confirm",
                "code": "654321",
                "deviceName": "iPad Pro",
                "deviceKind": "ios",
                "devicePlatform": "ios",
                "deviceModel": "iPad Pro",
                "knownDevice": false
            }
        }))
        .unwrap();
        assert_eq!(push.event, "remotePair");
        assert_eq!(push.session.phase, RemotePairPhase::Confirm);
        assert_eq!(push.session.code.as_deref(), Some("654321"));

        assert_eq!(
            remote_pair_answer_payload("host-a", 91, true, "Work iPad", None),
            json!({
                "action": "remotePairAnswer",
                "hostId": "host-a",
                "codeId": 91,
                "add": true,
                "name": "Work iPad"
            })
        );
        assert_eq!(
            remote_pair_answer_payload("host-a", 91, false, "", Some("question-2"))["attempt"],
            "question-2"
        );
        assert_eq!(
            remote_pair_close_payload("host-a", Some(91)),
            json!({
                "action": "remotePairClose",
                "hostId": "host-a",
                "codeId": 91
            })
        );
        assert_eq!(
            remote_pair_short_code_payload("host-a", 91),
            json!({
                "action": "remotePairShortCode",
                "hostId": "host-a",
                "codeId": 91
            })
        );
    }

    #[test]
    fn remote_pair_browser_links_and_short_code_validate_and_switch_targets() {
        let fragment = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let waiting: RemotePairSession = serde_json::from_value(json!({
            "action": "remotePair",
            "hostId": "12121212121212121212121212121212",
            "generation": 4,
            "codeId": 91,
            "phase": "waiting",
            "link": format!("https://kettu.sh/pair#{fragment}"),
            "expiresAt": 1800000000000_i64,
            "canShortCode": true,
            "browsers": [
                {
                    "kind": "hosted",
                    "label": "app.kettu.sh",
                    "origin": "https://app.kettu.sh",
                    "link": format!("https://app.kettu.sh/pair#{fragment}")
                },
                {
                    "kind": "relay",
                    "label": "Office (relay.example.test)",
                    "origin": "https://relay.example.test",
                    "link": format!("https://relay.example.test/pair#{fragment}")
                },
                {
                    "kind": "direct",
                    "label": "192.168.1.5:44123",
                    "origin": "http://192.168.1.5:44123",
                    "link": format!("http://192.168.1.5:44123/pair#{fragment}")
                }
            ]
        }))
        .unwrap();
        assert!(waiting.can_short_code);
        assert_eq!(waiting.browsers.len(), 3);
        assert!(waiting.browsers.iter().all(RemotePairBrowser::valid));

        let bad_origin = RemotePairBrowser {
            kind: RemoteBrowserKind::Hosted,
            label: "spoof".into(),
            origin: "https://evil.example".into(),
            link: format!("https://evil.example/pair#{fragment}"),
        };
        assert!(!bad_origin.valid());

        let mut state = State {
            session: Some(waiting),
            ..Default::default()
        };
        assert!(
            state
                .active_link()
                .unwrap()
                .starts_with("https://kettu.sh/pair#")
        );
        state.target_browser = true;
        state.selected_browser = 1;
        assert!(
            state
                .active_link()
                .unwrap()
                .starts_with("https://relay.example.test/pair#")
        );

        let short: RemoteShortCode = serde_json::from_value(json!({
            "hostId": "12121212121212121212121212121212",
            "codeId": 91,
            "code": "K7M9-P4X2",
            "expiresAt": 1800000000000_i64
        }))
        .unwrap();
        assert!(short.valid("12121212121212121212121212121212", 91, 1799999999000));
        assert!(!short.valid("12121212121212121212121212121212", 91, 1800000000000));
        assert!(!short.valid("other", 91, 1799999999000));
    }
}
