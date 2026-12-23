//! Live Bot Create & Edit form: starter examples, 12 origami presets / monogram / custom upload,
//! agent + model + effort, default chat permission (follow agent / read / write / commands / full),
//! ROLE.md editor, project + whole-computer + extra folder grants, limits, and sync mode.
use gpui::{Div, FontWeight, ObjectFit, SharedString, div, img, prelude::*, px};
use gpui_component::input::{Input, Textarea};

use crate::{
    Workbench,
    bots_live::{
        BotAvatarMode, BotLevel, DraftAvatar, LiveBotMode,
        avatar::{BotPreset, render_monogram_tile, render_origami_tile},
        is_valid_bot_handle, palette_from_wire,
    },
    host::live::{self as host_live, Availability},
    pages::kit::{BotPalette, action_btn, chip_btn, kettu_checkbox, pill_badge, surface_card},
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

struct StarterExample {
    en_name: &'static str,
    zh_name: &'static str,
    handle: &'static str,
    preset: BotPreset,
    palette: BotPalette,
    en_role: &'static str,
    zh_role: &'static str,
}

const STARTER_EXAMPLES: [StarterExample; 3] = [
    StarterExample {
        en_name: "Dev Manager",
        zh_name: "研发管家",
        handle: "dev",
        preset: BotPreset::Fox,
        palette: BotPalette::Fox,
        en_role: "Coordinates feature branches, code checks, and release readiness across assigned projects. Reports concise summaries and asks before destructive operations.",
        zh_role: "统筹已授权项目的开发进度、冒烟检查与发版准备，汇报简洁结论，涉及高风险操作前先在对话中确认。",
    },
    StarterExample {
        en_name: "PR Reviewer",
        zh_name: "PR 审阅员",
        handle: "reviewer",
        preset: BotPreset::Owl,
        palette: BotPalette::Indigo,
        en_role: "Reviews diffs for security boundaries, edge cases, and regressions without editing repository files directly.",
        zh_role: "只读审阅代码改动，重点排查安全边界、边界条件与回归风险，给出清晰的修改建议。",
    },
    StarterExample {
        en_name: "CI On-Call",
        zh_name: "构建值班员",
        handle: "oncall",
        preset: BotPreset::Penguin,
        palette: BotPalette::Amber,
        en_role: "Triages failing CI jobs, isolates minimal reproductions, and drafts targeted fixes with verification commands.",
        zh_role: "排查失败的 CI 任务，区分偶发抖动与真实回归，整理最小复现并提出定向修复方案。",
    },
];

impl Workbench {
    pub(super) fn render_live_bot_form(
        &self,
        editing_bot_id: Option<String>,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_edit = editing_bot_id.is_some();
        let name_val = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let handle_val = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed_name = name_val.trim();
        let trimmed_handle = handle_val.trim().to_ascii_lowercase();
        let handle_bad = !trimmed_handle.is_empty() && !is_valid_bot_handle(&trimmed_handle);
        let saving = self.live_bots.is_mutating();

        let usable_agents: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        a.id != "fake-agent"
                            && (a.id == self.live_bots.form.agent_id
                                || matches!(
                                    a.state,
                                    Availability::Available | Availability::Unchecked
                                ))
                    })
                    .map(|a| (a.id.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let selected_agent = self.live_bots.form.agent_id.clone();
        let has_agent = !selected_agent.is_empty() && selected_agent != "fake-agent";
        let can_submit = !trimmed_name.is_empty()
            && is_valid_bot_handle(&trimmed_handle)
            && has_agent
            && !saving;

        let local_projects: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.projects
                    .iter()
                    .filter(|p| !p.missing)
                    .map(|p| (p.path.clone(), p.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let keeps_image_avatar = is_edit
            && !self.live_bots.form.palette_touched
            && self
                .live_bots
                .form
                .baseline
                .as_ref()
                .is_some_and(|b| b.has_image_avatar);

        let avatar_preview = match self.live_bots.form.avatar_mode {
            BotAvatarMode::Monogram => {
                let text = if self.live_bots.form.monogram_text.trim().is_empty() {
                    trimmed_name
                } else {
                    self.live_bots.form.monogram_text.trim()
                };
                render_monogram_tile(self.live_bots.form.palette, text, 54.0, t)
            }
            BotAvatarMode::Preset => render_origami_tile(
                self.live_bots.form.preset,
                self.live_bots.form.palette,
                54.0,
                t,
            ),
        };

        let draft_preview = match self.live_bots.form.draft_avatar.as_ref() {
            Some(DraftAvatar::Upload { preview, .. }) => Some(preview.clone()),
            Some(DraftAvatar::Pack { pack, avatar, .. }) => self
                .live_bots
                .pack_preview_images
                .get(&format!("{pack}:{avatar}"))
                .cloned(),
            None => None,
        };
        let avatar_preview = draft_preview.map_or(avatar_preview, |image| {
            div()
                .size(px(54.))
                .rounded(px(10.))
                .overflow_hidden()
                .child(img(image).size_full().object_fit(ObjectFit::Cover))
        });
        let avatar_trigger = col()
            .id("live-bot-avatar-trigger")
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.form.palette_open = !this.live_bots.form.palette_open;
                cx.notify();
            }))
            .child(avatar_preview)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if keeps_image_avatar {
                        t.tr("Image (kept)", "图片（保留）")
                    } else {
                        t.tr("Avatar", "换头像")
                    }),
            );

        let mut identity_inputs = col().flex_1().min_w_0().gap(px(8.0));
        if let Some(name_ent) = &self.live_bots.name_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(36.0))
                    .px(px(11.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .child(
                        Input::new(name_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(14.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(handle_ent) = &self.live_bots.handle_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(32.0))
                    .px(px(10.0))
                    .gap(px(3.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if handle_bad {
                        t.c("danger")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(t.c("bg-app"))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.live_bots.form.handle_touched = true;
                        }),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child("@"),
                    )
                    .child(
                        Input::new(handle_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(desc_ent) = &self.live_bots.description_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        Input::new(desc_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if handle_bad {
            identity_inputs =
                identity_inputs.child(div().text_size(px(11.5)).text_color(t.c("danger")).child(
                    t.tr(
                        "A handle uses lowercase letters, digits, - and _",
                        "代号只能用小写字母、数字、- 和 _",
                    ),
                ));
        }

        // Expanded Avatar Picker (Preset 12 animals / Monogram / Palette / Upload on Edit)
        let avatar_picker = self.live_bots.form.palette_open.then(|| {
            let mode = self.live_bots.form.avatar_mode;
            let cur_pal = self.live_bots.form.palette;
            let mut box_col = col()
                .gap(px(10.0))
                .p(px(12.0))
                .rounded(px(9.0))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    chip_btn(
                                        "live-bot-av-mode-preset",
                                        t.tr("Origami", "折纸形象"),
                                        mode == BotAvatarMode::Preset,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.form.avatar_mode = BotAvatarMode::Preset;
                                            this.live_bots.form.draft_avatar=None;
                            this.live_bots.form.palette_touched = true;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    chip_btn(
                                        "live-bot-av-mode-mono",
                                        t.tr("Monogram", "文字徽标"),
                                        mode == BotAvatarMode::Monogram,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.form.avatar_mode =
                                                BotAvatarMode::Monogram;
                                            this.live_bots.form.draft_avatar=None;
                            this.live_bots.form.palette_touched = true;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .map(|el| {
                            let bid=editing_bot_id.clone().unwrap_or_default();
                            el.child(
                                action_btn(
                                    "live-bot-form-upload-avatar",
                                    Some("FolderOpenIcon"),
                                    t.tr("Upload image…", "上传图片…"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.pick_live_bot_avatar_file(bid.clone(), cx);
                                    },
                                )),
                            )
                        }),
                );

            if mode == BotAvatarMode::Preset {
                let mut preset_row = row().flex_wrap().gap(px(6.0));
                for (pi, preset) in BotPreset::ALL.into_iter().enumerate() {
                    let active = self.live_bots.form.preset == preset;
                    preset_row = preset_row.child(
                        row()
                            .id(("live-bot-form-preset", pi))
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_bots.form.preset = preset;
                                this.live_bots.form.draft_avatar=None;
                            this.live_bots.form.palette_touched = true;
                                cx.notify();
                            }))
                            .child(render_origami_tile(preset, cur_pal, 18.0, t))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(preset.label(t)),
                            ),
                    );
                }
                box_col = box_col.child(preset_row);
            } else if let Some(mono_ent) = &self.live_bots.monogram_input {
                box_col = box_col.child(
                    row()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Monogram (1-2 chars):", "徽标文字（1-2 字）：")),
                        )
                        .child(
                            row()
                                .w(px(100.0))
                                .h(px(30.0))
                                .px(px(8.0))
                                .rounded(px(7.0))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .child(
                                    Input::new(mono_ent)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .w_full()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .px_0()
                                        .py_0(),
                                ),
                        ),
                );
            }

            let pal_row = row().flex_wrap().gap(px(6.0)).children(
                BotPalette::ALL.into_iter().enumerate().map(|(pi, pal)| {
                    let active = self.live_bots.form.palette == pal;
                    chip_btn(("live-bot-pal", pi), pal.label(t), active, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.live_bots.form.palette = pal;
                            this.live_bots.form.draft_avatar=None;
                            this.live_bots.form.palette_touched = true;
                            cx.notify();
                        },
                    ))
                }),
            );
            box_col=box_col.child(pal_row);
            for (p,pack) in self.live_bots.avatar_packs.iter().enumerate(){
                let mut tiles=row().flex_wrap().gap(px(6.)).child(pack.name.clone());
                for (i,av) in pack.avatars.iter().enumerate(){
                    let id=pack.id.clone();
                    let avatar=av.id.clone();
                    let source=pack.source_host_id.clone();
                    let palette=(av.mode=="tinted").then(||av.default_palette.as_deref().map(palette_from_wire).unwrap_or(cur_pal));
                    let active=matches!(&self.live_bots.form.draft_avatar, Some(DraftAvatar::Pack{pack,avatar:a,..}) if pack==&id && a==&avatar);
                    let bid=editing_bot_id.clone();
                    let preview=self.live_bots.pack_preview_images.get(&format!("{id}:{avatar}")).cloned();
                    tiles=tiles.child(row().id((SharedString::from(format!("bot-form-pack-{p}")),i)).cursor_pointer().items_center().gap(px(5.)).p(px(6.)).rounded(px(6.))
                        .when(active,|d| d.bg(t.c("bg-selected"))).hover(|d|d.bg(t.c("bg-hover")))
                        .when_some(preview,|d,im|d.child(img(im).size(px(24.)).object_fit(ObjectFit::Cover))).child(av.name.clone())
                        .on_click(cx.listener(move |this,_,_,cx|{
                            if let Some(bot)=bid.as_ref(){
                                this.apply_live_bot_pack_avatar_from_host(bot.clone(),id.clone(),avatar.clone(),palette,source.clone(),cx);
                            }else{
                                this.live_bots.form.draft_avatar=Some(DraftAvatar::Pack{pack:id.clone(),avatar:avatar.clone(),palette,host:source.clone()});
                                this.live_bots.form.palette_touched=true;
                                cx.notify();
                            }
                        })));
                }
                box_col=box_col.child(tiles);
            }
            box_col
        });

        // Starter examples on Create (matching upstream BOT_EXAMPLES)
        let examples_bar = (!is_edit).then(|| {
            let mut ex_row = row().flex_wrap().gap(px(6.0)).child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Start from an example:", "从示例开始：")),
            );
            for (ei, ex) in STARTER_EXAMPLES.iter().enumerate() {
                ex_row = ex_row.child(
                    chip_btn(("live-bot-ex", ei), t.tr(ex.en_name, ex.zh_name), false, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            let t = this.theme;
                            this.live_bots.form.avatar_mode = BotAvatarMode::Preset;
                            this.live_bots.form.preset = ex.preset;
                            this.live_bots.form.palette = ex.palette;
                            this.live_bots.form.draft_avatar = None;
                            this.live_bots.form.palette_touched = true;
                            if let Some(n_inp) = this.live_bots.name_input.clone()
                                && n_inp.read(cx).value().trim().is_empty()
                            {
                                n_inp.update(cx, |st, cx| {
                                    st.set_value(
                                        t.tr(ex.en_name, ex.zh_name).to_string(),
                                        window,
                                        cx,
                                    )
                                });
                            }
                            if !this.live_bots.form.handle_touched
                                && let Some(h_inp) = this.live_bots.handle_input.clone()
                            {
                                h_inp.update(cx, |st, cx| {
                                    st.set_value(ex.handle.to_string(), window, cx)
                                });
                            }
                            if let Some(r_inp) = this.live_bots.role_input.clone() {
                                r_inp.update(cx, |st, cx| {
                                    st.set_value(
                                        t.tr(ex.en_role, ex.zh_role).to_string(),
                                        window,
                                        cx,
                                    )
                                });
                            }
                            cx.notify();
                        }),
                    ),
                );
            }
            ex_row.child(
                chip_btn(
                    "live-bot-ex-blank",
                    t.tr("Start blank", "从空白开始"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(r_inp) = this.live_bots.role_input.clone() {
                        r_inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                    }
                    cx.notify();
                })),
            )
        });

        // Agent + Model + Effort
        let mut agent_chips = row().flex_wrap().gap(px(6.0));
        if usable_agents.is_empty() {
            agent_chips = agent_chips.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(t.tr(
                        "No usable local agent detected yet.",
                        "这台电脑上暂未检测到可用于运行 Bot 的智能体。",
                    )),
            );
        } else {
            for (ai, (ag_id, ag_name)) in usable_agents.into_iter().enumerate() {
                let active = selected_agent == ag_id;
                let mark = host_live::mark(&ag_id);
                let ag_clone = ag_id.clone();
                agent_chips = agent_chips.child(
                    row()
                        .id(("live-bot-agent", ai))
                        .h(px(28.0))
                        .px(px(9.0))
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
                            t.c("bg-app")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_bots.form.agent_id != ag_clone {
                                this.live_bots.form.agent_id = ag_clone.clone();
                                this.live_bots.form.model = None;
                                this.live_bots.form.effort = None;
                                cx.notify();
                            }
                        }))
                        .child(icon(mark, 13.0, agent_mark_color(mark, t)))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(ag_name),
                        ),
                );
            }
        }

        let agent_opts = self.live_bots.agent_options_for(&selected_agent);
        let model_block = agent_opts.filter(|o| !o.models.is_empty()).map(|opts| {
            let mut m_row = row().flex_wrap().gap(px(6.0)).child(
                chip_btn(
                    "live-bot-form-model-def",
                    t.tr("Agent default", "智能体默认"),
                    self.live_bots.form.model.is_none(),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_bots.form.model = None;
                    this.live_bots.form.effort = None;
                    cx.notify();
                })),
            );
            for (mi, choice) in opts.models.iter().take(16).enumerate() {
                let active = self.live_bots.form.model.as_deref() == Some(choice.value.as_str());
                let val = choice.value.clone();
                m_row = m_row.child(
                    chip_btn(("live-bot-form-model", mi), choice.name.clone(), active, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.live_bots.form.model = Some(val.clone());
                            this.live_bots.form.effort = None;
                            cx.notify();
                        }),
                    ),
                );
            }
            col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Model", "默认模型")),
                )
                .child(m_row)
        });

        let effort_block = agent_opts
            .map(|o| o.efforts_for(self.live_bots.form.model.as_deref()))
            .filter(|e| !e.is_empty())
            .map(|efforts| {
                let mut e_row = row().flex_wrap().gap(px(6.0)).child(
                    chip_btn(
                        "live-bot-form-effort-def",
                        t.tr("Default", "默认"),
                        self.live_bots.form.effort.is_none(),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.form.effort = None;
                        cx.notify();
                    })),
                );
                for (ei, choice) in efforts.iter().enumerate() {
                    let active =
                        self.live_bots.form.effort.as_deref() == Some(choice.value.as_str());
                    let val = choice.value.clone();
                    e_row = e_row.child(
                        chip_btn(("live-bot-form-effort", ei), choice.name.clone(), active, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_bots.form.effort = Some(val.clone());
                                cx.notify();
                            })),
                    );
                }
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Reasoning effort", "推理强度")),
                    )
                    .child(e_row)
            });

        // Default chat permission (Follow agent | Read | Write | Commands | Full)
        let mut level_chips = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "live-bot-chat-lvl-follow",
                t.tr("Follow agent default", "跟随智能体默认"),
                self.live_bots.form.chat_level.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.form.chat_level = None;
                this.live_bots.form.chat_level_touched = true;
                cx.notify();
            })),
        );
        for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
            let active = self.live_bots.form.chat_level == Some(lvl);
            level_chips = level_chips.child(
                chip_btn(("live-bot-chat-lvl", li), lvl.label(t), active, t)
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.form.chat_level = Some(lvl);
                        this.live_bots.form.chat_level_touched = true;
                        cx.notify();
                    })),
            );
        }

        // Whole-computer grant
        let mut comp_chips = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "live-bot-form-comp-off",
                t.tr("Off", "不授权整机"),
                self.live_bots.form.computer_grant_level.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.form.computer_grant_level = None;
                cx.notify();
            })),
        );
        for (ci, lvl) in BotLevel::ALL.into_iter().enumerate() {
            let active = self.live_bots.form.computer_grant_level == Some(lvl);
            comp_chips = comp_chips.child(
                chip_btn(("live-bot-form-comp", ci), lvl.short_label(t), active, t)
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.form.computer_grant_level = Some(lvl);
                        cx.notify();
                    })),
            );
        }

        // Local projects
        let mut projects_col = col().gap(px(6.0));
        if local_projects.is_empty() {
            projects_col = projects_col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No registered projects on this computer yet.",
                        "这台电脑上还没有已注册的本地项目。",
                    )),
            );
        } else {
            for (pi, (proj_path, proj_name)) in local_projects.into_iter().enumerate() {
                let granted_level = self
                    .live_bots
                    .form
                    .project_grants
                    .iter()
                    .find(|(p, _)| p == &proj_path)
                    .map(|(_, lvl)| *lvl);
                let p_toggle = proj_path.clone();
                let p_cycle = proj_path.clone();
                projects_col = projects_col.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if granted_level.is_some() {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if granted_level.is_some() {
                            t.c("bg-selected")
                        } else {
                            t.c("bg-app")
                        })
                        .child(
                            row()
                                .id(("live-bot-proj-toggle", pi))
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(pos) = this
                                        .live_bots
                                        .form
                                        .project_grants
                                        .iter()
                                        .position(|(p, _)| p == &p_toggle)
                                    {
                                        this.live_bots.form.project_grants.remove(pos);
                                    } else {
                                        this.live_bots
                                            .form
                                            .project_grants
                                            .push((p_toggle.clone(), BotLevel::Read));
                                    }
                                    cx.notify();
                                }))
                                .child(kettu_checkbox(granted_level.is_some(), t))
                                .child(icon("FolderMark", 13.5, t.c("icon-default")))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(proj_name),
                                ),
                        )
                        .when_some(granted_level, |el, lvl| {
                            el.child(
                                chip_btn(("live-bot-proj-lvl", pi), lvl.label(t), true, t)
                                    .when(lvl == BotLevel::Full, |b| {
                                        b.border_color(t.c("warning")).text_color(t.c("warning"))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(entry) = this
                                            .live_bots
                                            .form
                                            .project_grants
                                            .iter_mut()
                                            .find(|(p, _)| p == &p_cycle)
                                        {
                                            entry.1 = entry.1.next();
                                            cx.notify();
                                        }
                                    })),
                            )
                        }),
                );
            }
        }

        // Extra folders in form
        let mut folders_col = col().gap(px(6.0));
        for (fi, (path, name, lvl)) in self.live_bots.form.folder_grants.iter().enumerate() {
            let p_cycle = path.clone();
            let p_rm = path.clone();
            let lvl = *lvl;
            folders_col = folders_col.child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        row()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(icon("FolderOpenIcon", 13.5, t.c("icon-default")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(name.clone()),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                chip_btn(("live-bot-form-fld-lvl", fi), lvl.label(t), true, t)
                                    .when(lvl == BotLevel::Full, |b| {
                                        b.border_color(t.c("warning")).text_color(t.c("warning"))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(entry) = this
                                            .live_bots
                                            .form
                                            .folder_grants
                                            .iter_mut()
                                            .find(|(p, _, _)| p == &p_cycle)
                                        {
                                            entry.2 = entry.2.next();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                action_btn(
                                    ("live-bot-form-fld-rm", fi),
                                    Some("Cancel01Icon"),
                                    t.tr("Remove", "移除"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.live_bots
                                            .form
                                            .folder_grants
                                            .retain(|(p, _, _)| p != &p_rm);
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }
        for (fi, (host_id, host_name, path, name, lvl)) in
            self.live_bots.form.remote_folder_grants.iter().enumerate()
        {
            let h_cycle = host_id.clone();
            let p_cycle = path.clone();
            let h_rm = host_id.clone();
            let p_rm = path.clone();
            let lvl = *lvl;
            let host_badge = if host_name.is_empty() {
                host_id.clone()
            } else {
                host_name.clone()
            };
            folders_col = folders_col.child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        row()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(icon("FolderOpenIcon", 13.5, t.c("icon-default")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(name.clone()),
                            )
                            .child(pill_badge(
                                host_badge,
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                chip_btn(("live-bot-form-rfld-lvl", fi), lvl.label(t), true, t)
                                    .when(lvl == BotLevel::Full, |b| {
                                        b.border_color(t.c("warning")).text_color(t.c("warning"))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(entry) = this
                                            .live_bots
                                            .form
                                            .remote_folder_grants
                                            .iter_mut()
                                            .find(|(h, _, p, _, _)| h == &h_cycle && p == &p_cycle)
                                        {
                                            entry.4 = entry.4.next();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                action_btn(
                                    ("live-bot-form-rfld-rm", fi),
                                    Some("Cancel01Icon"),
                                    t.tr("Remove", "移除"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.live_bots
                                            .form
                                            .remote_folder_grants
                                            .retain(|(h, _, p, _, _)| !(h == &h_rm && p == &p_rm));
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }
        folders_col = folders_col.child(
            row().gap(px(6.0)).child(
                action_btn(
                    "live-bot-form-pick-folder",
                    Some("FolderOpenIcon"),
                    t.tr("Add extra folder…", "添加额外目录…"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pick_live_bot_extra_folder(None, cx);
                })),
            ),
        );

        // Remote computers & remote projects
        let remote_targets: Vec<_> = self
            .live_bots
            .resources_targets
            .iter()
            .filter(|tgt| tgt.host_id.is_some())
            .cloned()
            .collect();
        let mut remote_col = col().gap(px(8.0));
        for (ti, target) in remote_targets.iter().enumerate() {
            let Some(host_id) = target.host_id.clone() else {
                continue;
            };
            let host_name = target.name.clone();
            let comp_lvl = self
                .live_bots
                .form
                .remote_computer_grants
                .iter()
                .find(|(h, _, _)| h == &host_id)
                .map(|(_, _, l)| *l);
            let h_off = host_id.clone();
            let mut rcomp_chips = row().flex_wrap().gap(px(5.0)).child(
                chip_btn(
                    ("live-bot-form-rcomp-off", ti),
                    t.tr("Computer off", "不授权整机"),
                    comp_lvl.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_bots
                        .form
                        .remote_computer_grants
                        .retain(|(h, _, _)| h != &h_off);
                    cx.notify();
                })),
            );
            for (ci, lvl) in BotLevel::ALL.into_iter().enumerate() {
                let active = comp_lvl == Some(lvl);
                let h_set = host_id.clone();
                let hn_set = host_name.clone();
                rcomp_chips = rcomp_chips.child(
                    chip_btn(
                        ("live-bot-form-rcomp-lvl", ti * 8 + ci),
                        lvl.short_label(t),
                        active,
                        t,
                    )
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(entry) = this
                            .live_bots
                            .form
                            .remote_computer_grants
                            .iter_mut()
                            .find(|(h, _, _)| h == &h_set)
                        {
                            entry.2 = lvl;
                        } else {
                            this.live_bots.form.remote_computer_grants.push((
                                h_set.clone(),
                                hn_set.clone(),
                                lvl,
                            ));
                        }
                        cx.notify();
                    })),
                );
            }

            let mut rproj_col = col().gap(px(5.0));
            for (pi, proj) in target.projects.iter().enumerate() {
                let granted = self
                    .live_bots
                    .form
                    .remote_project_grants
                    .iter()
                    .find(|(h, _, p, _, _)| h == &host_id && p == &proj.path)
                    .map(|(_, _, _, _, l)| *l);
                let h_tog = host_id.clone();
                let hn_tog = host_name.clone();
                let p_tog = proj.path.clone();
                let pn_tog = proj.name.clone();
                let h_cyc = host_id.clone();
                let p_cyc = proj.path.clone();
                rproj_col = rproj_col.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if granted.is_some() {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if granted.is_some() {
                            t.c("bg-selected")
                        } else {
                            t.c("bg-app")
                        })
                        .child(
                            row()
                                .id(("live-bot-form-rproj", ti * 64 + pi))
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(pos) = this
                                        .live_bots
                                        .form
                                        .remote_project_grants
                                        .iter()
                                        .position(|(h, _, p, _, _)| h == &h_tog && p == &p_tog)
                                    {
                                        this.live_bots.form.remote_project_grants.remove(pos);
                                    } else {
                                        this.live_bots.form.remote_project_grants.push((
                                            h_tog.clone(),
                                            hn_tog.clone(),
                                            p_tog.clone(),
                                            pn_tog.clone(),
                                            BotLevel::Read,
                                        ));
                                    }
                                    cx.notify();
                                }))
                                .child(kettu_checkbox(granted.is_some(), t))
                                .child(icon("FolderMark", 13.0, t.c("icon-default")))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .child(proj.name.clone()),
                                ),
                        )
                        .when_some(granted, |el, lvl| {
                            el.child(
                                chip_btn(
                                    ("live-bot-form-rproj-lvl", ti * 64 + pi),
                                    lvl.label(t),
                                    true,
                                    t,
                                )
                                .when(lvl == BotLevel::Full, |b| {
                                    b.border_color(t.c("warning")).text_color(t.c("warning"))
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(entry) = this
                                            .live_bots
                                            .form
                                            .remote_project_grants
                                            .iter_mut()
                                            .find(|(h, _, p, _, _)| h == &h_cyc && p == &p_cyc)
                                        {
                                            entry.4 = entry.4.next();
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                        }),
                );
            }

            remote_col = remote_col.child(
                col()
                    .gap(px(6.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(host_name),
                            )
                            .child(pill_badge(
                                if target.online {
                                    t.tr("Online", "在线")
                                } else {
                                    t.tr("Offline", "离线")
                                },
                                t.c("bg-subtle"),
                                if target.online {
                                    t.c("success")
                                } else {
                                    t.c("text-tertiary")
                                },
                            )),
                    )
                    .child(rcomp_chips)
                    .child(rproj_col),
            );
        }

        // Managed SSH server grants
        let mut ssh_col = col().gap(px(6.0));
        if self.live_bots.resources_ssh.is_empty() && self.live_bots.form.ssh_grants.is_empty() {
            ssh_col = ssh_col.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No managed SSH servers configured on this computer.",
                        "这台电脑尚未配置受管 SSH 服务器。",
                    )),
            );
        } else {
            for (si, srv) in self.live_bots.resources_ssh.iter().enumerate() {
                let granted = self
                    .live_bots
                    .form
                    .ssh_grants
                    .iter()
                    .any(|(id, _)| id == &srv.id);
                let sid = srv.id.clone();
                let sname = srv.alias.clone();
                let addr: SharedString =
                    format!("{}@{}:{}", srv.username, srv.host, srv.port).into();
                ssh_col = ssh_col.child(
                    row()
                        .id(("live-bot-form-ssh", si))
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .border_1()
                        .cursor_pointer()
                        .border_color(if granted {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if granted {
                            t.c("bg-selected")
                        } else {
                            t.c("bg-app")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pos) = this
                                .live_bots
                                .form
                                .ssh_grants
                                .iter()
                                .position(|(id, _)| id == &sid)
                            {
                                this.live_bots.form.ssh_grants.remove(pos);
                            } else {
                                this.live_bots
                                    .form
                                    .ssh_grants
                                    .push((sid.clone(), sname.clone()));
                            }
                            cx.notify();
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(kettu_checkbox(granted, t))
                                .child(
                                    col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .text_color(t.c("text-primary"))
                                                .child(srv.alias.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.0))
                                                .text_color(t.c("text-tertiary"))
                                                .child(addr),
                                        ),
                                ),
                        )
                        .when(srv.tier == "production", |el| {
                            el.child(pill_badge(
                                t.tr("Production", "生产"),
                                t.c("bg-subtle"),
                                t.c("warning"),
                            ))
                        }),
                );
            }
        }

        // MCP tool grants (detected servers + manual concrete server/tool)
        let mut mcp_col = col().gap(px(6.0));
        if !self.live_bots.form.mcp_tool_grants.is_empty() {
            let mut granted_row = row().flex_wrap().gap(px(6.0));
            for (mi, (srv, tool)) in self.live_bots.form.mcp_tool_grants.iter().enumerate() {
                let s_rm = srv.clone();
                let t_rm = tool.clone();
                granted_row = granted_row.child(
                    chip_btn(
                        ("live-bot-form-mcp-rm", mi),
                        format!("{srv} / {tool} ×"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots
                            .form
                            .mcp_tool_grants
                            .retain(|(s, tl)| !(s == &s_rm && tl == &t_rm));
                        cx.notify();
                    })),
                );
            }
            mcp_col = mcp_col.child(granted_row);
        }
        for (si, srv) in self.live_bots.resources_mcp.iter().enumerate() {
            if srv.tools.is_empty() {
                continue;
            }
            let mut tool_chips = row().flex_wrap().gap(px(5.0));
            for (ti, tool) in srv.tools.iter().take(24).enumerate() {
                let granted = self
                    .live_bots
                    .form
                    .mcp_tool_grants
                    .iter()
                    .any(|(s, tl)| s == &srv.server && tl == &tool.name);
                let s_name = srv.server.clone();
                let t_name = tool.name.clone();
                tool_chips = tool_chips.child(
                    chip_btn(
                        ("live-bot-form-mcp-t", si * 64 + ti),
                        tool.name.clone(),
                        granted,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(pos) = this
                            .live_bots
                            .form
                            .mcp_tool_grants
                            .iter()
                            .position(|(s, tl)| s == &s_name && tl == &t_name)
                        {
                            this.live_bots.form.mcp_tool_grants.remove(pos);
                        } else {
                            this.live_bots
                                .form
                                .mcp_tool_grants
                                .push((s_name.clone(), t_name.clone()));
                        }
                        cx.notify();
                    })),
                );
            }
            mcp_col = mcp_col.child(
                col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(srv.title.clone()),
                    )
                    .child(tool_chips),
            );
        }
        if let (Some(srv_inp), Some(tool_inp)) = (
            self.live_bots.mcp_server_input.as_ref(),
            self.live_bots.mcp_tool_input.as_ref(),
        ) {
            mcp_col = mcp_col.child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(srv_inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary")),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(tool_inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary")),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-bot-form-mcp-add",
                            Some("PlusSignIcon"),
                            t.tr("Add", "添加"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_live_bot_mcp_grant(None, window, cx);
                        })),
                    ),
            );
        }

        // Quick limits row in form
        let lim = &self.live_bots.form.limits;
        let limits_summary: SharedString = lim
            .summary(t)
            .map(SharedString::from)
            .unwrap_or_else(|| t.tr("Unlimited", "无限制").into());
        let mut limits_row = row().flex_wrap().gap(px(6.0));
        for (i, val) in [None, Some(1), Some(2), Some(4), Some(8)]
            .into_iter()
            .enumerate()
        {
            let active = lim.max_concurrent == val;
            let lbl: SharedString = match val {
                None => t.tr("Concurrent: ∞", "并发：不限").into(),
                Some(n) => if t.zh {
                    format!("并发 {n}")
                } else {
                    format!("{n} concurrent")
                }
                .into(),
            };
            limits_row = limits_row.child(
                chip_btn(("live-bot-form-lim-c", i), lbl, active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_bots.form.limits.max_concurrent = val;
                        cx.notify();
                    },
                )),
            );
        }
        for (i, val) in [None, Some(30), Some(60), Some(120)]
            .into_iter()
            .enumerate()
        {
            let active = lim.time_limit_minutes == val;
            let lbl: SharedString = match val {
                None => t.tr("Time: ∞", "时长：不限").into(),
                Some(n) => if t.zh {
                    format!("单次 {n} 分钟")
                } else {
                    format!("{n}m cap")
                }
                .into(),
            };
            limits_row = limits_row.child(
                chip_btn(("live-bot-form-lim-t", i), lbl, active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_bots.form.limits.time_limit_minutes = val;
                        cx.notify();
                    },
                )),
            );
        }

        let is_replica = self.live_bots.form.sync_mode == "replica";
        let from_proposal = self.active_create_proposal().is_some();

        let mut card = surface_card(t)
            .p(px(18.0))
            .gap(px(16.0))
            .when(from_proposal, |el| {
                el.child(
                    row()
                        .w_full()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(icon("SparklesIcon", 14.0, t.c("info")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "Pre-filled from a Bot creation proposal. Review or edit any fields below, then click Create Bot.",
                                    "已按 Bot 创建提议预填表单。可自由修改以下任意项，确认后点击「创建 Bot」。",
                                )),
                        ),
                )
            })
            .child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .when(narrow, |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-form-back",
                                        Some("ArrowLeft01Icon"),
                                        t.tr("Back", "返回"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.live_bots.mode = LiveBotMode::Browse;
                                        this.live_bots.narrow_detail_open = false;
                                        cx.notify();
                                    })),
                                )
                            })
                            .child(
                                div()
                                    .font_family("Manrope")
                                    .text_size(px(17.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(if is_edit {
                                        t.tr("Edit Bot", "编辑 Bot")
                                    } else {
                                        t.tr("New Bot", "新建 Bot")
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(pill_badge(
                                t.tr("This computer", "本机"),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                            .child(
                                chip_btn(
                                    "live-bot-form-sync",
                                    if is_replica {
                                        t.tr("Replica", "多机分身")
                                    } else {
                                        t.tr("Single computer", "单机常驻")
                                    },
                                    is_replica,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_bots.form.sync_mode =
                                        if this.live_bots.form.sync_mode == "replica" {
                                            "single_host".into()
                                        } else {
                                            "replica".into()
                                        };
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(14.0))
                    .child(avatar_trigger)
                    .child(identity_inputs),
            )
            .when_some(avatar_picker, |el, picker| el.child(picker))
            .child(
                col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Agent & Model", "智能体与模型")),
                    )
                    .child(agent_chips)
                    .when_some(model_block, |el, b| el.child(b))
                    .when_some(effort_block, |el, b| el.child(b)),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Default chat permission", "默认对话权限")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Defaults to following the agent's own mode. Full access can be enabled explicitly when needed.",
                                "默认跟随智能体自身模式，需要时可明确开启完全访问权限。",
                            )),
                    )
                    .child(level_chips),
            );

        if let Some(role_ent) = &self.live_bots.role_input {
            card = card.child(
                col()
                    .gap(px(6.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Role (ROLE.md)", "职责 (ROLE.md)")),
                            )
                            .when_some(
                                editing_bot_id
                                    .as_ref()
                                    .filter(|_| {
                                        self.live_bots.action_error.as_deref() == Some("conflict")
                                    })
                                    .cloned(),
                                |el, bid| {
                                    el.child(
                                        action_btn(
                                            "live-bot-role-reload",
                                            Some("RefreshIcon"),
                                            t.tr("Reload latest ROLE.md", "载入最新 ROLE.md"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_live_bot_edit(&bid, window, cx);
                                            }),
                                        ),
                                    )
                                },
                            ),
                    )
                    .when_some(examples_bar, |el, bar| el.child(bar))
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .child(
                                Textarea::new(role_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .min_h(px(96.0))
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary")),
                            ),
                    ),
            );
        }

        let edit_bot_for_refresh = editing_bot_id.clone();
        card = card
            .child(
                col()
                    .gap(px(8.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Projects, Computer & Folders", "项目、整机与额外目录授权")),
                            )
                            .child(
                                action_btn(
                                    "live-bot-form-refresh-res",
                                    Some("RefreshIcon"),
                                    t.tr("Refresh computers", "刷新电脑"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.refresh_live_bot_resources(
                                            edit_bot_for_refresh.clone(),
                                            true,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Click a project to grant Read only, then click its badge to cycle Read / Write / Commands / Full access.",
                                "勾选项目默认授予只读，点击右侧权限标签可在只读 / 读写文件 / 读写 + 命令 / 完全访问间切换。",
                            )),
                    )
                    .child(comp_chips)
                    .child(projects_col)
                    .child(folders_col)
                    .when(!remote_targets.is_empty(), |el| {
                        el.child(
                            col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Paired computers", "已配对远端电脑")),
                                )
                                .child(remote_col),
                        )
                    }),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("SSH Servers", "SSH 服务器授权")),
                    )
                    .child(ssh_col),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("MCP Tool Grants", "MCP 工具授权")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Grant concrete MCP tools by server and tool name (no wildcards).",
                                "按具体服务器与工具名逐项授权 MCP 工具（不支持通配符）。",
                            )),
                    )
                    .child(mcp_col),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Limits", "运行限额")),
                            )
                            .child(pill_badge(
                                limits_summary,
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            )),
                    )
                    .child(limits_row),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-form-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.mode = LiveBotMode::Browse;
                            this.live_bots.form = crate::bots_live::BotFormDraft::default();
                            this.live_bots.action_error = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-form-submit",
                            Some("Tick02Icon"),
                            if saving {
                                t.tr("Saving…", "保存中…")
                            } else if is_edit {
                                t.tr("Save changes", "保存修改")
                            } else {
                                t.tr("Create Bot", "创建 Bot")
                            },
                            can_submit,
                            t,
                        )
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .when(!can_submit, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_live_bot_form(cx);
                        })),
                    ),
            );

        card
    }
}
