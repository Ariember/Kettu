//! Compact GPUI settings views for live `Harnesses`, `Permissions`, `Storage`,
//! and `Artifacts` backed by `admin_live::State` and existing workbench services.
use gpui::{
    AnyElement, BoxShadow, Context, Div, ElementId, FontWeight, Hsla, Role, SharedString, Stateful,
    Window, div, prelude::*, px,
};

use super::{
    ArtifactCapability, ArtifactConsent, ConfirmTarget, ConsentStatus, ProjectConsent,
    format_relative_ms, safe_error_message,
};
use crate::{
    Page, Workbench,
    host::live::Availability,
    settings::{SectionId, SubPage},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy)]
pub(super) enum PillTone {
    Neutral,
    Accent,
    Success,
    Warning,
}

#[derive(Clone, Copy)]
struct RowCtx {
    t: Theme,
    narrow: bool,
    busy: bool,
    revision: u64,
}

fn safe_project_label(raw: &str, t: Theme) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return t.tr("No project", "无项目").to_owned();
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        trimmed
            .split(['/', '\\'])
            .rfind(|part| !part.is_empty())
            .unwrap_or(trimmed)
            .to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn harness_icon(id: &str) -> &'static str {
    match id {
        "claude-code" => "ClaudeMark",
        "codex" => "CodexMark",
        "opencode" => "OpenCodeMark",
        "antigravity" => "AntigravityMark",
        _ => "PackageIcon",
    }
}

fn harness_display_name(id: &str) -> &str {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "cline" => "Cline",
        "gemini" => "Gemini CLI",
        "antigravity" => "Antigravity",
        "deepseek" => "DeepSeek",
        "cursor" => "Cursor",
        "copilot" => "Copilot",
        "qwen" => "Qwen",
        _ => id,
    }
}

fn css_shadow(y: f32, blur: f32, color: Hsla) -> BoxShadow {
    BoxShadow::new(px(0.), px(y), color).blur_radius(px(blur / 2.))
}

fn card_shadows(t: Theme) -> Vec<BoxShadow> {
    let ink = t.c("canvas-ink");
    let mut shadows = vec![css_shadow(0., 0., t.c("border-subtle")).spread_radius(px(0.5))];
    if !t.dark {
        shadows.push(css_shadow(1., 1., ink.opacity(0.1)).spread_radius(px(-1.)));
    }
    shadows.push(css_shadow(
        1.,
        2.,
        ink.opacity(if t.dark { 0.4 } else { 0.05 }),
    ));
    shadows
}

fn page_header(t: Theme, title: &str, subtitle: &str) -> Div {
    col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(24.))
                .line_height(px(32.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("shell-text"))
                .child(SharedString::from(subtitle.to_owned())),
        )
}

pub(super) fn group_head(
    t: Theme,
    first: bool,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
) -> Div {
    row()
        .mt(px(if first { 24. } else { 30. }))
        .justify_between()
        .gap(px(12.))
        .child(
            row()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(t.ui + 1.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(label.to_owned())),
                )
                .when_some(count, |el, n| {
                    el.child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-faint"))
                            .child(format!("· {n}")),
                    )
                }),
        )
        .when_some(right, |el, action| el.child(action))
}

pub(super) fn card(t: Theme, first_without_group: bool) -> Div {
    col()
        .mt(px(if first_without_group { 20. } else { 10. }))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .shadow(card_shadows(t))
        .overflow_hidden()
}

fn button_base(t: Theme, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
}

pub(super) fn secondary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    glyph: Option<&'static str>,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if disabled {
            t.c("shell-faint")
        } else {
            t.c("shell-ink")
        })
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
        .when_some(glyph, |el, ic| el.child(icon(ic, 14., t.c("shell-muted"))))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn ghost_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button_base(t, id, label)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn danger_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    filled: bool,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let bg = if filled {
        t.c("danger")
    } else {
        t.c("danger-tint")
    };
    let fg = if filled {
        t.c("on-fill")
    } else {
        t.c("danger")
    };
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(if filled {
            t.c("danger")
        } else {
            t.c("danger-border")
        })
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |el| el.opacity(0.55))
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn status_pill(t: Theme, tone: PillTone, label: &str) -> Div {
    let (bg, fg) = match tone {
        PillTone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        PillTone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        PillTone::Success => (t.c("success-tint"), t.c("success")),
        PillTone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
    };
    row()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(t.ui - 1.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

fn switch_btn(
    t: Theme,
    id: impl Into<ElementId>,
    on: bool,
    cx: &mut Context<Workbench>,
    on_toggle: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Switch)
        .aria_toggled(on.into())
        .w(px(44.))
        .h(px(32.))
        .m(px(-6.))
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border(px(2.)).border_color(t.c("focus-ring-color")))
        .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
        .child(
            row()
                .w(px(32.))
                .h(px(20.))
                .rounded(px(6.))
                .bg(if on {
                    t.c("shell-switch-on")
                } else {
                    t.c("shell-toggle-off")
                })
                .px(px(2.))
                .when(on, |el| el.justify_end())
                .child(div().size(px(16.)).rounded(px(4.5)).bg(t.c("switch-thumb"))),
        )
}

pub(super) fn setting_row(
    t: Theme,
    narrow: bool,
    first: bool,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> Div {
    let label = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .when_some(desc, |el, d| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(d.to_owned())),
            )
        });
    let container = if narrow {
        col()
            .py(px(12.))
            .px(px(14.))
            .gap(px(10.))
            .child(label.w_full())
            .child(row().flex_wrap().gap(px(8.)).child(control))
    } else {
        row()
            .min_h(px(56.))
            .py(px(10.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(20.))
            .justify_between()
            .child(label)
            .child(div().flex_shrink_0().child(control))
    };
    container.when(!first, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

pub(super) fn state_card(
    t: Theme,
    glyph: &'static str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> Div {
    col()
        .mt(px(10.))
        .py(px(20.))
        .px(px(18.))
        .items_center()
        .gap(px(8.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w(px(32.))
                .h(px(32.))
                .justify_center()
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 16., t.c("shell-muted"))),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .max_w(px(440.))
                .text_center()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(detail.to_owned())),
        )
        .when_some(action, |el, act| el.child(div().mt(px(4.)).child(act)))
}

pub(super) fn banner(
    t: Theme,
    narrow: bool,
    is_error: bool,
    title: &str,
    detail: Option<&str>,
    actions: Div,
) -> Div {
    let (bg, border, fg, glyph) = if is_error {
        (
            t.c("danger-tint"),
            t.c("danger-border"),
            t.c("danger"),
            "AlertCircleIcon",
        )
    } else {
        (
            t.c("success-tint"),
            t.c("border-subtle"),
            t.c("success"),
            "CheckmarkCircle02Icon",
        )
    };
    let body = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).child(icon(glyph, 15., fg)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(SharedString::from(title.to_owned())),
                )
                .when_some(detail, |el, text| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(text.to_owned())),
                    )
                }),
        );
    let container = if narrow {
        col().gap(px(8.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };
    container
        .mt(px(10.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
}

fn host_capability_note(t: Theme, message: &str) -> Div {
    row()
        .mt(px(10.))
        .px(px(14.))
        .py(px(10.))
        .gap(px(8.))
        .items_start()
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .pt(px(1.))
                .child(icon("InformationCircleIcon", 15., t.c("shell-muted"))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(message.to_owned())),
        )
}

pub(super) fn render_unavailable(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let action = this
        .live
        .as_ref()
        .is_some_and(|live| live.error.is_some())
        .then(|| {
            secondary_btn(
                t,
                "live-admin-retry-host",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                false,
                cx,
                |this, window, cx| this.retry_live(this.active, window, cx),
            )
            .into_any_element()
        });
    state_card(
        t,
        "Settings01Icon",
        t.tr("Local service unavailable", "本机服务不可用"),
        t.tr(
            "Connect to the local Kettu service to view these settings.",
            "连接本机 Kettu 服务后即可查看这些设置。",
        ),
        action,
    )
}

pub(super) fn render_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    if !this.services_ready() {
        return render_unavailable(this, cx);
    }
    match this.settings.section {
        SectionId::Harnesses => render_harnesses(this, cx),
        SectionId::Permissions => render_permissions(this, cx),
        SectionId::Storage => render_storage(this, cx),
        SectionId::Artifacts => render_artifacts(this, cx),
        _ => render_unavailable(this, cx),
    }
}

fn render_harnesses(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.harnesses;
    let busy = branch.is_busy();
    let live = this.live.as_ref().unwrap();

    let header_actions = row()
        .gap(px(6.))
        .child(secondary_btn(
            t,
            "live-admin-open-agents",
            t.tr("Agents", "智能体设置"),
            Some("ArrowRight01Icon"),
            false,
            cx,
            |this, _, cx| {
                this.settings.open_section(SectionId::Agents);
                cx.notify();
            },
        ))
        .child(secondary_btn(
            t,
            "live-admin-refresh-harnesses",
            if busy {
                t.tr("Checking…", "检测中…")
            } else {
                t.tr("Refresh", "刷新")
            },
            Some("RefreshIcon"),
            busy,
            cx,
            |this, _, cx| this.refresh_admin_harnesses(cx),
        ));

    let programs_body: AnyElement = match (&branch.data, &branch.error) {
        (None, Some(code)) => state_card(
            t,
            "AlertCircleIcon",
            t.tr(
                "Could not detect installed programs",
                "未能检测本机已安装程序",
            ),
            safe_error_message(code, t),
            Some(
                secondary_btn(
                    t,
                    "live-admin-retry-harnesses",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_harnesses(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (None, None) => state_card(
            t,
            "PackageIcon",
            t.tr("Detecting harnesses…", "正在检测运行环境…"),
            t.tr(
                "Checking installed agent CLI programs on this computer.",
                "正在查询本机已安装的智能体 CLI 程序。",
            ),
            None,
        )
        .into_any_element(),
        (Some(programs), _) if programs.is_empty() => state_card(
            t,
            "PackageIcon",
            t.tr("No user CLI programs detected", "未检测到本机 CLI 程序"),
            t.tr(
                "Open Agents to check installed CLIs, sign-in status, or reload PATH.",
                "可前往「智能体」查看已安装程序、登录状态或重新加载环境变量。",
            ),
            Some(
                secondary_btn(
                    t,
                    "live-admin-empty-open-agents",
                    t.tr("Open Agents", "前往智能体设置"),
                    Some("ArrowRight01Icon"),
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Agents);
                        cx.notify();
                    },
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (Some(programs), _) => {
            let mut list = card(t, false);
            for (idx, program) in programs.iter().enumerate() {
                let agent_badge = live
                    .agents()
                    .iter()
                    .find(|a| a.id == *program || a.id.split('~').next() == Some(program.as_str()))
                    .map(|a| match a.state {
                        Availability::Available => (PillTone::Success, t.tr("Ready", "可用")),
                        Availability::AuthRequired => {
                            (PillTone::Warning, t.tr("Sign-in required", "需登录"))
                        }
                        Availability::Unchecked => (PillTone::Neutral, t.tr("Detected", "已检测")),
                        Availability::Unavailable => {
                            (PillTone::Warning, t.tr("Unavailable", "不可用"))
                        }
                        Availability::Missing => (PillTone::Neutral, t.tr("Detected", "已检测")),
                    })
                    .unwrap_or((PillTone::Success, t.tr("Detected", "已检测")));
                list = list.child(
                    row()
                        .id(("live-admin-harness", idx))
                        .min_h(px(48.))
                        .px(px(16.))
                        .py(px(8.))
                        .gap(px(10.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(icon(harness_icon(program), 17., t.c("shell-ink")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(SharedString::from(
                                            harness_display_name(program).to_owned(),
                                        )),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(SharedString::from(program.clone())),
                                ),
                        )
                        .child(status_pill(t, agent_badge.0, agent_badge.1)),
                );
            }
            list.into_any_element()
        }
    };

    let available_projects: Vec<_> = live.projects.iter().filter(|p| !p.missing).collect();
    let project_card: AnyElement = if available_projects.is_empty() {
        state_card(
            t,
            "Folder01Icon",
            t.tr("No available projects", "暂无可用项目"),
            t.tr(
                "Add a project folder from the sidebar to run harnesses against a workspace.",
                "在侧边栏添加项目目录后，即可在项目中运行这些运行环境。",
            ),
            None,
        )
        .into_any_element()
    } else {
        let mut pc = card(t, false);
        let max_shown = 8;
        for (idx, project) in available_projects.iter().take(max_shown).enumerate() {
            pc = pc.child(
                row()
                    .id(("live-admin-project", idx))
                    .min_h(px(44.))
                    .px(px(16.))
                    .py(px(8.))
                    .gap(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(icon("Folder01Icon", 15., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(project.name.clone())),
                    )
                    .when(project.git, |el| {
                        el.child(status_pill(t, PillTone::Neutral, "Git"))
                    }),
            );
        }
        if available_projects.len() > max_shown {
            let extra = available_projects.len() - max_shown;
            pc = pc.child(
                div()
                    .px(px(16.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-faint"))
                    .child(if t.zh {
                        format!("另外还有 {extra} 个可用项目")
                    } else {
                        format!("+{extra} more available projects")
                    }),
            );
        }
        pc.into_any_element()
    };

    let agents_ready = live
        .agents()
        .iter()
        .filter(|a| matches!(a.state, Availability::Available))
        .count();
    let agents_total = live.agents().len();
    let agents_summary = if live.agents.is_none() || live.discovering {
        t.tr("Discovering configured agents…", "正在探测已配置智能体…")
            .to_owned()
    } else if t.zh {
        format!("{agents_ready} / {agents_total} 个智能体就绪")
    } else {
        format!("{agents_ready} of {agents_total} agents ready")
    };

    col()
        .child(page_header(
            t,
            t.tr("Harnesses", "Harness"),
            t.tr(
                "Detected local CLI programs and workspaces available to your agents.",
                "本机已检测到的智能体 CLI 运行环境与可用项目。",
            ),
        ))
        .child(group_head(
            t,
            true,
            t.tr("Detected programs", "已检测程序"),
            branch.data.as_ref().map(Vec::len),
            Some(header_actions.into_any_element()),
        ))
        .when_some(
            branch.data.as_ref().and(branch.error.as_deref()),
            |el, code| {
                el.child(banner(
                    t,
                    narrow,
                    true,
                    t.tr("Refresh failed", "刷新失败"),
                    Some(safe_error_message(code, t)),
                    row().child(secondary_btn(
                        t,
                        "live-admin-retry-harnesses-banner",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        busy,
                        cx,
                        |this, _, cx| this.refresh_admin_harnesses(cx),
                    )),
                ))
            },
        )
        .child(programs_body)
        .child(group_head(
            t,
            false,
            t.tr("Available projects", "可用项目"),
            Some(available_projects.len()),
            None,
        ))
        .child(project_card)
        .child(card(t, false).child(setting_row(
            t,
            narrow,
            true,
            t.tr("Agent configuration & environment", "智能体配置与环境重载"),
            Some(&agents_summary),
            secondary_btn(
                t,
                "live-admin-manage-agents",
                t.tr("Open Agents", "打开智能体设置"),
                Some("ArrowRight01Icon"),
                false,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Agents);
                    cx.notify();
                },
            ),
        )))
        .child(host_capability_note(
            t,
            t.tr(
                "Installing, uninstalling, or overriding CLI paths is not supported here. Reload PATH or re-check CLIs in Agents.",
                "本页不安装、卸载或覆盖 CLI 路径；如需重载环境变量或重新检测，请前往「智能体」。",
            ),
        ))
}

fn render_permissions(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;

    col()
        .child(page_header(
            t,
            t.tr("Permissions", "权限"),
            t.tr(
                "Guardrails and recorded project or artifact authorizations on this computer.",
                "本机安全护栏，以及已记录的项目配置与产物页面授权。",
            ),
        ))
        .child(card(t, true).child(setting_row(
            t,
            narrow,
            true,
            t.tr("Strict permissions", "收紧权限"),
            Some(t.tr(
                "Ask for confirmation before agents create Bots, access new projects, open new sites, change settings, or use terminals and routines.",
                "开启后，智能体创建 Bot、访问未授权项目、打开新网址、修改设置或使用终端与定时任务前都会先请求确认。",
            )),
            switch_btn(
                t,
                "live-admin-strict-permissions",
                this.settings.strict_command_guard,
                cx,
                |this, _, cx| {
                    this.settings.strict_command_guard = !this.settings.strict_command_guard;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        )))
        .child(render_project_consents_section(this, cx))
        .child(render_artifact_consents_section(this, false, 0, cx))
        .child(group_head(
            t,
            false,
            t.tr("Other permissions", "其他权限"),
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            narrow,
            true,
            t.tr("Devices & SSH access", "设备与 SSH 访问授权"),
            Some(t.tr(
                "Manage allowed simulators, phones, SSH leases, and active port forwards.",
                "管理始终允许的模拟器、真机、SSH 租约与本地端口转发。",
            )),
            secondary_btn(
                t,
                "live-admin-open-remote",
                t.tr("Open Remote", "前往远程控制"),
                Some("ArrowRight01Icon"),
                false,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Remote);
                    cx.notify();
                },
            ),
        )))
        .child(host_capability_note(
            t,
            t.tr(
                "System permissions, Computer use app lists, and allowed browser sites cannot be managed here yet. This page only revokes or resets grants; new permissions are requested in sessions.",
                "暂不支持在此管理系统权限、Computer use 应用白名单与浏览器常驻站点。本页仅用于查看、撤销或重置，新增授权请在会话提示中确认。",
            ),
        ))
}

fn render_project_consents_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.project_consents;
    let busy = branch.is_busy();
    let rev = branch.revision;

    let mut section = col().child(group_head(
        t,
        false,
        t.tr("Project folders", "项目目录配置授权"),
        branch.data.as_ref().map(Vec::len),
        Some(
            secondary_btn(
                t,
                "live-admin-refresh-project-consents",
                if busy && branch.mutating_id().is_none() {
                    t.tr("Refreshing…", "刷新中…")
                } else {
                    t.tr("Refresh", "刷新")
                },
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.refresh_admin_project_consents(cx),
            )
            .into_any_element(),
        ),
    ));

    if let Some(name) = branch.notice.as_deref() {
        let msg = if t.zh {
            format!("已重置「{name}」的项目配置授权，下次进入会话时将重新询问。")
        } else {
            format!("Reset project config permissions for {name}. Kettu will ask again next time.")
        };
        section = section.child(banner(
            t,
            narrow,
            false,
            &msg,
            None,
            row().child(ghost_btn(
                t,
                "live-admin-dismiss-pc-notice",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| {
                    this.live_admin.project_consents.notice = None;
                    cx.notify();
                },
            )),
        ));
    }

    if let Some(code) = branch.action_error.as_deref() {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr(
                "Could not update project permissions",
                "更新项目配置授权失败",
            ),
            Some(safe_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "live-admin-dismiss-pc-err",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.project_consents.action_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    "live-admin-refresh-pc-err",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_project_consents(cx),
                )),
        ));
    }

    let body: AnyElement = match (&branch.data, &branch.load_error) {
        (None, Some(code)) => state_card(
            t,
            "AlertCircleIcon",
            t.tr(
                "Could not load project config permissions",
                "未能读取项目配置授权",
            ),
            safe_error_message(code, t),
            Some(
                secondary_btn(
                    t,
                    "live-admin-retry-pc",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_project_consents(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (None, None) => state_card(
            t,
            "Shield01Icon",
            t.tr("Loading project permissions…", "正在读取项目配置授权…"),
            t.tr(
                "Reading recorded project settings, hooks, and MCP authorizations.",
                "正在从本机服务获取项目配置、Hook 与 MCP 授权记录。",
            ),
            None,
        )
        .into_any_element(),
        (Some(items), _) if items.is_empty() => state_card(
            t,
            "Shield01Icon",
            t.tr("No project config permissions", "暂无项目配置授权记录"),
            t.tr(
                "Folders whose project settings, hooks, or MCP servers you allowed or skipped appear here.",
                "你在会话中允许或跳过项目配置、Hook 或 MCP 服务器后，对应目录摘要会显示在这里。",
            ),
            None,
        )
        .into_any_element(),
        (Some(items), _) => {
            let mut list = card(t, false);
            let ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: rev,
            };
            for (idx, item) in items.iter().enumerate() {
                list = list.child(render_project_consent_row(
                    ctx,
                    idx,
                    item,
                    branch.confirm.as_ref(),
                    branch.mutating_id(),
                    cx,
                ));
            }
            list.into_any_element()
        }
    };

    section.child(body)
}

fn render_project_consent_row(
    ctx: RowCtx,
    idx: usize,
    item: &ProjectConsent,
    confirm: Option<&ConfirmTarget>,
    mutating_id: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let confirming = confirm.is_some_and(|c| c.id == item.id && c.revision == revision);
    let this_mutating = mutating_id == Some(item.id.as_str());
    let (tone, status_label) = match item.status {
        ConsentStatus::Allowed => (PillTone::Success, t.tr("Allowed", "已允许")),
        ConsentStatus::Skipped => (PillTone::Warning, t.tr("Skipped", "已跳过")),
        ConsentStatus::Mixed => (PillTone::Warning, t.tr("Mixed", "部分允许")),
    };

    let mut summary_parts = vec![item.folder_hint.clone()];
    if item.has_mcp {
        summary_parts.push("MCP".to_owned());
    }
    if !item.harnesses.is_empty() {
        let names = item
            .harnesses
            .iter()
            .take(3)
            .map(|h| harness_display_name(h))
            .collect::<Vec<_>>()
            .join(", ");
        summary_parts.push(names);
    }
    if t.zh {
        summary_parts.push(format!(
            "允许 {} · 跳过 {}",
            item.allowed_count, item.skipped_count
        ));
    } else {
        summary_parts.push(format!(
            "{} allowed · {} skipped",
            item.allowed_count, item.skipped_count
        ));
    }
    let summary = summary_parts.join(" · ");

    let id_for_ask = item.id.clone();
    let label_for_ask = item.name.clone();
    let confirm_target = ConfirmTarget {
        id: item.id.clone(),
        label: item.name.clone(),
        revision,
    };

    let mut controls = row()
        .flex_wrap()
        .gap(px(6.))
        .child(status_pill(t, tone, status_label))
        .when(item.all, |el| {
            el.child(status_pill(t, PillTone::Accent, t.tr("Always", "始终")))
        });

    if confirming {
        controls = controls
            .child(ghost_btn(
                t,
                ("live-admin-pc-cancel", idx),
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.live_admin.project_consents.confirm = None;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                ("live-admin-pc-confirm", idx),
                t.tr("Confirm reset", "确认重置"),
                true,
                busy,
                cx,
                move |this, _, cx| this.confirm_project_reset(confirm_target.clone(), cx),
            ));
    } else {
        controls = controls.child(danger_btn(
            t,
            ("live-admin-pc-reset", idx),
            if this_mutating {
                t.tr("Resetting…", "重置中…")
            } else {
                t.tr("Reset", "重置")
            },
            false,
            busy,
            cx,
            move |this, _, cx| {
                this.request_confirm_project_reset(
                    id_for_ask.clone(),
                    label_for_ask.clone(),
                    revision,
                    cx,
                );
            },
        ));
    }

    let info = row()
        .flex_1()
        .min_w_0()
        .gap(px(10.))
        .child(icon("Folder01Icon", 16., t.c("shell-muted")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(item.name.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(summary)),
                ),
        );

    let line = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(info.w_full())
            .child(controls)
    } else {
        row()
            .min_h(px(56.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info)
            .child(controls.flex_shrink_0())
    };
    line.when(idx > 0, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

fn render_artifact_consents_section(
    this: &Workbench,
    first: bool,
    scope: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.artifact_consents;
    let busy = branch.is_busy();
    let rev = branch.revision;

    let mut section = col().child(group_head(
        t,
        first,
        t.tr("Artifact page permissions", "产物页面权限"),
        branch.data.as_ref().map(Vec::len),
        Some(
            secondary_btn(
                t,
                ("live-admin-refresh-ac", scope),
                if busy && branch.mutating_id().is_none() {
                    t.tr("Refreshing…", "刷新中…")
                } else {
                    t.tr("Refresh", "刷新")
                },
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.refresh_admin_artifact_consents(cx),
            )
            .into_any_element(),
        ),
    ));

    if let Some(title) = branch.notice.as_deref() {
        let msg = if t.zh {
            format!("已撤销产物「{title}」的页面权限。")
        } else {
            format!("Revoked page permissions for {title}.")
        };
        section = section.child(banner(
            t,
            narrow,
            false,
            &msg,
            None,
            row().child(ghost_btn(
                t,
                ("live-admin-dismiss-ac-notice", scope),
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| {
                    this.live_admin.artifact_consents.notice = None;
                    cx.notify();
                },
            )),
        ));
    }

    if let Some(code) = branch.action_error.as_deref() {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr("Could not revoke artifact permissions", "撤销产物权限失败"),
            Some(safe_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    ("live-admin-dismiss-ac-err", scope),
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.artifact_consents.action_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    ("live-admin-refresh-ac-err", scope),
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_artifact_consents(cx),
                )),
        ));
    }

    let body: AnyElement = match (&branch.data, &branch.load_error) {
        (None, Some(code)) => state_card(
            t,
            "AlertCircleIcon",
            t.tr(
                "Could not load artifact permissions",
                "未能读取产物页面权限",
            ),
            safe_error_message(code, t),
            Some(
                secondary_btn(
                    t,
                    ("live-admin-retry-ac", scope),
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_artifact_consents(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (None, None) => state_card(
            t,
            "StackStarIcon",
            t.tr("Loading artifact permissions…", "正在读取产物页面权限…"),
            t.tr(
                "Checking artifacts granted access to project files or your agent.",
                "正在查询已获准读取项目文件或向智能体提问的产物。",
            ),
            None,
        )
        .into_any_element(),
        (Some(items), _) if items.is_empty() => state_card(
            t,
            "StackStarIcon",
            t.tr("No artifact page permissions", "暂无产物页面权限"),
            t.tr(
                "Artifacts you allow to read project files or ask your agent appear here.",
                "当你允许产物页面读取项目文件或向智能体提问后，会列在这里。",
            ),
            None,
        )
        .into_any_element(),
        (Some(items), _) => {
            let mut list = card(t, false);
            let ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: rev,
            };
            for (idx, item) in items.iter().enumerate() {
                list = list.child(render_artifact_consent_row(
                    ctx,
                    scope,
                    idx,
                    item,
                    branch.confirm.as_ref(),
                    branch.mutating_id(),
                    cx,
                ));
            }
            list.into_any_element()
        }
    };

    section.child(body)
}

fn render_artifact_consent_row(
    ctx: RowCtx,
    scope: usize,
    idx: usize,
    item: &ArtifactConsent,
    confirm: Option<&ConfirmTarget>,
    mutating_id: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let confirming = confirm.is_some_and(|c| c.id == item.id && c.revision == revision);
    let this_mutating = mutating_id == Some(item.id.as_str());

    let mut controls = row().flex_wrap().gap(px(6.));
    for cap in &item.capabilities {
        let label = match cap {
            ArtifactCapability::Files => t.tr("Project files", "读取项目文件").to_owned(),
            ArtifactCapability::Sample => match item.agent.as_deref() {
                Some(agent) if t.zh => format!("询问 {agent}"),
                Some(agent) => format!("Ask {agent}"),
                None => t.tr("Ask agent", "向智能体提问").to_owned(),
            },
        };
        controls = controls.child(status_pill(t, PillTone::Neutral, &label));
    }

    let id_for_ask = item.id.clone();
    let label_for_ask = item.title.clone();
    let confirm_target = ConfirmTarget {
        id: item.id.clone(),
        label: item.title.clone(),
        revision,
    };
    let cancel_key = if scope == 0 {
        "live-admin-ac-cancel-perm"
    } else {
        "live-admin-ac-cancel-art"
    };
    let confirm_key = if scope == 0 {
        "live-admin-ac-confirm-perm"
    } else {
        "live-admin-ac-confirm-art"
    };
    let revoke_key = if scope == 0 {
        "live-admin-ac-revoke-perm"
    } else {
        "live-admin-ac-revoke-art"
    };

    if confirming {
        controls = controls
            .child(ghost_btn(
                t,
                (cancel_key, idx),
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.live_admin.artifact_consents.confirm = None;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                (confirm_key, idx),
                t.tr("Confirm revoke", "确认撤销"),
                true,
                busy,
                cx,
                move |this, _, cx| this.confirm_artifact_revoke(confirm_target.clone(), cx),
            ));
    } else {
        controls = controls.child(danger_btn(
            t,
            (revoke_key, idx),
            if this_mutating {
                t.tr("Revoking…", "撤销中…")
            } else {
                t.tr("Revoke", "撤销")
            },
            false,
            busy,
            cx,
            move |this, _, cx| {
                this.request_confirm_artifact_revoke(
                    id_for_ask.clone(),
                    label_for_ask.clone(),
                    revision,
                    cx,
                );
            },
        ));
    }

    let info = row()
        .flex_1()
        .min_w_0()
        .gap(px(10.))
        .child(icon("StackStarIcon", 16., t.c("shell-muted")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(item.title.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(item.project_label.clone())),
                ),
        );

    let line = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(info.w_full())
            .child(controls)
    } else {
        row()
            .min_h(px(56.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info)
            .child(controls.flex_shrink_0())
    };
    line.when(idx > 0, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

fn render_artifacts(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;

    let account_control = if this.live_account_signed_in() {
        status_pill(t, PillTone::Success, t.tr("Signed in", "已登录")).into_any_element()
    } else {
        secondary_btn(
            t,
            "live-admin-art-account",
            t.tr("Account", "前往账号"),
            Some("ArrowRight01Icon"),
            false,
            cx,
            |this, _, cx| {
                this.settings.open_section(SectionId::Account);
                cx.notify();
            },
        )
        .into_any_element()
    };

    col()
        .child(page_header(
            t,
            t.tr("Artifacts", "产物"),
            t.tr(
                "Artifacts workspace and page permissions granted on this computer.",
                "本机产物工作区与已授予的产物页面权限。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    narrow,
                    true,
                    t.tr("Artifacts workspace", "产物工作区"),
                    Some(t.tr(
                        "Browse, preview, and inspect artifacts saved by your agents.",
                        "浏览、预览并查看智能体生成的产物与版本。",
                    )),
                    secondary_btn(
                        t,
                        "live-admin-open-artifacts",
                        t.tr("Open Artifacts", "打开产物"),
                        Some("StackStarIcon"),
                        false,
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.navigate(Page::Artifacts, window, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    narrow,
                    false,
                    t.tr("Kettu account", "Kettu 账号"),
                    Some(t.tr(
                        "Used when sharing or publishing artifacts from supported clients.",
                        "用于通过 Kettu 账号分享与发布产物。",
                    )),
                    account_control,
                )),
        )
        .child(render_artifact_consents_section(this, false, 1, cx))
        .child(host_capability_note(
            t,
            t.tr(
                "Artifact MCP toggles, workspace mirroring, automatic private publishing, and Cloudflare publishing are not available here yet.",
                "暂不支持在此配置内置产物 MCP 开关、文档同步、自动私有发布与 Cloudflare 发布。",
            ),
        ))
}

fn render_storage(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;

    if this.settings.subpage == Some(SubPage::ArchivedSessions) {
        return render_archived_subpage(this, cx);
    }

    let branch = &this.live_admin.storage_stats;
    let busy = branch.is_busy();

    let stats_body: AnyElement = match (&branch.data, &branch.error) {
        (None, Some(code)) => state_card(
            t,
            "AlertCircleIcon",
            t.tr(
                "Could not load archived session stats",
                "未能读取已归档会话统计",
            ),
            safe_error_message(code, t),
            Some(
                secondary_btn(
                    t,
                    "live-admin-retry-storage",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_storage_stats(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (None, None) => state_card(
            t,
            "HardDriveIcon",
            t.tr("Loading storage overview…", "正在读取存储概览…"),
            t.tr(
                "Reading archived session counts on this computer.",
                "正在读取此电脑的已归档会话统计。",
            ),
            None,
        )
        .into_any_element(),
        (Some(stats), _) => {
            let mut summary_parts = if t.zh {
                vec![
                    format!("{} 个顶层归档会话", stats.top_level),
                    format!("共 {} 条归档记录", stats.total),
                ]
            } else {
                vec![
                    format!("{} top-level archived", stats.top_level),
                    format!("{} total archived", stats.total),
                ]
            };
            if stats.bot_main_chats > 0 || stats.bot_work_sessions > 0 {
                if t.zh {
                    summary_parts.push(format!(
                        "Bot {} 对话 / {} 工作会话",
                        stats.bot_main_chats, stats.bot_work_sessions
                    ));
                } else {
                    summary_parts.push(format!(
                        "Bots: {} chats / {} work",
                        stats.bot_main_chats, stats.bot_work_sessions
                    ));
                }
            }
            if let Some(ts) = stats.last_user_started_at {
                let rel = format_relative_ms(ts, t);
                if t.zh {
                    summary_parts.push(format!("最近归档：{rel}"));
                } else {
                    summary_parts.push(format!("Latest: {rel}"));
                }
            }
            let summary = summary_parts.join(" · ");

            let manage_controls = row()
                .flex_wrap()
                .gap(px(6.))
                .child(secondary_btn(
                    t,
                    "live-admin-browse-archived",
                    t.tr("Browse & restore", "浏览并恢复"),
                    Some("Archive01Icon"),
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::ArchivedSessions);
                        this.settings.scroll_epoch += 1;
                        this.load_archives(0, cx);
                        cx.notify();
                    },
                ))
                .child(ghost_btn(
                    t,
                    "live-admin-sidebar-archived",
                    t.tr("Open in sidebar", "在侧栏打开"),
                    cx,
                    |this, window, cx| {
                        this.load_archives(0, cx);
                        this.close_settings(window, cx);
                    },
                ));

            let mut stats_card = card(t, false).child(setting_row(
                t,
                narrow,
                true,
                t.tr("Archived sessions", "已归档会话"),
                Some(&summary),
                manage_controls,
            ));

            if stats.projects.is_empty() {
                stats_card = stats_card.child(setting_row(
                    t,
                    narrow,
                    false,
                    t.tr("By project", "按项目分布"),
                    Some(t.tr(
                        "No archived project sessions on this computer.",
                        "这台电脑暂无按项目归类的已归档会话。",
                    )),
                    status_pill(t, PillTone::Neutral, "0"),
                ));
            } else {
                for (idx, project) in stats.projects.iter().enumerate() {
                    let count_text = if t.zh {
                        format!("{} 顶层 · 共 {}", project.top_level, project.total)
                    } else {
                        format!("{} top · {} total", project.top_level, project.total)
                    };
                    stats_card = stats_card.child(
                        row()
                            .id(("live-admin-storage-proj", idx))
                            .min_h(px(44.))
                            .px(px(16.))
                            .py(px(8.))
                            .gap(px(10.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(icon("Folder01Icon", 15., t.c("shell-muted")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(project.label.clone())),
                            )
                            .child(status_pill(t, PillTone::Neutral, &count_text)),
                    );
                }
                if stats.project_count > stats.projects.len() {
                    let more = stats.project_count - stats.projects.len();
                    stats_card = stats_card.child(
                        div()
                            .px(px(16.))
                            .py(px(8.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-faint"))
                            .child(if t.zh {
                                format!("另外还有 {more} 个项目存在归档会话")
                            } else {
                                format!("+{more} more projects with archived sessions")
                            }),
                    );
                }
            }
            stats_card.into_any_element()
        }
    };

    let active_count = this.sessions.iter().filter(|s| !s.archived).count();
    let running_count = this
        .sessions
        .iter()
        .filter(|s| !s.archived && s.running)
        .count();
    let pinned_count = this
        .sessions
        .iter()
        .filter(|s| !s.archived && s.pinned)
        .count();
    let workbench_summary = if t.zh {
        format!("{active_count} 个活跃 · {running_count} 个运行中 · {pinned_count} 个置顶")
    } else {
        format!("{active_count} active · {running_count} running · {pinned_count} pinned")
    };

    col()
        .child(page_header(
            t,
            t.tr("Storage", "存储"),
            t.tr(
                "Archived session overview, on-demand storage scanning, and safe regenerable cache cleanup on this computer.",
                "本机已归档会话统计、按需存储占用扫描与可再生缓存安全清理。",
            ),
        ))
        .child(group_head(
            t,
            true,
            t.tr("Archived sessions", "已归档会话"),
            branch.data.as_ref().map(|s| s.top_level),
            Some(
                secondary_btn(
                    t,
                    "live-admin-refresh-storage",
                    if busy {
                        t.tr("Refreshing…", "刷新中…")
                    } else {
                        t.tr("Refresh", "刷新")
                    },
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_storage_stats(cx),
                )
                .into_any_element(),
            ),
        ))
        .when_some(
            branch.data.as_ref().and(branch.error.as_deref()),
            |el, code| {
                el.child(banner(
                    t,
                    narrow,
                    true,
                    t.tr("Refresh failed", "刷新失败"),
                    Some(safe_error_message(code, t)),
                    row().child(secondary_btn(
                        t,
                        "live-admin-retry-storage-banner",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        busy,
                        cx,
                        |this, _, cx| this.refresh_admin_storage_stats(cx),
                    )),
                ))
            },
        )
        .child(stats_body)
        .child(super::storage::render_storage_cleanup_section(this, cx))
        .child(group_head(
            t,
            false,
            t.tr("Workbench state", "当前工作台会话"),
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            narrow,
            true,
            t.tr("Active sessions", "活跃会话"),
            Some(&workbench_summary),
            status_pill(t, PillTone::Neutral, t.tr("Read-only", "只读视图")),
        )))
        .child(host_capability_note(
            t,
            t.tr(
                "Only regenerable caches inside the locked GPUI profile can be cleaned here after confirmation. Conversation history (threads.db), search index files, update packages, process logs, scratch folder settings, and bulk session deletion are never modified or removed here.",
                "本页仅支持在二次确认后清理受控 GPUI 独立配置目录内的可再生缓存。会话历史（threads.db）、搜索索引、更新包、进程日志、无项目目录修改与批量删除会话均受限，绝不会被改动或删除。",
            ),
        ))
}

fn render_archived_subpage(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let live = this.live.as_ref().unwrap();
    let archives = &live.archives;
    let page = archives.page;
    let pending = archives.pending.is_some();
    let failed = !pending && archives.failed;

    let back = row().child(
        button_base(t, "live-admin-archived-back", t.tr("Storage", "存储"))
            .gap(px(5.))
            .px(px(8.))
            .py(px(4.))
            .ml(px(-8.))
            .rounded(px(6.))
            .text_size(px(t.ui - 0.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-muted"))
            .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.subpage = None;
                this.settings.scroll_epoch += 1;
                this.refresh_admin_storage_stats(cx);
                cx.notify();
            }))
            .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
            .child(SharedString::from(t.tr("Storage", "存储").to_owned())),
    );

    let pager = row()
        .gap(px(6.))
        .when(page > 0, |el| {
            el.child(secondary_btn(
                t,
                "live-admin-arch-prev",
                t.tr("Previous", "上一页"),
                Some("ArrowLeft01Icon"),
                pending,
                cx,
                move |this, _, cx| this.load_archives(page - 1, cx),
            ))
        })
        .when(archives.more, |el| {
            el.child(secondary_btn(
                t,
                "live-admin-arch-next",
                t.tr("Next", "下一页"),
                Some("ArrowRight01Icon"),
                pending,
                cx,
                move |this, _, cx| this.load_archives(page + 1, cx),
            ))
        })
        .child(secondary_btn(
            t,
            "live-admin-arch-refresh",
            if pending {
                t.tr("Loading…", "加载中…")
            } else {
                t.tr("Refresh", "刷新")
            },
            Some("RefreshIcon"),
            pending,
            cx,
            move |this, _, cx| this.load_archives(page, cx),
        ));

    let body: AnyElement = if pending {
        state_card(
            t,
            "Archive01Icon",
            t.tr("Loading archived sessions…", "正在载入已归档会话…"),
            t.tr(
                "Loading restorable archived sessions on this computer.",
                "正在加载可恢复的已归档会话。",
            ),
            None,
        )
        .into_any_element()
    } else if failed {
        state_card(
            t,
            "AlertCircleIcon",
            t.tr("Could not load archived sessions", "未能载入已归档会话"),
            t.tr(
                "Could not read this page of archived sessions.",
                "未能读取当前页的已归档会话。",
            ),
            Some(
                secondary_btn(
                    t,
                    "live-admin-arch-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    false,
                    cx,
                    move |this, _, cx| this.load_archives(page, cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element()
    } else if archives.ids.is_empty() {
        state_card(
            t,
            "Archive01Icon",
            if page > 0 || archives.more {
                t.tr("No restorable sessions on this page", "本页暂无可恢复会话")
            } else {
                t.tr("No archived sessions", "暂无已归档会话")
            },
            t.tr(
                "Sessions archived from the sidebar appear here and can be restored anytime.",
                "在侧边栏归档的会话会列在这里，可随时安全恢复。",
            ),
            None,
        )
        .into_any_element()
    } else {
        let mut list = card(t, false);
        for (pos, &session_id) in archives.ids.iter().enumerate() {
            let Some(session) = this.sessions.get(session_id) else {
                continue;
            };
            let title = if session.title.trim().is_empty() {
                t.tr("Untitled session", "未命名会话").to_owned()
            } else {
                session.title.clone()
            };
            let project = safe_project_label(live.project_name(&session.project), t);
            let restoring = session.live.changing();
            let info = row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(icon(
                    if matches!(
                        session.agent,
                        "ClaudeMark" | "CodexMark" | "OpenCodeMark" | "AntigravityMark"
                    ) {
                        session.agent
                    } else {
                        "ComputerTerminal01Icon"
                    },
                    16.,
                    t.c("shell-ink"),
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(title)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(project)),
                        ),
                );
            let restore_btn = secondary_btn(
                t,
                ("live-admin-arch-restore", session_id),
                if restoring {
                    t.tr("Restoring…", "恢复中…")
                } else {
                    t.tr("Restore", "恢复")
                },
                None,
                restoring,
                cx,
                move |this, _, cx| this.restore_live_session(session_id, cx),
            );
            let line = if narrow {
                col()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(8.))
                    .child(info.w_full())
                    .child(restore_btn)
            } else {
                row()
                    .min_h(px(54.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .py(px(10.))
                    .gap(px(12.))
                    .justify_between()
                    .child(info)
                    .child(restore_btn.flex_shrink_0())
            };
            list = list.child(line.when(pos > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            }));
        }
        list.into_any_element()
    };

    let page_title = if t.zh {
        format!("第 {} 页", page + 1)
    } else {
        format!("Page {}", page + 1)
    };

    col()
        .gap(px(8.))
        .child(back)
        .child(page_header(
            t,
            t.tr("Archived sessions", "已归档会话"),
            t.tr(
                "Restore archived sessions back to the sidebar. Sessions cannot be deleted from here.",
                "将已归档会话恢复到侧边栏；此页不提供删除操作。",
            ),
        ))
        .child(group_head(
            t,
            true,
            &page_title,
            Some(archives.ids.len()),
            Some(pager.into_any_element()),
        ))
        .child(body)
}
