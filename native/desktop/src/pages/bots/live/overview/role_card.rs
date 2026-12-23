//! Bot Overview Identity & inline ROLE.md card with avatar picker (presets, monogram,
//! installed packs, custom upload), real home computer display, and conflict-safe inline ROLE.md editor.

use gpui::{Div, Focusable, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use gpui_component::input::{InputEvent, Textarea, TextareaState};

use super::helpers::{
    BOT_ROLE_CHARS, HomeComputerInfo, InlineRoleDraftState, build_inline_role_patch,
    platform_label, reconcile_inline_role_flags, role_has_delivery_rule, role_line_count,
};
use crate::{
    Workbench,
    bots_live::{LiveBot, bots_error_label},
    pages::kit::{action_btn, pill_badge, surface_card},
    settings::controls::{ghost_btn_small, primary_btn_small, secondary_btn_small},
    ui::{col, icon, row},
};

impl Workbench {
    pub(super) fn render_overview_identity_and_role_card(
        &self,
        bot: &LiveBot,
        home: &HomeComputerInfo,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let read_only = self.is_live_bot_home_offline() || bot.relocated_to.is_some();
        let is_mutating = self.live_bots.is_mutating();
        let action_error = self.live_bots.action_error.as_deref();

        let role_state = window.use_keyed_state(
            SharedString::from(format!("bot-ov-inline-role:{}", bot.id)),
            cx,
            |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(6, 18)
                        .placeholder(t.tr(
                            "For the agents: what it handles, what it leaves alone, and how it hands work back.",
                            "写给智能体看：它管什么、不管什么、做完怎么交付。",
                        ))
                });
                let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, window, _| {
                    if matches!(event, InputEvent::Change) {
                        window.refresh();
                    }
                });
                InlineRoleDraftState::new(input, sub)
            },
        );

        role_state.update(cx, |st, _| {
            reconcile_inline_role_flags(
                &mut st.flags,
                &bot.role_markdown,
                bot.role_hash.as_deref(),
                is_mutating,
                action_error,
            );
        });

        let state_ref = role_state.read(cx);
        let editing = state_ref.flags.editing;
        let base_role = state_ref.flags.base_role.clone();
        let awaiting_save = state_ref.flags.awaiting_save;
        let conflict_banner = state_ref.flags.conflict_banner;
        let inline_error = state_ref.flags.error_code.clone();
        let role_input = state_ref.input.clone();

        let role_lines = role_line_count(&bot.role_markdown);
        let has_delivery_rule = role_has_delivery_rule(&bot.role_markdown);

        let home_line: SharedString = match platform_label(&home.platform) {
            Some(plat) if t.zh => format!("驻留在 {} ({plat})", home.name).into(),
            Some(plat) => format!("Lives on {} ({plat})", home.name).into(),
            None if t.zh => format!("驻留在 {}", home.name).into(),
            None => format!("Lives on {}", home.name).into(),
        };

        let provenance_line: Option<SharedString> = bot.created_by.as_ref().map(|cb| {
            let creator_name = cb
                .bot_id
                .as_deref()
                .and_then(|id| self.live_bots.bots.iter().find(|b| b.id == id))
                .map(|b| b.name.as_str());
            match (cb.kind.as_str(), creator_name) {
                ("bot", Some(name)) => if t.zh {
                    format!("由 Bot「{name}」提议创建")
                } else {
                    format!("Created via Bot \"{name}\"")
                }
                .into(),
                ("agent" | "session", _) => t
                    .tr("Created from an agent session", "由智能体会话提议创建")
                    .into(),
                ("import", _) => t.tr("Imported Bot", "导入创建的 Bot").into(),
                _ => t.tr("Created by you", "由你创建").into(),
            }
        });

        let mut header_actions = row().flex_wrap().gap(px(6.0)).child(
            action_btn(
                "live-bot-ov-avatar-btn",
                Some("SparklesIcon"),
                t.tr("Avatar", "换头像"),
                self.live_bots.overview_avatar_open,
                t,
            )
            .when(read_only, |el| el.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                if read_only {
                    return;
                }
                this.live_bots.overview_avatar_open = !this.live_bots.overview_avatar_open;
                if this.live_bots.overview_avatar_open {
                    this.ensure_live_bot_avatar_packs(cx);
                }
                cx.notify();
            })),
        );

        if editing {
            let rs_cancel = role_state.clone();
            let rs_save = role_state.clone();
            let bot_id_save = bot.id.clone();
            let cur_role_save = bot.role_markdown.clone();
            let draft_now = role_input.read(cx).value().to_string();
            let draft_too_long = draft_now.encode_utf16().count() > BOT_ROLE_CHARS;
            let can_save = !read_only && !is_mutating && !awaiting_save && !draft_too_long;

            header_actions = header_actions
                .child(ghost_btn_small(
                    t,
                    "live-bot-ov-role-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    move |this, _, cx| {
                        rs_cancel.update(cx, |st, _| {
                            st.flags.editing = false;
                            st.flags.awaiting_save = false;
                            st.flags.submitted_role = None;
                            st.flags.conflict_banner = false;
                            st.flags.error_code = None;
                        });
                        if this.live_bots.action_error.as_deref() == Some("conflict") {
                            this.live_bots.action_error = None;
                        }
                        cx.notify();
                    },
                ))
                .child(primary_btn_small(
                    t,
                    "live-bot-ov-role-save",
                    if awaiting_save {
                        t.tr("Saving…", "保存中…")
                    } else {
                        t.tr("Save ROLE.md", "保存 ROLE.md")
                    },
                    can_save,
                    cx,
                    move |this, _, cx| {
                        if !can_save {
                            return;
                        }
                        let (draft, base_hash) = {
                            let st = rs_save.read(cx);
                            (
                                st.input.read(cx).value().to_string(),
                                st.flags.base_hash.clone(),
                            )
                        };
                        match build_inline_role_patch(&draft, &cur_role_save, base_hash.as_deref())
                        {
                            Ok(None) => {
                                rs_save.update(cx, |st, _| {
                                    st.flags.editing = false;
                                    st.flags.conflict_banner = false;
                                    st.flags.error_code = None;
                                });
                                cx.notify();
                            }
                            Ok(Some(patch)) => {
                                rs_save.update(cx, |st, _| {
                                    st.flags.awaiting_save = true;
                                    st.flags.submitted_role = Some(draft);
                                    st.flags.error_code = None;
                                });
                                this.patch_live_bot(bot_id_save.clone(), patch, cx);
                            }
                            Err(code) => {
                                rs_save.update(cx, |st, _| {
                                    if code == "conflict" {
                                        st.flags.conflict_banner = true;
                                    }
                                    st.flags.error_code = Some(code.to_owned());
                                });
                                cx.notify();
                            }
                        }
                    },
                ));
        } else {
            let rs_open = role_state.clone();
            let cur_role = bot.role_markdown.clone();
            let cur_hash = bot.role_hash.clone();
            header_actions = header_actions.child(
                action_btn(
                    "live-bot-ov-edit-role-inline",
                    Some("PencilEdit02Icon"),
                    t.tr("Edit ROLE.md", "编辑 ROLE.md"),
                    false,
                    t,
                )
                .when(read_only, |el| el.opacity(0.5))
                .on_click(cx.listener(move |_, _, window, cx| {
                    if read_only {
                        return;
                    }
                    let input_ent = rs_open.read(cx).input.clone();
                    input_ent.update(cx, |inp, cx| inp.set_value(cur_role.clone(), window, cx));
                    input_ent.read(cx).focus_handle(cx).focus(window, cx);
                    rs_open.update(cx, |st, _| {
                        st.flags.editing = true;
                        st.flags.base_role = cur_role.clone();
                        st.flags.base_hash = cur_hash.clone();
                        st.flags.awaiting_save = false;
                        st.flags.submitted_role = None;
                        st.flags.conflict_banner = false;
                        st.flags.error_code = None;
                    });
                    cx.notify();
                })),
            );
        }

        let mut card = surface_card(t).p(px(16.0)).gap(px(12.0)).child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(self.render_live_bot_avatar(bot, 44.0))
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.c("text-primary"))
                                                .child(t.tr(
                                                    "Identity & Role (ROLE.md)",
                                                    "身份与职责 (ROLE.md)",
                                                )),
                                        )
                                        .when(has_delivery_rule, |el| {
                                            el.child(pill_badge(
                                                t.tr("Delivery rule", "含交付规则"),
                                                t.c("info-tint"),
                                                t.c("info"),
                                            ))
                                        }),
                                )
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!("@{}", bot.handle))
                                        .child("·")
                                        .child(
                                            row()
                                                .gap(px(4.0))
                                                .child(icon(
                                                    "ComputerIcon",
                                                    12.0,
                                                    t.c("text-tertiary"),
                                                ))
                                                .child(home_line),
                                        )
                                        .child("·")
                                        .child(if t.zh {
                                            format!("ROLE.md 共 {role_lines} 行")
                                        } else {
                                            format!("{role_lines} lines in ROLE.md")
                                        }),
                                )
                                .when_some(provenance_line, |el, prov| {
                                    el.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(prov),
                                    )
                                }),
                        ),
                )
                .child(header_actions),
        );

        // Inline Avatar card (5-state preview, presets, monogram, palette, installed packs, crop upload).
        if self.live_bots.overview_avatar_open && !read_only {
            card = card.child(self.render_overview_avatar_card(bot, read_only, cx));
        }

        // Inline ROLE.md editor or read view.
        if editing {
            let draft_val = role_input.read(cx).value().to_string();
            let draft_dirty = draft_val != base_role;
            let draft_lines = role_line_count(&draft_val);
            let draft_chars = draft_val.encode_utf16().count();
            let draft_too_long = draft_chars > BOT_ROLE_CHARS;

            let mut editor_col = col().w_full().gap(px(8.0));

            if conflict_banner {
                let rs_reload = role_state.clone();
                let rs_overwrite = role_state.clone();
                let latest_role = bot.role_markdown.clone();
                let latest_role_over = bot.role_markdown.clone();
                let latest_hash_reload = bot.role_hash.clone();
                let latest_hash_over = bot.role_hash.clone();
                let bot_id_over = bot.id.clone();

                editor_col = editor_col.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("warning"))
                        .bg(t.c("warning-tint"))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(icon("Alert02Icon", 14.5, t.c("warning")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr(
                                            "ROLE.md changed on the host while you were editing. Reload the latest version or explicitly overwrite it with your draft.",
                                            "你编辑期间 ROLE.md 已在宿主机上发生变化。请载入最新版本，或明确选择用你的草稿覆盖。",
                                        )),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(secondary_btn_small(
                                    t,
                                    "live-bot-ov-role-reload",
                                    t.tr("Reload latest", "载入最新"),
                                    Some("RefreshIcon"),
                                    cx,
                                    move |this, window, cx| {
                                        let input_ent = rs_reload.read(cx).input.clone();
                                        input_ent.update(cx, |inp, cx| {
                                            inp.set_value(latest_role.clone(), window, cx)
                                        });
                                        rs_reload.update(cx, |st, _| {
                                            st.flags.base_role = latest_role.clone();
                                            st.flags.base_hash = latest_hash_reload.clone();
                                            st.flags.conflict_banner = false;
                                            st.flags.error_code = None;
                                        });
                                        if this.live_bots.action_error.as_deref()
                                            == Some("conflict")
                                        {
                                            this.live_bots.action_error = None;
                                        }
                                        this.refresh_live_bots(cx);
                                        cx.notify();
                                    },
                                ))
                                .child(primary_btn_small(
                                    t,
                                    "live-bot-ov-role-overwrite",
                                    t.tr("Overwrite with my draft", "用我的草稿覆盖"),
                                    !is_mutating && !draft_too_long && latest_hash_over.is_some(),
                                    cx,
                                    move |this, _, cx| {
                                        let draft =
                                            rs_overwrite.read(cx).input.read(cx).value().to_string();
                                        match build_inline_role_patch(
                                            &draft,
                                            &latest_role_over,
                                            latest_hash_over.as_deref(),
                                        ) {
                                            Ok(None) => {
                                                rs_overwrite.update(cx, |st, _| {
                                                    st.flags.editing = false;
                                                    st.flags.conflict_banner = false;
                                                    st.flags.error_code = None;
                                                    st.flags.base_role = latest_role_over.clone();
                                                    st.flags.base_hash = latest_hash_over.clone();
                                                });
                                                cx.notify();
                                            }
                                            Ok(Some(patch)) => {
                                                rs_overwrite.update(cx, |st, _| {
                                                    st.flags.base_hash = latest_hash_over.clone();
                                                    st.flags.awaiting_save = true;
                                                    st.flags.submitted_role = Some(draft);
                                                    st.flags.conflict_banner = false;
                                                    st.flags.error_code = None;
                                                });
                                                this.patch_live_bot(bot_id_over.clone(), patch, cx);
                                            }
                                            Err(code) => {
                                                rs_overwrite.update(cx, |st, _| {
                                                    st.flags.error_code = Some(code.to_owned());
                                                });
                                                cx.notify();
                                            }
                                        }
                                    },
                                )),
                        ),
                );
            } else if bot.role_hash.is_none() {
                editor_col = editor_col.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("warning"))
                        .bg(t.c("warning-tint"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(t.tr(
                                    "Waiting for ROLE.md version hash from the host before saving.",
                                    "尚未获取到宿主机上的 ROLE.md 版本校验值，请先刷新后再保存。",
                                )),
                        )
                        .child(secondary_btn_small(
                            t,
                            "live-bot-ov-role-refresh-hash",
                            t.tr("Refresh", "刷新"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| {
                                this.refresh_live_bots(cx);
                            },
                        )),
                );
            }

            if let Some(code) = inline_error.as_deref()
                && code != "conflict"
            {
                editor_col = editor_col.child(
                    row()
                        .w_full()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("danger-border"))
                        .bg(t.c("danger-tint"))
                        .child(icon("Alert02Icon", 14.0, t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(bots_error_label(code, t)),
                        ),
                );
            }

            editor_col = editor_col
                .child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if draft_too_long {
                            t.c("danger")
                        } else {
                            t.c("border-strong")
                        })
                        .bg(t.c("bg-app"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Textarea::new(&role_input)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .min_h(px(140.0))
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary")),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "First sentence becomes the Bot's summary · Markdown supported",
                                    "首句会自动作为 Bot 简介 · 支持 Markdown 与「## 交付」规则标题",
                                )),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .when(draft_dirty, |el| {
                                    el.child(pill_badge(
                                        t.tr("Unsaved", "未保存"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    ))
                                })
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(if draft_too_long {
                                            t.c("danger")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .child(if t.zh {
                                            format!(
                                                "{draft_lines} 行 · {draft_chars}/{BOT_ROLE_CHARS} 字符"
                                            )
                                        } else {
                                            format!(
                                                "{draft_lines} lines · {draft_chars}/{BOT_ROLE_CHARS} chars"
                                            )
                                        }),
                                ),
                        ),
                );

            card = card.child(editor_col);
        } else {
            let rs_write = role_state.clone();
            let cur_hash = bot.role_hash.clone();
            let is_empty = bot.role_markdown.trim().is_empty();
            card = card
                .child(
                    col()
                        .w_full()
                        .gap(px(8.0))
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.5))
                                .line_height(px(19.0))
                                .text_color(if is_empty {
                                    t.c("text-tertiary")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(if is_empty {
                                    t.tr(
                                        "No role instructions written yet. Define what this Bot handles, what it leaves alone, and how it delivers work.",
                                        "尚未填写职责说明。写清它负责什么、不碰什么，以及做完后如何交付。",
                                    )
                                    .to_string()
                                } else {
                                    bot.role_markdown.clone()
                                }),
                        )
                        .when(is_empty && !read_only, |el| {
                            el.child(row().child(secondary_btn_small(
                                t,
                                "live-bot-ov-role-write-empty",
                                t.tr("Write ROLE.md", "编写 ROLE.md"),
                                Some("PencilEdit02Icon"),
                                cx,
                                move |_, window, cx| {
                                    let input_ent = rs_write.read(cx).input.clone();
                                    input_ent.update(cx, |inp, cx| {
                                        inp.set_value(String::new(), window, cx)
                                    });
                                    input_ent.read(cx).focus_handle(cx).focus(window, cx);
                                    rs_write.update(cx, |st, _| {
                                        st.flags.editing = true;
                                        st.flags.base_role.clear();
                                        st.flags.base_hash = cur_hash.clone();
                                        st.flags.awaiting_save = false;
                                        st.flags.submitted_role = None;
                                        st.flags.conflict_banner = false;
                                        st.flags.error_code = None;
                                    });
                                    cx.notify();
                                },
                            )))
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "This Bot reads ROLE.md before every chat and dispatched work run.",
                            "每次对话与派发工作前，此 Bot 都会先读取 ROLE.md。",
                        )),
                );
        }

        card
    }
}
