//! Account and cloud controls share the local profile and use host-owned links.
use super::{ACCOUNT_MASK, Account, Action, Problem, Profile, usage_size};
use crate::{
    Workbench,
    settings::{
        SubPage,
        controls::{
            PillTone, card, first_group_head, ghost_btn, group_head, nav_row, page_header,
            primary_btn, row_label, secondary_btn, setting_block_row, setting_row, status_pill,
            switch_btn,
        },
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    Context, Div, FontWeight, PromptButton, PromptLevel, Stateful, Window, div, img, prelude::*,
    px, relative,
};

fn action_button(t: Theme, action: Action, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let (id, label, glyph) = match action {
        Action::Profile | Action::Status | Action::Refresh => (
            "account-refresh",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
        ),
        Action::SignIn => ("account-sign-in", t.setting("account.signIn"), None),
        Action::SignOut => ("account-sign-out", t.setting("account.signOut"), None),
        Action::Cancel => ("account-cancel", t.setting("account.cancel"), None),
        Action::Manage => (
            "account-manage",
            t.setting("account.manage"),
            Some("ArrowUpRight01Icon"),
        ),
        Action::Devices => (
            "account-manage-devices",
            t.setting("account.devices.manage"),
            Some("ArrowUpRight01Icon"),
        ),
        Action::Points => (
            "account-redeem-points",
            t.setting("account.points.redeem"),
            Some("ArrowUpRight01Icon"),
        ),
    };
    let activate = move |this: &mut Workbench, _: &mut Window, cx: &mut Context<Workbench>| {
        this.request_account(action, cx)
    };
    match action {
        Action::SignIn => primary_btn(t, id, label, glyph, cx, activate),
        Action::Cancel => ghost_btn(t, id, label, cx, activate),
        _ => secondary_btn(t, id, label, glyph, cx, activate),
    }
}

fn signed_out_line(t: Theme, reason: Option<&str>, failure: Option<&str>) -> &'static str {
    match (reason, failure) {
        (Some("account-page"), _) => t.setting("account.reasons.account-page"),
        (Some("admin"), _) => t.setting("account.reasons.admin"),
        (Some("disabled"), _) => t.setting("account.reasons.disabled"),
        (Some("expired"), _) => t.setting("account.reasons.expired"),
        (Some("reused"), _) => t.setting("account.reasons.reused"),
        (Some(_), _) => t.setting("account.reasons.invalid"),
        (_, Some("timeout")) => t.setting("account.failures.timeout"),
        (_, Some("network")) => t.setting("account.failures.network"),
        (_, Some("disabled")) => t.setting("account.failures.disabled"),
        (_, Some("device-limit")) => t.setting("account.failures.device-limit"),
        (_, Some("local")) => t.setting("account.failures.local"),
        (_, Some(_)) => t.setting("account.failures.service"),
        _ => t.setting("account.description"),
    }
}

fn subscription(t: Theme, state: &str) -> &str {
    match state {
        "active" => t.setting("account.subscription.active"),
        "trialing" => t.setting("account.subscription.trialing"),
        "past_due" => t.setting("account.subscription.pastDue"),
        "paused" => t.setting("account.subscription.paused"),
        "canceled" => t.setting("account.subscription.canceled"),
        _ => state,
    }
}

fn share(used: u64, limit: Option<u64>) -> f32 {
    match limit {
        None => {
            if used == 0 {
                0.
            } else {
                0.12
            }
        }
        Some(0) => {
            if used == 0 {
                0.
            } else {
                1.
            }
        }
        Some(max) => (used as f32 / max as f32).min(1.),
    }
}

pub(super) fn meter(t: Theme, used: u64, limit: Option<u64>, label: String) -> Div {
    let amount = share(used, limit);
    let tone = if amount >= 1. {
        "tone-red"
    } else if amount >= 0.8 {
        "tone-amber"
    } else {
        "series-1"
    };
    col()
        .gap(px(4.))
        .w(px(158.))
        .items_end()
        .child(
            div()
                .text_color(t.c("shell-ink"))
                .text_size(px(t.ui - 1.))
                .child(label),
        )
        .child(
            div()
                .rounded_full()
                .h(px(4.))
                .w_full()
                .overflow_hidden()
                .bg(t.c("border-default"))
                .child(
                    div()
                        .rounded_full()
                        .h_full()
                        .w(relative(amount))
                        .bg(t.c(tone)),
                ),
        )
}

fn masked_text(value: &str, hidden: bool, revealed: bool) -> &str {
    if hidden && !revealed {
        ACCOUNT_MASK
    } else {
        value
    }
}

fn note(t: Theme, text: &str) -> Div {
    div()
        .pt(px(10.))
        .px(px(2.))
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 0.5))
        .line_height(px(18.))
        .child(text.to_owned())
}

fn other_connections(t: Theme) -> Div {
    let mut items = col().gap(px(8.));
    for (glyph, name, source) in [
        (
            "GithubIcon",
            t.setting("general.others.items.updates.name"),
            t.setting("general.others.items.updates.source"),
        ),
        (
            "PackageIcon",
            t.setting("general.others.items.installs.name"),
            t.setting("general.others.items.installs.source"),
        ),
        (
            "Globe02Icon",
            t.setting("general.others.items.siteIcons.name"),
            t.setting("general.others.items.siteIcons.source"),
        ),
        (
            "AiBrain01Icon",
            t.setting("general.others.items.agents.name"),
            t.setting("general.others.items.agents.source"),
        ),
    ] {
        items = items.child(
            row()
                .gap(px(10.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-ink"))
                .child(
                    row()
                        .justify_center()
                        .size(px(24.))
                        .rounded(px(6.))
                        .bg(t.c("shell-chip"))
                        .child(icon(glyph, 14., t.c("shell-ink"))),
                )
                .child(
                    row().min_w_0().flex_1().flex_wrap().child(name).child(
                        div()
                            .text_color(t.c("shell-muted"))
                            .child(format!(" · {source}")),
                    ),
                ),
        );
    }
    items
}

impl Workbench {
    fn account_row(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let pending = self.live_account.pending();
        if (self.live.is_none() || matches!(pending, Some(Action::Profile | Action::Status)))
            && self.live_account.snapshot.is_none()
        {
            let skeleton = |width: f32, height: f32| {
                div()
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(5.))
                    .bg(t.c("shell-chip").opacity(0.5))
            };
            return self.settings.row_state().apply(
                row()
                    .id("account")
                    .min_h(px(60.))
                    .px(px(16.))
                    .gap(px(12.))
                    .child(skeleton(24., 24.))
                    .child(
                        col()
                            .min_w_0()
                            .child(skeleton(140., 12.))
                            .child(skeleton(200., 12.)),
                    ),
                "account",
                t,
                true,
                t.setting("account.name"),
            );
        }
        let idle = pending.is_none() && self.services_ready();
        let hidden = self.account_hidden();
        let mut actions = row().flex_wrap().gap(px(8.));
        let mut name = t.setting("account.name");
        let mut initial = None;
        let mut warning = None;
        let mut mask_name = false;
        let mut mask_email = false;
        let line = match self.live_account.account() {
            Some(Account::SignedIn(profile)) => {
                name = profile.label();
                mask_name = hidden;
                // A face or a letter tells who it is, so hiding accounts hides them too.
                initial = (!hidden)
                    .then(|| name.chars().next().map(|c| c.to_uppercase().to_string()))
                    .flatten();
                if idle {
                    actions = actions
                        .child(action_button(t, Action::Manage, cx))
                        .child(action_button(t, Action::SignOut, cx));
                }
                if let Some(problem) = &profile.refresh_problem {
                    warning = Some(t.setting("account.refreshFailed"));
                    if problem == "socks-proxy-auth" {
                        t.setting("account.refreshProblems.socks-proxy-auth")
                    } else {
                        t.setting("account.refreshProblems.proxy")
                    }
                } else if name == profile.email {
                    t.setting("account.name")
                } else {
                    mask_email = hidden;
                    profile.email.as_str()
                }
            }
            Some(Account::SigningIn) => {
                actions = actions.child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.setting("account.waiting"),
                ));
                if pending != Some(Action::Cancel) {
                    actions = actions.child(action_button(t, Action::Cancel, cx));
                }
                t.setting("account.waitingHint")
            }
            Some(Account::Saving) => self.live_account_status_label(),
            Some(Account::SignedOut {
                reason,
                failure,
                manage_devices,
            }) => {
                warning = if reason.is_some() {
                    Some(t.setting("account.signedOut"))
                } else {
                    failure.as_ref().map(|_| t.setting("account.notSignedIn"))
                };
                if idle {
                    if *manage_devices {
                        actions = actions.child(action_button(t, Action::Devices, cx));
                    }
                    actions = actions.child(action_button(t, Action::SignIn, cx));
                }
                signed_out_line(t, reason.as_deref(), failure.as_deref())
            }
            _ => {
                if idle {
                    actions = actions.child(action_button(t, Action::Status, cx));
                }
                self.live_account_status_label()
            }
        };
        if let Some(action) = pending
            && !matches!(
                self.live_account.account(),
                Some(Account::SigningIn | Account::Saving)
            )
        {
            let progress = match action {
                Action::Profile | Action::Status | Action::Refresh => {
                    t.tr("Refreshing…", "正在刷新…")
                }
                Action::SignOut => t.tr("Signing out…", "正在退出登录…"),
                Action::Cancel => t.tr("Cancelling…", "正在取消…"),
                _ => t.tr("Opening browser…", "正在打开浏览器…"),
            };
            actions = actions.child(status_pill(t, PillTone::Neutral, progress));
        }
        let controls = row()
            .flex_wrap()
            .min_w_0()
            .gap(px(8.))
            .when_some(warning, |d, msg| {
                d.child(status_pill(t, PillTone::Warning, msg))
            })
            .child(actions);
        let avatar = row()
            .size(px(36.))
            .flex_none()
            .justify_center()
            .rounded_full()
            .bg(t.c("shell-chip"))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui + 1.))
            .font_weight(FontWeight::SEMIBOLD);
        let avatar = match (initial, &self.live_account.avatar.image) {
            (Some(_), Some(image)) if !hidden => {
                avatar.child(img(image.clone()).size_full().rounded_full())
            }
            (Some(text), _) if !hidden => avatar.child(text),
            _ => avatar.child(icon("UserIcon", 16., t.c("shell-ink"))),
        };
        let label = if mask_name || mask_email {
            let shown_name = masked_text(name, mask_name, self.live_account.revealed_name);
            let shown_line = masked_text(line, mask_email, self.live_account.revealed_email);
            let name_el = div()
                .id("account-mask-name")
                .cursor_pointer()
                .rounded(px(4.))
                .px(px(2.))
                .hover(|s| s.bg(t.c("shell-chip")))
                .text_size(px(t.ui))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(shown_name.to_owned())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_account.revealed_name = !this.live_account.revealed_name;
                    cx.notify();
                }));
            let line_el = if mask_email {
                div()
                    .id("account-mask-email")
                    .cursor_pointer()
                    .rounded(px(4.))
                    .px(px(2.))
                    .hover(|s| s.bg(t.c("shell-chip")))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(shown_line.to_owned())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_account.revealed_email = !this.live_account.revealed_email;
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(shown_line.to_owned())
                    .into_any_element()
            };
            col()
                .flex_1()
                .min_w_0()
                .items_start()
                .child(name_el)
                .child(line_el)
        } else {
            row_label(t, name, Some(line))
        };
        let narrow = self.settings.narrow_page;
        let identity = row()
            .gap(px(12.))
            .min_w_0()
            .when(!narrow, |d| d.flex_1())
            .child(avatar)
            .child(label);
        let outer = if narrow {
            col()
        } else {
            row().justify_between()
        };
        self.settings
            .row_state()
            .apply(
                outer
                    .id("account")
                    .min_h(px(68.))
                    .py(px(12.))
                    .px(px(16.))
                    .gap(px(12.)),
                "account",
                t,
                true,
                t.setting("account.name"),
            )
            .child(identity)
            .child(controls)
    }

    fn account_profile(&self, mut panel: Div, profile: &Profile, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
        if let Some(plan) = profile.plan.as_deref() {
            panel = panel.child(setting_row(
                t,
                "plan",
                state,
                false,
                t.setting("account.plan.name"),
                Some(t.setting("account.plan.description")),
                status_pill(t, PillTone::Neutral, plan),
            ));
            if let Some(used) = profile.devices {
                let limit = profile.max_devices;
                let text = t
                    .setting("account.devices.used")
                    .replace("{{used}}", &used.to_string())
                    .replace(
                        "{{limit}}",
                        &limit.map_or_else(|| "∞".into(), |n| n.to_string()),
                    );
                panel = panel.child(setting_row(
                    t,
                    "devices",
                    state,
                    false,
                    t.setting("account.devices.name"),
                    Some(t.setting("account.devices.description")),
                    meter(t, used, limit, text),
                ));
            }
        }
        if let Some(points) = profile.points {
            let text = (if points == 1 {
                t.setting("account.points.balance_one")
            } else {
                t.setting("account.points.balance_other")
            })
            .replace("{{count}}", &points.to_string());
            let redeem = row()
                .gap(px(8.))
                .child(status_pill(t, PillTone::Neutral, &text))
                .when(self.live_account.pending.is_none(), |d| {
                    d.child(action_button(t, Action::Points, cx))
                });
            panel = panel.child(setting_row(
                t,
                "points",
                state,
                false,
                t.setting("account.points.name"),
                Some(t.setting("account.points.description")),
                redeem,
            ));
        }
        if profile.subscription != "none" {
            panel = panel.child(setting_row(
                t,
                "subscription",
                state,
                false,
                t.setting("account.subscription.name"),
                Some(t.setting("account.subscription.description")),
                status_pill(t, PillTone::Neutral, subscription(t, &profile.subscription)),
            ));
        }
        panel
    }

    fn account_details(&self, mut page: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let snapshot = self.live_account.snapshot.as_ref();
        let profile = match self.live_account.account() {
            Some(Account::SignedIn(profile)) => Some(profile),
            _ => None,
        };
        let mut panel = card(t, true).child(self.account_row(cx));
        if let Some(profile) = profile {
            panel = self.account_profile(panel, profile, cx);
        }
        let issue = if self.live_account.failed && snapshot.is_some() {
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
        if let Some(message) = issue {
            let refresh = if profile.is_some() {
                Action::Refresh
            } else {
                Action::Status
            };
            panel = panel.child(
                row()
                    .px(px(16.))
                    .pb(px(12.))
                    .gap(px(8.))
                    .child(
                        note(t, message)
                            .flex_1()
                            .text_color(t.c("settings-warn-ink")),
                    )
                    .when(
                        self.services_ready() && self.live_account.pending.is_none(),
                        |d| d.child(action_button(t, refresh, cx)),
                    ),
            );
        }
        page = page.child(panel);
        if let Some(profile) = profile {
            if profile.plain_text {
                page = page.child(note(t, t.setting("account.plainText")));
            }
            if profile.plan.is_some()
                && let (Some(used), Some(limit)) =
                    (profile.storage_bytes, profile.max_storage_bytes)
            {
                let text = t
                    .setting("account.storage.used")
                    .replace("{{used}}", &usage_size(used))
                    .replace("{{limit}}", &usage_size(limit));
                page = page
                    .child(group_head(
                        t,
                        t.setting("account.groups.storage"),
                        None,
                        None,
                        None,
                    ))
                    .child(card(t, false).child(setting_row(
                        t,
                        "storage",
                        self.settings.row_state(),
                        true,
                        t.setting("account.storage.name"),
                        Some(t.setting("account.storage.description")),
                        meter(t, used, Some(limit), text),
                    )));
            }
        }
        page.child(note(t, t.setting("account.note")).pt(px(22.)))
    }

    fn toggle_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.settings.use_kettu_cloud;
        if self.live.is_none() {
            self.settings.use_kettu_cloud = !enabled;
            cx.notify();
            return;
        }
        if !self.services_ready()
            || self.live_account.pending.is_some()
            || self.live_account.cloud_prompt
        {
            return;
        }
        self.clear_live_sync_transient_ui(Some(window), cx);
        let Some(Account::SignedIn(profile)) = self.live_account.account().filter(|_| enabled)
        else {
            self.set_live_cloud(!enabled, cx);
            return;
        };
        let t = self.theme;
        let email = masked_text(&profile.email, self.account_hidden(), false);
        let detail = [
            t.setting("general.cloud.offBody").to_owned(),
            t.setting("general.cloud.offSignOut")
                .replace("{{email}}", email),
            t.setting("general.cloud.offDevices").to_owned(),
            t.setting("general.cloud.offSharing").to_owned(),
        ]
        .join("\n\n");
        let scope = self.live_sync_context();
        self.live_account.cloud_prompt = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            t.setting("general.cloud.offTitle"),
            Some(&detail),
            &[
                PromptButton::cancel(t.setting("account.cancel")),
                PromptButton::new(t.setting("general.cloud.offConfirm")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let confirmed = matches!(answer.await, Ok(1));
            let _ = this.update(cx, |this, cx| {
                this.live_account.cloud_prompt = false;
                if confirmed
                    && scope == this.live_sync_context()
                    && this.live_account.pending.is_none()
                {
                    // Revoke while the service can still contact the account.
                    this.request_account(Action::SignOut, cx);
                    this.live_account.turn_off_after =
                        this.live_account.pending.as_ref().map(|p| p.token);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cloud_row(&self, cloud: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let label = t.setting("general.cloud.name");
        let line = if !cloud {
            t.setting("general.cloud.off").to_owned()
        } else if let Some(Account::SignedIn(profile)) = self.live_account.account() {
            let email = masked_text(&profile.email, self.account_hidden(), false);
            t.setting("general.cloud.signedIn")
                .replace("{{email}}", email)
        } else {
            t.setting("general.cloud.signedOut").to_owned()
        };
        let busy = self.live.is_some()
            && (!self.services_ready()
                || !self.live_settings.loaded()
                || self.live_account.pending.is_some()
                || self.live_account.cloud_prompt
                || matches!(
                    self.live_account.account(),
                    None | Some(Account::SigningIn | Account::Saving)
                ));
        let mark = row()
            .size(px(34.))
            .flex_none()
            .justify_center()
            .rounded(px(8.))
            .when(cloud, |d| {
                d.shadow(vec![
                    gpui::BoxShadow::new(
                        px(0.),
                        px(2.),
                        t.c("canvas-ink").opacity(if t.dark { 0.4 } else { 0.14 }),
                    )
                    .blur_radius(px(4.)),
                ])
                .child(img(self.settings.app_icon_style.image()).size_full())
            })
            .when(!cloud, |d| {
                d.bg(t.c("shell-chip"))
                    .child(icon("ServerStack02Icon", 20., t.c("shell-muted")))
            });
        let state = self.settings.row_state();
        let identity = row()
            .min_w_0()
            .gap(px(12.))
            .when(!state.narrow, |d| d.flex_1())
            .child(mark)
            .child(row_label(t, label, Some(&line)));
        let content = if state.narrow {
            col()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .items_start()
                .child(identity.w_full())
        } else {
            row()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .child(identity)
        };
        state
            .apply(content.id("cloud"), "cloud", t, true, label)
            .child(switch_btn(
                t,
                "live-account-cloud",
                cloud,
                busy,
                cx,
                |this, window, cx| this.toggle_cloud(window, cx),
            ))
    }

    pub(crate) fn render_live_account(&mut self, cx: &mut Context<Self>) -> Div {
        if self.live.is_some() {
            self.load_live_account(cx);
            self.reconcile_live_sync_context(None, cx);
        }
        let t = self.theme;
        let cloud = self.settings.use_kettu_cloud;
        if self.live.is_some()
            && cloud
            && self.services_ready()
            && self.live_account_signed_in()
            && self.live_account.pending.is_none()
            && self.live_account.refresh_epoch != Some(self.settings.scroll_epoch)
        {
            self.live_account.refresh_epoch = Some(self.settings.scroll_epoch);
            self.request_account(Action::Refresh, cx);
        }
        let mut page = col().min_w_0().child(page_header(
            t,
            t.setting("sections.account"),
            t.setting("pages.account"),
        ));
        if cloud {
            page = self.account_details(page, cx);
        }
        let header = if cloud { group_head } else { first_group_head };
        let state = self.settings.row_state();
        let sync_meta = (self.live_account.sync.is_busy() || self.live_account.sync.has_error())
            .then(|| self.live_sync_summary_badge(cloud));
        let nav = nav_row(
            t,
            ("live-nav-cloud-sync", true, state.narrow),
            Some(
                row()
                    .size(px(24.))
                    .justify_center()
                    .child(icon("CloudUploadIcon", 18., t.c("shell-muted")))
                    .into_any_element(),
            ),
            (t.setting("sections.sync"), Some(t.setting("pages.sync"))),
            sync_meta,
            cx,
            |this, window, cx| {
                this.clear_live_sync_transient_ui(Some(window), cx);
                this.settings.subpage = Some(SubPage::CloudSync);
                this.settings.scroll_epoch += 1;
                cx.notify();
            },
        );
        page.child(header(
            t,
            t.setting("general.groups.cloud"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(self.cloud_row(cloud, cx))
                .when(!cloud, |card| {
                    card.child(
                        setting_block_row(
                            t,
                            ("marketplace-catalog", state, true),
                            (
                                t.setting("general.marketplaceCatalog.name"),
                                Some(t.setting("general.marketplaceCatalog.description")),
                            ),
                            None,
                            switch_btn(
                                t,
                                "live-marketplace-catalog",
                                self.settings.marketplace_catalog,
                                self.live.is_some()
                                    && (!self.services_ready() || !self.live_settings.loaded()),
                                cx,
                                |this, _, cx| {
                                    this.settings.marketplace_catalog =
                                        !this.settings.marketplace_catalog;
                                    this.sync_live_settings(cx);
                                    cx.notify();
                                },
                            ),
                        )
                        .py(px(12.))
                        .pl(px(16.))
                        .pr(px(12.))
                        .gap(px(12.)),
                    )
                })
                .child(
                    setting_block_row(
                        t,
                        ("other-connections", state, false),
                        (
                            t.setting("general.others.name"),
                            Some(t.setting("general.others.description")),
                        ),
                        None,
                        other_connections(t),
                    )
                    .pt(px(12.))
                    .pb(px(10.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.)),
                ),
        )
        .child(note(t, t.setting("general.cloud.note")))
        .child(
            card(t, false).mt(px(24.)).child(
                state
                    .apply(
                        crate::ui::test_target(div(), "settings-account-sync").id("sync"),
                        "sync",
                        t,
                        true,
                        t.setting("sections.sync"),
                    )
                    .child(nav),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_meter_handles_unlimited_zero_and_over_quota() {
        assert_eq!(share(0, None), 0.);
        assert_eq!(share(1, None), 0.12);
        assert_eq!(share(0, Some(0)), 0.);
        assert_eq!(share(1, Some(0)), 1.);
        assert_eq!(share(7, Some(10)), 0.7);
        assert_eq!(share(15, Some(10)), 1.);
    }

    #[test]
    fn hide_account_masks_identity_until_explicitly_revealed() {
        assert_eq!(
            masked_text("alice@example.test", false, false),
            "alice@example.test"
        );
        assert_eq!(masked_text("alice@example.test", true, false), ACCOUNT_MASK);
        assert_eq!(
            masked_text("alice@example.test", true, true),
            "alice@example.test"
        );
    }
}
