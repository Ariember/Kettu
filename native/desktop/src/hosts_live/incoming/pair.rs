//! Short-lived pairing dialog. QR encoding runs away from the UI thread and the
//! invitation text is dropped as soon as its black module runs have been computed.
use std::{sync::Arc, time::Duration};

use gpui::{
    AnyElement, Bounds, Context, Div, FocusHandle, FontWeight, Role, SharedString, Task, Window,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};
use qrcode::{Color, EcLevel, QrCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::{
    format_confirm_code,
    view::{danger_btn, ghost_btn, primary_btn, secondary_btn},
};
use super::{
    ActionNotice, CopyLinkReply, Discovery, InviteState, PendingKind, Snapshot,
    format_invite_expiry, now_unix_ms, safe_error_message, void_reason_message,
};
use crate::{
    Workbench,
    actions::Overlay,
    settings::{
        SectionId,
        controls::{inline_select_menu, segmented_enabled, select_trigger},
    },
    ui::{Theme, col, icon, row, test_target},
};

struct Matrix {
    side: usize,
    runs: Vec<(usize, usize, usize)>,
}

impl Matrix {
    fn edge(&self, max: f32, scale: f32) -> f32 {
        let modules = (self.side + 8) as f32;
        // Favor four device pixels per module for dense links. Fit compact
        // links to the normal dialog size without a second ring of padding.
        let preferred = (278. * scale / modules).round().max(4.);
        let step = ((max * scale - 2.) / modules)
            .floor()
            .min(preferred)
            .max(1.);
        (modules * step + 2.) / scale
    }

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
        let matrix = self.clone();
        div()
            .size(px(edge))
            .flex_shrink_0()
            .bg(rgb(0xffffff))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        // Four quiet modules and whole device pixels keep camera edges crisp at fractional DPI.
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
                    .id("hosting-qr")
                    .aria_label(t.tr("Scan to pair", "扫码配对")),
            )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShortCode {
    code_id: u64,
    code: String,
    expires_at: i64,
}

impl ShortCode {
    fn valid(&self, id: u64, now: i64) -> bool {
        self.code_id == id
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

const ADDRESS_MENU: &str = "pair-browser-address";

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum BrowserKind {
    Hosted,
    Relay,
    Direct,
}

// The host keeps the invitation and derives a stable ordered list of targets.
// Only the selected link is returned on display/copy. Do not persist its fragment.
#[derive(Deserialize, PartialEq, Eq)]
pub(super) struct BrowserTarget {
    kind: BrowserKind,
    label: String,
    origin: String,
}

impl BrowserTarget {
    fn valid(&self) -> bool {
        let Ok(parsed) = url::Url::parse(&self.origin) else {
            return false;
        };
        !self.label.trim().is_empty()
            && self.label.chars().count() <= 256
            && !self.label.chars().any(char::is_control)
            && parsed.origin().ascii_serialization() == self.origin
            && match self.kind {
                BrowserKind::Hosted => self.origin == "https://app.kettu.sh",
                BrowserKind::Direct => parsed.scheme() == "http",
                BrowserKind::Relay => matches!(parsed.scheme(), "https" | "http"),
            }
    }
}

// A discovery request can arrive while a separate QR invitation is open.
pub(super) struct DiscoveryDialog {
    request_id: u64,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    _tick: Task<()>,
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) open: bool,
    pub(super) awaiting_route: bool,
    closing: bool,
    rendering: Option<u64>,
    matrix: Option<Arc<Matrix>>,
    render_failed: bool,
    job: Option<Task<()>>,
    tick: Option<Task<()>>,
    short: Option<ShortCode>,
    requesting: Option<(u32, u64)>,
    short_failed: bool,
    browser: bool,
    selected: usize,
    browsers: Vec<BrowserTarget>,
    copied_code: bool,
}

impl Panel {
    pub(super) fn begin(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub(super) fn clear_code(&mut self) {
        self.browser = false;
        self.selected = 0;
        self.browsers.clear();
        self.copied_code = false;
        self.matrix = None;
        self.rendering = None;
        self.render_failed = false;
        self.job = None;
        self.tick = None;
        self.short = None;
        self.requesting = None;
        self.short_failed = false;
    }

    pub(super) fn accepts(&self, reply: &CopyLinkReply) -> bool {
        if reply.browsers.len() > 128 || !reply.browsers.iter().all(BrowserTarget::valid) {
            return false;
        }
        if !self.browser {
            return reply.browser_index.is_none()
                && super::validate_pairing_link(&reply.link).is_ok();
        }
        if reply.browser_index != Some(self.selected)
            || reply.browsers != self.browsers
            || reply.link.len() > super::super::MAX_LINK_CHARS
        {
            return false;
        }
        let Some(browser) = self.browsers.get(self.selected) else {
            return false;
        };
        reply
            .link
            .strip_prefix(&browser.origin)
            .and_then(|s| s.strip_prefix("/pair#"))
            .is_some_and(super::super::valid_pairing_fragment)
    }

    pub(super) fn sync(&mut self, snapshot: &Snapshot) {
        if !snapshot.cloud {
            self.short = None;
            self.requesting = None;
        }
        if !self
            .rendering
            .is_some_and(|id| snapshot.waiting(id, now_unix_ms()))
        {
            self.clear_code();
        }
        if !snapshot.enabled {
            self.open = false;
        }
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn hosting_qr_ready(&self) -> bool {
        let panel = &self.live_hosts.incoming.pair;
        panel.open && panel.matrix.is_some()
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn hosting_browser_qr_ready(&self) -> bool {
        self.hosting_qr_ready() && self.live_hosts.incoming.pair.browser
    }

    fn close_pair_address_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.open_menu != Some(ADDRESS_MENU) {
            return false;
        }
        self.settings.open_menu = None;
        cx.notify();
        true
    }

    pub(super) fn prepare_hosting_qr(&mut self, reply: CopyLinkReply, cx: &mut Context<Self>) {
        let id = reply.code_id;
        let revision = reply.link_revision;
        self.live_hosts.incoming.pair.browsers = reply.browsers;
        let target = reply.browser_index;
        self.live_hosts.incoming.pair.job = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Matrix::encode(&reply.link).map(Arc::new) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let state = &mut app.live_hosts.incoming;
                if state.pair.open
                    && state.pair.rendering == Some(id)
                    && state.pair.browser.then_some(state.pair.selected) == target
                    && state
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.current_link(id, revision, now_unix_ms()))
                {
                    state.pair.render_failed = result.is_none();
                    state.pair.matrix = result;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn sync_hosting_panel(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let in_page =
            self.overlay == Some(Overlay::Settings) && self.settings.section == SectionId::Remote;
        if state.invite_after_start {
            state.invite_after_start = false;
            if in_page && state.snapshot.as_ref().is_some_and(|s| s.enabled) {
                self.create_live_hosting_invite(cx);
                return;
            }
        }
        if state.pair.open && state.pair.awaiting_route {
            if in_page && state.snapshot.as_ref().is_some_and(Snapshot::can_invite) {
                self.create_live_hosting_invite(cx);
            }
            return;
        }
        let pairing = state.snapshot.as_ref().and_then(|s| s.pairing.as_ref());
        if state.pair.closing {
            state.pair.closing = false;
            if let Some(p) = pairing
                && !p.approved
                && matches!(p.state, InviteState::Confirm | InviteState::Waiting)
            {
                let id = p.code_id;
                self.cancel_live_hosting_invite(id, cx);
            }
            return;
        }
        if !state.pair.open {
            return;
        }
        let Some(p) = pairing else { return };
        let id = p.code_id;
        if p.state != InviteState::Waiting || state.pair.rendering == Some(id) {
            return;
        }
        state.pair.rendering = Some(id);
        state.pair.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if !this
                    .update(cx, |app, cx| {
                        let state = &app.live_hosts.incoming;
                        cx.notify();
                        state.pair.open
                            && state
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.waiting(id, now_unix_ms()))
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
        self.request_hosting(
            json!({"action":"display","codeId":id}),
            PendingKind::Display { code_id: id },
            cx,
        );
    }

    pub(super) fn hosting_link_request(&self, action: &str, code_id: u64) -> Option<Value> {
        let state = &self.live_hosts.incoming;
        if !state.pair.open || !state.snapshot.as_ref()?.waiting(code_id, now_unix_ms()) {
            return None;
        }
        if !state.pair.browser {
            return Some(json!({"action":action,"codeId":code_id}));
        }
        state.pair.browsers.get(state.pair.selected)?;
        let revision = state.snapshot.as_ref()?.pairing.as_ref()?.link_revision;
        Some(
            json!({"action":action,"codeId":code_id,"browserIndex":state.pair.selected,"linkRevision":revision}),
        )
    }

    fn choose_pair_target(&mut self, id: u64, browser: bool, index: usize, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy()
            || !state.pair.open
            || !state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.waiting(id, now_unix_ms()))
        {
            return;
        }
        let panel = &mut state.pair;
        if panel.browser == browser && (!browser || panel.selected == index) {
            return;
        }
        self.settings.open_menu = None;
        panel.browser = browser;
        if browser {
            panel.selected = index;
        }
        panel.matrix = None;
        panel.job = None;
        panel.render_failed = false;
        panel.short = None;
        panel.copied_code = false;
        panel.short_failed = false;
        panel.requesting = None;
        state.last_notice = None;
        state.last_error = None;
        if let Some(request) = self.hosting_link_request("display", id) {
            self.request_hosting(request, PendingKind::Display { code_id: id }, cx);
        }
        cx.notify();
    }

    fn mint_hosting_short(&mut self, code_id: u64, cx: &mut Context<Self>) {
        let state = &self.live_hosts.incoming;
        if !state.pair.open
            || state.pair.requesting.is_some()
            || !state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.cloud && s.waiting(code_id, now_unix_ms()))
        {
            return;
        }
        let token = self.send_service(
            "hosting",
            0,
            json!({"action":"shortCode","codeId":code_id,"confirmed":true}),
            cx,
        );
        let panel = &mut self.live_hosts.incoming.pair;
        panel.short_failed = token.is_none();
        panel.requesting = token.map(|v| (v, code_id));
        cx.notify();
    }

    pub(super) fn receive_hosting_short(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_hosts.incoming;
        let Some((expected, code_id)) = state.pair.requesting else {
            return false;
        };
        if id != 0 || token != expected {
            return false;
        }
        state.pair.requesting = None;
        let now = now_unix_ms();
        if state.pair.open
            && !state.pair.browser
            && state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.cloud && s.waiting(code_id, now))
        {
            state.pair.short = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<ShortCode>(v.clone()).ok())
                .filter(|v| v.valid(code_id, now));
            state.pair.short_failed = state.pair.short.is_none();
        }
        cx.notify();
        true
    }

    pub(crate) fn hosting_dialog_open(&self) -> bool {
        let state = &self.live_hosts.incoming;
        self.services_ready()
            && !self.is_remote_workspace()
            && ((state.pair.open
                && self.overlay == Some(Overlay::Settings)
                && self.settings.section == SectionId::Remote)
                || state
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.discovery_request(now_unix_ms()))
                    .is_some())
    }

    pub(crate) fn close_hosting_prompt(&mut self, escape: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.live_hosts.incoming.discovery_dialog {
            self.answer_account_device(dialog.request_id, false, cx);
        } else if !(escape && self.close_pair_address_menu(cx)) {
            self.dismiss_hosting_pair(cx);
        }
    }

    pub(crate) fn dismiss_hosting_pair(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.open_menu == Some(ADDRESS_MENU) {
            self.settings.open_menu = None;
        }
        let state = &mut self.live_hosts.incoming;
        state.invite_after_start = false;
        if !state.pair.open {
            return false;
        }
        state.pair.open = false;
        state.pair.clear_code();
        if state.is_busy() {
            state.pair.closing = true;
        } else if let Some(pair) = state.snapshot.as_ref().and_then(|s| s.pairing.as_ref())
            && !pair.approved
            && matches!(pair.state, InviteState::Waiting | InviteState::Confirm)
        {
            let id = pair.code_id;
            self.cancel_live_hosting_invite(id, cx);
        }
        cx.notify();
        true
    }

    fn answer_account_device(&mut self, request_id: u64, accept: bool, cx: &mut Context<Self>) {
        if !self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.discovery_request(now_unix_ms()))
            .is_some_and(|q| q.request_id == request_id && (!accept || q.can_approve()))
        {
            return;
        }
        self.request_hosting(
            json!({"action":"discovery","requestId":request_id,"accept":accept}),
            PendingKind::Mutation(None),
            cx,
        );
    }
}

fn hint(t: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .text_center()
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 0.5))
        .child(text.into())
}

fn question(t: Theme, name: &str, platform: &str, code: &str) -> Div {
    col()
        .w_full()
        .items_center()
        .gap(px(9.))
        .child(
            div()
                .text_color(t.c("shell-strong"))
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::new(name)),
        )
        .child(hint(t, SharedString::new(platform)))
        .child(
            row()
                .gap(px(6.))
                .justify_center()
                .rounded(px(10.))
                .bg(t.c("bg-subtle"))
                .px(px(22.))
                .py(px(10.))
                .font_family("JetBrains Mono")
                .text_size(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::from(format_confirm_code(code))),
        )
        .child(hint(
            t,
            t.tr(
                "Approve only if the device and all six digits match.",
                "请核对设备名称和两端的 6 位验证码，完全一致后再允许。",
            ),
        ))
}

impl Workbench {
    fn render_account_question(
        &self,
        request: &Discovery,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let id = request.request_id;
        let valid = super::valid_verification_code(&request.code);
        let mut body = col().w_full().items_center().gap(px(14.)).child(question(
            t,
            &request.name,
            &request.platform,
            if valid { &request.code } else { "—" },
        ));
        let status = if !valid {
            t.tr(
                "Verification code unavailable. Reject this request and try again.",
                "未收到有效的验证码，请拒绝本次请求后重试。",
            )
        } else if request.approved && request.device_confirmed {
            t.tr("Finishing pairing…", "正在完成配对…")
        } else if request.approved {
            t.tr(
                "Waiting for confirmation on the device…",
                "等待对方设备确认…",
            )
        } else if request.device_confirmed {
            t.tr("The other device has confirmed.", "对方设备已确认。")
        } else {
            ""
        };
        if !status.is_empty() {
            body = body.child(hint(t, status));
        }
        body = body.child(hint(
            t,
            format_invite_expiry(t, Some(request.expires_at), now),
        ));
        if self.live_hosts.incoming.is_busy() {
            return body.child(hint(t, t.tr("Updating…", "更新中…")));
        }
        let reject = if request.approved {
            t.tr("Withdraw approval", "撤回同意")
        } else {
            t.tr("Reject", "拒绝")
        };
        let mut actions = row().gap(px(8.)).flex_wrap().justify_center().child(
            test_target(row(), "reject-account-device").child(danger_btn(
                t,
                "reject-account-device",
                reject,
                false,
                cx,
                move |app, _, cx| app.answer_account_device(id, false, cx),
            )),
        );
        if request.can_approve() {
            actions = actions.child(test_target(row(), "approve-account-device").child(
                primary_btn(
                    t,
                    "approve-account-device",
                    t.tr("Codes match, allow", "验证码一致，允许接入"),
                    None,
                    cx,
                    move |app, _, cx| app.answer_account_device(id, true, cx),
                ),
            ));
        }
        body.child(actions)
    }

    fn render_pair_connection_help(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let connecting = snap
            .relay
            .pools
            .iter()
            .any(|p| p.enabled && p.state == "connecting");
        let message = if connecting {
            t.tr(
                "Connecting to the relay. The QR code will appear here when connected.",
                "正在连接中继。连接成功后，这里会自动显示配对二维码。",
            )
        } else if !snap.direct_enabled {
            t.tr(
                "Connect a relay or enable direct connections to pair on the same LAN or VPN.",
                "请连接中继，或开启直连，让同一局域网或 VPN 内的设备扫码配对。",
            )
        } else {
            t.tr(
                "There is no reachable address yet. Check the direct port and network, or connect a relay.",
                "暂时没有可用地址。请检查直连端口和网络，或连接中继。",
            )
        };
        let mut body = col()
            .w_full()
            .items_center()
            .gap(px(14.))
            .child(hint(t, message));
        if self.live_hosts.incoming.is_busy() {
            return body.child(hint(t, t.tr("Updating…", "更新中…")));
        }
        let mut actions = row().flex_wrap().gap(px(8.)).justify_center();
        if !snap.direct_enabled {
            actions = actions.child(primary_btn(
                t,
                "pair-enable-direct",
                t.tr("Enable direct connection", "开启直连"),
                None,
                cx,
                |app, _, cx| {
                    app.configure_hosting("direct", json!(true), None, cx);
                },
            ));
        }
        let needs_login = !snap.cloud
            || matches!(
                snap.relay.issue.as_deref(),
                Some("signed_out" | "cloud_disabled" | "unauthorized")
            );
        if needs_login {
            actions = actions.child(secondary_btn(
                t,
                "pair-account",
                t.tr("Account settings", "账号设置"),
                None,
                cx,
                |app, _, cx| {
                    app.dismiss_hosting_pair(cx);
                    app.settings.open_section(SectionId::Account);
                    cx.notify();
                },
            ));
        } else if !connecting && snap.relay.pools.iter().any(|p| p.enabled) {
            actions = actions.child(secondary_btn(
                t,
                "pair-retry-relay",
                t.tr("Retry relay", "重连中继"),
                Some("RefreshIcon"),
                cx,
                |app, _, cx| {
                    app.request_hosting(
                        json!({"action":"retryRelay"}),
                        PendingKind::Mutation(None),
                        cx,
                    );
                },
            ));
        }
        if snap.direct_enabled && !connecting {
            actions = actions.child(secondary_btn(
                t,
                "pair-retry-direct",
                t.tr("Retry direct connection", "重试直连"),
                None,
                cx,
                |app, _, cx| {
                    app.configure_hosting("direct", json!(true), None, cx);
                },
            ));
        }
        body = body.child(actions);
        body
    }

    fn render_pair_body(&self, snap: &Snapshot, edge: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let panel = &state.pair;
        if panel.awaiting_route {
            return self.render_pair_connection_help(snap, cx);
        }
        let mut body = col().w_full().items_center().gap(px(12.));
        let Some(pair) = snap.pairing.as_ref() else {
            return if state.is_busy() {
                body.child(hint(t, t.tr("Preparing invitation…", "正在生成邀请…")))
            } else {
                body
            };
        };
        let id = pair.code_id;
        let now = now_unix_ms();
        match pair.state {
            InviteState::Waiting if snap.waiting(id, now) => {
                let selected = panel.selected;
                body = body.child(
                    row()
                        .id("pair-targets")
                        .role(Role::Group)
                        .aria_label(t.setting("remote.pair.target"))
                        .child(segmented_enabled(
                            t,
                            "pair-target",
                            panel.browser,
                            &[
                                (false, t.setting("remote.pair.targets.app")),
                                (true, t.setting("remote.pair.targets.browser")),
                            ],
                            !state.is_busy(),
                            cx,
                            move |app, browser, _, cx| {
                                app.choose_pair_target(id, browser, selected, cx)
                            },
                        )),
                );
                if panel.browser && panel.browsers.is_empty() {
                    return body.child(hint(t, t.setting("remote.pair.browserUnavailable")));
                }
                if let Some(matrix) = &panel.matrix {
                    body = body.child(matrix.view(t, edge));
                } else if panel.render_failed || state.last_error.is_some() {
                    body = body.child(hint(
                        t,
                        t.tr(
                            "QR unavailable. Copy the link to pair.",
                            "二维码生成失败，请复制链接配对。",
                        ),
                    ));
                } else {
                    body = body.child(
                        row()
                            .size(px(edge))
                            .justify_center()
                            .child(t.tr("Preparing QR…", "正在生成二维码…")),
                    );
                }
                if panel.browser {
                    let Some(item) = panel.browsers.get(selected) else {
                        return body.child(hint(t, t.setting("remote.pair.browserUnavailable")));
                    };
                    let kind = match item.kind {
                        BrowserKind::Hosted => "remote.pair.browserHintHosted",
                        BrowserKind::Relay => "remote.pair.browserHintOwnRelay",
                        BrowserKind::Direct => "remote.pair.browserHint",
                    };
                    body = body.child(hint(
                        t,
                        format!(
                            "{} {}",
                            t.setting("remote.pair.browserScan"),
                            t.setting(kind)
                        ),
                    ));
                    if panel.browsers.len() > 1 {
                        let options: Vec<_> = panel
                            .browsers
                            .iter()
                            .enumerate()
                            .map(|(index, target)| (index, target.label.as_str(), None))
                            .collect();
                        let mut address = row()
                            .gap(px(8.))
                            .flex_wrap()
                            .justify_center()
                            .child(t.setting("remote.pair.address"))
                            .child(select_trigger(
                                t,
                                ADDRESS_MENU,
                                self.settings.open_menu,
                                None,
                                &item.label,
                                cx,
                            ));
                        if self.settings.open_menu == Some(ADDRESS_MENU) {
                            address = address.child(inline_select_menu(
                                t,
                                ADDRESS_MENU,
                                selected,
                                &options,
                                cx,
                                move |app, index, _, cx| {
                                    app.choose_pair_target(id, true, index, cx)
                                },
                            ));
                        }
                        body = body.child(address);
                    }
                } else {
                    body = body.child(hint(
                        t,
                        format!(
                            "{} {}",
                            t.setting("remote.pair.scan"),
                            t.setting("remote.pair.otherComputer")
                        ),
                    ));
                    if let Some(account) = snap.account_pairing_hint(t) {
                        body = body.child(hint(t, account));
                    }
                }
                let mut actions = row().gap(px(8.)).flex_wrap().justify_center();
                if snap.cloud && !panel.browser {
                    if let Some(short) = panel.short.as_ref().filter(|short| short.valid(id, now)) {
                        actions = actions
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(SharedString::new(&short.code)),
                            )
                            .child(secondary_btn(
                                t,
                                "pair-copy-short",
                                if panel.copied_code {
                                    t.setting("remote.pair.copied")
                                } else {
                                    t.setting("remote.pair.copyCode")
                                },
                                Some("Copy01Icon"),
                                cx,
                                move |app, _, cx| {
                                    let panel = &mut app.live_hosts.incoming.pair;
                                    if panel.open
                                        && !panel.browser
                                        && let Some(short) = panel
                                            .short
                                            .as_ref()
                                            .filter(|s| s.valid(id, now_unix_ms()))
                                    {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            short.code.clone(),
                                        ));
                                        panel.copied_code = true;
                                        cx.notify();
                                    }
                                },
                            ));
                    } else if panel.requesting.is_some() {
                        body = body.child(hint(t, t.tr("Requesting short code…", "正在申请短码…")));
                    } else {
                        let details = if panel.short_failed {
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
                        body = body.child(hint(t, details));
                        actions = actions.child(secondary_btn(
                            t,
                            "hosting-short-code",
                            t.tr("Get 8-character code", "获取 8 位短码"),
                            None,
                            cx,
                            move |app, _, cx| app.mint_hosting_short(id, cx),
                        ));
                    }
                }
                let copied = matches!(state.last_notice, Some(ActionNotice::InviteCopied));
                body.child(actions.child(secondary_btn(
                    t,
                    "live-hosting-copy-invite",
                    if copied {
                        t.tr("Copied", "已复制")
                    } else {
                        t.tr("Copy link", "复制邀请链接")
                    },
                    Some("Copy01Icon"),
                    cx,
                    move |app, _, cx| app.copy_live_hosting_invite(id, cx),
                )))
                .child(hint(
                    t,
                    format!(
                        "{} · {}",
                        t.setting("remote.pair.waiting"),
                        format_invite_expiry(t, pair.expires_at, now)
                    ),
                ))
            }
            InviteState::Confirm => {
                let name = pair
                    .name
                    .as_deref()
                    .unwrap_or_else(|| t.tr("Device", "设备"));
                let platform = [pair.model.as_deref(), pair.platform.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                body = body.child(question(
                    t,
                    name,
                    &platform,
                    pair.code.as_deref().unwrap_or("—"),
                ));
                if pair.approved || state.is_busy() {
                    return body.child(hint(t, t.tr("Finishing pairing…", "正在完成配对…")));
                }
                let Some(request_id) = pair.request_id.filter(|id| {
                    *id != 0
                        && pair
                            .code
                            .as_deref()
                            .is_some_and(super::valid_verification_code)
                }) else {
                    return body.child(hint(
                        t,
                        t.tr(
                            "Verification code unavailable. Cancel and try again.",
                            "没有收到有效的验证码，请关闭窗口后重试。",
                        ),
                    ));
                };
                if pair.known {
                    body = body.child(hint(
                        t,
                        t.tr(
                            "This replaces the device’s previous pairing.",
                            "这会替换该设备原有的配对。",
                        ),
                    ));
                }
                body.child(
                    row()
                        .gap(px(8.))
                        .child(danger_btn(
                            t,
                            "live-hosting-reject",
                            t.tr("Reject", "拒绝"),
                            false,
                            cx,
                            move |app, _, cx| {
                                app.answer_live_hosting_invite(id, request_id, false, cx)
                            },
                        ))
                        .child(primary_btn(
                            t,
                            "live-hosting-approve",
                            t.tr("Allow device", "允许接入"),
                            None,
                            cx,
                            move |app, _, cx| {
                                app.answer_live_hosting_invite(id, request_id, true, cx)
                            },
                        )),
                )
            }
            InviteState::Added => {
                let name = pair.name.as_deref().unwrap_or("");
                body.child(icon("CheckmarkCircle02Icon", 40., t.c("success")))
                    .child(hint(
                        t,
                        if t.zh {
                            format!("已添加 {name}")
                        } else {
                            format!("{name} was added")
                        },
                    ))
                    .child(primary_btn(
                        t,
                        "pairing-finished",
                        t.tr("Done", "完成"),
                        None,
                        cx,
                        |app, _, cx| {
                            app.dismiss_hosting_pair(cx);
                        },
                    ))
            }
            InviteState::Waiting | InviteState::Void => {
                let reason = if pair.state == InviteState::Waiting {
                    Some("expired")
                } else {
                    pair.reason.as_deref()
                };
                body.child(hint(t, void_reason_message(t, reason)))
                    .when(snap.can_invite(), |el| {
                        el.child(primary_btn(
                            t,
                            "live-hosting-invite-retry",
                            t.tr("New code", "重新生成"),
                            Some("RefreshIcon"),
                            cx,
                            |app, _, cx| app.create_live_hosting_invite(cx),
                        ))
                    })
            }
        }
    }

    fn sync_discovery_dialog(&mut self, now: i64, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        let request = state
            .snapshot
            .as_ref()
            .and_then(|s| s.discovery_request(now));
        if state.discovery_dialog.as_ref().map(|d| d.request_id) == request.map(|q| q.request_id) {
            return;
        }
        if let Some(dialog) = state.discovery_dialog.take()
            && dialog.focus.contains_focused(window, cx)
            && let Some(previous) = dialog.previous
        {
            previous.focus(window, cx);
        }
        let Some(q) = request else { return };
        let previous = window.focused(cx);
        // Start on the dialog itself. Enter in the interrupted editor must never approve.
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let expires = q.expires_at;
        state.discovery_dialog = Some(DiscoveryDialog {
            request_id: q.request_id,
            focus,
            previous,
            _tick: cx.spawn(async move |this, cx| {
                loop {
                    let left = expires.saturating_sub(now_unix_ms());
                    cx.background_executor()
                        .timer(Duration::from_millis(left.clamp(0, 1000) as u64))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() || now_unix_ms() >= expires {
                        break;
                    }
                }
            }),
        });
    }

    pub(crate) fn render_hosting_prompt(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.live_hosts.incoming.relay_edit.is_some()
            && (self.overlay != Some(Overlay::Settings)
                || self.settings.section != SectionId::Remote
                || self.is_remote_workspace()
                || !self
                    .live_hosts
                    .incoming
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.enabled))
        {
            self.clear_relay_editor(window, cx);
        }
        if !self.services_ready() || self.is_remote_workspace() {
            return None;
        }
        let now = now_unix_ms();
        self.sync_discovery_dialog(now, window, cx);
        let state = &self.live_hosts.incoming;
        let snap = state.snapshot.as_ref()?;
        let t = self.theme;
        let in_page =
            self.overlay == Some(Overlay::Settings) && self.settings.section == SectionId::Remote;
        let dialog_w = (width - 32.).clamp(260., 448.);
        let dialog_h = (height - 72.).max(240.);
        let max_edge = (dialog_w - 56.).min((dialog_h - 226.).max(260.));
        let edge = state
            .pair
            .matrix
            .as_ref()
            .map_or(278., |m| m.edge(max_edge, window.scale_factor()));
        let (title, mut body) = if let Some(request) = snap.discovery_request(now) {
            (
                t.tr("Confirm device pairing", "确认设备配对"),
                self.render_account_question(request, now, cx),
            )
        } else if state.pair.open && in_page {
            (
                t.setting("remote.pair.title"),
                self.render_pair_body(snap, edge, cx),
            )
        } else {
            return self.incoming_file_prompt(width, cx);
        };
        if let Some(err) = state.last_error.as_deref() {
            body = body.child(hint(t, safe_error_message(t, err)).text_color(t.c("danger")));
        }
        // A focused target tab or address selector disappears when a device
        // requests approval. Give each new step its own keyboard focus.
        let account = state.discovery_dialog.is_some();
        let focus = if let Some(dialog) = &state.discovery_dialog {
            dialog.focus.clone()
        } else {
            let focus_id = match snap.pairing.as_ref().map(|p| p.state) {
                Some(InviteState::Waiting) => "hosting-qr-focus",
                Some(InviteState::Confirm) => "hosting-confirm-focus",
                _ => "hosting-modal-focus",
            };
            window
                .use_keyed_state(focus_id, cx, |window, cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    focus
                })
                .read(cx)
                .clone()
        };
        let close = ghost_btn(
            t,
            "hosting-dialog-close",
            t.tr("Close", "关闭"),
            cx,
            |app, _, cx| {
                app.dismiss_hosting_pair(cx);
            },
        );
        let dialog = col()
            .id("hosting-pair-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .track_focus(&focus)
            .capture_key_down(cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "tab" {
                    if ev.keystroke.modifiers.shift {
                        window.focus_prev(cx)
                    } else {
                        window.focus_next(cx)
                    }
                    if !focus.contains_focused(window, cx) {
                        focus.focus(window, cx)
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .w(px(dialog_w))
            .max_h(px(dialog_h))
            .rounded(px(16.))
            .bg(t.c("bg-app"))
            .shadow(crate::ui::dialog_shadow(t))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui))
            .overflow_hidden()
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .px(px(20.))
                    .py(px(14.))
                    .child(
                        div()
                            .text_size(px(t.ui + 3.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(!account, |el| el.child(close)),
            )
            .child(
                div()
                    .id("hosting-dialog-scroll")
                    .w_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body.px(px(24.)).pb(px(22.))),
            );
        Some(
            row()
                .absolute()
                .inset_0()
                .occlude()
                .justify_center()
                .items_center()
                .bg(t.c("scrim"))
                .id("hosting-pair-shade")
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |app, _, _, cx| {
                    if !account {
                        app.dismiss_hosting_pair(cx);
                    }
                    cx.stop_propagation();
                }))
                .child(dialog)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_links_must_match_the_shown_origin_and_current_target() {
        let target =
            json!({"kind":"direct","label":"192.0.2.4:5000","origin":"http://192.0.2.4:5000"});
        let panel = Panel {
            browser: true,
            browsers: serde_json::from_value(json!([target])).unwrap(),
            ..Default::default()
        };
        let response = |base: &str, index: usize| {
            serde_json::from_value::<CopyLinkReply>(json!({
                "codeId":1,"expiresAt":20000,"browserIndex":index,"browsers":[target],
                "link":format!("{base}#{}","B".repeat(160))
            }))
            .unwrap()
        };
        assert!(panel.accepts(&response("http://192.0.2.4:5000/pair", 0)));
        assert!(!panel.accepts(&response("http://192.0.2.4:5000/pair", 1)));
        for base in [
            "http://192.0.2.4:5000/pair?x=1",
            "http://192.0.2.4:5000@invalid.test/pair",
            "http://192.0.2.4:5000",
            "https://kettu.sh/pair",
            "http://192.0.2.5:5000/pair",
        ] {
            assert!(!panel.accepts(&response(base, 0)));
        }
        assert!(!Panel::default().accepts(&response("https://kettu.sh/pair", 0)));
    }

    #[test]
    fn short_code_requires_valid_characters_and_live_invitation() {
        let mut short = ShortCode {
            code_id: 9,
            code: "K7M9-P4X2".into(),
            expires_at: 500,
        };
        assert!(short.valid(9, 499));
        assert!(!short.valid(8, 499));
        assert!(!short.valid(9, 500));
        for invalid in [
            "K7M9-P4X",
            "K7M9-P4XI",
            "AB0D-P4X2",
            "K7M9_P4X2",
            "K7M9-P4X2 ",
        ] {
            short.code = invalid.into();
            assert!(!short.valid(9, 499));
        }
    }

    #[test]
    fn qr_uses_whole_pixels_and_preserves_the_quiet_zone() {
        let link = format!("https://kettu.sh/pair#{}", "testFixture1234_".repeat(44));
        let qr = Matrix::encode(&link).unwrap();
        for scale in [1., 1.25, 1.5, 2.] {
            for max in [302., 392.] {
                let size = qr.edge(max, scale);
                assert!(size <= max);
                let step = (size * scale / (qr.side + 8) as f32).floor();
                assert!(step >= 2.);
                assert!(size * scale - step * qr.side as f32 >= 8. * step);
            }
        }
        // GPUI draws each contiguous horizontal run as one quad.
        let mut drawn = vec![Color::Light; qr.side * qr.side];
        for (x, y, length) in qr.runs {
            let left = y * qr.side + x;
            drawn[left..left + length].fill(Color::Dark);
        }
        assert_eq!(
            drawn,
            QrCode::with_error_correction_level(&link, EcLevel::M)
                .unwrap()
                .into_colors()
        );
        assert!(Matrix::encode(&"Z".repeat(5000)).is_none());
    }
}
