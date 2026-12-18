use gpui::{Context, Div, prelude::*};

use crate::{
    Workbench,
    settings::controls::{
        PillTone, card, first_group_head, group_head, page_header, setting_row, subpage_header,
        switch_btn,
    },
    ui::col,
};

use super::controls::status_row;

pub(super) fn browser(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();

    col()
        .child(page_header(
            t,
            t.tr("Browser", "浏览器"),
            t.tr(
                "External link confirmation and native desktop browser scope.",
                "外链打开确认与原生桌面端浏览器支持说明。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Session browser", "会话浏览器"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(status_row(
            this,
            "browser-engine",
            true,
            t.tr("Built-in & desktop browser bridge", "内置浏览器与桌面浏览器连接"),
            t.tr(
                "The side browser is handled separately outside the native GPUI desktop; web links open in your system browser.",
                "按原生桌面端约定，侧边浏览器另行处理；网页链接将使用系统默认浏览器打开。",
            ),
            PillTone::Neutral,
            t.tr("Handled separately", "另行处理"),
        )))
        .child(group_head(
            t,
            t.tr("Links from agents", "智能体给出的链接"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "browser-privacy",
            state,
            true,
            t.tr(
                "Ask before opening a site for the first time",
                "首次打开站点前先询问",
            ),
            Some(t.tr(
                "Show the full address before opening an external link in your system browser.",
                "在系统浏览器打开外部链接前，先显示完整地址并由你确认。",
            )),
            switch_btn(
                t,
                "sw-live-confirm-links",
                this.settings.browser_confirm_links,
                false,
                cx,
                |this, _, cx| {
                    this.settings.browser_confirm_links = !this.settings.browser_confirm_links;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        )))
}

pub(super) fn cloud_sync(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.load_live_account(cx);
    let t = this.theme;
    let cloud_on = this.settings.use_kettu_cloud;
    let signed_in = this.live_account_signed_in();

    let (sync_desc, sync_badge) = if !cloud_on {
        (
            t.tr(
                "Kettu cloud is turned off in Account. Settings and sessions stay on this computer.",
                "已在「账号」中关闭 Kettu 云服务，设置与会话仅保留在本机。",
            ),
            t.tr("Cloud off", "云服务已关"),
        )
    } else {
        (
            t.tr(
                "End-to-end encrypted cloud sync is not wired in GPUI yet. Nothing is uploaded or synced here.",
                "GPUI 暂未接入端到端云同步服务，此处不会上传或同步任何数据。",
            ),
            t.tr("Not wired", "暂未接入"),
        )
    };

    col()
        .child(subpage_header(
            t,
            "back-from-live-cloud-sync",
            t.tr("Account", "账号"),
            t.tr("Cloud sync", "云同步"),
            t.tr(
                "End-to-end encrypted workspace sync status on this computer.",
                "本机端到端加密云同步状态。",
            ),
            cx,
            |this, _, cx| {
                this.settings.subpage = None;
                this.settings.scroll_epoch += 1;
                cx.notify();
            },
        ))
        .child(
            card(t, true)
                .child(status_row(
                    this,
                    "account-sync",
                    true,
                    t.tr("Cloud sync service", "云同步服务"),
                    sync_desc,
                    PillTone::Neutral,
                    sync_badge,
                ))
                .child(status_row(
                    this,
                    "live-sync-cloud-state",
                    false,
                    t.tr("Kettu cloud", "Kettu 云服务"),
                    t.tr(
                        "Manage cloud access and sign-in on the Account page.",
                        "可在上一级「账号」页面管理云服务开关与登录状态。",
                    ),
                    if cloud_on {
                        PillTone::Accent
                    } else {
                        PillTone::Neutral
                    },
                    if cloud_on {
                        t.tr("On", "已开启")
                    } else {
                        t.tr("Off", "已关闭")
                    },
                ))
                .child(status_row(
                    this,
                    "live-sync-account-state",
                    false,
                    t.tr("Account status", "账号状态"),
                    t.tr(
                        "Reported by the local host account service.",
                        "由本机账号服务实时提供。",
                    ),
                    if signed_in {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if signed_in {
                        t.tr("Signed in", "已登录")
                    } else {
                        t.tr("Not signed in", "未登录")
                    },
                )),
        )
}
