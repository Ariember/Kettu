//! My Published overview page and single-listing detail page for Marketplace Publish.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, ObjectFit, SharedString, Window, div, img, px};
use serde_json::json;

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, status_pill, ui_medium,
};
use crate::ui::{Theme, col, icon, row};

use super::{
    ActiveDialog, ActiveView, LISTING_SCREENSHOTS_MAX, WireLocalPublishable, WireMineListing,
    WireMineVersion, WirePublishDraft, WirePublishOverview, WireVersionFinding, category_label,
    format_bytes, kind_label, language_label, visibility_label,
};

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "skill" => "File01Icon",
        "workflow" => "RefreshIcon",
        "mcp-server" => "PlugSocketIcon",
        "theme" => "ViewIcon",
        _ => "PlugSocketIcon",
    }
}

fn visibility_icon(vis: &str) -> &'static str {
    match vis {
        "public" => "Globe02Icon",
        "link" => "Link01Icon",
        "private" => "Shield01Icon",
        "unlisted" => "ViewOffIcon",
        _ => "Globe02Icon",
    }
}

fn item_badge(kind: &str, t: Theme) -> Div {
    row()
        .flex_none()
        .size(px(36.))
        .rounded(px(9.))
        .justify_center()
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(icon(kind_icon(kind), 16., t.c("shell-ink")))
}

pub(super) fn findings_block(findings: &[WireVersionFinding], t: Theme) -> Div {
    let mut box_el = col().gap(px(6.)).mt(px(6.));
    for finding in findings {
        let rule = finding
            .rule
            .as_deref()
            .unwrap_or(match finding.source.as_str() {
                "model" => t.tr("Safety model", "安全模型"),
                "review" => t.tr("Review gate", "人工审核"),
                _ => t.tr("Rule check", "规则检查"),
            });
        let loc = finding.path.as_ref().map(|p| {
            if let Some(line) = finding.line {
                format!("{p}:{line}")
            } else {
                p.clone()
            }
        });
        box_el = box_el.child(
            col()
                .gap(px(2.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(rule.to_owned()),
                        )
                        .when_some(loc, |el, l| {
                            el.child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(l),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(finding.reason.clone()),
                )
                .when_some(finding.excerpt.clone(), |el, ex| {
                    el.child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .px(px(6.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(t.c("bg-code-block"))
                            .text_color(t.c("shell-row"))
                            .child(ex),
                    )
                }),
        );
    }
    box_el
}

fn section_head(title: &str, count: usize, caption: Option<&str>, t: Theme) -> Div {
    row()
        .w_full()
        .justify_between()
        .items_baseline()
        .gap(px(8.))
        .child(
            row()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(count.to_string()),
                ),
        )
        .when_some(caption, |el, cap| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(cap.to_owned()),
            )
        })
}

fn stat_card(label: &str, value: String, sub: Option<String>, t: Theme) -> Div {
    card_surface(t)
        .flex_1()
        .min_w(px(150.))
        .p(px(12.))
        .gap(px(4.))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("shell-faint"))
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(value),
        )
        .when_some(sub, |el, s| {
            el.child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("shell-muted"))
                    .child(s),
            )
        })
}

fn render_sparkline(days: &[u64], height: f32, t: Theme) -> Div {
    let max_val = days.iter().copied().max().unwrap_or(1).max(1);
    let mut bars = row().items_end().gap(px(2.)).h(px(height));
    for &v in days {
        let bar_h = ((v as f32 / max_val as f32) * height).max(2.0);
        bars = bars.child(
            div()
                .flex_1()
                .min_w(px(3.))
                .h(px(bar_h))
                .rounded(px(2.))
                .bg(if v > 0 {
                    t.c("control-on")
                } else {
                    t.c("border-default")
                }),
        );
    }
    bars
}

impl Workbench {
    pub(super) fn render_published_home(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let loading = self.live_market.publish.is_loading_overview();
        let error = self.live_market.publish.overview_error.clone();
        let overview = self.live_market.publish.overview.clone();

        if overview.is_none() {
            if let Some(err) = error {
                return col()
                    .gap(px(16.))
                    .child(self.render_publish_header_simple(t))
                    .child(
                        card_surface(t)
                            .p(px(16.))
                            .gap(px(12.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(icon("Alert02Icon", 16., t.c("tone-red")))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(t.c("shell-ink"))
                                            .child(err),
                                    ),
                            )
                            .child(
                                row().child(
                                    button_base(
                                        "pub-retry-overview",
                                        t.tr("Retry", "重试"),
                                        Some("RefreshIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.request_publish_overview(true, cx);
                                        },
                                    )),
                                ),
                            ),
                    )
                    .into_any_element();
            }
            return col()
                .gap(px(16.))
                .child(self.render_publish_header_simple(t))
                .child(
                    card_surface(t).p(px(20.)).child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(if loading {
                                t.tr("Loading your published items…", "正在加载我的发布…")
                            } else {
                                t.tr("Connecting to Marketplace…", "正在连接市场服务…")
                            }),
                    ),
                )
                .into_any_element();
        }

        let overview = overview.unwrap();
        if !overview.cloud_enabled || overview.account.is_none() {
            return self.render_signed_out_view(overview.cloud_enabled, narrow, cx);
        }

        self.render_signed_in_home(&overview, narrow, window, cx)
    }

    fn render_publish_header_simple(&self, t: Theme) -> Div {
        col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Published", "我的发布")),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Publish skills, workflows, plugins, MCP servers, and themes to the Kettu Marketplace.",
                        "将技能、工作流、插件、MCP 服务与主题发布到 Kettu 市场。",
                    )),
            )
    }

    fn render_signed_out_view(
        &self,
        cloud_enabled: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let steps = [
            (
                "Folder01Icon",
                t.tr("1. Pick a folder, archive, or repo", "1. 选择本机目录、ZIP 或 GitHub 仓库"),
                t.tr(
                    "Choose something built on this computer or point at a public GitHub repository.",
                    "选择本机上的技能、插件、工作流或主题，或输入公开 GitHub 仓库地址。",
                ),
            ),
            (
                "Tick02Icon",
                t.tr("2. Automatic checks before upload", "2. 上传前自动检查与预览"),
                t.tr(
                    "Kettu validates manifests, scans for secrets, and previews what installs will add.",
                    "Kettu 会校验清单、扫描敏感凭据，并完整预览安装后将添加的内容。",
                ),
            ),
            (
                "Globe02Icon",
                t.tr("3. Choose who can find it", "3. 自由选择可见范围"),
                t.tr(
                    "Keep it private for your own computers, share by link, or publish for everyone.",
                    "可仅自己可见、凭链接分享，或公开上架到市场目录。",
                ),
            ),
        ];

        let mut step_container = if narrow {
            col().gap(px(10.))
        } else {
            row().gap(px(12.)).items_stretch()
        };
        for (ic, title, body) in steps {
            step_container = step_container.child(
                card_surface(t)
                    .flex_1()
                    .p(px(14.))
                    .gap(px(6.))
                    .child(icon(ic, 16., t.c("shell-ink")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(body),
                    ),
            );
        }

        col()
            .gap(px(18.))
            .child(self.render_publish_header_simple(t))
            .child(
                card_surface(t)
                    .p(px(16.))
                    .gap(px(12.))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(12.))
                            .flex_wrap()
                            .child(
                                row()
                                    .gap(px(12.))
                                    .child(
                                        row()
                                            .size(px(38.))
                                            .rounded(px(999.))
                                            .justify_center()
                                            .bg(t.c("bg-subtle"))
                                            .child(icon("UserIcon", 18., t.c("shell-ink"))),
                                    )
                                    .child(
                                        col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-ink"))
                                                    .child(if !cloud_enabled {
                                                        t.tr(
                                                            "Kettu cloud services are off",
                                                            "Kettu 云服务已关闭",
                                                        )
                                                    } else {
                                                        t.tr(
                                                            "Sign in to publish to Kettu Marketplace",
                                                            "登录 Kettu 账号以发布到市场",
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(if !cloud_enabled {
                                                        t.tr(
                                                            "Turn on Kettu cloud in Settings → Account to publish and manage your listings.",
                                                            "请在「设置 → 账号」中开启 Kettu 云服务以管理你的发布。",
                                                        )
                                                    } else {
                                                        t.tr(
                                                            "Sign in with your Kettu account to claim a publisher handle, manage versions, and share packages.",
                                                            "登录账号后即可设置发布者名称、管理版本并发布扩展包。",
                                                        )
                                                    }),
                                            ),
                                    ),
                            )
                            .when(cloud_enabled && !self.is_remote_workspace(), |el| {
                                el.child(
                                    button_base(
                                        "pub-signin-btn",
                                        t.tr("Sign in", "登录"),
                                        Some("UserIcon"),
                                        BtnVariant::Primary,
                                        BtnSize::Md,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sign_in_for_publishing(cx);
                                    })),
                                )
                            }),
                    ),
            )
            .child(
                col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("How publishing works", "发布流程")),
                    )
                    .child(step_container),
            )
            .into_any_element()
    }

    fn render_signed_in_home(
        &mut self,
        overview: &WirePublishOverview,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let account = overview.account.as_ref();
        let publisher = overview.publisher.as_ref();
        let listings = &overview.listings;
        let drafts = &overview.drafts;
        let local_candidates = &overview.local_candidates;

        let handle_str = publisher.map(|p| p.handle.clone());
        let profile_subtitle = match (account, publisher) {
            (Some(acc), Some(pub_info)) if !pub_info.since.is_empty() => format!(
                "{} · @{} · {} {}",
                acc.display_name,
                pub_info.handle,
                t.tr("since", "始于"),
                pub_info.since.chars().take(10).collect::<String>()
            ),
            (Some(acc), Some(pub_info)) => format!("{} · @{}", acc.display_name, pub_info.handle),
            (Some(acc), None) => format!(
                "{} · {}",
                acc.display_name,
                t.tr("No publisher handle yet", "尚未设置发布者名称")
            ),
            _ => String::new(),
        };

        let header = row()
            .w_full()
            .justify_between()
            .items_start()
            .gap(px(12.))
            .flex_wrap()
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Published", "我的发布")),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                row()
                                    .size(px(22.))
                                    .rounded(px(999.))
                                    .justify_center()
                                    .bg(t.c("control-on-tint"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("control-on"))
                                    .child(
                                        account
                                            .map(|a| a.initial.clone())
                                            .unwrap_or_else(|| "?".to_owned()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(profile_subtitle),
                            )
                            .child(
                                button_base(
                                    "pub-edit-profile-btn",
                                    if publisher.is_some() {
                                        t.tr("Edit profile", "编辑发布者名称")
                                    } else {
                                        t.tr("Set handle", "设置发布者名称")
                                    },
                                    Some("PencilEdit02Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        let initial = handle_str.clone().unwrap_or_default();
                                        let inp = this.publish_handle_input(window, cx);
                                        inp.update(cx, |s, cx| {
                                            s.set_value(initial.clone(), window, cx)
                                        });
                                        this.live_market.publish.dialog =
                                            Some(ActiveDialog::Profile {
                                                original_handle: initial,
                                                error: None,
                                            });
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "pub-refresh-btn",
                            t.tr("Refresh", "刷新"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_publish_overview(true, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "pub-new-btn",
                            t.tr("Publish…", "发起发布…"),
                            Some("Upload01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_market_publish_sheet(None, window, cx);
                        })),
                    ),
            );

        let mut root = col().gap(px(18.)).child(header);

        if let Some(err) = &overview.error {
            root = root.child(
                row()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(icon("Alert02Icon", 15., t.c("tone-amber")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(err.clone()),
                    ),
            );
        }

        // Undo banner for a just-unlisted item (matches upstream Undo toast workflow).
        if let Some(unlisted_id) = self.live_market.publish.last_unlisted_id.clone()
            && let Some(item) = listings
                .iter()
                .find(|l| l.id == unlisted_id && l.visibility == "unlisted")
        {
            let relist_id = item.id.clone();
            let item_name = item.name.clone();
            root = root.child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(t.c("info-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(if t.zh {
                                format!("「{item_name}」已从市场下架，现有安装者仍可保留更新。")
                            } else {
                                format!(
                                    "\"{item_name}\" was unlisted. Existing users keep it and its updates."
                                )
                            }),
                    )
                    .child(
                        button_base(
                            "pub-undo-unlist",
                            t.tr("Undo", "撤销下架"),
                            Some("ViewIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_publish_update_listing(
                                relist_id.clone(),
                                json!({
                                    "action": "publish.updateListing",
                                    "listingId": relist_id,
                                    "visibility": "public",
                                }),
                                false,
                                false,
                                cx,
                            );
                        })),
                    ),
            );
        }

        let refused_listings: Vec<&WireMineListing> = listings
            .iter()
            .filter(|l| l.refused_version.is_some())
            .collect();
        let source_draft_pairs: Vec<(&WireMineListing, &super::WireSourceDraft)> = listings
            .iter()
            .flat_map(|l| l.source_drafts.iter().map(move |d| (l, d)))
            .collect();
        let needs_count = refused_listings.len() + source_draft_pairs.len() + drafts.len();

        let empty = listings.is_empty() && needs_count == 0;
        if empty {
            if !local_candidates.is_empty() {
                root = root.child(self.render_local_candidates_section(local_candidates, cx));
            } else {
                root = root.child(
                    card_surface(t)
                        .p(px(20.))
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Nothing published yet", "还没有发布任何条目")),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Click Publish to inspect a local folder, .zip archive, or GitHub repository.",
                                    "点击「发起发布…」检查本机文件夹、.zip 压缩包或 GitHub 仓库。",
                                )),
                        ),
                );
            }
            return root.into_any_element();
        }

        // Stats row: Listings, Total installs, Last 7 days + sparkline, Storage usage.
        let counted: Vec<&WireMineListing> = listings
            .iter()
            .filter(|l| l.visibility != "private")
            .collect();
        let total_installs: u64 = counted.iter().map(|l| l.installs_total).sum();
        let week_installs: u64 = counted.iter().map(|l| l.installs_week).sum();
        let mut week_bars = [0u64; 7];
        for l in &counted {
            let tail_start = l.installs_days.len().saturating_sub(7);
            for (idx, val) in l.installs_days[tail_start..].iter().enumerate() {
                let target = 7 - (l.installs_days.len() - tail_start) + idx;
                if target < 7 {
                    week_bars[target] = week_bars[target].saturating_add(*val);
                }
            }
        }

        let mut stats = row().w_full().gap(px(10.)).flex_wrap();
        stats = stats
            .child(stat_card(
                t.tr("Listings", "条目数"),
                listings.len().to_string(),
                None,
                t,
            ))
            .child(stat_card(
                t.tr("Total installs", "累计安装"),
                total_installs.to_string(),
                None,
                t,
            ))
            .child(
                stat_card(
                    t.tr("Last 7 days", "近 7 天"),
                    format!("+{week_installs}"),
                    None,
                    t,
                )
                .child(render_sparkline(&week_bars, 20., t)),
            );

        if let Some(storage) = &overview.storage
            && storage.limit > 0
        {
            let pct = ((storage.bytes as f32 / storage.limit as f32) * 100.0).clamp(2.0, 100.0);
            stats = stats.child(
                stat_card(
                    t.tr("Cloud storage", "云端存储"),
                    format_bytes(storage.bytes),
                    Some(format!(
                        "{} {}",
                        t.tr("of", "/"),
                        format_bytes(storage.limit)
                    )),
                    t,
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(pct / 100.0))
                                .rounded(px(999.))
                                .bg(t.c("control-on")),
                        ),
                ),
            );
        }
        root = root.child(stats);

        // 1. Needs attention (refused versions, source drafts, local drafts)
        if needs_count > 0 {
            let mut needs_list = col().gap(px(8.));
            for listing in &refused_listings {
                needs_list = needs_list.child(self.render_refused_card(listing, cx));
            }
            for (listing, sdraft) in &source_draft_pairs {
                needs_list = needs_list.child(self.render_source_draft_card(listing, sdraft, cx));
            }
            let mut sorted_drafts: Vec<&WirePublishDraft> = drafts.iter().collect();
            sorted_drafts.sort_by_key(|d| d.error.is_none());
            for draft in sorted_drafts {
                needs_list = needs_list.child(self.render_draft_card(draft, cx));
            }
            root = root.child(
                col()
                    .gap(px(8.))
                    .child(section_head(
                        t.tr("Needs attention", "需要处理"),
                        needs_count,
                        None,
                        t,
                    ))
                    .child(needs_list),
            );
        }

        // 2. In review (held versions)
        let in_review: Vec<&WireMineListing> = listings
            .iter()
            .filter(|l| l.held_version.is_some())
            .collect();
        if !in_review.is_empty() {
            let mut group = card_surface(t).overflow_hidden();
            for (i, listing) in in_review.iter().enumerate() {
                group = group.child(self.render_listing_row(listing, i > 0, true, narrow, cx));
            }
            root = root.child(
                col()
                    .gap(px(8.))
                    .child(section_head(
                        t.tr("In review", "审核中"),
                        in_review.len(),
                        None,
                        t,
                    ))
                    .child(group),
            );
        }

        // 3. Grouped by visibility: Public, Link, Private, Unlisted
        let groups: [(&str, &str, Option<&str>); 4] = [
            ("public", t.tr("Everyone", "公开上架"), None),
            (
                "link",
                t.tr("Anyone with the link", "凭链接访问"),
                Some(t.tr("Not listed in search", "不出现在市场搜索中")),
            ),
            (
                "private",
                t.tr("Only me", "仅自己可见"),
                Some(t.tr("Synced across your computers", "仅同步至你自己的设备")),
            ),
            (
                "unlisted",
                t.tr("Unlisted", "已下架"),
                Some(t.tr(
                    "No new installs; existing users keep updates",
                    "不再接受新安装，已安装用户保留更新",
                )),
            ),
        ];

        for (vis_key, heading, caption) in groups {
            let matching: Vec<&WireMineListing> = listings
                .iter()
                .filter(|l| l.visibility == vis_key && l.held_version.is_none())
                .collect();
            if matching.is_empty() {
                continue;
            }
            let mut group = card_surface(t).overflow_hidden();
            for (i, listing) in matching.iter().enumerate() {
                group = group.child(self.render_listing_row(listing, i > 0, false, narrow, cx));
            }
            root = root.child(
                col()
                    .gap(px(8.))
                    .child(section_head(heading, matching.len(), caption, t))
                    .child(group),
            );
        }

        root.into_any_element()
    }

    fn render_local_candidates_section(
        &self,
        candidates: &[WireLocalPublishable],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut card = card_surface(t).overflow_hidden();
        for (idx, item) in candidates.iter().enumerate() {
            let key = item.key.clone();
            let sub = format!("{} · {}", kind_label(&item.kind, t), item.label);
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(item_badge(&item.kind, t))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .truncate()
                                            .child(item.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-faint"))
                                            .truncate()
                                            .child(sub),
                                    ),
                            ),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("pub-local-cand-{idx}")),
                            t.tr("Publish", "发布"),
                            Some("Upload01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_publish_check_local(key.clone(), cx);
                        })),
                    ),
            );
        }
        col()
            .gap(px(8.))
            .child(section_head(
                t.tr("Made on this computer", "本机可发布项"),
                candidates.len(),
                Some(t.tr("Not published yet", "尚未发布")),
                t,
            ))
            .child(card)
    }

    fn render_refused_card(&self, listing: &WireMineListing, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let ver = listing.refused_version.clone().unwrap_or_default();
        let reason = listing
            .versions
            .iter()
            .find(|v| v.version == ver)
            .and_then(|v| v.refusal_reason.clone())
            .unwrap_or_else(|| {
                t.tr("Version was not approved.", "该版本未通过审核。")
                    .to_owned()
            });
        let id = listing.id.clone();
        let has_origin = listing.has_origin;
        card_surface(t)
            .p(px(12.))
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(item_badge(&listing.kind, t))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(ui_medium(t))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(listing.name.clone()),
                                            )
                                            .child(status_pill(
                                                t,
                                                format!(
                                                    "v{ver} · {}",
                                                    t.tr("Not approved", "未通过")
                                                ),
                                                PillTone::Bad,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(reason),
                                    ),
                            ),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("pub-fix-refused-{}", listing.id)),
                            t.tr("Review & fix", "检查并修复"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if has_origin {
                                    this.request_publish_check_origin(id.clone(), cx);
                                } else {
                                    this.open_market_publish_listing(id.clone(), window, cx);
                                }
                            },
                        )),
                    ),
            )
    }

    fn render_source_draft_card(
        &self,
        listing: &WireMineListing,
        draft: &super::WireSourceDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let label = draft
            .tag
            .clone()
            .or_else(|| draft.commit.as_ref().map(|c| c.chars().take(7).collect()))
            .unwrap_or_else(|| draft.id.clone());
        let listing_id = listing.id.clone();
        let listing_id_dismiss = listing.id.clone();
        let draft_id = draft.id.clone();
        let draft_id_dismiss = draft.id.clone();
        let locked = listing
            .source
            .as_ref()
            .is_some_and(|s| s.private || s.revoked);

        card_surface(t).p(px(12.)).child(
            row()
                .justify_between()
                .gap(px(12.))
                .flex_wrap()
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(10.))
                        .child(item_badge(&listing.kind, t))
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(ui_medium(t))
                                                .text_color(t.c("shell-ink"))
                                                .child(listing.name.clone()),
                                        )
                                        .child(status_pill(
                                            t,
                                            format!(
                                                "{label} · {}",
                                                t.tr("From GitHub", "来自 GitHub")
                                            ),
                                            PillTone::Info,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child({
                                            let base = if draft.reason == "release" {
                                                t.tr(
                                                    "New release waiting for review",
                                                    "新 Release 等待确认发布",
                                                )
                                            } else {
                                                t.tr(
                                                    "Branch update waiting for review",
                                                    "分支更新等待确认发布",
                                                )
                                            };
                                            let date: String =
                                                draft.created_at.chars().take(10).collect();
                                            match (&draft.notes, date.is_empty()) {
                                                (Some(n), false) if !n.trim().is_empty() => {
                                                    format!("{base} · {date} · {}", n.trim())
                                                }
                                                (Some(n), true) if !n.trim().is_empty() => {
                                                    format!("{base} · {}", n.trim())
                                                }
                                                (_, false) => format!("{base} · {date}"),
                                                _ => base.to_owned(),
                                            }
                                        }),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            button_base(
                                SharedString::from(format!("pub-sdraft-dismiss-{}", draft.id)),
                                t.tr("Dismiss", "忽略"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_publish_dismiss_source_draft(
                                        listing_id_dismiss.clone(),
                                        draft_id_dismiss.clone(),
                                        cx,
                                    );
                                },
                            )),
                        )
                        .when(!locked, |el| {
                            el.child(
                                button_base(
                                    SharedString::from(format!("pub-sdraft-open-{}", draft.id)),
                                    t.tr("Review", "检查"),
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_publish_check_source_draft(
                                            listing_id.clone(),
                                            draft_id.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                ),
        )
    }

    fn render_draft_card(&self, draft: &WirePublishDraft, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let refused = draft.error.is_some();
        let detail = draft
            .error
            .clone()
            .or_else(|| draft.problems.first().map(|p| p.message.clone()))
            .or_else(|| draft.session_title.clone())
            .unwrap_or_else(|| draft.label.clone());
        let open_id = draft.id.clone();
        let discard_id = draft.id.clone();

        card_surface(t)
            .p(px(12.))
            .when(refused, |el| el.border_color(t.c("tone-amber-edge")))
            .child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(item_badge(&draft.kind, t))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(ui_medium(t))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(draft.name.clone()),
                                            )
                                            .child(status_pill(
                                                t,
                                                format!(
                                                    "v{} · {}",
                                                    draft.version,
                                                    if refused {
                                                        t.tr("Needs fix", "需要修复")
                                                    } else {
                                                        t.tr("Draft", "草稿")
                                                    }
                                                ),
                                                if refused {
                                                    PillTone::Warn
                                                } else {
                                                    PillTone::Neutral
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .truncate()
                                            .child(detail),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    SharedString::from(format!("pub-draft-discard-{}", draft.id)),
                                    t.tr("Discard", "丢弃"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_publish_discard_draft(discard_id.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    SharedString::from(format!("pub-draft-open-{}", draft.id)),
                                    if refused {
                                        t.tr("Fix", "修复")
                                    } else {
                                        t.tr("Review", "继续发布")
                                    },
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_publish_check_draft(open_id.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            )
    }

    fn render_listing_row(
        &self,
        listing: &WireMineListing,
        top_border: bool,
        in_review: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open_id = listing.id.clone();
        let mut meta = vec![kind_label(&listing.kind, t).to_owned()];
        if let Some(ver) = listing.held_version.as_ref().filter(|_| in_review) {
            meta.push(format!("v{ver}"));
        } else if let Some(cur) = &listing.current {
            meta.push(format!("v{cur}"));
        } else {
            meta.push(t.tr("No live version", "暂无线上版本").to_owned());
        }
        if listing.visibility != "private" {
            meta.push(if t.zh {
                format!("{} 次安装", listing.installs_total)
            } else {
                format!("{} installs", listing.installs_total)
            });
            if listing.installs_week > 0 {
                meta.push(format!("+{}", listing.installs_week));
            }
        }

        let mut actions = row().gap(px(6.)).flex_none();
        if in_review && let Some(held) = listing.held_version.clone() {
            let wid = listing.id.clone();
            actions = actions
                .child(status_pill(t, t.tr("In review", "审核中"), PillTone::Warn))
                .child(
                    button_base(
                        SharedString::from(format!("pub-row-withdraw-{}", listing.id)),
                        t.tr("Withdraw", "撤回"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    // Matches upstream your-listings.tsx: withdrawing a held (in-review) version
                    // executes directly without an extra confirmation modal.
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_publish_withdraw_held(wid.clone(), held.clone(), cx);
                    })),
                );
        } else if listing.visibility == "private"
            && listing.installable
            && listing.taken_down_reason.is_none()
        {
            let pid = listing.id.clone();
            actions = actions.child(
                button_base(
                    SharedString::from(format!("pub-row-public-{}", listing.id)),
                    t.tr("Make public", "设为公开"),
                    Some("Globe02Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_publish_update_listing(
                        pid.clone(),
                        json!({
                            "action": "publish.updateListing",
                            "listingId": pid,
                            "visibility": "public",
                        }),
                        false,
                        false,
                        cx,
                    );
                })),
            );
        } else if listing.visibility == "unlisted" {
            let rid = listing.id.clone();
            actions = actions.child(
                button_base(
                    SharedString::from(format!("pub-row-relist-{}", listing.id)),
                    t.tr("List again", "重新上架"),
                    Some("ViewIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_publish_update_listing(
                        rid.clone(),
                        json!({
                            "action": "publish.updateListing",
                            "listingId": rid,
                            "visibility": "public",
                        }),
                        false,
                        false,
                        cx,
                    );
                })),
            );
        } else if listing.installable && listing.taken_down_reason.is_none() {
            let nid = listing.id.clone();
            let has_origin = listing.has_origin;
            actions = actions.child(
                button_base(
                    SharedString::from(format!("pub-row-newver-{}", listing.id)),
                    t.tr("New version", "发布新版本"),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if has_origin {
                        this.request_publish_check_origin(nid.clone(), cx);
                    } else {
                        this.open_market_publish_listing(nid.clone(), window, cx);
                    }
                })),
            );
        }

        row()
            .w_full()
            .justify_between()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .when(top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .when(narrow, |el| el.flex_wrap())
            .child(
                row()
                    .id(SharedString::from(format!("pub-open-{}", listing.id)))
                    .flex_1()
                    .min_w_0()
                    .gap(px(10.))
                    .cursor_pointer()
                    .hover(move |s| s.opacity(0.85))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_market_publish_listing(open_id.clone(), window, cx);
                    }))
                    .child(item_badge(&listing.kind, t))
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .truncate()
                                            .child(listing.name.clone()),
                                    )
                                    .when(listing.taken_down_reason.is_some(), |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Taken down", "已下线"),
                                            PillTone::Bad,
                                        ))
                                    })
                                    .when(!listing.installable, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Legacy plugin", "旧版插件"),
                                            PillTone::Warn,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .truncate()
                                    .child(meta.join(" · ")),
                            ),
                    ),
            )
            .child(actions)
    }

    // ------------------------------------------------------------------
    // Listing Detail page
    // ------------------------------------------------------------------

    pub(super) fn render_listing_detail(
        &mut self,
        listing_id: &str,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let Some(listing) = self.live_market.publish.listing(listing_id).cloned() else {
            return col()
                .gap(px(16.))
                .child(
                    button_base(
                        "pub-detail-back-missing",
                        t.tr("Back to Published", "返回我的发布"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.publish.view = ActiveView::List;
                        cx.notify();
                    })),
                )
                .child(
                    card_surface(t).p(px(20.)).child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Listing not found.", "未找到该发布条目。")),
                    ),
                )
                .into_any_element();
        };

        if !listing.screenshots.is_empty() {
            self.ensure_screenshots_loaded(&listing.screenshots, cx);
        }

        let closed = !listing.installable;
        let taken_down = listing.taken_down_reason.is_some();
        let current_ver = listing
            .current
            .as_deref()
            .and_then(|cur| listing.versions.iter().find(|v| v.version == cur))
            .or_else(|| listing.versions.first());
        let held_ver = listing
            .held_version
            .as_deref()
            .and_then(|hv| listing.versions.iter().find(|v| v.version == hv));

        // Hero header
        let listing_for_edit = listing.clone();

        let id_for_convert = listing.id.clone();
        let id_for_origin = listing.id.clone();
        let has_origin = listing.has_origin;

        let mut hero_actions = row().gap(px(8.)).flex_wrap();
        if !taken_down && closed {
            hero_actions = hero_actions.child(
                button_base(
                    "pub-detail-convert",
                    t.tr("Convert to Kettu plugin", "转换为 Kettu 插件"),
                    Some("PlugSocketIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_publish_convert_listing(id_for_convert.clone(), cx);
                })),
            );
        } else if !taken_down {
            if has_origin {
                hero_actions = hero_actions.child(
                    button_base(
                        "pub-detail-newver-origin",
                        t.tr("New version from last folder", "从上次目录发布新版本"),
                        Some("Upload01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_publish_check_origin(id_for_origin.clone(), cx);
                    })),
                );
            }
            hero_actions = hero_actions.child(
                button_base(
                    "pub-detail-newver-pick",
                    t.tr("New version…", "选择来源发布…"),
                    Some("Folder01Icon"),
                    if has_origin {
                        BtnVariant::Secondary
                    } else {
                        BtnVariant::Primary
                    },
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_market_publish_sheet(None, window, cx);
                })),
            );
        }

        hero_actions = hero_actions.child(
            button_base(
                "pub-detail-edit-btn",
                t.tr("Edit details", "编辑信息"),
                Some("PencilEdit02Icon"),
                BtnVariant::Secondary,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_edit_details_dialog(&listing_for_edit, window, cx);
            })),
        );

        let mut root = col()
            .gap(px(16.))
            .child(
                row().child(
                    button_base(
                        "pub-detail-back",
                        t.tr("Published", "我的发布"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.publish.view = ActiveView::List;
                        cx.notify();
                    })),
                ),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(
                        row()
                            .gap(px(12.))
                            .child(item_badge(&listing.kind, t))
                            .child(
                                col()
                                    .gap(px(4.))
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(19.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-ink"))
                                                    .child(listing.name.clone()),
                                            )
                                            .when(listing.official, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Official", "官方"),
                                                    PillTone::Accent,
                                                ))
                                            })
                                            .when_some(listing.harness.clone(), |el, h| {
                                                el.child(status_pill(t, h, PillTone::Neutral))
                                            }),
                                    )
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(format!(
                                                        "{} · {}",
                                                        kind_label(&listing.kind, t),
                                                        visibility_label(&listing.visibility, t)
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(format!(
                                                        "@{}/{}",
                                                        listing.handle, listing.slug
                                                    )),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .flex_wrap()
                                            .when_some(listing.current.clone(), |el, ver| {
                                                el.child(status_pill(
                                                    t,
                                                    format!("v{ver} {}", t.tr("live", "已上线")),
                                                    PillTone::Ok,
                                                ))
                                            })
                                            .when_some(listing.held_version.clone(), |el, ver| {
                                                el.child(status_pill(
                                                    t,
                                                    format!(
                                                        "v{ver} {}",
                                                        t.tr("in review", "审核中")
                                                    ),
                                                    PillTone::Warn,
                                                ))
                                            })
                                            .when_some(
                                                listing.refused_version.clone(),
                                                |el, ver| {
                                                    el.child(status_pill(
                                                        t,
                                                        format!(
                                                            "v{ver} {}",
                                                            t.tr("changes requested", "需修改")
                                                        ),
                                                        PillTone::Bad,
                                                    ))
                                                },
                                            )
                                            .children(listing.categories.iter().map(|cat| {
                                                status_pill(
                                                    t,
                                                    category_label(cat, t),
                                                    PillTone::Neutral,
                                                )
                                            }))
                                            .when_some(listing.language.clone(), |el, lang| {
                                                let extra = listing.locales.len();
                                                let text = if extra > 0 {
                                                    format!("{} +{extra}", language_label(&lang, t))
                                                } else {
                                                    language_label(&lang, t)
                                                };
                                                el.child(status_pill(t, text, PillTone::Neutral))
                                            }),
                                    ),
                            ),
                    )
                    .child(hero_actions),
            );

        // Notices: taken down, closed legacy plugin, revoked GitHub source, held findings
        if let Some(reason) = &listing.taken_down_reason {
            root = root.child(
                row()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(format!("{}: {reason}", t.tr("Taken down", "已下线"))),
                    ),
            );
        }

        if let Some(src) = &listing.source
            && src.revoked
        {
            let repo_opt = src.repository.clone();
            root = root.child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .flex_1()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 15., t.c("tone-amber")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr(
                                        "GitHub access was revoked. Reauthorize the Kettu GitHub App to continue syncing updates.",
                                        "GitHub 授权已撤销，请重新授权 Kettu GitHub App 以继续同步更新。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            "pub-detail-reauth-gh",
                            t.tr("Reauthorize", "重新授权"),
                            Some("GithubIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(repo) = repo_opt.clone() {
                                this.request_publish_github_access(repo, cx);
                            } else {
                                cx.open_url("https://github.com/settings/installations");
                            }
                        })),
                    ),
            );
        }

        if closed && !taken_down {
            root = root.child(
                row()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(icon("InformationCircleIcon", 15., t.c("tone-amber")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(
                                "This legacy harness plugin no longer accepts new versions. Convert it into a Kettu plugin to keep publishing.",
                                "该旧版插件不再接受新版本，请将其转换为 Kettu 插件以继续发布。",
                            )),
                    ),
            );
        }

        if let Some(held) = held_ver
            && !held.findings.is_empty()
        {
            root = root.child(
                col()
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 15., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(if t.zh {
                                        format!("v{} 触发了以下安全审核项：", held.version)
                                    } else {
                                        format!(
                                            "v{} is held for review with the following findings:",
                                            held.version
                                        )
                                    }),
                            ),
                    )
                    .child(findings_block(&held.findings, t)),
            );
        }

        // Main column (Installs 30d + Versions) & Side column (Checks + Source + Visibility)
        let mut main_col = col().flex_1().min_w_0().gap(px(16.));
        if listing.visibility != "private" {
            let last_30: u64 = listing.installs_days.iter().sum();
            main_col = main_col.child(
                col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Installs (last 30 days)", "近 30 天安装量")),
                    )
                    .child(
                        card_surface(t)
                            .p(px(14.))
                            .gap(px(10.))
                            .child(
                                row()
                                    .gap(px(24.))
                                    .child(
                                        col()
                                            .child(
                                                div()
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-ink"))
                                                    .child(last_30.to_string()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(t.tr("Last 30 days", "近 30 天")),
                                            ),
                                    )
                                    .child(
                                        col()
                                            .child(
                                                div()
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-ink"))
                                                    .child(listing.installs_total.to_string()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(t.tr("All time", "历史总计")),
                                            ),
                                    ),
                            )
                            .child(render_sparkline(&listing.installs_days, 54., t)),
                    ),
            );
        }

        // Screenshots management card on listing detail
        let uploading_shot = self.live_market.publish.is_uploading_screenshot();
        let lid_shot_upload = listing.id.clone();
        let shots = listing.screenshots.clone();
        let mut shots_row = row().gap(px(8.)).flex_wrap();
        for (idx, shot) in shots.iter().enumerate() {
            let lid_rem = listing.id.clone();
            let remaining: Vec<String> = shots
                .iter()
                .filter(|s| s.sha256 != shot.sha256)
                .map(|s| s.sha256.clone())
                .collect();
            let decoded = self
                .live_market
                .publish
                .screenshot_images
                .get(&shot.sha256)
                .and_then(|opt| opt.clone());
            let thumb = if let Some(image) = decoded {
                div()
                    .w(px(136.))
                    .h(px(86.))
                    .rounded(px(7.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(img(image).w_full().h_full().object_fit(ObjectFit::Cover))
            } else {
                row()
                    .w(px(136.))
                    .h(px(86.))
                    .rounded(px(7.))
                    .justify_center()
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("ImageUploadIcon", 16., t.c("shell-faint")))
            };
            shots_row = shots_row.child(col().gap(px(4.)).child(thumb).when(!taken_down, |el| {
                el.child(
                    button_base(
                        SharedString::from(format!("pub-detail-rm-shot-{idx}")),
                        t.tr("Remove", "移除"),
                        Some("Cancel01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_publish_remove_screenshot(
                            lid_rem.clone(),
                            remaining.clone(),
                            cx,
                        );
                    })),
                )
            }));
        }
        main_col = main_col.child(
            card_surface(t)
                .p(px(14.))
                .gap(px(8.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(if t.zh {
                                    format!("截图（{} / {LISTING_SCREENSHOTS_MAX}）", shots.len())
                                } else {
                                    format!(
                                        "Screenshots ({} / {LISTING_SCREENSHOTS_MAX})",
                                        shots.len()
                                    )
                                }),
                        )
                        .when(!taken_down && shots.len() < LISTING_SCREENSHOTS_MAX, |el| {
                            el.child(
                                button_base(
                                    "pub-detail-upload-shot",
                                    if uploading_shot {
                                        t.tr("Uploading…", "上传中…")
                                    } else {
                                        t.tr("Add screenshot", "上传截图")
                                    },
                                    Some("ImageUploadIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!uploading_shot, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        this.pick_screenshot_for_listing(
                                            lid_shot_upload.clone(),
                                            cx,
                                        );
                                    }))
                                }),
                            )
                        }),
                )
                .when(!shots.is_empty(), |el| el.child(shots_row))
                .when(shots.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr(
                                "No screenshots uploaded yet (PNG, JPEG, or WebP up to 2 MB).",
                                "尚未上传截图（支持 PNG、JPEG 或 WebP，单张不超过 2 MB）。",
                            )),
                    )
                }),
        );

        // Source drafts + Versions list
        let mut versions_card = card_surface(t).overflow_hidden();
        let mut row_idx = 0usize;
        for sdraft in &listing.source_drafts {
            let label = sdraft
                .tag
                .clone()
                .or_else(|| sdraft.commit.as_ref().map(|c| c.chars().take(7).collect()))
                .unwrap_or_else(|| sdraft.id.clone());
            let lid = listing.id.clone();
            let lid_d = listing.id.clone();
            let did = sdraft.id.clone();
            let did_d = sdraft.id.clone();
            versions_card = versions_card.child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(12.5))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(label),
                                    )
                                    .child(status_pill(
                                        t,
                                        t.tr("Waiting", "待确认"),
                                        PillTone::Info,
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(if sdraft.reason == "release" {
                                        t.tr("From GitHub release", "来自 GitHub Release")
                                    } else {
                                        t.tr("From GitHub branch", "来自 GitHub 分支")
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    SharedString::from(format!("pub-v-sd-dis-{}", sdraft.id)),
                                    t.tr("Dismiss", "忽略"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_publish_dismiss_source_draft(
                                            lid_d.clone(),
                                            did_d.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    SharedString::from(format!("pub-v-sd-rev-{}", sdraft.id)),
                                    t.tr("Review", "检查"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_publish_check_source_draft(
                                            lid.clone(),
                                            did.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            );
            row_idx += 1;
        }

        let refused_draft = self.live_market.publish.overview.as_ref().and_then(|ov| {
            ov.drafts
                .iter()
                .find(|d| d.listing_id.as_deref() == Some(listing.id.as_str()) && d.error.is_some())
                .cloned()
        });

        if let Some(rdraft) = refused_draft {
            let listing_fix = listing.clone();
            versions_card = versions_card.child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(12.5))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(format!("v{}", rdraft.version)),
                                    )
                                    .child(status_pill(
                                        t,
                                        t.tr("Changes requested", "需修改"),
                                        PillTone::Warn,
                                    )),
                            )
                            .when_some(rdraft.error.clone(), |el, reason| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("tone-red"))
                                        .child(reason),
                                )
                            }),
                    )
                    .child(
                        button_base(
                            "pub-v-refused-draft-fix",
                            t.tr("Fix & resend", "修复并重发"),
                            Some("PencilEdit02Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_fix_for_listing(&listing_fix, window, cx);
                            },
                        )),
                    ),
            );
            row_idx += 1;
        }

        for ver in &listing.versions {
            versions_card =
                versions_card.child(self.render_version_row(&listing, ver, row_idx > 0, cx));
            row_idx += 1;
        }
        if row_idx == 0 {
            versions_card = versions_card.child(
                div()
                    .p(px(14.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("No versions uploaded yet.", "暂无已上传版本。")),
            );
        }

        main_col = main_col.child(
            col()
                .gap(px(8.))
                .child(section_head(
                    t.tr("Versions", "版本历史"),
                    listing.versions.len(),
                    None,
                    t,
                ))
                .child(versions_card),
        );

        // Right sidebar
        let mut side_col = col()
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| el.w(px(280.)).flex_none())
            .gap(px(12.));

        if let Some(cv) = current_ver {
            let mut checks_box = card_surface(t).p(px(14.)).gap(px(8.)).child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(if t.zh {
                        format!("v{} 自动检查", cv.version)
                    } else {
                        format!("Checks on v{}", cv.version)
                    }),
            );
            if cv.checks.is_empty() {
                checks_box = checks_box.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("All automated checks passed.", "全部自动检查已通过。")),
                );
            } else {
                for chk in &cv.checks {
                    let ok = chk.result == "passed";
                    let detail = chk
                        .target
                        .clone()
                        .or_else(|| chk.note.clone())
                        .unwrap_or_default();
                    checks_box = checks_box.child(
                        row()
                            .gap(px(8.))
                            .items_start()
                            .child(icon(
                                if ok {
                                    "Tick02Icon"
                                } else {
                                    "InformationCircleIcon"
                                },
                                14.,
                                if ok {
                                    t.c("success")
                                } else {
                                    t.c("shell-faint")
                                },
                            ))
                            .child(
                                col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(chk.check.clone()),
                                    )
                                    .when(!detail.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.c("shell-faint"))
                                                .child(detail),
                                        )
                                    }),
                            ),
                    );
                }
            }
            side_col = side_col.child(checks_box);
        }

        if let Some(src) = &listing.source
            && src.follow.is_some()
        {
            let repo_label = if src.private {
                t.tr("Private repository", "私有仓库").to_owned()
            } else {
                match (&src.repository, &src.folder) {
                    (Some(r), Some(f)) if !f.is_empty() => format!("{r}/{f}"),
                    (Some(r), _) => r.clone(),
                    _ => t.tr("GitHub repository", "GitHub 仓库").to_owned(),
                }
            };
            let can_update = src.follow.as_deref() == Some("branch")
                && !src.revoked
                && !src.private
                && !taken_down;
            let lid_upd = listing.id.clone();
            let mut src_box = card_surface(t)
                .p(px(14.))
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("GitHub source", "GitHub 来源")),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("GithubIcon", 15., t.c("shell-ink")))
                        .child(
                            col()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-ink"))
                                        .truncate()
                                        .child(repo_label),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(if src.follow.as_deref() == Some("release") {
                                            t.tr("Follows releases", "跟随 Release 更新")
                                        } else {
                                            t.tr("Follows branch", "跟随分支更新")
                                        }),
                                ),
                        ),
                );
            if can_update {
                src_box = src_box.child(
                    button_base(
                        "pub-detail-update-gh",
                        t.tr("Update from GitHub", "从 GitHub 检查更新"),
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_publish_create_source_draft(lid_upd.clone(), cx);
                    })),
                );
            }
            if !listing.pinned.is_empty() {
                let mut pinned_row = row().gap(px(6.)).flex_wrap();
                for field in &listing.pinned {
                    let lid_unpin = listing.id.clone();
                    let field_path = field.clone();
                    pinned_row = pinned_row.child(
                        button_base(
                            SharedString::from(format!("pub-unpin-{field}")),
                            format!("{} {field}", t.tr("Unpin", "取消固定")),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_publish_unpin_field(
                                lid_unpin.clone(),
                                field_path.clone(),
                                cx,
                            );
                        })),
                    );
                }
                src_box = src_box.child(pinned_row);
            }
            side_col = side_col.child(src_box);
        }

        // Visibility & danger actions card
        let listing_for_vis_edit = listing.clone();
        let id_vis = listing.id.clone();
        let id_del = listing.id.clone();
        let name_del = listing.name.clone();
        let share_url =
            (listing.visibility == "public" || listing.visibility == "link").then(|| {
                format!(
                    "https://kettu.sh/marketplace/@{}/{}",
                    listing.handle, listing.slug
                )
            });

        let mut vis_card = card_surface(t)
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Who can find it", "可见范围")),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(
                        visibility_icon(&listing.visibility),
                        15.,
                        t.c("shell-ink"),
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .child(visibility_label(&listing.visibility, t)),
                    ),
            )
            .when_some(listing.origin_label.clone(), |el, origin| {
                el.child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(t.c("shell-faint"))
                        .truncate()
                        .child(origin),
                )
            })
            .child(
                button_base(
                    "pub-detail-change-vis",
                    t.tr("Change who can find it", "更改可见范围与信息"),
                    Some("PencilEdit02Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_edit_details_dialog(&listing_for_vis_edit, window, cx);
                })),
            );

        if let Some(url) = share_url {
            vis_card = vis_card.child(
                button_base(
                    "pub-detail-copy-link",
                    t.tr("Copy share link", "复制分享链接"),
                    Some("Copy01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.copy_share_link(&url, cx);
                })),
            );
        }

        if listing.visibility == "public" {
            vis_card = vis_card.child(
                button_base(
                    "pub-detail-unlist",
                    t.tr("Unlist from Marketplace", "从市场下架"),
                    Some("ViewOffIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_publish_update_listing(
                        id_vis.clone(),
                        json!({
                            "action": "publish.updateListing",
                            "listingId": id_vis,
                            "visibility": "unlisted",
                        }),
                        false,
                        true,
                        cx,
                    );
                })),
            );
        } else if listing.visibility == "unlisted" {
            vis_card = vis_card.child(
                button_base(
                    "pub-detail-relist",
                    t.tr("List publicly again", "重新公开上架"),
                    Some("ViewIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_publish_update_listing(
                        id_vis.clone(),
                        json!({
                            "action": "publish.updateListing",
                            "listingId": id_vis,
                            "visibility": "public",
                        }),
                        false,
                        false,
                        cx,
                    );
                })),
            );
        }

        vis_card = vis_card.child(
            button_base(
                "pub-detail-delete",
                t.tr("Delete listing…", "删除条目…"),
                Some("Delete02Icon"),
                BtnVariant::Danger,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_market.publish.dialog = Some(ActiveDialog::ConfirmDelete {
                    listing_id: id_del.clone(),
                    listing_name: name_del.clone(),
                });
                cx.notify();
            })),
        );

        side_col = side_col.child(vis_card);

        let columns = if narrow {
            col().w_full().gap(px(16.)).child(main_col).child(side_col)
        } else {
            row()
                .w_full()
                .items_start()
                .gap(px(16.))
                .child(main_col)
                .child(side_col)
        };

        root.child(columns).into_any_element()
    }

    fn render_version_row(
        &self,
        listing: &WireMineListing,
        ver: &WireMineVersion,
        top_border: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (pill_text, tone) = match ver.status.as_str() {
            "live" => (t.tr("Live", "线上"), PillTone::Ok),
            "held" => (t.tr("In review", "审核中"), PillTone::Warn),
            "refused" => (t.tr("Not approved", "未通过"), PillTone::Bad),
            "withdrawn" => (t.tr("Withdrawn", "已撤回"), PillTone::Neutral),
            _ => (t.tr("Pending", "处理中"), PillTone::Neutral),
        };
        let is_live = ver.status == "live";
        let is_held = ver.status == "held";
        let is_refused = ver.status == "refused";
        let is_current = listing.current.as_deref() == Some(ver.version.as_str());
        // Matches upstream published-listing.tsx: only live versions show Files, only non-current
        // live versions withdraw with confirmation, held versions withdraw directly, and refused
        // versions offer Fix & resend.
        let can_withdraw_live = is_live && !is_current && listing.current.is_some();
        let listing_for_fix = listing.clone();
        let files_lid = listing.id.clone();
        let files_name = listing.name.clone();
        let files_ver = ver.version.clone();
        let wd_lid = listing.id.clone();
        let wd_name = listing.name.clone();
        let wd_ver = ver.version.clone();
        let wd_cur = listing.current.clone();

        col()
            .w_full()
            .px(px(14.))
            .py(px(10.))
            .gap(px(4.))
            .when(top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .flex_wrap()
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(format!("v{}", ver.version)),
                            )
                            .child(status_pill(t, pill_text, tone))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child({
                                        let mut bits = vec![format!(
                                            "{} · {} {}",
                                            format_bytes(ver.bytes),
                                            ver.files,
                                            t.tr("files", "个文件")
                                        )];
                                        let date: String =
                                            ver.published_at.chars().take(10).collect();
                                        if !date.is_empty() {
                                            bits.push(date);
                                        }
                                        if ver.script {
                                            bits.push(t.tr("Script", "含脚本").to_owned());
                                        }
                                        if let Some(reason) = &ver.hold_reason {
                                            bits.push(reason.clone());
                                        }
                                        bits.join(" · ")
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(is_refused, |el| {
                                el.child(
                                    button_base(
                                        SharedString::from(format!("pub-vfix-{}", ver.version)),
                                        t.tr("Fix & resend", "修复并重发"),
                                        Some("PencilEdit02Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_fix_for_listing(&listing_for_fix, window, cx);
                                        },
                                    )),
                                )
                            })
                            .when(is_live, |el| {
                                el.child(
                                    button_base(
                                        SharedString::from(format!("pub-vfiles-{}", ver.version)),
                                        t.tr("Files", "文件"),
                                        Some("File01Icon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_publish_version_files(
                                                files_lid.clone(),
                                                files_name.clone(),
                                                files_ver.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(is_held, |el| {
                                let held_lid = wd_lid.clone();
                                let held_ver = wd_ver.clone();
                                el.child(
                                    button_base(
                                        SharedString::from(format!("pub-vwd-held-{}", ver.version)),
                                        t.tr("Withdraw", "撤回"),
                                        None,
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_publish_withdraw_held(
                                                held_lid.clone(),
                                                held_ver.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(can_withdraw_live, |el| {
                                el.child(
                                    button_base(
                                        SharedString::from(format!("pub-vwd-{}", ver.version)),
                                        t.tr("Withdraw", "撤回"),
                                        None,
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_market.publish.dialog =
                                                Some(ActiveDialog::ConfirmWithdraw {
                                                    listing_id: wd_lid.clone(),
                                                    listing_name: wd_name.clone(),
                                                    version: wd_ver.clone(),
                                                    current: wd_cur.clone(),
                                                });
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .when(!ver.permissions.is_empty(), |el| {
                el.child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(t.c("shell-faint"))
                        .child(ver.permissions.join(", ")),
                )
            })
            .when(!ver.notes.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(ver.notes.clone()),
                )
            })
            .when_some(ver.refusal_reason.clone(), |el, reason| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("tone-red"))
                        .child(reason),
                )
            })
            .when(!ver.findings.is_empty(), |el| {
                el.child(findings_block(&ver.findings, t))
            })
    }
}
