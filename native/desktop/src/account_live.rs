//! The live account belongs to the desktop profile. No browser URLs or tokens
//! cross the pipe. A session row only routes the reply to the original request.
mod sync;
mod sync_view;

use crate::{
    Workbench,
    host::live::{Availability, mark},
    pages::kit::{action_btn, kettu_switch, pill_badge, surface_card},
    settings::SubPage,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, Stateful, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct State {
    snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    failed: bool,
    sync: sync::SyncState,
}

struct Pending {
    id: usize,
    project: String,
    token: u32,
    action: Action,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Action {
    Status,
    Refresh,
    SignIn,
    Cancel,
    SignOut,
    Manage,
}

#[derive(Deserialize)]
struct Snapshot {
    revision: u64,
    cloud: bool,
    account: Account,
    problem: Option<Problem>,
    agents: Option<Vec<Agent>>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Account {
    SignedOut {
        reason: Option<String>,
        failure: Option<String>,
    },
    SigningIn,
    Saving,
    SignedIn(Profile),
    Unavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    name: Option<String>,
    email: String,
    subscription: String,
    plan: Option<String>,
    devices: Option<u64>,
    max_devices: Option<u64>,
    storage_bytes: Option<u64>,
    max_storage_bytes: Option<u64>,
    points: Option<u64>,
    plain_text: bool,
}

impl Profile {
    fn label(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.email)
    }
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    name: String,
    state: Availability,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Problem {
    Refresh,
    Storage,
    Revoke,
}

impl State {
    fn account(&self) -> Option<&Account> {
        self.snapshot.as_ref().map(|s| &s.account)
    }

    fn pending(&self) -> Option<Action> {
        self.pending.as_ref().map(|p| p.action)
    }

    fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && self
                .pending
                .as_ref()
                .is_some_and(|p| p.token == token && p.id == id)
    }

    fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        project: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return false;
            }
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            if project != Some(pending.project.as_str()) {
                // Only a fresh read may follow a context change. Never replay a write.
                self.snapshot = None;
                self.failed = false;
                return true;
            }
        }
        let Some(snapshot) = result
            .ok()
            .and_then(|data| serde_json::from_value::<Snapshot>(data).ok())
        else {
            self.failed = true;
            return true;
        };
        if snapshot.revision == 0 {
            self.failed = true;
            return true;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| snapshot.revision <= s.revision)
        {
            return token != 0;
        }
        self.snapshot = Some(snapshot);
        self.failed = false;
        true
    }
}

impl Workbench {
    pub(crate) fn live_account_label(&self) -> Option<String> {
        match self.live_account.account()? {
            Account::SignedIn(profile) => Some(profile.label().to_owned()),
            _ => None,
        }
    }

    pub(crate) fn live_account_signed_in(&self) -> bool {
        matches!(self.live_account.account(), Some(Account::SignedIn(_)))
    }

    pub(crate) fn load_live_account(&mut self, cx: &mut Context<Self>) {
        if self.live_account.needs_load() && self.services_ready() {
            self.request_account(Action::Status, cx);
        }
    }

    pub(super) fn refresh_live_account_from_sync(&mut self, cx: &mut Context<Self>) {
        if self.services_ready() {
            self.request_account(Action::Status, cx);
        }
    }

    fn request_account(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(pending) = self.live_account.pending()
            && !(action == Action::Cancel && pending == Action::SignIn)
        {
            return;
        }
        if action == Action::SignOut {
            self.invalidate_live_sync(None, cx);
        }
        let id = self.active;
        if let Some(token) = self.send_service("account", id, json!({"action":action}), cx) {
            self.live_account.pending = Some(Pending {
                id,
                project: self.sessions[id].project.clone(),
                token,
                action,
            });
            self.live_account.failed = false;
        } else {
            self.live_account.failed = true;
        }
        cx.notify();
    }

    pub(crate) fn receive_account(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token != 0 {
            if self.live_account.sync.matches_pending(id, token) {
                self.receive_live_sync(id, token, result, window, cx);
                return;
            }
            if !self.live_account.matches_pending(id, token) {
                return;
            }
        } else if sync::is_sync_push(&result) {
            self.receive_live_sync(id, token, result, window, cx);
            return;
        }
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == self.active)
            .map(|s| s.project.as_str());
        let waiting = matches!(
            self.live_account.account(),
            Some(Account::SigningIn | Account::Saving)
        );
        if self.live_account.receive(id, token, project, result) {
            self.reconcile_live_sync_context(Some(window), cx);
            if waiting && self.live_account_signed_in() {
                window.activate_window();
            }
            self.load_live_account(cx);
            if self.settings.subpage == Some(SubPage::CloudSync) {
                self.load_live_sync(cx);
            }
            cx.notify();
        }
    }
}

fn action_button(t: Theme, action: Action, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let (id, label, glyph) = match action {
        Action::Status => (
            "account-status",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
        ),
        Action::Refresh => (
            "account-refresh",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
        ),
        Action::SignIn => ("account-sign-in", t.tr("Sign in", "登录"), None),
        Action::Cancel => ("account-cancel", t.tr("Cancel", "取消"), None),
        Action::SignOut => ("account-sign-out", t.tr("Sign out", "退出登录"), None),
        Action::Manage => (
            "account-manage",
            t.tr("Manage account", "管理账号"),
            Some("ArrowUpRight01Icon"),
        ),
    };
    action_btn(id, glyph, label, action == Action::SignIn, t)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus-ring-color")))
        .flex_none()
        .h(px(30.))
        .text_size(px(t.ui - 0.5))
        .on_click(cx.listener(move |this, _, _, cx| this.request_account(action, cx)))
}

fn detail(t: Theme, line: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(17.))
        .text_color(t.c("shell-muted"))
        .child(line.into())
}

fn title(t: Theme, name: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(t.ui))
        .line_height(px(20.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-strong"))
        .min_w_0()
        .truncate()
        .child(name.into())
}

fn setting(t: Theme) -> Div {
    row()
        .min_w_0()
        .min_h(px(46.))
        .px(px(16.))
        .py(px(10.))
        .gap(px(12.))
        .justify_between()
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
}

fn signed_out_line(t: Theme, reason: Option<&str>, failure: Option<&str>) -> &'static str {
    match reason.or(failure) {
        Some("account-page") => t.tr("This computer was signed out from your account page.", "这台电脑已在账号页面上被退出登录。"),
        Some("admin") => t.tr("Kettu’s support team ended this computer’s sign-in.", "Kettu 支持团队结束了这台电脑上的登录。"),
        Some("disabled") => t.tr("This Kettu account is disabled.", "这个 Kettu 账号已被停用。"),
        Some("reused") => t.tr("A sign-in token was used twice, so Kettu signed out to protect your account.", "登录凭据被使用了两次，为保护你的账号，Kettu 已退出登录。"),
        Some("expired") => t.tr("The sign-in expired. Sign in again to go on.", "登录已过期，请重新登录。"),
        Some("invalid") => t.tr("The sign-in is no longer valid. Sign in again.", "登录已失效，请重新登录。"),
        Some("timeout") => t.tr("The sign-in wasn’t finished in the browser within 10 minutes.", "10 分钟内没有在浏览器中完成登录。"),
        Some("network") => t.tr("Kettu couldn’t reach the account service. Check your connection or proxy, then try again.", "Kettu 连不上账号服务。请检查网络或代理后重试。"),
        Some("local") => t.tr("Kettu couldn’t open the sign-in page in your browser.", "Kettu 没能在浏览器中打开登录页面。"),
        Some("device-limit") => t.tr("This account’s devices are full. Sign one out on the website, then sign in again.", "这个账号的设备已满。请先在官网登出一台，再重新登录。"),
        Some(_) => t.tr("The account service couldn’t finish the sign-in. Try again.", "账号服务没能完成登录，请重试。"),
        None => t.tr("Not signed in. Signing in opens your browser.", "未登录。登录会打开浏览器。"),
    }
}

fn usage_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next;
    }
    format!("{} {unit}", (value * 10.).round() / 10.)
}

fn profile_rows(t: Theme, mut card: Div, profile: &Profile) -> Div {
    let field = |label: &'static str, value: String| {
        setting(t)
            .child(title(t, label))
            .child(detail(t, value).min_w_0().truncate())
    };
    let of = t.tr(" of ", " / ");
    if let Some(plan) = &profile.plan {
        card = card.child(field(t.tr("Plan", "档位"), plan.clone()));
        if let Some(used) = profile.devices {
            let limit = profile
                .max_devices
                .map_or_else(|| "∞".to_owned(), |n| n.to_string());
            card = card.child(field(t.tr("Devices", "设备"), format!("{used}{of}{limit}")));
        }
        if let (Some(used), Some(max)) = (profile.storage_bytes, profile.max_storage_bytes) {
            card = card.child(field(
                t.tr("Cloud storage", "云端存储"),
                format!("{}{of}{}", usage_size(used), usage_size(max)),
            ));
        }
    }
    if let Some(points) = profile.points {
        card = card.child(field(t.tr("Points", "积分"), points.to_string()));
    }
    let subscription = match profile.subscription.as_str() {
        "none" => t.tr("Not subscribed", "未订阅"),
        "trialing" => t.tr("Trial", "试用中"),
        "active" => t.tr("Subscribed", "已订阅"),
        "past_due" => t.tr("Payment failed", "付款失败"),
        "paused" => t.tr("Paused", "已暂停"),
        "canceled" => t.tr("Ended", "已结束"),
        other => other,
    };
    card.child(field(t.tr("Subscription", "订阅"), subscription.to_owned()))
}

fn agent_badge(t: Theme, state: Availability) -> Div {
    let (label, fill, ink) = match state {
        Availability::Available => (t.tr("Available", "可用"), "success-tint", "success"),
        Availability::Unchecked => (t.tr("Not checked", "尚未检查"), "info-tint", "shell-muted"),
        Availability::Missing => (t.tr("Not installed", "未安装"), "info-tint", "shell-muted"),
        Availability::AuthRequired => (
            t.tr("Sign-in required", "需要登录"),
            "settings-warn-bg",
            "settings-warn-ink",
        ),
        Availability::Unavailable => (
            t.tr("Unavailable", "不可用"),
            "settings-warn-bg",
            "settings-warn-ink",
        ),
    };
    pill_badge(label, t.c(fill), t.c(ink)).text_size(px(t.ui - 1.5))
}

fn agents_card(t: Theme, agents: Option<&[Agent]>) -> Div {
    let mut card = surface_card(t)
        .mt(px(12.))
        .bg(t.c("shell-card"))
        .overflow_hidden();
    let Some(agents) = agents else {
        return card.child(
            detail(
                t,
                t.tr(
                    "Couldn’t read local CLI status. Try refreshing.",
                    "无法读取本机 CLI 状态，请刷新重试。",
                ),
            )
            .p(px(16.))
            .text_color(t.c("settings-warn-ink")),
        );
    };
    if agents.is_empty() {
        return card.child(
            detail(
                t,
                t.tr("No local agents are enabled.", "未启用本机智能体。"),
            )
            .p(px(16.)),
        );
    }
    for (index, agent) in agents.iter().enumerate() {
        let harness = agent.id.split('~').next().unwrap_or(&agent.id);
        card = card.child(
            setting(t)
                .when(index == 0, |s| s.border_t(px(0.)))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(10.))
                        .child(icon(mark(harness), 17., t.c("shell-ink")))
                        .child(title(t, agent.name.clone())),
                )
                .child(agent_badge(t, agent.state)),
        );
    }
    card
}

impl Workbench {
    pub(crate) fn live_account_status_label(&self) -> &'static str {
        let t = self.theme;
        if self.live.as_ref().is_some_and(|live| live.error.is_some())
            || self.host.as_ref().is_some_and(|host| host.disconnected())
        {
            return t.tr("Host disconnected", "主机已断开");
        }
        if self.live_account.failed {
            return t.tr("Account request failed", "账号请求失败");
        }
        match self.live_account.account() {
            None => t.tr("Loading account…", "正在载入账号…"),
            Some(Account::Unavailable) => t.tr("Couldn’t read this account", "无法读取账号"),
            Some(Account::SigningIn) => t.tr("Waiting for browser", "等待浏览器"),
            Some(Account::Saving) => t.tr("Saving sign-in…", "正在保存登录信息…"),
            Some(Account::SignedIn(_)) => t.tr("Signed in", "已登录"),
            Some(Account::SignedOut {
                failure: Some(_), ..
            }) => t.tr("Sign-in failed", "未能登录"),
            Some(Account::SignedOut { .. }) => t.tr("Not signed in", "未登录"),
        }
    }

    fn live_identity(&self, cloud: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut name = t.tr("Kettu account", "Kettu 账号");
        let line;
        let mut initial = None;
        let pending = self.live_account.pending();
        let mut controls = row().gap(px(8.)).flex_wrap();
        let mut warning = false;
        match self.live_account.account() {
            Some(Account::SignedIn(profile)) => {
                name = profile.label();
                initial = name.chars().next().map(|c| c.to_uppercase().to_string());
                line = if name == profile.email {
                    t.tr("Kettu account", "Kettu 账号")
                } else {
                    profile.email.as_str()
                };
                if pending.is_none() {
                    if cloud {
                        controls = controls.child(action_button(t, Action::Manage, cx));
                    }
                    controls = controls.child(action_button(t, Action::SignOut, cx));
                }
            }
            Some(Account::SigningIn) => {
                line = t.tr(
                    "Finish signing in on the page that opened in your browser.",
                    "请在浏览器打开的页面中完成登录。",
                );
                controls = controls.child(detail(t, self.live_account_status_label()));
                if pending != Some(Action::Cancel) {
                    controls = controls.child(action_button(t, Action::Cancel, cx));
                }
            }
            Some(Account::Saving) => {
                line = self.live_account_status_label();
            }
            Some(Account::SignedOut { reason, failure }) => {
                warning = reason.is_some() || failure.is_some();
                line = if cloud || warning {
                    signed_out_line(t, reason.as_deref(), failure.as_deref())
                } else {
                    t.tr(
                        "Turn on Kettu cloud to sign in.",
                        "开启 Kettu 云服务后即可登录。",
                    )
                };
                if cloud && pending.is_none() {
                    controls = controls.child(action_button(t, Action::SignIn, cx));
                }
            }
            Some(Account::Unavailable) | None => {
                warning = self.live_account.failed || self.live_account.snapshot.is_some();
                line = self.live_account_status_label();
            }
        }
        if let Some(action) = pending {
            let progress = match action {
                Action::Status | Action::Refresh => t.tr("Refreshing…", "正在刷新…"),
                Action::SignIn => t.tr("Opening browser…", "正在打开浏览器…"),
                Action::Cancel => t.tr("Cancelling…", "正在取消…"),
                Action::SignOut => t.tr("Signing out…", "正在退出登录…"),
                Action::Manage => t.tr("Opening account…", "正在打开账号页…"),
            };
            if !matches!(
                self.live_account.account(),
                Some(Account::SigningIn | Account::Saving) | None
            ) {
                controls = controls.child(detail(t, progress));
            }
        }
        let mut avatar = row()
            .size(px(36.))
            .flex_none()
            .justify_center()
            .rounded_full()
            .bg(t.c("shell-chip"))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui + 1.))
            .font_weight(FontWeight::SEMIBOLD);
        let identified = initial.is_some();
        avatar = match initial {
            Some(text) => avatar.child(text),
            None => avatar.child(icon("UserIcon", 16., t.c("shell-ink"))),
        };
        let narrow = self.settings.narrow_page;
        let identity = row()
            .gap(px(12.))
            .min_w_0()
            .when(!narrow, |el| el.flex_1())
            .child(avatar)
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(title(t, name.to_owned()))
                    .child(
                        detail(t, line.to_owned())
                            .when(warning, |el| el.text_color(t.c("settings-warn-ink")))
                            .when(identified, |el| el.truncate()),
                    ),
            );
        let frame = if narrow {
            col()
        } else {
            row().justify_between()
        };
        frame
            .min_h(px(68.))
            .py(px(12.))
            .px(px(16.))
            .gap(px(12.))
            .child(identity)
            .child(controls)
    }

    pub(crate) fn render_live_account(&mut self, cx: &mut Context<Self>) -> Div {
        self.load_live_account(cx);
        self.reconcile_live_sync_context(None, cx);
        let t = self.theme;
        let state = &self.live_account;
        let snapshot = state.snapshot.as_ref();
        let cloud = if self.live_settings.loaded() {
            self.settings.use_kettu_cloud
        } else {
            snapshot.is_some_and(|s| s.cloud)
        };
        let idle = self.services_ready()
            && state.pending.is_none()
            && !matches!(state.account(), Some(Account::SigningIn | Account::Saving));
        let refresh = if cloud && self.live_account_signed_in() {
            Action::Refresh
        } else {
            Action::Status
        };
        let header = row()
            .justify_between()
            .gap(px(8.))
            .child(
                title(t, t.tr("Account", "账号"))
                    .text_size(px(24.))
                    .line_height(px(32.)),
            )
            .when(idle, |el| el.child(action_button(t, refresh, cx)));
        let mut page = col().min_w_0().child(header).child(
            div()
                .mt(px(4.))
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("shell-text"))
                .child(t.tr(
                    "Your Kettu account, cloud services and local CLI accounts.",
                    "你的 Kettu 账号、云服务和本机 CLI 账号。",
                )),
        );
        let mut card = surface_card(t)
            .mt(px(24.))
            .bg(t.c("shell-card"))
            .overflow_hidden()
            .child(self.live_identity(cloud, cx));
        let problem = if state.failed && snapshot.is_some() {
            Some(t.tr(
                "Account request failed. Refresh to see the current status.",
                "账号请求失败，请刷新查看当前状态。",
            ))
        } else {
            snapshot.and_then(|s| s.problem.as_ref()).map(|p| match p {
                Problem::Refresh => t.tr(
                    "Couldn’t refresh. Showing the last known account details.",
                    "刷新失败，当前显示上次读取的账号信息。",
                ),
                Problem::Storage => t.tr(
                    "Couldn’t save the account change on this computer.",
                    "无法在本机保存账号变更。",
                ),
                Problem::Revoke => t.tr(
                    "Signed out here only. End this sign-in on your account page.",
                    "已在本机退出，请在账号页面结束这次登录。",
                ),
            })
        };
        if let Some(message) = problem {
            card = card.child(
                detail(t, message)
                    .p(px(12.))
                    .bg(t.c("settings-warn-bg"))
                    .text_color(t.c("settings-warn-ink")),
            );
        }
        if let Some(Account::SignedIn(profile)) = state.account() {
            card = profile_rows(t, card, profile);
            if profile.plain_text {
                card = card.child(
                    detail(
                        t,
                        t.tr(
                            "The sign-in is kept in a private file without system encryption.",
                            "登录信息保存在仅当前用户可读的文件中，未使用系统加密。",
                        ),
                    )
                    .p(px(12.)),
                );
            }
        }
        let cloud_label = t.tr("Use Kettu cloud", "使用 Kettu 云服务");
        let mut cloud_row = setting(t).min_h(px(60.)).child(
            col()
                .min_w_0()
                .flex_1()
                .child(title(t, cloud_label))
                .child(detail(
                    t,
                    if !cloud && self.live_account_signed_in() {
                        t.tr(
                            "Cloud services are off. Signing out will only remove the sign-in on this computer.",
                            "云服务已关闭。退出登录只会清除此电脑上的登录信息。",
                        )
                    } else {
                        t.tr(
                            "Local sessions and CLI accounts work with cloud services off.",
                            "关闭云服务后仍可使用本机会话和 CLI 账号。",
                        )
                    },
                )),
        );
        if idle && self.live_settings.loaded() {
            cloud_row = cloud_row.child(
                kettu_switch("live-account-cloud", cloud, 1., t)
                    .aria_label(cloud_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.clear_live_sync_transient_ui(Some(window), cx);
                        this.set_live_cloud(!cloud, cx);
                    })),
            );
        } else if self.live_settings.loaded() || snapshot.is_some() {
            cloud_row = cloud_row.child(detail(
                t,
                if cloud {
                    t.tr("On", "已开启")
                } else {
                    t.tr("Off", "已关闭")
                },
            ));
        }
        let sync_meta = self.live_sync_summary_badge(cloud);
        let other_connections = [
            (t.tr("Updates & themes", "更新和主题"), "GitHub"),
            (
                t.tr("Agent & marketplace installs", "智能体和市场的安装"),
                t.tr("npm and publishers", "npm 和各发布者"),
            ),
            (
                t.tr("Site icons next to links", "链接前的网站图标"),
                "Google",
            ),
            (
                t.tr("Your agents", "你的智能体"),
                t.tr("Their own providers", "它们自己的服务商"),
            ),
        ];
        let mut others_list = col().gap(px(6.)).mt(px(6.));
        for (name, source) in other_connections {
            others_list = others_list.child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(source),
                    ),
            );
        }
        let others_row = col()
            .px(px(16.))
            .py(px(12.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(title(t, t.tr("Other connections", "其他连接")))
            .child(detail(
                t,
                t.tr(
                    "Not controlled by Kettu cloud; these work regardless:",
                    "不归 Kettu 云服务管，开关都照常：",
                ),
            ))
            .child(others_list);
        let sync_card = surface_card(t)
            .mt(px(12.))
            .bg(t.c("shell-card"))
            .overflow_hidden()
            .child(
                row()
                    .id("live-nav-cloud-sync")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Cloud sync", "云同步"))
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .min_h(px(60.))
                    .px(px(16.))
                    .py(px(10.))
                    .gap(px(12.))
                    .justify_between()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_live_sync_transient_ui(Some(window), cx);
                        this.settings.subpage = Some(SubPage::CloudSync);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(12.))
                            .child(icon("CloudUploadIcon", 18., t.c("shell-ink")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title(t, t.tr("Cloud sync", "云同步")))
                                    .child(detail(
                                        t,
                                        t.tr(
                                            "Manually sync common preferences (general, appearance, conversation, notifications).",
                                            "手动同步常用偏好（通用、外观、对话、通知），不自动上传或同步会话与凭据。",
                                        ),
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(detail(t, sync_meta))
                            .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
                    ),
            );
        page = page
            .child(card.child(cloud_row).child(others_row))
            .child(sync_card)
            .child(
                title(t, t.tr("Local CLI accounts", "本机 CLI 账号"))
                    .mt(px(24.))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(detail(
                t,
                t.tr(
                    "Availability comes from the local agent host. Sign in through each CLI.",
                    "可用状态由本机智能体主机提供，请在对应的 CLI 中登录。",
                ),
            ));
        if let Some(snapshot) = snapshot {
            page.child(agents_card(t, snapshot.agents.as_deref()))
        } else {
            let line = if state.failed || !self.services_ready() {
                self.live_account_status_label()
            } else {
                t.tr("Loading local agents…", "正在载入本机智能体…")
            };
            page.child(detail(t, line).mt(px(12.)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(action: Action) -> Pending {
        Pending {
            id: 3,
            project: "project".into(),
            token: 7,
            action,
        }
    }

    fn frame(revision: u64, state: &str) -> Result<Value, String> {
        Ok(json!({
            "revision": revision, "cloud": true, "account": {"state": state}, "agents": []
        }))
    }

    #[test]
    fn status_is_lazy_and_failures_wait_for_an_explicit_retry() {
        let mut state = State::default();
        assert!(state.needs_load());
        assert!(!state.receive(0, 0, None, frame(1, "signed-out")));
        state.pending = Some(pending(Action::Status));
        assert!(!state.needs_load());
        assert!(!state.receive(1, 7, Some("project"), frame(1, "signed-out")));
        assert!(!state.receive(3, 8, Some("project"), frame(1, "signed-out")));
        assert!(state.receive(3, 7, Some("project"), Err("request_failed".into())));
        assert!(state.failed && !state.needs_load());
        state.pending = Some(pending(Action::Status));
        assert!(state.receive(3, 7, Some("project"), frame(2, "signed-out")));
        assert!(matches!(state.account(), Some(Account::SignedOut { .. })));
        assert!(!state.failed && !state.needs_load());
    }

    #[test]
    fn a_changed_project_or_session_only_requests_a_fresh_read() {
        for project in [Some("other"), None] {
            let mut state = State {
                pending: Some(pending(Action::SignIn)),
                ..Default::default()
            };
            assert!(state.receive(3, 7, project, frame(1, "signing-in")));
            assert!(state.needs_load());
            assert!(state.account().is_none());
        }
    }

    #[test]
    fn a_late_login_reply_cannot_replace_a_newer_cancellation() {
        let mut state = State {
            pending: Some(pending(Action::SignIn)),
            ..Default::default()
        };
        assert!(!state.receive(1, 0, None, frame(1, "signing-in")));
        assert!(state.receive(0, 0, None, frame(1, "signing-in")));
        assert!(state.pending() == Some(Action::SignIn));
        state.pending = Some(Pending {
            token: 8,
            ..pending(Action::Cancel)
        });
        assert!(state.receive(0, 0, None, frame(3, "signed-out")));
        assert!(!state.receive(3, 7, Some("project"), frame(2, "signing-in")));
        assert!(!state.receive(0, 0, None, frame(2, "signing-in")));
        assert!(state.receive(3, 8, Some("project"), frame(4, "signed-out")));
        assert!(matches!(state.account(), Some(Account::SignedOut { .. })));
        assert!(state.pending.is_none());
    }

    #[test]
    fn browser_completion_supersedes_the_reply_that_opened_the_browser() {
        let mut state = State {
            pending: Some(pending(Action::SignIn)),
            ..Default::default()
        };
        assert!(state.receive(0, 0, None, frame(2, "saving")));
        assert!(state.receive(3, 7, Some("project"), frame(1, "signing-in")));
        assert!(matches!(state.account(), Some(Account::Saving)));
        assert!(state.pending.is_none());
        let done = json!({
            "revision": 3, "cloud": true, "agents": [
                {"id": "codex", "name": "Codex", "state": "auth_required"}
            ],
            "account": {
                "state": "signed-in", "name": " Dev ", "email": "dev@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(0, 0, None, Ok(done)));
        let Some(Account::SignedIn(profile)) = state.account() else {
            panic!("missing profile")
        };
        assert_eq!(profile.label(), "Dev");
        let agents = state.snapshot.unwrap().agents.unwrap();
        assert_eq!(agents[0].state, Availability::AuthRequired);
    }

    #[test]
    fn a_cached_profile_can_have_zero_usage_and_an_unavailable_cli_list() {
        let mut state = State {
            pending: Some(pending(Action::Status)),
            ..Default::default()
        };
        let data = json!({
            "revision": 1, "cloud": false, "agents": null,
            "account": {
                "state": "signed-in", "name": "  ", "email": "dev@example.test",
                "subscription": "none", "points": 0, "storageBytes": 0, "plainText": false
            }
        });
        assert!(state.receive(3, 7, Some("project"), Ok(data)));
        let snapshot = state.snapshot.unwrap();
        let Account::SignedIn(profile) = snapshot.account else {
            panic!("missing profile")
        };
        assert_eq!(profile.label(), "dev@example.test");
        assert_eq!(profile.points, Some(0));
        assert_eq!(profile.storage_bytes, Some(0));
        assert!(profile.plan.is_none() && snapshot.agents.is_none());
        assert_eq!(usage_size(0), "0 B");
        assert_eq!(usage_size(1536), "1.5 KB");
    }

    #[test]
    fn account_requests_have_no_dynamic_parameters() {
        for (action, name) in [
            (Action::Status, "status"),
            (Action::Refresh, "refresh"),
            (Action::SignIn, "sign-in"),
            (Action::Cancel, "cancel"),
            (Action::SignOut, "sign-out"),
            (Action::Manage, "manage"),
        ] {
            assert_eq!(json!({"action": action}), json!({"action": name}));
        }
    }

    #[test]
    fn account_and_sync_tokens_are_isolated_from_each_other() {
        let state = State {
            pending: Some(pending(Action::Status)),
            ..Default::default()
        };
        assert!(state.matches_pending(3, 7));
        assert!(!state.matches_pending(3, 8));
        assert!(!state.sync.matches_pending(3, 7));
        assert!(sync::is_sync_push(&Ok(json!({
            "action": "sync",
            "revision": 1,
            "state": "no-key",
            "hasKey": false
        }))));
        assert!(!sync::is_sync_push(&frame(1, "signed-in")));
    }
}
