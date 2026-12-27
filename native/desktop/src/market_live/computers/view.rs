//! Main GPUI view for Compare Computers, Needs You across computers, Set Up Like banner,
//! side-by-side matrix (2..4 computers), and On Other Computers section.
//! Responsive across narrow and wide sizes, light and dark themes, and English/Chinese copy.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, SharedString, Window, div, px};

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, kettu_input, status_pill,
    text_medium, toggle_switch,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

use super::model::{
    WireComputerFacts, WireComputersOverview, WireMatrixCell, WireMatrixRow, WireNeedsYouItem,
    WireOtherComputerItem,
};

const MIN_COMPARE_COMPUTERS: usize = 2;
const MAX_COMPARE_COMPUTERS: usize = 4;
const RAIL_PICKER_FILTER_THRESHOLD: usize = 9;
const ITEM_COLUMN: f32 = 180.;
const COMPUTER_COLUMN: f32 = 116.;
const COLUMN_GAP: f32 = 8.;

pub(super) fn tile_for_thing(brand: Option<&str>, key: &str, kind: &str) -> TileBrand {
    let probe = brand.unwrap_or(key).to_ascii_lowercase();
    if probe.contains("github") {
        TileBrand::GitHub
    } else if probe.contains("gitlab") {
        TileBrand::GitLab
    } else if probe.contains("figma") {
        TileBrand::Figma
    } else if probe.contains("notion") {
        TileBrand::Notion
    } else if probe.contains("linear") {
        TileBrand::Linear
    } else if probe.contains("playwright") {
        TileBrand::Playwright
    } else if probe.contains("sentry") {
        TileBrand::Sentry
    } else if probe.contains("stripe") {
        TileBrand::Stripe
    } else if probe.contains("chrome") {
        TileBrand::Chrome
    } else if probe.contains("vercel") {
        TileBrand::Vercel
    } else if probe.contains("telegram") {
        TileBrand::Telegram
    } else if probe.contains("feishu") || probe.contains("lark") {
        TileBrand::Feishu
    } else if probe.contains("remote-desktop") {
        TileBrand::RemoteDesktop
    } else {
        match kind {
            "skills" | "skill" => TileBrand::ReviewViolet,
            "workflows" | "workflow" => TileBrand::WorkflowTeal,
            "plugins" | "plugin" | "native" => TileBrand::DesignTeal,
            _ => TileBrand::Kettu,
        }
    }
}

pub(super) fn platform_label(platform: &str) -> &'static str {
    match platform {
        "darwin" => "macOS",
        "win32" => "Windows",
        _ => "Linux",
    }
}

pub(super) fn computer_sub_line(computer: &WireComputerFacts, t: Theme) -> String {
    if computer.this_computer {
        return t.tr("This computer", "这台电脑").to_owned();
    }
    if computer.connecting {
        return t.tr("Connecting…", "连接中…").to_owned();
    }
    if !computer.online {
        return if computer.cached_only {
            t.tr("Offline · last known", "离线 · 上次同步").to_owned()
        } else {
            t.tr("Offline", "离线").to_owned()
        };
    }
    let sys = platform_label(&computer.platform);
    if computer.desktop == Some(false) {
        if t.zh {
            format!("{sys} · 服务器")
        } else {
            format!("{sys} · server")
        }
    } else {
        sys.to_owned()
    }
}

pub(super) fn kind_group_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "plugins" => t.tr("Plugins", "插件"),
        "mcp" => t.tr("MCP servers", "MCP 服务器"),
        "skills" => t.tr("Skills", "技能"),
        "workflows" => t.tr("Workflows", "工作流"),
        _ => t.tr("Items", "条目"),
    }
}

pub(super) fn section_heading(label: impl Into<SharedString>, t: Theme) -> Div {
    let text: SharedString = label.into();
    let weight = text_medium(&text);
    div()
        .text_size(px(14.5))
        .font_weight(weight)
        .text_color(t.c("shell-strong"))
        .child(text)
}

impl Workbench {
    pub(super) fn render_computers_root(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let scroll = self.live_market.computers.scroll.clone();
        let loading = self.live_market.computers.is_overview_loading();
        let overview = self.live_market.computers.overview.clone();
        let overview_error = self.live_market.computers.overview_error.clone();
        let action_error = self.live_market.computers.action_error.clone();
        let has_modal = self.live_market.computers.modal.is_some();

        let mut body = col()
            .id("market-computers-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(24.))
            .py(px(16.))
            .pr(px(24. + SCROLLBAR_WIDTH))
            .gap(px(16.));

        // Page header.
        let header_title = t.tr("Compare computers", "对比电脑");
        let header_sub = t.tr(
            "Compare 2 to 4 computers side by side, install items across computers, or set one computer up like another.",
            "并排对比 2 到 4 台电脑，跨电脑安装项目，或让一台电脑与另一台保持一致。",
        );
        body = body.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    col()
                        .min_w_0()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(text_medium(header_title))
                                .text_color(t.c("shell-strong"))
                                .child(header_title),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-muted"))
                                .child(header_sub),
                        ),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            button_base(
                                "cmp-open-setup-like",
                                t.tr("Set up like…", "照另一台设置…"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_market_computers_setup_like(None, None, window, cx);
                                },
                            )),
                        )
                        .child(
                            button_base(
                                "cmp-refresh-btn",
                                if loading {
                                    t.tr("Refreshing…", "刷新中…")
                                } else {
                                    t.tr("Refresh", "刷新")
                                },
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, _window, cx| {
                                    this.request_computers_overview(true, cx);
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        );

        // Action error banner.
        if let Some(err) = action_error {
            body = body.child(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .items_center()
                            .min_w_0()
                            .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("tone-red"))
                                    .child(err),
                            ),
                    )
                    .child(
                        button_base(
                            "cmp-clear-err",
                            t.tr("Dismiss", "关闭"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.live_market.computers.action_error = None;
                            cx.notify();
                        })),
                    ),
            );
        }

        if let Some(err) = overview_error {
            body = body.child(
                card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(t.c("tone-red"))
                            .child(err),
                    )
                    .child(
                        button_base(
                            "cmp-retry-overview",
                            t.tr("Try again", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.request_computers_overview(true, cx);
                            cx.notify();
                        })),
                    ),
            );
        } else if let Some(ov) = overview {
            body = self.append_computers_overview(body, &ov, window, cx);
        } else {
            body = body.child(
                card_surface(t).p(px(20.)).child(
                    row()
                        .gap(px(8.))
                        .items_center()
                        .child(icon("RefreshIcon", 15., t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Reading installed items across your computers…",
                                    "正在读取各台电脑上的已安装项目…",
                                )),
                        ),
                ),
            );
        }

        let mut root = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .child(body)
            .child(scrollbar("market-computers-scrollbar", &scroll, t));

        if has_modal {
            root = root.child(self.render_computers_modal(window, cx));
        }

        root.into_any_element()
    }

    fn append_computers_overview(
        &mut self,
        mut body: gpui::Stateful<Div>,
        ov: &WireComputersOverview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;

        // 1. Set up like banner (when there is a gap and not dismissed).
        if let Some(gap) = &ov.setup_gap
            && !self.live_market.computers.setup_banner_dismissed
        {
            let banner_text = if t.zh {
                format!(
                    "{} 缺少 {} 上的 {} 项内容。",
                    gap.to_name, gap.from_name, gap.missing_count
                )
            } else if gap.missing_count == 1 {
                format!("{} is missing 1 thing {} has.", gap.to_name, gap.from_name)
            } else {
                format!(
                    "{} is missing {} things {} has.",
                    gap.to_name, gap.missing_count, gap.from_name
                )
            };
            let action_label = if t.zh {
                format!("照 {} 设置", gap.from_name)
            } else {
                format!("Set up like {}", gap.from_name)
            };
            let from_id = gap.from.clone();
            let to_id = gap.to.clone();
            body = body.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("info-tint"))
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(8.))
                            .items_center()
                            .min_w_0()
                            .child(icon("RefreshIcon", 16., t.c("info")))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-ink"))
                                    .child(banner_text),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    "cmp-banner-setup-action",
                                    action_label,
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_market_computers_setup_like(
                                            from_id.clone(),
                                            to_id.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "cmp-banner-dismiss",
                                    t.tr("Dismiss", "忽略"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _window, cx| {
                                        this.live_market.computers.setup_banner_dismissed = true;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }

        // 2. Needs you section across all online owned computers.
        if !ov.needs_you.is_empty() {
            let heading = if t.zh {
                format!("需要处理 ({})", ov.needs_you.len())
            } else {
                format!("Needs you ({})", ov.needs_you.len())
            };
            let mut list = col().w_full().gap(px(8.));
            for (idx, item) in ov.needs_you.iter().enumerate() {
                list = list.child(self.render_needs_you_card(idx, item, cx));
            }
            body = body.child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .child(section_heading(heading, t))
                    .child(list),
            );
        }

        // 3. Compare picker bar (2..4 computers + Add computer + Only differences switch).
        let selected_computers: Vec<WireComputerFacts> = ov
            .selected_compare_ids
            .iter()
            .filter_map(|id| ov.computers.iter().find(|c| &c.id == id).cloned())
            .collect();
        let can_remove = selected_computers.len() > MIN_COMPARE_COMPUTERS;
        let can_add = selected_computers.len() < MAX_COMPARE_COMPUTERS
            && selected_computers.len() < ov.computers.len();
        let only_diffs = self.live_market.computers.effective_only_differences();

        let mut chips = row().w_full().flex_wrap().items_center().gap(px(8.)).child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Comparing", "对比")),
        );

        for (idx, computer) in selected_computers.iter().enumerate() {
            let cid = computer.id.clone();
            let current_ids = ov.selected_compare_ids.clone();
            let dot_tone = if computer.online {
                PillTone::Ok
            } else if computer.connecting {
                PillTone::Info
            } else {
                PillTone::Neutral
            };
            let mut chip = row()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(999.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .items_center()
                .gap(px(6.))
                .child(status_pill(
                    t,
                    if computer.online {
                        t.tr("On", "在线")
                    } else {
                        t.tr("Off", "离线")
                    },
                    dot_tone,
                ))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(&computer.name))
                        .text_color(t.c("shell-ink"))
                        .child(computer.name.clone()),
                );
            if can_remove {
                chip = chip.child(
                    button_base(
                        ("cmp-rm-host", idx),
                        "×",
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        let next: Vec<Option<String>> = current_ids
                            .iter()
                            .filter(|candidate| *candidate != &cid)
                            .cloned()
                            .collect();
                        if next.len() >= MIN_COMPARE_COMPUTERS {
                            this.live_market.computers.custom_compare_ids = Some(next);
                            this.request_computers_overview(false, cx);
                            cx.notify();
                        }
                    })),
                );
            }
            chips = chips.child(chip);
        }

        if can_add {
            chips = chips.child(
                button_base(
                    "cmp-add-host-toggle",
                    t.tr("Add computer", "再加一台"),
                    Some("Add01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.live_market.computers.add_computer_open =
                        !this.live_market.computers.add_computer_open;
                    cx.notify();
                })),
            );
        }

        chips = chips.child(div().flex_1()).child(
            row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-text"))
                        .child(t.tr("Only differences", "只看不同")),
                )
                .child(
                    toggle_switch("cmp-only-diffs-switch", only_diffs, t).on_click(cx.listener(
                        |this, _, _window, cx| {
                            let next = !this.live_market.computers.effective_only_differences();
                            this.live_market.computers.only_differences = next;
                            this.live_market.computers.only_differences_initialized = true;
                            this.request_computers_overview(false, cx);
                            cx.notify();
                        },
                    )),
                ),
        );

        body = body.child(chips);

        // Inline Add Computer picker popover panel when toggled open.
        if self.live_market.computers.add_computer_open && can_add {
            let filter_text = self
                .live_market
                .computers
                .add_computer_filter
                .as_ref()
                .map(|ent| ent.read(cx).value().to_string().to_ascii_lowercase())
                .unwrap_or_default();
            let remaining: Vec<WireComputerFacts> = ov
                .computers
                .iter()
                .filter(|c| !ov.selected_compare_ids.contains(&c.id))
                .filter(|c| {
                    filter_text.trim().is_empty()
                        || c.name.to_ascii_lowercase().contains(filter_text.trim())
                })
                .cloned()
                .collect();

            let mut picker_card = card_surface(t).w_full().p(px(12.)).gap(px(8.));
            if ov.computers.len() >= RAIL_PICKER_FILTER_THRESHOLD
                && let Some(filter_input) = &self.live_market.computers.add_computer_filter
            {
                picker_card = picker_card.child(kettu_input(
                    filter_input,
                    Some("Search01Icon"),
                    true,
                    32.,
                    t,
                ));
            }
            if remaining.is_empty() {
                picker_card = picker_card.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("No matching computer.", "没有匹配的电脑。")),
                );
            } else {
                let mut opts = row().w_full().flex_wrap().gap(px(8.));
                for (idx, comp) in remaining.into_iter().enumerate() {
                    let cid = comp.id.clone();
                    let mut next_ids = ov.selected_compare_ids.clone();
                    next_ids.push(cid);
                    let sub = computer_sub_line(&comp, t);
                    opts = opts.child(
                        button_base(
                            ("cmp-add-host-opt", idx),
                            format!("{} · {sub}", comp.name),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.live_market.computers.custom_compare_ids =
                                    Some(next_ids.clone());
                                this.live_market.computers.add_computer_open = false;
                                this.request_computers_overview(false, cx);
                                cx.notify();
                            },
                        )),
                    );
                }
                picker_card = picker_card.child(opts);
            }
            body = body.child(picker_card);
        }

        // 4. Side-by-side matrix table.
        let columns = window.use_keyed_state("market-compare-columns", cx, |_, _| {
            gpui::ScrollHandle::new()
        });
        let columns = columns.read(cx).clone();
        // Keep headers and row actions in a single horizontal scroll region.
        let min_width =
            ITEM_COLUMN + selected_computers.len() as f32 * (COMPUTER_COLUMN + COLUMN_GAP) + 26.;
        body = body.child(
            col()
                .relative()
                .w_full()
                .min_w_0()
                .flex_none()
                .child(
                    div()
                        .id("market-compare-grid")
                        .w_full()
                        .min_w_0()
                        .overflow_x_scroll()
                        .track_scroll(&columns)
                        .pb(px(SCROLLBAR_WIDTH))
                        .child(
                            self.render_compare_matrix(ov, &selected_computers, cx)
                                .min_w(px(min_width)),
                        ),
                )
                .child(crate::ui::horizontal_scrollbar(
                    "market-compare-scrollbar",
                    &columns,
                    t,
                )),
        );

        // 5. On other computers, not on this computer.
        if !ov.on_other_computers.is_empty() {
            let heading = t.tr(
                "On your other computers, not here",
                "别的电脑有、这台还没有",
            );
            let mut list = col().w_full().gap(px(8.));
            for (idx, item) in ov.on_other_computers.iter().enumerate() {
                list = list.child(self.render_other_computer_row(idx, item, cx));
            }
            body = body.child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .child(section_heading(heading, t))
                    .child(list),
            );
        }

        body
    }

    fn render_needs_you_card(
        &self,
        idx: usize,
        item: &WireNeedsYouItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let tone = if item.why == "recalled" || item.why == "failed" {
            PillTone::Bad
        } else {
            PillTone::Warn
        };
        let why_label = match item.why.as_str() {
            "sign-in" => t.tr("Needs sign-in", "需要登录"),
            "setup" => t.tr("Needs setup", "需要设置"),
            "review" => t.tr("Needs review", "待查看"),
            "recalled" => t.tr("Recalled", "已撤回"),
            _ => t.tr("Failed", "异常"),
        };
        let action_label = match item.action_kind.as_str() {
            "signIn" => t.tr("Sign in", "登录"),
            "checkMcp" | "retryInstall" => t.tr("Retry", "重试"),
            "startProgram" => t.tr("Start again", "重新启动"),
            "restartNative" => t.tr("Restart", "重启"),
            _ => t.tr("Manage", "管理"),
        };
        let host_id = item.host_id.clone();
        let host_name = item.host_name.clone();
        let key = item.key.clone();
        let name = item.name.clone();
        let meta = item.meta.clone();
        let item_id = item.item_id.clone();
        let listing_id = item.listing_id.clone();
        let action_kind = item.action_kind.clone();
        let kind_str = item.kind.clone();
        let not_installed = item.not_installed;
        let host_gen = self
            .live_market
            .computers
            .host_generation(host_id.as_deref());

        let mut card = card_surface(t).w_full().p(px(12.)).child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    row()
                        .gap(px(10.))
                        .items_center()
                        .min_w_0()
                        .child(item_tile(
                            tile_for_thing(None, &item.key, &item.kind),
                            false,
                            t,
                        ))
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(text_medium(&item.name))
                                                .text_color(t.c("shell-strong"))
                                                .child(item.name.clone()),
                                        )
                                        .child(status_pill(t, why_label, tone)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(if let Some(reason) = &item.reason {
                                            format!("{} · {reason}", item.host_name)
                                        } else {
                                            format!("{} · {}", item.host_name, item.meta)
                                        }),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .when(not_installed, |r| {
                            let d_host = host_id.clone();
                            let d_key = key.clone();
                            r.child(
                                button_base(
                                    ("cmp-needs-dismiss", idx),
                                    t.tr("Dismiss", "忽略"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _window, cx| {
                                        this.request_computers_dismiss_failure(
                                            d_host.clone(),
                                            d_key.clone(),
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(
                            button_base(
                                ("cmp-needs-action", idx),
                                action_label,
                                None,
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    match action_kind.as_str() {
                                        "signIn" => {
                                            let ask = super::model::WireQueuedAsk {
                                                ask_kind: "mcp-oauth".to_owned(),
                                                host_id: host_id.clone(),
                                                host_name: host_name.clone(),
                                                host_generation: host_gen,
                                                thing_key: key.clone(),
                                                name: name.clone(),
                                                meta: meta.clone(),
                                                item_id: item_id.clone(),
                                                listing_id: listing_id.clone(),
                                                plugin_source: None,
                                                publisher: None,
                                                official: None,
                                                inputs: Vec::new(),
                                                oauth_flow: None,
                                            };
                                            this.live_market.computers.ask_queue.push_front(ask);
                                            this.advance_computers_ask_queue(window, cx);
                                        }
                                        "checkMcp" | "startProgram" | "restartNative"
                                        | "retryInstall" => {
                                            this.request_computers_retry_attention(
                                                host_id.clone(),
                                                key.clone(),
                                                cx,
                                            );
                                        }
                                        _ => {
                                            let rail_kind = match kind_str.as_str() {
                                                "skills" => "skill",
                                                "workflows" => "workflow",
                                                "plugins" => "plugin",
                                                other => other,
                                            };
                                            this.open_market_computers_install_item(
                                                rail_kind,
                                                item_id.clone(),
                                                Some(name.clone()),
                                                window,
                                                cx,
                                            );
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        );
        card = card.border_1().border_color(t.c("border-subtle"));
        card
    }

    fn render_compare_matrix(
        &self,
        ov: &WireComputersOverview,
        selected_computers: &[WireComputerFacts],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let only_diffs = self.live_market.computers.effective_only_differences();
        let header_label = if only_diffs && ov.hidden_count > 0 {
            if t.zh {
                format!(
                    "{} 处不同 · 另 {} 项都一样，已藏起",
                    ov.shown_count, ov.hidden_count
                )
            } else {
                format!(
                    "{} differences · {} identical hidden",
                    ov.shown_count, ov.hidden_count
                )
            }
        } else {
            t.tr("On each computer", "各台电脑").to_owned()
        };

        let mut table = card_surface(t).w_full().p(px(12.)).gap(px(8.));

        // Column header row.
        let mut head_row = row()
            .w_full()
            .pb(px(8.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .items_center()
            .gap(px(COLUMN_GAP))
            .child(
                div()
                    .flex_1()
                    .min_w(px(ITEM_COLUMN))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(header_label),
            );
        for computer in selected_computers {
            head_row = head_row.child(
                col()
                    .w(px(COMPUTER_COLUMN))
                    .flex_none()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(text_medium(&computer.name))
                            .text_color(if computer.online {
                                t.c("shell-strong")
                            } else {
                                t.c("shell-muted")
                            })
                            .child(computer.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-faint"))
                            .child(computer_sub_line(computer, t)),
                    ),
            );
        }
        table = table.child(head_row);

        if ov.matrix.is_empty() {
            let empty_msg = if only_diffs && ov.hidden_count > 0 {
                if t.zh {
                    format!("这几台电脑上的 {} 项完全一致。", ov.hidden_count)
                } else {
                    format!(
                        "All {} items are identical on these computers.",
                        ov.hidden_count
                    )
                }
            } else {
                t.tr(
                    "Nothing is installed on these computers yet.",
                    "这些电脑上还没有安装任何内容。",
                )
                .to_owned()
            };
            table = table.child(
                div()
                    .py(px(16.))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(empty_msg),
            );
        } else {
            for (g_idx, group) in ov.matrix.iter().enumerate() {
                table = table.child(
                    row()
                        .w_full()
                        .pt(px(if g_idx == 0 { 2. } else { 8. }))
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(text_medium(kind_group_label(&group.kind, t)))
                                .text_color(t.c("shell-muted"))
                                .child(kind_group_label(&group.kind, t)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(group.rows.len().to_string()),
                        ),
                );
                for (r_idx, mrow) in group.rows.iter().enumerate() {
                    table = table.child(self.render_matrix_row(
                        g_idx * 1000 + r_idx,
                        mrow,
                        selected_computers,
                        ov,
                        cx,
                    ));
                }
            }
        }

        // Footer note.
        table = table.child(
            row()
                .w_full()
                .pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .items_center()
                .gap(px(6.))
                .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "“—” means an item can’t run on that computer or must be installed there directly. Click any item to manage across computers.",
                            "“—”表示那台电脑无法运行或只能在那台电脑上直接安装。点击任意条目可跨电脑管理。",
                        )),
                ),
        );

        table
    }

    fn render_matrix_row(
        &self,
        row_seed: usize,
        mrow: &WireMatrixRow,
        selected_computers: &[WireComputerFacts],
        ov: &WireComputersOverview,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rail_kind = match mrow.source_kind.as_str() {
            "mcp" => "mcp",
            "skill" => "skill",
            "workflow" => "workflow",
            "native" => "native",
            _ => "plugin",
        }
        .to_owned();
        let rail_id = mrow.item_id.clone();
        let rail_title = mrow.name.clone();
        let row_busy = self.live_market.computers.is_item_busy(&mrow.key);

        let mut line = row()
            .w_full()
            .py(px(6.))
            .items_center()
            .gap(px(COLUMN_GAP))
            .rounded(px(8.))
            .hover(|s| s.bg(t.c("bg-hover")))
            .child(
                row()
                    .id(("cmp-row-open", row_seed))
                    .role(gpui::Role::Button)
                    .aria_label(mrow.name.clone())
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.bg(t.c("bg-selected")))
                    .flex_1()
                    .min_w(px(ITEM_COLUMN))
                    .px(px(6.))
                    .gap(px(8.))
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_market_computers_install_item(
                            rail_kind.clone(),
                            rail_id.clone(),
                            Some(rail_title.clone()),
                            window,
                            cx,
                        );
                    }))
                    .child(item_tile(
                        tile_for_thing(mrow.brand.as_deref(), &mrow.key, &mrow.kind),
                        false,
                        t,
                    ))
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&mrow.name))
                                    .text_color(t.c("shell-ink"))
                                    .child(mrow.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(mrow.meta.clone()),
                            ),
                    ),
            );

        for (c_idx, computer) in selected_computers.iter().enumerate() {
            let cell_id = row_seed * 16 + c_idx;
            let cell = mrow
                .cells
                .get(computer.cell_key())
                .cloned()
                .unwrap_or(WireMatrixCell::None);
            let away = !computer.this_computer && !computer.online;
            let failure = ov
                .failures
                .iter()
                .find(|f| f.host_id == computer.id && f.key == mrow.key);
            let mut slot = row()
                .w(px(COMPUTER_COLUMN))
                .flex_none()
                .justify_center()
                .items_center();

            match cell {
                WireMatrixCell::Has { state, .. } => {
                    if away || state == "ok" || state == "off" {
                        let tone = if away || state == "off" {
                            PillTone::Neutral
                        } else {
                            PillTone::Ok
                        };
                        slot = slot.child(status_pill(
                            t,
                            if state == "off" {
                                t.tr("Off", "已关")
                            } else {
                                "✓"
                            },
                            tone,
                        ));
                    } else if state == "update" {
                        let h_id = computer.id.clone();
                        let t_key = mrow.key.clone();
                        slot = slot.child(
                            button_base(
                                ("cmp-cell-upd", cell_id),
                                t.tr("Update", "更新"),
                                None,
                                BtnVariant::Primary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _window, cx| {
                                    this.request_computers_update_item(
                                        h_id.clone(),
                                        t_key.clone(),
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        );
                    } else {
                        let label = match state.as_str() {
                            "sign-in" => t.tr("Sign in", "登录"),
                            "setup" => t.tr("Set up", "设置"),
                            "review" => t.tr("Review", "查看"),
                            "recalled" => t.tr("Recalled", "已撤回"),
                            _ => t.tr("Failed", "失败"),
                        };
                        let open_kind = match mrow.source_kind.as_str() {
                            "mcp" => "mcp",
                            "skill" => "skill",
                            "workflow" => "workflow",
                            "native" => "native",
                            _ => "plugin",
                        }
                        .to_owned();
                        let open_id = mrow.item_id.clone();
                        let open_title = mrow.name.clone();
                        slot = slot.child(
                            button_base(
                                ("cmp-cell-warn", cell_id),
                                label,
                                Some("Alert02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_market_computers_install_item(
                                        open_kind.clone(),
                                        open_id.clone(),
                                        Some(open_title.clone()),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        );
                    }
                }
                _ if failure.is_some() && !away => {
                    let h_id = computer.id.clone();
                    let t_key = mrow.key.clone();
                    slot = slot.child(
                        button_base(
                            ("cmp-cell-retry", cell_id),
                            t.tr("Failed", "失败"),
                            Some("RefreshIcon"),
                            BtnVariant::Danger,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.request_computers_retry_attention(
                                    h_id.clone(),
                                    t_key.clone(),
                                    cx,
                                );
                                cx.notify();
                            },
                        )),
                    );
                }
                WireMatrixCell::Add if !away => {
                    let h_id = computer.id.clone();
                    let t_key = mrow.key.clone();
                    slot = slot.child(
                        button_base(
                            ("cmp-cell-add", cell_id),
                            if row_busy { "…" } else { "+" },
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.request_computers_install_on(
                                    t_key.clone(),
                                    vec![h_id.clone()],
                                    None,
                                    cx,
                                );
                                cx.notify();
                            },
                        )),
                    );
                }
                _ => {
                    slot = slot.child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-faint"))
                            .child("—"),
                    );
                }
            }
            line = line.child(slot);
        }

        line
    }

    fn render_other_computer_row(
        &self,
        idx: usize,
        item: &WireOtherComputerItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sub = if t.zh {
            format!("{} 台电脑上有 · {}", item.count, item.thing.meta)
        } else if item.count == 1 {
            format!("On 1 other computer · {}", item.thing.meta)
        } else {
            format!("On {} other computers · {}", item.count, item.thing.meta)
        };
        let key = item.key.clone();
        card_surface(t).w_full().p(px(12.)).child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    row()
                        .gap(px(10.))
                        .items_center()
                        .min_w_0()
                        .child(item_tile(
                            tile_for_thing(
                                item.thing.brand.as_deref(),
                                &item.key,
                                &item.thing.kind,
                            ),
                            false,
                            t,
                        ))
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(text_medium(&item.thing.name))
                                        .text_color(t.c("shell-strong"))
                                        .child(item.thing.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(sub),
                                ),
                        ),
                )
                .child(if item.installable {
                    button_base(
                        ("cmp-other-install", idx),
                        t.tr("Install here", "装到这台"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.request_computers_install_on(key.clone(), vec![None], None, cx);
                        cx.notify();
                    }))
                    .into_any_element()
                } else {
                    status_pill(
                        t,
                        t.tr("Install on that computer", "请在对应电脑上安装"),
                        PillTone::Neutral,
                    )
                    .into_any_element()
                }),
        )
    }
}
