use gpui::{Context, Div, prelude::*};

use crate::{
    Workbench,
    settings::controls::{
        PillTone, card, first_group_head, group_head, page_header, setting_row, switch_btn,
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
            t.tr("How web links open from Kettu.", "链接打开方式与确认提示。"),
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
            t.tr("Built-in & desktop browser", "内置与桌面浏览器"),
            t.tr(
                "The side browser is not included here; web links open in your default system browser.",
                "此处不提供侧边浏览器；网页链接将使用系统默认浏览器打开。",
            ),
            PillTone::Neutral,
            t.tr("Unavailable", "暂不提供"),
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
    this.render_live_cloud_sync(cx)
}
