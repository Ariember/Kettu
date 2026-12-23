//! Modal dialogs for Marketplace Publish: PublishSheet (local/folder/zip/GitHub),
//! PublishConfirm, PublishLive, Profile, EditDetails, ConfirmDelete, ConfirmWithdraw,
//! VersionFiles, and ReportDialog.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, MouseButton, SharedString, Window, div, px};
use serde_json::json;

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, float_shadow, kettu_input, kettu_textarea,
    status_pill, ui_medium,
};
use crate::ui::{Theme, col, icon, row};

use super::views::findings_block;
use super::{
    ActiveDialog, ActiveView, DomainFailure, EditDetailsDialog, LISTING_LINE_MAX, LISTING_NAME_MAX,
    PublishSheetDialog, REPORT_CATEGORIES, REPORT_REASON_MAX, ReportDialog, ReportPluginArgs,
    ReportPluginDialog, SheetTab, VersionFilesView, WirePublishResult, activity_kind_label,
    format_bytes, kind_label, line_chars, report_category_label, valid_handle, valid_one_line,
    visibility_label,
};

fn modal_shell(width: f32, t: Theme) -> Div {
    col()
        .w(px(width))
        .max_w_full()
        .rounded(px(14.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(float_shadow(t))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn failure_banner(fail: &DomainFailure, t: Theme) -> Div {
    let mut box_el = col()
        .gap(px(4.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(t.c("tone-red-fill"))
        .border_1()
        .border_color(t.c("tone-red-edge"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Alert02Icon", 14., t.c("tone-red")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-ink"))
                        .child(fail.message.clone()),
                ),
        );
    for prob in fail.problems.iter().take(5) {
        box_el = box_el.child(div().text_size(px(11.5)).text_color(t.c("tone-red")).child(
            match &prob.path {
                Some(p) => format!("{p}: {}", prob.message),
                None => prob.message.clone(),
            },
        ));
    }
    box_el
}

impl Workbench {
    pub(super) fn render_publish_dialog_card(
        &mut self,
        dialog: ActiveDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        match dialog {
            ActiveDialog::PublishSheet(sheet) => {
                self.render_publish_sheet_dialog(*sheet, window, cx)
            }
            ActiveDialog::Profile {
                original_handle,
                error,
            } => self.render_profile_dialog(original_handle, error, window, cx),
            ActiveDialog::EditDetails(edit) => self.render_edit_details_dialog(*edit, window, cx),
            ActiveDialog::ConfirmDelete {
                listing_id,
                listing_name,
            } => self.render_confirm_delete_dialog(listing_id, listing_name, cx),
            ActiveDialog::ConfirmWithdraw {
                listing_id,
                listing_name,
                version,
                current,
            } => {
                self.render_confirm_withdraw_dialog(listing_id, listing_name, version, current, cx)
            }
            ActiveDialog::VersionFiles(view) => self.render_version_files_dialog(*view, cx),
            ActiveDialog::PublishConfirm { error } => {
                self.render_publish_confirm_dialog(error.map(|e| *e), window, cx)
            }
            ActiveDialog::PublishLive(result) => self.render_publish_live_dialog(*result, cx),
            ActiveDialog::Report(rep) => self.render_report_dialog(*rep, window, cx),
            ActiveDialog::ReportPlugin(rp) => self.render_report_plugin_dialog(*rp, window, cx),
        }
    }

    fn dialog_header(
        &self,
        title: String,
        subtitle: Option<String>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .justify_between()
            .items_start()
            .gap(px(10.))
            .px(px(18.))
            .py(px(14.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .when_some(subtitle, |el, sub| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(sub),
                        )
                    }),
            )
            .child(
                button_base(
                    "pub-dlg-close",
                    "",
                    Some("Cancel01Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.publish.dialog = None;
                        cx.notify();
                    }))
                }),
            )
    }

    // ------------------------------------------------------------------
    // 1. Publish Sheet (Local / Folder / ZIP / GitHub)
    // ------------------------------------------------------------------

    fn render_publish_sheet_dialog(
        &mut self,
        sheet: PublishSheetDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let PublishSheetDialog {
            tab,
            error,
            github_candidates,
        } = sheet;
        let t = self.theme;
        let busy = self.live_market.publish.is_checking();
        let gh_input = self.publish_github_url_input(window, cx);
        let path_input = self.publish_local_path_input(window, cx);
        let local_candidates = self
            .live_market
            .publish
            .overview
            .as_ref()
            .map(|o| o.local_candidates.clone())
            .unwrap_or_default();

        let mut body = col().p(px(18.)).gap(px(14.)).child(
            row()
                .gap(px(6.))
                .child(
                    button_base(
                        "pub-sheet-tab-here",
                        t.tr("On this computer", "本机项目"),
                        Some("Folder01Icon"),
                        if tab == SheetTab::Here {
                            BtnVariant::Secondary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ActiveDialog::PublishSheet(sheet)) =
                            this.live_market.publish.dialog.as_mut()
                        {
                            sheet.tab = SheetTab::Here;
                            sheet.error = None;
                            cx.notify();
                        }
                    })),
                )
                .child(
                    button_base(
                        "pub-sheet-tab-gh",
                        t.tr("GitHub repository", "GitHub 仓库"),
                        Some("GithubIcon"),
                        if tab == SheetTab::Github {
                            BtnVariant::Secondary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ActiveDialog::PublishSheet(sheet)) =
                            this.live_market.publish.dialog.as_mut()
                        {
                            sheet.tab = SheetTab::Github;
                            sheet.error = None;
                            cx.notify();
                        }
                    })),
                ),
        );

        if tab == SheetTab::Here {
            if !local_candidates.is_empty() {
                let mut list = col().gap(px(6.));
                for (idx, item) in local_candidates.iter().take(6).enumerate() {
                    let key = item.key.clone();
                    let pill = item
                        .listed_id
                        .is_some()
                        .then(|| t.tr("New version", "新版本"));
                    list = list.child(
                        row()
                            .id(SharedString::from(format!("pub-sheet-local-{idx}")))
                            .justify_between()
                            .gap(px(10.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(9.))
                            .bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_publish_check_local(key.clone(), cx);
                            }))
                            .child(
                                col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .truncate()
                                            .child(item.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .truncate()
                                            .child({
                                                let mut bits = vec![
                                                    kind_label(&item.kind, t).to_owned(),
                                                    item.label.clone(),
                                                ];
                                                if let Some(vis) = &item.listed_visibility {
                                                    bits.push(visibility_label(vis, t).to_owned());
                                                }
                                                if let Some(ver) = &item.listed_version {
                                                    bits.push(format!("v{ver}"));
                                                }
                                                bits.join(" · ")
                                            }),
                                    ),
                            )
                            .when_some(pill, |el, p| el.child(status_pill(t, p, PillTone::Info))),
                    );
                }
                body = body.child(
                    col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Found on this computer", "本机已发现的可发布项")),
                        )
                        .child(list),
                );
            }

            let path_val = path_input.read(cx).value().trim().to_owned();
            let path_for_submit = path_val.clone();
            body = body
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            button_base(
                                "pub-sheet-pick-folder",
                                t.tr("Choose folder…", "选择文件夹…"),
                                Some("Folder01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    this.pick_local_publish_target(true, cx);
                                }))
                            }),
                        )
                        .child(
                            button_base(
                                "pub-sheet-pick-zip",
                                t.tr("Choose .zip archive…", "选择 .zip 压缩包…"),
                                Some("File01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    this.pick_local_publish_target(false, cx);
                                }))
                            }),
                        ),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .child(kettu_input(&path_input, None, true, 34., t)),
                        )
                        .child(
                            button_base(
                                "pub-sheet-check-path",
                                if busy {
                                    t.tr("Checking…", "检查中…")
                                } else {
                                    t.tr("Check", "检查")
                                },
                                None,
                                BtnVariant::Primary,
                                BtnSize::Md,
                                t,
                            )
                            .when(
                                !busy && !path_val.is_empty(),
                                |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_publish_check_path(
                                            path_for_submit.clone(),
                                            cx,
                                        );
                                    }))
                                },
                            ),
                        ),
                );
        } else {
            let url_val = gh_input.read(cx).value().trim().to_owned();
            let url_for_fetch = url_val.clone();
            body = body.child(
                row()
                    .gap(px(8.))
                    .child(div().flex_1().child(kettu_input(
                        &gh_input,
                        Some("GithubIcon"),
                        true,
                        34.,
                        t,
                    )))
                    .child(
                        button_base(
                            "pub-sheet-fetch-gh",
                            if busy {
                                t.tr("Fetching…", "读取中…")
                            } else {
                                t.tr("Fetch", "检查仓库")
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy && !url_val.is_empty(), |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_publish_check_github(
                                    url_for_fetch.clone(),
                                    None,
                                    None,
                                    None,
                                    cx,
                                );
                            }))
                        }),
                    ),
            );

            if let Some(cands) = github_candidates {
                let mut list = col().gap(px(6.));
                for (idx, item) in cands.items.iter().enumerate() {
                    let url = cands.url.clone();
                    let sub = item.subpath.clone();
                    let commit = cands.commit.clone();
                    let follow = cands.follow.clone();
                    list = list.child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                col()
                                    .min_w_0()
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(ui_medium(t))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(item.name.clone()),
                                            )
                                            .child(status_pill(
                                                t,
                                                kind_label(&item.kind, t),
                                                PillTone::Neutral,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .child(item.subpath.clone()),
                                    ),
                            )
                            .child(
                                button_base(
                                    SharedString::from(format!("pub-gh-cand-{idx}")),
                                    t.tr("Review", "检查"),
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!busy, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_publish_check_github(
                                            url.clone(),
                                            Some(sub.clone()),
                                            commit.clone(),
                                            follow.clone(),
                                            cx,
                                        );
                                    }))
                                }),
                            ),
                    );
                }
                body = body.child(
                    col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-muted"))
                                .child(format!("{} ({})", cands.source, cands.items.len())),
                        )
                        .child(list),
                );
            }
        }

        if let Some(fail) = error {
            body = body.child(failure_banner(&fail, t));
        }

        modal_shell(540., t)
            .child(self.dialog_header(
                t.tr("Publish to Marketplace", "发布到 Kettu 市场").to_owned(),
                Some(
                    t.tr(
                        "Pick a folder, .zip archive, or public GitHub repository to check before publishing.",
                        "选择本机目录、.zip 压缩包或公开 GitHub 仓库，先检查再确认发布。",
                    )
                    .to_owned(),
                ),
                busy,
                cx,
            ))
            .child(body)
    }

    // ------------------------------------------------------------------
    // 2. Publish Confirmation Panel (upstream PublishPanel)
    // ------------------------------------------------------------------

    fn render_publish_confirm_dialog(
        &mut self,
        error: Option<DomainFailure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.publish.is_submitting();
        let Some(review) = self.live_market.publish.review.clone() else {
            return modal_shell(420., t);
        };
        let Some(ask) = &review.flow.ask else {
            return modal_shell(420., t);
        };
        let is_first = ask.listing_id.is_none();
        let needs_handle = self
            .live_market
            .publish
            .overview
            .as_ref()
            .and_then(|o| o.publisher.as_ref())
            .is_none();
        let handle_in = self.publish_handle_input(window, cx);
        let handle_val = handle_in.read(cx).value().trim().to_ascii_lowercase();
        let handle_ok = !needs_handle || valid_handle(&handle_val);

        let mut body = col().p(px(18.)).gap(px(14.));

        if is_first {
            let options = [
                (
                    "public",
                    "Globe02Icon",
                    t.tr("Everyone", "所有人可见"),
                    t.tr("Listed in Marketplace directory", "公开展示在市场目录中"),
                ),
                (
                    "link",
                    "Link01Icon",
                    t.tr("Anyone with the link", "持有链接的人"),
                    t.tr(
                        "Reachable by link, hidden from search",
                        "凭链接访问，不出现在搜索中",
                    ),
                ),
                (
                    "private",
                    "Shield01Icon",
                    t.tr("Only me", "仅自己可见"),
                    t.tr("Synced only on your computers", "仅同步到你自己的电脑"),
                ),
            ];
            let mut vis_list = col().gap(px(6.));
            for (val, ic, label, desc) in options {
                let selected = review.visibility == val;
                let next_vis = val.to_owned();
                vis_list = vis_list.child(
                    row()
                        .id(SharedString::from(format!("pub-conf-vis-{val}")))
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .rounded(px(9.))
                        .bg(if selected {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if selected {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(r) = this.live_market.publish.review.as_mut() {
                                r.visibility = next_vis.clone();
                                cx.notify();
                            }
                        }))
                        .child(icon(
                            ic,
                            15.,
                            if selected {
                                t.c("control-on")
                            } else {
                                t.c("shell-ink")
                            },
                        ))
                        .child(
                            col()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-ink"))
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(desc),
                                ),
                        ),
                );
            }
            body = body.child(
                col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Who can find it", "谁可以看到")),
                    )
                    .child(vis_list),
            );
        }

        if needs_handle {
            body = body.child(
                col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-muted"))
                            .child(
                                t.tr("Publisher handle (set once)", "发布者名称（首次发布设置）"),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-faint"))
                                    .child("@"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child(kettu_input(&handle_in, None, false, 34., t)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if handle_ok {
                                t.c("shell-faint")
                            } else {
                                t.c("tone-red")
                            })
                            .child(t.tr(
                                "Lowercase letters, digits, and hyphens (2–32 characters).",
                                "使用小写字母、数字和连字符（最多 32 个字符）。",
                            )),
                    ),
            );
        }

        body = body.child(
            row()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon("InformationCircleIcon", 14., t.c("shell-faint")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(if review.visibility == "private" {
                            t.tr(
                                "Private packages go live for your computers once safety checks pass.",
                                "仅自己可见的包在通过安全扫描后立即同步到你的设备。",
                            )
                        } else {
                            t.tr(
                                "Nothing is uploaded until you click Publish. Public script plugins may be held for manual review.",
                                "点击「确认发布」前不会上传任何文件。含脚本的公开插件可能会进入人工审核。",
                            )
                        }),
                ),
        );

        if let Some(fail) = error {
            let mut banner = failure_banner(&fail, t);
            let mut need_actions = row().gap(px(6.)).flex_wrap().pt(px(4.));
            let mut has_action = false;
            if let Some(url) = fail.install_url.clone() {
                has_action = true;
                need_actions = need_actions.child(
                    button_base(
                        "pub-conf-need-install",
                        t.tr("Install GitHub App", "安装 GitHub App"),
                        Some("GithubIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.open_url(&url);
                    })),
                );
            }
            if let Some(existing_id) = fail.existing_listing.clone() {
                has_action = true;
                need_actions = need_actions.child(
                    button_base(
                        "pub-conf-need-open",
                        t.tr("Open listing", "打开已有条目"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_market.publish.dialog = None;
                        this.live_market.publish.review = None;
                        this.open_market_publish_listing(existing_id.clone(), window, cx);
                    })),
                );
            }
            if let Some(claim) = fail.claim.clone() {
                has_action = true;
                let claim_id = claim.listing.clone();
                let label = if t.zh {
                    format!("认领 @{}/{}", claim.handle, claim.slug)
                } else {
                    format!("Claim @{}/{}", claim.handle, claim.slug)
                };
                need_actions = need_actions.child(
                    button_base(
                        "pub-conf-need-claim",
                        label,
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_publish_claim_listing(claim_id.clone(), cx);
                    })),
                );
            }
            if has_action {
                banner = banner.child(need_actions);
            }
            body = body.child(banner);
        }

        let footer = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                button_base(
                    "pub-conf-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Md,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.publish.dialog = None;
                        cx.notify();
                    }))
                }),
            )
            .child(
                button_base(
                    "pub-conf-submit",
                    if busy {
                        t.tr("Publishing…", "发布中…")
                    } else if is_first {
                        t.tr("Publish", "确认发布")
                    } else {
                        t.tr("Publish version", "确认发布版本")
                    },
                    Some("Upload01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .when(!busy && handle_ok, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.request_publish_submit(window, cx);
                    }))
                }),
            );

        modal_shell(480., t)
            .child(self.dialog_header(
                if t.zh {
                    format!("发布「{}」", ask.name)
                } else {
                    format!("Publish {}", ask.name)
                },
                Some(format!(
                    "v{} · {} · {}",
                    ask.version.as_deref().unwrap_or("1.0.0"),
                    kind_label(&ask.kind, t),
                    format_bytes(ask.bytes)
                )),
                busy,
                cx,
            ))
            .child(body)
            .child(footer)
    }

    // ------------------------------------------------------------------
    // 3. Post-Publish Live / Held Dialog
    // ------------------------------------------------------------------

    fn render_publish_live_dialog(&self, result: WirePublishResult, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let held = result.held.is_some();
        let findings = result
            .held
            .as_deref()
            .and_then(|hv| result.listing.versions.iter().find(|v| v.version == hv))
            .map(|v| v.findings.clone())
            .unwrap_or_default();
        let listing_id = result.listing.id.clone();

        let mut body = col().p(px(20.)).gap(px(12.)).child(
            row()
                .gap(px(10.))
                .child(icon(
                    if held { "Clock01Icon" } else { "Tick02Icon" },
                    20.,
                    if held {
                        t.c("tone-amber")
                    } else {
                        t.c("success")
                    },
                ))
                .child(
                    col()
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(if held {
                                    if t.zh {
                                        format!("「{}」已提交审核", result.listing.name)
                                    } else {
                                        format!("{} is in review", result.listing.name)
                                    }
                                } else if t.zh {
                                    format!("「{}」已发布", result.listing.name)
                                } else {
                                    format!("{} is live", result.listing.name)
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(if held {
                                    if t.zh {
                                        format!(
                                            "版本 v{} 已保存，将在人工审核通过后上架。",
                                            result.version
                                        )
                                    } else {
                                        format!(
                                            "Version v{} is stored and will go live after review.",
                                            result.version
                                        )
                                    }
                                } else if result.listing.visibility == "private" {
                                    if t.zh {
                                        format!("版本 v{} 仅对你自己的设备可见。", result.version)
                                    } else {
                                        format!(
                                            "Version v{} is available privately on your computers.",
                                            result.version
                                        )
                                    }
                                } else if t.zh {
                                    format!("版本 v{} 已成功上线。", result.version)
                                } else {
                                    format!("Version v{} is now live.", result.version)
                                }),
                        ),
                ),
        );

        if held {
            if let Some(reason) = &result.hold_reason {
                body = body.child(status_pill(t, reason.clone(), PillTone::Warn));
            }
            if !findings.is_empty() {
                body = body.child(findings_block(&findings, t));
            }
        }

        if let Some(url) = result.share_url.clone() {
            let copy_url = url.clone();
            body = body.child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .truncate()
                            .child(url),
                    )
                    .child(
                        button_base(
                            "pub-live-copy",
                            t.tr("Copy", "复制"),
                            Some("Copy01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_share_link(&copy_url, cx);
                        })),
                    ),
            );
        }

        let footer = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                button_base(
                    "pub-live-done",
                    t.tr("Done", "完成"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Md,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.publish.dialog = None;
                    this.live_market.publish.review = None;
                    this.live_market.publish.view = ActiveView::List;
                    cx.notify();
                })),
            )
            .child(
                button_base(
                    "pub-live-view",
                    t.tr("View listing", "查看条目"),
                    None,
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.live_market.publish.dialog = None;
                    this.live_market.publish.review = None;
                    this.open_market_publish_listing(listing_id.clone(), window, cx);
                })),
            );

        modal_shell(460., t).child(body).child(footer)
    }

    // ------------------------------------------------------------------
    // 4. Publisher Profile Dialog
    // ------------------------------------------------------------------

    fn render_profile_dialog(
        &mut self,
        original_handle: String,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let handle_in = self.publish_handle_input(window, cx);
        let cur = handle_in.read(cx).value().trim().to_ascii_lowercase();
        let valid = valid_handle(&cur);
        let save_handle = cur.clone();

        modal_shell(430., t)
            .child(
                self.dialog_header(
                    t.tr("Publisher profile", "发布者设置").to_owned(),
                    Some(
                        t.tr(
                            "Your publisher handle appears on every listing you publish.",
                            "发布者名称会显示在你发布的每一个条目上。",
                        )
                        .to_owned(),
                    ),
                    busy,
                    cx,
                ),
            )
            .child(
                col()
                    .p(px(18.))
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-faint"))
                                    .child("@"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child(kettu_input(&handle_in, None, false, 34., t)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if error.is_some() || (!cur.is_empty() && !valid) {
                                t.c("tone-red")
                            } else {
                                t.c("shell-faint")
                            })
                            .child(error.unwrap_or_else(|| {
                                t.tr(
                                    "Use lowercase letters, digits, and hyphens (up to 32 chars).",
                                    "仅限小写字母、数字和连字符（最多 32 个字符）。",
                                )
                                .to_owned()
                            })),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-prof-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-prof-save",
                            t.tr("Save", "保存"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy && valid, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                if save_handle == original_handle {
                                    this.live_market.publish.dialog = None;
                                    cx.notify();
                                    return;
                                }
                                this.request_publish_set_publisher(save_handle.clone(), cx);
                            }))
                        }),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 5. Edit Listing Details Dialog
    // ------------------------------------------------------------------

    fn render_edit_details_dialog(
        &mut self,
        edit: EditDetailsDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let EditDetailsDialog {
            listing_id,
            listing_name,
            original_description,
            original_about,
            original_visibility,
            visibility,
            error,
        } = edit;
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let name_in = self.publish_name_input(window, cx);
        let desc_in = self.publish_desc_input(window, cx);
        let about_in = self.publish_about_input(window, cx);

        let cur_name = name_in.read(cx).value().to_string();
        let cur_desc = desc_in.read(cx).value().to_string();
        let cur_about = about_in.read(cx).value().to_string();

        let name_ok = valid_one_line(&cur_name, None, LISTING_NAME_MAX);
        let desc_ok = valid_one_line(&cur_desc, Some(&original_description), LISTING_LINE_MAX);

        let mut vis_options = vec!["public", "link", "private"];
        if original_visibility == "unlisted" {
            vis_options.push("unlisted");
        }
        let mut vis_row = row().gap(px(6.)).flex_wrap();
        for opt in vis_options {
            let selected = visibility == opt;
            let opt_owned = opt.to_owned();
            vis_row = vis_row.child(
                button_base(
                    SharedString::from(format!("pub-edit-vis-{opt}")),
                    visibility_label(opt, t),
                    None,
                    if selected {
                        BtnVariant::Primary
                    } else {
                        BtnVariant::Secondary
                    },
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ActiveDialog::EditDetails(edit)) =
                        this.live_market.publish.dialog.as_mut()
                    {
                        edit.visibility = opt_owned.clone();
                        cx.notify();
                    }
                })),
            );
        }

        let save_id = listing_id.clone();
        let save_vis = visibility.clone();
        let orig_name_cmp = listing_name.clone();
        let orig_desc_cmp = original_description.clone();
        let orig_about_cmp = original_about;
        let orig_vis_cmp = original_visibility.clone();
        let orig_vis_hint = original_visibility == "private" && visibility == "public";

        modal_shell(500., t)
            .child(self.dialog_header(
                if t.zh {
                    format!("编辑「{listing_name}」")
                } else {
                    format!("Edit {listing_name}")
                },
                Some(
                    t.tr(
                        "Update listing details and visibility. Files change only with a new version.",
                        "修改条目信息与可见范围；文件改动需通过发布新版本更新。",
                    )
                    .to_owned(),
                ),
                busy,
                cx,
            ))
            .child(
                col()
                    .p(px(18.))
                    .gap(px(12.))
                    .child(
                        col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Name", "名称")),
                            )
                            .child(kettu_input(&name_in, None, false, 34., t)),
                    )
                    .child(
                        col()
                            .gap(px(4.))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr("One-line description", "一句话简介")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(if desc_ok {
                                                t.c("shell-faint")
                                            } else {
                                                t.c("tone-red")
                                            })
                                            .child(format!(
                                                "{} / {LISTING_LINE_MAX}",
                                                line_chars(cur_desc.trim())
                                            )),
                                    ),
                            )
                            .child(kettu_input(&desc_in, None, false, 34., t)),
                    )
                    .child(
                        col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("About", "详细介绍")),
                            )
                            .child(kettu_textarea(&about_in, 96., false, t)),
                    )
                    .child(
                        col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Visible to", "可见范围")),
                            )
                            .child(vis_row)
                            .when(orig_vis_hint, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("tone-amber"))
                                        .child(t.tr(
                                            "Making a private listing public may submit it for review.",
                                            "将私有条目改为公开可能会触发安全审核。",
                                        )),
                                )
                            }),
                    )
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("tone-red"))
                                .child(err),
                        )
                    }),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-edit-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-edit-save",
                            t.tr("Save changes", "保存修改"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy && name_ok && desc_ok, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                // Matches upstream DetailsForm: send ONLY changed fields so
                                // GitHub-following listings do not accidentally pin untouched fields,
                                // and close immediately when nothing changed.
                                let mut payload = serde_json::Map::new();
                                payload.insert(
                                    "action".to_owned(),
                                    json!("publish.updateListing"),
                                );
                                payload.insert("listingId".to_owned(), json!(save_id));
                                let mut changed = false;
                                if cur_name.trim() != orig_name_cmp {
                                    payload.insert("name".to_owned(), json!(cur_name.trim()));
                                    changed = true;
                                }
                                if cur_desc.trim() != orig_desc_cmp {
                                    payload.insert(
                                        "description".to_owned(),
                                        json!(cur_desc.trim()),
                                    );
                                    changed = true;
                                }
                                if cur_about != orig_about_cmp {
                                    payload.insert("about".to_owned(), json!(cur_about));
                                    changed = true;
                                }
                                if save_vis != orig_vis_cmp {
                                    payload.insert("visibility".to_owned(), json!(save_vis));
                                    changed = true;
                                }
                                if !changed {
                                    this.live_market.publish.dialog = None;
                                    cx.notify();
                                    return;
                                }
                                this.request_publish_update_listing(
                                    save_id.clone(),
                                    serde_json::Value::Object(payload),
                                    true,
                                    false,
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 6. Confirm Delete Listing Dialog
    // ------------------------------------------------------------------

    fn render_confirm_delete_dialog(
        &self,
        listing_id: String,
        listing_name: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let del_id = listing_id.clone();
        let del_name = listing_name.clone();

        modal_shell(420., t)
            .child(self.dialog_header(
                if t.zh {
                    format!("删除「{listing_name}」？")
                } else {
                    format!("Delete \"{listing_name}\"?")
                },
                None,
                busy,
                cx,
            ))
            .child(
                div()
                    .p(px(18.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This permanently deletes the listing, all uploaded versions, and frees cloud storage. This cannot be undone.",
                        "此操作将永久删除该条目及全部已上传版本并释放云端存储空间，且无法撤销。",
                    )),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-del-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-del-confirm",
                            t.tr("Delete", "确认删除"),
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_publish_delete(del_id.clone(), del_name.clone(), cx);
                            }))
                        }),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 7. Confirm Withdraw Version Dialog
    // ------------------------------------------------------------------

    fn render_confirm_withdraw_dialog(
        &self,
        listing_id: String,
        listing_name: String,
        version: String,
        current: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let wid = listing_id.clone();
        let wver = version.clone();
        let body_text = if t.zh {
            match current {
                Some(c) if c == version => {
                    format!("撤回当前线上版本 v{version} 后，新用户将改为安装上一可用版本。")
                }
                _ => format!("撤回版本 v{version} 后，该版本将不再可安装或继续审核。"),
            }
        } else {
            match current {
                Some(c) if c == version => {
                    format!(
                        "Withdrawing current version v{version} rolls installs back to the previous live version."
                    )
                }
                _ => format!("Withdrawing v{version} removes it from installs and pending review."),
            }
        };

        modal_shell(420., t)
            .child(self.dialog_header(
                if t.zh {
                    format!("撤回「{listing_name}」v{version}？")
                } else {
                    format!("Withdraw {listing_name} v{version}?")
                },
                None,
                busy,
                cx,
            ))
            .child(
                div()
                    .p(px(18.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(body_text),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-wd-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-wd-confirm",
                            t.tr("Withdraw version", "确认撤回"),
                            None,
                            BtnVariant::Danger,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_publish_withdraw(wid.clone(), wver.clone(), cx);
                            }))
                        }),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 8. Version Files Dialog
    // ------------------------------------------------------------------

    fn render_version_files_dialog(&self, view: VersionFilesView, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut body = col().p(px(18.)).gap(px(10.)).max_h(px(380.));
        if view.loading {
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading version files…", "正在读取版本文件列表…")),
            );
        } else if let Some(err) = view.error {
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(err),
            );
        } else {
            if view.files.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("No files attached to this version.", "该版本未包含文件。")),
                );
            } else {
                let mut list = col().gap(px(4.));
                for file in view.files.iter().take(80) {
                    list = list.child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-ink"))
                                    .truncate()
                                    .child(file.path.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(format_bytes(file.size)),
                            ),
                    );
                }
                body = body.child(list);
            }
            if let Some(srv) = view.server_json {
                body = body.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-code-block"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(t.c("shell-row"))
                        .child(srv),
                );
            }
        }

        modal_shell(500., t)
            .child(
                self.dialog_header(
                    format!("{} · v{}", view.listing_name, view.version),
                    Some(
                        t.tr(
                            "Uploaded files for this version.",
                            "该版本已上传的文件清单。",
                        )
                        .to_owned(),
                    ),
                    false,
                    cx,
                ),
            )
            .child(body)
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-vfiles-close",
                            t.tr("Close", "关闭"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.publish.dialog = None;
                            cx.notify();
                        })),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 9. Report Listing Dialog (upstream ReportDialog)
    // ------------------------------------------------------------------

    fn render_report_dialog(
        &mut self,
        report: ReportDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let ReportDialog {
            listing_id,
            listing_name,
            category,
            error,
        } = report;
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let signed_out = self
            .live_market
            .publish
            .overview
            .as_ref()
            .is_some_and(|o| !o.cloud_enabled || o.account.is_none())
            && !self.live_account_signed_in();
        let report_in = self.publish_report_input(window, cx);
        let msg = report_in.read(cx).value().trim().to_owned();
        let ready = !signed_out
            && category.is_some()
            && !msg.is_empty()
            && line_chars(&msg) <= REPORT_REASON_MAX;

        let mut cats = col().gap(px(6.));
        for cat in REPORT_CATEGORIES {
            let selected = category.as_deref() == Some(cat);
            let cat_owned = cat.to_owned();
            cats = cats.child(
                row()
                    .id(SharedString::from(format!("pub-report-cat-{cat}")))
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(if selected {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if selected {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ActiveDialog::Report(rep)) =
                            this.live_market.publish.dialog.as_mut()
                        {
                            rep.category = Some(cat_owned.clone());
                            cx.notify();
                        }
                    }))
                    .child(icon(
                        if selected {
                            "Tick02Icon"
                        } else {
                            "InformationCircleIcon"
                        },
                        13.,
                        if selected {
                            t.c("control-on")
                        } else {
                            t.c("shell-faint")
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(report_category_label(cat, t)),
                    ),
            );
        }

        let send_id = listing_id.clone();
        let send_name = listing_name.clone();
        let send_cat = category.clone();
        let send_msg = msg.clone();

        modal_shell(480., t)
            .child(
                self.dialog_header(
                    if t.zh {
                        format!("举报「{listing_name}」")
                    } else {
                        format!("Report \"{listing_name}\"")
                    },
                    Some(
                        t.tr(
                            "Tell the Kettu Marketplace team what is wrong with this listing.",
                            "向 Kettu 市场团队反馈该条目的问题或安全风险。",
                        )
                        .to_owned(),
                    ),
                    busy,
                    cx,
                ),
            )
            .child(
                col()
                    .p(px(18.))
                    .gap(px(12.))
                    .when(signed_out, |el| {
                        el.child(
                            row()
                                .justify_between()
                                .gap(px(8.))
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(t.c("tone-amber-fill"))
                                .border_1()
                                .border_color(t.c("tone-amber-edge"))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(t.tr(
                                            "Sign in to submit a report.",
                                            "请先登录后再提交举报。",
                                        )),
                                )
                                .child(
                                    button_base(
                                        "pub-report-signin",
                                        t.tr("Sign in", "登录"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.sign_in_for_publishing(cx);
                                        },
                                    )),
                                ),
                        )
                    })
                    .child(
                        col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Reason", "举报类别")),
                            )
                            .child(cats),
                    )
                    .child(
                        col()
                            .gap(px(4.))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr("Details", "补充说明")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .child(format!(
                                                "{} / {REPORT_REASON_MAX}",
                                                line_chars(&msg)
                                            )),
                                    ),
                            )
                            .child(kettu_textarea(&report_in, 84., false, t)),
                    )
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("tone-red"))
                                .child(err),
                        )
                    }),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-report-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-report-send",
                            if busy {
                                t.tr("Sending…", "提交中…")
                            } else {
                                t.tr("Send report", "提交举报")
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy && ready, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(cat) = send_cat.clone() {
                                    this.request_publish_report(
                                        send_id.clone(),
                                        send_name.clone(),
                                        cat,
                                        send_msg.clone(),
                                        cx,
                                    );
                                }
                            }))
                        }),
                    ),
            )
    }

    // ------------------------------------------------------------------
    // 10. Report Installed Plugin Dialog (with redacted activity preview)
    // ------------------------------------------------------------------

    fn render_report_plugin_dialog(
        &mut self,
        report: ReportPluginDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let ReportPluginDialog {
            plugin_id,
            plugin_name,
            loading,
            info,
            attach_activity,
            category,
            error,
        } = report;
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let signed_out = self
            .live_market
            .publish
            .overview
            .as_ref()
            .is_some_and(|o| !o.cloud_enabled || o.account.is_none())
            && !self.live_account_signed_in();
        let report_in = self.publish_report_input(window, cx);
        let msg = report_in.read(cx).value().trim().to_owned();
        let display_name = info
            .as_ref()
            .map(|i| i.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| plugin_name.clone());
        let ready = !signed_out
            && !loading
            && info.is_some()
            && category.is_some()
            && !msg.is_empty()
            && line_chars(&msg) <= REPORT_REASON_MAX;

        let mut cats = col().gap(px(6.));
        for cat in REPORT_CATEGORIES {
            let selected = category.as_deref() == Some(cat);
            let cat_owned = cat.to_owned();
            cats = cats.child(
                row()
                    .id(SharedString::from(format!("pub-report-plugin-cat-{cat}")))
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(if selected {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if selected {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ActiveDialog::ReportPlugin(rp)) =
                            this.live_market.publish.dialog.as_mut()
                        {
                            rp.category = Some(cat_owned.clone());
                            cx.notify();
                        }
                    }))
                    .child(icon(
                        if selected {
                            "Tick02Icon"
                        } else {
                            "InformationCircleIcon"
                        },
                        13.,
                        if selected {
                            t.c("control-on")
                        } else {
                            t.c("shell-faint")
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(report_category_label(cat, t)),
                    ),
            );
        }

        let activity_list = info
            .as_ref()
            .map(|i| i.activity.clone())
            .unwrap_or_default();
        let has_activity = !activity_list.is_empty();
        let show_also_sent = info
            .as_ref()
            .is_some_and(|i| attach_activity || i.source_kind != "kettu");

        let mut also_sent_box = col()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"));

        if let Some(ref pinfo) = info
            && pinfo.source_kind != "kettu"
        {
            let name_ver = match &pinfo.version {
                Some(v) if !v.is_empty() => format!("{} v{v}", pinfo.name),
                _ => pinfo.name.clone(),
            };
            let source_text = pinfo
                .repository
                .clone()
                .unwrap_or_else(|| t.tr("Local folder", "本地文件夹").to_owned());
            also_sent_box = also_sent_box
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("Plugin", "插件")),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-ink"))
                                .child(name_ver),
                        ),
                )
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("Source", "来源")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.c("shell-ink"))
                                .truncate()
                                .child(source_text),
                        ),
                );
            if let Some(fp) = &pinfo.fingerprint {
                also_sent_box = also_sent_box.child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("Fingerprint", "包指纹")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(t.c("shell-muted"))
                                .truncate()
                                .child(fp.clone()),
                        ),
                );
            }
        }

        if attach_activity && has_activity {
            let mut rows_col = col().gap(px(4.)).pt(px(4.));
            for entry in activity_list.iter().take(12) {
                let target = match entry.target.as_deref() {
                    Some("*") => t.tr("Others", "其他目标").to_owned(),
                    Some(val) if !val.is_empty() => val.to_owned(),
                    _ => String::new(),
                };
                let label = if target.is_empty() {
                    activity_kind_label(&entry.kind, t).to_owned()
                } else {
                    format!("{} · {target}", activity_kind_label(&entry.kind, t))
                };
                let mut metrics = vec![format!("×{}", entry.count)];
                if let Some(sent) = entry.sent {
                    metrics.push(format!("↑{}", format_bytes(sent)));
                }
                if let Some(recv) = entry.received {
                    metrics.push(format!("↓{}", format_bytes(recv)));
                }
                if let Some(tok) = entry.tokens {
                    metrics.push(format!("{tok} tok"));
                }
                rows_col = rows_col.child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.c("shell-row"))
                                .truncate()
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(t.c("shell-faint"))
                                .child(metrics.join(" · ")),
                        ),
                );
            }
            if activity_list.len() > 12 {
                rows_col = rows_col.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("shell-faint"))
                        .child(if t.zh {
                            format!("另有 {} 条已脱敏记录将一并发送", activity_list.len() - 12)
                        } else {
                            format!(
                                "+{} more redacted entries included",
                                activity_list.len() - 12
                            )
                        }),
                );
            }
            also_sent_box = also_sent_box.child(rows_col);
        }

        let send_pid = plugin_id;
        let send_name = display_name.clone();
        let send_cat = category;
        let send_msg = msg.clone();
        let send_attach = attach_activity;
        let send_activity = activity_list.clone();

        modal_shell(510., t)
            .child(
                self.dialog_header(
                    if t.zh {
                        format!("举报插件「{display_name}」")
                    } else {
                        format!("Report plugin \"{display_name}\"")
                    },
                    Some(
                        t.tr(
                            "Tell the Kettu Marketplace team what is wrong with this plugin.",
                            "向 Kettu 市场团队反馈该插件的问题或安全风险。",
                        )
                        .to_owned(),
                    ),
                    busy,
                    cx,
                ),
            )
            .child(
                col()
                    .p(px(18.))
                    .gap(px(12.))
                    .when(signed_out, |el| {
                        el.child(
                            row()
                                .justify_between()
                                .gap(px(8.))
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(t.c("tone-amber-fill"))
                                .border_1()
                                .border_color(t.c("tone-amber-edge"))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(t.tr(
                                            "Sign in to submit a report.",
                                            "请先登录后再提交举报。",
                                        )),
                                )
                                .child(
                                    button_base(
                                        "pub-report-plugin-signin",
                                        t.tr("Sign in", "登录"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sign_in_for_publishing(cx);
                                    })),
                                ),
                        )
                    })
                    .child(
                        col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Reason", "举报类别")),
                            )
                            .child(cats),
                    )
                    .child(
                        col()
                            .gap(px(4.))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr("Details", "补充说明")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .child(format!(
                                                "{} / {REPORT_REASON_MAX}",
                                                line_chars(&msg)
                                            )),
                                    ),
                            )
                            .child(kettu_textarea(&report_in, 80., false, t)),
                    )
                    .when(loading, |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr(
                                    "Loading plugin details and activity…",
                                    "正在读取插件信息与行为日志…",
                                )),
                        )
                    })
                    .when(has_activity, |el| {
                        el.child(
                            row()
                                .justify_between()
                                .gap(px(10.))
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(ui_medium(t))
                                                .text_color(t.c("shell-ink"))
                                                .child(t.tr(
                                                    "Attach activity summary",
                                                    "附加脱敏后的行为日志",
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.c("shell-faint"))
                                                .child(t.tr(
                                                    "Hosts, program names, and shortened paths only; never file contents or secrets.",
                                                    "仅含域名、程序名和脱敏路径，不包含文件内容、会话标题或凭据。",
                                                )),
                                        ),
                                )
                                .child(
                                    button_base(
                                        "pub-report-plugin-toggle-activity",
                                        if attach_activity {
                                            t.tr("Included", "已附加")
                                        } else {
                                            t.tr("Attach", "附加")
                                        },
                                        if attach_activity {
                                            Some("Tick02Icon")
                                        } else {
                                            None
                                        },
                                        if attach_activity {
                                            BtnVariant::Primary
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::ReportPlugin(rp)) =
                                            this.live_market.publish.dialog.as_mut()
                                        {
                                            rp.attach_activity = !rp.attach_activity;
                                            cx.notify();
                                        }
                                    })),
                                ),
                        )
                    })
                    .when(show_also_sent, |el| {
                        let header_label = if attach_activity && has_activity {
                            if t.zh {
                                format!("同时发送的信息 · {} 条行为记录", activity_list.len())
                            } else {
                                format!("Also sent · {} activity entries", activity_list.len())
                            }
                        } else {
                            t.tr("Also sent", "同时发送的信息").to_owned()
                        };
                        el.child(
                            col()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-muted"))
                                        .child(header_label),
                                )
                                .child(also_sent_box),
                        )
                    })
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("tone-red"))
                                .child(err),
                        )
                    }),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "pub-report-plugin-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.publish.dialog = None;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pub-report-plugin-send",
                            if busy {
                                t.tr("Sending…", "提交中…")
                            } else {
                                t.tr("Send report", "提交举报")
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy && ready, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(cat) = send_cat.clone() {
                                    this.request_publish_report_plugin(
                                        ReportPluginArgs {
                                            plugin_id: send_pid.clone(),
                                            plugin_name: send_name.clone(),
                                            category: cat,
                                            reason: send_msg.clone(),
                                            attach_activity: send_attach,
                                            activity: if send_attach {
                                                send_activity.clone()
                                            } else {
                                                Vec::new()
                                            },
                                        },
                                        cx,
                                    );
                                }
                            }))
                        }),
                    ),
            )
    }
}
