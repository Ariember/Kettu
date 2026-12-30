//! Full-page upstream-aligned New Bot ("Build in Kettu") & Edit Bot form:
//! eyebrow + Build/External segmented switcher, 56px Indigo Owl avatar with circular edit badge
//! and 3-tab popover picker, frameless 22px display name, inline @handle / host / sync / model
//! metadata strip, ROLE.md card with examples menu and bottom hint bar, auto-drafted description,
//! structured Resources (Workspace, Projects & computers, SSH servers), and sticky-clean footer.

use gpui::{Div, FontWeight, MouseButton, ObjectFit, SharedString, div, img, prelude::*, px};
use gpui_component::input::{Input, Textarea};

use super::external::{
    NewBotKind, local_platform_mark, render_disabled_primary_btn, render_new_bot_header,
};
use crate::{
    Workbench,
    bots_live::{
        BotAvatarMode, BotLevel, DraftAvatar, LiveBotMode,
        avatar::{BotPreset, render_monogram_tile, render_origami_tile},
        bots_error_label,
        external::{AvatarPickerTab, GrantAccessChoice, HandleValidation, validate_bot_handle},
        palette_from_wire,
    },
    host::live::{self as host_live, Availability},
    pages::kit::{BotPalette, action_btn, chip_btn, kettu_checkbox, pill_badge},
    settings::controls::{primary_btn, secondary_btn, segments},
    sidebar::{agent_mark_color, popover_shadows},
    ui::{Theme, col, icon, row},
};

struct ExampleMenuEntry {
    id: &'static str,
    en_name: &'static str,
    zh_name: &'static str,
    en_desc: &'static str,
    zh_desc: &'static str,
    preset: BotPreset,
    palette: BotPalette,
}

const EXAMPLE_ENTRIES: [ExampleMenuEntry; 3] = [
    ExampleMenuEntry {
        id: "dev-manager",
        en_name: "Dev Manager",
        zh_name: "研发管家",
        en_desc: "Ships scoped changes and runs checks across granted repos",
        zh_desc: "在已授权仓库里拆解实现需求、运行检查并汇报",
        preset: BotPreset::Fox,
        palette: BotPalette::Fox,
    },
    ExampleMenuEntry {
        id: "pr-reviewer",
        en_name: "PR Reviewer",
        zh_name: "PR 审查官",
        en_desc: "Reads diffs for bugs, edge cases, and missing tests",
        zh_desc: "只读审阅代码差异，指出逻辑漏洞与边界问题",
        preset: BotPreset::Owl,
        palette: BotPalette::Indigo,
    },
    ExampleMenuEntry {
        id: "ci-oncall",
        en_name: "CI On-Call",
        zh_name: "CI 值班员",
        en_desc: "Triages failing CI jobs and isolates minimal fixes",
        zh_desc: "排查失败的 CI 检查，定位根因并给出最小修复",
        preset: BotPreset::Penguin,
        palette: BotPalette::Amber,
    },
];

const GRANT_KEY_LOCAL_COMP: &str = "local:computer";

fn local_proj_key(path: &str) -> String {
    format!("local:proj:{path}")
}

fn remote_comp_key(host_id: &str) -> String {
    format!("remote:comp:{host_id}")
}

fn remote_proj_key(host_id: &str, path: &str) -> String {
    format!("remote:proj:{host_id}\0{path}")
}

impl Workbench {
    pub(super) fn render_live_bot_form(
        &self,
        editing_bot_id: Option<String>,
        _narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_edit = editing_bot_id.is_some();
        let ui = &self.live_bots.new_bot_ui;
        let form = &self.live_bots.form;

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
        let trimmed_handle = handle_val
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let saving = self.live_bots.is_mutating();

        let handle_check = if trimmed_handle.is_empty() {
            None
        } else {
            Some(validate_bot_handle(
                &trimmed_handle,
                &self.live_bots.bots,
                editing_bot_id.as_deref(),
            ))
        };
        let handle_error_msg: Option<&'static str> = match &handle_check {
            Some(HandleValidation::Invalid) => Some(t.tr(
                "Use lowercase letters, digits, - and _, starting with a letter or digit.",
                "代号需以小写字母或数字开头，只能包含小写字母、数字、- 和 _。",
            )),
            Some(HandleValidation::Taken(_)) => Some(t.tr(
                "Another Bot already uses this handle.",
                "已有其他 Bot 使用了这个代号。",
            )),
            _ if ui.server_handle_error.is_some() => Some(t.tr(
                "This handle is already taken on the host.",
                "这个代号在宿主上已被占用。",
            )),
            _ => None,
        };

        let usable_agents: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        a.id != "fake-agent"
                            && (a.id == form.agent_id
                                || matches!(
                                    a.state,
                                    Availability::Available | Availability::Unchecked
                                ))
                    })
                    .map(|a| (a.id.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let selected_agent = form.agent_id.clone();
        let has_agent = !selected_agent.is_empty() && selected_agent != "fake-agent";
        let handle_valid = matches!(handle_check, Some(HandleValidation::Ok(_)))
            && ui.server_handle_error.is_none();
        let can_submit = !trimmed_name.is_empty() && handle_valid && has_agent && !saving;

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

        let self_target = self
            .live_bots
            .resources_targets
            .iter()
            .find(|tgt| tgt.self_host || tgt.host_id.is_none());
        let host_label = self_target
            .map(|tgt| tgt.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.tr("This computer", "本机"));
        let host_platform = self_target.map(|tgt| tgt.platform.as_str());

        let from_proposal = self.active_create_proposal().is_some();
        let page_title = if is_edit {
            t.tr("Edit Bot", "编辑 Bot")
        } else {
            t.tr("New Bot", "新建 Bot")
        };

        let ident_row = self.render_identity_row(
            trimmed_name,
            &trimmed_handle,
            handle_error_msg,
            host_label,
            host_platform,
            &selected_agent,
            &usable_agents,
            is_edit,
            t,
            cx,
        );

        let avatar_popover = form.palette_open.then(|| {
            self.render_avatar_picker_popover(trimmed_name, editing_bot_id.clone(), t, cx)
        });
        let sync_popover = ui
            .sync_menu_open
            .then(|| self.render_sync_mode_popover(t, cx));
        let agent_popover = ui
            .agent_picker_open
            .then(|| self.render_agent_model_popover(&selected_agent, &usable_agents, t, cx));

        let role_section = self.render_role_section(is_edit, editing_bot_id.clone(), t, cx);
        let desc_section = self.render_description_section(t);
        let resources_section = self.render_resources_section(
            trimmed_name,
            host_label,
            &local_projects,
            editing_bot_id.clone(),
            t,
            cx,
        );
        let edit_extras = is_edit.then(|| self.render_edit_extra_settings(t, cx));

        let footer_note: (SharedString, bool) = if let Some(code) = &self.live_bots.action_error {
            (bots_error_label(code, t).into(), true)
        } else if trimmed_name.is_empty() {
            (t.tr("Give it a name first", "先起个名字").into(), false)
        } else if let Some(err) = handle_error_msg {
            (err.into(), true)
        } else if trimmed_handle.is_empty() {
            (t.tr("Choose a handle first", "先填一个代号").into(), false)
        } else if !has_agent {
            (
                t.tr(
                    "No available agent on this computer",
                    "当前电脑上没有可用智能体",
                )
                .into(),
                true,
            )
        } else if is_edit {
            (
                t.tr(
                    "Changes apply to new chats and future runs.",
                    "保存后会应用到接下来的对话与任务。",
                )
                .into(),
                false,
            )
        } else {
            (
                t.tr(
                    "Add channels and webhooks later in Settings › Channels & triggers",
                    "入口和 Webhook 建好后在它的「设置 › 入口与触发」里加",
                )
                .into(),
                false,
            )
        };

        let submit_label = if saving {
            t.tr("Saving…", "保存中…")
        } else if is_edit {
            t.tr("Save", "保存")
        } else {
            t.tr("Create", "创建")
        };
        let submit_btn = if can_submit {
            primary_btn(
                t,
                "live-bot-form-submit",
                submit_label,
                None,
                cx,
                |this, _, cx| {
                    this.submit_live_bot_form(cx);
                },
            )
            .into_any_element()
        } else {
            render_disabled_primary_btn("live-bot-form-submit-disabled", submit_label, t)
                .into_any_element()
        };

        let footer = row()
            .w_full()
            .pt(px(8.0))
            .gap(px(12.0))
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(if footer_note.1 {
                        t.c("danger")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(footer_note.0),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.0))
                    .items_center()
                    .child(secondary_btn(
                        t,
                        "live-bot-form-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, window, cx| {
                            this.live_bots.mode = LiveBotMode::Browse;
                            this.live_bots.form = crate::bots_live::BotFormDraft::default();
                            this.live_bots.new_bot_ui =
                                crate::bots_live::external::NewBotUiState::default();
                            this.live_bots.action_error = None;
                            if this.live_bots.bots.is_empty() {
                                this.navigate(crate::Page::Chat, window, cx);
                            } else {
                                cx.notify();
                            }
                        },
                    ))
                    .child(submit_btn),
            );

        col()
            .w_full()
            .gap(px(22.0))
            .child(render_new_bot_header(
                NewBotKind::BuiltIn,
                !is_edit && !from_proposal,
                page_title,
                t,
                cx,
            ))
            .when(from_proposal, |el| {
                el.child(
                    row()
                        .w_full()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-surface"))
                        .child(icon("SparklesIcon", 14.0, t.c("info")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "Pre-filled from a Bot creation proposal. Review any fields below, then click Create.",
                                    "已按 Bot 创建提议预填表单。可自由修改以下任意项，确认后点击「创建」。",
                                )),
                        ),
                )
            })
            .child(
                col()
                    .w_full()
                    .gap(px(10.0))
                    .child(ident_row)
                    .when_some(avatar_popover, |el, pop| el.child(pop))
                    .when_some(sync_popover, |el, pop| el.child(pop))
                    .when_some(agent_popover, |el, pop| el.child(pop)),
            )
            .child(role_section)
            .child(desc_section)
            .child(resources_section)
            .when_some(edit_extras, |el, ex| el.child(ex))
            .child(footer)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_identity_row(
        &self,
        trimmed_name: &str,
        trimmed_handle: &str,
        handle_error_msg: Option<&'static str>,
        host_label: &str,
        host_platform: Option<&str>,
        selected_agent: &str,
        usable_agents: &[(String, String)],
        is_edit: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let form = &self.live_bots.form;
        let ui = &self.live_bots.new_bot_ui;

        let base_avatar = match form.avatar_mode {
            BotAvatarMode::Monogram => {
                let text = if form.monogram_text.trim().is_empty() {
                    trimmed_name
                } else {
                    form.monogram_text.trim()
                };
                render_monogram_tile(form.palette, text, 56.0, t)
            }
            BotAvatarMode::Preset => render_origami_tile(form.preset, form.palette, 56.0, t),
        };
        let draft_preview = match form.draft_avatar.as_ref() {
            Some(DraftAvatar::Upload { preview, .. }) => Some(preview.clone()),
            Some(DraftAvatar::Pack { pack, avatar, .. }) => self
                .live_bots
                .pack_preview_images
                .get(&format!("{pack}:{avatar}"))
                .cloned(),
            None => None,
        };
        let avatar_face = draft_preview.map_or(base_avatar, |image| {
            div()
                .size(px(56.0))
                .rounded(px(14.0))
                .overflow_hidden()
                .child(img(image).size_full().object_fit(ObjectFit::Cover))
        });

        let avatar_trigger = div()
            .id("live-bot-avatar-trigger")
            .relative()
            .flex_none()
            .size(px(56.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.live_bots.form.palette_open;
                this.live_bots.new_bot_ui.close_popups();
                this.live_bots.form.palette_open = next;
                cx.notify();
            }))
            .child(avatar_face)
            .child(
                div()
                    .absolute()
                    .right(px(-3.0))
                    .bottom(px(-3.0))
                    .size(px(20.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .shadow(popover_shadows(t))
                    .child(icon("Edit02Icon", 11.0, t.c("text-secondary"))),
            );

        let name_field = self.live_bots.name_input.as_ref().map(|name_ent| {
            row().w_full().h(px(30.0)).items_center().child(
                Input::new(name_ent)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .w_full()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .px_0()
                    .py_0(),
            )
        });

        let handle_chars = trimmed_handle.chars().count().clamp(3, 20);
        let handle_width = (handle_chars as f32 * 7.8 + 10.0).clamp(36.0, 176.0);
        let handle_inline = self.live_bots.handle_input.as_ref().map(|handle_ent| {
            row()
                .items_center()
                .px(px(2.0))
                .rounded(px(4.0))
                .when(handle_error_msg.is_some(), |el| {
                    el.bg(t.c("danger").opacity(0.08))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.live_bots.form.handle_touched = true;
                    }),
                )
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(if handle_error_msg.is_some() {
                            t.c("danger")
                        } else {
                            t.c("text-tertiary")
                        })
                        .child("@"),
                )
                .child(
                    div().w(px(handle_width)).child(
                        Input::new(handle_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .text_color(if handle_error_msg.is_some() {
                                t.c("danger")
                            } else {
                                t.c("text-secondary")
                            })
                            .px_0()
                            .py_0(),
                    ),
                )
        });

        let is_replica = form.sync_mode == "replica";
        let sync_label = if is_replica {
            t.tr("Synced copy", "多机副本")
        } else {
            t.tr("Single instance", "单实例")
        };
        let sync_trigger = row()
            .id("live-bot-sync-trigger")
            .gap(px(3.0))
            .px(px(5.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .items_center()
            .cursor_pointer()
            .when(ui.sync_menu_open, |el| el.bg(t.c("bg-hover")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.live_bots.new_bot_ui.sync_menu_open;
                this.live_bots.form.palette_open = false;
                this.live_bots.new_bot_ui.close_popups();
                this.live_bots.new_bot_ui.sync_menu_open = next;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(sync_label),
            )
            .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary")));

        let (agent_mark, model_label, effort_label) =
            self.resolved_agent_model_summary(selected_agent, usable_agents, t);
        let agent_trigger = row()
            .id("live-bot-agent-trigger")
            .gap(px(5.0))
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .items_center()
            .cursor_pointer()
            .when(ui.agent_picker_open, |el| el.bg(t.c("bg-hover")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.live_bots.new_bot_ui.agent_picker_open;
                this.live_bots.form.palette_open = false;
                this.live_bots.new_bot_ui.close_popups();
                this.live_bots.new_bot_ui.agent_picker_open = next;
                this.live_bots.new_bot_ui.agent_picker_preview =
                    Some(this.live_bots.form.agent_id.clone());
                cx.notify();
            }))
            .child(icon(agent_mark, 13.5, agent_mark_color(agent_mark, t)))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(model_label),
            )
            .when_some(effort_label, |el, eff| {
                el.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(eff),
                )
            })
            .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary")));

        let meta_row = row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .text_size(px(12.5))
            .text_color(t.c("text-tertiary"))
            .when_some(handle_inline, |el, h| el.child(h))
            .child(div().text_color(t.c("text-tertiary")).child("·"))
            .child(
                row()
                    .gap(px(4.0))
                    .items_center()
                    .child(icon(
                        local_platform_mark(host_platform),
                        12.5,
                        t.c("text-tertiary"),
                    ))
                    .child(if t.zh {
                        format!("住在 {host_label}")
                    } else {
                        format!("Lives on {host_label}")
                    }),
            )
            .child(div().text_color(t.c("text-tertiary")).child("·"))
            .child(sync_trigger)
            .child(div().text_color(t.c("text-tertiary")).child("·"))
            .child(agent_trigger);

        let hint_line = if let Some(err) = handle_error_msg {
            div()
                .text_size(px(12.0))
                .text_color(t.c("danger"))
                .child(err)
        } else {
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(if is_edit {
                    t.tr(
                        "Used to @mention this Bot. Changing it updates future mentions.",
                        "用于 @ 提及此 Bot，不可与其他 Bot 重复",
                    )
                } else {
                    t.tr(
                        "Used to @mention this Bot. Must be unique.",
                        "用于 @ 提及此 Bot，不可与其他 Bot 重复",
                    )
                })
        };

        row()
            .w_full()
            .items_start()
            .gap(px(16.0))
            .child(avatar_trigger)
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.0))
                    .when_some(name_field, |el, f| el.child(f))
                    .child(meta_row)
                    .child(hint_line),
            )
    }

    fn resolved_agent_model_summary(
        &self,
        selected_agent: &str,
        usable_agents: &[(String, String)],
        t: Theme,
    ) -> (&'static str, SharedString, Option<SharedString>) {
        let form = &self.live_bots.form;
        if selected_agent.is_empty() {
            return (
                "RoboticIcon",
                t.tr("Choose agent", "选择智能体").into(),
                None,
            );
        }
        let mark = host_live::mark(selected_agent);
        let agent_name = usable_agents
            .iter()
            .find(|(id, _)| id == selected_agent)
            .map(|(_, n)| n.as_str())
            .unwrap_or(selected_agent);
        let opts = self.live_bots.agent_options_for(selected_agent);
        let model_label: SharedString = if let Some(val) = form.model.as_deref() {
            opts.and_then(|o| o.models.iter().find(|m| m.value == val))
                .map(|m| m.name.clone())
                .unwrap_or_else(|| val.to_owned())
                .into()
        } else if let Some(first) = opts.and_then(|o| o.models.first()) {
            first.name.clone().into()
        } else {
            agent_name.to_owned().into()
        };
        let efforts = opts
            .map(|o| o.efforts_for(form.model.as_deref()))
            .unwrap_or(&[]);
        let effort_label: Option<SharedString> = if let Some(eff) = form.effort.as_deref() {
            Some(
                efforts
                    .iter()
                    .find(|e| e.value == eff)
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| eff.to_owned())
                    .into(),
            )
        } else {
            efforts.first().map(|e| e.name.clone().into())
        };
        (mark, model_label, effort_label)
    }

    fn render_avatar_picker_popover(
        &self,
        trimmed_name: &str,
        editing_bot_id: Option<String>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let form = &self.live_bots.form;
        let tab = self.live_bots.new_bot_ui.avatar_tab;
        let cur_pal = form.palette;

        let tabs = segments::with_suffixes::<true, AvatarPickerTab>(
            t,
            "live-bot-avatar-tabs",
            tab,
            vec![
                (
                    AvatarPickerTab::Preset,
                    t.tr("Presets & packs", "预设与头像包"),
                    None,
                ),
                (AvatarPickerTab::Monogram, t.tr("Monogram", "字标"), None),
                (AvatarPickerTab::Upload, t.tr("Upload", "上传"), None),
            ],
            |_| true,
            cx,
            |this, next, _, cx| {
                this.live_bots.new_bot_ui.avatar_tab = next;
                match next {
                    AvatarPickerTab::Preset => {
                        this.live_bots.form.avatar_mode = BotAvatarMode::Preset;
                    }
                    AvatarPickerTab::Monogram => {
                        this.live_bots.form.avatar_mode = BotAvatarMode::Monogram;
                        this.live_bots.form.draft_avatar = None;
                        this.live_bots.form.palette_touched = true;
                    }
                    AvatarPickerTab::Upload => {}
                }
                cx.notify();
            },
        );

        let header = row()
            .w_full()
            .justify_between()
            .items_center()
            .child(tabs)
            .child(
                div()
                    .id("live-bot-avatar-close")
                    .size(px(24.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.form.palette_open = false;
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 13.0, t.c("text-tertiary"))),
            );

        let swatches = {
            let mut srow = row().gap(px(8.0)).items_center();
            for (pi, pal) in BotPalette::ALL.into_iter().enumerate() {
                let active = cur_pal == pal;
                let (_, fg) = pal.colors(t);
                srow = srow.child(
                    div()
                        .id(("live-bot-pal-swatch", pi))
                        .size(px(22.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .border_2()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            gpui::transparent_black()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.form.palette = pal;
                            this.live_bots.form.draft_avatar = None;
                            this.live_bots.form.palette_touched = true;
                            cx.notify();
                        }))
                        .child(div().size(px(15.0)).rounded_full().bg(fg)),
                );
            }
            srow
        };

        let mut body = col().w_full().gap(px(12.0));
        match tab {
            AvatarPickerTab::Preset => {
                // 6-column x 2-row origami preset grid matching upstream `.kbp-grid`
                let mut grid = col().w_full().gap(px(6.0));
                for chunk_ix in 0..2 {
                    let start = chunk_ix * 6;
                    let end = (start + 6).min(BotPreset::ALL.len());
                    let mut grid_row = row().w_full().gap(px(6.0));
                    for (offset, &preset) in BotPreset::ALL[start..end].iter().enumerate() {
                        let pi = start + offset;
                        let active = form.avatar_mode == BotAvatarMode::Preset
                            && form.draft_avatar.is_none()
                            && form.preset == preset;
                        grid_row = grid_row.child(
                            col()
                                .id(("live-bot-form-preset", pi))
                                .flex_1()
                                .min_w_0()
                                .py(px(6.0))
                                .px(px(4.0))
                                .gap(px(4.0))
                                .items_center()
                                .rounded(px(9.0))
                                .border_1()
                                .cursor_pointer()
                                .border_color(if active {
                                    t.c("control-on")
                                } else {
                                    gpui::transparent_black()
                                })
                                .bg(if active {
                                    t.c("bg-selected")
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_bots.form.avatar_mode = BotAvatarMode::Preset;
                                    this.live_bots.form.preset = preset;
                                    this.live_bots.form.draft_avatar = None;
                                    this.live_bots.form.palette_touched = true;
                                    cx.notify();
                                }))
                                .child(render_origami_tile(preset, cur_pal, 42.0, t))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(if active {
                                            t.c("text-primary")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .child(preset.label(t)),
                                ),
                        );
                    }
                    grid = grid.child(grid_row);
                }
                body = body.child(grid).child(swatches);

                for (p, pack) in self.live_bots.avatar_packs.iter().enumerate() {
                    let mut pack_tiles = row().flex_wrap().gap(px(6.0));
                    for (i, av) in pack.avatars.iter().enumerate() {
                        let id = pack.id.clone();
                        let avatar = av.id.clone();
                        let source = pack.source_host_id.clone();
                        let palette = (av.mode == "tinted").then(|| {
                            av.default_palette
                                .as_deref()
                                .map(palette_from_wire)
                                .unwrap_or(cur_pal)
                        });
                        let active = matches!(
                            &form.draft_avatar,
                            Some(DraftAvatar::Pack { pack, avatar: a, .. })
                                if pack == &id && a == &avatar
                        );
                        let bid = editing_bot_id.clone();
                        let preview = self
                            .live_bots
                            .pack_preview_images
                            .get(&format!("{id}:{avatar}"))
                            .cloned();
                        pack_tiles = pack_tiles.child(
                            col()
                                .id((SharedString::from(format!("bot-form-pack-{p}")), i))
                                .p(px(6.0))
                                .gap(px(4.0))
                                .items_center()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(if active {
                                    t.c("control-on")
                                } else {
                                    gpui::transparent_black()
                                })
                                .when(active, |d| d.bg(t.c("bg-selected")))
                                .hover(|d| d.bg(t.c("bg-hover")))
                                .cursor_pointer()
                                .when_some(preview, |d, im| {
                                    d.child(
                                        div()
                                            .size(px(36.0))
                                            .rounded(px(8.0))
                                            .overflow_hidden()
                                            .child(
                                                img(im).size_full().object_fit(ObjectFit::Cover),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(av.name.clone()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(bot) = bid.as_ref() {
                                        this.apply_live_bot_pack_avatar_from_host(
                                            bot.clone(),
                                            id.clone(),
                                            avatar.clone(),
                                            palette,
                                            source.clone(),
                                            cx,
                                        );
                                    } else {
                                        this.live_bots.form.draft_avatar =
                                            Some(DraftAvatar::Pack {
                                                pack: id.clone(),
                                                avatar: avatar.clone(),
                                                palette,
                                                host: source.clone(),
                                            });
                                        this.live_bots.form.palette_touched = true;
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    body = body.child(
                        col()
                            .gap(px(6.0))
                            .pt(px(6.0))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-tertiary"))
                                    .child(pack.name.clone()),
                            )
                            .child(pack_tiles),
                    );
                }
            }
            AvatarPickerTab::Monogram => {
                let preview_text = if form.monogram_text.trim().is_empty() {
                    trimmed_name
                } else {
                    form.monogram_text.trim()
                };
                let mut mono_row = row()
                    .gap(px(12.0))
                    .items_center()
                    .child(render_monogram_tile(cur_pal, preview_text, 44.0, t));
                if let Some(mono_ent) = &self.live_bots.monogram_input {
                    mono_row = mono_row.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("1–2 characters", "1-2 个字符")),
                            )
                            .child(
                                row()
                                    .w(px(116.0))
                                    .h(px(30.0))
                                    .px(px(9.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-app"))
                                    .child(
                                        Input::new(mono_ent)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(13.0))
                                            .text_color(t.c("text-primary"))
                                            .px_0()
                                            .py_0(),
                                    ),
                            ),
                    );
                }
                body = body.child(mono_row).child(swatches);
            }
            AvatarPickerTab::Upload => {
                let bid = editing_bot_id.unwrap_or_default();
                body = body.child(
                    row()
                        .w_full()
                        .p(px(14.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_dashed()
                        .border_color(t.c("border-default"))
                        .justify_between()
                        .items_center()
                        .child(
                            col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Custom image", "上传自定义图片")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr(
                                            "PNG, JPEG or WebP — cropped to a square.",
                                            "支持 PNG、JPEG 或 WebP，将裁切为方形头像。",
                                        )),
                                ),
                        )
                        .child(secondary_btn(
                            t,
                            "live-bot-form-upload-avatar",
                            t.tr("Choose image…", "选择图片…"),
                            Some("FolderOpenIcon"),
                            cx,
                            move |this, _, cx| {
                                this.pick_live_bot_avatar_file(bid.clone(), cx);
                            },
                        )),
                );
            }
        }

        col()
            .w_full()
            .p(px(14.0))
            .gap(px(12.0))
            .rounded(px(12.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t))
            .child(header)
            .child(body)
    }

    fn render_sync_mode_popover(&self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let is_replica = self.live_bots.form.sync_mode == "replica";
        let options = [
            (
                "single_host",
                !is_replica,
                t.tr("Single instance", "单实例"),
                t.tr(
                    "Runs on this computer and moves with it if you relocate later.",
                    "只在这台电脑上运行，之后随时可以整机搬家。",
                ),
            ),
            (
                "replica",
                is_replica,
                t.tr("Synced copy", "多机副本"),
                t.tr(
                    "Syncs configuration across your computers so each runs its own copy.",
                    "在你的多台电脑间同步配置，各自独立运行。",
                ),
            ),
        ];
        let mut menu = col()
            .w(px(340.0))
            .p(px(6.0))
            .gap(px(2.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t));

        for (i, (wire, active, title, desc)) in options.into_iter().enumerate() {
            menu = menu.child(
                row()
                    .id(("live-bot-sync-opt", i))
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .gap(px(10.0))
                    .items_start()
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .when(active, |el| el.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.form.sync_mode = wire.to_owned();
                        this.live_bots.new_bot_ui.sync_menu_open = false;
                        cx.notify();
                    }))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(desc),
                            ),
                    )
                    .when(active, |el| {
                        el.child(icon("Tick02Icon", 14.0, t.c("control-on")))
                    }),
            );
        }
        menu
    }

    fn render_agent_model_popover(
        &self,
        selected_agent: &str,
        usable_agents: &[(String, String)],
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let preview_agent = self
            .live_bots
            .new_bot_ui
            .agent_picker_preview
            .as_deref()
            .filter(|id| usable_agents.iter().any(|(a, _)| a == id))
            .unwrap_or(selected_agent);
        let opts = self.live_bots.agent_options_for(preview_agent);
        let models = opts.map(|o| o.models.as_slice()).unwrap_or(&[]);
        let cur_model = if preview_agent == selected_agent {
            self.live_bots.form.model.as_deref()
        } else {
            None
        };
        let efforts = opts.map(|o| o.efforts_for(cur_model)).unwrap_or(&[]);

        let mut left_col = col()
            .w(px(164.0))
            .flex_none()
            .gap(px(2.0))
            .pr(px(8.0))
            .border_r_1()
            .border_color(t.c("border-subtle"));
        for (ai, (aid, aname)) in usable_agents.iter().enumerate() {
            let is_preview = aid == preview_agent;
            let is_selected = aid == selected_agent;
            let mark = host_live::mark(aid);
            let aid_click = aid.clone();
            left_col = left_col.child(
                row()
                    .id(("live-bot-picker-agent", ai))
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .gap(px(7.0))
                    .rounded(px(7.0))
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(is_preview, |el| el.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.new_bot_ui.agent_picker_preview = Some(aid_click.clone());
                        if this
                            .live_bots
                            .agent_options_for(&aid_click)
                            .is_none_or(|o| o.models.is_empty())
                        {
                            if this.live_bots.form.agent_id != aid_click {
                                this.live_bots.form.agent_id = aid_click.clone();
                                this.live_bots.form.model = None;
                                this.live_bots.form.effort = None;
                            }
                            this.live_bots.new_bot_ui.agent_picker_open = false;
                        }
                        cx.notify();
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.0))
                            .items_center()
                            .child(icon(mark, 13.5, agent_mark_color(mark, t)))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(if is_selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(t.c("text-primary"))
                                    .child(aname.clone()),
                            ),
                    )
                    .when(is_selected, |el| {
                        el.child(icon("Tick02Icon", 13.0, t.c("control-on")))
                    }),
            );
        }

        let mut right_col = col().flex_1().min_w_0().gap(px(10.0)).pl(px(10.0));
        if models.is_empty() {
            let aid_use = preview_agent.to_owned();
            right_col = right_col.child(
                row()
                    .id("live-bot-picker-default-model")
                    .w_full()
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.form.agent_id = aid_use.clone();
                        this.live_bots.form.model = None;
                        this.live_bots.form.effort = None;
                        this.live_bots.new_bot_ui.agent_picker_open = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Use agent default", "使用智能体默认模型")),
                    ),
            );
        } else {
            let mut mlist = col().w_full().gap(px(2.0));
            for (mi, choice) in models.iter().enumerate() {
                let is_sel = preview_agent == selected_agent
                    && (cur_model == Some(choice.value.as_str())
                        || (cur_model.is_none() && mi == 0));
                let aid_pick = preview_agent.to_owned();
                let mval = choice.value.clone();
                mlist = mlist.child(
                    row()
                        .id(("live-bot-picker-model", mi))
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .justify_between()
                        .items_center()
                        .cursor_pointer()
                        .when(is_sel, |el| el.bg(t.c("bg-selected")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_bots.form.agent_id != aid_pick {
                                this.live_bots.form.agent_id = aid_pick.clone();
                                this.live_bots.form.effort = None;
                            }
                            this.live_bots.form.model = Some(mval.clone());
                            cx.notify();
                        }))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(choice.name.clone()),
                        )
                        .when(is_sel, |el| {
                            el.child(icon("Tick02Icon", 13.0, t.c("control-on")))
                        }),
                );
            }
            right_col = right_col.child(mlist);
        }

        if !efforts.is_empty() {
            let mut eff_row = row()
                .flex_wrap()
                .gap(px(5.0))
                .pt(px(8.0))
                .border_t_1()
                .border_color(t.c("border-subtle"));
            for (ei, choice) in efforts.iter().enumerate() {
                let is_sel = preview_agent == selected_agent
                    && (self.live_bots.form.effort.as_deref() == Some(choice.value.as_str())
                        || (self.live_bots.form.effort.is_none() && ei == 0));
                let aid_pick = preview_agent.to_owned();
                let eval = choice.value.clone();
                eff_row = eff_row.child(
                    chip_btn(
                        ("live-bot-picker-effort", ei),
                        choice.name.clone(),
                        is_sel,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_bots.form.agent_id != aid_pick {
                            this.live_bots.form.agent_id = aid_pick.clone();
                            this.live_bots.form.model = None;
                        }
                        this.live_bots.form.effort = Some(eval.clone());
                        cx.notify();
                    })),
                );
            }
            right_col = right_col.child(eff_row);
        }

        col()
            .w_full()
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(12.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Agent & model", "智能体与模型")),
                    )
                    .child(
                        div()
                            .id("live-bot-agent-picker-close")
                            .size(px(22.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.new_bot_ui.agent_picker_open = false;
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 12.5, t.c("text-tertiary"))),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .items_start()
                    .child(left_col)
                    .child(right_col),
            )
    }

    fn render_role_section(
        &self,
        is_edit: bool,
        editing_bot_id: Option<String>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let examples_open = self.live_bots.new_bot_ui.examples_open;

        let right_action = if !is_edit {
            Some(
                row()
                    .id("live-bot-examples-trigger")
                    .gap(px(5.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .items_center()
                    .cursor_pointer()
                    .when(examples_open, |el| el.bg(t.c("bg-hover")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = !this.live_bots.new_bot_ui.examples_open;
                        this.live_bots.form.palette_open = false;
                        this.live_bots.new_bot_ui.close_popups();
                        this.live_bots.new_bot_ui.examples_open = next;
                        cx.notify();
                    }))
                    .child(icon("MagicWand01Icon", 13.5, t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Start from an example", "从示例开始")),
                    )
                    .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary")))
                    .into_any_element(),
            )
        } else if self.live_bots.action_error.as_deref() == Some("conflict")
            && let Some(bid) = editing_bot_id
        {
            Some(
                secondary_btn(
                    t,
                    "live-bot-role-reload",
                    t.tr("Reload latest ROLE.md", "载入最新 ROLE.md"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, window, cx| {
                        this.open_live_bot_edit(&bid, window, cx);
                    },
                )
                .into_any_element(),
            )
        } else {
            None
        };

        let examples_menu = (!is_edit && examples_open).then(|| {
            let mut menu = col()
                .w(px(340.0))
                .p(px(6.0))
                .gap(px(2.0))
                .rounded(px(10.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(popover_shadows(t));
            for (ei, ex) in EXAMPLE_ENTRIES.iter().enumerate() {
                let ex_id = ex.id;
                menu = menu.child(
                    row()
                        .id(("live-bot-ex", ei))
                        .w_full()
                        .px(px(8.0))
                        .py(px(7.0))
                        .gap(px(10.0))
                        .items_center()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_live_bot_example(Some(ex_id), window, cx);
                        }))
                        .child(render_origami_tile(ex.preset, ex.palette, 26.0, t))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr(ex.en_name, ex.zh_name)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr(ex.en_desc, ex.zh_desc)),
                                ),
                        ),
                );
            }
            menu = menu
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(t.c("border-subtle")),
                )
                .child(
                    row()
                        .id("live-bot-ex-blank")
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_live_bot_example(None, window, cx);
                        }))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Start blank", "从空白开始")),
                        ),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(5.0))
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Replaces untouched name, handle, and role.",
                            "只填充还没手动改过的名字、代号和职责。",
                        )),
                );
            row().w_full().justify_end().child(menu)
        });

        let mut role_card = col()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        if let Some(role_ent) = &self.live_bots.role_input {
            role_card = role_card.child(
                div().w_full().p(px(12.0)).min_h(px(128.0)).child(
                    Textarea::new(role_ent)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .min_h(px(108.0))
                        .text_size(px(13.0))
                        .text_color(t.c("text-primary")),
                ),
            );
        }

        role_card = role_card.child(
            row()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .justify_between()
                .gap(px(12.0))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "The first sentence drafts the description",
                    "第一句会作为简介的初稿",
                ))
                .child(t.tr(
                    "Included at the start of every chat it opens",
                    "它开的每段会话开头都会带上",
                )),
        );

        col()
            .w_full()
            .gap(px(8.0))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        row()
                            .gap(px(7.0))
                            .items_baseline()
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Role", "职责")),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child("ROLE.md"),
                            ),
                    )
                    .when_some(right_action, |el, act| el.child(act)),
            )
            .when_some(examples_menu, |el, m| el.child(m))
            .child(role_card)
    }

    fn render_description_section(&self, t: Theme) -> Div {
        let mut section = col()
            .w_full()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Description", "简介")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Helps you pick the right Bot. Drafted from the role until you edit it.",
                        "帮你判断该找哪个 Bot。你没有改过时，按职责自动拟一句。",
                    )),
            );

        if let Some(desc_ent) = &self.live_bots.description_input {
            section = section.child(
                row()
                    .w_full()
                    .h(px(36.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .items_center()
                    .child(
                        Input::new(desc_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(13.0))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        section
    }

    fn render_resources_section(
        &self,
        trimmed_name: &str,
        host_label: &str,
        local_projects: &[(String, String)],
        editing_bot_id: Option<String>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let form = &self.live_bots.form;
        let ui = &self.live_bots.new_bot_ui;

        let ws_title: SharedString = if trimmed_name.is_empty() {
            t.tr("Its workspace", "它的工作区").into()
        } else if t.zh {
            format!("{trimmed_name} 的工作区").into()
        } else {
            format!("{trimmed_name}'s workspace").into()
        };
        let ws_desc: SharedString = if t.zh {
            format!("建好后在 {host_label} 上自动建，不用授权").into()
        } else {
            format!("Created on {host_label} automatically, no grant needed").into()
        };

        let workspace_group = col()
            .w_full()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Workspace", "工作区")),
            )
            .child(
                row()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .gap(px(12.0))
                    .items_center()
                    .justify_between()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(12.0))
                            .items_center()
                            .child(icon("FolderOpenIcon", 16.0, t.c("text-secondary")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(ws_title),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(ws_desc),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Auto", "自动")),
                    ),
            );

        // Subgroup B: Projects & computers
        let pc_count = usize::from(form.computer_grant_level.is_some())
            + form.project_grants.len()
            + form.folder_grants.len()
            + form.remote_computer_grants.len()
            + form.remote_project_grants.len()
            + form.remote_folder_grants.len();

        let mut pc_card = col()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        let mut row_idx = 0usize;
        if let Some(lvl) = form.computer_grant_level {
            pc_card = pc_card.child(render_grant_row(
                "local-comp",
                "ComputerIcon",
                host_label,
                t.tr("Whole computer", "整台电脑"),
                lvl,
                row_idx > 0,
                t,
                cx,
                |this, next, cx| {
                    this.live_bots.form.computer_grant_level = Some(next);
                    cx.notify();
                },
                |this, cx| {
                    this.live_bots.form.computer_grant_level = None;
                    cx.notify();
                },
            ));
            row_idx += 1;
        }
        for (pi, (path, lvl)) in form.project_grants.iter().enumerate() {
            let proj_name = local_projects
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, n)| n.as_str())
                .unwrap_or(path.as_str());
            let p_toggle = path.clone();
            let p_rm = path.clone();
            pc_card = pc_card.child(render_grant_row(
                format!("local-proj-{pi}"),
                "FolderOpenIcon",
                proj_name,
                path.as_str(),
                *lvl,
                row_idx > 0,
                t,
                cx,
                move |this, next, cx| {
                    if let Some(item) = this
                        .live_bots
                        .form
                        .project_grants
                        .iter_mut()
                        .find(|(p, _)| p == &p_toggle)
                    {
                        item.1 = next;
                        cx.notify();
                    }
                },
                move |this, cx| {
                    this.live_bots
                        .form
                        .project_grants
                        .retain(|(p, _)| p != &p_rm);
                    cx.notify();
                },
            ));
            row_idx += 1;
        }
        for (fi, (path, name, lvl)) in form.folder_grants.iter().enumerate() {
            let p_toggle = path.clone();
            let p_rm = path.clone();
            pc_card = pc_card.child(render_grant_row(
                format!("local-folder-{fi}"),
                "Folder01Icon",
                name.as_str(),
                path.as_str(),
                *lvl,
                row_idx > 0,
                t,
                cx,
                move |this, next, cx| {
                    if let Some(item) = this
                        .live_bots
                        .form
                        .folder_grants
                        .iter_mut()
                        .find(|(p, _, _)| p == &p_toggle)
                    {
                        item.2 = next;
                        cx.notify();
                    }
                },
                move |this, cx| {
                    this.live_bots
                        .form
                        .folder_grants
                        .retain(|(p, _, _)| p != &p_rm);
                    cx.notify();
                },
            ));
            row_idx += 1;
        }
        for (ri, (host_id, hname, lvl)) in form.remote_computer_grants.iter().enumerate() {
            let h_toggle = host_id.clone();
            let h_rm = host_id.clone();
            pc_card = pc_card.child(render_grant_row(
                format!("remote-comp-{ri}"),
                "ComputerIcon",
                hname.as_str(),
                t.tr("Whole computer", "整台电脑"),
                *lvl,
                row_idx > 0,
                t,
                cx,
                move |this, next, cx| {
                    if let Some(item) = this
                        .live_bots
                        .form
                        .remote_computer_grants
                        .iter_mut()
                        .find(|(h, _, _)| h == &h_toggle)
                    {
                        item.2 = next;
                        cx.notify();
                    }
                },
                move |this, cx| {
                    this.live_bots
                        .form
                        .remote_computer_grants
                        .retain(|(h, _, _)| h != &h_rm);
                    cx.notify();
                },
            ));
            row_idx += 1;
        }
        for (ri, (host_id, hname, path, pname, lvl)) in
            form.remote_project_grants.iter().enumerate()
        {
            let h_toggle = host_id.clone();
            let p_toggle = path.clone();
            let h_rm = host_id.clone();
            let p_rm = path.clone();
            let sub = format!("{hname} · {path}");
            pc_card = pc_card.child(render_grant_row(
                format!("remote-proj-{ri}"),
                "FolderOpenIcon",
                pname.as_str(),
                &sub,
                *lvl,
                row_idx > 0,
                t,
                cx,
                move |this, next, cx| {
                    if let Some(item) = this
                        .live_bots
                        .form
                        .remote_project_grants
                        .iter_mut()
                        .find(|(h, _, p, _, _)| h == &h_toggle && p == &p_toggle)
                    {
                        item.4 = next;
                        cx.notify();
                    }
                },
                move |this, cx| {
                    this.live_bots
                        .form
                        .remote_project_grants
                        .retain(|(h, _, p, _, _)| !(h == &h_rm && p == &p_rm));
                    cx.notify();
                },
            ));
            row_idx += 1;
        }
        for (ri, (host_id, hname, path, fname, lvl)) in form.remote_folder_grants.iter().enumerate()
        {
            let h_toggle = host_id.clone();
            let p_toggle = path.clone();
            let h_rm = host_id.clone();
            let p_rm = path.clone();
            let sub = format!("{hname} · {path}");
            pc_card = pc_card.child(render_grant_row(
                format!("remote-folder-{ri}"),
                "Folder01Icon",
                fname.as_str(),
                &sub,
                *lvl,
                row_idx > 0,
                t,
                cx,
                move |this, next, cx| {
                    if let Some(item) = this
                        .live_bots
                        .form
                        .remote_folder_grants
                        .iter_mut()
                        .find(|(h, _, p, _, _)| h == &h_toggle && p == &p_toggle)
                    {
                        item.4 = next;
                        cx.notify();
                    }
                },
                move |this, cx| {
                    this.live_bots
                        .form
                        .remote_folder_grants
                        .retain(|(h, _, p, _, _)| !(h == &h_rm && p == &p_rm));
                    cx.notify();
                },
            ));
            row_idx += 1;
        }

        pc_card = pc_card.child(
            row()
                .id("live-bot-add-projects-trigger")
                .w_full()
                .h(px(40.0))
                .px(px(14.0))
                .gap(px(8.0))
                .items_center()
                .cursor_pointer()
                .when(row_idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    let next = !this.live_bots.new_bot_ui.add_projects_open;
                    this.live_bots.form.palette_open = false;
                    this.live_bots.new_bot_ui.close_popups();
                    this.live_bots.new_bot_ui.add_projects_open = next;
                    this.live_bots.new_bot_ui.grant_picker_selected.clear();
                    if let Some(inp) = this.live_bots.external_connect.grant_search_input.clone() {
                        inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                    }
                    cx.notify();
                }))
                .child(icon("Add01Icon", 14.0, t.c("text-secondary")))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(t.c("text-primary"))
                        .child(t.tr(
                            "Add a project, folder, or computer",
                            "添加项目、文件夹或整台电脑",
                        )),
                ),
        );

        let projects_picker = ui.add_projects_open.then(|| {
            self.render_projects_grant_picker(
                host_label,
                local_projects,
                editing_bot_id.clone(),
                t,
                cx,
            )
        });

        let pc_group = col()
            .w_full()
            .gap(px(6.0))
            .child(
                row()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Projects & computers", "项目和电脑")),
                    )
                    .when(pc_count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("· {pc_count}")),
                        )
                    }),
            )
            .child(pc_card)
            .when_some(projects_picker, |el, pop| el.child(pop));

        // Subgroup C: SSH servers
        let ssh_count = form.ssh_grants.len();
        let mut ssh_card = col()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        for (si, (sid, sname)) in form.ssh_grants.iter().enumerate() {
            let meta = self.live_bots.resources_ssh.iter().find(|s| &s.id == sid);
            let addr: SharedString = meta
                .map(|m| format!("{}@{}:{}", m.username, m.host, m.port).into())
                .unwrap_or_else(|| sid.clone().into());
            let is_prod = meta.is_some_and(|m| m.tier == "production");
            let sid_rm = sid.clone();
            ssh_card = ssh_card.child(
                row()
                    .id(("live-bot-ssh-row", si))
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .gap(px(10.0))
                    .items_center()
                    .justify_between()
                    .when(si > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.0))
                            .items_center()
                            .child(icon("ServerStack01Icon", 15.0, t.c("text-secondary")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.0))
                                    .child(
                                        row()
                                            .gap(px(6.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-primary"))
                                                    .child(sname.clone()),
                                            )
                                            .when(is_prod, |el| {
                                                el.child(pill_badge(
                                                    t.tr("Production", "生产"),
                                                    t.c("bg-subtle"),
                                                    t.c("warning"),
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(addr),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(("live-bot-ssh-rm", si))
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_bots
                                    .form
                                    .ssh_grants
                                    .retain(|(id, _)| id != &sid_rm);
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 13.0, t.c("text-tertiary"))),
                    ),
            );
        }

        ssh_card = ssh_card.child(
            row()
                .id("live-bot-add-ssh-trigger")
                .w_full()
                .h(px(40.0))
                .px(px(14.0))
                .gap(px(8.0))
                .items_center()
                .cursor_pointer()
                .when(ssh_count > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    let next = !this.live_bots.new_bot_ui.add_ssh_open;
                    this.live_bots.form.palette_open = false;
                    this.live_bots.new_bot_ui.close_popups();
                    this.live_bots.new_bot_ui.add_ssh_open = next;
                    if let Some(inp) = this.live_bots.external_connect.grant_search_input.clone() {
                        inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                    }
                    cx.notify();
                }))
                .child(icon("Add01Icon", 14.0, t.c("text-secondary")))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Add an SSH server", "添加 SSH 服务器")),
                ),
        );

        let ssh_picker = ui.add_ssh_open.then(|| self.render_ssh_grant_picker(t, cx));

        let ssh_group = col()
            .w_full()
            .gap(px(6.0))
            .child(
                row()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("SSH servers", "SSH 服务器")),
                    )
                    .when(ssh_count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("· {ssh_count}")),
                        )
                    }),
            )
            .child(ssh_card)
            .when_some(ssh_picker, |el, pop| el.child(pop))
            .when(ssh_count == 0, |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Only lists servers saved in Oinas.",
                            "只列 Oinas 保管的服务器。",
                        )),
                )
            });

        col()
            .w_full()
            .gap(px(16.0))
            .child(
                col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Resources", "资源")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "It can only touch what is listed here; for anything else it asks in chat first.",
                                "只有这里列出的，它才能动；缺了会先在对话里问你。",
                            )),
                    ),
            )
            .child(workspace_group)
            .child(pc_group)
            .child(ssh_group)
    }

    fn render_projects_grant_picker(
        &self,
        host_label: &str,
        local_projects: &[(String, String)],
        editing_bot_id: Option<String>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let form = &self.live_bots.form;
        let ui = &self.live_bots.new_bot_ui;
        let query = self
            .live_bots
            .external_connect
            .grant_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let matches_q = |label: &str, sub: &str| -> bool {
            query.is_empty()
                || label.to_lowercase().contains(&query)
                || sub.to_lowercase().contains(&query)
        };

        let mut list = col()
            .w_full()
            .max_h(px(260.0))
            .gap(px(2.0))
            .overflow_hidden();
        let mut item_count = 0usize;

        // Local whole computer (if not yet granted)
        let whole_label = t.tr("Whole computer", "整台电脑");
        if form.computer_grant_level.is_none() && matches_q(host_label, whole_label) {
            let checked = ui.grant_picker_selected.contains(GRANT_KEY_LOCAL_COMP);
            list = list.child(picker_check_row(
                "grant-pick-local-comp",
                "ComputerIcon",
                host_label,
                whole_label,
                checked,
                t,
                cx,
                |this, cx| {
                    toggle_selected(
                        &mut this.live_bots.new_bot_ui.grant_picker_selected,
                        GRANT_KEY_LOCAL_COMP,
                    );
                    cx.notify();
                },
            ));
            item_count += 1;
        }

        // Un-granted local projects
        for (pi, (path, name)) in local_projects.iter().enumerate() {
            if form.project_grants.iter().any(|(p, _)| p == path) {
                continue;
            }
            if !matches_q(name, path) {
                continue;
            }
            let key = local_proj_key(path);
            let checked = ui.grant_picker_selected.contains(&key);
            list = list.child(picker_check_row(
                ("grant-pick-local-proj", pi),
                "FolderOpenIcon",
                name,
                path,
                checked,
                t,
                cx,
                move |this, cx| {
                    toggle_selected(&mut this.live_bots.new_bot_ui.grant_picker_selected, &key);
                    cx.notify();
                },
            ));
            item_count += 1;
        }

        // Paired remote computers and their projects
        for (ti, target) in self
            .live_bots
            .resources_targets
            .iter()
            .filter(|tgt| tgt.host_id.is_some())
            .enumerate()
        {
            let Some(host_id) = target.host_id.as_deref() else {
                continue;
            };
            let hname = target.name.as_str();
            if !form
                .remote_computer_grants
                .iter()
                .any(|(h, _, _)| h == host_id)
                && matches_q(hname, whole_label)
            {
                let key = remote_comp_key(host_id);
                let checked = ui.grant_picker_selected.contains(&key);
                list = list.child(picker_check_row(
                    ("grant-pick-rem-comp", ti),
                    "ComputerIcon",
                    hname,
                    whole_label,
                    checked,
                    t,
                    cx,
                    move |this, cx| {
                        toggle_selected(&mut this.live_bots.new_bot_ui.grant_picker_selected, &key);
                        cx.notify();
                    },
                ));
                item_count += 1;
            }
            for (pi, proj) in target.projects.iter().enumerate() {
                if form
                    .remote_project_grants
                    .iter()
                    .any(|(h, _, p, _, _)| h == host_id && p == &proj.path)
                {
                    continue;
                }
                let sub = format!("{hname} · {}", proj.path);
                if !matches_q(&proj.name, &sub) {
                    continue;
                }
                let key = remote_proj_key(host_id, &proj.path);
                let checked = ui.grant_picker_selected.contains(&key);
                list = list.child(picker_check_row(
                    ("grant-pick-rem-proj", ti * 128 + pi),
                    "FolderOpenIcon",
                    &proj.name,
                    &sub,
                    checked,
                    t,
                    cx,
                    move |this, cx| {
                        toggle_selected(&mut this.live_bots.new_bot_ui.grant_picker_selected, &key);
                        cx.notify();
                    },
                ));
                item_count += 1;
            }
        }

        if item_count == 0 {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No matching projects or computers to add.",
                        "没有可添加的匹配项目或电脑。",
                    )),
            );
        }

        let sel_count = ui.grant_picker_selected.len();
        let access_choice = ui.grant_picker_access;
        let add_lbl: SharedString = if t.zh {
            format!("添加 {sel_count} 个").into()
        } else {
            format!("Add {sel_count}").into()
        };
        let add_btn = if sel_count > 0 {
            primary_btn(
                t,
                "live-bot-grant-pick-confirm",
                add_lbl.as_ref(),
                None,
                cx,
                |this, _, cx| {
                    this.commit_selected_project_grants(cx);
                },
            )
            .into_any_element()
        } else {
            render_disabled_primary_btn("live-bot-grant-pick-confirm-off", add_lbl.as_ref(), t)
                .into_any_element()
        };

        let access_seg = segments::with_suffixes::<true, GrantAccessChoice>(
            t,
            "live-bot-grant-pick-access",
            access_choice,
            vec![
                (GrantAccessChoice::Read, t.tr("Read", "读"), None),
                (GrantAccessChoice::Write, t.tr("Write", "写"), None),
            ],
            |_| true,
            cx,
            |this, choice, _, cx| {
                this.live_bots.new_bot_ui.grant_picker_access = choice;
                cx.notify();
            },
        );

        let search_bar = row()
            .w_full()
            .gap(px(6.0))
            .items_center()
            .when_some(
                self.live_bots.external_connect.grant_search_input.as_ref(),
                |el, inp| {
                    el.child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(30.0))
                            .px(px(9.0))
                            .gap(px(6.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .items_center()
                            .child(icon("Search01Icon", 13.0, t.c("text-tertiary")))
                            .child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    )
                },
            )
            .child(secondary_btn(
                t,
                "live-bot-form-refresh-res",
                "",
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| {
                    this.refresh_live_bot_resources(editing_bot_id.clone(), true, cx);
                },
            ));

        col()
            .w_full()
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t))
            .child(search_bar)
            .child(list)
            .child(
                row()
                    .id("live-bot-form-pick-folder")
                    .w_full()
                    .px(px(8.0))
                    .py(px(7.0))
                    .gap(px(8.0))
                    .rounded(px(7.0))
                    .items_center()
                    .cursor_pointer()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.new_bot_ui.add_projects_open = false;
                        this.pick_live_bot_extra_folder(None, cx);
                    }))
                    .child(icon("FolderAddIcon", 14.0, t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .child(t.tr(
                                "Choose a folder that isn't a project…",
                                "选一个不是项目的文件夹…",
                            )),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("New grants get", "新加的给")),
                            )
                            .child(access_seg),
                    )
                    .child(add_btn),
            )
    }

    fn commit_selected_project_grants(&mut self, cx: &mut gpui::Context<Self>) {
        let level = self.live_bots.new_bot_ui.grant_picker_access.to_level();
        let selected: Vec<String> = self
            .live_bots
            .new_bot_ui
            .grant_picker_selected
            .drain()
            .collect();
        for key in selected {
            if key == GRANT_KEY_LOCAL_COMP {
                self.live_bots.form.computer_grant_level = Some(level);
            } else if let Some(path) = key.strip_prefix("local:proj:") {
                if !self
                    .live_bots
                    .form
                    .project_grants
                    .iter()
                    .any(|(p, _)| p == path)
                {
                    self.live_bots
                        .form
                        .project_grants
                        .push((path.to_owned(), level));
                }
            } else if let Some(host_id) = key.strip_prefix("remote:comp:") {
                if !self
                    .live_bots
                    .form
                    .remote_computer_grants
                    .iter()
                    .any(|(h, _, _)| h == host_id)
                {
                    let hname = self
                        .live_bots
                        .resources_targets
                        .iter()
                        .find(|t| t.host_id.as_deref() == Some(host_id))
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| host_id.to_owned());
                    self.live_bots.form.remote_computer_grants.push((
                        host_id.to_owned(),
                        hname,
                        level,
                    ));
                }
            } else if let Some(rest) = key.strip_prefix("remote:proj:")
                && let Some((host_id, path)) = rest.split_once('\0')
                && !self
                    .live_bots
                    .form
                    .remote_project_grants
                    .iter()
                    .any(|(h, _, p, _, _)| h == host_id && p == path)
            {
                let target = self
                    .live_bots
                    .resources_targets
                    .iter()
                    .find(|t| t.host_id.as_deref() == Some(host_id));
                let hname = target
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| host_id.to_owned());
                let pname = target
                    .and_then(|t| t.projects.iter().find(|p| p.path == path))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| path.to_owned());
                self.live_bots.form.remote_project_grants.push((
                    host_id.to_owned(),
                    hname,
                    path.to_owned(),
                    pname,
                    level,
                ));
            }
        }
        self.live_bots.new_bot_ui.add_projects_open = false;
        cx.notify();
    }

    fn render_ssh_grant_picker(&self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let query = self
            .live_bots
            .external_connect
            .grant_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let candidates: Vec<_> = self
            .live_bots
            .resources_ssh
            .iter()
            .filter(|srv| {
                !self
                    .live_bots
                    .form
                    .ssh_grants
                    .iter()
                    .any(|(id, _)| id == &srv.id)
                    && (query.is_empty()
                        || srv.alias.to_lowercase().contains(&query)
                        || srv.host.to_lowercase().contains(&query))
            })
            .cloned()
            .collect();

        let mut list = col().w_full().gap(px(2.0));
        if candidates.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No saved SSH servers available to add.",
                        "没有可添加的已保管 SSH 服务器。",
                    )),
            );
        } else {
            for (si, srv) in candidates.into_iter().enumerate() {
                let sid = srv.id.clone();
                let sname = srv.alias.clone();
                let addr = format!("{}@{}:{}", srv.username, srv.host, srv.port);
                list = list.child(
                    row()
                        .id(("live-bot-ssh-pick", si))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .gap(px(9.0))
                        .rounded(px(7.0))
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this
                                .live_bots
                                .form
                                .ssh_grants
                                .iter()
                                .any(|(id, _)| id == &sid)
                            {
                                this.live_bots
                                    .form
                                    .ssh_grants
                                    .push((sid.clone(), sname.clone()));
                            }
                            this.live_bots.new_bot_ui.add_ssh_open = false;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(9.0))
                                .items_center()
                                .child(icon("ServerStack01Icon", 14.5, t.c("text-secondary")))
                                .child(
                                    col()
                                        .flex_1()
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

        col()
            .w_full()
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t))
            .when_some(
                self.live_bots.external_connect.grant_search_input.as_ref(),
                |el, inp| {
                    el.child(
                        row()
                            .w_full()
                            .h(px(30.0))
                            .px(px(9.0))
                            .gap(px(6.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .items_center()
                            .child(icon("Search01Icon", 13.0, t.c("text-tertiary")))
                            .child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    )
                },
            )
            .child(list)
    }

    /// Edit-only section preserving default chat permission ceiling, MCP tool grants, and limits.
    fn render_edit_extra_settings(&self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let form = &self.live_bots.form;
        let mut level_chips = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "live-bot-lvl-follow",
                t.tr("Follow agent", "跟随智能体"),
                form.chat_level.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.form.chat_level = None;
                this.live_bots.form.chat_level_touched = true;
                cx.notify();
            })),
        );
        for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
            let active = form.chat_level == Some(lvl);
            level_chips = level_chips.child(
                chip_btn(("live-bot-lvl", li), lvl.label(t), active, t)
                    .when(active && lvl == BotLevel::Full, |b| {
                        b.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.form.chat_level = Some(lvl);
                        this.live_bots.form.chat_level_touched = true;
                        cx.notify();
                    })),
            );
        }

        let lim = &form.limits;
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

        let mut mcp_col = col().gap(px(6.0));
        if !form.mcp_tool_grants.is_empty() {
            let mut granted = row().flex_wrap().gap(px(6.0));
            for (mi, (srv, tool)) in form.mcp_tool_grants.iter().enumerate() {
                let s_rm = srv.clone();
                let t_rm = tool.clone();
                granted = granted.child(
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
            mcp_col = mcp_col.child(granted);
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

        col()
            .w_full()
            .p(px(14.0))
            .gap(px(14.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Default chat permission", "默认对话权限")),
                    )
                    .child(level_chips),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Limits", "运行限额")),
                    )
                    .child(limits_row),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("MCP tool grants", "MCP 工具授权")),
                    )
                    .child(mcp_col),
            )
    }
}

fn toggle_selected(set: &mut std::collections::HashSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

#[allow(clippy::too_many_arguments)]
fn render_grant_row(
    key: impl Into<SharedString>,
    icon_name: &'static str,
    title: &str,
    sub: &str,
    level: BotLevel,
    border_top: bool,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
    on_level: impl Fn(&mut Workbench, BotLevel, &mut gpui::Context<Workbench>) + Clone + 'static,
    on_remove: impl Fn(&mut Workbench, &mut gpui::Context<Workbench>) + 'static,
) -> Div {
    let key_s = key.into();
    let is_write = level != BotLevel::Read;
    let on_read = on_level.clone();
    let on_write = on_level;

    let access_pill = row()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(t.c("segment-track"))
        .child(
            div()
                .id(SharedString::from(format!("grant-r-{key_s}")))
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(if !is_write {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .when(!is_write, |el| el.bg(t.c("segment-thumb")))
                .text_color(t.c(if !is_write {
                    "segment-text-active"
                } else {
                    "segment-text"
                }))
                .on_click(cx.listener(move |this, _, _, cx| on_read(this, BotLevel::Read, cx)))
                .child(t.tr("Read", "读")),
        )
        .child(
            div()
                .id(SharedString::from(format!("grant-w-{key_s}")))
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(if is_write {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .when(is_write, |el| el.bg(t.c("segment-thumb")))
                .text_color(t.c(if is_write {
                    "segment-text-active"
                } else {
                    "segment-text"
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = if level == BotLevel::Full {
                        BotLevel::Full
                    } else {
                        BotLevel::Commands
                    };
                    on_write(this, next, cx);
                }))
                .child(t.tr("Write", "写")),
        );

    row()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .gap(px(10.0))
        .items_center()
        .justify_between()
        .when(border_top, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(10.0))
                .items_center()
                .child(icon(icon_name, 15.0, t.c("text-secondary")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(SharedString::from(title.to_owned())),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(SharedString::from(sub.to_owned())),
                        ),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(6.0))
                .items_center()
                .child(access_pill)
                .child(
                    div()
                        .id(SharedString::from(format!("grant-rm-{key_s}")))
                        .size(px(24.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| on_remove(this, cx)))
                        .child(icon("Cancel01Icon", 13.0, t.c("text-tertiary"))),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn picker_check_row(
    id: impl Into<gpui::ElementId>,
    icon_name: &'static str,
    title: &str,
    sub: &str,
    checked: bool,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
    on_toggle: impl Fn(&mut Workbench, &mut gpui::Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .w_full()
        .px(px(8.0))
        .py(px(6.0))
        .gap(px(9.0))
        .rounded(px(7.0))
        .items_center()
        .cursor_pointer()
        .when(checked, |el| el.bg(t.c("bg-selected")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, _, cx| on_toggle(this, cx)))
        .child(kettu_checkbox(checked, t))
        .child(icon(icon_name, 14.0, t.c("text-secondary")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(t.c("text-primary"))
                        .child(SharedString::from(title.to_owned())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(SharedString::from(sub.to_owned())),
                ),
        )
}
