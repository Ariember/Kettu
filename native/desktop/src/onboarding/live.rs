//! Lightweight, bilingual, keyboard-accessible real first-run onboarding for
//! `--live` sessions backed by real local host discovery and persisted
//! `onboarding.{done,step}` settings.
use gpui::{
    AnyElement, Context, ElementId, FontWeight, Hsla, SharedString, Window, div, prelude::*, px,
    relative,
};
use serde_json::json;

use crate::{
    Workbench,
    host::live::{Agent, Availability, mark},
    settings_live::LiveOnboardingStep,
    ui::{Theme, col, icon, row},
};

use super::{
    AgentKind, Onboarding, Step, back_button, brand_icon, card_shadow, fine_line, ghost_lg_button,
    language_select_trigger, outline_lg_button, primary_lg_button, render_agents_stage,
    render_fox_stage, render_no_agents_stage, render_split, steps_bar, title_h1,
    warning_notice_card,
};

fn live_agent_stage_kinds(agents: &[Agent]) -> Vec<AgentKind> {
    let mut kinds = Vec::new();
    for agent in agents {
        if matches!(
            agent.state,
            Availability::Missing | Availability::Unavailable
        ) {
            continue;
        }
        let base = agent.id.split('~').next().unwrap_or_default();
        let kind = match base {
            "claude-code" => Some(AgentKind::Claude),
            "codex" => Some(AgentKind::Codex),
            "opencode" => Some(AgentKind::OpenCode),
            "antigravity" => Some(AgentKind::Antigravity),
            "devin" => Some(AgentKind::Devin),
            "pi" => Some(AgentKind::Pi),
            "gemini" | "gemini-cli" => Some(AgentKind::Gemini),
            "copilot" | "github-copilot" => Some(AgentKind::Copilot),
            _ => None,
        };
        if let Some(kind) = kind
            && !kinds.contains(&kind)
        {
            kinds.push(kind);
        }
    }
    kinds
}

fn availability_badge(state: Availability, t: Theme) -> (&'static str, Hsla, Hsla) {
    match state {
        Availability::Available => (
            t.tr("Ready", "可用"),
            t.c("thread-done"),
            t.c("thread-done").opacity(0.12),
        ),
        Availability::Unchecked => (
            t.tr("Installed", "已安装"),
            t.c("shell-row"),
            t.c("bg-subtle"),
        ),
        Availability::AuthRequired => (
            t.tr("Sign-in required", "需要登录"),
            t.c("warning"),
            t.c("warning-tint"),
        ),
        Availability::Missing => (
            t.tr("Not installed", "未安装"),
            t.c("shell-muted"),
            t.c("bg-subtle"),
        ),
        Availability::Unavailable => (
            t.tr("Unavailable", "不可用"),
            t.c("shell-muted"),
            t.c("bg-subtle"),
        ),
    }
}

fn render_live_agent_row(agent: &Agent, idx: usize, t: Theme) -> AnyElement {
    let (status_label, fg, bg) = availability_badge(agent.state, t);
    let mark_name = mark(&agent.id);
    row()
        .id(ElementId::NamedInteger("kob-live-agent".into(), idx as u64))
        .gap(px(11.))
        .py(px(8.))
        .px(px(9.))
        .rounded(px(9.))
        .child(
            div()
                .size(px(30.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border(px(0.5))
                .border_color(t.c("border-default"))
                .child(icon(mark_name, 16.0, t.c("shell-ink"))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .truncate()
                .child(SharedString::from(agent.name.clone())),
        )
        .child(
            div()
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(bg)
                .text_size(px(11.5 * t.ui_scale()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(status_label),
        )
        .into_any_element()
}

fn migration_source_label(source: &str) -> &str {
    match source {
        "orca" => "Orca",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        other => other,
    }
}

fn join_tool_labels(sources: &[&str], zh: bool) -> String {
    let labels: Vec<&str> = sources.iter().map(|s| migration_source_label(s)).collect();
    let conjunction = if zh { " 与 " } else { " and " };
    match labels.as_slice() {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [a, b] => format!("{a}{conjunction}{b}"),
        [rest @ .., last] => format!("{}{conjunction}{last}", rest.join(", ")),
    }
}

fn can_show_onboarding_migration_strip(
    has_live: bool,
    services_ready: bool,
    remote_workspace: bool,
    settings_available: bool,
    dismissed: bool,
) -> bool {
    has_live && services_ready && !remote_workspace && settings_available && !dismissed
}

fn onboarding_migration_copy(sources: &[&str], t: Theme) -> Option<(String, &'static str)> {
    if sources.is_empty() {
        return None;
    }
    let tools = join_tool_labels(sources, t.zh);
    let title = if t.zh {
        format!("检测到本机装有 {tools}")
    } else {
        format!("{tools} detected on this computer")
    };
    let description = t.tr(
        "Bring projects, sessions and Bots read-only now or later in Settings › Storage.",
        "可现在或稍后在「设置 › 存储」里只读带入项目、历史会话与 Bot。",
    );
    Some((title, description))
}

impl Workbench {
    pub(crate) fn open_live_onboarding(
        &mut self,
        step: LiveOnboardingStep,
        cx: &mut Context<Self>,
    ) {
        let mapped = match step {
            LiveOnboardingStep::Welcome => Step::Welcome,
            LiveOnboardingStep::Agents => Step::Agents,
        };
        let system_zh = Theme::system(cx).zh;
        self.onboarding = Some(Onboarding::live_first_run(
            mapped,
            self.settings.language,
            system_zh,
        ));
        if mapped == Step::Welcome {
            self.ensure_onboarding_migration_detect(cx);
        }
        cx.notify();
    }

    pub(super) fn advance_live_onboarding_to_agents(&mut self, cx: &mut Context<Self>) {
        self.set_onboarding_step(Step::Agents, cx);
        self.save_live_onboarding_step(LiveOnboardingStep::Agents, cx);
        if self.live_settings.agents_overview.is_none()
            && self.live_settings.agents_overview_token.is_none()
        {
            self.refresh_live_agents_overview(cx);
        }
    }

    pub(super) fn back_live_onboarding_to_welcome(&mut self, cx: &mut Context<Self>) {
        self.set_onboarding_step(Step::Welcome, cx);
        self.save_live_onboarding_step(LiveOnboardingStep::Welcome, cx);
    }

    fn dismiss_live_onboarding_on_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.live_settings.onboarding.completed_locally = true;
        self.notice(
            self.theme.tr(
                "Closed setup without saving. It will reappear on next launch.",
                "已暂时关闭引导（未保存完成状态，下次启动将继续提示）。",
            ),
            cx,
        );
        self.finish_onboarding(window, cx);
    }

    fn render_live_error_block(&self, t: Theme, cx: &Context<Self>) -> Option<AnyElement> {
        let host_disconnected =
            self.host.is_none() || self.live.as_ref().is_some_and(|l| l.error.is_some());
        let settings_failed = self.live_settings.failed;
        let save_error = self.live_settings.onboarding.error.as_deref();
        if !host_disconnected && !settings_failed && save_error.is_none() {
            return None;
        }
        let (title, body) = if host_disconnected {
            (
                t.tr("Local service unavailable", "本机服务不可用"),
                t.tr(
                    "Reconnect to the local host before saving setup progress, or close setup to inspect the connection status.",
                    "请先重新连接本机服务再保存首启进度，或暂时关闭引导以查看连接状态。",
                ),
            )
        } else if settings_failed {
            (
                t.tr("Could not sync settings", "无法同步设置"),
                t.tr(
                    "Settings failed to load or save. Retry loading settings or close setup for this launch.",
                    "设置读取或保存失败，可以重试加载设置，或本次先关闭引导。",
                ),
            )
        } else {
            (
                t.tr("Could not save setup progress", "无法保存首启进度"),
                t.tr(
                    "Your profile was not updated yet. Retry saving or close setup for this launch.",
                    "配置尚未写入磁盘，可以重试保存，或本次先关闭引导。",
                ),
            )
        };
        let card = col()
            .child(warning_notice_card(title, body, t))
            .child(
                row()
                    .mt(px(10.))
                    .gap(px(8.))
                    .child(if host_disconnected {
                        outline_lg_button(
                            "kob-live-reconnect",
                            t.tr("Reconnect", "重新连接"),
                            Some("RefreshIcon"),
                            t,
                            cx.listener(|this, _, window, cx| {
                                this.connect_host(window, cx);
                            }),
                        )
                    } else if settings_failed {
                        outline_lg_button(
                            "kob-live-reload-settings",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.load_live_settings(cx);
                            }),
                        )
                    } else {
                        outline_lg_button(
                            "kob-live-retry-save",
                            t.tr("Retry save", "重试保存"),
                            Some("RefreshIcon"),
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.complete_live_onboarding(cx);
                            }),
                        )
                    })
                    .child(ghost_lg_button(
                        "kob-live-close-unpersisted",
                        t.tr("Close for now", "暂时关闭"),
                        t,
                        cx.listener(|this, _, window, cx| {
                            this.dismiss_live_onboarding_on_error(window, cx);
                        }),
                    )),
            )
            .into_any_element();
        Some(card)
    }

    fn open_migration_from_onboarding(
        &mut self,
        primary_source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || !self.page_available(crate::Page::Settings) {
            return;
        }
        self.live_settings.onboarding.completed_locally = true;
        self.finish_onboarding(window, cx);
        self.settings
            .open_section(crate::settings::SectionId::Storage);
        self.navigate(crate::Page::Settings, window, cx);
        self.open_migration(window, cx);
        self.live_migration.focus_source(primary_source);
    }

    fn render_onboarding_migration_strip(
        &self,
        t: Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !can_show_onboarding_migration_strip(
            self.live.is_some(),
            self.services_ready(),
            self.is_remote_workspace(),
            self.page_available(crate::Page::Settings),
            self.live_migration.onboarding_strip_dismissed,
        ) {
            return None;
        }
        let detected = self.live_migration.detected_workbenches();
        let primary_source = (*detected.first()?).to_owned();
        let (title, description) = onboarding_migration_copy(&detected, t)?;

        let primary_border = t.c("control-on").opacity(0.28);
        let primary_hover = t.c("control-on").opacity(if t.dark { 0.22 } else { 0.14 });

        let strip = col()
            .id("onboarding-migration-strip")
            .w_full()
            .mt(px(20.))
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .shadow(card_shadow(t))
            .child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .child(icon(
                                "ArrowDataTransferHorizontalIcon",
                                16.0,
                                t.c("shell-ink"),
                            )),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .line_height(px(19.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .line_height(px(17.))
                                    .text_color(t.c("shell-muted"))
                                    .child(description),
                            ),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        super::setup_action(
                            "onboarding-migration-dismiss",
                            t.tr("Not now", "暂不"),
                            t,
                        )
                        .h(px(28. * t.ui_scale()))
                        .px(px(10.))
                        .rounded(px(7.))
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_migration.dismiss_onboarding_strip();
                            cx.notify();
                        }))
                        .child(t.tr("Not now", "暂不")),
                    )
                    .child(
                        super::setup_action(
                            "onboarding-migration-start",
                            t.tr("Migrate…", "去迁移…"),
                            t,
                        )
                        .h(px(28. * t.ui_scale()))
                        .px(px(11.))
                        .rounded(px(7.))
                        .items_center()
                        .cursor_pointer()
                        .bg(t.c("control-on-tint"))
                        .border(px(0.5))
                        .border_color(primary_border)
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("control-on"))
                        .hover(move |s| s.bg(primary_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_migration_from_onboarding(primary_source.clone(), window, cx);
                        }))
                        .child(t.tr("Migrate…", "去迁移…")),
                    ),
            );

        Some(strip.into_any_element())
    }

    pub(super) fn render_live_welcome_step(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        if can_show_onboarding_migration_strip(
            self.live.is_some(),
            self.services_ready(),
            self.is_remote_workspace(),
            self.page_available(crate::Page::Settings),
            self.live_migration.onboarding_strip_dismissed,
        ) && self.live_migration.needs_onboarding_detect()
        {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    this.ensure_onboarding_migration_detect(cx);
                });
            });
        }
        let ob = self.onboarding.as_ref();
        let lang_mode = ob.map_or(self.settings.language, |o| o.lang_mode);
        let lang_open = ob.is_some_and(|o| o.lang_cursor.is_some());
        let sys_zh = ob.and_then(|o| o.system_zh).unwrap_or(t.zh);
        let saving = self.live_settings.onboarding.is_saving_complete();
        let migration_strip = self.render_onboarding_migration_strip(t, cx);
        let error_block = self.render_live_error_block(t, cx);

        let body = col()
            .child(div().mb(px(24.)).child(brand_icon(48.0, true, t)))
            .child(title_h1(
                32.0,
                t.tr("Welcome to Kettu", "欢迎使用 Kettu"),
                t,
            ))
            .child(
                div()
                    .max_w(px(390. * t.ui_scale()))
                    .mt(px(11.))
                    .text_size(px(14. * t.ui_scale()))
                    .line_height(relative(1.55))
                    .text_color(t.c("shell-row"))
                    .child(t.tr(
                        "Choose your interface language and review which local coding agents are ready on this computer.",
                        "选择界面语言，并查看这台电脑上已就绪的本机编码智能体状态。",
                    )),
            )
            .child(
                row()
                    .gap(px(8.))
                    .mt(px(26.))
                    .child(primary_lg_button(
                        "kob-welcome-start",
                        t.tr("Continue", "继续"),
                        Some("ArrowRight01Icon"),
                        !saving,
                        ob.and_then(|o| o.welcome_action.as_ref()),
                        t,
                        cx.listener(|this, _, _, cx| {
                            this.advance_live_onboarding_to_agents(cx);
                        }),
                    ))
                    .child(ghost_lg_button(
                        "kob-live-skip",
                        if saving {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Skip", "跳过")
                        },
                        t,
                        cx.listener(|this, _, _, cx| {
                            this.complete_live_onboarding(cx);
                        }),
                    )),
            )
            .child(fine_line(
                "SecurityCheckIcon",
                t.tr(
                    "Uses your local CLI sign-ins. No cloud account is required.",
                    "沿用本机命令行登录，无需云端账号。",
                ),
                t,
            ))
            .when_some(migration_strip, |el, strip| el.child(strip))
            .when_some(error_block, |el, card| el.child(card));

        let foot = div()
            .w(px(220. * t.ui_scale()))
            .max_w_full()
            .child(language_select_trigger(lang_mode, sys_zh, lang_open, t, cx));

        render_split(
            width,
            height,
            Some(steps_bar(1, 2, t)),
            body.into_any_element(),
            foot.into_any_element(),
            |geom| render_fox_stage(geom, t),
            self,
        )
    }

    pub(super) fn render_live_agents_step(
        &self,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let live = self.live.as_ref();
        let host_disconnected = self.host.is_none() || live.is_some_and(|l| l.error.is_some());
        let discovering = live.is_none_or(|l| l.agents.is_none() || l.discovering);
        let rechecking = self.live_settings.active_agent_action() == Some("check");
        let agents = live.map_or(&[][..], |l| l.agents());
        let env_error = self.live_settings.agents_extra.last_env_error.clone();
        let saving = self.live_settings.onboarding.is_saving_complete();
        let error_block = self.render_live_error_block(t, cx);

        let content = if host_disconnected {
            col()
                .child(title_h1(
                    32.0,
                    t.tr("Local agents on this computer", "这台电脑上的本机智能体"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(t.tr(
                            "Could not read local agents while the local host is disconnected.",
                            "本机服务未连接，暂时无法读取本机智能体状态。",
                        )),
                )
        } else if discovering {
            col()
                .child(title_h1(
                    32.0,
                    t.tr("Checking local agents…", "正在检测本机智能体…"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(t.tr(
                            "Asking the local host which coding agents are installed on this computer.",
                            "正在向本机服务查询这台电脑上已安装的编码智能体。",
                        )),
                )
        } else if agents.is_empty() {
            col()
                .child(title_h1(
                    32.0,
                    t.tr("No local agents detected yet", "暂未检测到本机智能体"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(t.tr(
                            "Install a supported coding CLI (such as Claude Code, Codex, OpenCode or Pi) in your terminal, then re-check here or configure agents later in Settings › Agents.",
                            "你可以在终端安装支持的编码 CLI（如 Claude Code、Codex、OpenCode 或 Pi），随后在此重新检测，或稍后在“设置 › 智能体”中配置。",
                        )),
                )
                .child(
                    row().mt(px(20.)).child(outline_lg_button(
                        "kob-live-redetect-empty",
                        if rechecking {
                            t.tr("Checking…", "检测中…")
                        } else {
                            t.tr("Re-check", "重新检测")
                        },
                        Some("RefreshIcon"),
                        t,
                        cx.listener(|this, _, _, cx| {
                            this.run_live_agent_action("check", json!({"action": "agentCheck"}), cx);
                        }),
                    )),
                )
        } else {
            let ready_count = agents
                .iter()
                .filter(|a| matches!(a.state, Availability::Available | Availability::Unchecked))
                .count();
            let summary: SharedString = if t.zh {
                format!(
                    "已发现 {} 个本机智能体（{} 个可用或已安装）。可随时在“设置 › 智能体”中调整。",
                    agents.len(),
                    ready_count
                )
                .into()
            } else {
                format!(
                    "Found {} local agents ({} ready or installed). You can manage them any time in Settings › Agents.",
                    agents.len(),
                    ready_count
                )
                .into()
            };
            col()
                .child(title_h1(
                    32.0,
                    t.tr("Local agents on this computer", "这台电脑上的本机智能体"),
                    t,
                ))
                .child(
                    div()
                        .max_w(px(390. * t.ui_scale()))
                        .mt(px(11.))
                        .text_size(px(14. * t.ui_scale()))
                        .line_height(relative(1.55))
                        .text_color(t.c("shell-row"))
                        .child(summary),
                )
                .child(
                    col()
                        .id("kob-live-agents-list")
                        .mt(px(20.))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .p(px(5.))
                        .rounded(px(13.))
                        .bg(t.c("bg-surface"))
                        .border(px(0.5))
                        .border_color(t.c("border-subtle"))
                        .shadow(card_shadow(t))
                        .children(
                            agents
                                .iter()
                                .enumerate()
                                .map(|(idx, agent)| render_live_agent_row(agent, idx, t)),
                        ),
                )
                .child(row().mt(px(12.)).gap(px(8.)).child(outline_lg_button(
                    "kob-live-redetect",
                    if rechecking {
                        t.tr("Checking…", "检测中…")
                    } else {
                        t.tr("Re-check", "重新检测")
                    },
                    Some("RefreshIcon"),
                    t,
                    cx.listener(|this, _, _, cx| {
                        this.run_live_agent_action("check", json!({"action": "agentCheck"}), cx);
                    }),
                )))
        };

        let body = content
            .when_some(env_error, |el, msg| {
                el.child(
                    div()
                        .mt(px(12.))
                        .py(px(10.))
                        .px(px(12.))
                        .rounded(px(10.))
                        .bg(t.c("warning-tint"))
                        .border(px(0.5))
                        .border_color(t.c("warning").opacity(0.3))
                        .text_size(px(12.5 * t.ui_scale()))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(msg)),
                )
            })
            .when_some(error_block, |el, card| el.child(card));

        let foot = row()
            .w_full()
            .gap(px(8.))
            .child(back_button(
                "kob-agents-back",
                t,
                cx.listener(|this, _, _, cx| {
                    this.back_live_onboarding_to_welcome(cx);
                }),
            ))
            .child(div().flex_1())
            .child(ghost_lg_button(
                "kob-agents-skip",
                t.tr("Skip", "跳过"),
                t,
                cx.listener(|this, _, _, cx| {
                    this.complete_live_onboarding(cx);
                }),
            ))
            .child(primary_lg_button(
                "kob-agents-finish",
                if saving {
                    t.tr("Saving…", "保存中…")
                } else {
                    t.tr("Start using Kettu", "开始使用 Kettu")
                },
                Some("ArrowRight01Icon"),
                !saving,
                None,
                t,
                cx.listener(|this, _, _, cx| {
                    this.complete_live_onboarding(cx);
                }),
            ));

        let stage_kinds = live_agent_stage_kinds(agents);
        render_split(
            width,
            height,
            Some(steps_bar(2, 2, t)),
            body.into_any_element(),
            foot.into_any_element(),
            move |geom| {
                if stage_kinds.is_empty() {
                    render_no_agents_stage(geom, t)
                } else {
                    render_agents_stage(geom, &stage_kinds, t)
                }
            },
            self,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::LanguagePref;

    fn agent(id: &str, state: Availability) -> Agent {
        Agent {
            id: id.to_owned(),
            name: id.to_owned(),
            state,
            models: Vec::new(),
            custom_model_start: None,
            modes: Vec::new(),
            model: None,
            mode: None,
        }
    }

    #[test]
    fn live_agent_stage_kinds_maps_known_and_filters_missing() {
        let agents = vec![
            agent("claude-code~work", Availability::Available),
            agent("codex", Availability::Unchecked),
            agent("opencode", Availability::AuthRequired),
            agent("pi", Availability::Missing),
            agent("antigravity", Availability::Unavailable),
            agent("codex~personal", Availability::Available),
            agent("custom-acp", Availability::Available),
        ];
        assert_eq!(
            live_agent_stage_kinds(&agents),
            vec![AgentKind::Claude, AgentKind::Codex, AgentKind::OpenCode]
        );
    }

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn availability_badge_covers_all_states_in_both_languages() {
        let en = test_theme(false);
        let zh = test_theme(true);
        for state in [
            Availability::Available,
            Availability::Unchecked,
            Availability::AuthRequired,
            Availability::Missing,
            Availability::Unavailable,
        ] {
            let (en_label, _, _) = availability_badge(state, en);
            let (zh_label, _, _) = availability_badge(state, zh);
            assert!(!en_label.is_empty());
            assert!(!zh_label.is_empty());
            assert_ne!(en_label, zh_label);
        }
    }

    #[test]
    fn onboarding_live_first_run_initializes_requested_step() {
        let ob = Onboarding::live_first_run(Step::Agents, LanguagePref::Chinese, true);
        assert!(ob.is_live_first_run());
        assert_eq!(ob.step, Step::Agents);
        assert_eq!(ob.lang_mode, LanguagePref::Chinese);
        assert_eq!(ob.system_zh, Some(true));
        assert!(!Onboarding::default().is_live_first_run());
    }

    #[test]
    fn join_tool_labels_matches_upstream_en_and_zh() {
        assert_eq!(join_tool_labels(&[], false), "");
        assert_eq!(join_tool_labels(&["orca"], false), "Orca");
        assert_eq!(join_tool_labels(&["orca", "t3"], false), "Orca and T3 Code");
        assert_eq!(
            join_tool_labels(&["orca", "t3", "paseo"], false),
            "Orca, T3 Code and Paseo"
        );
        assert_eq!(join_tool_labels(&["orca", "t3"], true), "Orca 与 T3 Code");
        assert_eq!(
            join_tool_labels(&["orca", "t3", "paseo"], true),
            "Orca, T3 Code 与 Paseo"
        );
    }

    #[test]
    fn onboarding_migration_strip_gating_and_copy() {
        assert!(can_show_onboarding_migration_strip(
            true, true, false, true, false
        ));
        assert!(!can_show_onboarding_migration_strip(
            false, true, false, true, false
        ));
        assert!(!can_show_onboarding_migration_strip(
            true, false, false, true, false
        ));
        assert!(!can_show_onboarding_migration_strip(
            true, true, true, true, false
        ));
        assert!(!can_show_onboarding_migration_strip(
            true, true, false, false, false
        ));
        assert!(!can_show_onboarding_migration_strip(
            true, true, false, true, true
        ));

        assert!(onboarding_migration_copy(&[], test_theme(false)).is_none());
        let (en_title, en_desc) =
            onboarding_migration_copy(&["orca", "t3"], test_theme(false)).expect("en copy");
        let (zh_title, zh_desc) =
            onboarding_migration_copy(&["orca", "t3"], test_theme(true)).expect("zh copy");
        assert!(en_title.contains("Orca and T3 Code"));
        assert!(zh_title.contains("Orca 与 T3 Code"));
        assert_ne!(en_desc, zh_desc);
    }
}
