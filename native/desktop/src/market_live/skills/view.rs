//! Independent Marketplace Skills management page & detail view for GPUI `--live` mode.
//! Mirrors upstream `InstalledSkillsTab`, `ManagedSkillListing`, `BuiltinSkillListing`,
//! `FoundElsewhere`, and adds Terminal CLI symlink sync + 7-day rollback history.

use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, px,
};

use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, item_tile_sized,
        kettu_input, status_pill, text_medium, toggle_switch, verified_badge,
    },
    market_live::{market_error_label, now_unix_ms},
    ui::{Theme, agents::agent_mark, col, icon, row, scrollbar},
};

use super::markdown::render_cached_markdown;
use super::model::{
    ActiveDialog, BuiltinSkillItem, ExternalSkillItem, InstalledSkill, SkillAgentOption,
    SkillDetailResponse, SkillGroupBy, SkillRecentUpdate, SkillTerminalRow, SkillsStateResponse,
    format_bytes, format_relative_days, format_who_can_use, skill_matches_query, skill_tile_brand,
    use_group_dot_token, use_group_label, use_group_order,
};
use super::{GROUP_SKILLS_FROM, INITIAL_FILES_VISIBLE, INITIAL_INSTALLED_VISIBLE};

struct SkillBucket<'a> {
    id: String,
    label: String,
    dot_token: Option<&'static str>,
    items: Vec<&'a InstalledSkill>,
}

impl Workbench {
    /// Renders the independent Marketplace Skills management page (or active skill detail)
    /// together with any upstream-aligned confirmation / add overlay.
    pub(crate) fn render_market_skills(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_market.skills.snapshot.is_none()
            && self.live_market.skills.error.is_none()
            && !self.live_market.skills.is_state_loading()
            && self.live.is_some()
            && self.services_ready()
        {
            self.request_skills_state(false, cx);
        }

        let t = self.theme;
        let width = self.market_sheet_width(window);
        let narrow = width <= 820.;
        let scroll = if self.live_market.skills.active_detail.is_some() {
            self.live_market.skills.detail_scroll.clone()
        } else {
            self.live_market.skills.scroll.clone()
        };

        let body = if self.live_market.skills.active_detail.is_some() {
            self.render_skills_detail_page(narrow, cx)
        } else {
            self.render_skills_management_page(narrow, window, cx)
        };

        let dialog_overlay = self.render_skills_active_dialog(window, cx);

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("market-skills-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(self.market_sheet_column(width).child(body)),
            )
            .child(scrollbar("market-skills-scrollbar", &scroll, t))
            .when_some(dialog_overlay, |el, overlay| el.child(overlay))
            .into_any_element()
    }

    fn render_skills_management_page(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let search_input = self.ensure_skills_search_input(window, cx);
        let query = search_input.read(cx).value().trim().to_owned();
        let state_loading = self.live_market.skills.is_state_loading();
        let checking_updates = self.live_market.skills.is_checking_updates();
        let error = self.live_market.skills.error.clone();
        let undo_banner = self.live_market.skills.undo_banner.clone();
        let snapshot = self.live_market.skills.snapshot.clone();
        let can_edit = snapshot.as_ref().is_some_and(|s| s.can_edit);

        let mut page = col().w_full().gap(px(16.));

        // Page header + primary actions (From folder, From GitHub, Check updates, Refresh)
        let title_text = t.tr("Skills", "技能管理");
        let count = self.live_market.skills.installed_count();
        let subtitle = if t.zh {
            format!("已安装 {count} 个托管技能 · 支持目录、社区、GitHub、本地目录与终端软链同步")
        } else {
            format!(
                "{count} managed skills · catalog, community, GitHub, local folders, and terminal sync"
            )
        };

        page = page.child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(220.))
                        .max_w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(24. * t.ui_scale()))
                                .font_weight(text_medium(title_text))
                                .text_color(t.c("shell-strong"))
                                .child(title_text),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(subtitle),
                        ),
                )
                .child(
                    row()
                        .max_w_full()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(can_edit, |r| {
                            r.child(
                                button_base(
                                    "skills-add-local",
                                    t.tr("Add folder", "添加本地目录"),
                                    Some("Folder01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.start_market_skill_local(None, window, cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "skills-add-github",
                                    t.tr("Add from GitHub", "从 GitHub 添加"),
                                    Some("Link01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.start_market_skill_github(None, window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            button_base(
                                "skills-check-updates",
                                if checking_updates {
                                    t.tr("Checking…", "检查中…")
                                } else {
                                    t.tr("Check updates", "检查更新")
                                },
                                Some("ArrowReloadHorizontalIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(checking_updates, |b| b.opacity(0.55))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_skills_check_updates(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "skills-refresh",
                                t.tr("Refresh", "刷新"),
                                Some("RefreshIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .when(state_loading, |b| b.opacity(0.55))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_skills_state(true, cx);
                            })),
                        ),
                ),
        );

        // Undo uninstall banner
        if let Some(undo) = undo_banner {
            let undo_token = undo.undo_token.clone();
            let text = if t.zh {
                format!("已卸载技能「{}」。", undo.title)
            } else {
                format!("Removed \"{}\".", undo.title)
            };
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("info-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("InformationCircleIcon", 15., t.c("info")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(text),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    "skills-undo-uninstall",
                                    t.tr("Undo", "撤销卸载"),
                                    Some("ArrowReloadHorizontalIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_skills_undo_uninstall(undo_token.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "skills-dismiss-undo",
                                    "",
                                    Some("Cancel01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.skills.undo_banner = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }

        if let Some(code) = error {
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("tone-red"))
                                    .child(market_error_label(&code, t)),
                            ),
                    )
                    .child(
                        button_base(
                            "skills-retry-load",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_skills_state(false, cx);
                        })),
                    ),
            );
        }

        let Some(snap) = snapshot else {
            if self.live_market.skills.error.is_some() {
                return page;
            }
            return page.child(
                card_surface(t)
                    .w_full()
                    .p(px(28.))
                    .items_center()
                    .gap(px(8.))
                    .child(icon("SparklesIcon", 22., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Loading skills from local host…",
                                "正在从宿主机加载技能列表…",
                            )),
                    ),
            );
        };

        let now = now_unix_ms();

        // Filter & grouping toolbar (upstream InstalledSkillsTab)
        page = page.child(self.render_skills_toolbar(&snap, &search_input, cx));

        // Local changed hint banner (upstream skills.source.hintLead + Sync all)
        let changed_local_ids: Vec<String> = snap
            .installed
            .iter()
            .filter(|s| {
                s.local_source
                    .as_ref()
                    .is_some_and(|l| l.state == "changed")
            })
            .map(|s| s.id.clone())
            .collect();
        if !changed_local_ids.is_empty() && snap.can_edit {
            let count = changed_local_ids.len();
            let lead = if t.zh {
                format!("{count} 个本地技能的源目录已更新，可同步最新内容。")
            } else if count == 1 {
                "1 local skill changed in its source folder.".to_owned()
            } else {
                format!("{count} local skills changed in their source folders.")
            };
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(11.))
                    .rounded(px(10.))
                    .bg(t.c("info-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("RefreshIcon", 15., t.c("info")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(lead),
                            ),
                    )
                    .child(
                        button_base(
                            "skills-sync-all-local",
                            t.tr("Sync all", "全部同步"),
                            Some("RefreshIcon"),
                            BtnVariant::Primary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let items = changed_local_ids
                                .iter()
                                .cloned()
                                .map(|id| (id, None))
                                .collect();
                            this.request_skills_sync_local(items, cx);
                        })),
                    ),
            );
        }

        // 30-day unused hint banner (upstream showUnusedHint)
        let unused_only = self.live_market.skills.unused_only;
        if !unused_only
            && snap.unused_count > 0
            && query.is_empty()
            && self.live_market.skills.publisher_filter.is_none()
        {
            let lead = if t.zh {
                format!(
                    "{} 个技能近 30 天未被使用，关闭不常用技能可精简上下文。",
                    snap.unused_count
                )
            } else if snap.unused_count == 1 {
                "1 skill hasn't been used in 30 days. Turning off unused skills keeps context focused."
                    .to_owned()
            } else {
                format!(
                    "{} skills haven't been used in 30 days. Turning off unused skills keeps context focused.",
                    snap.unused_count
                )
            };
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(11.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Clock01Icon", 15., t.c("shell-muted")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(lead),
                            ),
                    )
                    .child(
                        button_base(
                            "skills-show-unused",
                            t.tr("Show them", "查看这些技能"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let st = &mut this.live_market.skills;
                            st.unused_only = true;
                            st.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
                            cx.notify();
                        })),
                    ),
            );
        }

        // Installed skills list / grouped buckets
        page = page.child(self.render_installed_skills_section(&snap, &query, now, narrow, cx));
        if unused_only {
            return page;
        }

        // Recent 7-day updates with Roll back
        if !snap.recent_updates.is_empty() {
            page = page.child(self.render_recent_updates_section(
                &snap.recent_updates,
                snap.can_edit,
                now,
                cx,
            ));
        }

        // Found elsewhere (external agent skills)
        if !snap.external.is_empty() {
            page = page.child(self.render_external_skills_section(
                &snap.external,
                &snap.agents,
                snap.can_edit,
                narrow,
                cx,
            ));
        }

        // Terminal CLI symlink sync section
        if !snap.terminal.is_empty() {
            page = page.child(self.render_terminal_sync_section(
                &snap.terminal,
                &snap.agents,
                snap.can_edit,
                narrow,
                cx,
            ));
        }

        // Built-in Kettu skills section
        if !snap.builtin.is_empty() {
            page = page.child(self.render_builtin_skills_section(
                &snap.builtin,
                snap.can_edit,
                narrow,
                cx,
            ));
        }

        page
    }

    fn render_skills_toolbar(
        &self,
        snap: &SkillsStateResponse,
        search_input: &gpui::Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let skills = &self.live_market.skills;
        let group_by = skills.grouping(snap.installed.len());
        let active_pub = skills.publisher_filter.as_deref();
        let mut publishers: Vec<_> = snap
            .installed
            .iter()
            .map(|skill| skill.publisher.as_str())
            .filter(|publisher| !publisher.is_empty())
            .collect();
        publishers.sort_unstable();
        publishers.dedup();

        let mut bar = col().w_full().gap(px(8.));

        let mut top_row =
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(div().flex_1().min_w(px(200.)).child(kettu_input(
                    search_input,
                    Some("Search01Icon"),
                    true,
                    32.,
                    t,
                )));

        if skills.unused_only {
            top_row = top_row.child(
                button_base(
                    "skills-exit-unused",
                    t.tr("Show all skills", "显示全部技能"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.skills.unused_only = false;
                    cx.notify();
                })),
            );
        } else if snap.installed.len() >= GROUP_SKILLS_FROM {
            top_row = top_row.child(crate::settings::controls::segmented_small(
                t,
                "skills-group",
                group_by,
                &[
                    SkillGroupBy::None,
                    SkillGroupBy::Use,
                    SkillGroupBy::Publisher,
                ]
                .map(|mode| (mode, mode.label(t))),
                cx,
                |this, mode, _, cx| {
                    let skills = &mut this.live_market.skills;
                    skills.group_by = mode;
                    skills.group_overrides.clear();
                    skills.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
                    cx.notify();
                },
            ));
        }
        bar = bar.child(top_row);

        // Publisher filter chips when there are multiple publishers
        if publishers.len() > 1 || active_pub.is_some() {
            let expanded = self.live_market.skills.publishers_expanded;
            let total_pubs = publishers.len();
            let shown_pubs = if expanded {
                total_pubs
            } else {
                10.min(total_pubs)
            };
            let mut chips = row().w_full().flex_wrap().gap(px(6.)).child(
                button_base(
                    "skills-pub-all",
                    t.tr("All publishers", "全部发布者"),
                    None,
                    if active_pub.is_none() {
                        BtnVariant::Secondary
                    } else {
                        BtnVariant::Ghost
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.skills.publisher_filter = None;
                    this.live_market.skills.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
                    cx.notify();
                })),
            );
            if let Some(selected) = active_pub
                && let Some(index) = publishers.iter().position(|name| *name == selected)
                && index >= shown_pubs
            {
                publishers[..=index].rotate_right(1);
            }
            for pub_name in publishers.into_iter().take(shown_pubs) {
                let selected = active_pub == Some(pub_name);
                let publisher = pub_name.to_owned();
                chips = chips.child(
                    button_base(
                        SharedString::from(format!("skills-pub-{pub_name}")),
                        "",
                        None,
                        if selected {
                            BtnVariant::Secondary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .aria_label(publisher.clone())
                    .aria_selected(selected)
                    .max_w_full()
                    .child(div().min_w_0().truncate().child(publisher.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.skills.publisher_filter =
                            (!selected).then(|| publisher.clone());
                        this.live_market.skills.installed_visible_limit = INITIAL_INSTALLED_VISIBLE;
                        cx.notify();
                    })),
                );
            }
            if total_pubs > 10 {
                let more_label = if expanded {
                    t.tr("Show fewer", "收起").to_owned()
                } else if t.zh {
                    format!("+{} 位发布者", total_pubs - shown_pubs)
                } else {
                    format!("+{} more", total_pubs - shown_pubs)
                };
                chips = chips.child(
                    button_base(
                        "skills-pub-toggle-more",
                        more_label,
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.skills.publishers_expanded =
                            !this.live_market.skills.publishers_expanded;
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(chips);
        }

        bar
    }

    fn render_installed_skills_section(
        &self,
        snap: &SkillsStateResponse,
        query: &str,
        now: u64,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let unused_only = self.live_market.skills.unused_only;
        let active_pub = self.live_market.skills.publisher_filter.as_deref();
        let group_by = self.live_market.skills.grouping(snap.installed.len());

        if snap.installed.is_empty() {
            return card_surface(t)
                .w_full()
                .p(px(28.))
                .items_center()
                .gap(px(8.))
                .child(icon("Doc01Icon", 24., t.c("shell-faint")))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(text_medium(t.tr("No skills installed yet", "尚未安装任何技能")))
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("No skills installed yet", "尚未安装任何技能")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Install skills from the catalog, Kettu Marketplace, GitHub, or a local folder.",
                            "可从技能目录、社区市场、GitHub 或本地文件夹添加技能。",
                        )),
                );
        }

        let mut filtered: Vec<&InstalledSkill> = snap
            .installed
            .iter()
            .filter(|s| {
                if unused_only && !s.usage.unused_in30_days {
                    return false;
                }
                if let Some(p) = active_pub
                    && s.publisher != p
                {
                    return false;
                }
                skill_matches_query(s, query)
            })
            .collect();

        filtered.sort_by(|a, b| {
            if unused_only {
                a.usage
                    .last_used_at
                    .unwrap_or(u64::MAX)
                    .cmp(&b.usage.last_used_at.unwrap_or(u64::MAX))
                    .then_with(|| a.title.cmp(&b.title))
            } else {
                b.on.cmp(&a.on)
                    .then_with(|| b.usage.last_used_at.cmp(&a.usage.last_used_at))
                    .then_with(|| a.title.cmp(&b.title))
            }
        });

        let mut section = col().w_full().gap(px(10.));

        if unused_only {
            let turn_off_ids: Vec<String> = filtered
                .iter()
                .filter(|s| s.on)
                .map(|s| s.id.clone())
                .collect();
            let count = turn_off_ids.len();
            section = section.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(t.tr("Not used in 30 days", "30 天未使用")))
                            .text_color(t.c("shell-strong"))
                            .child(format!(
                                "{} ({})",
                                t.tr("Not used in 30 days", "30 天未使用"),
                                filtered.len()
                            )),
                    )
                    .when(count > 0 && snap.can_edit, |r| {
                        let label = if t.zh {
                            format!("全部关闭 ({count})")
                        } else {
                            format!("Turn all off ({count})")
                        };
                        r.child(
                            button_base(
                                "skills-turn-all-unused-off",
                                label,
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_skills_set_enabled_batch(
                                        turn_off_ids.clone(),
                                        false,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            );
        }

        if filtered.is_empty() {
            return section.child(
                card_surface(t).w_full().p(px(20.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("No matching skills.", "没有匹配的技能。")),
                ),
            );
        }

        if group_by == SkillGroupBy::None {
            let limit = self
                .live_market
                .skills
                .installed_visible_limit
                .max(INITIAL_INSTALLED_VISIBLE);
            let shown = filtered.len().min(limit);
            let remaining = filtered.len().saturating_sub(shown);
            let mut card = card_surface(t).w_full();
            for (idx, item) in filtered[..shown].iter().enumerate() {
                card = card.child(self.render_installed_skill_row(
                    item,
                    &snap.agents,
                    snap.can_edit,
                    now,
                    idx == 0,
                    narrow,
                    cx,
                ));
            }
            section = section.child(card);
            if remaining > 0 {
                let label = if t.zh {
                    format!("展开更多技能（剩余 {remaining} 项）")
                } else {
                    format!("Show more skills ({remaining} remaining)")
                };
                section = section.child(
                    row().w_full().justify_center().child(
                        button_base(
                            "skills-installed-show-more",
                            label,
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let cur = this
                                .live_market
                                .skills
                                .installed_visible_limit
                                .max(INITIAL_INSTALLED_VISIBLE);
                            this.live_market.skills.installed_visible_limit =
                                cur.saturating_add(INITIAL_INSTALLED_VISIBLE);
                            cx.notify();
                        })),
                    ),
                );
            }
            return section;
        }

        // Grouped buckets (Use or Publisher) with progressive row budget
        let limit = self
            .live_market
            .skills
            .installed_visible_limit
            .max(INITIAL_INSTALLED_VISIBLE);
        let mut rendered_rows = 0usize;
        let mut hidden_rows = 0usize;
        let buckets = self.build_skill_buckets(&filtered, group_by);
        for bucket in buckets {
            let open = !query.is_empty()
                || self
                    .live_market
                    .skills
                    .group_overrides
                    .get(&bucket.id)
                    .copied()
                    .unwrap_or(true);
            let bid = bucket.id.clone();
            let mut group_card = card_surface(t).w_full();
            group_card = group_card.child(
                row()
                    .id(SharedString::from(format!("skill-grp-{}", bucket.id)))
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(8.))
                    .when(query.is_empty(), |header| {
                        header
                            .role(gpui::Role::Button)
                            .aria_label(bucket.label.clone())
                            .aria_expanded(open)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.bg(t.c("bg-selected")))
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_market
                                    .skills
                                    .group_overrides
                                    .insert(bid.clone(), !open);
                                cx.notify();
                            }))
                            .child(icon(
                                if open {
                                    "ArrowDown01Icon"
                                } else {
                                    "ArrowRight01Icon"
                                },
                                14.,
                                t.c("shell-muted"),
                            ))
                    })
                    .when_some(bucket.dot_token, |r, tok| {
                        r.child(div().size(px(8.)).rounded(px(999.)).bg(t.c(tok)))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(text_medium(&bucket.label))
                            .text_color(t.c("shell-strong"))
                            .child(bucket.label.clone()),
                    )
                    .child(status_pill(
                        t,
                        bucket.items.len().to_string(),
                        PillTone::Neutral,
                    )),
            );
            if open {
                let budget = limit.saturating_sub(rendered_rows);
                let take_n = bucket.items.len().min(budget);
                hidden_rows = hidden_rows.saturating_add(bucket.items.len().saturating_sub(take_n));
                for item in bucket.items.into_iter().take(take_n) {
                    rendered_rows += 1;
                    group_card = group_card.child(self.render_installed_skill_row(
                        item,
                        &snap.agents,
                        snap.can_edit,
                        now,
                        false,
                        narrow,
                        cx,
                    ));
                }
            }
            section = section.child(group_card);
        }

        if hidden_rows > 0 {
            let label = if t.zh {
                format!("展开更多技能（剩余 {hidden_rows} 项）")
            } else {
                format!("Show more skills ({hidden_rows} remaining)")
            };
            section = section.child(
                row().w_full().justify_center().child(
                    button_base(
                        "skills-grouped-show-more",
                        label,
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let cur = this
                            .live_market
                            .skills
                            .installed_visible_limit
                            .max(INITIAL_INSTALLED_VISIBLE);
                        this.live_market.skills.installed_visible_limit =
                            cur.saturating_add(INITIAL_INSTALLED_VISIBLE);
                        cx.notify();
                    })),
                ),
            );
        }

        section
    }

    fn build_skill_buckets<'a>(
        &self,
        items: &[&'a InstalledSkill],
        group_by: SkillGroupBy,
    ) -> Vec<SkillBucket<'a>> {
        let t = self.theme;
        match group_by {
            SkillGroupBy::Use => {
                let mut map: BTreeMap<(usize, String), Vec<&'a InstalledSkill>> = BTreeMap::new();
                for item in items {
                    let key = (use_group_order(&item.use_group), item.use_group.clone());
                    map.entry(key).or_default().push(item);
                }
                map.into_iter()
                    .map(|((_, grp), list)| SkillBucket {
                        id: format!("use:{grp}"),
                        label: use_group_label(&grp, t).to_owned(),
                        dot_token: Some(use_group_dot_token(&grp)),
                        items: list,
                    })
                    .collect()
            }
            SkillGroupBy::Publisher => {
                let mut map: BTreeMap<String, Vec<&'a InstalledSkill>> = BTreeMap::new();
                for item in items {
                    map.entry(item.publisher.clone()).or_default().push(item);
                }
                let mut out: Vec<SkillBucket<'a>> = map
                    .into_iter()
                    .map(|(pub_name, list)| SkillBucket {
                        id: format!("pub:{pub_name}"),
                        label: pub_name,
                        dot_token: None,
                        items: list,
                    })
                    .collect();
                out.sort_by(|a, b| {
                    b.items
                        .len()
                        .cmp(&a.items.len())
                        .then(a.label.cmp(&b.label))
                });
                out
            }
            SkillGroupBy::None => Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_installed_skill_row(
        &self,
        item: &InstalledSkill,
        agent_options: &[SkillAgentOption],
        can_edit: bool,
        now: u64,
        first: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let busy = self.live_market.skills.is_skill_busy(&item.id);
        let skill_id_open = item.id.clone();
        let skill_id_toggle = item.id.clone();
        let skill_id_update = item.id.clone();
        let skill_id_sync = item.id.clone();
        let is_on = item.on;

        let source_changed = item
            .local_source
            .as_ref()
            .is_some_and(|s| s.state == "changed");
        let has_update = item.update.as_ref().is_some_and(|u| u.has_update);

        let (status_text, status_tone) = if source_changed {
            (
                t.tr("Folder changed", "本地已变更").to_owned(),
                PillTone::Info,
            )
        } else if !item.on {
            if let Some(disabled_at) = item.usage.disabled_at {
                let d = format_relative_days(disabled_at, now, t);
                let label = if t.zh {
                    format!("已停用 ({d})")
                } else {
                    format!("Off · {d}")
                };
                (label, PillTone::Neutral)
            } else {
                (t.tr("Off", "已停用").to_owned(), PillTone::Neutral)
            }
        } else if item
            .local_source
            .as_ref()
            .is_some_and(|s| s.state == "missing" || s.state == "unreadable")
        {
            (
                t.tr("Folder missing", "源目录缺失").to_owned(),
                PillTone::Warn,
            )
        } else if has_update {
            (
                t.tr("Update available", "有可用更新").to_owned(),
                PillTone::Info,
            )
        } else if let Some(used_at) = item.usage.last_used_at {
            let d = format_relative_days(used_at, now, t);
            let label = if t.zh {
                format!("使用于 {d}")
            } else {
                format!("Used {d}")
            };
            (label, PillTone::Ok)
        } else {
            (t.tr("Ready", "就绪").to_owned(), PillTone::Ok)
        };

        let who_text = format_who_can_use(&item.agents, agent_options, t);

        let mut row_el = row()
            .id(SharedString::from(format!(
                "installed-skill-row-{}",
                item.id
            )))
            .role(gpui::Role::Button)
            .aria_label(item.title.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-selected")))
            .w_full()
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .flex_wrap()
            .cursor_pointer()
            .when(!first, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .when(!item.on, |el| el.opacity(0.75))
            .hover(move |s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_market_skill_installed(skill_id_open.clone(), window, cx);
            }));

        // Tile + Title + Publisher
        row_el = row_el.child(
            row()
                .flex_1()
                .min_w(px(if narrow { 180. } else { 240. }))
                .gap(px(10.))
                .child(item_tile_sized(skill_tile_brand(&item.use_group), 36., t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(text_medium(&item.title))
                                        .text_color(t.c("shell-ink"))
                                        .truncate()
                                        .child(item.title.clone()),
                                )
                                .when(item.plugin_id.is_some(), |r| {
                                    let label = item
                                        .plugin_name
                                        .as_deref()
                                        .filter(|s| !s.is_empty())
                                        .map(|name| {
                                            if t.zh {
                                                format!("插件 · {name}")
                                            } else {
                                                format!("Plugin · {name}")
                                            }
                                        })
                                        .unwrap_or_else(|| t.tr("Plugin", "插件").to_owned());
                                    r.child(status_pill(t, label, PillTone::Neutral))
                                })
                                .when(item.plugin_off, |r| {
                                    r.child(status_pill(
                                        t,
                                        t.tr("Plugin off", "所属插件已停用"),
                                        PillTone::Warn,
                                    ))
                                }),
                        )
                        .child(
                            row()
                                .gap(px(5.))
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(item.publisher.clone())
                                .when(item.verified, |r| r.child(verified_badge(t)))
                                .when(
                                    !item.origin_label.is_empty()
                                        && item.origin_label != item.publisher,
                                    |r| r.child("·").child(item.origin_label.clone()),
                                ),
                        ),
                ),
        );

        // Who can use column
        if !narrow {
            row_el = row_el.child(
                row()
                    .w(px(150.))
                    .gap(px(5.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(icon("UserMultiple02Icon", 13., t.c("shell-faint")))
                    .child(div().truncate().child(who_text)),
            );
        }

        // Status + Inline action + Toggle switch
        let plugin_off = item.plugin_off;
        let mut right = row()
            .max_w_full()
            .flex_wrap()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(status_pill(t, status_text, status_tone));

        if source_changed && can_edit {
            right = right.child(
                button_base(
                    SharedString::from(format!("skill-row-sync-{}", item.id)),
                    t.tr("Sync", "同步"),
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |b| b.opacity(0.5).cursor_default().tab_stop(false))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !busy {
                        this.request_skills_sync_local(vec![(skill_id_sync.clone(), None)], cx);
                    }
                })),
            );
        } else if has_update && can_edit && item.can_update {
            right = right.child(
                button_base(
                    SharedString::from(format!("skill-row-update-{}", item.id)),
                    t.tr("Update", "更新"),
                    Some("Download01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |b| b.opacity(0.5).cursor_default().tab_stop(false))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !busy {
                        this.request_skills_update(skill_id_update.clone(), cx);
                    }
                })),
            );
        }

        if can_edit {
            right = right.child(
                toggle_switch(
                    SharedString::from(format!("skill-toggle-{}", item.id)),
                    is_on,
                    t,
                )
                .when(busy || plugin_off, |sw| sw.opacity(0.45))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !plugin_off && !busy {
                        this.request_skills_set_enabled(skill_id_toggle.clone(), !is_on, cx);
                    }
                })),
            );
        }

        row_el.child(right)
    }

    fn render_recent_updates_section(
        &self,
        updates: &[SkillRecentUpdate],
        can_edit: bool,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = t.tr("Updated in the last 7 days", "近 7 天已更新（可回滚）");
        let mut card = card_surface(t).w_full();
        for (idx, entry) in updates.iter().enumerate() {
            let sid = entry.id.clone();
            let sid_open = entry.id.clone();
            let busy = self.live_market.skills.is_skill_busy(&entry.id);
            let when = format_relative_days(entry.updated_at, now, t);
            let ver_text = match (&entry.from_version, &entry.to_version) {
                (Some(from), Some(to)) => format!("{from} → {to} · {when}"),
                (_, Some(to)) => format!("→ {to} · {when}"),
                _ => when,
            };
            card = card.child(
                row()
                    .id(SharedString::from(format!("skill-recent-row-{}", entry.id)))
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(idx > 0, |r| {
                        r.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_market_skill_installed(sid_open.clone(), window, cx);
                    }))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&entry.name))
                                    .text_color(t.c("shell-ink"))
                                    .child(entry.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(ver_text),
                            ),
                    )
                    .when(can_edit, |r| {
                        r.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    button_base(
                                        SharedString::from(format!("skill-rollback-{}", entry.id)),
                                        t.tr("Roll back", "回滚"),
                                        Some("ArrowReloadHorizontalIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.request_skills_rollback(sid.clone(), cx);
                                        },
                                    )),
                                ),
                        )
                    }),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(heading))
                            .text_color(t.c("shell-strong"))
                            .child(heading),
                    )
                    .child(status_pill(t, updates.len().to_string(), PillTone::Neutral)),
            )
            .child(card)
    }

    fn render_external_skills_section(
        &self,
        external: &[ExternalSkillItem],
        agent_options: &[SkillAgentOption],
        can_edit: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = t.tr("Found elsewhere", "在其他智能体目录中发现");
        let mut card = card_surface(t).w_full();
        for (idx, item) in external.iter().enumerate() {
            let handle = item.handle.clone();
            let busy = self.live_market.skills.is_external_busy(&item.handle);
            let mut agent_marks = row().gap(px(4.));
            for id in item.agents.iter().take(3) {
                agent_marks = agent_marks.child(agent_mark(id, 14., t));
            }
            let names: Vec<&str> = item
                .agents
                .iter()
                .map(|id| {
                    agent_options
                        .iter()
                        .find(|a| a.id == *id)
                        .map(|a| a.name.as_str())
                        .unwrap_or(id.as_str())
                })
                .collect();

            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(10.))
                    .when(idx > 0, |r| {
                        r.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(if narrow { 180. } else { 240. }))
                            .gap(px(10.))
                            .child(item_tile_sized(skill_tile_brand("other"), 34., t))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(text_medium(&item.title))
                                            .text_color(t.c("shell-ink"))
                                            .child(item.title.clone()),
                                    )
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(6.))
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(item.folder_short.clone())
                                            .child("·")
                                            .child(agent_marks)
                                            .child(names.join(", ")),
                                    ),
                            ),
                    )
                    .when(can_edit, |r| {
                        r.child(
                            button_base(
                                SharedString::from(format!("skill-ext-import-{}", item.handle)),
                                if busy {
                                    t.tr("Importing…", "导入中…")
                                } else {
                                    t.tr("Import", "导入")
                                },
                                Some("Download01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_skills_import_external(
                                        handle.clone(),
                                        Default::default(),
                                        "check",
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(text_medium(heading))
                                    .text_color(t.c("shell-strong"))
                                    .child(heading),
                            )
                            .child(status_pill(t, external.len().to_string(), PillTone::Info))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Import into Oinas to share with all agents.",
                                        "导入至 Oinas 托管库后可供全部智能体使用。",
                                    )),
                            ),
                    )
                    .when(can_edit && external.len() > 1, |r| {
                        r.child(
                            button_base(
                                "skills-import-external-all",
                                t.tr("Import all", "全部导入"),
                                Some("Download01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_skills_import_external_all(cx);
                            })),
                        )
                    }),
            )
            .child(card)
    }

    fn render_terminal_sync_section(
        &self,
        rows: &[SkillTerminalRow],
        agent_options: &[SkillAgentOption],
        can_edit: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = t.tr("Sync to terminal CLIs", "同步到终端命令行目录");
        let mut card = card_surface(t).w_full();
        for (idx, item) in rows.iter().enumerate() {
            let aid = item.agent_id.clone();
            let on = item.on;
            let busy = self.live_market.skills.is_terminal_busy(&item.agent_id);
            let name = agent_options
                .iter()
                .find(|a| a.id == item.agent_id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| item.agent_id.clone());

            let sync_pill = if item.error.is_some() {
                status_pill(t, t.tr("Error", "异常"), PillTone::Bad)
            } else if !item.on {
                status_pill(t, t.tr("Off", "未开启"), PillTone::Neutral)
            } else if t.zh {
                status_pill(t, format!("已同步 {}", item.synced_count), PillTone::Ok)
            } else {
                status_pill(t, format!("{} synced", item.synced_count), PillTone::Ok)
            };

            card = card.child(
                col()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(6.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w(px(if narrow { 180. } else { 240. }))
                                    .gap(px(10.))
                                    .child(agent_mark(&item.agent_id, 18., t))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(&name))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-muted"))
                                                    .truncate()
                                                    .child(item.dir_short.clone()),
                                            ),
                                    ),
                            )
                            .child(row().gap(px(10.)).child(sync_pill).when(can_edit, |r| {
                                r.child(
                                    toggle_switch(
                                        SharedString::from(format!(
                                            "skill-term-toggle-{}",
                                            item.agent_id
                                        )),
                                        on,
                                        t,
                                    )
                                    .when(busy, |sw| sw.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_skills_set_terminal_sync(
                                                aid.clone(),
                                                !on,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })),
                    )
                    .when(!item.conflicts.is_empty(), |c| {
                        c.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-amber"))
                                .child(if t.zh {
                                    format!("已保护跳过用户原有目录：{}", item.conflicts.join(", "))
                                } else {
                                    format!(
                                        "Skipped existing user folders: {}",
                                        item.conflicts.join(", ")
                                    )
                                }),
                        )
                    })
                    .when_some(item.error.clone(), |c, err| {
                        c.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-red"))
                                .child(err),
                        )
                    }),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(
                col()
                    .gap(px(2.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("ComputerTerminal01Icon", 15., t.c("shell-ink")))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(text_medium(heading))
                                    .text_color(t.c("shell-strong"))
                                    .child(heading),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Symlinks enabled Oinas skills into each terminal CLI's skills folder without overwriting your own files.",
                                "将已启用的托管技能以受管软链同步到对应终端 CLI 的 skills 目录，绝不覆盖用户自有文件。",
                            )),
                    ),
            )
            .child(card)
    }

    fn render_builtin_skills_section(
        &self,
        builtin: &[BuiltinSkillItem],
        can_edit: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = t.tr("Built into Oinas", "Oinas 内置技能");
        let mut card = card_surface(t).w_full();
        for (idx, item) in builtin.iter().enumerate() {
            let open_name = item.name.clone();
            let toggle_name = item.name.clone();
            let enabled = item.enabled;
            let locked = item.disabled_by_group;
            let busy = self.live_market.skills.is_builtin_busy(&item.name);

            card = card.child(
                row()
                    .id(SharedString::from(format!(
                        "builtin-skill-row-{}",
                        item.name
                    )))
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(idx > 0, |r| {
                        r.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_market_skill_builtin(open_name.clone(), window, cx);
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(if narrow { 180. } else { 240. }))
                            .gap(px(10.))
                            .child(item_tile_sized(skill_tile_brand("docs"), 34., t))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(&item.title))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(item.title.clone()),
                                            )
                                            .child(status_pill(
                                                t,
                                                t.tr("Built-in", "内置"),
                                                PillTone::Accent,
                                            ))
                                            .when(locked, |r| {
                                                r.child(status_pill(
                                                    t,
                                                    t.tr("Group off", "能力组已关"),
                                                    PillTone::Warn,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .truncate()
                                            .child(item.description.clone()),
                                    ),
                            ),
                    )
                    .when(can_edit, |r| {
                        r.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    toggle_switch(
                                        SharedString::from(format!(
                                            "builtin-skill-toggle-{}",
                                            item.name
                                        )),
                                        enabled,
                                        t,
                                    )
                                    .when(locked || busy, |sw| sw.opacity(0.45))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if !locked && !busy {
                                                this.request_skills_set_builtin_enabled(
                                                    toggle_name.clone(),
                                                    !enabled,
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                ),
                        )
                    }),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(heading))
                            .text_color(t.c("shell-strong"))
                            .child(heading),
                    )
                    .child(status_pill(t, builtin.len().to_string(), PillTone::Neutral)),
            )
            .child(card)
    }

    fn render_skills_detail_page(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let back_bar = row().w_full().justify_between().child(
            button_base(
                "skills-detail-back",
                t.tr("Back to Skills", "返回技能列表"),
                Some("ArrowLeft01Icon"),
                BtnVariant::Ghost,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus.focus(window, cx);
                this.live_market.skills.active_detail = None;
                this.live_market.skills.parse_job = None;
                this.live_market.skills.detail = None;
                this.live_market.skills.detail_error = None;
                cx.notify();
            })),
        );

        if self.live_market.skills.is_detail_loading() && self.live_market.skills.detail.is_none() {
            return col().w_full().gap(px(14.)).child(back_bar).child(
                card_surface(t).w_full().p(px(24.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading skill details…", "正在加载技能详情…")),
                ),
            );
        }

        if let Some(ref code) = self.live_market.skills.detail_error {
            return col().w_full().gap(px(14.)).child(back_bar).child(
                card_surface(t).w_full().p(px(20.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("tone-red"))
                        .child(market_error_label(code, t)),
                ),
            );
        }

        let Some(ref detail) = self.live_market.skills.detail else {
            return col().w_full().gap(px(14.)).child(back_bar);
        };

        if detail.missing {
            return col().w_full().gap(px(14.)).child(back_bar).child(
                card_surface(t).w_full().p(px(24.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("This skill is no longer available.", "该技能已不可用。")),
                ),
            );
        }

        self.render_skill_detail_content(detail, back_bar, narrow, cx)
    }

    fn render_skill_detail_content(
        &self,
        detail: &SkillDetailResponse,
        back_bar: Div,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.skills.is_skill_busy(&detail.id);
        let can_edit = self
            .live_market
            .skills
            .snapshot
            .as_ref()
            .is_none_or(|s| s.can_edit);

        // Hero action controls
        let mut hero_actions = row().flex_wrap().gap(px(8.));

        if let Some(ref installed) = detail.installed {
            let sid = installed.id.clone();
            let title = installed.title.clone();
            let on = installed.on;

            if detail.update.as_ref().is_some_and(|u| u.has_update)
                && can_edit
                && installed.can_update
            {
                let u_id = sid.clone();
                hero_actions = hero_actions.child(
                    button_base(
                        "skill-detail-update",
                        t.tr("Update now", "立即更新"),
                        Some("Download01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_skills_update(u_id.clone(), cx);
                    })),
                );
            } else if can_edit && installed.can_update {
                let c_id = sid.clone();
                hero_actions = hero_actions.child(
                    button_base(
                        "skill-detail-check-update",
                        t.tr("Check updates", "检查更新"),
                        Some("ArrowReloadHorizontalIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_skills_check_single_update(c_id.clone(), cx);
                    })),
                );
            }

            if installed.source == "local" && can_edit {
                let s_id = sid.clone();
                let changed = detail
                    .local_source
                    .as_ref()
                    .is_some_and(|s| s.state == "changed");
                hero_actions = hero_actions.child(
                    button_base(
                        "skill-detail-sync-local",
                        t.tr("Sync folder", "同步目录"),
                        Some("RefreshIcon"),
                        if changed {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_skills_sync_local(vec![(s_id.clone(), None)], cx);
                    })),
                );
            } else if installed.can_reload && can_edit {
                let r_id = sid.clone();
                hero_actions = hero_actions.child(
                    button_base(
                        "skill-detail-reload",
                        t.tr("Reload", "重读"),
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_skills_reload(r_id.clone(), cx);
                    })),
                );
            }

            if can_edit {
                let t_id = sid.clone();
                let plugin_off = installed.plugin_off;
                hero_actions = hero_actions.child(
                    toggle_switch("skill-detail-enabled", on, t)
                        .when(busy || plugin_off, |sw| sw.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !plugin_off && !busy {
                                this.request_skills_set_enabled(t_id.clone(), !on, cx);
                            }
                        })),
                );
            }

            if installed.can_remove && can_edit {
                let rm_id = sid;
                hero_actions = hero_actions.child(
                    button_base(
                        "skill-detail-remove",
                        t.tr("Remove", "卸载"),
                        Some("Delete02Icon"),
                        BtnVariant::Danger,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.skills.dialog = Some(ActiveDialog::UninstallConfirm {
                            skill_id: rm_id.clone(),
                            title: title.clone(),
                        });
                        cx.notify();
                    })),
                );
            }
        } else if let Some(ref builtin) = detail.builtin {
            let name = builtin.name.clone();
            let on = builtin.enabled;
            let locked = builtin.disabled_by_group;
            if can_edit {
                hero_actions = hero_actions.child(
                    toggle_switch("skill-detail-builtin-toggle", on, t)
                        .when(locked, |sw| sw.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !locked {
                                this.request_skills_set_builtin_enabled(name.clone(), !on, cx);
                            }
                        })),
                );
            }
        } else if detail.can_install {
            hero_actions = hero_actions.child(
                button_base(
                    "skill-detail-install",
                    if busy {
                        t.tr("Installing…", "安装中…")
                    } else {
                        t.tr("Install", "安装")
                    },
                    Some("Download01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .when(busy, |b| b.opacity(0.55))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_install_confirm_from_detail(cx);
                })),
            );
        }

        let hero = row()
            .w_full()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(14.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(240.))
                    .items_start()
                    .gap(px(14.))
                    .child(item_tile(skill_tile_brand("docs"), true, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(text_medium(&detail.title))
                                            .text_color(t.c("shell-strong"))
                                            .child(detail.title.clone()),
                                    )
                                    .when(detail.official || detail.trust == "verified", |r| {
                                        r.child(verified_badge(t))
                                    })
                                    .child(status_pill(t, t.tr("Skill", "技能"), PillTone::Neutral))
                                    .when_some(
                                        detail.installed.as_ref().and_then(|s| {
                                            if s.plugin_id.is_some() {
                                                Some((s.plugin_name.clone(), s.plugin_off))
                                            } else {
                                                None
                                            }
                                        }),
                                        |r, (pname, poff)| {
                                            let label = pname
                                                .as_deref()
                                                .filter(|s| !s.is_empty())
                                                .map(|name| {
                                                    if t.zh {
                                                        format!("来自插件 · {name}")
                                                    } else {
                                                        format!("From plugin · {name}")
                                                    }
                                                })
                                                .unwrap_or_else(|| {
                                                    t.tr("From plugin", "来自插件").to_owned()
                                                });
                                            r.child(status_pill(t, label, PillTone::Neutral)).when(
                                                poff,
                                                |r2| {
                                                    r2.child(status_pill(
                                                        t,
                                                        t.tr(
                                                            "Plugin off · enable plugin to use",
                                                            "所属插件已停用 · 开启插件后可用",
                                                        ),
                                                        PillTone::Warn,
                                                    ))
                                                },
                                            )
                                        },
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(format!(
                                        "{} · {}",
                                        detail.publisher, detail.source_label
                                    )),
                            )
                            .when(!detail.description.is_empty(), |c| {
                                c.child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(13.5))
                                        .line_height(px(20.))
                                        .text_color(t.c("shell-text"))
                                        .child(detail.description.clone()),
                                )
                            }),
                    ),
            )
            .child(hero_actions);

        // Facts strip
        let facts = row()
            .w_full()
            .flex_wrap()
            .gap(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(detail_fact(
                t.tr("Version", "版本"),
                detail.version.clone().unwrap_or_else(|| "—".to_owned()),
                t,
            ))
            .child(detail_fact(
                t.tr("License", "许可证"),
                detail.license.clone().unwrap_or_else(|| "—".to_owned()),
                t,
            ))
            .child(detail_fact(
                t.tr("Source", "来源"),
                detail.source_label.clone(),
                t,
            ))
            .child(detail_fact(
                t.tr("Pre-approved tools", "预授权工具"),
                if detail.allowed_tools.is_empty() {
                    t.tr("Instructions only", "仅文档指令").to_owned()
                } else {
                    detail.allowed_tools.len().to_string()
                },
                t,
            ));

        // Main column: conflict warning + SKILL.md + file tree
        let mut main_col = col().flex_1().min_w(px(260.)).gap(px(14.));

        if let Some(ref conflict) = detail.name_conflict {
            main_col = main_col.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(icon("Alert02Icon", 15., t.c("tone-amber")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-amber"))
                            .child(if t.zh {
                                format!(
                                    "已存在同名技能「{}」（来源：{}），智能体同一名称仅加载一份。",
                                    conflict.name, conflict.origin_label
                                )
                            } else {
                                format!(
                                    "A skill named \"{}\" is already installed ({}). Agents keep only one per name.",
                                    conflict.name, conflict.origin_label
                                )
                            }),
                    ),
            );
        }

        if let Some(ref about) = detail.about
            && !about.is_empty()
        {
            let about_remaining = self.live_market.skills.detail_about_md.remaining_blocks();
            let mut about_card = card_surface(t)
                .w_full()
                .p(px(14.))
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(text_medium(t.tr("About", "介绍")))
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("About", "介绍")),
                )
                .child(render_cached_markdown(
                    "skill-about",
                    &self.live_market.skills.detail_about_md,
                    t,
                ));
            if about_remaining > 0 {
                let more_label = if t.zh {
                    format!("展开剩余内容（还有 {about_remaining} 段）")
                } else {
                    format!("Show more ({about_remaining} more blocks)")
                };
                about_card = about_card.child(
                    row().w_full().justify_start().child(
                        button_base(
                            "skill-about-show-more",
                            more_label,
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.detail_about_md.show_more();
                            cx.notify();
                        })),
                    ),
                );
            }
            main_col = main_col.child(about_card);
        }

        if !detail.markdown.is_empty() || !detail.files.is_empty() {
            let expanded = self.live_market.skills.detail_files_expanded;
            let chunk_loading = self.live_market.skills.is_detail_chunk_loading();
            let total_file_count = detail.files_total_count.max(detail.files.len());
            let total_bytes: u64 = detail.files.iter().map(|f| f.size).sum();
            let mut md_card = card_surface(t).w_full().p(px(14.)).gap(px(10.)).child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("File02Icon", 15., t.c("shell-ink")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child("SKILL.md"),
                            ),
                    )
                    .when(total_file_count > 0, |r| {
                        r.child(
                            button_base(
                                "skill-detail-toggle-files",
                                if expanded {
                                    t.tr("Hide files", "收起文件清单")
                                } else {
                                    t.tr("Show files", "展开文件清单")
                                },
                                Some("File01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.skills.detail_files_expanded =
                                    !this.live_market.skills.detail_files_expanded;
                                cx.notify();
                            })),
                        )
                    }),
            );

            if !detail.markdown.is_empty() {
                md_card = md_card.child(
                    col()
                        .w_full()
                        .min_w_0()
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(render_cached_markdown(
                            "skill-md",
                            &self.live_market.skills.detail_md,
                            t,
                        )),
                );

                let remaining_blocks = self.live_market.skills.detail_md.remaining_blocks();
                if remaining_blocks > 0 {
                    let more_label = if t.zh {
                        format!("展开更多正文（还有 {remaining_blocks} 段）")
                    } else {
                        format!("Show more ({remaining_blocks} more blocks)")
                    };
                    md_card = md_card.child(
                        row().w_full().justify_start().child(
                            button_base(
                                "skill-md-show-more",
                                more_label,
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.skills.detail_md.show_more();
                                cx.notify();
                            })),
                        ),
                    );
                } else if detail.has_more_markdown
                    && let Some(target) = self.live_market.skills.active_detail.clone()
                {
                    let offset = detail.markdown_loaded_bytes;
                    let total_md = detail.markdown_total_bytes.max(offset);
                    let load_label = if chunk_loading {
                        t.tr("Loading next chunk…", "正在分批加载…").to_owned()
                    } else if t.zh {
                        format!(
                            "加载剩余 SKILL.md（已加载 {} / {}）",
                            format_bytes(offset as u64),
                            format_bytes(total_md as u64)
                        )
                    } else {
                        format!(
                            "Load more SKILL.md ({} / {})",
                            format_bytes(offset as u64),
                            format_bytes(total_md as u64)
                        )
                    };
                    md_card = md_card.child(
                        row().w_full().justify_start().child(
                            button_base(
                                "skill-md-load-chunk",
                                load_label,
                                Some("Download01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(chunk_loading, |b| b.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_skills_detail_chunk(
                                        target.clone(),
                                        Some(offset),
                                        None,
                                        cx,
                                    );
                                },
                            )),
                        ),
                    );
                }
            }

            if expanded && !detail.files.is_empty() {
                let files_limit = self
                    .live_market
                    .skills
                    .detail_files_visible
                    .max(INITIAL_FILES_VISIBLE);
                let shown_files = detail.files.len().min(files_limit);
                let mut tree = col()
                    .id("skill-detail-files-scroll")
                    .w_full()
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .gap(px(4.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"));
                for file in &detail.files[..shown_files] {
                    tree = tree.child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(icon("File01Icon", 12., t.c("shell-muted")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-ink"))
                                            .truncate()
                                            .child(file.path.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-muted"))
                                    .child(format_bytes(file.size)),
                            ),
                    );
                }
                md_card = md_card.child(tree);

                if detail.files.len() > shown_files {
                    let rem = detail.files.len() - shown_files;
                    let label = if t.zh {
                        format!("展开更多文件（已载入中还有 {rem} 个）")
                    } else {
                        format!("Show more files ({rem} more loaded)")
                    };
                    md_card = md_card.child(
                        row().w_full().justify_start().child(
                            button_base(
                                "skill-files-show-more",
                                label,
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let cur = this
                                    .live_market
                                    .skills
                                    .detail_files_visible
                                    .max(INITIAL_FILES_VISIBLE);
                                this.live_market.skills.detail_files_visible =
                                    cur.saturating_add(100);
                                cx.notify();
                            })),
                        ),
                    );
                } else if detail.has_more_files
                    && let Some(target) = self.live_market.skills.active_detail.clone()
                {
                    let next_offset = detail.files.len();
                    let label = if chunk_loading {
                        t.tr("Loading files…", "正在加载文件列表…").to_owned()
                    } else if t.zh {
                        format!("分批加载更多文件（{next_offset} / {total_file_count}）")
                    } else {
                        format!("Load more files ({next_offset} / {total_file_count})")
                    };
                    md_card = md_card.child(
                        row().w_full().justify_start().child(
                            button_base(
                                "skill-files-load-chunk",
                                label,
                                Some("File01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(chunk_loading, |b| b.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_skills_detail_chunk(
                                        target.clone(),
                                        None,
                                        Some(next_offset),
                                        cx,
                                    );
                                },
                            )),
                        ),
                    );
                }
            }

            let mut foot_parts = format!(
                "{} {} · {}",
                total_file_count,
                t.tr("files", "个文件"),
                format_bytes(total_bytes)
            );
            if detail.truncated {
                foot_parts.push_str(t.tr(
                    " · capped at host limit (256 KiB / 500 files)",
                    " · 已达宿主上限（256 KiB / 500 文件）",
                ));
            }
            md_card = md_card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(foot_parts),
            );

            main_col = main_col.child(md_card);
        }

        // Side column: Who can use (per-agent switches), Allowed tools, Local source note, Rollback card
        let mut side_col = col()
            .gap(px(12.))
            .map(|c| if narrow { c.w_full() } else { c.w(px(290.)) });

        if let Some(ref installed) = detail.installed
            && !detail.agents.is_empty()
        {
            let mut agents_card = card_surface(t).w_full().p(px(12.)).gap(px(8.)).child(
                div()
                    .text_size(px(13.))
                    .font_weight(text_medium(t.tr("Who can use", "可用智能体")))
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Who can use", "可用智能体")),
            );
            for agent in &detail.agents {
                let checked = installed.agents.includes(&agent.id);
                let sid = installed.id.clone();
                let next_agents = installed.agents.toggled(&agent.id, &detail.agents);
                agents_card = agents_card.child(
                    row()
                        .w_full()
                        .justify_between()
                        .py(px(4.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(agent_mark(&agent.id, 15., t))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(agent.name.clone()),
                                ),
                        )
                        .when(can_edit, |r| {
                            r.child(
                                toggle_switch(
                                    SharedString::from(format!("skill-agent-sw-{}", agent.id)),
                                    checked,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_skills_set_agents(
                                            sid.clone(),
                                            next_agents.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                );
            }
            agents_card = agents_card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(if installed.agents.is_all() {
                        t.tr(
                            "New agents added later also receive this skill.",
                            "后续新增的智能体也会自动加载此技能。",
                        )
                    } else {
                        t.tr(
                            "Only selected agents receive this skill.",
                            "仅已勾选的智能体会加载此技能。",
                        )
                    }),
            );
            side_col = side_col.child(agents_card);
        }

        if !detail.allowed_tools.is_empty() {
            let mut tools_card = card_surface(t).w_full().p(px(12.)).gap(px(6.)).child(
                row()
                    .gap(px(6.))
                    .child(icon("Shield01Icon", 14., t.c("tone-amber")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(t.tr("Pre-approved tools", "预授权工具")))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Pre-approved tools", "预授权工具")),
                    ),
            );
            for tool in &detail.allowed_tools {
                tools_card = tools_card.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(t.c("bg-code-block"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.5))
                        .text_color(t.c("shell-ink"))
                        .child(tool.clone()),
                );
            }
            side_col = side_col.child(tools_card);
        }

        if let Some(ref installed) = detail.installed
            && installed.source == "local"
        {
            let mut local_card = card_surface(t)
                .w_full()
                .p(px(12.))
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("Folder01Icon", 14., t.c("shell-ink")))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(t.tr("Source folder", "本地源目录")))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Source folder", "本地源目录")),
                        ),
                )
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.5))
                        .whitespace_normal()
                        .text_color(t.c("shell-muted"))
                        .child(installed.origin_label.clone()),
                );
            if let Some(ref src) = detail.local_source
                && src.state != "same"
            {
                let note = match src.state.as_str() {
                    "changed" => src.problem.clone().unwrap_or_else(|| {
                        t.tr(
                            "Files in this folder changed. Sync to update the managed copy.",
                            "源目录文件已变更，点击“同步目录”可更新托管副本。",
                        )
                        .to_owned()
                    }),
                    "missing" => t
                        .tr(
                            "The original folder is no longer available on disk.",
                            "磁盘上已找不到原本地目录。",
                        )
                        .to_owned(),
                    _ => src.problem.clone().unwrap_or_else(|| {
                        t.tr(
                            "Could not read the original folder.",
                            "无法读取原本地目录。",
                        )
                        .to_owned()
                    }),
                };
                local_card = local_card.child(
                    div()
                        .text_size(px(11.5))
                        .whitespace_normal()
                        .text_color(if src.state == "changed" && src.problem.is_none() {
                            t.c("info")
                        } else {
                            t.c("tone-amber")
                        })
                        .child(note),
                );
            }
            side_col = side_col.child(local_card);
        }

        if let Some(ref recent) = detail.recent_update {
            let rb_id = recent.id.clone();
            side_col = side_col.child(
                card_surface(t)
                    .w_full()
                    .p(px(12.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(t.tr("Recent update", "最近更新")))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Recent update", "最近更新")),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(format!(
                                "{} → {}",
                                recent.from_version.as_deref().unwrap_or("—"),
                                recent.to_version.as_deref().unwrap_or("—")
                            )),
                    )
                    .when(can_edit, |c| {
                        c.child(
                            button_base(
                                "skill-detail-rollback",
                                t.tr("Roll back to previous version", "回滚到上一版本"),
                                Some("ArrowReloadHorizontalIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_skills_rollback(rb_id.clone(), cx);
                                },
                            )),
                        )
                    }),
            );
        }

        let columns = if narrow {
            col().w_full().gap(px(14.)).child(main_col).child(side_col)
        } else {
            row()
                .w_full()
                .items_start()
                .gap(px(16.))
                .child(main_col)
                .child(side_col)
        };

        col()
            .w_full()
            .gap(px(14.))
            .child(back_bar)
            .child(hero)
            .child(facts)
            .child(columns)
    }
}

fn detail_fact(label: &'static str, value: String, t: Theme) -> Div {
    col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("shell-faint"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(text_medium(&value))
                .text_color(t.c("shell-ink"))
                .child(value),
        )
}
