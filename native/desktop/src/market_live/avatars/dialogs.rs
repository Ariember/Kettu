//! Overlay dialogs for Marketplace Bot Avatar Packs (`crate::market_live::avatars`):
//! - Installed pack detail & 5-state 56/38/22px scale comparison + remove / apply / open Bot
//! - Community listing detail & 5-state preview + one-click install
//! - Local folder installer with Tier-1 validation problem breakdown
//! - Bot avatar chooser (open Bot settings or apply character directly with palette)

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, MouseButton, Stateful, Window, div, px};

use crate::{
    Page, Workbench,
    bots_live::{avatar::render_bot_avatar, palette_from_wire},
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, kettu_input,
        status_pill, text_medium, verified_badge,
    },
    market_live::market_error_label,
    pages::kit::BotPalette,
    ui::{Theme, col, icon, row},
};

use super::model::{
    ActiveDialog, AvatarProblem, AvatarState, BotChooserMode, InstalledAvatarPack, format_publisher,
};
use super::view::{AvatarTileSpec, render_avatar_tile, render_state_dots_bar};

fn render_backdrop(t: Theme, card: Div, cx: &mut Context<Workbench>) -> Stateful<Div> {
    div()
        .id("market-avatars-dialog-backdrop")
        .absolute()
        .inset_0()
        .bg(t
            .c("shell-strong")
            .opacity(if t.dark { 0.56 } else { 0.34 }))
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            if !this.live_market.avatars.is_busy() {
                this.live_market.avatars.dialog = None;
                cx.notify();
            }
        }))
        .child(
            card.id("market-avatars-dialog-card")
                .shadow(float_shadow(t))
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation()),
        )
}

impl Workbench {
    pub(super) fn render_avatars_active_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let dialog = self.live_market.avatars.dialog.clone()?;
        let t = self.theme;
        match dialog {
            ActiveDialog::InstalledDetail {
                pack_id,
                state,
                selected_avatar_id,
            } => {
                let pack = self
                    .live_market
                    .avatars
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.installed.iter().find(|p| p.id == pack_id))
                    .cloned()?;
                Some(render_backdrop(
                    t,
                    self.render_installed_detail_card(&pack, state, selected_avatar_id, cx),
                    cx,
                ))
            }
            ActiveDialog::CommunityDetail {
                listing_id,
                state,
                selected_avatar_id,
            } => Some(render_backdrop(
                t,
                self.render_community_detail_card(&listing_id, state, selected_avatar_id, cx),
                cx,
            )),
            ActiveDialog::AddFolder {
                picking,
                problems,
                error,
            } => {
                let input = self.ensure_avatars_folder_input(window, cx);
                Some(render_backdrop(
                    t,
                    self.render_add_folder_card(&input, picking, &problems, error.as_deref(), cx),
                    cx,
                ))
            }
            ActiveDialog::BotChooser { mode } => Some(render_backdrop(
                t,
                self.render_bot_chooser_card(mode, cx),
                cx,
            )),
        }
    }

    fn render_installed_detail_card(
        &self,
        pack: &InstalledAvatarPack,
        state: AvatarState,
        selected_avatar_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active_av = selected_avatar_id
            .as_deref()
            .and_then(|aid| pack.avatars.iter().find(|a| a.id == aid))
            .or_else(|| pack.avatars.first());
        let has_bots = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.bots.is_empty());
        let removing = self.live_market.avatars.is_removing_pack(&pack.id);

        let desc = if !pack.description.is_empty() {
            pack.description.clone()
        } else if t.zh {
            format!(
                "{} 个角色 · {} 种状态",
                pack.avatars.len(),
                pack.states.len().max(1)
            )
        } else {
            format!(
                "{} avatars · {} states",
                pack.avatars.len(),
                pack.states.len().max(1)
            )
        };

        let mut char_grid = row().flex_wrap().gap(px(8.));
        for (idx, av) in pack.avatars.iter().enumerate() {
            let selected = active_av.is_some_and(|cur| cur.id == av.id);
            let im = self.resolve_installed_avatar_image(&pack.id, av, state);
            let pid = pack.id.clone();
            let aid = av.id.clone();
            char_grid = char_grid.child(
                col()
                    .id(("market-avatars-detail-char", idx))
                    .items_center()
                    .gap(px(5.))
                    .p(px(8.))
                    .w(px(86.))
                    .rounded(px(10.))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if selected {
                        t.c("focus")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if selected {
                        t.c("bg-selected")
                    } else {
                        t.c("shell-card")
                    })
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ActiveDialog::InstalledDetail {
                            selected_avatar_id, ..
                        }) = &mut this.live_market.avatars.dialog
                        {
                            *selected_avatar_id = Some(aid.clone());
                        }
                        let _ = this.request_avatar_pack_bundle(pid.clone(), aid.clone(), cx);
                        cx.notify();
                    }))
                    .child(render_avatar_tile(
                        AvatarTileSpec {
                            image: im,
                            fallback_name: &av.name,
                            tinted: av.is_tinted(),
                            palette: av.palette_or(BotPalette::Indigo),
                            state,
                            size_px: 54.,
                            show_mark: true,
                        },
                        t,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .truncate()
                            .child(av.name.clone()),
                    ),
            );
        }

        let pid_state = pack.id.clone();
        let mut stage = col()
            .w_full()
            .gap(px(12.))
            .p(px(12.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(render_state_dots_bar(
                        "detail-inst-states",
                        state,
                        false,
                        t,
                        move |this, next, cx| {
                            if let Some(ActiveDialog::InstalledDetail { state, .. }) =
                                &mut this.live_market.avatars.dialog
                            {
                                *state = next;
                            }
                            this.prefetch_installed_pack_state(&pid_state, next, cx);
                            cx.notify();
                        },
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Click any character to inspect sizes",
                                "点击任意角色查看各尺寸效果",
                            )),
                    ),
            )
            .child(
                div()
                    .id("market-avatars-detail-char-scroll")
                    .w_full()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .child(char_grid),
            );

        if let Some(av) = active_av {
            let im = self.resolve_installed_avatar_image(&pack.id, av, state);
            let pal = av.palette_or(BotPalette::Indigo);
            stage = stage.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(12.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Selected:", "当前预览："))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(av.name.clone()),
                            )
                            .when(av.has_rig, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Animated rig", "动态骨架"),
                                    PillTone::Accent,
                                ))
                            }),
                    )
                    .child(
                        row()
                            .items_end()
                            .gap(px(14.))
                            .child(scale_sample(
                                render_avatar_tile(
                                    AvatarTileSpec {
                                        image: im,
                                        fallback_name: &av.name,
                                        tinted: av.is_tinted(),
                                        palette: pal,
                                        state,
                                        size_px: 56.,
                                        show_mark: true,
                                    },
                                    t,
                                ),
                                "56 px",
                                t,
                            ))
                            .child(scale_sample(
                                render_avatar_tile(
                                    AvatarTileSpec {
                                        image: im,
                                        fallback_name: &av.name,
                                        tinted: av.is_tinted(),
                                        palette: pal,
                                        state,
                                        size_px: 38.,
                                        show_mark: false,
                                    },
                                    t,
                                ),
                                "38 px",
                                t,
                            ))
                            .child(scale_sample(
                                render_avatar_tile(
                                    AvatarTileSpec {
                                        image: im,
                                        fallback_name: &av.name,
                                        tinted: av.is_tinted(),
                                        palette: pal,
                                        state,
                                        size_px: 22.,
                                        show_mark: false,
                                    },
                                    t,
                                ),
                                "22 px",
                                t,
                            )),
                    ),
            );
        }

        let pid_remove = pack.id.clone();
        let mut footer = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(
                button_base(
                    "market-avatars-detail-remove",
                    if removing {
                        t.tr("Removing…", "移除中…")
                    } else {
                        t.tr("Remove avatar pack", "移除头像包")
                    },
                    Some("Delete02Icon"),
                    BtnVariant::Danger,
                    BtnSize::Sm,
                    t,
                )
                .when(removing, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_avatars_remove(pid_remove.clone(), cx);
                })),
            );

        let mut right_actions = row().flex_wrap().gap(px(8.));
        if let Some(av) = active_av {
            let pid_apply = pack.id.clone();
            let pname_apply = pack.name.clone();
            let aid_apply = av.id.clone();
            let aname_apply = av.name.clone();
            let tinted = av.is_tinted();
            let pal = av.palette_or(BotPalette::Indigo);
            right_actions = right_actions.child(
                button_base(
                    "market-avatars-detail-apply",
                    t.tr("Apply to Bot", "应用到 Bot"),
                    Some("BotIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_apply_character_chooser(
                        BotChooserMode::ApplyCharacter {
                            pack_id: pid_apply.clone(),
                            pack_name: pname_apply.clone(),
                            avatar_id: aid_apply.clone(),
                            avatar_name: aname_apply.clone(),
                            tinted,
                            palette: pal,
                        },
                        window,
                        cx,
                    );
                })),
            );
        }
        if has_bots {
            right_actions = right_actions.child(
                button_base(
                    "market-avatars-detail-bot-settings",
                    t.tr("Change in Bot settings", "去 Bot 设置换上"),
                    Some("ArrowRight01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_bot_avatar_picker_from_market(None, window, cx);
                })),
            );
        }
        footer = footer.child(right_actions);

        card_surface(t)
            .w(px(680.))
            .max_w_full()
            .max_h(px(620.))
            .overflow_hidden()
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(pack.name.clone()),
                                    )
                                    .child(status_pill(
                                        t,
                                        format!("v{}", pack.version),
                                        PillTone::Neutral,
                                    ))
                                    .when_some(pack.license.clone(), |el, lic| {
                                        el.child(status_pill(t, lic, PillTone::Neutral))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(desc),
                            ),
                    )
                    .child(
                        button_base(
                            "market-avatars-detail-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.avatars.dialog = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(stage)
            .child(
                row()
                    .w_full()
                    .gap(px(7.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("info-tint"))
                    .child(icon("InformationCircleIcon", 14., t.c("info")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Removing an avatar pack keeps existing Bots intact because picked avatars are copied into each Bot.",
                                "移除头像包不会影响已经选用它的 Bot，因为选中时已将表情图副本保存在各 Bot 目录中。",
                            )),
                    ),
            )
            .child(footer)
    }

    fn render_community_detail_card(
        &self,
        listing_id: &str,
        state: AvatarState,
        selected_avatar_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let loading = self.live_market.avatars.is_detail_loading(listing_id);
        let installing = self.live_market.avatars.is_installing_listing(listing_id);
        let detail = self
            .live_market
            .avatars
            .community_detail
            .as_ref()
            .filter(|d| d.id == listing_id);
        let fallback_summary = self.live_market.avatars.snapshot.as_ref().and_then(|s| {
            s.community
                .iter()
                .chain(s.yours.iter())
                .find(|c| c.id == listing_id)
        });

        let title = detail
            .map(|d| d.name.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_summary.map(|c| c.name.as_str()))
            .unwrap_or(listing_id);
        let desc = detail
            .map(|d| d.description.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_summary.map(|c| c.description.as_str()))
            .unwrap_or("");
        let handle = detail
            .map(|d| d.handle.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_summary.map(|c| c.handle.as_str()))
            .unwrap_or("");
        let official = detail
            .map(|d| d.official)
            .or_else(|| fallback_summary.map(|c| c.official))
            .unwrap_or(false);
        let version = detail
            .and_then(|d| d.version.as_deref())
            .or_else(|| fallback_summary.and_then(|c| c.version.as_deref()));
        let installs = detail
            .and_then(|d| d.installs)
            .or_else(|| fallback_summary.and_then(|c| c.installs));
        let installed_pack_id = detail
            .and_then(|d| d.installed_pack_id.as_deref())
            .or_else(|| fallback_summary.and_then(|c| c.installed_pack_id.as_deref()));
        let samples = detail
            .map(|d| d.sample.as_slice())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_summary.map(|c| c.sample.as_slice()))
            .unwrap_or(&[]);
        let total_avatars = detail
            .map(|d| d.count)
            .filter(|&c| c > 0)
            .or_else(|| fallback_summary.map(|c| c.count))
            .unwrap_or(samples.len());
        let total_states = detail
            .map(|d| d.states.len())
            .filter(|&n| n > 0)
            .or_else(|| fallback_summary.map(|c| c.states.len()))
            .unwrap_or(1);
        let facts_pill = if t.zh {
            format!("{total_avatars} 个角色 · {total_states} 种状态")
        } else {
            format!("{total_avatars} avatars · {total_states} states")
        };

        let mut card = card_surface(t)
            .w(px(680.))
            .max_w_full()
            .max_h(px(640.))
            .overflow_hidden()
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(title.to_owned()),
                                    )
                                    .when_some(version, |el, v| {
                                        el.child(status_pill(t, format!("v{v}"), PillTone::Neutral))
                                    })
                                    .child(status_pill(t, facts_pill, PillTone::Neutral)),
                            )
                            .when(!handle.is_empty(), |el| {
                                el.child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(5.))
                                        .text_size(px(12.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format_publisher(handle, official))
                                        .when(official, |r| r.child(verified_badge(t)))
                                        .when_some(installs, |r, n| {
                                            r.child("·").child(if t.zh {
                                                format!("{n} 次安装")
                                            } else {
                                                format!("{n} installs")
                                            })
                                        }),
                                )
                            }),
                    )
                    .child(
                        button_base(
                            "market-avatars-comm-detail-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.avatars.dialog = None;
                            cx.notify();
                        })),
                    ),
            );

        if let Some(err) = &self.live_market.avatars.community_detail_error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(err, t)),
                    ),
            );
        }

        if detail.is_some_and(|d| d.state == "gone") {
            return card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "This avatar pack listing is no longer available in the Marketplace.",
                        "该头像包条目已从市场下架。",
                    )),
            );
        }

        if !desc.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(desc.to_owned()),
            );
        }

        let active_sample = selected_avatar_id
            .as_deref()
            .and_then(|aid| samples.iter().find(|s| s.id == aid))
            .or_else(|| samples.first());

        if !samples.is_empty() {
            let mut grid = row().flex_wrap().gap(px(8.));
            for (idx, s) in samples.iter().enumerate() {
                let selected = active_sample.is_some_and(|cur| cur.id == s.id);
                let im = self.resolve_community_sample_image(listing_id, s, state);
                let sid = s.id.clone();
                let asset_ref = s.asset_ref_for(state).cloned();
                grid = grid.child(
                    col()
                        .id(("market-avatars-comm-detail-char", idx))
                        .items_center()
                        .gap(px(5.))
                        .p(px(8.))
                        .w(px(86.))
                        .rounded(px(10.))
                        .border_1()
                        .cursor_pointer()
                        .border_color(if selected {
                            t.c("focus")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if selected {
                            t.c("bg-selected")
                        } else {
                            t.c("shell-card")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ActiveDialog::CommunityDetail {
                                selected_avatar_id, ..
                            }) = &mut this.live_market.avatars.dialog
                            {
                                *selected_avatar_id = Some(sid.clone());
                            }
                            if let Some(a) = &asset_ref {
                                this.ensure_preview_asset_loaded(a, cx);
                            }
                            cx.notify();
                        }))
                        .child(render_avatar_tile(
                            AvatarTileSpec {
                                image: im,
                                fallback_name: &s.name,
                                tinted: s.is_tinted(),
                                palette: s.palette_or_default(),
                                state,
                                size_px: 54.,
                                show_mark: true,
                            },
                            t,
                        ))
                        .child(
                            div()
                                .w_full()
                                .text_center()
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .truncate()
                                .child(s.name.clone()),
                        ),
                );
            }

            let lid_dots = listing_id.to_owned();
            let mut stage = col()
                .w_full()
                .gap(px(12.))
                .p(px(12.))
                .rounded(px(10.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(render_state_dots_bar(
                    "detail-comm-states",
                    state,
                    false,
                    t,
                    move |this, next, cx| {
                        if let Some(ActiveDialog::CommunityDetail { state, .. }) =
                            &mut this.live_market.avatars.dialog
                        {
                            *state = next;
                        }
                        this.prefetch_community_pack_state(&lid_dots, next, cx);
                        cx.notify();
                    },
                    cx,
                ))
                .child(
                    div()
                        .id("market-avatars-comm-detail-char-scroll")
                        .w_full()
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(grid),
                );

            if let Some(sample) = active_sample {
                let im = self.resolve_community_sample_image(listing_id, sample, state);
                let pal = sample.palette_or_default();
                stage = stage.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(12.))
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(5.))
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Selected:", "当前预览："))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(sample.name.clone()),
                                ),
                        )
                        .child(
                            row()
                                .items_end()
                                .gap(px(14.))
                                .child(scale_sample(
                                    render_avatar_tile(
                                        AvatarTileSpec {
                                            image: im,
                                            fallback_name: &sample.name,
                                            tinted: sample.is_tinted(),
                                            palette: pal,
                                            state,
                                            size_px: 56.,
                                            show_mark: true,
                                        },
                                        t,
                                    ),
                                    "56 px",
                                    t,
                                ))
                                .child(scale_sample(
                                    render_avatar_tile(
                                        AvatarTileSpec {
                                            image: im,
                                            fallback_name: &sample.name,
                                            tinted: sample.is_tinted(),
                                            palette: pal,
                                            state,
                                            size_px: 38.,
                                            show_mark: false,
                                        },
                                        t,
                                    ),
                                    "38 px",
                                    t,
                                ))
                                .child(scale_sample(
                                    render_avatar_tile(
                                        AvatarTileSpec {
                                            image: im,
                                            fallback_name: &sample.name,
                                            tinted: sample.is_tinted(),
                                            palette: pal,
                                            state,
                                            size_px: 22.,
                                            show_mark: false,
                                        },
                                        t,
                                    ),
                                    "22 px",
                                    t,
                                )),
                        ),
                );
            }
            card = card.child(stage);
        } else if loading {
            card = card.child(
                div()
                    .w_full()
                    .h(px(110.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle")),
            );
        }

        if let Some(about) = detail.and_then(|d| d.about.as_deref())
            && !about.is_empty()
        {
            card = card.child(
                div()
                    .w_full()
                    .max_h(px(110.))
                    .overflow_hidden()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(about.to_owned()),
            );
        }

        let lid_install = listing_id.to_owned();
        let pid_installed = installed_pack_id.map(str::to_owned);
        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "market-avatars-comm-detail-cancel",
                        t.tr("Close", "关闭"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.avatars.dialog = None;
                        cx.notify();
                    })),
                )
                .child(if let Some(pid) = pid_installed {
                    button_base(
                        "market-avatars-comm-detail-open-inst",
                        t.tr("Open installed pack", "查看已安装头像包"),
                        Some("ArrowRight01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_installed_avatar_pack_detail(pid.clone(), cx);
                    }))
                } else {
                    button_base(
                        "market-avatars-comm-detail-install",
                        if installing {
                            t.tr("Installing…", "安装中…")
                        } else {
                            t.tr("Install pack", "一键安装头像包")
                        },
                        Some("Download04Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(installing, |el| el.opacity(0.6))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_avatars_install_marketplace(lid_install.clone(), cx);
                    }))
                }),
        )
    }

    fn render_add_folder_card(
        &self,
        folder_input: &gpui::Entity<gpui_component::input::InputState>,
        picking: bool,
        problems: &[AvatarProblem],
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.avatars.is_installing_folder();
        let current_path = folder_input.read(cx).value().trim().to_owned();
        let can_submit = !busy && !current_path.is_empty();

        let is_remote = self.is_remote_workspace();
        let mut card = card_surface(t)
            .w(px(540.))
            .max_w_full()
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Install avatar pack from folder",
                                        "从文件夹安装头像包",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(if is_remote {
                                        t.tr(
                                            "Enter an absolute folder path on the remote host containing avatars.json (format 1) and square PNG, WebP, or sanitized SVG images under assets/.",
                                            "输入远端主机上包含 avatars.json (format 1) 与 assets/ 下正方形 PNG / WebP / 安全 SVG 的绝对路径。",
                                        )
                                    } else {
                                        t.tr(
                                            "Select a folder with avatars.json (format 1) and square PNG, WebP, or sanitized SVG images under assets/.",
                                            "选择包含 avatars.json (format 1) 与 assets/ 下正方形 PNG / WebP / 安全 SVG 的文件夹。",
                                        )
                                    }),
                            ),
                    )
                    .child(
                        button_base(
                            "market-avatars-folder-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.avatars.dialog = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(kettu_input(folder_input, Some("FolderOpenIcon"), true, 34., t)),
                    )
                    .when(!is_remote, |el| {
                        el.child(
                            button_base(
                                "market-avatars-folder-browse",
                                if picking {
                                    t.tr("Choosing…", "选择中…")
                                } else {
                                    t.tr("Browse…", "选择目录…")
                                },
                                Some("FolderOpenIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .when(picking || busy, |el| el.opacity(0.6))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_avatar_pack_folder(window, cx);
                            })),
                        )
                    }),
            );

        if let Some(err) = error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(7.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(err.to_owned()),
                    ),
            );
        }

        if !problems.is_empty() {
            let mut list = col()
                .w_full()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(9.))
                .bg(t.c("tone-amber-fill"))
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("tone-amber"))
                        .child(if t.zh {
                            format!("校验未通过（共 {} 项问题）：", problems.len())
                        } else {
                            format!("Validation failed ({} issues):", problems.len())
                        }),
                );
            for prob in problems.iter().take(8) {
                let line = match &prob.path {
                    Some(p) if !p.is_empty() => format!("{p}: {}", prob.message),
                    _ => prob.message.clone(),
                };
                list = list.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(line),
                );
            }
            card = card.child(list);
        }

        let path_submit = current_path.clone();
        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "market-avatars-folder-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.avatars.dialog = None;
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "market-avatars-folder-install",
                        if busy {
                            t.tr("Installing…", "安装中…")
                        } else {
                            t.tr("Install", "安装")
                        },
                        Some("Add01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!can_submit, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !path_submit.is_empty() {
                            this.request_avatars_install_folder(path_submit.clone(), cx);
                        }
                    })),
                ),
        )
    }

    fn render_bot_chooser_card(&self, mode: BotChooserMode, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let bots = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .map(|s| s.bots.as_slice())
            .unwrap_or(&[]);
        let applying = self.live_market.avatars.is_applying_to_bot();

        let (title, subtitle) = match &mode {
            BotChooserMode::OpenSettings => (
                t.tr("Choose a Bot", "选择一个 Bot").to_owned(),
                t.tr(
                    "Open that Bot's avatar picker to equip an avatar from your installed packs.",
                    "打开所选 Bot 的头像选择器，从已安装的头像包中挑一个换上。",
                )
                .to_owned(),
            ),
            BotChooserMode::ApplyCharacter {
                pack_name,
                avatar_name,
                ..
            } => (
                if t.zh {
                    format!("将「{avatar_name}」应用到 Bot")
                } else {
                    format!("Apply {avatar_name} to a Bot")
                },
                if t.zh {
                    format!("把「{pack_name}」中的该角色状态表情图复制到所选 Bot。")
                } else {
                    format!("Copies expression states from {pack_name} into the chosen Bot.")
                },
            ),
        };

        let mut card = card_surface(t)
            .w(px(500.))
            .max_w_full()
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        button_base(
                            "market-avatars-chooser-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.avatars.dialog = None;
                            cx.notify();
                        })),
                    ),
            );

        // Optional palette selector when applying a tinted character
        if let BotChooserMode::ApplyCharacter {
            tinted: true,
            palette,
            ..
        } = &mode
        {
            let mut pal_row = row().flex_wrap().gap(px(6.));
            for (idx, pal) in BotPalette::ALL.into_iter().enumerate() {
                let active = *palette == pal;
                let (_, fg) = pal.colors(t);
                pal_row = pal_row.child(
                    row()
                        .id(("market-avatars-chooser-pal", idx))
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(5.))
                        .rounded(px(999.))
                        .border_1()
                        .cursor_pointer()
                        .border_color(if active {
                            t.c("border-strong")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if active {
                            t.c("bg-selected")
                        } else {
                            t.c("shell-card")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ActiveDialog::BotChooser {
                                mode: BotChooserMode::ApplyCharacter { palette, .. },
                            }) = &mut this.live_market.avatars.dialog
                            {
                                *palette = pal;
                                cx.notify();
                            }
                        }))
                        .child(div().w(px(9.)).h(px(9.)).rounded(px(999.)).bg(fg))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .child(pal.label(t)),
                        ),
                );
            }
            card = card.child(
                col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Color palette", "主题配色")),
                    )
                    .child(pal_row),
            );
        }

        let mut list = col().w_full().gap(px(8.));
        for (idx, bot) in bots.iter().enumerate() {
            let live_bot = self.live_bots.bots.iter().find(|b| b.id == bot.id);
            let avatar_el = if let Some(lb) = live_bot {
                let raster = self.live_bots.avatar_image_for(lb);
                render_bot_avatar(&lb.avatar, &lb.name, raster, 36., t)
            } else {
                let pal = bot
                    .avatar_palette
                    .as_deref()
                    .map(palette_from_wire)
                    .unwrap_or(BotPalette::Fox);
                render_avatar_tile(
                    AvatarTileSpec {
                        image: None,
                        fallback_name: &bot.name,
                        tinted: true,
                        palette: pal,
                        state: AvatarState::Idle,
                        size_px: 36.,
                        show_mark: false,
                    },
                    t,
                )
            };

            let current_match = matches!(
                &mode,
                BotChooserMode::ApplyCharacter {
                    pack_id,
                    avatar_id,
                    ..
                } if bot.avatar_pack_id.as_deref() == Some(pack_id.as_str())
                    && bot.avatar_id.as_deref() == Some(avatar_id.as_str())
            );

            let bot_id = bot.id.clone();
            let mode_click = mode.clone();
            list = list.child(
                row()
                    .id(("market-avatars-chooser-bot", idx))
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if current_match {
                        t.c("focus")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(t.c("shell-card"))
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .when(applying, |el| el.opacity(0.6))
                    .on_click(cx.listener(move |this, _, window, cx| match &mode_click {
                        BotChooserMode::OpenSettings => {
                            this.jump_to_bot_avatar_picker(bot_id.clone(), window, cx);
                        }
                        BotChooserMode::ApplyCharacter {
                            pack_id,
                            avatar_id,
                            tinted,
                            palette,
                            ..
                        } => {
                            this.request_apply_avatar_to_bot(
                                bot_id.clone(),
                                pack_id.clone(),
                                avatar_id.clone(),
                                tinted.then_some(*palette),
                                cx,
                            );
                        }
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(avatar_el)
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(&bot.name))
                                                    .text_color(t.c("text-primary"))
                                                    .truncate()
                                                    .child(bot.name.clone()),
                                            )
                                            .when(bot.paused, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Paused", "已暂停"),
                                                    PillTone::Neutral,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("@{}", bot.handle)),
                                    ),
                            ),
                    )
                    .child(if current_match {
                        status_pill(t, t.tr("Current", "当前使用"), PillTone::Ok)
                    } else {
                        row().child(icon("ArrowRight01Icon", 14., t.c("text-tertiary")))
                    }),
            );
        }

        card.child(
            div()
                .id("market-avatars-chooser-list-scroll")
                .w_full()
                .max_h(px(300.))
                .overflow_y_scroll()
                .child(list),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(
                    button_base(
                        "market-avatars-chooser-new-bot",
                        t.tr("Create a new Bot", "新建 Bot"),
                        Some("Add01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.live_market.avatars.dialog = None;
                        this.navigate(Page::Bots, window, cx);
                        this.open_live_bot_create(window, cx);
                    })),
                )
                .child(
                    button_base(
                        "market-avatars-chooser-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.avatars.dialog = None;
                        cx.notify();
                    })),
                ),
        )
    }
}

fn scale_sample(tile: Div, label: &'static str, t: Theme) -> Div {
    col().items_center().gap(px(4.)).child(tile).child(
        div()
            .text_size(px(10.5))
            .text_color(t.c("text-tertiary"))
            .child(label),
    )
}
