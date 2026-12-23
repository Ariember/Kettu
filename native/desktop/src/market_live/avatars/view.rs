//! GPUI views for Marketplace > Bot Avatar Packs (`crate::market_live::avatars`).
//! Mirrors upstream `AppearanceDiscoverView`, `InstalledAvatarPacksSection`,
//! `CommunityAvatarPackCard`, and `InstalledAvatarPackCard` with live 5-state previews,
//! responsive light/dark layout, and reusable Bot avatar picker helpers.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FontWeight, Image, MouseButton, ObjectFit, SharedString, Stateful,
    Window, div, img, px,
};

use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, status_pill,
        text_medium, verified_badge,
    },
    market_live::market_error_label,
    pages::kit::BotPalette,
    ui::{Theme, col, icon, row, scrollbar},
};

use super::model::{
    AvatarState, AvatarsTab, CommunityAvatarPack, CommunityAvatarSample, InstalledAvatarPack,
    PackAvatar, community_matches_query, format_publisher, installed_matches_query,
    pack_asset_cache_key, pack_bundle_state_cache_key, pack_idle_cache_key,
    preview_asset_cache_key, sample_inline_cache_key,
};

pub(super) fn render_state_dots_bar(
    id_prefix: impl Into<SharedString>,
    current: AvatarState,
    compact: bool,
    t: Theme,
    on_select: impl Fn(&mut Workbench, AvatarState, &mut Context<Workbench>) + Clone + 'static,
    cx: &mut Context<Workbench>,
) -> Div {
    let prefix: SharedString = id_prefix.into();
    let mut bar = row().flex_wrap().gap(px(4.));
    for (idx, st) in AvatarState::ALL.into_iter().enumerate() {
        let active = st == current;
        let handler = on_select.clone();
        let dot_color = t.c(st.dot_token());
        bar = bar.child(
            row()
                .id(SharedString::from(format!("{prefix}-{idx}")))
                .role(gpui::Role::Button)
                .aria_label(st.label(t, false))
                .h(px(22.))
                .px(px(7.))
                .gap(px(4.))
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
                .hover(move |s| s.bg(t.c("bg-hover")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    handler(this, st, cx);
                }))
                .child(div().w(px(6.)).h(px(6.)).rounded(px(999.)).bg(dot_color))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(if active {
                            text_medium(st.label(t, compact))
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            t.c("text-primary")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(st.label(t, compact)),
                ),
        );
    }
    bar
}

pub(super) struct AvatarTileSpec<'a> {
    pub(super) image: Option<&'a Arc<Image>>,
    pub(super) fallback_name: &'a str,
    pub(super) tinted: bool,
    pub(super) palette: BotPalette,
    pub(super) state: AvatarState,
    pub(super) size_px: f32,
    pub(super) show_mark: bool,
}

pub(super) fn render_avatar_tile(spec: AvatarTileSpec<'_>, t: Theme) -> Div {
    let AvatarTileSpec {
        image,
        fallback_name,
        tinted,
        palette,
        state,
        size_px,
        show_mark,
    } = spec;
    let tile_palette = if tinted { palette } else { BotPalette::Slate };
    let (bg, fg) = tile_palette.colors(t);
    let radius = (size_px * 0.28).round();
    let initials: SharedString = fallback_name
        .trim()
        .chars()
        .take(2)
        .collect::<String>()
        .to_uppercase()
        .into();
    let initials = if initials.is_empty() {
        SharedString::from("B")
    } else {
        initials
    };

    let mut tile = div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(0.22))
        .overflow_hidden()
        .when(state == AvatarState::Paused, |el| el.opacity(0.62));

    if let Some(im) = image {
        tile = tile.child(img(im.clone()).size_full().object_fit(ObjectFit::Cover));
    } else {
        tile = tile.child(
            div()
                .text_size(px((size_px * 0.34).round().max(10.)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(initials),
        );
    }

    if show_mark && size_px >= 28. && state != AvatarState::Idle {
        let dot_sz = (size_px * 0.22).clamp(7., 11.);
        tile = tile.child(
            div()
                .absolute()
                .right(px(2.))
                .bottom(px(2.))
                .w(px(dot_sz))
                .h(px(dot_sz))
                .rounded(px(999.))
                .bg(t.c(state.dot_token()))
                .border_1()
                .border_color(t.c("shell-card")),
        );
    }

    tile
}

impl Workbench {
    pub(super) fn resolve_installed_avatar_image(
        &self,
        pack_id: &str,
        avatar: &PackAvatar,
        state: AvatarState,
    ) -> Option<&Arc<Image>> {
        let bundle_key = pack_bundle_state_cache_key(pack_id, &avatar.id, state);
        if let Some(im) = self.live_market.avatars.images.get(&bundle_key) {
            return Some(im);
        }
        if let Some(rel) = avatar.asset_path_for(state) {
            let asset_key = pack_asset_cache_key(pack_id, rel);
            if let Some(im) = self.live_market.avatars.images.get(&asset_key) {
                return Some(im);
            }
        }
        let idle_key = pack_idle_cache_key(pack_id, &avatar.id);
        self.live_market.avatars.images.get(&idle_key)
    }

    pub(super) fn resolve_community_sample_image(
        &self,
        listing_id: &str,
        sample: &CommunityAvatarSample,
        state: AvatarState,
    ) -> Option<&Arc<Image>> {
        let inline_key = sample_inline_cache_key(listing_id, &sample.id, state);
        if let Some(im) = self.live_market.avatars.images.get(&inline_key) {
            return Some(im);
        }
        if let Some(asset_ref) = sample.asset_ref_for(state) {
            let sha_key = preview_asset_cache_key(&asset_ref.sha256);
            if let Some(im) = self.live_market.avatars.images.get(&sha_key) {
                return Some(im);
            }
        }
        let idle_inline = sample_inline_cache_key(listing_id, &sample.id, AvatarState::Idle);
        if let Some(im) = self.live_market.avatars.images.get(&idle_inline) {
            return Some(im);
        }
        sample.states.get("idle").and_then(|r| {
            self.live_market
                .avatars
                .images
                .get(&preview_asset_cache_key(&r.sha256))
        })
    }

    /// Main GPUI entry point mounted by the coordinator into Marketplace > Appearance / Avatars.
    pub(crate) fn render_market_avatars(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_market.avatars.snapshot.is_none()
            && self.live_market.avatars.error.is_none()
            && !self.live_market.avatars.is_state_loading()
            && self.live.is_some()
            && self.services_ready()
        {
            self.refresh_market_avatars(false, cx);
        }

        let t = self.theme;
        let vw = window.viewport_size().width;
        let narrow = vw <= px(820.);
        let cols = if vw <= px(720.) {
            1
        } else if vw <= px(1080.) {
            2
        } else {
            3
        };
        let scroll = self.live_market.avatars.scroll.clone();
        let search_input = self.ensure_avatars_search_input(window, cx);
        let query = search_input.read(cx).value().trim().to_owned();

        let body = self.render_avatars_page_body(&search_input, &query, narrow, cols, cx);
        let overlay = self.render_avatars_active_dialog(window, cx);

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("market-avatars-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(px(if narrow { 16. } else { 28. }))
                    .py(px(if narrow { 16. } else { 22. }))
                    .child(
                        col()
                            .w_full()
                            .max_w(px(1080.))
                            .mx_auto()
                            .gap(px(16.))
                            .child(body),
                    ),
            )
            .child(scrollbar("market-avatars-scrollbar", &scroll, t))
            .when_some(overlay, |el, dlg| el.child(dlg))
            .into_any_element()
    }

    fn render_avatars_page_body(
        &mut self,
        search_input: &gpui::Entity<gpui_component::input::InputState>,
        query: &str,
        narrow: bool,
        cols: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let loading = self.live_market.avatars.is_state_loading();
        let error = self.live_market.avatars.error.clone();
        let notice = self.live_market.avatars.notice.clone();
        let active_tab = self.live_market.avatars.active_tab;
        let snapshot = self.live_market.avatars.snapshot.clone();

        let installed_count = snapshot.as_ref().map_or(0, |s| s.installed.len());
        let community_count = snapshot
            .as_ref()
            .map_or(0, |s| s.community.len() + s.yours.len());

        let mut page = col().w_full().gap(px(16.));

        // Header + primary actions (Add from folder, Refresh)
        let title = t.tr("Bot avatar packs", "Bot 头像包");
        let subtitle = t.tr(
            "Stack multiple packs and switch 5 live expressions in your Bot picker.",
            "支持多套叠加安装与 5 种状态差分表情，安装后可在 Bot 头像选择器中混选。",
        );

        let actions = row()
            .flex_wrap()
            .gap(px(8.))
            .child(
                button_base(
                    "market-avatars-add-folder",
                    t.tr("Add folder…", "从文件夹添加…"),
                    Some("FolderOpenIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_market_avatars_add_folder(window, cx);
                })),
            )
            .child(
                button_base(
                    "market-avatars-refresh",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Sm,
                    t,
                )
                .when(loading, |el| el.opacity(0.55))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_market_avatars(true, cx);
                })),
            );

        page = page.child(
            div()
                .w_full()
                .flex()
                .when(narrow, |el| el.flex_col().gap(px(10.)))
                .when(!narrow, |el| {
                    el.flex_row().items_center().justify_between().gap(px(12.))
                })
                .child(
                    col()
                        .gap(px(3.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(18.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(title),
                                )
                                .child(status_pill(
                                    t,
                                    if t.zh {
                                        format!("已装 {installed_count}")
                                    } else {
                                        format!("{installed_count} installed")
                                    },
                                    PillTone::Neutral,
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-tertiary"))
                                .child(subtitle),
                        ),
                )
                .child(actions),
        );

        // Sub-tabs (Discover / Installed) + Search input
        let tab_bar = row()
            .flex_wrap()
            .gap(px(6.))
            .child(self.render_tab_pill(
                "market-avatars-tab-discover",
                t.tr("Discover", "发现市场"),
                community_count.max(installed_count),
                active_tab == AvatarsTab::Discover,
                AvatarsTab::Discover,
                cx,
            ))
            .child(self.render_tab_pill(
                "market-avatars-tab-installed",
                t.tr("Installed", "已安装"),
                installed_count,
                active_tab == AvatarsTab::Installed,
                AvatarsTab::Installed,
                cx,
            ));

        page = page.child(
            div()
                .w_full()
                .flex()
                .when(narrow, |el| el.flex_col().gap(px(10.)))
                .when(!narrow, |el| {
                    el.flex_row().items_center().justify_between().gap(px(12.))
                })
                .child(tab_bar)
                .child(
                    div()
                        .w(if narrow { px(280.) } else { px(260.) })
                        .max_w_full()
                        .child(kettu_input(
                            search_input,
                            Some("Search01Icon"),
                            true,
                            32.,
                            t,
                        )),
                ),
        );

        // Notice banner (installed / removed / applied)
        if let Some(msg) = notice {
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(10.))
                    .bg(t.c("success-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(icon("CheckmarkCircle02Icon", 15., t.c("success")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(msg),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(
                                snapshot.as_ref().is_some_and(|s| !s.bots.is_empty()),
                                |el| {
                                    el.child(
                                        button_base(
                                            "market-avatars-notice-bot",
                                            t.tr("Change in Bot settings", "去 Bot 设置换上"),
                                            Some("ArrowRight01Icon"),
                                            BtnVariant::Secondary,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.open_bot_avatar_picker_from_market(
                                                    None, window, cx,
                                                );
                                            }),
                                        ),
                                    )
                                },
                            )
                            .child(
                                button_base(
                                    "market-avatars-notice-dismiss",
                                    "",
                                    Some("Cancel01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.avatars.notice = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }

        // Error banner
        if let Some(code) = error {
            page = page.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("tone-red"))
                                    .child(market_error_label(&code, t)),
                            ),
                    )
                    .child(
                        button_base(
                            "market-avatars-error-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_market_avatars(true, cx);
                        })),
                    ),
            );
        }

        // Main body
        let Some(snap) = snapshot else {
            if loading {
                page = page.child(self.render_loading_skeleton(cols));
            } else {
                page = page.child(self.render_empty_note(t.tr(
                    "Connect to local services to browse and install Bot avatar packs.",
                    "连接本机服务后即可浏览并安装 Bot 头像包。",
                )));
            }
            return page;
        };

        match active_tab {
            AvatarsTab::Discover => {
                page = page.child(self.render_discover_section(&snap, query, cols, cx));
            }
            AvatarsTab::Installed => {
                page = page.child(self.render_installed_section(&snap, query, cols, cx));
            }
        }

        page
    }

    fn render_tab_pill(
        &self,
        id: &'static str,
        label: &'static str,
        count: usize,
        active: bool,
        target: AvatarsTab,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        row()
            .id(id)
            .role(gpui::Role::Tab)
            .h(px(30.))
            .px(px(12.))
            .gap(px(6.))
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
            .hover(move |s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_market.avatars.active_tab = target;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(if active {
                        text_medium(label)
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(count.to_string()),
            )
    }

    fn render_discover_section(
        &self,
        snap: &super::model::AvatarsStateResponse,
        query: &str,
        cols: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut section = col().w_full().gap(px(14.));

        if snap.cloud_off {
            section = section.child(self.render_info_card(
                t.tr(
                    "Kettu cloud is off on this computer",
                    "本机已关闭 Kettu 云服务",
                ),
                t.tr(
                    "Marketplace discovery is hidden while cloud is off. Installed packs stay available, and you can still add packs from a local folder.",
                    "关闭云服务时不请求在线市场目录；已安装的头像包可正常管理，也可继续从本地文件夹添加头像包。",
                ),
            ));
        } else if let Some(err) = &snap.community_error {
            section = section.child(self.render_info_card(
                t.tr(
                    "Could not load Marketplace avatar packs",
                    "无法加载在线头像包目录",
                ),
                market_error_label(err, t),
            ));
        }

        let mut listings: Vec<&CommunityAvatarPack> = snap
            .community
            .iter()
            .chain(snap.yours.iter())
            .filter(|item| community_matches_query(item, query))
            .collect();
        // Deduplicate by listing id if present in both community and yours.
        let mut seen = std::collections::HashSet::new();
        listings.retain(|item| seen.insert(item.id.as_str()));

        if !listings.is_empty() {
            let cards: Vec<AnyElement> = listings
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let installed = item
                        .installed_pack_id
                        .as_deref()
                        .and_then(|pid| snap.installed.iter().find(|p| p.id == pid));
                    self.render_community_card(idx, item, installed, cx)
                        .into_any_element()
                })
                .collect();
            section = section.child(render_grid(cards, cols));
        } else {
            let installed_filtered: Vec<&InstalledAvatarPack> = snap
                .installed
                .iter()
                .filter(|p| installed_matches_query(p, query))
                .collect();
            if !installed_filtered.is_empty() {
                section = section.child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Installed on this computer", "本机已安装的头像包")),
                );
                let has_bots = !snap.bots.is_empty();
                let cards: Vec<AnyElement> = installed_filtered
                    .iter()
                    .enumerate()
                    .map(|(idx, pack)| {
                        self.render_installed_card(idx, pack, has_bots, cx)
                            .into_any_element()
                    })
                    .collect();
                section = section.child(render_grid(cards, cols));
            } else if !snap.cloud_off {
                section = section.child(self.render_empty_note(if query.is_empty() {
                    t.tr(
                        "No Marketplace Bot avatar packs published yet. You can still add one from a local folder.",
                        "市场暂未上架 Bot 头像包，你可以点击「从文件夹添加…」导入本地头像包试用。",
                    )
                } else {
                    t.tr(
                        "No avatar packs matched your search.",
                        "没有匹配当前搜索条件的头像包。",
                    )
                }));
            }
        }

        section
    }

    fn render_installed_section(
        &self,
        snap: &super::model::AvatarsStateResponse,
        query: &str,
        cols: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut section = col().w_full().gap(px(14.));

        section = section.child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Avatars for your Bots. Removing a pack keeps existing Bots intact because picked avatars are copied into each Bot.",
                    "给 Bot 用的头像包。移除头像包不会影响已选用它的 Bot，因为选用时已将表情图副本保存在各 Bot 目录中。",
                )),
        );

        let filtered: Vec<&InstalledAvatarPack> = snap
            .installed
            .iter()
            .filter(|p| installed_matches_query(p, query))
            .collect();

        if filtered.is_empty() {
            section = section.child(self.render_empty_note(if query.is_empty() {
                t.tr(
                    "No Bot avatar packs installed yet. Browse Discover or click “Add folder…” to import one.",
                    "尚未安装 Bot 头像包。可前往「发现市场」浏览，或点击「从文件夹添加…」导入本地目录。",
                )
            } else {
                t.tr(
                    "No installed avatar packs matched your search.",
                    "没有匹配当前搜索条件的已安装头像包。",
                )
            }));
            return section;
        }

        let has_bots = !snap.bots.is_empty();
        let cards: Vec<AnyElement> = filtered
            .iter()
            .enumerate()
            .map(|(idx, pack)| {
                self.render_installed_card(idx, pack, has_bots, cx)
                    .into_any_element()
            })
            .collect();
        section.child(render_grid(cards, cols))
    }

    fn render_community_card(
        &self,
        idx: usize,
        item: &CommunityAvatarPack,
        installed: Option<&InstalledAvatarPack>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let card_key = format!("community:{}", item.id);
        let preview_state = self.live_market.avatars.card_state_for(&card_key);
        let busy = self.live_market.avatars.is_installing_listing(&item.id);
        let sample_count = item
            .count
            .max(installed.map_or(0, |p| p.avatars.len()))
            .max(item.sample.len());
        let state_count = item
            .states
            .len()
            .max(installed.map_or(0, |p| p.states.len()))
            .max(1);
        let show_dots = installed.is_some() || state_count > 1;

        let mut strip = row().flex_wrap().justify_center().gap(px(8.));
        if let Some(pack) = installed {
            for av in pack.avatars.iter().take(4) {
                let im = self.resolve_installed_avatar_image(&pack.id, av, preview_state);
                strip = strip.child(render_avatar_tile(
                    AvatarTileSpec {
                        image: im,
                        fallback_name: &av.name,
                        tinted: av.is_tinted(),
                        palette: av.palette_or(BotPalette::Indigo),
                        state: preview_state,
                        size_px: 46.,
                        show_mark: true,
                    },
                    t,
                ));
            }
        } else {
            for sample in item.sample.iter().take(4) {
                let im = self.resolve_community_sample_image(&item.id, sample, preview_state);
                strip = strip.child(render_avatar_tile(
                    AvatarTileSpec {
                        image: im,
                        fallback_name: &sample.name,
                        tinted: sample.is_tinted(),
                        palette: sample.palette_or_default(),
                        state: preview_state,
                        size_px: 46.,
                        show_mark: true,
                    },
                    t,
                ));
            }
        }

        let listing_id_open = item.id.clone();
        let installed_id_open = installed.map(|p| p.id.clone());
        let stage_click = div()
            .id(("market-avatars-comm-stage", idx))
            .w_full()
            .cursor_pointer()
            .px(px(12.))
            .py(px(14.))
            .rounded_t(px(11.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(pid) = &installed_id_open {
                    this.open_installed_avatar_pack_detail(pid.clone(), cx);
                } else {
                    this.request_avatars_community_detail(listing_id_open.clone(), cx);
                }
            }))
            .child(strip);

        let stage = if show_dots {
            let listing_id_dots = item.id.clone();
            let installed_id_dots = installed.map(|p| p.id.clone());
            let card_key_dots = card_key.clone();
            stage_click.child(render_state_dots_bar(
                format!("comm-dot-{}", item.id),
                preview_state,
                true,
                t,
                move |this, next_state, cx| {
                    this.live_market
                        .avatars
                        .card_states
                        .insert(card_key_dots.clone(), next_state);
                    if let Some(pid) = &installed_id_dots {
                        this.prefetch_installed_pack_state(pid, next_state, cx);
                    } else {
                        this.prefetch_community_pack_state(&listing_id_dots, next_state, cx);
                    }
                    cx.notify();
                },
                cx,
            ))
        } else {
            stage_click
        };

        let listing_id_btn = item.id.clone();
        let installed_id_btn = installed.map(|p| p.id.clone());
        let action_btn = if let Some(pid) = installed_id_btn {
            button_base(
                ("market-avatars-comm-use", idx),
                t.tr("Use in Bots", "在 Bot 中使用"),
                None,
                BtnVariant::Secondary,
                BtnSize::Xs,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_installed_avatar_pack_detail(pid.clone(), cx);
            }))
        } else {
            button_base(
                ("market-avatars-comm-install", idx),
                if busy {
                    t.tr("Installing…", "安装中…")
                } else {
                    t.tr("Install", "安装")
                },
                None,
                BtnVariant::Primary,
                BtnSize::Xs,
                t,
            )
            .when(busy, |el| el.opacity(0.6))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.request_avatars_install_marketplace(listing_id_btn.clone(), cx);
            }))
        };

        let facts = if t.zh {
            format!("{sample_count} 个角色 · {state_count} 种状态")
        } else {
            format!("{sample_count} avatars · {state_count} states")
        };

        let title_listing_id = item.id.clone();
        let title_installed_id = installed.map(|p| p.id.clone());
        let publisher = format_publisher(&item.handle, item.official);

        card_surface(t)
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(stage)
            .child(
                col()
                    .w_full()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id(("market-avatars-comm-title", idx))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&item.name))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(pid) = &title_installed_id {
                                            this.open_installed_avatar_pack_detail(pid.clone(), cx);
                                        } else {
                                            this.request_avatars_community_detail(
                                                title_listing_id.clone(),
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(item.name.clone()),
                            )
                            .child(action_btn),
                    )
                    .when(!item.description.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(item.description.clone()),
                        )
                    })
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(5.))
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(publisher)
                            .when(item.official, |el| el.child(verified_badge(t)))
                            .child("·")
                            .child(facts),
                    ),
            )
    }

    fn render_installed_card(
        &self,
        idx: usize,
        pack: &InstalledAvatarPack,
        has_bots: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let card_key = format!("installed:{}", pack.id);
        let preview_state = self.live_market.avatars.card_state_for(&card_key);
        let removing = self.live_market.avatars.is_removing_pack(&pack.id);
        let show_dots = pack.states.len() > 1;

        let mut strip = row().flex_wrap().justify_center().gap(px(8.));
        for av in pack.avatars.iter().take(4) {
            let im = self.resolve_installed_avatar_image(&pack.id, av, preview_state);
            strip = strip.child(render_avatar_tile(
                AvatarTileSpec {
                    image: im,
                    fallback_name: &av.name,
                    tinted: av.is_tinted(),
                    palette: av.palette_or(BotPalette::Indigo),
                    state: preview_state,
                    size_px: 46.,
                    show_mark: true,
                },
                t,
            ));
        }

        let pid_stage = pack.id.clone();
        let stage_base = div()
            .id(("market-avatars-inst-stage", idx))
            .w_full()
            .cursor_pointer()
            .px(px(12.))
            .py(px(14.))
            .rounded_t(px(11.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_installed_avatar_pack_detail(pid_stage.clone(), cx);
            }))
            .child(strip);

        let stage = if show_dots {
            let pid_dots = pack.id.clone();
            let card_key_dots = card_key.clone();
            stage_base.child(render_state_dots_bar(
                format!("inst-dot-{}", pack.id),
                preview_state,
                true,
                t,
                move |this, next_state, cx| {
                    this.live_market
                        .avatars
                        .card_states
                        .insert(card_key_dots.clone(), next_state);
                    this.prefetch_installed_pack_state(&pid_dots, next_state, cx);
                    cx.notify();
                },
                cx,
            ))
        } else {
            stage_base
        };

        let meta = if pack.used_count > 0 {
            if t.zh {
                format!(
                    "{} 个角色 · {} 个 Bot 在用",
                    pack.avatars.len(),
                    pack.used_count
                )
            } else if pack.used_count == 1 {
                format!("{} characters · 1 Bot uses it", pack.avatars.len())
            } else {
                format!(
                    "{} characters · {} Bots use it",
                    pack.avatars.len(),
                    pack.used_count
                )
            }
        } else if t.zh {
            format!("{} 个角色 · 还没有 Bot 在用", pack.avatars.len())
        } else {
            format!("{} characters · no Bot uses it yet", pack.avatars.len())
        };

        let source_text = match pack.source_kind.as_str() {
            "marketplace" => pack
                .source_label
                .as_deref()
                .map(|h| format_publisher(h.trim_start_matches('@'), pack.official)),
            "github" => pack.source_label.clone(),
            _ => Some(t.tr("Local folder", "本地文件夹").to_owned()),
        };

        let pid_title = pack.id.clone();
        let pid_remove = pack.id.clone();
        let pid_detail = pack.id.clone();

        card_surface(t)
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(stage)
            .child(
                col()
                    .w_full()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id(("market-avatars-inst-title", idx))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&pack.name))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_installed_avatar_pack_detail(
                                            pid_title.clone(),
                                            cx,
                                        );
                                    }))
                                    .child(pack.name.clone()),
                            )
                            .child(status_pill(
                                t,
                                format!("v{}", pack.version),
                                PillTone::Neutral,
                            )),
                    )
                    .when_some(source_text, |el, src| {
                        el.child(
                            row()
                                .gap(px(4.))
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(src)
                                .when(pack.official, |r| r.child(verified_badge(t))),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(meta),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .pt(px(4.))
                            .child(
                                button_base(
                                    ("market-avatars-inst-inspect", idx),
                                    t.tr("Inspect", "查看预览"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.open_installed_avatar_pack_detail(
                                            pid_detail.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(has_bots, |el| {
                                el.child(
                                    button_base(
                                        ("market-avatars-inst-bot", idx),
                                        t.tr("Change in Bot settings", "去 Bot 设置换上"),
                                        Some("ArrowRight01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.open_bot_avatar_picker_from_market(
                                                None, window, cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                button_base(
                                    ("market-avatars-inst-remove", idx),
                                    if removing {
                                        t.tr("Removing…", "移除中…")
                                    } else {
                                        t.tr("Remove", "移除")
                                    },
                                    Some("Delete02Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(removing, |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_avatars_remove(pid_remove.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            )
    }

    fn render_loading_skeleton(&self, cols: usize) -> Div {
        let t = self.theme;
        let items: Vec<AnyElement> = (0..cols.max(2))
            .map(|_| {
                card_surface(t)
                    .flex_1()
                    .min_w_0()
                    .h(px(184.))
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w_full()
                            .h(px(86.))
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle")),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .h(px(14.))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle")),
                    )
                    .child(
                        div()
                            .w(px(190.))
                            .h(px(12.))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle")),
                    )
                    .into_any_element()
            })
            .collect();
        render_grid(items, cols)
    }

    fn render_empty_note(&self, text: &str) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon("InformationCircleIcon", 15., t.c("text-tertiary")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(text.to_owned()),
            )
    }

    fn render_info_card(&self, title: &str, body: &str) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .gap(px(4.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .gap(px(6.))
                    .child(icon("InformationCircleIcon", 14., t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(text_medium(title))
                            .text_color(t.c("text-primary"))
                            .child(title.to_owned()),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(body.to_owned()),
            )
    }
}

fn render_grid(items: Vec<AnyElement>, cols: usize) -> Div {
    let cols = cols.max(1);
    let mut grid = col().w_full().gap(px(12.));
    let mut iter = items.into_iter();
    loop {
        let mut row_items = Vec::with_capacity(cols);
        for _ in 0..cols {
            if let Some(el) = iter.next() {
                row_items.push(el);
            }
        }
        if row_items.is_empty() {
            break;
        }
        let missing = cols.saturating_sub(row_items.len());
        let mut line = row().w_full().items_stretch().gap(px(12.));
        for el in row_items {
            line = line.child(div().flex_1().min_w_0().flex().child(el));
        }
        for _ in 0..missing {
            line = line.child(div().flex_1().min_w_0());
        }
        grid = grid.child(line);
    }
    grid
}
