//! Upstream-aligned confirmation & import overlays for Marketplace Skills:
//! - Install confirmation sheet (community / GitHub / allowed-tools)
//! - Local folder / batch pre-flight preview dialog
//! - GitHub repository / subfolder scan dialog
//! - Side-by-side SKILL.md conflict comparison dialog
//! - Local sync new-tools confirmation dialog
//! - Uninstall confirmation dialog

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, px};

use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, kettu_input,
        status_pill, text_medium, toggle_switch,
    },
    ui::{Theme, agents::agent_mark, col, icon, row},
};

use super::INITIAL_DIALOG_ITEMS_VISIBLE;
use super::model::{
    ActiveDialog, ConflictOrigin, GithubInspectResponse, LocalInspectResponse, LocalSyncAsk,
    SkillAgentOption, SkillAgents, SkillConfirmRequest, SkillConflict, format_bytes,
};

fn render_dialog_backdrop(t: Theme, card: Div, cx: &mut Context<Workbench>) -> Stateful<Div> {
    div()
        .id("market-skills-dialog-backdrop")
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
            if !this.live_market.skills.is_busy() {
                this.live_market.skills.dialog = None;
                cx.notify();
            }
        }))
        .child(
            card.id("market-skills-dialog-card")
                .shadow(float_shadow(t))
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation()),
        )
}

fn render_agent_picker(
    id_prefix: &'static str,
    agents: &SkillAgents,
    options: &[SkillAgentOption],
    t: Theme,
    on_toggle_all: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
    on_toggle_one: impl Fn(&mut Workbench, String, &mut Context<Workbench>) + Clone + 'static,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut box_el = col()
        .w_full()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"));

    let all_on = agents.is_all();
    box_el = box_el.child(
        row()
            .w_full()
            .justify_between()
            .gap(px(8.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(text_medium(t.tr("All agents", "全部智能体")))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("All agents", "全部智能体")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "New agents added later also receive this skill.",
                                "后续新增的智能体也会自动获得该技能。",
                            )),
                    ),
            )
            .child(
                toggle_switch(SharedString::from(format!("{id_prefix}-all")), all_on, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        on_toggle_all(this, cx);
                    }),
                ),
            ),
    );

    if !options.is_empty() {
        let mut chips = row().w_full().flex_wrap().gap(px(6.));
        for opt in options {
            let selected = agents.includes(&opt.id);
            let agent_id = opt.id.clone();
            let toggle = on_toggle_one.clone();
            chips = chips.child(
                row()
                    .id(SharedString::from(format!("{id_prefix}-agent-{}", opt.id)))
                    .h(px(28.))
                    .px(px(9.))
                    .gap(px(6.))
                    .rounded(px(999.))
                    .cursor_pointer()
                    .bg(if selected {
                        t.c("control-on-tint")
                    } else {
                        t.c("shell-card")
                    })
                    .border_1()
                    .border_color(if selected {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .child(agent_mark(&opt.id, 14., t))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if selected {
                                t.c("control-on")
                            } else {
                                t.c("shell-ink")
                            })
                            .child(opt.name.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        toggle(this, agent_id.clone(), cx);
                    })),
            );
        }
        box_el = box_el.child(chips);
    }

    box_el
}

impl Workbench {
    pub(super) fn render_skills_active_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let dialog = self.live_market.skills.dialog.clone()?;
        let t = self.theme;
        let busy = self.live_market.skills.is_busy();
        let narrow = window.viewport_size().width <= px(760.);
        let options = self
            .live_market
            .skills
            .snapshot
            .as_ref()
            .map(|s| s.agents.clone())
            .or_else(|| {
                self.live_market
                    .skills
                    .detail
                    .as_ref()
                    .map(|d| d.agents.clone())
            })
            .unwrap_or_default();

        let card = match dialog {
            ActiveDialog::InstallConfirm { request, agents } => {
                self.render_install_confirm_dialog(request, agents, &options, busy, narrow, cx)
            }
            ActiveDialog::LocalAdd {
                inspecting,
                picking,
                preview,
                agents,
                error,
            } => self.render_local_add_dialog(
                inspecting, picking, preview, agents, error, &options, busy, narrow, window, cx,
            ),
            ActiveDialog::GithubAdd {
                scanning,
                result,
                error,
            } => self.render_github_add_dialog(scanning, result, error, busy, narrow, window, cx),
            ActiveDialog::Conflict {
                origin,
                conflict,
                agents,
            } => self.render_conflict_dialog(origin, conflict, agents, busy, narrow, cx),
            ActiveDialog::LocalSyncConfirm { asks } => {
                self.render_local_sync_confirm_dialog(asks, busy, narrow, cx)
            }
            ActiveDialog::UninstallConfirm { skill_id, title } => {
                self.render_uninstall_confirm_dialog(skill_id, title, busy, narrow, cx)
            }
        };

        Some(render_dialog_backdrop(t, card, cx))
    }

    fn render_install_confirm_dialog(
        &self,
        request: SkillConfirmRequest,
        agents: SkillAgents,
        options: &[SkillAgentOption],
        busy: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = if t.zh {
            format!("安装「{}」", request.title)
        } else {
            format!("Install {}", request.title)
        };
        let byline = match request.source_kind.as_str() {
            "github" => {
                if t.zh {
                    format!("来自 GitHub：{}", request.source_label)
                } else {
                    format!("From GitHub: {}", request.source_label)
                }
            }
            "kettu" => {
                if t.zh {
                    format!("来自社区市场：{}", request.source_label)
                } else {
                    format!("From Kettu Marketplace: {}", request.source_label)
                }
            }
            _ => {
                if t.zh {
                    format!("来自技能目录：{}", request.source_label)
                } else {
                    format!("From catalog: {}", request.source_label)
                }
            }
        };

        let opts_for_toggle = options.to_vec();
        let agent_picker = render_agent_picker(
            "skill-confirm",
            &agents,
            options,
            t,
            |this, cx| {
                if let Some(ActiveDialog::InstallConfirm { agents, .. }) =
                    this.live_market.skills.dialog.as_mut()
                {
                    *agents = if agents.is_all() {
                        SkillAgents::List(Vec::new())
                    } else {
                        SkillAgents::default()
                    };
                    cx.notify();
                }
            },
            move |this, id, cx| {
                if let Some(ActiveDialog::InstallConfirm { agents, .. }) =
                    this.live_market.skills.dialog.as_mut()
                {
                    *agents = agents.toggled(&id, &opts_for_toggle);
                    cx.notify();
                }
            },
            cx,
        );

        let unchecked = request.source_kind == "github" || request.trust == "community";
        let req_clone = request.clone();
        let agents_clone = agents.clone();

        card_surface(t)
            .w(px(if narrow { 420. } else { 520. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(14.))
            .child(
                col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&title))
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(byline),
                    ),
            )
            .child(if !request.allowed_tools.is_empty() {
                let mut tools_col = col()
                    .w_full()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Shield01Icon", 14., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-amber"))
                                    .child(t.tr(
                                        "Pre-approved tools (runs without asking)",
                                        "预授权工具（智能体可免询问直接调用）",
                                    )),
                            ),
                    );
                let mut chips = row().flex_wrap().gap(px(6.));
                for tool in &request.allowed_tools {
                    chips = chips.child(
                        div()
                            .px(px(7.))
                            .py(px(3.))
                            .rounded(px(5.))
                            .bg(t.c("bg-code-block"))
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .child(tool.clone()),
                    );
                }
                tools_col = tools_col.child(chips);
                tools_col
            } else {
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Instructions only — declares no pre-approved tools.",
                                "仅包含指令文档，未声明免询问的预授权工具。",
                            )),
                    )
            })
            .child(agent_picker)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(if unchecked {
                        row()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(6.))
                            .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Third-party source — review before installing.",
                                        "第三方来源，请确认可信后再安装。",
                                    )),
                            )
                    } else {
                        row()
                    })
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "skill-confirm-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.skills.dialog = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "skill-confirm-install",
                                    if busy {
                                        t.tr("Installing…", "安装中…")
                                    } else {
                                        t.tr("Install", "安装")
                                    },
                                    Some("Download01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if this.live_market.skills.is_busy() {
                                            return;
                                        }
                                        match req_clone.source_kind.as_str() {
                                            "catalog" => this.request_skills_install_catalog(
                                                req_clone.target_id.clone(),
                                                agents_clone.clone(),
                                                true,
                                                cx,
                                            ),
                                            "kettu" => this.request_skills_install_community(
                                                req_clone.target_id.clone(),
                                                agents_clone.clone(),
                                                true,
                                                cx,
                                            ),
                                            "github" => this.request_skills_install_github(
                                                req_clone.target_id.clone(),
                                                agents_clone.clone(),
                                                true,
                                                cx,
                                            ),
                                            _ => {}
                                        }
                                    },
                                )),
                            ),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_local_add_dialog(
        &mut self,
        inspecting: bool,
        picking: bool,
        preview: Option<LocalInspectResponse>,
        agents: SkillAgents,
        error: Option<String>,
        options: &[SkillAgentOption],
        busy: bool,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let path_input = self.ensure_skills_local_input(window, cx);
        let needs_name = preview
            .as_ref()
            .is_some_and(|p| p.items.len() == 1 && p.items[0].needs_name);
        let new_name_input = needs_name.then(|| self.ensure_skills_new_name_input(window, cx));
        let path_val = path_input.read(cx).value().trim().to_owned();
        let new_name_val = new_name_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .filter(|s| !s.is_empty());

        let mut card = card_surface(t)
            .w(px(if narrow { 440. } else { 580. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(text_medium(t.tr("Add skill from folder", "从本地文件夹添加技能")))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Add skill from folder", "从本地文件夹添加技能")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Select a skill folder (or parent folder containing multiple skills) to preview before copying.",
                                        "选择单个包含 SKILL.md 的技能目录，或包含多个技能子目录的父目录进行安全预检。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            "skill-local-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.dialog = None;
                            cx.notify();
                        })),
                    ),
            );

        // Path input + Browse + Inspect
        let scan_path = path_val.clone();
        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(div().flex_1().min_w(px(200.)).child(kettu_input(
                    &path_input,
                    Some("Folder01Icon"),
                    true,
                    34.,
                    t,
                )))
                .when(!self.is_remote_workspace(), |el| {
                    el.child(
                        button_base(
                            "skill-local-browse",
                            if picking {
                                t.tr("Choosing…", "选择中…")
                            } else {
                                t.tr("Browse…", "浏览…")
                            },
                            Some("Folder01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(picking || busy, |b| b.opacity(0.55))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_local_skill_folder(window, cx);
                        })),
                    )
                })
                .child(
                    button_base(
                        "skill-local-scan",
                        if inspecting {
                            t.tr("Checking…", "检查中…")
                        } else {
                            t.tr("Preview", "预检")
                        },
                        Some("Search01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(scan_path.is_empty() || inspecting, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !scan_path.is_empty() {
                            this.request_skills_inspect_local(scan_path.clone(), cx);
                        }
                    })),
                ),
        );

        if let Some(err) = error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(err),
                    ),
            );
        }

        if let Some(ref resp) = preview {
            let summary_line = if t.zh {
                format!(
                    "就绪 {} 项 · {} 个文件 · {}",
                    resp.ready_count,
                    resp.total_files,
                    format_bytes(resp.total_bytes)
                )
            } else {
                format!(
                    "{} ready · {} files · {}",
                    resp.ready_count,
                    resp.total_files,
                    format_bytes(resp.total_bytes)
                )
            };
            card = card.child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(summary_line),
            );

            let visible = self
                .live_market
                .skills
                .local_preview_visible
                .max(INITIAL_DIALOG_ITEMS_VISIBLE);
            let shown_count = resp.items.len().min(visible);
            let remaining = resp.items.len().saturating_sub(shown_count);
            let single_item = resp.items.len() == 1;
            let mut list = col()
                .id("skill-local-preview-list")
                .w_full()
                .gap(px(6.))
                .max_h(px(260.))
                .overflow_y_scroll();
            for item in &resp.items[..shown_count] {
                let is_err = item.status != "ready";
                let title = item
                    .title
                    .clone()
                    .unwrap_or_else(|| item.relative_label.clone());
                let mut item_row = col()
                    .w_full()
                    .p(px(10.))
                    .gap(px(4.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(if is_err {
                        t.c("tone-red-edge")
                    } else if item.conflict_kind != "none" {
                        t.c("tone-amber-edge")
                    } else {
                        t.c("border-subtle")
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(if is_err {
                                status_pill(t, t.tr("Invalid", "无效"), PillTone::Bad)
                            } else if item.conflict_kind != "none" {
                                status_pill(t, t.tr("Same name", "同名冲突"), PillTone::Warn)
                            } else {
                                status_pill(
                                    t,
                                    format!(
                                        "{} · {}",
                                        item.files.len(),
                                        format_bytes(item.total_bytes)
                                    ),
                                    PillTone::Ok,
                                )
                            }),
                    );
                if !item.description.is_empty() {
                    item_row = item_row.child(
                        div()
                            .text_size(px(12.))
                            .whitespace_normal()
                            .text_color(t.c("shell-muted"))
                            .child(item.description.clone()),
                    );
                }
                if let Some(ref license) = item.license {
                    item_row = item_row.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-faint"))
                            .child(format!("{}: {license}", t.tr("License", "许可证"))),
                    );
                }
                if single_item && !item.files.is_empty() {
                    let shown_files = item.files.len().min(visible);
                    let mut files_box = col()
                        .id("skill-local-single-files")
                        .w_full()
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .gap(px(2.))
                        .pt(px(4.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"));
                    for f in &item.files[..shown_files] {
                        files_box = files_box.child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-ink"))
                                        .truncate()
                                        .child(f.path.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(format_bytes(f.size)),
                                ),
                        );
                    }
                    if item.files.len() > shown_files {
                        let extra = item.files.len() - shown_files;
                        let more_files_label = if t.zh {
                            format!("展开更多文件（剩余 {extra} 个）")
                        } else {
                            format!("Show more files ({extra} remaining)")
                        };
                        files_box = files_box.child(
                            row().w_full().justify_start().pt(px(2.)).child(
                                button_base(
                                    "skill-local-single-files-more",
                                    more_files_label,
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        let cur = this
                                            .live_market
                                            .skills
                                            .local_preview_visible
                                            .max(INITIAL_DIALOG_ITEMS_VISIBLE);
                                        this.live_market.skills.local_preview_visible =
                                            cur.saturating_add(48);
                                        cx.notify();
                                    },
                                )),
                            ),
                        );
                    }
                    item_row = item_row.child(files_box);
                }
                if let Some(ref err_msg) = item.error {
                    item_row = item_row.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-red"))
                            .child(err_msg.clone()),
                    );
                }
                list = list.child(item_row);
            }
            if remaining > 0 {
                let more_label = if t.zh {
                    format!("展开更多（剩余 {remaining} 项）")
                } else {
                    format!("Show more ({remaining} remaining)")
                };
                list = list.child(
                    row().w_full().justify_center().pt(px(4.)).child(
                        button_base(
                            "skill-local-preview-more",
                            more_label,
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let cur = this
                                .live_market
                                .skills
                                .local_preview_visible
                                .max(INITIAL_DIALOG_ITEMS_VISIBLE);
                            this.live_market.skills.local_preview_visible =
                                cur.saturating_add(INITIAL_DIALOG_ITEMS_VISIBLE);
                            cx.notify();
                        })),
                    ),
                );
            }
            card = card.child(list);

            if !resp.unique_allowed_tools.is_empty() {
                card = card.child(
                    row()
                        .w_full()
                        .gap(px(6.))
                        .p(px(9.))
                        .rounded(px(8.))
                        .bg(t.c("tone-amber-fill"))
                        .border_1()
                        .border_color(t.c("tone-amber-edge"))
                        .child(icon("Shield01Icon", 13., t.c("tone-amber")))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-amber"))
                                .child(format!(
                                    "{}: {}",
                                    t.tr("Allowed tools", "预授权工具"),
                                    resp.unique_allowed_tools.join(", ")
                                )),
                        ),
                );
            }

            if let Some(ref name_input) = new_name_input {
                card = card.child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Skill name (lowercase letters, digits, hyphens):",
                                    "技能标识名（小写字母、数字与连字符）：",
                                )),
                        )
                        .child(kettu_input(name_input, None, true, 32., t)),
                );
            }

            if resp.ready_count > 0 {
                let opts_for_toggle = options.to_vec();
                card = card.child(render_agent_picker(
                    "skill-local",
                    &agents,
                    options,
                    t,
                    |this, cx| {
                        if let Some(ActiveDialog::LocalAdd { agents, .. }) =
                            this.live_market.skills.dialog.as_mut()
                        {
                            *agents = if agents.is_all() {
                                SkillAgents::List(Vec::new())
                            } else {
                                SkillAgents::default()
                            };
                            cx.notify();
                        }
                    },
                    move |this, id, cx| {
                        if let Some(ActiveDialog::LocalAdd { agents, .. }) =
                            this.live_market.skills.dialog.as_mut()
                        {
                            *agents = agents.toggled(&id, &opts_for_toggle);
                            cx.notify();
                        }
                    },
                    cx,
                ));
            }
        }

        // Footer buttons
        let ready_folders: Vec<String> = preview
            .as_ref()
            .map(|p| {
                p.items
                    .iter()
                    .filter(|i| i.status == "ready")
                    .map(|i| i.folder.clone())
                    .collect()
            })
            .unwrap_or_default();
        let has_existing_conflict = preview
            .as_ref()
            .is_some_and(|p| p.existing_conflict_count > 0);
        let can_install =
            !ready_folders.is_empty() && !busy && (!needs_name || new_name_val.is_some());

        let mut actions = row().w_full().justify_end().gap(px(8.)).child(
            button_base(
                "skill-local-cancel",
                t.tr("Cancel", "取消"),
                None,
                BtnVariant::Ghost,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_market.skills.dialog = None;
                cx.notify();
            })),
        );

        if has_existing_conflict {
            let f_rename = ready_folders.clone();
            let a_rename = agents.clone();
            let n_rename = new_name_val.clone();
            let f_replace = ready_folders;
            let a_replace = agents;
            let n_replace = new_name_val;
            actions = actions
                .child(
                    button_base(
                        "skill-local-keep-both",
                        t.tr("Keep both (rename)", "保留两者（改名）"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!can_install, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if can_install {
                            this.request_skills_install_local(
                                f_rename.clone(),
                                a_rename.clone(),
                                "rename",
                                n_rename.clone(),
                                cx,
                            );
                        }
                    })),
                )
                .child(
                    button_base(
                        "skill-local-replace",
                        t.tr("Replace existing", "覆盖已有"),
                        None,
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!can_install, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if can_install {
                            this.request_skills_install_local(
                                f_replace.clone(),
                                a_replace.clone(),
                                "replace",
                                n_replace.clone(),
                                cx,
                            );
                        }
                    })),
                );
        } else {
            let f_install = ready_folders;
            let a_install = agents;
            let n_install = new_name_val;
            let label = if f_install.len() > 1 {
                if t.zh {
                    format!("安装 {} 个技能", f_install.len())
                } else {
                    format!("Install {} skills", f_install.len())
                }
            } else {
                t.tr("Install", "安装").to_owned()
            };
            actions = actions.child(
                button_base(
                    "skill-local-install",
                    label,
                    Some("Download01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(!can_install, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can_install {
                        this.request_skills_install_local(
                            f_install.clone(),
                            a_install.clone(),
                            "check",
                            n_install.clone(),
                            cx,
                        );
                    }
                })),
            );
        }

        card.child(actions)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_github_add_dialog(
        &mut self,
        scanning: bool,
        result: Option<GithubInspectResponse>,
        error: Option<String>,
        busy: bool,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let url_input = self.ensure_skills_github_input(window, cx);
        let url_val = url_input.read(cx).value().trim().to_owned();
        let scan_url = url_val.clone();

        let mut card = card_surface(t)
            .w(px(if narrow { 440. } else { 560. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(text_medium(t.tr("Add skill from GitHub", "从 GitHub 添加技能")))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Add skill from GitHub", "从 GitHub 添加技能")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Paste a GitHub repository or subfolder link to inspect its SKILL.md packages.",
                                        "粘贴 GitHub 仓库或子目录链接，扫描其中的技能包并确认安装。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            "skill-gh-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.dialog = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(kettu_input(
                        &url_input,
                        Some("Link01Icon"),
                        true,
                        34.,
                        t,
                    )))
                    .child(
                        button_base(
                            "skill-gh-scan",
                            if scanning {
                                t.tr("Scanning…", "扫描中…")
                            } else {
                                t.tr("Scan repo", "扫描仓库")
                            },
                            Some("Search01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(scan_url.is_empty() || scanning, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !scan_url.is_empty() {
                                this.request_skills_inspect_github(scan_url.clone(), cx);
                            }
                        })),
                    ),
            );

        if let Some(err) = error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(err),
                    ),
            );
        }

        if let Some(resp) = result {
            let visible = self
                .live_market
                .skills
                .github_items_visible
                .max(INITIAL_DIALOG_ITEMS_VISIBLE);
            let shown_count = resp.items.len().min(visible);
            let remaining = resp.items.len().saturating_sub(shown_count);
            let mut list = col()
                .id("skill-gh-items-list")
                .w_full()
                .max_h(px(300.))
                .overflow_y_scroll()
                .gap(px(6.));
            for item in &resp.items[..shown_count] {
                let target_url = item
                    .github_url
                    .clone()
                    .unwrap_or_else(|| resp.canonical_url.clone());
                let name = item.name.clone();
                let title = item.title.clone();
                let label = if item.subpath.is_empty() {
                    format!("{}/{}", resp.owner, resp.repo)
                } else {
                    format!("{}/{}/{}", resp.owner, resp.repo, item.subpath)
                };
                list = list.child(
                    row()
                        .w_full()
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
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(&title))
                                                .text_color(t.c("shell-ink"))
                                                .child(title.clone()),
                                        )
                                        .when(!item.subpath.is_empty(), |r| {
                                            r.child(status_pill(
                                                t,
                                                item.subpath.clone(),
                                                PillTone::Neutral,
                                            ))
                                        }),
                                )
                                .when(!item.description.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(item.description.clone()),
                                    )
                                })
                                .when_some(item.problem.clone(), |c, prob| {
                                    c.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("tone-red"))
                                            .child(prob),
                                    )
                                }),
                        )
                        .child(if item.valid {
                            button_base(
                                SharedString::from(format!("skill-gh-pick-{}", item.key)),
                                t.tr("Install…", "安装…"),
                                Some("Download01Icon"),
                                BtnVariant::Primary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_market.skills.dialog =
                                    Some(ActiveDialog::InstallConfirm {
                                        request: SkillConfirmRequest {
                                            source_kind: "github".to_owned(),
                                            target_id: target_url.clone(),
                                            name: name.clone(),
                                            title: title.clone(),
                                            source_label: label.clone(),
                                            trust: "community".to_owned(),
                                            allowed_tools: Vec::new(),
                                        },
                                        agents: SkillAgents::default(),
                                    });
                                cx.notify();
                            }))
                            .into_any_element()
                        } else {
                            status_pill(t, t.tr("Invalid", "无效"), PillTone::Warn)
                                .into_any_element()
                        }),
                );
            }
            if remaining > 0 {
                let more_label = if t.zh {
                    format!("展开更多（剩余 {remaining} 项）")
                } else {
                    format!("Show more ({remaining} remaining)")
                };
                list = list.child(
                    row().w_full().justify_center().pt(px(4.)).child(
                        button_base(
                            "skill-gh-items-more",
                            more_label,
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let cur = this
                                .live_market
                                .skills
                                .github_items_visible
                                .max(INITIAL_DIALOG_ITEMS_VISIBLE);
                            this.live_market.skills.github_items_visible =
                                cur.saturating_add(INITIAL_DIALOG_ITEMS_VISIBLE);
                            cx.notify();
                        })),
                    ),
                );
            }
            card = card.child(list);
        }

        card.child(
            row().w_full().justify_end().child(
                button_base(
                    "skill-gh-cancel",
                    t.tr("Close", "关闭"),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.skills.dialog = None;
                    cx.notify();
                })),
            ),
        )
    }

    fn render_conflict_dialog(
        &self,
        origin: ConflictOrigin,
        conflict: SkillConflict,
        agents: SkillAgents,
        busy: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = if t.zh {
            format!("同名技能冲突：「{}」", conflict.incoming.name)
        } else {
            format!("Skill name conflict: {}", conflict.incoming.name)
        };
        let summary = if t.zh {
            format!(
                "已存在名为 {} 的托管技能（来源：{}），请选择保留两者或覆盖已有版本。",
                conflict.existing.name, conflict.existing.origin_label
            )
        } else {
            format!(
                "A managed skill named {} already exists ({}). Choose whether to keep both or replace it.",
                conflict.existing.name, conflict.existing.origin_label
            )
        };

        let col_existing = col()
            .flex_1()
            .min_w(px(200.))
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Existing managed skill", "现有托管技能")),
            )
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .text_color(t.c("shell-muted"))
                    .child(conflict.existing.origin_label.clone()),
            )
            .child(
                div()
                    .id("skill-conflict-existing-md")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t.c("bg-code-block"))
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .whitespace_normal()
                    .text_color(t.c("shell-ink"))
                    .child(conflict.existing.skill_md.clone()),
            );

        let col_incoming = col()
            .flex_1()
            .min_w(px(200.))
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Incoming skill", "待导入技能")),
            )
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .text_color(t.c("shell-muted"))
                    .child(conflict.incoming.path_short.clone()),
            )
            .child(
                div()
                    .id("skill-conflict-incoming-md")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t.c("bg-code-block"))
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .whitespace_normal()
                    .text_color(t.c("shell-ink"))
                    .child(conflict.incoming.skill_md.clone()),
            );

        let compare = if narrow {
            col()
                .w_full()
                .gap(px(8.))
                .child(col_existing)
                .child(col_incoming)
        } else {
            row()
                .w_full()
                .items_start()
                .gap(px(10.))
                .child(col_existing)
                .child(col_incoming)
        };

        let origin_rename = origin.clone();
        let agents_rename = agents.clone();
        let origin_replace = origin;
        let agents_replace = agents;

        card_surface(t)
            .w(px(if narrow { 440. } else { 640. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(
                col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&title))
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(summary),
                    ),
            )
            .child(compare)
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "skill-conflict-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.dialog = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "skill-conflict-rename",
                            t.tr("Keep both", "保留两者"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.skills.is_busy() {
                                return;
                            }
                            match &origin_rename {
                                ConflictOrigin::ExternalHandle(h) => {
                                    this.request_skills_import_external(
                                        h.clone(),
                                        agents_rename.clone(),
                                        "rename",
                                        cx,
                                    );
                                }
                                ConflictOrigin::LocalFolder(f) => {
                                    this.request_skills_install_local(
                                        vec![f.clone()],
                                        agents_rename.clone(),
                                        "rename",
                                        None,
                                        cx,
                                    );
                                }
                            }
                        })),
                    )
                    .child(
                        button_base(
                            "skill-conflict-replace",
                            t.tr("Replace", "覆盖已有"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.skills.is_busy() {
                                return;
                            }
                            match &origin_replace {
                                ConflictOrigin::ExternalHandle(h) => {
                                    this.request_skills_import_external(
                                        h.clone(),
                                        agents_replace.clone(),
                                        "replace",
                                        cx,
                                    );
                                }
                                ConflictOrigin::LocalFolder(f) => {
                                    this.request_skills_install_local(
                                        vec![f.clone()],
                                        agents_replace.clone(),
                                        "replace",
                                        None,
                                        cx,
                                    );
                                }
                            }
                        })),
                    ),
            )
    }

    fn render_local_sync_confirm_dialog(
        &self,
        asks: Vec<LocalSyncAsk>,
        busy: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let asks_submit = asks.clone();
        let mut list = col().w_full().gap(px(8.));
        for ask in &asks {
            list = list.child(
                col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Shield01Icon", 14., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(text_medium(&ask.title))
                                    .text_color(t.c("shell-strong"))
                                    .child(ask.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("tone-amber"))
                            .child(ask.tools.join(", ")),
                    ),
            );
        }

        card_surface(t)
            .w(px(if narrow { 420. } else { 520. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(
                col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(t.tr("Allow new tools?", "允许新增的预授权工具？")))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Allow new tools?", "允许新增的预授权工具？")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "The updated local folder lets agents use these additional tools without asking:",
                                "更新后的本地目录为智能体新增了以下免询问预授权工具：",
                            )),
                    ),
            )
            .child(list)
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "skill-sync-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.dialog = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "skill-sync-confirm",
                            t.tr("Sync", "确认同步"),
                            Some("RefreshIcon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.live_market.skills.is_busy() {
                                this.submit_local_sync_asks(asks_submit.clone(), cx);
                            }
                        })),
                    ),
            )
    }

    fn render_uninstall_confirm_dialog(
        &self,
        skill_id: String,
        title: String,
        busy: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = if t.zh {
            format!("卸载「{title}」？")
        } else {
            format!("Remove {title}?")
        };
        card_surface(t)
            .w(px(if narrow { 400. } else { 460. }))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&heading))
                            .text_color(t.c("shell-strong"))
                            .child(heading),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Agents will stop receiving this skill. Kettu keeps its files briefly so you can undo right away.",
                                "智能体将不再加载该技能。Kettu 会短暂保留其文件，你可立即撤销卸载。",
                            )),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "skill-remove-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.skills.dialog = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "skill-remove-confirm",
                            if busy {
                                t.tr("Removing…", "卸载中…")
                            } else {
                                t.tr("Remove", "卸载")
                            },
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.live_market.skills.is_busy() {
                                this.request_skills_uninstall(skill_id.clone(), cx);
                            }
                        })),
                    ),
            )
    }
}
