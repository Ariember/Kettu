mod live;

use gpui::{AnyElement, Div, Entity, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
};

use super::kit::{
    BotPalette, action_btn, agent_display_name, bot_avatar_box, chip_btn, kettu_checkbox,
    pill_badge, surface_card,
};
use crate::{
    Page, Workbench,
    bots_live::{
        BotLevel,
        avatar::{BotPreset, render_origami_tile},
    },
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

#[derive(Clone)]
struct CreatedBot {
    name: String,
    handle: String,
    preset: BotPreset,
    palette: BotPalette,
    agent: &'static str,
    chat_level: BotLevel,
    role: String,
    projects: Vec<String>,
}

#[derive(Default)]
pub(crate) struct BotsState {
    preset: BotPreset,
    palette: BotPalette,
    palette_open: bool,
    agent_idx: usize,
    chat_level: BotLevel,
    handle_touched: bool,
    granted_projects: Vec<String>,
    created: Option<CreatedBot>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) handle_input: Option<Entity<InputState>>,
    pub(crate) role_input: Option<Entity<TextareaState>>,
    pub(crate) chat_input: Option<Entity<InputState>>,
}

const BOT_AGENTS: [&str; 3] = ["ClaudeMark", "CodexMark", "OpenCodeMark"];

fn slugify_handle(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace()) && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn is_valid_handle(h: &str) -> bool {
    let mut chars = h.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl Workbench {
    fn ensure_bots_inputs(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let t = self.theme;
        if self.pages.bots.name_input.is_none() {
            let name_ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("Name it", "给它起个名字")));
            let sub = cx.subscribe_in(
                &name_ent,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        if !this.pages.bots.handle_touched {
                            let slug = slugify_handle(&state.read(cx).value());
                            if let Some(h_inp) = this.pages.bots.handle_input.clone() {
                                h_inp.update(cx, |st, cx| st.set_value(slug, window, cx));
                            }
                        }
                        cx.notify();
                    }
                },
            );
            self.pages.subscriptions.push(sub);
            self.pages.bots.name_input = Some(name_ent);
        }

        if self.pages.bots.handle_input.is_none() {
            let handle_ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("bot-handle", "bot-代号")));
            let sub = cx.subscribe_in(
                &handle_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.pages.subscriptions.push(sub);
            self.pages.bots.handle_input = Some(handle_ent);
        }

        if self.pages.bots.role_input.is_none() {
            let role_ph = t.tr(
                "For the agents: what it handles, what it leaves alone, and how it hands work back.",
                "写给智能体看：它管什么、不管什么、做完怎么交付。",
            );
            let role_ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(4, 10)
                    .placeholder(role_ph)
            });
            let sub = cx.subscribe_in(
                &role_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.pages.subscriptions.push(sub);
            self.pages.bots.role_input = Some(role_ent);
        }

        if self.pages.bots.chat_input.is_none() {
            let chat_ph = t.tr(
                "Give this Bot a job, or ask about its work…",
                "给它交代一件事，或问它手上的活…",
            );
            let chat_ent = cx.new(|cx| InputState::new(window, cx).placeholder(chat_ph));
            let sub = cx.subscribe_in(
                &chat_ent,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && !state.read(cx).is_composing()
                    {
                        this.submit_bot_preview_chat(window, cx);
                    }
                },
            );
            self.pages.subscriptions.push(sub);
            self.pages.bots.chat_input = Some(chat_ent);
        }
    }

    fn submit_bot_preview_chat(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let Some(chat_ent) = self.pages.bots.chat_input.clone() else {
            return;
        };
        let val = chat_ent.read(cx).value().trim().to_string();
        if val.is_empty() {
            return;
        }
        chat_ent.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        self.notice(
            self.theme.tr(
                "Bot daemon turns require a connected Kettu host (currently in isolated preview mode).",
                "Bot 常驻调度对话需要连接 Kettu 主机服务（当前为隔离预览模式）。",
            ),
            cx,
        );
    }

    pub(crate) fn render_bots_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_bots_page(width, height, window, cx);
        }

        self.ensure_bots_inputs(window, cx);
        let t = self.theme;
        let pad_x = if width < 680.0 { 16.0 } else { 32.0 };

        let body = if let Some(bot) = self.pages.bots.created.clone() {
            self.render_bot_workbench_preview(&bot, cx)
        } else {
            self.render_new_bot_editor(cx)
        };

        div()
            .id("bots-page-scroll")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_y_scrollbar()
            .px(px(pad_x))
            .pt(px(28.0))
            .pb(px(52.0))
            .child(body)
            .into_any_element()
    }

    fn render_new_bot_editor(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let name_val = self
            .pages
            .bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let handle_val = self
            .pages
            .bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed_name = name_val.trim();
        let trimmed_handle = handle_val.trim();
        let handle_bad = !trimmed_handle.is_empty() && !is_valid_handle(trimmed_handle);
        let can_create = !trimmed_name.is_empty() && is_valid_handle(trimmed_handle);
        let agent_mark = BOT_AGENTS[self.pages.bots.agent_idx % BOT_AGENTS.len()];
        let projects = self.live_projects();

        // Identity block: 56px clickable avatar + Name & @handle inputs
        let avatar_trigger = col()
            .id("bot-avatar-trigger")
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.bots.palette_open = !this.pages.bots.palette_open;
                cx.notify();
            }))
            .child(render_origami_tile(
                self.pages.bots.preset,
                self.pages.bots.palette,
                56.0,
                t,
            ))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Change avatar", "换头像")),
            );

        let mut identity_inputs = col().flex_1().min_w_0().gap(px(8.0));
        if let Some(name_ent) = &self.pages.bots.name_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(38.0))
                    .px(px(11.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(
                        Input::new(name_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(15.0))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(handle_ent) = &self.pages.bots.handle_input {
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
                    .bg(t.c("bg-surface"))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.pages.bots.handle_touched = true;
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
        if handle_bad {
            identity_inputs =
                identity_inputs.child(div().text_size(px(11.5)).text_color(t.c("danger")).child(
                    t.tr(
                        "A handle uses lowercase letters, digits, - and _",
                        "代号只能用小写字母、数字、- 和 _",
                    ),
                ));
        }

        let palette_picker = self.pages.bots.palette_open.then(|| {
            let cur_pal = self.pages.bots.palette;
            surface_card(t)
                .p(px(10.0))
                .gap(px(8.0))
                .child(row().flex_wrap().gap(px(6.0)).children(
                    BotPreset::ALL.into_iter().enumerate().map(|(i, preset)| {
                        let active = self.pages.bots.preset == preset;
                        row()
                            .id(("bot-preset-swatch", i))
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
                                t.c("bg-app")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages.bots.preset = preset;
                                cx.notify();
                            }))
                            .child(render_origami_tile(preset, cur_pal, 18.0, t))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(preset.label(t)),
                            )
                    }),
                ))
                .child(row().flex_wrap().gap(px(8.0)).children(
                    BotPalette::ALL.into_iter().enumerate().map(|(i, pal)| {
                        let active = self.pages.bots.palette == pal;
                        row()
                            .id(("bot-pal-swatch", i))
                            .px(px(8.0))
                            .py(px(5.0))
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
                                this.pages.bots.palette = pal;
                                cx.notify();
                            }))
                            .child(bot_avatar_box(pal, trimmed_name, 22.0, t))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .child(pal.label(t)),
                            )
                    }),
                ))
        });

        // Meta bar: Home computer & Default agent engine
        let meta_row = row()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                row()
                    .h(px(28.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(icon("ComputerIcon", 13.5, t.c("icon-default")))
                    .child(t.tr("Lives on This computer", "住在 本机")),
            )
            .child(
                row()
                    .id("bot-cycle-agent")
                    .h(px(28.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.bots.agent_idx =
                            (this.pages.bots.agent_idx + 1) % BOT_AGENTS.len();
                        cx.notify();
                    }))
                    .child(icon(agent_mark, 13.5, agent_mark_color(agent_mark, t)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(agent_display_name(agent_mark)),
                    )
                    .child(icon("ArrowDown01Icon", 12.0, t.c("text-tertiary"))),
            )
            .child(
                row()
                    .id("bot-cycle-level")
                    .h(px(28.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if self.pages.bots.chat_level == BotLevel::Full {
                        t.c("warning")
                    } else {
                        t.c("border-default")
                    })
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.bots.chat_level = this.pages.bots.chat_level.next();
                        cx.notify();
                    }))
                    .child(icon(
                        "Shield01Icon",
                        13.0,
                        if self.pages.bots.chat_level == BotLevel::Full {
                            t.c("warning")
                        } else {
                            t.c("icon-default")
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(if self.pages.bots.chat_level == BotLevel::Full {
                                t.c("warning")
                            } else {
                                t.c("text-primary")
                            })
                            .child(self.pages.bots.chat_level.label(t)),
                    ),
            );

        // Role section with example templates & real multiline Textarea
        let templates: [(
            &'static str,
            &'static str,
            &'static str,
            BotPalette,
            &'static str,
            &'static str,
        ); 3] = [
            (
                "Release Shepherd",
                "发版管家",
                "release-shepherd",
                BotPalette::Fox,
                "Coordinates release branches, changelog drafts, and smoke-test sign-offs. Never force-pushes or tags without explicit approval in chat.",
                "负责汇总发版分支改动、起草更新日志并跟进冒烟检查。未经对话明确拍板，绝不强推分支或打标签。",
            ),
            (
                "PR Reviewer",
                "PR 审阅员",
                "pr-reviewer",
                BotPalette::Indigo,
                "Reviews incoming pull requests for security boundaries, test hygiene, and theme token compliance. Leaves concise inline findings.",
                "审阅新提交的 PR，重点排查安全边界、测试规范与主题颜色令牌合规性，输出简明结论。",
            ),
            (
                "CI Triage",
                "构建值班员",
                "ci-triage",
                BotPalette::Sage,
                "Investigates failing CI runs, isolates flaky tests, and prepares minimal reproduction notes before proposing fixes.",
                "排查失败的 CI 任务，区分偶发抖动与真实回归，在动手修复前先整理最小复现说明。",
            ),
        ];

        let mut tpl_row = row().flex_wrap().gap(px(6.0)).child(
            div()
                .mr(px(4.0))
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Start from an example:", "从示例开始：")),
        );

        for (i, (en_name, zh_name, slug, pal, en_role, zh_role)) in
            templates.into_iter().enumerate()
        {
            tpl_row = tpl_row.child(
                chip_btn(("bot-tpl", i), t.tr(en_name, zh_name), false, t).on_click(cx.listener(
                    move |this, _, window, cx| {
                        let t = this.theme;
                        this.pages.bots.palette = pal;
                        if let Some(n_inp) = this.pages.bots.name_input.clone()
                            && n_inp.read(cx).value().trim().is_empty()
                        {
                            n_inp.update(cx, |st, cx| {
                                st.set_value(t.tr(en_name, zh_name).to_string(), window, cx)
                            });
                        }
                        if !this.pages.bots.handle_touched
                            && let Some(h_inp) = this.pages.bots.handle_input.clone()
                        {
                            h_inp.update(cx, |st, cx| st.set_value(slug.to_string(), window, cx));
                        }
                        if let Some(r_inp) = this.pages.bots.role_input.clone() {
                            r_inp.update(cx, |st, cx| {
                                st.set_value(t.tr(en_role, zh_role).to_string(), window, cx)
                            });
                        }
                        cx.notify();
                    },
                )),
            );
        }

        tpl_row = tpl_row.child(
            chip_btn("bot-tpl-blank", t.tr("Start blank", "从空白开始"), false, t).on_click(
                cx.listener(|this, _, window, cx| {
                    if let Some(r_inp) = this.pages.bots.role_input.clone() {
                        r_inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                    }
                    cx.notify();
                }),
            ),
        );

        let mut role_section = col()
            .gap(px(8.0))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Role (ROLE.md)", "职责 (ROLE.md)")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Every session it opens starts with it",
                                "它开的每段会话开头都会带上",
                            )),
                    ),
            )
            .child(tpl_row);

        if let Some(role_ent) = &self.pages.bots.role_input {
            role_section = role_section.child(
                surface_card(t).p(px(12.0)).child(
                    Textarea::new(role_ent)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .min_h(px(96.0))
                        .text_size(px(13.0))
                        .text_color(t.c("text-primary")),
                ),
            );
        }

        // Resources section
        let mut projects_box = col().gap(px(6.0));
        if projects.is_empty() {
            projects_box = projects_box.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No active projects on this computer yet",
                        "这台电脑上还没有活跃项目",
                    )),
            );
        } else {
            let mut chips = row().flex_wrap().gap(px(8.0));
            for (p_i, proj) in projects.iter().enumerate() {
                let granted = self.pages.bots.granted_projects.contains(proj);
                let proj_clone = proj.clone();
                chips = chips.child(
                    row()
                        .id(("bot-grant-proj", p_i))
                        .h(px(30.0))
                        .px(px(10.0))
                        .gap(px(7.0))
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
                                .pages
                                .bots
                                .granted_projects
                                .iter()
                                .position(|p| p == &proj_clone)
                            {
                                this.pages.bots.granted_projects.remove(pos);
                            } else {
                                this.pages.bots.granted_projects.push(proj_clone.clone());
                            }
                            cx.notify();
                        }))
                        .child(kettu_checkbox(granted, t))
                        .child(icon("FolderMark", 13.5, t.c("icon-default")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(proj.clone()),
                        ),
                );
            }
            projects_box = projects_box.child(chips);
        }

        let resources_card = surface_card(t)
            .overflow_hidden()
            .child(
                row()
                    .justify_between()
                    .px(px(16.0))
                    .py(px(13.0))
                    .child(
                        col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Workspace", "工作区")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Made on This computer when created; needs no grant",
                                        "建好后在本机上自动建，不用授权",
                                    )),
                            ),
                    )
                    .child(pill_badge(
                        t.tr("Automatic", "自动"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .child(
                col()
                    .px(px(16.0))
                    .py(px(13.0))
                    .gap(px(8.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Projects and computers", "项目和电脑")),
                    )
                    .child(projects_box),
            )
            .child(
                row()
                    .justify_between()
                    .px(px(16.0))
                    .py(px(13.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("SSH servers", "SSH 服务器")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Only servers Kettu holds are listed.",
                                        "只列 Kettu 保管的服务器。",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("bot-open-ssh-settings")
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .hover(|s| s.text_color(t.c("text-primary")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.navigate(Page::Settings, window, cx);
                            }))
                            .child(t.tr("Manage in Settings ›", "前往设置管理 ›")),
                    ),
            );

        let resources_section = col()
            .gap(px(8.0))
            .child(
                col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Resources", "资源")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "It can only touch what is listed here; for anything else it asks you in the chat first.",
                                "只有这里列出的，它才能动；缺了会先在对话里问你。",
                            )),
                    ),
            )
            .child(resources_card);

        let footer = row()
            .flex_wrap()
            .justify_between()
            .pt(px(6.0))
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Add entries and webhooks in Settings › Triggers & Collab once created",
                        "入口和 Webhook 建好后在它的「设置 › 入口与触发」里加",
                    )),
            )
            .child(
                row()
                    .gap(px(8.0))
                    .child(
                        action_btn("bot-cancel-btn", None, t.tr("Cancel", "取消"), false, t)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.can_back() {
                                    this.back(window, cx);
                                } else {
                                    this.navigate(Page::Chat, window, cx);
                                }
                            })),
                    )
                    .child(
                        action_btn(
                            "bot-create-btn",
                            Some("Tick02Icon"),
                            t.tr("Create", "创建"),
                            can_create,
                            t,
                        )
                        .when(!can_create, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let name = this
                                .pages
                                .bots
                                .name_input
                                .as_ref()
                                .map(|e| e.read(cx).value().trim().to_string())
                                .unwrap_or_default();
                            let handle = this
                                .pages
                                .bots
                                .handle_input
                                .as_ref()
                                .map(|e| e.read(cx).value().trim().to_string())
                                .unwrap_or_default();
                            if name.is_empty() {
                                this.notice(
                                    this.theme.tr("Give it a name first", "先起个名字"),
                                    cx,
                                );
                                return;
                            }
                            if !is_valid_handle(&handle) {
                                this.notice(
                                    this.theme.tr(
                                        "A handle uses lowercase letters, digits, - and _",
                                        "代号只能用小写字母、数字、- 和 _",
                                    ),
                                    cx,
                                );
                                return;
                            }
                            let role = this
                                .pages
                                .bots
                                .role_input
                                .as_ref()
                                .map(|e| e.read(cx).value().trim().to_string())
                                .unwrap_or_default();
                            this.pages.bots.created = Some(CreatedBot {
                                name,
                                handle,
                                preset: this.pages.bots.preset,
                                palette: this.pages.bots.palette,
                                agent: BOT_AGENTS[this.pages.bots.agent_idx % BOT_AGENTS.len()],
                                chat_level: this.pages.bots.chat_level,
                                role,
                                projects: this.pages.bots.granted_projects.clone(),
                            });
                            this.notice(
                                this.theme.tr(
                                    "Local preview: Bot created in memory only (no background daemon connected).",
                                    "本地预览：Bot 仅在内存中创建预览（未接入后台常驻主机）。",
                                ),
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            );

        col()
            .w_full()
            .max_w(px(704.0))
            .mx_auto()
            .gap(px(20.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family("Manrope")
                            .text_size(px(20.0))
                            .line_height(px(26.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("New Bot", "新建 Bot")),
                    )
                    .child(pill_badge(
                        t.tr("Local preview", "本地预览"),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    )),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(16.0))
                    .child(avatar_trigger)
                    .child(identity_inputs),
            )
            .when_some(palette_picker, |el, picker| el.child(picker))
            .child(meta_row)
            .child(role_section)
            .child(resources_section)
            .child(footer)
    }

    fn render_bot_workbench_preview(&self, bot: &CreatedBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let role_summary: SharedString = if bot.role.is_empty() {
            t.tr("Ready to chat · Local preview", "常驻就绪 · 本地预览")
                .into()
        } else {
            bot.role.clone().into()
        };

        let mut grants_row = row()
            .flex_wrap()
            .justify_center()
            .gap(px(6.0))
            .child(pill_badge(
                agent_display_name(bot.agent),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ))
            .child(pill_badge(
                t.tr("This computer", "本机"),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ))
            .child(pill_badge(
                bot.chat_level.label(t),
                t.c("bg-subtle"),
                if bot.chat_level == BotLevel::Full {
                    t.c("warning")
                } else {
                    t.c("text-secondary")
                },
            ));
        for p in &bot.projects {
            grants_row = grants_row.child(pill_badge(
                p.clone(),
                t.c("bg-selected"),
                t.c("text-primary"),
            ));
        }

        let mut composer_box = surface_card(t).p(px(12.0)).gap(px(10.0));
        if let Some(chat_ent) = &self.pages.bots.chat_input {
            composer_box = composer_box.child(
                row()
                    .gap(px(10.0))
                    .child(
                        Input::new(chat_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(13.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    )
                    .child(
                        action_btn(
                            "bot-chat-send",
                            Some("ArrowUp01Icon"),
                            t.tr("Send", "发送"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_bot_preview_chat(window, cx);
                        })),
                    ),
            );
        }

        col()
            .w_full()
            .max_w(px(672.0))
            .mx_auto()
            .gap(px(22.0))
            .child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(10.0))
                            .child(render_origami_tile(bot.preset, bot.palette, 34.0, t))
                            .child(
                                col()
                                    .child(
                                        div()
                                            .font_family("Manrope")
                                            .text_size(px(16.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(bot.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("@{}", bot.handle)),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(
                                action_btn(
                                    "bot-edit-btn",
                                    None,
                                    t.tr("Edit Bot", "编辑 Bot"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.pages.bots.created = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "bot-open-market",
                                    Some("Store01Icon"),
                                    t.tr("Channels", "渠道插件"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.navigate(Page::Marketplace, window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                surface_card(t)
                    .items_center()
                    .px(px(24.0))
                    .py(px(36.0))
                    .gap(px(10.0))
                    .child(render_origami_tile(bot.preset, bot.palette, 56.0, t))
                    .child(
                        div()
                            .font_family("Manrope")
                            .text_size(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(bot.name.clone()),
                    )
                    .child(
                        div()
                            .max_w(px(480.0))
                            .text_size(px(13.0))
                            .line_height(px(19.5))
                            .text_color(t.c("text-secondary"))
                            .text_center()
                            .child(role_summary),
                    )
                    .child(grants_row),
            )
            .child(composer_box)
    }
}
