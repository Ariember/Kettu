use super::{ACCOUNT_MASK, Account, Action, Profile, usage_size};
use crate::{
    Page, Workbench,
    settings::SectionId,
    sidebar::{
        plan_ring::{LimitLevel, limit_level},
        popup_row,
    },
    ui::{self, Theme, col, icon, row, test_target},
};
use gpui::{Context, Div, FontWeight, Role, Window, div, img, prelude::*, px};

#[derive(Debug, PartialEq)]
struct Amount {
    used: String,
    limit: Option<String>,
    level: LimitLevel,
}

fn quota(used: u64, limit: Option<u64>, format: impl Fn(u64) -> String) -> Amount {
    let percent = limit.map(|max| match max {
        0 if used == 0 => 0.,
        0 => 100.,
        _ => 100. * used as f64 / max as f64,
    });
    Amount {
        used: format(used),
        limit: Some(limit.map_or_else(|| "∞".into(), format)),
        level: limit_level(percent, "ok"),
    }
}

impl Profile {
    fn devices_amount(&self) -> Option<Amount> {
        self.plan.as_ref()?;
        Some(quota(self.devices?, self.max_devices, |n| n.to_string()))
    }

    fn storage_amount(&self) -> Option<Amount> {
        self.plan.as_ref()?;
        Some(quota(
            self.storage_bytes?,
            Some(self.max_storage_bytes?),
            usage_size,
        ))
    }

    fn points_amount(&self, zh: bool) -> Option<Amount> {
        let n = self.points?;
        Some(Amount {
            used: if zh {
                format!("{n} 分")
            } else {
                n.to_string()
            },
            limit: None,
            level: LimitLevel::Ok,
        })
    }
}

fn divider(t: Theme) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .h(px(1.))
        .my(px(4.))
        .bg(t.c("border-default"))
}

fn entry(id: &'static str, item: gpui::Stateful<Div>) -> Div {
    test_target(div(), id)
        .w_full()
        .px(px(4.))
        .flex_shrink_0()
        .child(item)
}

fn hint(t: Theme, text: String) -> Div {
    div()
        .text_color(t.c("text-disabled"))
        .text_size(px(12. * t.ui_scale()))
        .child(text)
}

impl Workbench {
    fn sidebar_cloud(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self.settings.use_kettu_cloud
            && self.live_account.snapshot.as_ref().is_none_or(|s| s.cloud)
    }

    pub(crate) fn sidebar_signed_in(&self, demo_signed_in: bool) -> bool {
        demo_signed_in || (self.sidebar_cloud() && self.live_account_signed_in())
    }

    pub(crate) fn account_name(&self, signed_in: bool) -> String {
        if self.demo && signed_in {
            return "Alex Chen".into();
        }
        if self.live.is_none() {
            return self.theme.tr("Not signed in", "未登录").into();
        }
        if !self.sidebar_cloud() {
            return self.current_computer_label();
        }
        self.live_account_label()
            .unwrap_or_else(|| self.live_account_status_label().to_owned())
    }

    pub(crate) fn sidebar_account_avatar(&self, label: &str, signed_in: bool, size: f32) -> Div {
        let t = self.theme;
        let avatar = row()
            .size(px(size))
            .rounded_full()
            .bg(t.c("shell-accent-soft"))
            .justify_center()
            .flex_shrink_0()
            .text_color(t.c("shell-accent"));
        if !signed_in || self.account_hidden() {
            return avatar.child(icon("UserIcon", size * 0.56, t.c("shell-accent")));
        }
        if let Some(image) = &self.live_account.avatar.image {
            return avatar.child(img(image.clone()).size_full().rounded_full());
        }
        avatar
            .text_size(px(size * 0.42))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.chars().take(1).collect::<String>().to_uppercase())
    }

    pub(crate) fn refresh_sidebar_account(&mut self, cx: &mut Context<Self>) {
        if !self.sidebar_cloud() || !self.services_ready() || self.live_account.pending.is_some() {
            return;
        }
        if self.live_account_signed_in() {
            self.request_account(Action::Refresh, cx);
        } else if self.live_account.failed
            || matches!(
                self.live_account.account(),
                None | Some(Account::Unavailable)
            )
        {
            self.request_account(Action::Profile, cx);
        }
    }

    fn account_menu_header(&self, signed_in: bool, editable: bool, cx: &Context<Self>) -> Div {
        let t = self.theme;
        let name = self.account_name(signed_in);
        let line = if self.demo && signed_in {
            "alex@kettu.sh"
        } else if self.live.is_some() && !self.sidebar_cloud() {
            if self.is_remote_workspace() {
                t.tr("Remote workspace", "远程工作区")
            } else {
                t.tr("Windows · Local", "Windows · 本地")
            }
        } else {
            match self.live_account.account() {
                Some(Account::SignedIn(_)) if self.account_hidden() => ACCOUNT_MASK,
                Some(Account::SignedIn(profile)) => &profile.email,
                Some(Account::SigningIn) => {
                    t.tr("Complete sign-in in your browser", "请在浏览器里完成登录")
                }
                _ => t.tr("Kettu account", "Kettu 账号"),
            }
        };
        let header = row()
            .id("acc-header")
            .w_full()
            .px(px(8.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(ui::menu_item_radius())
            .when(editable, |el| {
                el.role(Role::Button)
                    .aria_label(t.tr("Edit profile", "编辑个人资料"))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .focus_visible(|s| s.bg(t.c("shell-select")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_sidebar_popups(cx);
                        this.request_account(Action::Manage, cx);
                    }))
            })
            .child(self.sidebar_account_avatar(&name, signed_in, 32.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(ui::text_medium(&name))
                            .text_color(t.c("shell-strong"))
                            .child(name),
                    )
                    .child(
                        hint(t, line.to_owned())
                            .truncate()
                            .line_height(px(16. * t.ui_scale())),
                    ),
            );
        entry("acc-header", header)
    }

    fn account_usage_row(
        &self,
        id: &'static str,
        glyph: &'static str,
        label: &'static str,
        amount: Option<Amount>,
        cx: &Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut button = popup_row(id, Some(glyph), label, true, t).on_click(cx.listener(
            move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.leave_settings_host(window, cx);
                this.settings.open_section(SectionId::Account);
                this.navigate(Page::Settings, window, cx);
                this.flash_setting(id, cx);
            },
        ));
        if let Some(Amount { used, limit, level }) = amount {
            let color = if level == LimitLevel::Ok {
                t.c("text-secondary")
            } else {
                level.text_color(t)
            };
            let suffix = limit.map(|n| format!(" / {n}")).unwrap_or_default();
            button = button.aria_label(format!("{label} {used}{suffix}")).child(
                row()
                    .flex_shrink_0()
                    .text_color(color)
                    .child(used)
                    .child(div().text_color(t.c("text-disabled")).child(suffix)),
            );
        } else {
            button = button.child(hint(t, "—".into()));
        }
        entry(id, button)
    }

    pub(crate) fn render_account_menu(&self, signed_in: bool, cx: &Context<Self>) -> Div {
        let t = self.theme;
        let cloud = self.sidebar_cloud();
        let ready = cloud && self.services_ready();
        let pending = self.live_account.pending();
        let idle = ready && pending.is_none();
        let profile = match self.live_account.account() {
            Some(Account::SignedIn(profile)) if cloud => Some(profile),
            _ => None,
        };
        let mut menu = col()
            .w_full()
            .flex_shrink_0()
            .py(px(4.))
            .child(self.account_menu_header(
                signed_in,
                signed_in && idle && !self.account_hidden(),
                cx,
            ));

        if signed_in {
            menu = menu
                .child(div().w_full().h(px(1.)).mb(px(4.)).bg(t.c("border-subtle")))
                .child(self.account_usage_row(
                    "devices",
                    "LaptopPhoneSyncIcon",
                    t.setting("account.devices.name"),
                    profile.and_then(Profile::devices_amount),
                    cx,
                ))
                .child(self.account_usage_row(
                    "storage",
                    "CloudIcon",
                    t.setting("account.storage.name"),
                    profile.and_then(Profile::storage_amount),
                    cx,
                ))
                .child(self.account_usage_row(
                    "points",
                    "Award01Icon",
                    t.setting("account.points.name"),
                    profile.and_then(|p| p.points_amount(t.zh)),
                    cx,
                ));
        } else if cloud
            && let Some(account @ (Account::SigningIn | Account::SignedOut { .. })) =
                self.live_account.account()
        {
            let cancel = matches!(account, Account::SigningIn);
            let (label, action, enabled) = if cancel {
                (
                    t.tr("Cancel signing in", "取消登录"),
                    Action::Cancel,
                    ready && matches!(pending, None | Some(Action::SignIn)),
                )
            } else {
                menu = menu.child(div().px(px(12.)).pb(px(10.)).text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("text-secondary")).child(t.tr(
                        "Sign in for the relay, publishing artifacts to Kettu and problem reports.",
                        "登录后可以用中继、把产物发布到 Kettu、提交问题报告。",
                    )));
                (
                    t.tr("Sign in to Kettu…", "登录 Kettu…"),
                    Action::SignIn,
                    idle,
                )
            };
            menu = menu.child(entry(
                "acc-sign-in",
                row()
                    .id("acc-sign-in")
                    .role(Role::Button)
                    .aria_label(label)
                    .w_full()
                    .h(px(30. * t.ui_scale()))
                    .justify_center()
                    .rounded(ui::menu_item_radius())
                    .bg(t.c("shell-accent-soft"))
                    .text_color(t.c("control-on"))
                    .when(!enabled, |el| el.opacity(0.45))
                    .when(enabled, |el| {
                        el.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .focus_visible(|s| s.bg(t.c("shell-select")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_sidebar_popups(cx);
                                this.request_account(action, cx);
                            }))
                    })
                    .child(label),
            ));
        }
        if cloud && let Some(message) = self.account_request_issue() {
            menu = menu.child(
                div()
                    .px(px(12.))
                    .py(px(4.))
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("settings-warn-ink"))
                    .child(message),
            );
        }
        let action = |id,
                      glyph,
                      label,
                      detail: Option<String>,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            entry(
                id,
                popup_row(id, Some(glyph), label, true, t)
                    .when_some(detail, |el, text| el.child(hint(t, text)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_sidebar_popups(cx);
                        run(this, window, cx);
                        cx.notify();
                    })),
            )
        };
        menu = menu.child(divider(t));
        if self.page_available(Page::Usage) {
            menu = menu.child(action(
                "acc-usage",
                "PieChartIcon",
                t.tr("Usage", "用量"),
                None,
                |this, window, cx| this.navigate(Page::Usage, window, cx),
            ));
        }
        menu = menu
            .child(action(
                "acc-updates",
                "News01Icon",
                t.tr("What’s new", "更新内容"),
                Some(self.sidebar_update_version()),
                Self::open_sidebar_updates,
            ))
            .child(action(
                "acc-shortcuts",
                "KeyboardIcon",
                t.tr("Keyboard shortcuts", "键盘快捷键"),
                Some(self.settings.shortcuts.label("showShortcuts")),
                Self::open_shortcuts,
            ))
            .child(action(
                "acc-docs",
                "Book02Icon",
                t.tr("Docs and help", "文档与帮助"),
                Some("↗".into()),
                |this, _, cx| this.open_sidebar_docs(cx),
            ));
        if signed_in {
            menu = menu.child(divider(t)).child(entry(
                "acc-sign-out",
                popup_row(
                    "acc-sign-out",
                    Some("Logout01Icon"),
                    t.setting("account.signOut"),
                    idle,
                    t,
                )
                .when(idle, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.close_sidebar_popups(cx);
                        this.request_account(Action::SignOut, cx);
                    }))
                }),
            ));
        }
        menu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_account_distinguishes_missing_unlimited_and_zero_values() {
        let mut profile: Profile = serde_json::from_value(serde_json::json!({
            "email":"test@example.invalid", "subscription":"active", "plainText":false,
            "devices":9, "storageBytes":0, "points":0
        }))
        .unwrap();
        assert!(profile.devices_amount().is_none());
        assert!(profile.storage_amount().is_none());
        assert_eq!(profile.points_amount(true).unwrap().used, "0 分");
        assert_eq!(profile.points_amount(false).unwrap().used, "0");
        profile.plan = Some("example".into());
        assert_eq!(
            profile.devices_amount().unwrap(),
            Amount {
                used: "9".into(),
                limit: Some("∞".into()),
                level: LimitLevel::Ok,
            }
        );
        assert!(profile.storage_amount().is_none());
        profile.max_devices = Some(10);
        assert_eq!(profile.devices_amount().unwrap().level, LimitLevel::Bad);
        profile.max_storage_bytes = Some(1024 * 1024 * 1024);
        profile.storage_bytes = Some(768 * 1024 * 1024);
        assert_eq!(
            profile.storage_amount().unwrap(),
            Amount {
                used: "768 MB".into(),
                limit: Some("1 GB".into()),
                level: LimitLevel::Warn,
            }
        );
        assert_eq!(quota(0, Some(0), usage_size).level, LimitLevel::Ok);
        assert_eq!(quota(1, Some(0), usage_size).level, LimitLevel::Bad);
    }
}
