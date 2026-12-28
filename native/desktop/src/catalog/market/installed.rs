//! Marketplace > Installed and Built into Kettu views.
//! Mirrors upstream `installed.tsx`, `builtin.tsx`, `installed-looks.tsx`,
//! `installed-cards.tsx`, `installed-found.tsx`, and `needs-inbox.tsx`.

use std::collections::{BTreeMap, BTreeSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, px, rgba,
};

use crate::Workbench;
use crate::catalog::data::{MarketItem, TileBrand};
use crate::catalog::market::components::{
    FilterChipDot, render_filter_chip_with_dot, render_icon_refresh_button, render_market_page_head,
};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, agent_display_name, button_base, float_shadow, item_tile_sized,
    status_pill, text_medium, toggle_switch,
};
use crate::catalog::{InstalledFilter, MarketKind, MarketKindFilter, MarketSpace, MarketSubView};
use crate::host::live::Availability;
use crate::market_live::{
    ExtensionPanel, LiveBuiltinMcp, LiveBuiltinMcpAgent, LiveBuiltinMcpTool, LiveDetailTarget,
    MarketOverview, RemoteSource, RemoteSourceState, now_unix_ms,
};
use crate::settings::TokenUnit;
use crate::settings::themes::InstalledThemeSummary;
use crate::ui::agents::agent_mark;
use crate::ui::{Theme, col, icon, row};

/// Display order for Built into Kettu capability groups (everyday tools first).
pub(crate) const BUILTIN_GROUP_DISPLAY_ORDER: [&str; 18] = [
    "artifacts",
    "sessions",
    "browser",
    "terminal",
    "devices",
    "computer",
    "routines",
    "bots",
    "workflows",
    "memory",
    "marketplace",
    "genui",
    "plan",
    "mcp",
    "settings",
    "ssh",
    "reports",
    "plugins",
];

/// How many built-in groups preview on Installed > All before the "All N" jump button.
pub(crate) const BUILTIN_GROUPS_FIRST: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuiltinPreset {
    Full,
    Coding,
    Minimal,
}

impl BuiltinPreset {
    pub(crate) const ALL: [Self; 3] = [Self::Full, Self::Coding, Self::Minimal];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Coding => "coding",
            Self::Minimal => "minimal",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Full => t.tr("All on", "全部开启"),
            Self::Coding => t.tr("For coding", "编码常用"),
            Self::Minimal => t.tr("Minimal", "极简模式"),
        }
    }

    pub(crate) fn line(self, t: Theme) -> &'static str {
        match self {
            Self::Full => t.tr(
                "Every part, for agents that do everything",
                "每一项都开，什么活都能干",
            ),
            Self::Coding => t.tr(
                "What writing and checking code needs",
                "只留写代码和检查要用的",
            ),
            Self::Minimal => t.tr(
                "The least context, with only the essentials",
                "占用最少，只留最基本的",
            ),
        }
    }

    pub(crate) fn disabled_groups(self) -> &'static [&'static str] {
        match self {
            Self::Full => &[],
            Self::Coding => &[
                "artifacts",
                "devices",
                "computer",
                "bots",
                "routines",
                "marketplace",
                "settings",
                "mcp",
                "reports",
                "genui",
                "sessions",
                "workflows",
            ],
            Self::Minimal => &[
                "artifacts",
                "genui",
                "sessions",
                "browser",
                "devices",
                "terminal",
                "workflows",
                "bots",
                "routines",
                "mcp",
                "settings",
                "marketplace",
                "computer",
                "ssh",
                "reports",
            ],
        }
    }
}

pub(crate) struct BuiltinGroupMeta {
    pub(crate) icon: &'static str,
    pub(crate) title: &'static str,
    pub(crate) desc: &'static str,
    pub(crate) guide_skill: Option<&'static str>,
}

pub(crate) fn builtin_group_meta(id: &str, t: Theme) -> BuiltinGroupMeta {
    match id {
        "artifacts" => BuiltinGroupMeta {
            icon: "File02Icon",
            title: t.tr("Artifacts", "产物"),
            desc: t.tr(
                "Show you results as pages, documents, slides and sheets",
                "把结果做成网页、文档、幻灯片或表格给你看",
            ),
            guide_skill: Some("kettu-artifacts"),
        },
        "sessions" => BuiltinGroupMeta {
            icon: "Message01Icon",
            title: t.tr("Sessions", "会话"),
            desc: t.tr(
                "Split the work with other sessions and agents",
                "把活分给别的会话和智能体一起做",
            ),
            guide_skill: Some("kettu-sessions"),
        },
        "browser" => BuiltinGroupMeta {
            icon: "BrowserIcon",
            title: t.tr("Browser", "浏览器"),
            desc: t.tr(
                "Open web pages to check them, click and take screenshots",
                "打开网页看效果，也能点击和截图",
            ),
            guide_skill: Some("kettu-browser"),
        },
        "terminal" => BuiltinGroupMeta {
            icon: "ComputerTerminal01Icon",
            title: t.tr("Terminal", "终端"),
            desc: t.tr(
                "Run commands while you watch",
                "在终端里跑命令，过程你都看得到",
            ),
            guide_skill: Some("kettu-terminals"),
        },
        "devices" => BuiltinGroupMeta {
            icon: "SmartPhone01Icon",
            title: t.tr("Phones and simulators", "手机和模拟器"),
            desc: t.tr(
                "Run your app on a phone or simulator and check it",
                "在手机或模拟器上跑你的应用，看效果对不对",
            ),
            guide_skill: Some("kettu-devices"),
        },
        "computer" => BuiltinGroupMeta {
            icon: "Cursor01Icon",
            title: t.tr("Desktop apps", "桌面应用"),
            desc: t.tr(
                "Use the apps on this computer for you, only when you ask",
                "帮你操作这台电脑上的应用，你开口才会动",
            ),
            guide_skill: Some("kettu-computer-use"),
        },
        "routines" => BuiltinGroupMeta {
            icon: "Clock01Icon",
            title: t.tr("Routines", "定时任务"),
            desc: t.tr(
                "Start work on a schedule, like a brief every morning",
                "到点自动开工，比如每天早上出一份简报",
            ),
            guide_skill: Some("kettu-routines"),
        },
        "bots" => BuiltinGroupMeta {
            icon: "ArtificialIntelligence04Icon",
            title: "Bot",
            desc: t.tr(
                "Hand work to your Bots, or set up a new one",
                "把活交给你的 Bot，也能帮你新建一个",
            ),
            guide_skill: Some("kettu-bots"),
        },
        "workflows" => BuiltinGroupMeta {
            icon: "Flowchart01Icon",
            title: t.tr("Workflows", "工作流"),
            desc: t.tr(
                "Take work with several steps through to the end",
                "步骤多的活，一步一步做完",
            ),
            guide_skill: Some("kettu-workflows"),
        },
        "memory" => BuiltinGroupMeta {
            icon: "Brain01Icon",
            title: t.tr("Memory", "记忆"),
            desc: t.tr(
                "Remember what you told it, in the next session too",
                "你说过的事记下来，换个会话也还记得",
            ),
            guide_skill: None,
        },
        "marketplace" => BuiltinGroupMeta {
            icon: "Store01Icon",
            title: t.tr("Marketplace", "市场"),
            desc: t.tr(
                "Find and install what you ask for, while you're signed in",
                "你要什么，去市场里找来装上，登录后可用",
            ),
            guide_skill: Some("kettu-marketplace"),
        },
        "genui" => BuiltinGroupMeta {
            icon: "SparklesIcon",
            title: t.tr("Interactive cards", "交互卡片"),
            desc: t.tr(
                "Put cards and forms you can use right in the chat",
                "在对话里直接放能点能填的卡片",
            ),
            guide_skill: Some("kettu-genui"),
        },
        "plan" => BuiltinGroupMeta {
            icon: "Note01Icon",
            title: t.tr("Task plans", "任务计划"),
            desc: t.tr(
                "Keep a list of steps, so you see how far it is",
                "把活列成几步，做到哪了一眼看清",
            ),
            guide_skill: None,
        },
        "mcp" => BuiltinGroupMeta {
            icon: "PlugSocketIcon",
            title: t.tr("MCP servers", "MCP 服务器"),
            desc: t.tr(
                "Look over your MCP servers and switch them",
                "查看 MCP 服务器，帮你开关",
            ),
            guide_skill: Some("kettu-mcp"),
        },
        "settings" => BuiltinGroupMeta {
            icon: "Settings02Icon",
            title: t.tr("Settings", "设置"),
            desc: t.tr(
                "Find and change Kettu's settings, only when you ask",
                "帮你找设置、改设置，你开口才会动",
            ),
            guide_skill: Some("kettu-settings"),
        },
        "ssh" => BuiltinGroupMeta {
            icon: "CommandLineIcon",
            title: t.tr("SSH servers", "SSH 服务器"),
            desc: t.tr(
                "Run commands and read files on servers you saved",
                "在你存好的服务器上跑命令、看文件",
            ),
            guide_skill: Some("kettu-ssh"),
        },
        "reports" => BuiltinGroupMeta {
            icon: "Flag01Icon",
            title: t.tr("Problem reports", "问题反馈"),
            desc: t.tr(
                "Write up what went wrong, for you to send",
                "出了问题，帮你写好反馈，由你来发",
            ),
            guide_skill: None,
        },
        _ => BuiltinGroupMeta {
            icon: "PuzzleIcon",
            title: t.tr("Plugin tools", "插件工具"),
            desc: t.tr("What the plugins you installed add", "你装的插件带来的能力"),
            guide_skill: None,
        },
    }
}

fn builtin_group_runtime_note(id: &str, t: Theme) -> &'static str {
    match id {
        "workflows" => t.tr(
            "Workflow tools appear in sessions started from a workflow.",
            "工作流工具仅在通过工作流启动的会话中出现。",
        ),
        "bots" | "sessions" => t.tr(
            "Changes apply to new sessions. Running sessions keep their current tools.",
            "更改对新会话生效，正在运行的会话保持原有工具。",
        ),
        "plugins" => t.tr(
            "Managed per plugin. Turn a plugin off on the Plugins tab to hide its tools.",
            "由对应插件管理，可在「插件」标签中关闭对应插件。",
        ),
        _ => t.tr(
            "New sessions pick up changes automatically.",
            "开关修改会在新会话中自动生效。",
        ),
    }
}

/// Built-in reply card kinds (matching `src/shared/reply-cards/types.ts`).
const REPLY_CARD_KINDS: [(&str, &str, &str); 20] = [
    ("stats", "Figures", "数字"),
    ("chart", "Chart", "图表"),
    ("usage", "Usage", "用量"),
    ("points", "Points", "要点"),
    ("compare", "Comparison", "对比"),
    ("checks", "Checks", "检查结果"),
    ("steps", "Progress", "进度"),
    ("facts", "Facts", "信息"),
    ("table", "Table", "表格"),
    ("links", "Links", "链接"),
    ("files", "Changes", "改动"),
    ("gallery", "Pictures", "图片"),
    ("code", "Code", "代码讲解"),
    ("timeline", "Timeline", "时间线"),
    ("choice", "Choice", "选择"),
    ("ask", "Questions", "连问"),
    ("form", "Values", "参数"),
    ("todo", "To-dos", "待办"),
    ("draft", "Draft", "草稿"),
    ("app", "App", "小程序"),
];

pub(crate) fn tokens_of(bytes: u64) -> u64 {
    bytes.div_ceil(4)
}

pub(crate) fn tool_bytes(tool: &LiveBuiltinMcpTool) -> u64 {
    if tool.bytes > 0 {
        tool.bytes
    } else {
        (tool.name.len() + 1 + tool.description.len()) as u64 + 480
    }
}

/// Matches current built-in disabled groups/tools against one of the three presets.
pub(crate) fn match_builtin_preset(
    disabled_groups: &[String],
    disabled_tools: &[String],
    available_groups: &BTreeSet<&str>,
) -> Option<BuiltinPreset> {
    if !disabled_tools.is_empty() {
        return None;
    }
    let current: BTreeSet<&str> = disabled_groups
        .iter()
        .map(String::as_str)
        .filter(|g| available_groups.contains(g))
        .collect();
    for preset in BuiltinPreset::ALL {
        let expected: BTreeSet<&str> = preset
            .disabled_groups()
            .iter()
            .copied()
            .filter(|g| available_groups.contains(g))
            .collect();
        if expected == current {
            return Some(preset);
        }
    }
    None
}

/// Summarizes upfront vs on-demand token footprint of active built-in tools.
pub(crate) fn summarize_builtin_context(parts: &[BuiltinPart<'_>]) -> (u64, u64) {
    let mut on_bytes = 0u64;
    let mut eager_bytes = 0u64;
    let mut core_bytes = 0u64;
    for part in parts {
        if part.id == "plugins" {
            continue;
        }
        for tool in &part.tools {
            if tool.off {
                continue;
            }
            let b = tool_bytes(tool);
            on_bytes += b;
            if tool.always_load {
                eager_bytes += b;
            }
            if tool.core {
                core_bytes += b;
            }
        }
    }
    let on_tokens = tokens_of(on_bytes);
    let upfront_raw = tokens_of(eager_bytes).max(tokens_of(core_bytes));
    let upfront = if upfront_raw > 0 {
        on_tokens.min(upfront_raw)
    } else {
        ((on_tokens as f64) * 0.24).round() as u64
    };
    let when_used = on_tokens.saturating_sub(upfront);
    (upfront, when_used)
}

/// Formats a token count compactly, mirroring upstream `tokens(n, unit)`.
pub(crate) fn format_tokens_compact(n: u64, zh: bool, unit: TokenUnit) -> String {
    if unit == TokenUnit::Exact {
        return n.to_string();
    }
    let use_kmb = !zh || unit == TokenUnit::Kmb;
    if !use_kmb {
        if n < 10_000 {
            return n.to_string();
        }
        if n < 100_000_000 {
            let v = (n as f64) / 10_000.0;
            let rounded = (v * 10.0).round() / 10.0;
            if (rounded - rounded.trunc()).abs() < 0.05 {
                return format!("{}万", rounded as u64);
            }
            return format!("{rounded:.1}万");
        }
        let v = (n as f64) / 100_000_000.0;
        let rounded = (v * 10.0).round() / 10.0;
        if (rounded - rounded.trunc()).abs() < 0.05 {
            return format!("{}亿", rounded as u64);
        }
        return format!("{rounded:.1}亿");
    }

    if n < 1_000 {
        return n.to_string();
    }
    if n < 1_000_000 {
        let v = (n as f64) / 1_000.0;
        let rounded = (v * 10.0).round() / 10.0;
        if (rounded - rounded.trunc()).abs() < 0.05 {
            return format!("{}K", rounded as u64);
        }
        return format!("{rounded:.1}K");
    }
    let v = (n as f64) / 1_000_000.0;
    let rounded = (v * 10.0).round() / 10.0;
    if (rounded - rounded.trunc()).abs() < 0.05 {
        return format!("{}M", rounded as u64);
    }
    format!("{rounded:.1}M")
}

fn format_checked_label(busy: bool, last_checked_ms: Option<u64>, now_ms: u64, t: Theme) -> String {
    if busy {
        return t.tr("Checking", "正在检查").to_owned();
    }
    let Some(at) = last_checked_ms else {
        return t.tr("Checked just now", "刚刚检查过").to_owned();
    };
    let diff = now_ms.saturating_sub(at);
    if diff < 60_000 {
        t.tr("Checked just now", "刚刚检查过").to_owned()
    } else if diff < 3_600_000 {
        let mins = (diff / 60_000).max(1);
        if t.zh {
            format!("{mins} 分钟前检查过")
        } else {
            format!("Checked {mins}m ago")
        }
    } else {
        let hours = (diff / 3_600_000).max(1);
        if t.zh {
            format!("{hours} 小时前检查过")
        } else {
            format!("Checked {hours}h ago")
        }
    }
}

pub(crate) struct BuiltinPart<'a> {
    pub(crate) id: &'a str,
    pub(crate) tools: Vec<&'a LiveBuiltinMcpTool>,
}

fn collect_builtin_parts(builtin: &LiveBuiltinMcp) -> Vec<BuiltinPart<'_>> {
    let mut by_id: BTreeMap<&str, Vec<&LiveBuiltinMcpTool>> = BTreeMap::new();
    for tool in &builtin.tools {
        if tool.locked {
            continue;
        }
        by_id.entry(tool.group.as_str()).or_default().push(tool);
    }
    let mut parts = Vec::new();
    for id in BUILTIN_GROUP_DISPLAY_ORDER {
        if let Some(tools) = by_id.remove(id) {
            parts.push(BuiltinPart { id, tools });
        }
    }
    for (id, tools) in by_id {
        parts.push(BuiltinPart { id, tools });
    }
    parts
}

// -- Shared upstream visual primitives -----------------------------------------

/// Rounded frame around installed rows (`.mkt-have`).
pub(super) fn installed_row_list(t: Theme) -> Div {
    col()
        .w_full()
        .p(px(5.))
        .rounded(px(14.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"))
}

/// Quiet tray for grouped settings / agents / other apps (`.mkt-lines`).
pub(super) fn installed_tray(t: Theme) -> Div {
    col()
        .w_full()
        .py(px(4.))
        .rounded(px(14.))
        .bg(t.c("bg-subtle").opacity(if t.dark { 0.62 } else { 0.72 }))
}

/// Inset divider matching `.mkt-line + .mkt-line::before { inset: 0 14px auto 43px; }`.
pub(super) fn installed_tray_divider(t: Theme) -> Div {
    div()
        .ml(px(43.))
        .mr(px(14.))
        .h(px(1.))
        .bg(t.c("border-subtle"))
}

/// Section shelf with heading, optional muted count/note, and optional right action (`.mkt-shelf`).
pub(super) fn installed_shelf(
    title: impl Into<SharedString>,
    note: Option<SharedString>,
    end: Option<AnyElement>,
    first: bool,
    t: Theme,
) -> Div {
    let scale = t.ui_scale();
    let title: SharedString = title.into();
    col()
        .w_full()
        .mt(px(if first { 10. } else { 34. }))
        .gap(px(10.))
        .child(
            row()
                .w_full()
                .min_h(px(28. * scale))
                .gap(px(8.))
                .items_baseline()
                .child(
                    div()
                        .text_size(px(16. * scale))
                        .line_height(px(22. * scale))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(title),
                )
                .when_some(note, |el, n| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13. * scale))
                            .line_height(px(18. * scale))
                            .text_color(t.c("text-tertiary"))
                            .child(n),
                    )
                })
                .when_some(end, |el, right| {
                    el.child(row().ml_auto().flex_none().gap(px(4.)).child(right))
                }),
        )
}

/// Quiet 40x40 rounded glyph tile (`.mkt-glyph.k-mkt-tile`).
fn glyph_tile(icon_name: &'static str, t: Theme) -> Div {
    let size = 40. * t.ui_scale();
    row()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .justify_center()
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .child(icon(icon_name, 20. * t.ui_scale(), t.c("text-secondary")))
}

/// Quiet header action button matching `.mkt .mkt-h .mkt-b`.
fn shelf_quiet_action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: Theme,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut gpui::Context<Workbench>) + 'static,
    cx: &mut gpui::Context<Workbench>,
) -> Stateful<Div> {
    let id = id.into();
    let label = label.into();
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .h(px(28. * t.ui_scale()))
        .px(px(10.))
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .text_size(px(13. * t.ui_scale()))
        .text_color(t.c("text-secondary"))
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("fill-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(label)
}

/// Empty state (`.mkt-none`) with browse jump button.
fn render_installed_empty(
    kind: Option<InstalledFilter>,
    t: Theme,
    on_browse: impl Fn(&mut Workbench, &mut gpui::Context<Workbench>) + 'static,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let scale = t.ui_scale();
    let where_lbl = kind
        .map(|f| f.label(t))
        .unwrap_or_else(|| t.tr("Marketplace", "市场"));
    let btn_label = if t.zh {
        format!("去看看{where_lbl}")
    } else {
        format!("Browse {where_lbl}")
    };
    col()
        .w_full()
        .items_center()
        .pt(px(88.))
        .pb(px(40.))
        .gap(px(8.))
        .child(icon("Store01Icon", 26., t.c("text-tertiary")))
        .child(
            div()
                .mt(px(4.))
                .text_size(px(15. * scale))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("fill-ink"))
                .child(t.tr("Nothing here yet", "这里还没有东西")),
        )
        .child(
            div().mt(px(8.)).child(
                button_base(
                    "inst-empty-browse",
                    btn_label,
                    None,
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| on_browse(this, cx))),
            ),
        )
}

/// Right-hand status in the Installed filter bar (`TodoButton` / `Checked` from `needs-inbox.tsx`).
#[allow(clippy::too_many_arguments)]
fn render_filter_bar_end(
    id_prefix: &'static str,
    needs: usize,
    updates: usize,
    inbox_open: bool,
    busy: bool,
    checked_label: String,
    t: Theme,
    on_toggle_inbox: impl Fn(&mut Workbench, &mut gpui::Context<Workbench>) + 'static,
    on_refresh: impl Fn(&mut Workbench, &mut gpui::Context<Workbench>) + 'static,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let total = needs + updates;
    if total == 0 && !inbox_open {
        return row()
            .flex_none()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.5 * t.ui_scale()))
                    .text_color(t.c("text-tertiary"))
                    .whitespace_nowrap()
                    .child(checked_label),
            )
            .child(render_icon_refresh_button(
                SharedString::from(format!("{id_prefix}-refresh-btn")),
                busy,
                t,
                on_refresh,
                cx,
            ));
    }

    let short = if total > 99 {
        "99+".to_owned()
    } else {
        total.to_string()
    };
    let label = if total == 0 {
        t.tr("All done", "都处理好了").to_owned()
    } else if needs > 0 {
        if t.zh {
            format!("{short} 项待处理")
        } else {
            format!("{short} waiting")
        }
    } else if t.zh {
        format!("{short} 项可以更新")
    } else if total == 1 {
        "1 update".to_owned()
    } else {
        format!("{short} updates")
    };
    let dot_color = if needs > 0 {
        t.c("attention")
    } else {
        t.c("control-on")
    };

    row().flex_none().child(
        row()
            .id(SharedString::from(format!("{id_prefix}-todo-btn")))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex_none()
            .h(px(28. * t.ui_scale()))
            .pl(px(10.))
            .pr(px(8.))
            .gap(px(7.))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(inbox_open, |el| el.bg(t.c("bg-hover")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| on_toggle_inbox(this, cx)))
            .when(total > 0, |el| {
                el.child(div().flex_none().size(px(6.)).rounded_full().bg(dot_color))
            })
            .child(
                div()
                    .text_size(px(13. * t.ui_scale()))
                    .text_color(t.c("text-primary"))
                    .whitespace_nowrap()
                    .child(label),
            )
            .child(icon(
                if inbox_open {
                    "ArrowUp01Icon"
                } else {
                    "ArrowDown01Icon"
                },
                13.,
                t.c("text-tertiary"),
            )),
    )
}

/// Built-in reply cards pill list (`CardsBeside` in `installed-cards.tsx`).
fn render_builtin_cards_shelf(t: Theme) -> Div {
    let scale = t.ui_scale();
    installed_shelf(
        t.tr("Built in", "内置"),
        Some(SharedString::from(t.tr(
            "Always there, on every device",
            "一直都在，每台设备上都有",
        ))),
        None,
        true,
        t,
    )
    .child(
        row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .children(REPLY_CARD_KINDS.into_iter().map(|(_, en, zh)| {
                row()
                    .h(px(28. * scale))
                    .px(px(12.))
                    .rounded_full()
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(13. * scale))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(en, zh))
            })),
    )
}

/// Dual light/dark color swatch for a theme row or hero card.
fn theme_swatch(theme: &InstalledThemeSummary, size: f32, t: Theme) -> Div {
    let light_bg = theme
        .light_bg
        .map(rgba)
        .unwrap_or_else(|| rgba(0xffffff_ff));
    let light_accent = theme
        .light_accent
        .map(rgba)
        .unwrap_or_else(|| rgba(0x3b82f6_ff));
    let dark_bg = theme.dark_bg.map(rgba).unwrap_or_else(|| rgba(0x18181b_ff));
    let dark_accent = theme
        .dark_accent
        .map(rgba)
        .unwrap_or_else(|| rgba(0x60a5fa_ff));
    let half = size / 2.;
    row()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded(px(10.))
        .overflow_hidden()
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            col()
                .w(px(half))
                .h_full()
                .bg(light_bg)
                .items_center()
                .justify_center()
                .child(div().size(px(size * 0.2)).rounded_full().bg(light_accent)),
        )
        .child(
            col()
                .w(px(half))
                .h_full()
                .bg(dark_bg)
                .items_center()
                .justify_center()
                .child(div().size(px(size * 0.2)).rounded_full().bg(dark_accent)),
        )
}

// -- Live Installed & Built-in Page on Workbench -------------------------------

impl Workbench {
    fn installed_computer_word(&self) -> String {
        let t = self.theme;
        if self.is_remote_workspace() && !self.sidebar.host_name.trim().is_empty() {
            self.sidebar.host_name.clone()
        } else {
            t.tr("this computer", "这台电脑").to_owned()
        }
    }

    fn installed_looks_count(&self) -> usize {
        if self.is_remote_workspace() {
            return 0;
        }
        self.settings.installed_user_theme_count() + self.live_bots.avatar_packs.len()
    }

    /// Renders the refactored upstream Marketplace > Installed page in live mode.
    pub(super) fn render_live_market_installed_view(
        &mut self,
        overview: &MarketOverview,
        filter_override: Option<InstalledFilter>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filter = filter_override.unwrap_or_else(|| self.live_market.current_installed_filter());
        let counts = self.compute_live_installed_counts(Some(overview));
        let looks_count = self.installed_looks_count();
        let cards_count: usize = 0;

        if filter == InstalledFilter::Builtin {
            self.ensure_live_builtin_agents_loaded(cx);
        }

        let busy = self.live_market.is_overview_loading()
            || self.live_market.any_remote_loading()
            || self.live_settings.system.extensions.checking();
        let checked_label =
            format_checked_label(busy, self.live_market.last_checked_ms, now_unix_ms(), t);

        let computer = self.installed_computer_word();
        let subtitle = if t.zh {
            format!("{computer} 上，智能体和 Kettu 能用的东西都在这里。")
        } else {
            format!("Everything your agents and Kettu can use on {computer}.")
        };

        let has_multiple_computers = !self.is_remote_workspace()
            && self
                .live_market
                .computers
                .overview
                .as_ref()
                .is_some_and(|ov| ov.computers.len() > 1);
        let head_end = has_multiple_computers.then(|| {
            button_base(
                "live-inst-compare-computers",
                t.tr("Compare computers", "对比电脑"),
                Some("LaptopIcon"),
                BtnVariant::Secondary,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.live_market.extension_panel = Some(ExtensionPanel::Computers);
                this.open_market_computers(window, cx);
            }))
            .into_any_element()
        });

        let count_for = |f: InstalledFilter| -> Option<usize> {
            match f {
                InstalledFilter::All | InstalledFilter::Builtin => None,
                InstalledFilter::Mcp => Some(counts.mcp),
                InstalledFilter::Skills => Some(counts.skills),
                InstalledFilter::Workflows => Some(counts.workflows),
                InstalledFilter::Plugins => Some(counts.plugins),
                InstalledFilter::Themes => Some(looks_count),
                InstalledFilter::Cards => Some(cards_count),
            }
        };

        let dot_for = |f: InstalledFilter| -> Option<FilterChipDot> {
            if self.is_remote_workspace() {
                return None;
            }
            if let Some(is_warn) = self.live_settings.system.extensions.chip_dot(f) {
                return Some(if is_warn {
                    FilterChipDot::Warn
                } else {
                    FilterChipDot::Update
                });
            }
            match f {
                InstalledFilter::Mcp => {
                    let warn = overview.mcp.servers.iter().any(|s| {
                        matches!(s.run_state.as_str(), "needs-sign-in" | "error")
                            || s.pending_tool_changes > 0
                            || s.check_state.as_deref() == Some("error")
                    });
                    warn.then_some(FilterChipDot::Warn)
                }
                InstalledFilter::Plugins => {
                    let warn = overview.plugins.installed.iter().any(|p| {
                        matches!(p.state.as_str(), "needsSetup" | "error" | "recalled")
                            || p.has_held_update
                    });
                    if warn {
                        Some(FilterChipDot::Warn)
                    } else if overview.plugins.installed.iter().any(|p| p.has_update)
                        || self.market_nativeext_pending_update_count() > 0
                    {
                        Some(FilterChipDot::Update)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };

        let chips = row().flex_1().min_w_0().flex_wrap().gap(px(6.)).children(
            InstalledFilter::CHIPS.into_iter().map(|f| {
                let selected = filter == f;
                let id = SharedString::from(format!("live-inst-chip-{}", f.test_id()));
                render_filter_chip_with_dot(
                    id,
                    f.label(t),
                    count_for(f),
                    None,
                    dot_for(f),
                    selected,
                    t,
                    move |this, cx| {
                        let current = this.live_market.current_installed_filter();
                        let next = if current == f {
                            InstalledFilter::All
                        } else {
                            f
                        };
                        if current != next {
                            this.close_live_manual_mcp(cx);
                        }
                        this.live_market.space = Some(MarketSpace::Installed);
                        this.live_market.installed_filter = Some(next);
                        this.live_market.builtin_preset_menu_open = false;
                        if next == InstalledFilter::Builtin {
                            this.ensure_live_builtin_agents_loaded(cx);
                        }
                        cx.notify();
                    },
                    cx,
                )
            }),
        );

        let bar_end = render_filter_bar_end(
            "live-inst",
            counts.needs_count,
            counts.updates_count,
            self.live_market.inbox_drawer_open,
            busy,
            checked_label,
            t,
            |this, cx| {
                this.live_market.inbox_drawer_open = !this.live_market.inbox_drawer_open;
                cx.notify();
            },
            |this, cx| {
                this.live_market.last_checked_ms = Some(now_unix_ms());
                this.refresh_market_updates(cx);
            },
            cx,
        );

        let filter_bar = row()
            .w_full()
            .min_h(px(52. * t.ui_scale()))
            .mt(px(8.))
            .mb(px(6.))
            .gap(px(12.))
            .items_center()
            .child(chips)
            .child(bar_end);

        let content: Div = match filter {
            InstalledFilter::Builtin => self.render_live_builtin_page(overview, window, cx),
            InstalledFilter::All => self.render_live_installed_all(overview, looks_count, cx),
            InstalledFilter::Mcp => self.render_live_installed_mcp(overview, cx),
            InstalledFilter::Skills => self.render_live_installed_skills(overview, cx),
            InstalledFilter::Workflows => self.render_live_installed_workflows(overview, cx),
            InstalledFilter::Plugins => self.render_live_installed_plugins(overview, cx),
            InstalledFilter::Themes => self.render_live_installed_looks(cx),
            InstalledFilter::Cards => col().w_full().child(render_builtin_cards_shelf(t)),
        };

        col()
            .w_full()
            .child(render_market_page_head(
                t.tr("Installed", "已安装"),
                Some(SharedString::from(subtitle)),
                head_end,
                t,
            ))
            .child(filter_bar)
            .child(content)
    }

    /// Upstream `BuiltInPage`: description + context token count + preset menu,
    /// expandable capability groups list, "Who can use it" agents tray, and "Other apps" tray.
    fn render_live_builtin_page(
        &mut self,
        overview: &MarketOverview,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let builtin = overview.mcp.builtin.clone();
        let builtin_error = overview.mcp.has_error && builtin.is_none();

        if builtin_error {
            return col().w_full().child(self.render_live_market_notice(
                t.tr(
                    "Could not read Kettu MCP status",
                    "无法读取 Kettu 内置 MCP 状态",
                ),
                t.tr(
                    "Retry to query the built-in MCP server on this host.",
                    "请重试读取本机内置 MCP 服务器状态。",
                ),
                Some(("live-builtin-retry", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }

        let Some(builtin) = builtin else {
            return col().w_full().mt(px(8.)).child(
                installed_row_list(t).p(px(16.)).child(
                    div()
                        .text_size(px(13. * scale))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Loading built-in capabilities…", "正在加载 Kettu 内置能力…")),
                ),
            );
        };

        let parts = collect_builtin_parts(&builtin);
        let available_groups: BTreeSet<&str> = parts
            .iter()
            .filter(|p| p.id != "plugins")
            .map(|p| p.id)
            .collect();
        let matched_preset = match_builtin_preset(
            &builtin.disabled_groups,
            &builtin.disabled_tools,
            &available_groups,
        );
        let (upfront, when_used) = summarize_builtin_context(&parts);
        let first_txt = format_tokens_compact(upfront, t.zh, self.settings.usage_token_unit);
        let later_txt = format_tokens_compact(when_used, t.zh, self.settings.usage_token_unit);

        let intro_line = if t.zh {
            format!(
                "这些能力不用装，智能体直接就能用。用不到的可以关掉，省一点上下文。一开始占 {first_txt} token，用到时再读 {later_txt}。"
            )
        } else {
            format!(
                "Your agents have these from the start. Turn off what you don't need to save some context. {first_txt} tokens now, {later_txt} more in use."
            )
        };
        let context_help = t.tr(
            "Agents see a short index first and load a group's tools when a task needs them.",
            "智能体先看到一份简短目录，需要某组能力时再加载具体工具。",
        );

        let preset_picker = self.render_builtin_preset_picker(
            "live-builtin-preset",
            matched_preset,
            self.live_market.builtin_preset_menu_open,
            self.can_edit_installed(),
            |this, open, cx| {
                this.live_market.builtin_preset_menu_open = open;
                cx.notify();
            },
            |this, preset, cx| {
                this.live_market.builtin_preset_menu_open = false;
                this.set_builtin_mcp_preset(preset.id(), cx);
            },
            cx,
        );

        let head_row = row()
            .w_full()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .mb(px(14.))
            .child(
                div()
                    .id("live-builtin-context-note")
                    .flex_1()
                    .min_w_0()
                    .pt(px(2.))
                    .text_size(px(13. * scale))
                    .line_height(px(19. * scale))
                    .text_color(t.c("text-secondary"))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(context_help).build(window, cx)
                    })
                    .child(intro_line),
            )
            .child(preset_picker);

        let mut page = col().w_full().child(head_row);

        if !builtin.running {
            let retrying = self.live_market.is_builtin_retrying();
            page = page.child(
                row()
                    .w_full()
                    .mb(px(12.))
                    .gap(px(10.))
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(t.c("attention")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13. * scale))
                            .text_color(t.c("attention"))
                            .child(t.tr(
                                "Kettu's built-in server is not running.",
                                "Kettu 内置服务器未运行。",
                            )),
                    )
                    .child(
                        button_base(
                            "live-builtin-retry-inline",
                            if retrying {
                                t.tr("Retrying…", "重试中…")
                            } else {
                                t.tr("Try again", "重试")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(retrying, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_builtin_mcp_retry(cx);
                        })),
                    ),
            );
        }

        page = page
            .child(self.render_live_builtin_parts_list(&parts, cx))
            .children(self.render_live_builtin_agents_shelf(&builtin, cx))
            .child(self.render_other_apps_shelf(window, cx));

        page
    }

    #[allow(clippy::too_many_arguments)]
    fn render_builtin_preset_picker(
        &self,
        id_prefix: &'static str,
        current: Option<BuiltinPreset>,
        open: bool,
        can_edit: bool,
        on_toggle: impl Fn(&mut Self, bool, &mut gpui::Context<Self>) + 'static,
        on_select: impl Fn(&mut Self, BuiltinPreset, &mut gpui::Context<Self>) + Copy + 'static,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let label = current
            .map(|p| p.label(t))
            .unwrap_or_else(|| t.tr("Custom", "自定义"));

        let trigger = crate::ui::test_target(row(), id_prefix)
            .id(SharedString::from(format!("{id_prefix}-trigger")))
            .role(gpui::Role::Button)
            .aria_label(format!("{} {}", t.tr("Preset", "预设"), label))
            .flex_none()
            .h(px(28. * scale))
            .pl(px(10.))
            .pr(px(8.))
            .gap(px(5.))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(open, |el| el.bg(t.c("bg-hover")))
            .when(!can_edit, |el| el.opacity(0.5).cursor_default())
            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if can_edit {
                    on_toggle(this, !open, cx);
                }
            }))
            .text_size(px(13. * scale))
            .text_color(t.c("text-secondary"))
            .child(label)
            .child(icon("ArrowDown01Icon", 12., t.c("text-tertiary")));

        let mut anchor = div().relative().flex_none().child(trigger);
        if !open {
            return anchor;
        }

        let menu = col()
            .id(SharedString::from(format!("{id_prefix}-menu")))
            .occlude()
            .role(gpui::Role::Menu)
            .w(px(256. * scale))
            .p(px(5.))
            .rounded(px(12.))
            .bg(t.c("bg-raised"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(float_shadow(t))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(BuiltinPreset::ALL.into_iter().map(|preset| {
                let selected = current == Some(preset);
                let title = preset.label(t);
                let desc = preset.line(t);
                let item_id = SharedString::from(format!("{id_prefix}-{}", preset.id()));
                crate::ui::test_target(row(), &item_id)
                    .id(item_id)
                    .role(gpui::Role::MenuItem)
                    .aria_label(title)
                    .aria_selected(selected)
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(10.))
                    .justify_between()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .when(selected, |el| el.bg(t.c("shell-select")))
                    .when(!selected, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_select(this, preset, cx);
                    }))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13. * scale))
                                    .font_weight(if selected {
                                        text_medium(title)
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(t.c("fill-ink"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12. * scale))
                                    .line_height(px(16. * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(desc),
                            ),
                    )
                    .when(selected, |el| {
                        el.child(icon("Tick02Icon", 14., t.c("control-on")))
                    })
            }));

        anchor = anchor.child(
            div().absolute().top_full().right_0().child(
                gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .offset(gpui::point(px(0.), px(6.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(crate::ui::motion::enter(
                            menu,
                            SharedString::from(format!("{id_prefix}-enter")),
                            (0., -3.),
                            140,
                            t,
                        )),
                )
                .with_priority(30),
            ),
        );
        anchor
    }

    fn render_live_builtin_parts_list(
        &self,
        parts: &[BuiltinPart<'_>],
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let can_edit = self.can_edit_installed();
        let focus = self.live_settings.system.installed.group.as_deref();
        let token_unit = self.settings.usage_token_unit;

        installed_row_list(t).children(parts.iter().map(|part| {
            let meta = builtin_group_meta(part.id, t);
            let group_id = part.id.to_owned();
            let own = part.id != "plugins";
            let open = self.live_market.builtin_expanded_groups.contains(part.id);
            let focused = focus == Some(part.id);
            let on_count = part.tools.iter().filter(|tool| !tool.off).count();
            let total_count = part.tools.len();
            let all_bytes: u64 = part.tools.iter().map(|tool| tool_bytes(tool)).sum();
            let on_bytes: u64 = part
                .tools
                .iter()
                .filter(|tool| !tool.off)
                .map(|tool| tool_bytes(tool))
                .sum();
            let all_tokens = format_tokens_compact(tokens_of(all_bytes), t.zh, token_unit);
            let on_tokens = format_tokens_compact(tokens_of(on_bytes), t.zh, token_unit);

            let subtitle = if on_count == 0 {
                if t.zh {
                    format!("已关闭 · 每次会话约省 {all_tokens} tokens")
                } else {
                    format!("Off · saves about {all_tokens} tokens a session")
                }
            } else if on_count < total_count {
                if t.zh {
                    format!("{} · 已开 {on_count} / {total_count}", meta.desc)
                } else {
                    format!("{} · {on_count} of {total_count} on", meta.desc)
                }
            } else {
                meta.desc.to_owned()
            };

            let toggle_group_id = group_id.clone();
            let expand_group_id = group_id.clone();
            let header = crate::ui::test_target(row(), &format!("builtin-group-row-{}", part.id))
                .id(SharedString::from(format!(
                    "live-builtin-group-{}",
                    part.id
                )))
                .role(gpui::Role::Button)
                .aria_label(meta.title)
                .w_full()
                .min_h(px(60. * scale))
                .px(px(12.))
                .py(px(8.))
                .gap(px(12.))
                .rounded(px(10.))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .when(focused, |el| el.bg(t.c("bg-hover")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this
                        .live_market
                        .builtin_expanded_groups
                        .remove(&expand_group_id)
                    {
                        this.live_market
                            .builtin_expanded_groups
                            .insert(expand_group_id.clone());
                    }
                    if this.live_settings.system.installed.group.as_deref()
                        == Some(expand_group_id.as_str())
                    {
                        this.live_settings.system.installed.group = None;
                    }
                    cx.notify();
                }))
                .child(glyph_tile(meta.icon, t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            row()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(13.5 * scale))
                                        .line_height(px(19. * scale))
                                        .font_weight(text_medium(meta.title))
                                        .text_color(t.c("fill-ink"))
                                        .child(meta.title),
                                )
                                .when(open, |el| {
                                    el.child(icon("ArrowUp01Icon", 13., t.c("text-tertiary")))
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.5 * scale))
                                .line_height(px(17. * scale))
                                .text_color(t.c("text-secondary"))
                                .child(subtitle),
                        ),
                )
                .when(own, |el| {
                    let is_on = on_count > 0;
                    el.child(
                        crate::ui::test_target(row(), &format!("builtin-group-sw-{}", part.id))
                            .child(
                                toggle_switch(
                                    SharedString::from(format!("builtin-group-sw-{}", part.id)),
                                    is_on,
                                    t,
                                )
                                .aria_label(meta.title)
                                .when(!can_edit, |s| s.opacity(0.5).cursor_default())
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if this.can_edit_installed() {
                                            this.toggle_builtin_mcp_group(
                                                toggle_group_id.clone(),
                                                !is_on,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    )
                });

            let mut wrapper = col().w_full().child(header);
            if open {
                let note = builtin_group_runtime_note(part.id, t);
                let note_line = if on_count > 0 {
                    if t.zh {
                        format!("{note} {on_tokens} token")
                    } else {
                        format!("{note} {on_tokens} tokens")
                    }
                } else {
                    note.to_owned()
                };
                let guide_skill = if own { meta.guide_skill } else { None };

                let mut drawer = col()
                    .w_full()
                    .pl(px(52. * scale + 12.))
                    .pr(px(12.))
                    .pt(px(2.))
                    .pb(px(12.))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(6.))
                            .mb(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .line_height(px(18. * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(note_line),
                            )
                            .when_some(guide_skill, |el, skill_name| {
                                let open_skill = skill_name.to_owned();
                                el.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "builtin-guide-{}",
                                            part.id
                                        )))
                                        .role(gpui::Role::Button)
                                        .cursor_pointer()
                                        .text_size(px(12.5 * scale))
                                        .text_color(t.c("text-secondary"))
                                        .underline()
                                        .hover(|s| s.text_color(t.c("fill-ink")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_live_market_detail(
                                                LiveDetailTarget::BuiltinSkill(open_skill.clone()),
                                                cx,
                                            );
                                        }))
                                        .child(t.tr("View guide", "查看说明")),
                                )
                            }),
                    );

                for (idx, tool) in part.tools.iter().enumerate() {
                    let tool_tok =
                        format_tokens_compact(tokens_of(tool_bytes(tool)), t.zh, token_unit);
                    let tool_group = tool.group.clone();
                    let tool_name = tool.name.clone();
                    let tool_off = tool.off;
                    drawer = drawer.child(
                        row()
                            .w_full()
                            .min_h(px(44. * scale))
                            .gap(px(14.))
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .when(tool_off, |el| el.opacity(0.5))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(12.5 * scale))
                                            .line_height(px(17. * scale))
                                            .text_color(t.c("fill-ink"))
                                            .child(tool.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12. * scale))
                                            .line_height(px(16. * scale))
                                            .text_color(t.c("text-tertiary"))
                                            .child(tool.description.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .when(tool_off, |el| el.opacity(0.5))
                                    .text_size(px(12. * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(tool_tok),
                            )
                            .when(own, |el| {
                                el.child(
                                    toggle_switch(
                                        SharedString::from(format!(
                                            "builtin-tool-sw-{}",
                                            tool.name
                                        )),
                                        !tool_off,
                                        t,
                                    )
                                    .aria_label(tool.name.clone())
                                    .when(!can_edit, |s| s.opacity(0.5).cursor_default())
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if this.can_edit_installed() {
                                                this.toggle_builtin_mcp_tool(
                                                    tool_group.clone(),
                                                    tool_name.clone(),
                                                    tool_off,
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                            }),
                    );
                }

                wrapper = wrapper.child(drawer);
            }
            wrapper
        }))
    }

    /// Upstream `AgentsShelf` ("Who can use it"): one tray line per usable agent with its brand mark and switch.
    fn render_live_builtin_agents_shelf(
        &self,
        builtin: &LiveBuiltinMcp,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let can_edit = self.can_edit_installed();
        let off_agents: &[String] = self
            .live_market
            .builtin_off_agents
            .as_deref()
            .unwrap_or(&builtin.off_agents);

        let agents: Vec<LiveBuiltinMcpAgent> = if !self.live_market.builtin_agents.is_empty() {
            self.live_market.builtin_agents.clone()
        } else {
            self.live
                .as_ref()
                .map(|live| {
                    live.agents()
                        .iter()
                        .filter(|a| {
                            !matches!(a.state, Availability::Missing | Availability::Unavailable)
                        })
                        .map(|a| LiveBuiltinMcpAgent {
                            id: a.id.clone(),
                            name: a.name.clone(),
                            runs: !off_agents.iter().any(|off| off == &a.id),
                            active: None,
                            mcp_http: true,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        if agents.is_empty() {
            return None;
        }

        let mut tray = installed_tray(t);
        for (idx, agent) in agents.into_iter().enumerate() {
            if idx > 0 {
                tray = tray.child(installed_tray_divider(t));
            }
            let on = !off_agents.iter().any(|id| id == &agent.id);
            let takes_none = !agent.mcp_http;
            let helper: Option<String> = if takes_none {
                Some(if t.zh {
                    format!("{} 暂不支持 HTTP MCP。", agent.name)
                } else {
                    format!("{} does not support HTTP MCP.", agent.name)
                })
            } else if let Some(active) = agent.active
                && active != agent.runs
            {
                Some(if t.zh {
                    format!("将在下次启动 {} 时生效。", agent.name)
                } else {
                    format!("Applies the next time {} starts.", agent.name)
                })
            } else {
                None
            };
            let agent_id_toggle = agent.id.clone();
            let agent_name = agent.name.clone();

            tray = tray.child(
                row()
                    .w_full()
                    .min_h(px(40. * scale))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_none()
                            .w(px(17.))
                            .justify_center()
                            .child(agent_mark(&agent.id, 16., t)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13. * scale))
                                    .line_height(px(18. * scale))
                                    .font_weight(text_medium(&agent_name))
                                    .text_color(t.c("text-primary"))
                                    .child(agent_name.clone()),
                            )
                            .when_some(helper, |el, note| {
                                el.child(
                                    div()
                                        .text_size(px(12.5 * scale))
                                        .line_height(px(17. * scale))
                                        .text_color(t.c("text-secondary"))
                                        .child(note),
                                )
                            }),
                    )
                    .when(!takes_none, |el| {
                        el.child(
                            crate::ui::test_target(
                                row(),
                                &format!("builtin-agent-sw-{}", agent.id),
                            )
                            .child(
                                toggle_switch(
                                    SharedString::from(format!("builtin-agent-sw-{}", agent.id)),
                                    on,
                                    t,
                                )
                                .aria_label(agent_name)
                                .when(!can_edit, |s| s.opacity(0.5).cursor_default())
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if this.can_edit_installed() {
                                            this.toggle_builtin_mcp_agent(
                                                agent_id_toggle.clone(),
                                                !on,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                        )
                    }),
            );
        }

        Some(
            installed_shelf(
                t.tr("Who can use it", "谁能用"),
                Some(SharedString::from(t.tr(
                    "Turned off for an agent, its sessions get none of these tools.",
                    "为某个智能体关闭后，它的会话将拿不到这些工具。",
                ))),
                None,
                false,
                t,
            )
            .child(tray),
        )
    }

    /// Upstream Installed > All (`shows === 'all'`): grouped shelves per non-empty kind,
    /// read errors, Found elsewhere shelf, and Built in preview shelf.
    fn render_live_installed_all(
        &self,
        overview: &MarketOverview,
        looks_count: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut stack = col().w_full();
        let mut first_shelf = true;
        let mut has_user_things = false;

        // 1. MCP servers
        if !overview.mcp.servers.is_empty() {
            has_user_things = true;
            let list = installed_row_list(t).children(overview.mcp.servers.iter().enumerate().map(
                |(idx, server)| self.render_live_market_mcp_row(overview, server, idx > 0, cx),
            ));
            stack = stack.child(
                installed_shelf(
                    t.tr("MCP servers", "MCP 服务器"),
                    Some(SharedString::from(overview.mcp.servers.len().to_string())),
                    None,
                    first_shelf,
                    t,
                )
                .child(list),
            );
            first_shelf = false;
        }

        // 2. Skills (managed skills)
        if let Some(skills_rows) = self.managed_skill_list("", cx) {
            has_user_things = true;
            let cnt = self.installed_skill_count();
            stack = stack.child(
                installed_shelf(
                    t.tr("Skills", "技能"),
                    Some(SharedString::from(cnt.to_string())),
                    Some(
                        shelf_quiet_action(
                            "inst-all-manage-skills",
                            t.tr("Manage", "管理"),
                            t,
                            |this, window, cx| this.show_market_skills(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    ),
                    first_shelf,
                    t,
                )
                .child(skills_rows),
            );
            first_shelf = false;
        }

        // 3. Workflows
        if let Some(wf_rows) = self.managed_workflow_rows("", cx) {
            has_user_things = true;
            let cnt = self.installed_workflow_count().unwrap_or(0);
            stack = stack.child(
                installed_shelf(
                    t.tr("Workflows", "工作流"),
                    Some(SharedString::from(cnt.to_string())),
                    None,
                    first_shelf,
                    t,
                )
                .child(wf_rows),
            );
            first_shelf = false;
        }

        // 4. Plugins (native + Kettu plugins)
        let native_rows = self.render_live_native_plugin_rows(cx);
        let plugins_total = native_rows.len() + overview.plugins.installed.len();
        if plugins_total > 0 {
            has_user_things = true;
            let has_native = !native_rows.is_empty();
            let list = installed_row_list(t).children(native_rows).children(
                overview
                    .plugins
                    .installed
                    .iter()
                    .enumerate()
                    .map(|(idx, plugin)| {
                        self.render_live_market_plugin_row(plugin, has_native || idx > 0, cx)
                    }),
            );
            stack = stack.child(
                installed_shelf(
                    t.tr("Plugins", "插件"),
                    Some(SharedString::from(plugins_total.to_string())),
                    None,
                    first_shelf,
                    t,
                )
                .child(list),
            );
            first_shelf = false;
        }

        // 5. Appearance (only shown in All when user installed themes or avatar packs exist)
        if looks_count > 0 {
            has_user_things = true;
            stack = stack.child(
                installed_shelf(
                    t.tr("Appearance", "外观"),
                    Some(SharedString::from(looks_count.to_string())),
                    Some(
                        shelf_quiet_action(
                            "inst-all-looks-open",
                            t.tr("See all", "查看全部"),
                            t,
                            |this, _, cx| {
                                this.live_market.installed_filter = Some(InstalledFilter::Themes);
                                cx.notify();
                            },
                            cx,
                        )
                        .into_any_element(),
                    ),
                    first_shelf,
                    t,
                )
                .child(self.render_live_installed_looks_rows(false, cx)),
            );
            first_shelf = false;
        }

        if !has_user_things && !self.live_market.is_overview_loading() {
            stack = stack.child(render_installed_empty(
                None,
                t,
                |this, cx| {
                    this.live_market.space = Some(MarketSpace::Discover);
                    this.live_market.discover_kind = Some(MarketKindFilter::All);
                    cx.notify();
                },
                cx,
            ));
            first_shelf = false;
        }

        // Read trouble banners
        if overview.plugins.has_error {
            stack = stack.child(self.render_live_market_notice(
                t.tr("Some things couldn't be read", "有些内容没读到"),
                t.tr(
                    "Could not read installed plugins on this host.",
                    "无法读取宿主机插件列表。",
                ),
                Some(("live-inst-retry-plugins", t.tr("Try again", "重试"), false)),
                cx,
            ));
        }

        // Found elsewhere shelf
        if let Some(found) = self.render_live_found_shelf(overview, None, first_shelf, cx) {
            stack = stack.child(found);
            first_shelf = false;
        }

        // Built in shelf preview (first 7 groups + "All N" button)
        if let Some(builtin) = &overview.mcp.builtin {
            let parts = collect_builtin_parts(builtin);
            if !parts.is_empty() {
                let total = parts.len();
                let preview = &parts[..total.min(BUILTIN_GROUPS_FIRST)];
                let end = (total > BUILTIN_GROUPS_FIRST).then(|| {
                    let all_lbl = if t.zh {
                        format!("全部 {total} 项")
                    } else {
                        format!("All {total}")
                    };
                    shelf_quiet_action(
                        "inst-all-builtin-more",
                        all_lbl,
                        t,
                        |this, _, cx| {
                            this.live_market.installed_filter = Some(InstalledFilter::Builtin);
                            this.ensure_live_builtin_agents_loaded(cx);
                            cx.notify();
                        },
                        cx,
                    )
                    .into_any_element()
                });
                stack = stack.child(
                    installed_shelf(t.tr("Built in", "Kettu 内置"), None, end, first_shelf, t)
                        .child(self.render_live_builtin_parts_list(preview, cx)),
                );
            }
        }

        stack
    }

    fn render_live_installed_mcp(
        &self,
        overview: &MarketOverview,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut stack = col().w_full().gap(px(14.));
        if self.can_use_live_manual_mcp() && self.live_market.manual_mcp.open {
            stack = stack.child(self.render_live_manual_mcp_panel(cx));
        }
        if overview.mcp.insight_has_error {
            stack = stack.child(self.render_live_market_notice(
                t.tr(
                    "Could not read MCP server status",
                    "无法读取 MCP 服务器状态",
                ),
                t.tr(
                    "Retry to query the MCP router on this host.",
                    "请重试读取本机 MCP 路由器状态。",
                ),
                Some(("live-inst-retry-mcp", t.tr("Try again", "重试"), false)),
                cx,
            ));
        } else if overview.mcp.servers.is_empty() {
            stack = stack.child(render_installed_empty(
                Some(InstalledFilter::Mcp),
                t,
                |this, cx| {
                    this.live_market.space = Some(MarketSpace::Discover);
                    this.live_market.discover_kind = Some(MarketKindFilter::Mcp);
                    cx.notify();
                },
                cx,
            ));
        } else {
            let list = installed_row_list(t).children(overview.mcp.servers.iter().enumerate().map(
                |(idx, server)| self.render_live_market_mcp_row(overview, server, idx > 0, cx),
            ));
            stack = stack.child(list);
        }
        if let Some(found) =
            self.render_live_found_shelf(overview, Some(InstalledFilter::Mcp), false, cx)
        {
            stack = stack.child(found);
        }
        stack
    }

    fn render_live_installed_skills(
        &self,
        overview: &MarketOverview,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut stack = col().w_full();
        let managed = self.managed_skill_list("", cx);
        let mut any = false;

        if let Some(rows) = managed {
            any = true;
            stack = stack.child(
                col()
                    .w_full()
                    .gap(px(10.))
                    .child(row().w_full().justify_end().child(shelf_quiet_action(
                        "inst-skills-manage-btn",
                        t.tr("Manage skills", "管理技能"),
                        t,
                        |this, window, cx| this.show_market_skills(window, cx),
                        cx,
                    )))
                    .child(rows),
            );
        }

        if !overview.skills.builtin.is_empty() {
            let list =
                installed_row_list(t).children(overview.skills.builtin.iter().enumerate().map(
                    |(idx, skill)| self.render_live_market_builtin_skill_row(skill, idx > 0, cx),
                ));
            if !any {
                stack = stack.child(render_installed_empty(
                    Some(InstalledFilter::Skills),
                    t,
                    |this, cx| {
                        this.live_market.space = Some(MarketSpace::Discover);
                        this.live_market.discover_kind = Some(MarketKindFilter::Skills);
                        cx.notify();
                    },
                    cx,
                ));
            }
            stack = stack.child(
                installed_shelf(
                    t.tr("Built-in skills", "内置技能"),
                    Some(SharedString::from(
                        overview.skills.builtin.len().to_string(),
                    )),
                    None,
                    false,
                    t,
                )
                .child(list),
            );
        } else if !any {
            stack = stack.child(render_installed_empty(
                Some(InstalledFilter::Skills),
                t,
                |this, cx| {
                    this.live_market.space = Some(MarketSpace::Discover);
                    this.live_market.discover_kind = Some(MarketKindFilter::Skills);
                    cx.notify();
                },
                cx,
            ));
        }

        if let Some(found) =
            self.render_live_found_shelf(overview, Some(InstalledFilter::Skills), false, cx)
        {
            stack = stack.child(found);
        }

        stack
    }

    fn render_live_installed_workflows(
        &self,
        _overview: &MarketOverview,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        if let Some(rows) = self.managed_workflow_rows("", cx) {
            return col()
                .w_full()
                .gap(px(10.))
                .child(row().w_full().justify_end().child(shelf_quiet_action(
                    "inst-workflows-open-btn",
                    t.tr("Manage workflows", "管理工作流"),
                    t,
                    |this, window, cx| this.open_live_workflows(window, cx),
                    cx,
                )))
                .child(rows);
        }
        render_installed_empty(
            Some(InstalledFilter::Workflows),
            t,
            |this, cx| {
                this.live_market.space = Some(MarketSpace::Discover);
                this.live_market.discover_kind = Some(MarketKindFilter::Workflows);
                cx.notify();
            },
            cx,
        )
    }

    fn render_live_installed_plugins(
        &self,
        overview: &MarketOverview,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut stack = col().w_full().gap(px(14.));
        if overview.plugins.has_error {
            stack = stack.child(self.render_live_market_notice(
                t.tr("Some things couldn't be read", "有些内容没读到"),
                t.tr(
                    "Could not read installed plugins on this host.",
                    "无法读取宿主机插件列表。",
                ),
                Some(("live-inst-retry-plugins", t.tr("Try again", "重试"), false)),
                cx,
            ));
        }

        let native_rows = self.render_live_native_plugin_rows(cx);
        let has_native = !native_rows.is_empty();
        let total = native_rows.len() + overview.plugins.installed.len();

        if total == 0 && !overview.plugins.has_error {
            stack = stack.child(render_installed_empty(
                Some(InstalledFilter::Plugins),
                t,
                |this, cx| {
                    this.live_market.space = Some(MarketSpace::Discover);
                    this.live_market.discover_kind = Some(MarketKindFilter::Plugins);
                    cx.notify();
                },
                cx,
            ));
        } else if total > 0 {
            let list = installed_row_list(t).children(native_rows).children(
                overview
                    .plugins
                    .installed
                    .iter()
                    .enumerate()
                    .map(|(idx, plugin)| {
                        self.render_live_market_plugin_row(plugin, has_native || idx > 0, cx)
                    }),
            );
            stack = stack.child(list);
        }

        if !self.is_remote_workspace() {
            let quiet_tools = row()
                .w_full()
                .flex_wrap()
                .justify_end()
                .gap(px(4.))
                .child(shelf_quiet_action(
                    "inst-plugins-resources-mgr",
                    t.tr("Plugin resources", "插件资源"),
                    t,
                    |this, _, cx| {
                        this.live_market.extension_panel = Some(ExtensionPanel::Resources);
                        this.ensure_market_contributions_loaded(cx);
                        cx.notify();
                    },
                    cx,
                ))
                .child(shelf_quiet_action(
                    "inst-plugins-slots-mgr",
                    t.tr("Plugin entries", "插件入口"),
                    t,
                    |this, _, cx| {
                        this.live_market.extension_panel = Some(ExtensionPanel::Slots);
                        cx.notify();
                    },
                    cx,
                ))
                .child(shelf_quiet_action(
                    "inst-plugins-native-mgr",
                    t.tr("Native extensions", "原生扩展"),
                    t,
                    |this, window, cx| {
                        this.live_market.extension_panel = Some(ExtensionPanel::Native);
                        this.open_market_nativeext(window, cx);
                    },
                    cx,
                ))
                .child(shelf_quiet_action(
                    "inst-plugins-pages-mgr",
                    t.tr("Plugin pages", "插件页面"),
                    t,
                    |this, window, cx| this.open_market_views_list(window, cx),
                    cx,
                ));
            stack = stack.child(quiet_tools);
        }

        if let Some(found) =
            self.render_live_found_shelf(overview, Some(InstalledFilter::Plugins), false, cx)
        {
            stack = stack.child(found);
        }

        stack
    }

    fn render_live_native_plugin_rows(&self, cx: &mut gpui::Context<Self>) -> Vec<AnyElement> {
        if self.is_remote_workspace() {
            return Vec::new();
        }
        let Some(ov) = self.live_market.nativeext.overview.as_ref() else {
            return Vec::new();
        };
        let t = self.theme;
        let scale = t.ui_scale();
        let mut rows = Vec::new();
        for plugin in ov
            .native_plugins
            .iter()
            .filter(|p| p.install_state != "not-installed")
        {
            let idx = rows.len();
            let plugin_id = plugin.id.clone();
            let title = if plugin.title.is_empty() {
                plugin.id.clone()
            } else {
                plugin.title.clone()
            };
            let maker = if plugin.official {
                "Kettu".to_owned()
            } else if !plugin.publisher.is_empty() {
                plugin.publisher.clone()
            } else {
                t.tr("Local", "本机").to_owned()
            };
            let status_text = if plugin.install_state != "installed" {
                t.tr("Installing", "正在安装").to_owned()
            } else if !plugin.enabled {
                t.tr("Off", "已停用").to_owned()
            } else if plugin.update_available {
                if let Some(ver) = &plugin.latest_version {
                    if t.zh {
                        format!("{ver} 可以更新")
                    } else {
                        format!("{ver} is out")
                    }
                } else {
                    t.tr("A newer version is out", "有新版本").to_owned()
                }
            } else {
                t.tr("On", "已启用").to_owned()
            };
            let dot_color = if plugin.install_state != "installed" || plugin.update_available {
                t.c("control-on")
            } else if !plugin.enabled {
                t.c("text-tertiary")
            } else {
                t.c("success")
            };
            let row_el = row()
                .id(SharedString::from(format!(
                    "live-native-inst-{}",
                    plugin.id
                )))
                .role(gpui::Role::Button)
                .aria_label(title.clone())
                .w_full()
                .min_h(px(60. * scale))
                .px(px(12.))
                .py(px(8.))
                .gap(px(12.))
                .rounded(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.live_market.extension_panel = Some(ExtensionPanel::Native);
                    this.open_market_nativeext_plugin(plugin_id.clone(), window, cx);
                }))
                .child(item_tile_sized(TileBrand::RemoteDesktop, 40., t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.5 * scale))
                                .font_weight(text_medium(&title))
                                .text_color(t.c("fill-ink"))
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.5 * scale))
                                .text_color(t.c("text-tertiary"))
                                .child(maker),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(7.))
                        .child(div().size(px(6.)).rounded_full().bg(dot_color))
                        .child(
                            div()
                                .text_size(px(12.5 * scale))
                                .text_color(t.c("text-secondary"))
                                .child(status_text),
                        ),
                )
                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
                .into_any_element();
            rows.push(row_el);
        }
        rows
    }

    /// Upstream `LooksList` ("Looks"): active theme hero + other themes + Bot avatar packs.
    fn render_live_installed_looks(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        if self.is_remote_workspace() {
            return render_installed_empty(
                Some(InstalledFilter::Themes),
                t,
                |this, cx| {
                    this.live_market.space = Some(MarketSpace::Discover);
                    this.live_market.discover_kind = Some(MarketKindFilter::All);
                    cx.notify();
                },
                cx,
            );
        }

        let summaries = self.settings.installed_theme_summaries();
        let active = summaries.iter().find(|s| s.active);
        let others: Vec<&InstalledThemeSummary> = summaries.iter().filter(|s| !s.active).collect();
        let mut stack = col().w_full();

        if let Some(in_use) = active {
            let desc = in_use
                .description
                .clone()
                .unwrap_or_else(|| t.tr("Built in", "内置").to_owned());
            let hero = row()
                .w_full()
                .flex_wrap()
                .gap(px(20.))
                .p(px(18.))
                .rounded(px(14.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(theme_swatch(in_use, 88., t))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(200.))
                        .gap(px(6.))
                        .child(row().child(status_pill(
                            t,
                            if in_use.tweaked {
                                t.tr("In use · adjusted", "使用中 · 已微调")
                            } else {
                                t.tr("In use", "使用中")
                            },
                            PillTone::Accent,
                        )))
                        .child(
                            div()
                                .text_size(px(18. * scale))
                                .line_height(px(24. * scale))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("fill-ink"))
                                .child(in_use.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(13. * scale))
                                .line_height(px(19. * scale))
                                .text_color(t.c("text-secondary"))
                                .child(desc),
                        )
                        .child(
                            row().mt(px(6.)).gap(px(8.)).child(
                                button_base(
                                    "inst-theme-customize",
                                    t.tr("Customize", "定制"),
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_appearance_themes(window, cx);
                                    },
                                )),
                            ),
                        ),
                );
            stack = stack.child(hero);
        }

        if !others.is_empty() {
            let list = installed_row_list(t).children(others.into_iter().enumerate().map(
                |(idx, theme)| {
                    let choose_id = theme.id.clone();
                    let status = if theme.tweaked {
                        t.tr("Adjusted", "已微调")
                    } else if theme.is_builtin {
                        t.tr("Built in", "内置")
                    } else {
                        t.tr("Installed", "已安装")
                    };
                    let sub = match (&theme.author, &theme.version) {
                        (Some(a), Some(v)) => format!("{a} · v{v}"),
                        (Some(a), None) => a.clone(),
                        (None, Some(v)) => format!("{status} · v{v}"),
                        (None, None) => status.to_owned(),
                    };
                    row()
                        .id(SharedString::from(format!("inst-theme-row-{}", theme.id)))
                        .w_full()
                        .min_h(px(60. * scale))
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(12.))
                        .rounded(px(10.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(theme_swatch(theme, 40., t))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.5 * scale))
                                        .font_weight(text_medium(&theme.name))
                                        .text_color(t.c("fill-ink"))
                                        .child(theme.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5 * scale))
                                        .text_color(t.c("text-tertiary"))
                                        .child(sub),
                                ),
                        )
                        .child(
                            button_base(
                                SharedString::from(format!("inst-theme-use-{}", theme.id)),
                                t.tr("Use", "使用"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.choose_installed_theme(choose_id.clone(), cx);
                                },
                            )),
                        )
                },
            ));
            stack = stack.child(
                installed_shelf(t.tr("Other themes", "其他主题"), None, None, false, t).child(list),
            );
        }

        if !self.live_bots.avatar_packs.is_empty() {
            let list =
                installed_row_list(t).children(self.live_bots.avatar_packs.iter().enumerate().map(
                    |(idx, pack)| {
                        let chars = pack.avatars.len();
                        let note = if t.zh {
                            format!("{chars} 个角色")
                        } else {
                            format!("{chars} characters")
                        };
                        row()
                            .id(SharedString::from(format!("inst-pack-row-{}", pack.id)))
                            .w_full()
                            .min_h(px(60. * scale))
                            .px(px(12.))
                            .py(px(8.))
                            .gap(px(12.))
                            .rounded(px(10.))
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(glyph_tile("ArtificialIntelligence04Icon", t))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.5 * scale))
                                            .font_weight(text_medium(&pack.name))
                                            .text_color(t.c("fill-ink"))
                                            .child(pack.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5 * scale))
                                            .text_color(t.c("text-tertiary"))
                                            .child(note),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Bot avatars", "Bot 头像")),
                            )
                    },
                ));
            stack = stack.child(
                installed_shelf(t.tr("Bot avatars", "Bot 头像"), None, None, false, t).child(list),
            );
        }

        stack
    }

    fn render_live_installed_looks_rows(
        &self,
        include_builtin: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let themes: Vec<InstalledThemeSummary> = self
            .settings
            .installed_theme_summaries()
            .into_iter()
            .filter(|s| include_builtin || !s.is_builtin)
            .collect();
        let mut list = installed_row_list(t);
        let mut idx = 0usize;
        for theme in themes {
            let choose_id = theme.id.clone();
            let active = theme.active;
            list = list.child(
                row()
                    .id(SharedString::from(format!("inst-all-theme-{}", theme.id)))
                    .w_full()
                    .min_h(px(60. * scale))
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(12.))
                    .rounded(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(theme_swatch(&theme, 40., t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5 * scale))
                                    .font_weight(text_medium(&theme.name))
                                    .text_color(t.c("fill-ink"))
                                    .child(theme.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Theme", "主题")),
                            ),
                    )
                    .child(if active {
                        row()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(t.c("success")))
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("In use", "使用中")),
                            )
                            .into_any_element()
                    } else {
                        button_base(
                            SharedString::from(format!("inst-all-theme-use-{}", theme.id)),
                            t.tr("Use", "使用"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_installed_theme(choose_id.clone(), cx);
                        }))
                        .into_any_element()
                    }),
            );
            idx += 1;
        }
        for pack in &self.live_bots.avatar_packs {
            list = list.child(
                row()
                    .id(SharedString::from(format!("inst-all-pack-{}", pack.id)))
                    .w_full()
                    .min_h(px(60. * scale))
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(12.))
                    .rounded(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(glyph_tile("ArtificialIntelligence04Icon", t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5 * scale))
                                    .font_weight(text_medium(&pack.name))
                                    .text_color(t.c("fill-ink"))
                                    .child(pack.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Bot avatars", "Bot 头像")),
                            ),
                    ),
            );
            idx += 1;
        }
        list
    }

    /// Upstream `FoundShelf` ("Found elsewhere"): external agent plugins/skills with "Import all".
    fn render_live_found_shelf(
        &self,
        overview: &MarketOverview,
        only: Option<InstalledFilter>,
        first: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let show_skills = matches!(only, None | Some(InstalledFilter::Skills));
        let show_plugins = matches!(only, None | Some(InstalledFilter::Plugins));

        let skills = if show_skills {
            overview.skills.own.as_slice()
        } else {
            &[]
        };
        let plugins = if show_plugins {
            overview.plugins.own.as_slice()
        } else {
            &[]
        };

        if skills.is_empty() && plugins.is_empty() {
            if show_plugins && overview.remote.own_plugins == RemoteSourceState::Loading {
                return Some(installed_shelf(
                    t.tr("Found elsewhere", "在别处发现的"),
                    Some(SharedString::from(t.tr(
                        "Checking agents' own folders…",
                        "正在检查智能体自己的目录…",
                    ))),
                    None,
                    first,
                    t,
                ));
            }
            if show_plugins
                && (overview.remote.own_plugins == RemoteSourceState::Error
                    || overview.plugins.own_has_error)
            {
                return Some(self.render_market_remote_retry_row(
                    "retry-own-plugins-found",
                    t.tr(
                        "Could not read external CLI plugins.",
                        "无法读取外部智能体 CLI 插件列表。",
                    ),
                    RemoteSource::OwnPlugins,
                    cx,
                ));
            }
            return None;
        }

        let mut list = installed_row_list(t);
        let mut idx = 0usize;
        for skill in skills {
            let skill_sub = if !skill.description.is_empty() {
                skill.description.clone()
            } else if skill.from_plugin {
                format!("{} · {}", skill.name, t.tr("From plugin", "来自插件"))
            } else {
                skill.name.clone()
            };
            list = list.child(
                row()
                    .w_full()
                    .min_h(px(60. * scale))
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(12.))
                    .rounded(px(10.))
                    .when(!skill.enabled, |el| el.opacity(0.6))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(item_tile_sized(TileBrand::ReviewViolet, 40., t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5 * scale))
                                    .font_weight(text_medium(&skill.title))
                                    .text_color(t.c("fill-ink"))
                                    .child(skill.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(skill_sub),
                            ),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.))
                            .child(agent_mark(&skill.agent_id, 14., t))
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(skill.agent_id.clone()),
                            ),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("found-skill-import-{idx}")),
                            t.tr("Import", "导入"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_market_import_agents(cx);
                        })),
                    ),
            );
            idx += 1;
        }

        for plugin in plugins {
            let plugin_sub = match &plugin.version {
                Some(ver) => format!("{} · {} · v{ver}", plugin.harness, plugin.scope),
                None => format!("{} · {}", plugin.harness, plugin.scope),
            };
            list = list.child(
                row()
                    .w_full()
                    .min_h(px(60. * scale))
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(12.))
                    .rounded(px(10.))
                    .when(!plugin.enabled, |el| el.opacity(0.6))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(glyph_tile("PuzzleIcon", t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5 * scale))
                                    .font_weight(text_medium(&plugin.id))
                                    .text_color(t.c("fill-ink"))
                                    .child(plugin.id.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-tertiary"))
                                    .child(plugin_sub),
                            ),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.))
                            .child(agent_mark(&plugin.agent_id, 14., t))
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(plugin.agent_id.clone()),
                            ),
                    ),
            );
            idx += 1;
        }

        let end = Some(
            button_base(
                "found-import-all",
                t.tr("Import all", "全部导入"),
                None,
                BtnVariant::Secondary,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| this.open_market_import_agents(cx)))
            .into_any_element(),
        );

        Some(
            installed_shelf(
                t.tr("Found elsewhere", "在别处发现的"),
                Some(SharedString::from(
                    t.tr("In your agents' own folders", "在智能体自己的目录里"),
                )),
                end,
                first,
                t,
            )
            .child(list),
        )
    }

    // -- Demo / Offline Installed & Built-in Page ------------------------------

    pub(super) fn render_demo_installed_view(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let filter = self.catalog.installed_filter;
        let installed: Vec<&MarketItem> = self
            .catalog
            .market_items
            .iter()
            .filter(|it| it.installed)
            .collect();

        let mcp_cnt = installed
            .iter()
            .filter(|it| it.kind == MarketKind::Mcp)
            .count();
        let skills_cnt = installed
            .iter()
            .filter(|it| it.kind == MarketKind::Skill)
            .count();
        let wf_cnt = installed
            .iter()
            .filter(|it| it.kind == MarketKind::Workflow)
            .count();
        let plugins_cnt = installed
            .iter()
            .filter(|it| it.kind == MarketKind::Plugin)
            .count();
        let themes_cnt: usize = 0;
        let cards_cnt: usize = 0;

        let subtitle = t.tr(
            "Everything your agents and Kettu can use on this computer.",
            "这台电脑上，智能体和 Kettu 能用的东西都在这里。",
        );

        let count_for = |f: InstalledFilter| -> Option<usize> {
            match f {
                InstalledFilter::All | InstalledFilter::Builtin => None,
                InstalledFilter::Mcp => Some(mcp_cnt),
                InstalledFilter::Skills => Some(skills_cnt),
                InstalledFilter::Workflows => Some(wf_cnt),
                InstalledFilter::Plugins => Some(plugins_cnt),
                InstalledFilter::Themes => Some(themes_cnt),
                InstalledFilter::Cards => Some(cards_cnt),
            }
        };

        let chips = row().flex_1().min_w_0().flex_wrap().gap(px(6.)).children(
            InstalledFilter::CHIPS.into_iter().map(|f| {
                let selected = filter == f;
                let id = SharedString::from(format!("demo-inst-chip-{}", f.test_id()));
                render_filter_chip_with_dot(
                    id,
                    f.label(t),
                    count_for(f),
                    None,
                    None,
                    selected,
                    t,
                    move |this, cx| {
                        this.catalog.installed_filter = if this.catalog.installed_filter == f {
                            InstalledFilter::All
                        } else {
                            f
                        };
                        this.catalog.builtin_preset_menu_open = false;
                        cx.notify();
                    },
                    cx,
                )
            }),
        );

        let bar_end = render_filter_bar_end(
            "demo-inst",
            0,
            0,
            self.catalog.inbox_drawer_open,
            false,
            t.tr("Checked just now", "刚刚检查过").to_owned(),
            t,
            |this, cx| {
                this.catalog.inbox_drawer_open = !this.catalog.inbox_drawer_open;
                cx.notify();
            },
            |this, cx| {
                this.notice(
                    this.theme
                        .tr("Checked installed extensions.", "已检查已安装扩展状态。"),
                    cx,
                );
            },
            cx,
        );

        let filter_bar = row()
            .w_full()
            .min_h(px(52. * t.ui_scale()))
            .mt(px(8.))
            .mb(px(6.))
            .gap(px(12.))
            .items_center()
            .child(chips)
            .child(bar_end);

        let content: Div = match filter {
            InstalledFilter::Builtin => self.render_demo_builtin_page(cx),
            InstalledFilter::Cards => col().w_full().child(render_builtin_cards_shelf(t)),
            InstalledFilter::Themes => self.render_live_installed_looks(cx),
            InstalledFilter::All => {
                let mut stack = col().w_full();
                let mut first = true;
                for (kind, label) in [
                    (MarketKind::Mcp, t.tr("MCP servers", "MCP 服务器")),
                    (MarketKind::Skill, t.tr("Skills", "技能")),
                    (MarketKind::Workflow, t.tr("Workflows", "工作流")),
                    (MarketKind::Plugin, t.tr("Plugins", "插件")),
                ] {
                    let list: Vec<&MarketItem> = installed
                        .iter()
                        .copied()
                        .filter(|it| it.kind == kind)
                        .collect();
                    if list.is_empty() {
                        continue;
                    }
                    let count = list.len();
                    let rows = installed_row_list(t).children(
                        list.into_iter()
                            .enumerate()
                            .map(|(i, it)| self.render_demo_installed_row(it, i > 0, cx)),
                    );
                    stack = stack.child(
                        installed_shelf(
                            label,
                            Some(SharedString::from(count.to_string())),
                            None,
                            first,
                            t,
                        )
                        .child(rows),
                    );
                    first = false;
                }
                if first {
                    stack = stack.child(render_installed_empty(
                        None,
                        t,
                        |this, cx| {
                            this.catalog.market_space = MarketSpace::Discover;
                            this.catalog.discover_kind = MarketKindFilter::All;
                            cx.notify();
                        },
                        cx,
                    ));
                    first = false;
                }
                let demo_groups = demo_builtin_groups();
                let total = demo_groups.len();
                let all_lbl = if t.zh {
                    format!("全部 {total} 项")
                } else {
                    format!("All {total}")
                };
                let end = Some(
                    shelf_quiet_action(
                        "demo-inst-all-builtin",
                        all_lbl,
                        t,
                        |this, _, cx| {
                            this.catalog.installed_filter = InstalledFilter::Builtin;
                            cx.notify();
                        },
                        cx,
                    )
                    .into_any_element(),
                );
                stack.child(
                    installed_shelf(t.tr("Built in", "Kettu 内置"), None, end, first, t).child(
                        self.render_demo_builtin_list(
                            &demo_groups[..BUILTIN_GROUPS_FIRST.min(total)],
                            cx,
                        ),
                    ),
                )
            }
            kind_filter => {
                let list: Vec<&MarketItem> = installed
                    .into_iter()
                    .filter(|it| kind_filter.matches(it.kind))
                    .collect();
                if list.is_empty() {
                    render_installed_empty(
                        Some(kind_filter),
                        t,
                        move |this, cx| {
                            this.catalog.market_space = MarketSpace::Discover;
                            this.catalog.discover_kind = match kind_filter {
                                InstalledFilter::Mcp => MarketKindFilter::Mcp,
                                InstalledFilter::Skills => MarketKindFilter::Skills,
                                InstalledFilter::Workflows => MarketKindFilter::Workflows,
                                InstalledFilter::Plugins => MarketKindFilter::Plugins,
                                _ => MarketKindFilter::All,
                            };
                            cx.notify();
                        },
                        cx,
                    )
                } else {
                    installed_row_list(t).children(
                        list.into_iter()
                            .enumerate()
                            .map(|(i, it)| self.render_demo_installed_row(it, i > 0, cx)),
                    )
                }
            }
        };

        col()
            .w_full()
            .child(render_market_page_head(
                t.tr("Installed", "已安装"),
                Some(SharedString::from(subtitle)),
                None,
                t,
            ))
            .child(filter_bar)
            .child(content)
    }

    fn render_demo_installed_row(
        &self,
        it: &MarketItem,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let id_open = it.id.to_owned();
        let id_toggle = it.id.to_owned();
        let name = it.name(t);
        let enabled = it.enabled;
        row()
            .id(SharedString::from(format!("demo-inst-row-{}", it.id)))
            .role(gpui::Role::Button)
            .aria_label(name)
            .w_full()
            .min_h(px(60. * scale))
            .px(px(12.))
            .py(px(8.))
            .gap(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.catalog.market_view = MarketSubView::ItemDetail(id_open.clone());
                cx.notify();
            }))
            .child(
                div()
                    .when(!enabled, |el| el.opacity(0.5))
                    .child(item_tile_sized(it.tile, 40., t)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .when(!enabled, |el| el.opacity(0.5))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5 * scale))
                            .font_weight(text_medium(name))
                            .text_color(t.c("fill-ink"))
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5 * scale))
                            .text_color(t.c("text-tertiary"))
                            .child(it.publisher),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(7.))
                    .child(div().size(px(6.)).rounded_full().bg(if enabled {
                        t.c("success")
                    } else {
                        t.c("text-tertiary")
                    }))
                    .child(
                        div()
                            .text_size(px(12.5 * scale))
                            .text_color(t.c("text-secondary"))
                            .child(if enabled {
                                t.tr("On", "已启用")
                            } else {
                                t.tr("Off", "已停用")
                            }),
                    ),
            )
            .child(
                toggle_switch(
                    SharedString::from(format!("demo-inst-sw-{}", it.id)),
                    enabled,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(item) = this
                        .catalog
                        .market_items
                        .iter_mut()
                        .find(|m| m.id == id_toggle)
                    {
                        item.enabled = !item.enabled;
                        cx.notify();
                    }
                })),
            )
    }

    fn render_demo_builtin_page(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let groups = demo_builtin_groups();
        let available: BTreeSet<&str> = groups.iter().map(|g| g.id).collect();
        let disabled: Vec<String> = self
            .catalog
            .builtin_disabled_groups
            .iter()
            .cloned()
            .collect();
        let preset = match_builtin_preset(&disabled, &[], &available);

        let on_tokens: u64 = groups
            .iter()
            .filter(|g| !self.catalog.builtin_disabled_groups.contains(g.id))
            .map(|g| g.tokens)
            .sum();
        let upfront = on_tokens.min(3_190);
        let later = on_tokens.saturating_sub(upfront);
        let first_txt = format_tokens_compact(upfront, t.zh, self.settings.usage_token_unit);
        let later_txt = format_tokens_compact(later, t.zh, self.settings.usage_token_unit);
        let intro_line = if t.zh {
            format!(
                "这些能力不用装，智能体直接就能用。用不到的可以关掉，省一点上下文。一开始占 {first_txt} token，用到时再读 {later_txt}。"
            )
        } else {
            format!(
                "Your agents have these from the start. Turn off what you don't need to save some context. {first_txt} tokens now, {later_txt} more in use."
            )
        };

        let preset_picker = self.render_builtin_preset_picker(
            "demo-builtin-preset",
            preset,
            self.catalog.builtin_preset_menu_open,
            true,
            |this, open, cx| {
                this.catalog.builtin_preset_menu_open = open;
                cx.notify();
            },
            |this, chosen, cx| {
                this.catalog.builtin_preset_menu_open = false;
                this.catalog.builtin_disabled_groups = chosen
                    .disabled_groups()
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                cx.notify();
            },
            cx,
        );

        let head = row()
            .w_full()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .mb(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(2.))
                    .text_size(px(13. * scale))
                    .line_height(px(19. * scale))
                    .text_color(t.c("text-secondary"))
                    .child(intro_line),
            )
            .child(preset_picker);

        // Agents shelf ("Who can use it")
        let mut agents_tray = installed_tray(t);
        for (idx, &(mark, on)) in self.catalog.builtin_kettu_agents.iter().enumerate() {
            if idx > 0 {
                agents_tray = agents_tray.child(installed_tray_divider(t));
            }
            let agent_id = match mark {
                "ClaudeMark" => "claude-code",
                "CodexMark" => "codex",
                _ => "opencode",
            };
            let name = agent_display_name(mark);
            agents_tray = agents_tray.child(
                row()
                    .w_full()
                    .min_h(px(40. * scale))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_none()
                            .w(px(17.))
                            .justify_center()
                            .child(agent_mark(agent_id, 16., t)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13. * scale))
                            .font_weight(text_medium(name))
                            .text_color(t.c("text-primary"))
                            .child(name),
                    )
                    .child(
                        toggle_switch(
                            SharedString::from(format!("demo-builtin-agent-{idx}")),
                            on,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.catalog.builtin_kettu_agents[idx].1 =
                                !this.catalog.builtin_kettu_agents[idx].1;
                            cx.notify();
                        })),
                    ),
            );
        }

        // Other apps shelf ("Other apps on this computer")
        let ext_on = self.catalog.builtin_external_enabled;
        let cli_on = self.catalog.builtin_cli_enabled;
        let other_tray = installed_tray(t)
            .child(
                row()
                    .w_full()
                    .min_h(px(40. * scale))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_none()
                            .w(px(17.))
                            .justify_center()
                            .child(icon("Share01Icon", 17., t.c("text-tertiary"))),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13. * scale))
                                    .font_weight(text_medium(t.tr(
                                        "Let other apps use these tools",
                                        "允许其他应用使用这些工具",
                                    )))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Let other apps use these tools",
                                        "允许其他应用使用这些工具",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Claude Desktop, Cursor and other MCP clients could then drive your sessions and artifacts.",
                                        "开启后，Claude Desktop、Cursor 等本机 MCP 客户端即可驱动你的会话与产物。",
                                    )),
                            ),
                    )
                    .child(
                        toggle_switch("demo-builtin-ext-sw", ext_on, t).on_click(cx.listener(
                            |this, _, _, cx| {
                                cx.stop_propagation();
                                this.catalog.builtin_external_enabled =
                                    !this.catalog.builtin_external_enabled;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(installed_tray_divider(t))
            .child(
                row()
                    .w_full()
                    .min_h(px(40. * scale))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_none()
                            .w(px(17.))
                            .justify_center()
                            .child(icon("CommandLineIcon", 17., t.c("text-tertiary"))),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13. * scale))
                                    .font_weight(text_medium(t.tr("Command line", "命令行")))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Command line", "命令行")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5 * scale))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Scripts and other tools on this computer could start sessions in your projects with a command.",
                                        "开启后，本机的脚本和其他工具可以用命令在你的项目里新建会话。",
                                    )),
                            ),
                    )
                    .child(
                        toggle_switch("demo-builtin-cli-sw", cli_on, t).on_click(cx.listener(
                            |this, _, _, cx| {
                                cx.stop_propagation();
                                this.catalog.builtin_cli_enabled = !this.catalog.builtin_cli_enabled;
                                cx.notify();
                            },
                        )),
                    ),
            );

        col()
            .w_full()
            .child(head)
            .child(self.render_demo_builtin_list(&groups, cx))
            .child(
                installed_shelf(
                    t.tr("Who can use it", "谁能用"),
                    Some(SharedString::from(t.tr(
                        "Turned off for an agent, its sessions get none of these tools.",
                        "为某个智能体关闭后，它的会话将拿不到这些工具。",
                    ))),
                    None,
                    false,
                    t,
                )
                .child(agents_tray),
            )
            .child(
                installed_shelf(
                    t.tr("Other apps on this computer", "本机其他应用"),
                    None,
                    None,
                    false,
                    t,
                )
                .child(other_tray),
            )
    }

    fn render_demo_builtin_list(
        &self,
        groups: &[DemoBuiltinGroup],
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        installed_row_list(t).children(groups.iter().map(|group| {
            let meta = builtin_group_meta(group.id, t);
            let id_toggle = group.id.to_owned();
            let id_expand = group.id.to_owned();
            let is_on = !self.catalog.builtin_disabled_groups.contains(group.id);
            let open = self.catalog.builtin_expanded_groups.contains(group.id);
            let tok_txt = format_tokens_compact(group.tokens, t.zh, self.settings.usage_token_unit);
            let subtitle = if !is_on {
                if t.zh {
                    format!("已关闭 · 每次会话约省 {tok_txt} tokens")
                } else {
                    format!("Off · saves about {tok_txt} tokens a session")
                }
            } else {
                meta.desc.to_owned()
            };

            let header = crate::ui::test_target(row(), &format!("demo-builtin-group-{}", group.id))
                .id(SharedString::from(format!(
                    "demo-builtin-group-{}",
                    group.id
                )))
                .role(gpui::Role::Button)
                .aria_label(meta.title)
                .w_full()
                .min_h(px(60. * scale))
                .px(px(12.))
                .py(px(8.))
                .gap(px(12.))
                .rounded(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.catalog.builtin_expanded_groups.remove(&id_expand) {
                        this.catalog
                            .builtin_expanded_groups
                            .insert(id_expand.clone());
                    }
                    cx.notify();
                }))
                .child(glyph_tile(meta.icon, t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            row()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(13.5 * scale))
                                        .line_height(px(19. * scale))
                                        .font_weight(text_medium(meta.title))
                                        .text_color(t.c("fill-ink"))
                                        .child(meta.title),
                                )
                                .when(open, |el| {
                                    el.child(icon("ArrowUp01Icon", 13., t.c("text-tertiary")))
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.5 * scale))
                                .line_height(px(17. * scale))
                                .text_color(t.c("text-secondary"))
                                .child(subtitle),
                        ),
                )
                .child(
                    crate::ui::test_target(row(), &format!("demo-builtin-sw-{}", group.id)).child(
                        toggle_switch(
                            SharedString::from(format!("demo-builtin-sw-{}", group.id)),
                            is_on,
                            t,
                        )
                        .aria_label(meta.title)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.catalog.builtin_disabled_groups.remove(&id_toggle) {
                                this.catalog
                                    .builtin_disabled_groups
                                    .insert(id_toggle.clone());
                            }
                            cx.notify();
                        })),
                    ),
                );

            let mut wrap = col().w_full().child(header);
            if open {
                let note = builtin_group_runtime_note(group.id, t);
                wrap = wrap.child(
                    col()
                        .w_full()
                        .pl(px(52. * scale + 12.))
                        .pr(px(12.))
                        .pt(px(2.))
                        .pb(px(12.))
                        .child(
                            div()
                                .text_size(px(12.5 * scale))
                                .line_height(px(18. * scale))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("{note} · {tok_txt} tokens")),
                        ),
                );
            }
            wrap
        }))
    }
}

struct DemoBuiltinGroup {
    id: &'static str,
    tokens: u64,
}

fn demo_builtin_groups() -> Vec<DemoBuiltinGroup> {
    vec![
        DemoBuiltinGroup {
            id: "artifacts",
            tokens: 4_800,
        },
        DemoBuiltinGroup {
            id: "sessions",
            tokens: 3_600,
        },
        DemoBuiltinGroup {
            id: "browser",
            tokens: 4_400,
        },
        DemoBuiltinGroup {
            id: "terminal",
            tokens: 2_600,
        },
        DemoBuiltinGroup {
            id: "computer",
            tokens: 3_400,
        },
        DemoBuiltinGroup {
            id: "routines",
            tokens: 2_100,
        },
        DemoBuiltinGroup {
            id: "bots",
            tokens: 2_900,
        },
        DemoBuiltinGroup {
            id: "workflows",
            tokens: 1_900,
        },
        DemoBuiltinGroup {
            id: "memory",
            tokens: 1_800,
        },
        DemoBuiltinGroup {
            id: "marketplace",
            tokens: 2_300,
        },
        DemoBuiltinGroup {
            id: "genui",
            tokens: 1_200,
        },
        DemoBuiltinGroup {
            id: "plan",
            tokens: 1_100,
        },
        DemoBuiltinGroup {
            id: "mcp",
            tokens: 1_500,
        },
        DemoBuiltinGroup {
            id: "settings",
            tokens: 1_200,
        },
        DemoBuiltinGroup {
            id: "ssh",
            tokens: 1_400,
        },
        DemoBuiltinGroup {
            id: "reports",
            tokens: 285,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tool(
        name: &str,
        group: &str,
        bytes: u64,
        off: bool,
        always_load: bool,
    ) -> LiveBuiltinMcpTool {
        LiveBuiltinMcpTool {
            name: name.to_owned(),
            description: "sample".to_owned(),
            group: group.to_owned(),
            asks: false,
            off,
            read_only: true,
            locked: false,
            bytes,
            always_load,
            core: false,
        }
    }

    #[test]
    fn compact_token_formatting_matches_upstream_cn_and_en() {
        assert_eq!(format_tokens_compact(285, true, TokenUnit::Compact), "285");
        assert_eq!(
            format_tokens_compact(3_190, true, TokenUnit::Compact),
            "3190"
        );
        assert_eq!(
            format_tokens_compact(33_000, true, TokenUnit::Compact),
            "3.3万"
        );
        assert_eq!(
            format_tokens_compact(40_000, true, TokenUnit::Compact),
            "4万"
        );
        assert_eq!(format_tokens_compact(33_000, true, TokenUnit::Kmb), "33K");
        assert_eq!(
            format_tokens_compact(33_000, true, TokenUnit::Exact),
            "33000"
        );
        assert_eq!(
            format_tokens_compact(3_190, false, TokenUnit::Compact),
            "3.2K"
        );
        assert_eq!(format_tokens_compact(285, false, TokenUnit::Compact), "285");
    }

    #[test]
    fn builtin_preset_matching_handles_full_coding_minimal_and_custom() {
        let available: BTreeSet<&str> = ["artifacts", "browser", "memory", "plan", "reports"]
            .into_iter()
            .collect();
        assert_eq!(
            match_builtin_preset(&[], &[], &available),
            Some(BuiltinPreset::Full)
        );
        assert_eq!(
            match_builtin_preset(&["artifacts".into(), "reports".into()], &[], &available),
            Some(BuiltinPreset::Coding)
        );
        assert_eq!(
            match_builtin_preset(
                &["artifacts".into(), "browser".into(), "reports".into()],
                &[],
                &available
            ),
            Some(BuiltinPreset::Minimal)
        );
        // Single-tool override always yields Custom (None).
        assert_eq!(
            match_builtin_preset(&[], &["create_artifact".into()], &available),
            None
        );
        // Disabling only `reports` is Custom (as shown in the user screenshot).
        assert_eq!(
            match_builtin_preset(&["reports".into()], &[], &available),
            None
        );
    }

    #[test]
    fn summarize_builtin_context_splits_upfront_and_on_demand_tokens() {
        let t1 = sample_tool("create_artifact", "artifacts", 4000, false, true);
        let t2 = sample_tool("read_artifact", "artifacts", 8000, false, false);
        let t3 = sample_tool("send_report", "reports", 1140, true, false);
        let parts = vec![
            BuiltinPart {
                id: "artifacts",
                tools: vec![&t1, &t2],
            },
            BuiltinPart {
                id: "reports",
                tools: vec![&t3],
            },
        ];
        // Active bytes = 12000 -> 3000 tokens; eager = 4000 -> 1000 upfront; 2000 on demand.
        assert_eq!(summarize_builtin_context(&parts), (1000, 2000));
    }

    #[test]
    fn collect_builtin_parts_follows_display_order_and_hides_locked_tools() {
        let mut locked = sample_tool("read_kettu_guide", "artifacts", 400, false, true);
        locked.locked = true;
        let builtin = LiveBuiltinMcp {
            name: "kettu".into(),
            title: "Kettu".into(),
            running: true,
            has_error: false,
            tools_count: 3,
            active_tools_count: 3,
            tools: vec![
                sample_tool("send_report", "reports", 1140, true, false),
                locked,
                sample_tool("create_artifact", "artifacts", 2000, false, true),
            ],
            places: Vec::new(),
            external_enabled: false,
            disabled_groups: vec!["reports".into()],
            disabled_tools: Vec::new(),
            off_agents: Vec::new(),
        };
        let parts = collect_builtin_parts(&builtin);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].id, "artifacts");
        assert_eq!(parts[0].tools.len(), 1);
        assert_eq!(parts[1].id, "reports");
    }
}
