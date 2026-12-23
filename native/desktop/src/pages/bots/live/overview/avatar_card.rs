//! Standalone Bot Overview Avatar card: real-time 5-state expression preview bar, 12 origami
//! presets, 8 palettes, installed local/remote SVG+raster avatar packs (with cross-host bundle
//! transfer), and custom image upload launching the interactive drag-and-zoom crop dialog.
//!
//! Integration in `pages/bots/live/overview.rs` (or `role_card.rs`):
//! 1. Declare `mod avatar_card;` in `pages/bots/live/overview.rs`.
//! 2. Render `self.render_overview_avatar_card(bot, read_only, cx)` inside the avatar drawer.

use gpui::{Div, FontWeight, ObjectFit, div, img, prelude::*, px};
use serde_json::{Map, json};

use crate::{
    Workbench,
    bots_live::{
        LiveBot,
        avatar::{AvatarStatePreview, BotPreset, render_avatar_state_bar, render_origami_tile},
        palette_as_wire, palette_from_wire,
    },
    pages::kit::{BotPalette, action_btn, chip_btn, pill_badge},
    ui::{col, row},
};

impl Workbench {
    pub(super) fn render_overview_avatar_card(
        &self,
        bot: &LiveBot,
        read_only: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_mutating = self.live_bots.is_mutating();
        let disabled = read_only || is_mutating;
        let cur_palette = bot.avatar.palette();
        let cur_preset = bot.avatar.preset();
        let bid_upload = bot.id.clone();

        let live_state = self.live_bots.bot_expression_state(bot, false);
        let active_state = self.live_bots.bot_expression_state(bot, true);
        let available_states = bot.avatar.available_expression_states();
        let preview_raster =
            self.live_bots
                .avatar_image_for_state(bot, active_state, self.theme.dark);

        let state_bar = render_avatar_state_bar(
            self,
            AvatarStatePreview {
                bot_id: &bot.id,
                bot_name: &bot.name,
                avatar: &bot.avatar,
                raster: preview_raster,
                live_state,
                available_states: &available_states,
            },
            t,
            cx,
        );

        let is_mono = bot.avatar.kind == "monogram";
        let bid_mono = bot.id.clone();
        let mut preset_row = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "live-bot-ov-card-monogram",
                t.tr("Monogram", "首字母"),
                is_mono,
                t,
            )
            .when(disabled, |el| el.opacity(0.55))
            .on_click(cx.listener(move |this, _, _, cx| {
                if disabled || is_mono {
                    return;
                }
                let mut patch = Map::new();
                patch.insert("avatarKind".into(), json!("monogram"));
                patch.insert("palette".into(), json!(palette_as_wire(cur_palette)));
                this.patch_live_bot(bid_mono.clone(), patch, cx);
            })),
        );
        for (idx, preset) in BotPreset::ALL.iter().copied().enumerate() {
            let active = bot.avatar.kind == "preset" && cur_preset == preset;
            let bid_p = bot.id.clone();
            let pal = cur_palette;
            preset_row = preset_row.child(
                row()
                    .id(("live-bot-ov-card-preset", idx))
                    .px(px(7.0))
                    .py(px(4.0))
                    .gap(px(5.0))
                    .rounded(px(8.0))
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
                        t.c("bg-surface")
                    })
                    .when(disabled, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        let mut patch = Map::new();
                        patch.insert("avatarKind".into(), json!("preset"));
                        patch.insert("preset".into(), json!(preset.as_wire()));
                        patch.insert("palette".into(), json!(palette_as_wire(pal)));
                        this.patch_live_bot(bid_p.clone(), patch, cx);
                    }))
                    .child(render_origami_tile(preset, cur_palette, 20.0, t))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(preset.label(t)),
                    ),
            );
        }

        let mut pal_row = row().flex_wrap().gap(px(6.0));
        for (idx, pal) in BotPalette::ALL.iter().copied().enumerate() {
            let active = cur_palette == pal;
            let bid_pal = bot.id.clone();
            let av_kind = bot.avatar.kind.clone();
            let av_pack_id = bot.avatar.pack_id.clone();
            let av_avatar_id = bot.avatar.avatar_id.clone();
            let av_text = bot.avatar.text.clone();
            let av_preset = cur_preset;
            pal_row = pal_row.child(
                chip_btn(("live-bot-ov-card-pal", idx), pal.label(t), active, t)
                    .when(disabled, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        if av_kind == "pack"
                            && let (Some(pid), Some(aid)) =
                                (av_pack_id.clone(), av_avatar_id.clone())
                        {
                            this.apply_live_bot_pack_avatar(
                                bid_pal.clone(),
                                pid,
                                aid,
                                Some(pal),
                                cx,
                            );
                            return;
                        }
                        let mut patch = Map::new();
                        if av_kind == "monogram" {
                            patch.insert("avatarKind".into(), json!("monogram"));
                            if let Some(txt) = av_text.as_deref().filter(|s| !s.trim().is_empty()) {
                                patch.insert("monogramText".into(), json!(txt));
                            }
                        } else {
                            patch.insert("avatarKind".into(), json!("preset"));
                            patch.insert("preset".into(), json!(av_preset.as_wire()));
                        }
                        patch.insert("palette".into(), json!(palette_as_wire(pal)));
                        this.patch_live_bot(bid_pal.clone(), patch, cx);
                    })),
            );
        }

        let mut card = col()
            .w_full()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(9.0))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(state_bar)
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Origami presets & color", "折纸形象与配色")),
                    )
                    .child(
                        action_btn(
                            "live-bot-ov-card-upload-img",
                            Some("FolderOpenIcon"),
                            t.tr("Upload & crop image…", "上传并裁剪图片…"),
                            false,
                            t,
                        )
                        .when(disabled, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !disabled {
                                this.pick_live_bot_avatar_file(bid_upload.clone(), cx);
                            }
                        })),
                    ),
            )
            .child(preset_row)
            .child(pal_row);

        if !self.live_bots.avatar_packs.is_empty() {
            let is_remote = self.is_remote_workspace();
            let mut packs_col = col().w_full().gap(px(8.0)).pt(px(4.0)).child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Installed avatar packs", "已安装头像包")),
            );
            for (pki, pack) in self.live_bots.avatar_packs.iter().enumerate() {
                let mut av_row = row().flex_wrap().gap(px(6.0));
                for (avi, av) in pack.avatars.iter().enumerate() {
                    let key = format!("{}:{}", pack.id, av.id);
                    let preview = self.live_bots.pack_preview_images.get(&key).cloned();
                    let active = bot.avatar.kind == "pack"
                        && bot.avatar.pack_id.as_deref() == Some(pack.id.as_str())
                        && bot.avatar.avatar_id.as_deref() == Some(av.id.as_str());
                    let bid_pk = bot.id.clone();
                    let pid = pack.id.clone();
                    let aid = av.id.clone();
                    let source_host_id = pack.source_host_id.clone();
                    let default_pal = av
                        .default_palette
                        .as_deref()
                        .map(palette_from_wire)
                        .or(Some(cur_palette));
                    let pal_arg = (av.mode == "tinted").then_some(default_pal).flatten();
                    let state_count = av.states.len().max(1);

                    let mut tile = row()
                        .id(("live-bot-ov-card-pack-av", pki * 64 + avi))
                        .px(px(7.0))
                        .py(px(4.0))
                        .gap(px(6.0))
                        .rounded(px(8.0))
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
                            t.c("bg-surface")
                        })
                        .when(disabled, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if disabled {
                                return;
                            }
                            this.apply_live_bot_pack_avatar_from_host(
                                bid_pk.clone(),
                                pid.clone(),
                                aid.clone(),
                                pal_arg,
                                source_host_id.clone(),
                                cx,
                            );
                        }));

                    if let Some(im) = preview {
                        tile = tile.child(
                            div()
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(6.0))
                                .overflow_hidden()
                                .child(img(im).size_full().object_fit(ObjectFit::Cover)),
                        );
                    }
                    tile = tile.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(av.name.clone()),
                    );
                    if state_count > 1 {
                        tile = tile.child(pill_badge(
                            if t.zh {
                                format!("{state_count} 态")
                            } else {
                                format!("{state_count}x")
                            },
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ));
                    }
                    av_row = av_row.child(tile);
                }

                let mut pack_header = row()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(pack.name.clone()),
                    );
                if is_remote && pack.source_host_id.is_none() {
                    pack_header = pack_header.child(pill_badge(
                        t.tr(
                            "Local pack · transfers bundle",
                            "本机头像包 · 自动跨主机传输",
                        ),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ));
                }
                packs_col = packs_col.child(pack_header).child(av_row);
            }
            card = card.child(packs_col);
        }

        card
    }
}
