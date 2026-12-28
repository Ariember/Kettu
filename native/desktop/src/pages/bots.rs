mod live;

use gpui::{AnyElement, Div, Entity, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
};

use super::kit::{
    BotPalette, action_btn, agent_display_name, kettu_checkbox, pill_badge, status_dot,
    surface_card,
};
use crate::{
    Page, Workbench,
    bots_live::{
        BotLevel,
        avatar::{BotPreset, render_origami_tile},
        external::{ExternalProvider, render_external_face, role_summary},
    },
    settings::controls::{primary_btn, secondary_btn, segments},
    sidebar::{agent_mark_color, popover_shadows},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PreviewBotTab {
    #[default]
    BuiltIn,
    External,
}

#[derive(Clone)]
struct CreatedBot {
    name: String,
    handle: String,
    description: String,
    preset: BotPreset,
    palette: BotPalette,
    agent: &'static str,
    chat_level: BotLevel,
    role: String,
    projects: Vec<String>,
}

pub(crate) struct BotsState {
    tab: PreviewBotTab,
    preset: BotPreset,
    palette: BotPalette,
    palette_open: bool,
    examples_open: bool,
    projects_picker_open: bool,
    agent_idx: usize,
    chat_level: BotLevel,
    handle_touched: bool,
    description_touched: bool,
    syncing_description: bool,
    granted_projects: Vec<String>,
    created: Option<CreatedBot>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) handle_input: Option<Entity<InputState>>,
    pub(crate) description_input: Option<Entity<InputState>>,
    pub(crate) role_input: Option<Entity<TextareaState>>,
    pub(crate) chat_input: Option<Entity<InputState>>,
}

impl Default for BotsState {
    fn default() -> Self {
        Self {
            tab: PreviewBotTab::BuiltIn,
            preset: BotPreset::Owl,
            palette: BotPalette::Indigo,
            palette_open: false,
            examples_open: false,
            projects_picker_open: false,
            agent_idx: 0,
            chat_level: BotLevel::Read,
            handle_touched: false,
            description_touched: false,
            syncing_description: false,
            granted_projects: Vec::new(),
            created: None,
            name_input: None,
            handle_input: None,
            description_input: None,
            role_input: None,
            chat_input: None,
        }
    }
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

fn preview_platform_mark() -> &'static str {
    if cfg!(target_os = "windows") {
        "WindowsMark"
    } else if cfg!(target_os = "macos") {
        "AppleMark"
    } else if cfg!(target_os = "linux") {
        "LinuxMark"
    } else {
        "ComputerIcon"
    }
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
            let handle_ent = cx.new(|cx| InputState::new(window, cx).placeholder("bot"));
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

        if self.pages.bots.description_input.is_none() {
            let desc_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("One line on what it handles", "用一句话写它负责什么"))
            });
            let sub = cx.subscribe_in(
                &desc_ent,
                window,
                |this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        if !this.pages.bots.syncing_description {
                            this.pages.bots.description_touched = true;
                        }
                        cx.notify();
                    }
                },
            );
            self.pages.subscriptions.push(sub);
            self.pages.bots.description_input = Some(desc_ent);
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
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        if !this.pages.bots.description_touched {
                            let draft = role_summary(&state.read(cx).value());
                            if let Some(d_inp) = this.pages.bots.description_input.clone() {
                                this.pages.bots.syncing_description = true;
                                d_inp.update(cx, |st, cx| st.set_value(draft, window, cx));
                                this.pages.bots.syncing_description = false;
                            }
                        }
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
        } else if self.pages.bots.tab == PreviewBotTab::External {
            self.render_preview_external_connect(cx)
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
            .pb(px(56.0))
            .child(body)
            .into_any_element()
    }

    fn render_preview_header(&self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let tabs = segments::with_suffixes::<false, PreviewBotTab>(
            t,
            "preview-new-bot-kind",
            self.pages.bots.tab,
            vec![
                (
                    PreviewBotTab::BuiltIn,
                    t.tr("Build in Kettu", "在 Kettu 里建"),
                    None,
                ),
                (
                    PreviewBotTab::External,
                    t.tr("Connect external account", "连接外部账号"),
                    None,
                ),
            ],
            |_| true,
            cx,
            |this, tab, _, cx| {
                this.pages.bots.tab = tab;
                this.pages.bots.palette_open = false;
                this.pages.bots.examples_open = false;
                this.pages.bots.projects_picker_open = false;
                cx.notify();
            },
        );
        col()
            .gap(px(14.0))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("New Bot", "新建 Bot")),
            )
            .child(row().child(tabs))
    }

    fn render_preview_external_connect(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let mut rows_card = col()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        for (idx, provider) in ExternalProvider::ALL.into_iter().enumerate() {
            let badge = if provider == ExternalProvider::Cue {
                row()
                    .gap(px(5.0))
                    .items_center()
                    .child(status_dot(t.c("success"), 6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(provider.kind_label(t)),
                    )
                    .into_any_element()
            } else {
                div()
                    .px(px(7.0))
                    .py(px(1.5))
                    .rounded_full()
                    .bg(t.c("bg-subtle"))
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(t.c("text-secondary"))
                    .child(provider.kind_label(t))
                    .into_any_element()
            };

            rows_card = rows_card.child(
                row()
                    .id(("preview-ext-provider", idx))
                    .w_full()
                    .px(px(16.0))
                    .py(px(14.0))
                    .gap(px(12.0))
                    .items_center()
                    .justify_between()
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(12.0))
                            .items_center()
                            .child(render_external_face(provider, None, false, 34.0, t))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.0))
                                    .child(
                                        row()
                                            .gap(px(7.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("text-primary"))
                                                    .child(provider.display_name()),
                                            )
                                            .child(badge),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(provider.what_label(t)),
                                    ),
                            ),
                    )
                    .child(secondary_btn(
                        t,
                        ("preview-ext-connect", idx),
                        t.tr("Connect", "连接"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Connect to a live Kettu host to link external accounts.",
                                    "连接外部账号需要先接入本机 Kettu 服务。",
                                ),
                                cx,
                            );
                        },
                    )),
            );
        }

        col()
            .w_full()
            .max_w(px(704.0))
            .mx_auto()
            .gap(px(22.0))
            .child(self.render_preview_header(t, cx))
            .child(
                col()
                    .w_full()
                    .gap(px(12.0))
                    .child(
                        col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Choose an account", "选一个账号")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Opens straight into its main chat. Talking to it is talking to your account there.",
                                        "连上就直接进它的主对话。跟它说话，就是跟你在那边的账号说话。",
                                    )),
                            ),
                    )
                    .child(rows_card)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Sign-in details stay on this computer and never go through Kettu's servers.",
                                "登录信息只存在这台电脑上，不经过 Kettu 的服务器。",
                            )),
                    ),
            )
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

        // Identity row: 56px Indigo Owl avatar + circular edit badge + frameless 22px name + inline meta strip
        let avatar_trigger = div()
            .id("bot-avatar-trigger")
            .relative()
            .flex_none()
            .size(px(56.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.bots.palette_open = !this.pages.bots.palette_open;
                this.pages.bots.examples_open = false;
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

        let handle_chars = trimmed_handle.chars().count().clamp(3, 20);
        let handle_w = (handle_chars as f32 * 7.8 + 10.0).clamp(36.0, 176.0);
        let handle_inline = self.pages.bots.handle_input.as_ref().map(|handle_ent| {
            row()
                .items_center()
                .px(px(2.0))
                .rounded(px(4.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.pages.bots.handle_touched = true;
                    }),
                )
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(if handle_bad {
                            t.c("danger")
                        } else {
                            t.c("text-tertiary")
                        })
                        .child("@"),
                )
                .child(
                    div().w(px(handle_w)).child(
                        Input::new(handle_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .text_color(if handle_bad {
                                t.c("danger")
                            } else {
                                t.c("text-secondary")
                            })
                            .px_0()
                            .py_0(),
                    ),
                )
        });

        let ident_stack = col()
            .flex_1()
            .min_w_0()
            .gap(px(5.0))
            .when_some(self.pages.bots.name_input.as_ref(), |el, name_ent| {
                el.child(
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
                    ),
                )
            })
            .child(
                row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .when_some(handle_inline, |el, h| el.child(h))
                    .child("·")
                    .child(
                        row()
                            .gap(px(4.0))
                            .items_center()
                            .child(icon(preview_platform_mark(), 12.5, t.c("text-tertiary")))
                            .child(t.tr("Lives on This computer", "住在 本机")),
                    )
                    .child("·")
                    .child(
                        div()
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Single instance", "单实例")),
                    )
                    .child("·")
                    .child(
                        row()
                            .id("bot-cycle-agent")
                            .gap(px(5.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .items_center()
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(agent_display_name(agent_mark)),
                            )
                            .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary"))),
                    ),
            )
            .child(if handle_bad {
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(t.tr(
                        "Use lowercase letters, digits, - and _, starting with a letter or digit.",
                        "代号只能用小写字母、数字、- 和 _。",
                    ))
            } else {
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Used to @mention this Bot. Must be unique.",
                        "用于 @ 提及此 Bot，不可与其他 Bot 重复",
                    ))
            });

        let palette_picker = self.pages.bots.palette_open.then(|| {
            let cur_pal = self.pages.bots.palette;
            let mut grid = col().w_full().gap(px(6.0));
            for chunk_ix in 0..2 {
                let start = chunk_ix * 6;
                let end = (start + 6).min(BotPreset::ALL.len());
                let mut r = row().w_full().gap(px(6.0));
                for (offset, &preset) in BotPreset::ALL[start..end].iter().enumerate() {
                    let i = start + offset;
                    let active = self.pages.bots.preset == preset;
                    r = r.child(
                        col()
                            .id(("bot-preset-swatch", i))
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
                                this.pages.bots.preset = preset;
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
                grid = grid.child(r);
            }
            let swatches = row().gap(px(8.0)).items_center().children(
                BotPalette::ALL.into_iter().enumerate().map(|(i, pal)| {
                    let active = cur_pal == pal;
                    let (_, fg) = pal.colors(t);
                    div()
                        .id(("bot-pal-swatch", i))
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
                            this.pages.bots.palette = pal;
                            cx.notify();
                        }))
                        .child(div().size(px(15.0)).rounded_full().bg(fg))
                }),
            );
            col()
                .w_full()
                .p(px(14.0))
                .gap(px(12.0))
                .rounded(px(12.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(popover_shadows(t))
                .child(grid)
                .child(swatches)
        });

        // Role section with dropdown "从示例开始" + hairline footer bar
        let templates: [(
            &'static str,
            &'static str,
            &'static str,
            BotPreset,
            BotPalette,
            &'static str,
            &'static str,
        ); 3] = [
            (
                "Dev Manager",
                "研发管家",
                "dev",
                BotPreset::Fox,
                BotPalette::Fox,
                "You are the user's development manager across their projects. Ship scoped changes, run tests before handing work back, and ask before risky actions.",
                "你是用户在多个项目中的研发管家。在已授权仓库里拆解实现需求、交付前运行检查，高风险操作前先向用户确认。",
            ),
            (
                "PR Reviewer",
                "PR 审查官",
                "reviewer",
                BotPreset::Owl,
                BotPalette::Indigo,
                "You review pull requests and diffs for correctness, regressions, and edge cases without editing repository files directly.",
                "你负责只读审阅 Pull Request 与代码差异，排查逻辑错误、回归风险与边界问题，并给出清晰建议。",
            ),
            (
                "CI On-Call",
                "CI 值班员",
                "oncall",
                BotPreset::Penguin,
                BotPalette::Amber,
                "You triage failing CI checks, isolate flaky vs. real regressions, and propose minimal verified fixes.",
                "你负责值守 CI 失败检查、定位根因并给出最小修复方案。",
            ),
        ];

        let examples_menu = self.pages.bots.examples_open.then(|| {
            let mut menu = col()
                .w(px(340.0))
                .p(px(6.0))
                .gap(px(2.0))
                .rounded(px(10.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(popover_shadows(t));
            for (i, (en_name, zh_name, slug, preset, pal, en_role, zh_role)) in
                templates.into_iter().enumerate()
            {
                menu = menu.child(
                    row()
                        .id(("bot-tpl", i))
                        .w_full()
                        .px(px(8.0))
                        .py(px(7.0))
                        .gap(px(10.0))
                        .items_center()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let t = this.theme;
                            this.pages.bots.preset = preset;
                            this.pages.bots.palette = pal;
                            this.pages.bots.examples_open = false;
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
                                h_inp.update(cx, |st, cx| {
                                    st.set_value(slug.to_string(), window, cx)
                                });
                            }
                            if let Some(r_inp) = this.pages.bots.role_input.clone() {
                                r_inp.update(cx, |st, cx| {
                                    st.set_value(t.tr(en_role, zh_role).to_string(), window, cx)
                                });
                            }
                            cx.notify();
                        }))
                        .child(render_origami_tile(preset, pal, 26.0, t))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(t.tr(en_name, zh_name)),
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
                        .id("bot-tpl-blank")
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pages.bots.examples_open = false;
                            this.pages.bots.description_touched = false;
                            if let Some(r_inp) = this.pages.bots.role_input.clone() {
                                r_inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Start blank", "从空白开始")),
                        ),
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
        if let Some(role_ent) = &self.pages.bots.role_input {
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

        let role_section = col()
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
                    .child(
                        row()
                            .id("preview-bot-examples-trigger")
                            .gap(px(5.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .items_center()
                            .cursor_pointer()
                            .when(self.pages.bots.examples_open, |el| el.bg(t.c("bg-hover")))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.bots.examples_open = !this.pages.bots.examples_open;
                                this.pages.bots.palette_open = false;
                                cx.notify();
                            }))
                            .child(icon("MagicWand01Icon", 13.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Start from an example", "从示例开始")),
                            )
                            .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary"))),
                    ),
            )
            .when_some(examples_menu, |el, m| el.child(m))
            .child(role_card);

        let mut desc_section = col()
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
        if let Some(desc_ent) = &self.pages.bots.description_input {
            desc_section = desc_section.child(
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

        // Resources: 3 separate subgroups (Workspace, Projects & computers, SSH servers)
        let ws_title: SharedString = if trimmed_name.is_empty() {
            t.tr("Its workspace", "它的工作区").into()
        } else if t.zh {
            format!("{trimmed_name} 的工作区").into()
        } else {
            format!("{trimmed_name}'s workspace").into()
        };

        let mut pc_card = col()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();
        for (gi, proj) in self.pages.bots.granted_projects.iter().enumerate() {
            let proj_rm = proj.clone();
            pc_card = pc_card.child(
                row()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .gap(px(10.0))
                    .items_center()
                    .justify_between()
                    .when(gi > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .gap(px(10.0))
                            .items_center()
                            .child(icon("FolderOpenIcon", 15.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(proj.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(("preview-bot-proj-rm", gi))
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages.bots.granted_projects.retain(|p| p != &proj_rm);
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 13.0, t.c("text-tertiary"))),
                    ),
            );
        }
        pc_card = pc_card.child(
            row()
                .id("preview-bot-add-projects")
                .w_full()
                .h(px(40.0))
                .px(px(14.0))
                .gap(px(8.0))
                .items_center()
                .cursor_pointer()
                .when(!self.pages.bots.granted_projects.is_empty(), |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.bots.projects_picker_open = !this.pages.bots.projects_picker_open;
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

        let projects_picker = self.pages.bots.projects_picker_open.then(|| {
            let mut box_col = col()
                .w_full()
                .p(px(10.0))
                .gap(px(4.0))
                .rounded(px(10.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(popover_shadows(t));
            if projects.is_empty() {
                box_col = box_col.child(
                    div()
                        .px(px(8.0))
                        .py(px(8.0))
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "No active projects on this computer yet.",
                            "这台电脑上还没有活跃项目。",
                        )),
                );
            } else {
                for (p_i, proj) in projects.iter().enumerate() {
                    let granted = self.pages.bots.granted_projects.contains(proj);
                    let proj_clone = proj.clone();
                    box_col = box_col.child(
                        row()
                            .id(("bot-grant-proj", p_i))
                            .w_full()
                            .px(px(8.0))
                            .py(px(6.0))
                            .gap(px(9.0))
                            .rounded(px(7.0))
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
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
                            .child(icon("FolderOpenIcon", 14.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(proj.clone()),
                            ),
                    );
                }
            }
            box_col
        });

        let resources_section = col()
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
            .child(
                col()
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
                                                    .child(t.tr(
                                                        "Created on This computer automatically, no grant needed",
                                                        "建好后在 本机 上自动建，不用授权",
                                                    )),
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
                    ),
            )
            .child(
                col()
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
                            .when(!self.pages.bots.granted_projects.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!(
                                            "· {}",
                                            self.pages.bots.granted_projects.len()
                                        )),
                                )
                            }),
                    )
                    .child(pc_card)
                    .when_some(projects_picker, |el, pop| el.child(pop)),
            )
            .child(
                col()
                    .w_full()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("SSH servers", "SSH 服务器")),
                    )
                    .child(
                        row()
                            .id("bot-open-ssh-settings")
                            .w_full()
                            .h(px(40.0))
                            .px(px(14.0))
                            .gap(px(8.0))
                            .items_center()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-surface"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.navigate(Page::Settings, window, cx);
                            }))
                            .child(icon("Add01Icon", 14.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Add an SSH server", "添加 SSH 服务器")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Only lists servers saved in Kettu.",
                                "只列 Kettu 保管的服务器。",
                            )),
                    ),
            );

        let footer_hint = if trimmed_name.is_empty() {
            t.tr("Give it a name first", "先起个名字")
        } else if handle_bad {
            t.tr(
                "Use lowercase letters, digits, - and _.",
                "代号只能用小写字母、数字、- 和 _。",
            )
        } else {
            t.tr(
                "Add channels and webhooks later in Settings › Channels & triggers",
                "入口和 Webhook 建好后在它的「设置 › 入口与触发」里加",
            )
        };

        let create_btn = if can_create {
            primary_btn(
                t,
                "bot-create-btn",
                t.tr("Create", "创建"),
                None,
                cx,
                |this, _, cx| {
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
                    if name.is_empty() || !is_valid_handle(&handle) {
                        return;
                    }
                    let role = this
                        .pages
                        .bots
                        .role_input
                        .as_ref()
                        .map(|e| e.read(cx).value().trim().to_string())
                        .unwrap_or_default();
                    let desc = this
                        .pages
                        .bots
                        .description_input
                        .as_ref()
                        .map(|e| e.read(cx).value().trim().to_string())
                        .unwrap_or_default();
                    this.pages.bots.created = Some(CreatedBot {
                        name,
                        handle,
                        description: if desc.is_empty() {
                            role_summary(&role)
                        } else {
                            desc
                        },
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
                },
            )
            .into_any_element()
        } else {
            div()
                .id("bot-create-btn-disabled")
                .h(px(28.0 * t.ui_scale()))
                .px(px(12.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(t.c("primary-from").opacity(0.32))
                .text_size(px(13.0 * t.ui_scale()))
                .line_height(px(20.0 * t.ui_scale()))
                .font_weight(crate::ui::text_medium(t.tr("Create", "创建")))
                .text_color(t.c("primary-foreground").opacity(0.85))
                .child(t.tr("Create", "创建"))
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
                    .text_color(if handle_bad {
                        t.c("danger")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(footer_hint),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.0))
                    .items_center()
                    .child(secondary_btn(
                        t,
                        "bot-cancel-btn",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, window, cx| {
                            if this.can_back() {
                                this.back(window, cx);
                            } else {
                                this.navigate(Page::Chat, window, cx);
                            }
                        },
                    ))
                    .child(create_btn),
            );

        col()
            .w_full()
            .max_w(px(704.0))
            .mx_auto()
            .gap(px(22.0))
            .child(self.render_preview_header(t, cx))
            .child(
                col()
                    .w_full()
                    .gap(px(10.0))
                    .child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(px(16.0))
                            .child(avatar_trigger)
                            .child(ident_stack),
                    )
                    .when_some(palette_picker, |el, picker| el.child(picker)),
            )
            .child(role_section)
            .child(desc_section)
            .child(resources_section)
            .child(footer)
    }

    fn render_bot_workbench_preview(&self, bot: &CreatedBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let summary_text: SharedString = if !bot.description.is_empty() {
            bot.description.clone().into()
        } else if !bot.role.is_empty() {
            bot.role.clone().into()
        } else {
            t.tr("Ready to chat · Local preview", "常驻就绪 · 本地预览")
                .into()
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
                            .child(secondary_btn(
                                t,
                                "bot-edit-btn",
                                t.tr("Edit Bot", "编辑 Bot"),
                                None,
                                cx,
                                |this, _, cx| {
                                    this.pages.bots.created = None;
                                    cx.notify();
                                },
                            ))
                            .child(secondary_btn(
                                t,
                                "bot-open-market",
                                t.tr("Channels", "渠道插件"),
                                Some("Store01Icon"),
                                cx,
                                |this, window, cx| {
                                    this.navigate(Page::Marketplace, window, cx);
                                },
                            )),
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
                            .child(summary_text),
                    )
                    .child(grants_row),
            )
            .child(composer_box)
    }
}
