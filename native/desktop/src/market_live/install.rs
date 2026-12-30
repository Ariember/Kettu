//! Upstream-aligned plugin install modal (GitHub URL / Local folder or `.zip`),
//! unified Smart "+ Add" & "Import from your agents" wizards,
//! shared install consent preview renderer (recall, required dependencies, native program,
//! stdio/loopback MCP servers, full permission list), and undo-uninstall banner.

mod agent_import;
mod wizard;

use gpui::prelude::*;
use gpui::{
    Context, Div, Entity, MouseButton, PathPromptOptions, ScrollHandle, SharedString, Stateful,
    Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    catalog::{
        InstalledFilter, MarketSpace,
        widgets::{
            BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, kettu_input,
            status_pill, text_medium, verified_badge,
        },
    },
    market_live::{
        LiveDetailTarget, LivePluginInstallPreview, LivePluginPermission, LivePluginPreviewGroup,
        LivePluginPreviewServer, LivePluginProgramPreview, LivePluginRequiredPreview,
        LivePluginSkippedSkill, PluginInstallResponse, market_error_label, plugin_refusal_label,
    },
    ui::{Theme, col, icon, row, scrollbar},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginInstallModalMode {
    Github,
    Local,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginDiscoveryCandidate {
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[allow(dead_code)]
    pub(crate) key: String,
    pub(crate) name: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) slug: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) subpath: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) is_archive: bool,
    #[serde(default)]
    pub(crate) valid: bool,
    #[serde(default)]
    pub(crate) problem: Option<String>,
    #[serde(default)]
    pub(crate) has_script: bool,
    #[serde(default)]
    pub(crate) tools_count: usize,
    #[serde(default)]
    pub(crate) views_count: usize,
    #[serde(default)]
    pub(crate) permissions_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginDiscoveryResponse {
    #[allow(dead_code)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) source_label: String,
    #[serde(default)]
    pub(crate) candidates: Vec<LivePluginDiscoveryCandidate>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingToken {
    pub(super) id: usize,
    pub(super) token: u32,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) modal_mode: Option<PluginInstallModalMode>,
    pub(super) wizard: wizard::WizardState,
    pub(super) agent_import: agent_import::AgentImportState,
    github_input: Option<Entity<InputState>>,
    _github_sub: Option<Subscription>,
    local_input: Option<Entity<InputState>>,
    _local_sub: Option<Subscription>,
    picking_path: bool,
    discover_pending: Option<PendingToken>,
    pub(crate) discover_result: Option<LivePluginDiscoveryResponse>,
    pub(crate) discover_error: Option<String>,
    inspect_pending: Option<PendingToken>,
    discarded_inspections: Vec<PendingToken>,
    pub(crate) install_preview: Option<LivePluginInstallPreview>,
    pub(crate) install_preview_error: Option<String>,
    install_pending: Option<PendingToken>,
    pub(crate) install_error: Option<String>,
    pub(super) plugin_suppress_nav: bool,
    last_inspect_source: Option<Value>,
    scroll: ScrollHandle,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.discover_pending.is_some()
            || self.inspect_pending.is_some()
            || self.install_pending.is_some()
            || self.wizard.is_busy()
            || self.agent_import.is_busy()
    }

    pub(crate) fn take_preview_handle(&mut self) -> Option<String> {
        self.install_preview
            .as_mut()
            .and_then(|preview| preview.handle.take())
    }

    pub(crate) fn clear_preview(&mut self) {
        self.install_preview = None;
        self.install_preview_error = None;
        self.install_error = None;
        if let Some(pending) = self.inspect_pending.take() {
            // The host can still return a staged handle after an edit or dismissal.
            self.discarded_inspections.push(pending);
        }
        self.install_pending = None;
    }

    pub(crate) fn clear_modal_results(&mut self) {
        self.discover_pending = None;
        self.discover_result = None;
        self.discover_error = None;
        self.last_inspect_source = None;
        self.clear_preview();
    }
}

fn install_dialog(
    t: Theme,
    backdrop: &'static str,
    id: &'static str,
    title: &'static str,
    card: Div,
    dismiss: fn(&mut Workbench, &mut Context<Workbench>),
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let content = card
        .id(id)
        .role(gpui::Role::Dialog)
        .aria_label(title)
        .max_h_full()
        .shadow(float_shadow(t))
        .border_color(t.c("border-default"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation());
    div()
        .id(backdrop)
        .absolute()
        .inset_0()
        .occlude()
        .bg(t.c("scrim"))
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| dismiss(this, cx)))
        .child(crate::ui::motion::enter(
            content,
            "market-add-enter",
            (0., 6.),
            160,
            t,
        ))
}

pub(crate) fn format_bytes_compact(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn adds_group_label(label: &str, t: Theme) -> String {
    match label {
        "skills" => t.tr("Skills", "技能").to_owned(),
        "commands" => t.tr("Commands", "命令").to_owned(),
        "roles" => t.tr("Roles", "角色").to_owned(),
        "workflows" => t.tr("Workflows", "工作流").to_owned(),
        "themes" => t.tr("Themes", "主题").to_owned(),
        "templates" => t.tr("Templates", "模板").to_owned(),
        "tools" => t.tr("Agent tools", "智能体工具").to_owned(),
        "views" => t.tr("Views", "侧栏视图").to_owned(),
        "channels" => t.tr("Notification channels", "通知渠道").to_owned(),
        "botChannels" => t.tr("Bot channels", "Bot 渠道").to_owned(),
        "mentions" => t.tr("@ Mentions", "@ 引用源").to_owned(),
        "actions" => t.tr("Quick actions", "快捷操作").to_owned(),
        "slots" => t.tr("UI slots", "界面插槽").to_owned(),
        "provides" => t.tr("Plugin APIs", "对外能力").to_owned(),
        "links" => t.tr("Link cards", "链接卡片").to_owned(),
        "settings" => t.tr("Settings", "设置项").to_owned(),
        "syncBackend" => t.tr("Sync backend", "云同步后端").to_owned(),
        "memoryBackend" => t.tr("Memory backend", "记忆存储后端").to_owned(),
        "quotaSource" => t.tr("Quota source", "额度来源").to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn permission_display(perm: &LivePluginPermission, t: Theme) -> (String, String) {
    if let Some(domain) = perm.domain.as_deref() {
        let title = if t.zh {
            format!("访问网络：{domain}")
        } else {
            format!("Connect to {domain}")
        };
        let desc = t
            .tr(
                "Allows the plugin script to make outbound requests to this domain.",
                "允许插件脚本向该域名发起网络请求。",
            )
            .to_owned();
        return (title, desc);
    }
    let (en_name, zh_name, en_desc, zh_desc) = match perm.permission.as_str() {
        "process.run" => (
            "Run local programs",
            "运行本机程序",
            "Can run commands outside the sandbox with your user permissions.",
            "可在沙箱外以当前用户权限运行本机命令与程序。",
        ),
        "native" => (
            "Run bundled native program",
            "运行随附原生程序",
            "Runs a native executable outside the QuickJS sandbox.",
            "在 QuickJS 沙箱外运行随附的原生可执行程序。",
        ),
        "sessions.summary" => (
            "Read session summaries",
            "读取会话摘要",
            "Sees session titles, statuses, and lifecycle events.",
            "查看会话标题、状态与生命周期事件。",
        ),
        "sessions.content" => (
            "Read full session messages",
            "读取完整会话内容",
            "Reads prompts, assistant replies, and tool outputs in sessions.",
            "读取会话中的用户输入、回复与工具输出内容。",
        ),
        "sessions.start" => (
            "Start new sessions",
            "发起新会话",
            "Can start agent sessions and send prompts on your behalf.",
            "可代表你启动新的智能体会话并发送指令。",
        ),
        "tools" => (
            "Provide agent tools",
            "提供智能体工具",
            "Exposes plugin functions as tools that agents can call.",
            "向智能体提供可调用的插件工具。",
        ),
        "prompt.attach" => (
            "Attach context to prompts",
            "向消息附加上下文",
            "Inspects or attaches context before a prompt is sent.",
            "在发送消息前读取或附加额外上下文内容。",
        ),
        "requests.check" => (
            "Inspect approval requests",
            "查看授权请求",
            "Observes permission requests made by agents.",
            "观察智能体发起的权限确认请求。",
        ),
        "requests.answer" => (
            "Approve or deny agent requests",
            "自动批准或拒绝授权",
            "Can answer agent permission requests without asking you.",
            "可直接批准或拒绝智能体权限请求。",
        ),
        "bots.bridge" => (
            "Bridge Bot channels",
            "桥接 Bot 通道",
            "Connects external messaging platforms to Oinas Bots.",
            "将外部消息平台接入 Oinas Bot 会话。",
        ),
        "network.custom" => (
            "Connect to custom endpoints",
            "访问自定义地址",
            "Connects to user-configured HTTP/WebSocket endpoints.",
            "访问用户在设置中配置的自定义 HTTP/WebSocket 地址。",
        ),
        "network.listen" => (
            "Listen on local port",
            "监听本机端口",
            "Starts a local HTTP server to receive webhook/callback requests.",
            "在本机启动 HTTP 监听以接收回调或外部请求。",
        ),
        "kettu.connector" => (
            "Use Oinas connector",
            "使用 Oinas 连接器",
            "Accesses privileged Oinas connector capabilities.",
            "调用受保护的 Oinas 连接器能力。",
        ),
        "remote.hosts" => (
            "Read paired hosts",
            "读取已配对主机",
            "Sees paired host names and online statuses.",
            "查看已配对计算机的名称与在线状态。",
        ),
        "remote.stream" => (
            "Stream across paired hosts",
            "跨主机实时流传输",
            "Sends and receives binary/message streams with paired hosts.",
            "与已配对主机双向传输实时数据流。",
        ),
        "remote.forward" => (
            "Forward remote connections",
            "转发远端连接",
            "Forwards connections to or from paired hosts.",
            "在本地与已配对主机之间转发连接。",
        ),
        "desktop.control" => (
            "Control desktop apps",
            "控制桌面应用",
            "Interacts with desktop windows, keyboard, or mouse.",
            "控制桌面窗口、键盘或鼠标操作。",
        ),
        "usage.read" => (
            "Read usage stats",
            "读取用量统计",
            "Reads local token and cost usage metrics.",
            "读取本机 Token 与费用用量统计。",
        ),
        "providers.read" => (
            "Read configured providers",
            "读取模型提供商列表",
            "Reads configured model providers (never API secrets).",
            "读取已配置的模型提供商信息（不含密钥）。",
        ),
        "projects.add" => (
            "Request adding projects",
            "请求添加项目目录",
            "Prompts you to register a local folder as an Oinas project.",
            "向你发起确认以将本地目录添加为 Oinas 项目。",
        ),
        "background" => (
            "Run in background",
            "后台定时运行",
            "Wakes on a schedule even while no session is active.",
            "在无活跃会话时按计划自动唤醒运行。",
        ),
        "system.notify" => (
            "Show system notifications",
            "发送系统通知",
            "Displays native desktop notifications.",
            "发送系统级桌面通知。",
        ),
        "system.open" => (
            "Open links and files",
            "打开链接与文件",
            "Asks the operating system to open URLs or files.",
            "调用操作系统打开外部链接或文件。",
        ),
        "system.clipboard" => (
            "Read or write clipboard",
            "读写系统剪贴板",
            "Accesses text on the system clipboard.",
            "读取或写入系统剪贴板内容。",
        ),
        "system.shortcuts" => (
            "Register global shortcuts",
            "注册全局快捷键",
            "Binds system-wide keyboard shortcuts.",
            "注册跨应用的全局快捷键。",
        ),
        "plugins.call" => (
            "Call other plugins",
            "调用其他插件能力",
            "Invokes functions provided by other installed plugins.",
            "调用其他已安装插件对外暴露的函数。",
        ),
        _ => (
            perm.permission.as_str(),
            perm.permission.as_str(),
            "Additional host permission declared by this plugin.",
            "该插件声明的额外宿主权限。",
        ),
    };
    (
        t.tr(en_name, zh_name).to_owned(),
        t.tr(en_desc, zh_desc).to_owned(),
    )
}

fn render_adds_section(adds: &[LivePluginPreviewGroup], t: Theme) -> Option<Div> {
    if adds.is_empty() {
        return None;
    }
    Some(
        col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(text_medium(t.tr("Adds to Oinas", "将添加到本机")))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Adds to Oinas", "将添加到本机")),
            )
            .children(adds.iter().map(|group| {
                let lbl = adds_group_label(&group.label, t);
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(format!("{lbl}:")),
                    )
                    .children(
                        group
                            .items
                            .iter()
                            .map(|item| status_pill(t, item.clone(), PillTone::Neutral)),
                    )
            })),
    )
}

fn render_skipped_skills_section(skipped: &[LivePluginSkippedSkill], t: Theme) -> Option<Div> {
    if skipped.is_empty() {
        return None;
    }
    Some(
        col()
            .gap(px(4.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(t.c("tone-amber-fill"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(text_medium(t.tr("Skipped skills", "跳过的重名技能")))
                    .text_color(t.c("tone-amber"))
                    .child(t.tr(
                        "Some bundled skills will be skipped because the same name already exists:",
                        "以下附带技能因本机已存在同名技能将被跳过：",
                    )),
            )
            .children(skipped.iter().map(|sk| {
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-amber"))
                    .child(format!("· {} ({})", sk.name, sk.from))
            })),
    )
}

fn render_servers_section(servers: &[LivePluginPreviewServer], t: Theme) -> Option<Div> {
    if servers.is_empty() {
        return None;
    }
    Some(
        col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(text_medium(
                        t.tr("MCP servers & commands", "MCP 连接与本地命令"),
                    ))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("MCP servers & commands", "MCP 连接与本地命令")),
            )
            .children(servers.iter().map(|srv| {
                let is_stdio = srv.server_type == "stdio";
                let target_text = if is_stdio {
                    let cmd = srv.command.as_deref().unwrap_or(srv.host.as_str());
                    if t.zh {
                        format!("运行：{cmd}")
                    } else {
                        format!("Runs: {cmd}")
                    }
                } else if t.zh {
                    format!("连接至：{}", srv.host)
                } else {
                    format!("Connects to {}", srv.host)
                };
                col()
                    .w_full()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .when(is_stdio, |el| {
                        el.border_1().border_color(t.c("tone-amber-edge"))
                    })
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .when(is_stdio, |el| {
                                        el.child(icon(
                                            "ComputerTerminal01Icon",
                                            13.,
                                            t.c("tone-amber"),
                                        ))
                                    })
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(text_medium(&srv.name))
                                            .text_color(t.c("shell-ink"))
                                            .child(srv.name.clone()),
                                    )
                                    .child(status_pill(
                                        t,
                                        srv.server_type.clone(),
                                        if is_stdio {
                                            PillTone::Warn
                                        } else {
                                            PillTone::Info
                                        },
                                    )),
                            )
                            .when(is_stdio || srv.risk == "high", |el| {
                                el.child(status_pill(t, t.tr("High risk", "高风险"), PillTone::Bad))
                            }),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(target_text),
                    )
            })),
    )
}

fn render_permissions_section(
    has_script: bool,
    script_api: Option<u32>,
    events: &[String],
    permissions: &[LivePluginPermission],
    t: Theme,
) -> Div {
    let runtime_summary = if has_script {
        let api = script_api.unwrap_or(1);
        if t.zh {
            format!("QuickJS 沙箱脚本（API v{api}）")
        } else {
            format!("QuickJS sandbox script (API v{api})")
        }
    } else {
        t.tr(
            "Declarative package only (no script)",
            "仅声明式内容（无脚本执行）",
        )
        .to_owned()
    };

    col()
        .gap(px(6.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(t.tr("Script & permissions", "脚本与权限声明")))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Script & permissions", "脚本与权限声明")),
                )
                .child(status_pill(
                    t,
                    runtime_summary,
                    if has_script {
                        PillTone::Info
                    } else {
                        PillTone::Neutral
                    },
                )),
        )
        .when(!events.is_empty(), |el| {
            el.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Events:", "监听事件：")),
                    )
                    .children(
                        events
                            .iter()
                            .map(|ev| status_pill(t, ev.clone(), PillTone::Neutral)),
                    ),
            )
        })
        .when(permissions.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Declares no extra host or network permissions.",
                        "未声明额外的宿主或网络权限。",
                    )),
            )
        })
        .when(!permissions.is_empty(), |el| {
            el.children(permissions.iter().map(|perm| {
                let (title, desc) = permission_display(perm, t);
                let (risk_lbl, risk_tone) = match perm.risk.as_str() {
                    "high" => (t.tr("High risk", "高风险"), PillTone::Bad),
                    "caution" => (t.tr("Caution", "需注意"), PillTone::Warn),
                    _ => (t.tr("Normal", "常规"), PillTone::Neutral),
                };
                col()
                    .w_full()
                    .gap(px(3.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .when(perm.risk == "high", |box_el| {
                        box_el.border_1().border_color(t.c("tone-red-edge"))
                    })
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(text_medium(&title))
                                            .text_color(if perm.risk == "high" {
                                                t.c("tone-red")
                                            } else {
                                                t.c("shell-ink")
                                            })
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .child(perm.permission.clone()),
                                    )
                                    .when(perm.is_network, |r| {
                                        r.child(status_pill(
                                            t,
                                            t.tr("Network", "网络"),
                                            PillTone::Info,
                                        ))
                                    })
                                    .when(perm.unknown, |r| {
                                        r.child(status_pill(
                                            t,
                                            t.tr("Host permission", "宿主扩展权限"),
                                            PillTone::Warn,
                                        ))
                                    }),
                            )
                            .child(status_pill(t, risk_lbl, risk_tone)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(t.c("shell-muted"))
                            .child(desc),
                    )
            }))
        })
}

fn render_program_section(
    native: bool,
    program: Option<&LivePluginProgramPreview>,
    t: Theme,
) -> Option<Div> {
    if !native && program.is_none() {
        return None;
    }
    let mut box_el = col()
        .w_full()
        .gap(px(6.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .bg(t.c("tone-amber-fill"))
        .border_1()
        .border_color(t.c("tone-amber-edge"))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("ComputerTerminal01Icon", 14., t.c("tone-amber")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(
                                    t.tr("Native program outside sandbox", "沙箱外原生程序"),
                                ))
                                .text_color(t.c("tone-amber"))
                                .child(t.tr("Native program outside sandbox", "沙箱外原生程序")),
                        ),
                )
                .child(status_pill(t, t.tr("High risk", "高风险"), PillTone::Bad)),
        );

    if let Some(prog) = program {
        let mut meta: Vec<String> = Vec::new();
        if let Some(name) = prog.name.as_deref() {
            meta.push(name.to_owned());
        }
        if let Some(size) = prog.size_bytes {
            meta.push(format_bytes_compact(size));
        }
        if prog.from_folder {
            meta.push(t.tr("Local folder binary", "来自本地目录").to_owned());
        }
        if let Some(start) = prog.start.as_deref() {
            meta.push(if start == "auto" {
                t.tr("Starts with plugin", "随插件自动启动").to_owned()
            } else {
                t.tr("Starts on demand", "按需启动").to_owned()
            });
        }
        if prog.hosted_build == Some(false) {
            meta.push(
                t.tr("Author-built (unverified host)", "作者自建产物")
                    .to_owned(),
            );
        }
        if !meta.is_empty() {
            box_el = box_el.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(meta.join(" · ")),
            );
        }
        if let Some(bar) = prog.bar.as_deref() {
            let note = match bar {
                "system" => t.tr(
                    "No binary is available for this operating system/architecture; the program will not run here.",
                    "当前系统或架构无适配二进制文件，原生程序无法在此设备运行。",
                ),
                "screen" => t.tr(
                    "This native program requires a desktop screen and will not run in headless mode.",
                    "该原生程序需要桌面图形界面，无法在无头模式下运行。",
                ),
                _ => t.tr(
                    "This native program cannot run on the current computer.",
                    "该原生程序无法在当前计算机上运行。",
                ),
            };
            box_el = box_el.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-red"))
                    .child(note),
            );
        }
    } else {
        box_el = box_el.child(
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("tone-amber"))
                .child(t.tr(
                    "This package declares native capabilities that run outside the QuickJS sandbox.",
                    "该插件声明了原生能力，将在 QuickJS 沙箱外执行。",
                )),
        );
    }

    Some(box_el)
}

fn render_requires_section(requires: &[LivePluginRequiredPreview], t: Theme) -> Option<Div> {
    if requires.is_empty() {
        return None;
    }
    let mut section = col().w_full().gap(px(8.)).child(
        div()
            .text_size(px(12.5))
            .font_weight(text_medium(t.tr("Required plugins", "所需依赖插件")))
            .text_color(t.c("shell-muted"))
            .child(t.tr("Required plugins", "所需依赖插件")),
    );

    for req in requires {
        if let Some(dep) = req.plan.as_ref() {
            let dep_heading = if t.zh {
                format!("将一并安装：{}", dep.title)
            } else {
                format!("Also installs: {}", dep.title)
            };
            let dep_sub = if dep.version.is_empty() {
                req.plugin.clone()
            } else {
                format!("{} · v{}", req.plugin, dep.version)
            };
            let mut dep_card = col()
                .w_full()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(&dep_heading))
                                .text_color(t.c("shell-strong"))
                                .child(dep_heading),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.c("shell-muted"))
                                .child(dep_sub),
                        ),
                );
            if let Some(adds) = render_adds_section(&dep.adds, t) {
                dep_card = dep_card.child(adds);
            }
            if let Some(skipped) = render_skipped_skills_section(&dep.skipped_skills, t) {
                dep_card = dep_card.child(skipped);
            }
            if let Some(servers) = render_servers_section(&dep.servers, t) {
                dep_card = dep_card.child(servers);
            }
            dep_card = dep_card.child(render_permissions_section(
                dep.has_script,
                dep.script_api,
                &dep.events,
                &dep.permissions,
                t,
            ));
            if let Some(prog) = render_program_section(dep.native, dep.program.as_ref(), t) {
                dep_card = dep_card.child(prog);
            }
            section = section.child(dep_card);
        } else {
            let (state_lbl, tone) = match req.state.as_str() {
                "installed" => (t.tr("Already installed", "已安装"), PillTone::Ok),
                "off" => (t.tr("Installed (off)", "已安装但未启用"), PillTone::Warn),
                _ => (t.tr("Unavailable", "不可用"), PillTone::Warn),
            };
            let label = req.title.as_deref().unwrap_or(req.plugin.as_str());
            section = section.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(label.to_owned()),
                    )
                    .child(status_pill(t, state_lbl, tone)),
            );
        }
    }

    Some(section)
}

/// Shared upstream-aligned body sections of a plugin install consent preview.
/// Reused identically in both the community detail card and the GitHub / Local / ZIP modal.
pub(crate) fn render_plugin_preview_sections(preview: &LivePluginInstallPreview, t: Theme) -> Div {
    let mut body = col().w_full().gap(px(12.));

    if !preview.description.is_empty() {
        body = body.child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.5))
                .text_color(t.c("shell-text"))
                .child(preview.description.clone()),
        );
    }

    if !preview.installable {
        let message = preview.blocked_reason.clone().unwrap_or_else(|| {
            let reason = preview.refusal_reason.as_deref().unwrap_or("");
            plugin_refusal_label(reason, t).to_owned()
        });
        body = body.child(
            row()
                .w_full()
                .items_start()
                .gap(px(8.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(t.c("tone-red-fill"))
                .border_1()
                .border_color(t.c("tone-red-edge"))
                .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.5))
                        .line_height(px(18.5))
                        .text_color(t.c("tone-red"))
                        .child(message),
                ),
        );
    }

    if let Some(recall) = preview.recall.as_ref() {
        body = body.child(
            col()
                .w_full()
                .gap(px(6.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(t.c("tone-red-fill"))
                .border_1()
                .border_color(t.c("tone-red-edge"))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("Alert02Icon", 15., t.c("tone-red")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(
                                    t.tr("Security recall warning", "安全召回告警"),
                                ))
                                .text_color(t.c("tone-red"))
                                .child(t.tr("Security recall warning", "安全召回告警")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(t.c("tone-red"))
                        .child(recall.reason.clone()),
                )
                .when_some(recall.advice.clone(), |el, advice| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-text"))
                            .child(advice),
                    )
                }),
        );
    }

    if let Some(adds) = render_adds_section(&preview.adds, t) {
        body = body.child(adds);
    }
    if let Some(skipped) = render_skipped_skills_section(&preview.skipped_skills, t) {
        body = body.child(skipped);
    }
    if let Some(servers) = render_servers_section(&preview.servers, t) {
        body = body.child(servers);
    }

    body = body.child(render_permissions_section(
        preview.has_script,
        preview.script_api,
        &preview.events,
        &preview.permissions,
        t,
    ));

    if let Some(prog) = render_program_section(preview.native, preview.program.as_ref(), t) {
        body = body.child(prog);
    }
    if let Some(reqs) = render_requires_section(&preview.requires, t) {
        body = body.child(reqs);
    }

    if preview.has_ignored_hooks || preview.warnings_count > 0 {
        let mut notes: Vec<String> = Vec::new();
        if preview.has_ignored_hooks {
            notes.push(
                t.tr(
                    "Portable hooks declared in this package are ignored by Oinas.",
                    "该包中声明的便携钩子在 Oinas 中不会运行。",
                )
                .to_owned(),
            );
        }
        if preview.warnings_count > 0 {
            let n = preview.warnings_count;
            notes.push(if t.zh {
                format!("宿主机清单元数据预检记录了 {n} 条告警。")
            } else {
                format!("Host manifest inspection reported {n} warning(s).")
            });
        }
        body = body.child(
            div()
                .text_size(px(12.))
                .line_height(px(17.5))
                .text_color(t.c("shell-muted"))
                .child(notes.join(" ")),
        );
    }

    let runs_outside_sandbox = preview.native
        || preview.program.is_some()
        || preview
            .permissions
            .iter()
            .any(|p| p.permission == "process.run")
        || preview.servers.iter().any(|s| s.server_type == "stdio");
    let foot_note = if runs_outside_sandbox {
        t.tr(
            "Runs programs outside the sandbox with your user permissions. Cancelling discards the staged package on the host.",
            "包含在沙箱外以当前用户权限运行的程序或命令。取消后将立即在宿主机清理暂存包。",
        )
    } else if preview.has_script {
        t.tr(
            "Script runs in a QuickJS WebAssembly sandbox limited to the declared permissions above.",
            "脚本仅在 QuickJS WebAssembly 沙箱内按上方声明的权限运行。",
        )
    } else {
        t.tr(
            "Declarative package only — no script runs.",
            "仅包含声明式内容，不运行脚本。",
        )
    };
    body = body.child(
        div()
            .text_size(px(12.))
            .line_height(px(17.5))
            .text_color(t.c("shell-faint"))
            .child(foot_note),
    );

    body
}

pub(crate) fn preview_confirm_button_label(
    preview: &LivePluginInstallPreview,
    installing: bool,
    t: Theme,
) -> String {
    if installing {
        return t.tr("Installing…", "安装中…").to_owned();
    }
    if preview.recall.is_some() {
        return t.tr("Install anyway", "仍要安装").to_owned();
    }
    let count = preview.install_count.max(1);
    if count > 1 {
        return if t.zh {
            format!("安装 {count} 个插件")
        } else {
            format!("Install {count} plugins")
        };
    }
    if preview.replaces {
        t.tr("Replace plugin", "替换安装").to_owned()
    } else {
        t.tr("Install", "安装").to_owned()
    }
}

pub(crate) fn preview_meta_line(preview: &LivePluginInstallPreview, t: Theme) -> String {
    let mut parts: Vec<String> = Vec::new();
    let origin = if !preview.publisher.is_empty() {
        preview.publisher.clone()
    } else if !preview.source_label.is_empty() {
        preview.source_label.clone()
    } else {
        preview.name.clone()
    };
    parts.push(origin);
    if !preview.version.is_empty() {
        parts.push(format!("v{}", preview.version));
    }
    if preview.from_archive {
        parts.push(t.tr("ZIP archive", "ZIP 压缩包").to_owned());
    } else if preview.development {
        parts.push(t.tr("Local dev folder", "本地开发目录").to_owned());
    }
    if let Some(lic) = preview.license.as_deref() {
        parts.push(lic.to_owned());
    }
    parts.join(" · ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PastedPluginLink {
    KettuListingId(String),
    KettuHandleSlug { handle: String, slug: String },
    LocalPath(String),
    Github(String),
}

fn strip_matching_quotes(raw: &str) -> &str {
    let s = raw.trim();
    s.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .map_or(s, str::trim)
}

fn is_kettu_listing_id(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
}

fn is_safe_handle_or_slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn decode_file_uri_percent(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let byte = ((hi << 4) | lo) as u8;
            if byte == 0 {
                return None;
            }
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(super) fn normalize_pasted_local_path(raw: &str) -> String {
    let stripped = strip_matching_quotes(raw);
    let rest = if let Some(after) = stripped
        .strip_prefix("file://localhost/")
        .or_else(|| stripped.strip_prefix("FILE://localhost/"))
    {
        Some(format!("/{after}"))
    } else {
        stripped
            .strip_prefix("file://")
            .or_else(|| stripped.strip_prefix("FILE://"))
            .map(str::to_owned)
    };
    let Some(uri_path) = rest else {
        return stripped.to_owned();
    };
    let decoded = decode_file_uri_percent(&uri_path).unwrap_or(uri_path);
    if let Some(after_slash) = decoded.strip_prefix('/')
        && after_slash.len() >= 2
        && after_slash.as_bytes()[0].is_ascii_alphabetic()
        && after_slash.as_bytes()[1] == b':'
    {
        after_slash.to_owned()
    } else {
        decoded
    }
}

fn looks_like_local_path(value: &str) -> bool {
    let b = value.as_bytes();
    if value.starts_with("file://") || value.starts_with("FILE://") {
        return true;
    }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    value.starts_with("\\\\") || (value.starts_with('/') && !value.starts_with("//"))
}

fn parse_kettu_marketplace_path(path_part: &str) -> Option<PastedPluginLink> {
    let clean = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');
    let segs: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["marketplace", "listings", id]
        | ["marketplace", id]
        | ["api", "v1", "marketplace", "listings", id]
            if is_kettu_listing_id(id) =>
        {
            Some(PastedPluginLink::KettuListingId((*id).to_owned()))
        }
        ["marketplace", handle_seg, slug] => {
            let handle = handle_seg.strip_prefix('@')?;
            if is_safe_handle_or_slug(handle) && is_safe_handle_or_slug(slug) {
                Some(PastedPluginLink::KettuHandleSlug {
                    handle: handle.to_owned(),
                    slug: (*slug).to_owned(),
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn parse_pasted_plugin_link(raw: &str) -> PastedPluginLink {
    let s = strip_matching_quotes(raw);
    if looks_like_local_path(s) {
        return PastedPluginLink::LocalPath(normalize_pasted_local_path(s));
    }
    if let Some(rest) = s
        .strip_prefix("kettu:")
        .or_else(|| s.strip_prefix("KETTU:"))
        && is_kettu_listing_id(rest)
    {
        return PastedPluginLink::KettuListingId(rest.to_owned());
    }
    if is_kettu_listing_id(s) {
        return PastedPluginLink::KettuListingId(s.to_owned());
    }
    if let Some(after_at) = s.strip_prefix('@')
        && let Some((handle, slug)) = after_at.split_once('/')
        && !slug.contains('/')
        && is_safe_handle_or_slug(handle)
        && is_safe_handle_or_slug(slug)
    {
        return PastedPluginLink::KettuHandleSlug {
            handle: handle.to_owned(),
            slug: slug.to_owned(),
        };
    }
    let without_scheme = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("HTTPS://"))
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("HTTP://"))
        .unwrap_or(s);
    if let Some((host, rest)) = without_scheme.split_once('/')
        && (host.eq_ignore_ascii_case("kettu.sh") || host.eq_ignore_ascii_case("www.kettu.sh"))
        && let Some(parsed) = parse_kettu_marketplace_path(rest)
    {
        return parsed;
    }
    PastedPluginLink::Github(s.to_owned())
}

impl Workbench {
    fn invalidate_plugin_source(&mut self, mode: PluginInstallModalMode, cx: &mut Context<Self>) {
        let state = &self.live_market.install;
        if state.modal_mode != Some(mode) || state.install_pending.is_some() {
            return;
        }
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.clear_modal_results();
        cx.notify();
    }

    fn ensure_plugin_github_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.install.github_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr(
                "GitHub URL, owner/repo, or kettu.sh/marketplace/… link",
                "粘贴 GitHub 链接、owner/repo 或 kettu.sh/marketplace/… 链接",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, inp, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !inp.read(cx).is_composing() {
                    let raw = inp.read(cx).value().trim().to_owned();
                    if !raw.is_empty() {
                        this.submit_live_plugin_link_input(raw, window, cx);
                    }
                } else if matches!(event, InputEvent::Change) {
                    this.invalidate_plugin_source(PluginInstallModalMode::Github, cx);
                }
            },
        );
        self.live_market.install.github_input = Some(input.clone());
        self.live_market.install._github_sub = Some(sub);
        input
    }

    fn ensure_plugin_local_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.install.local_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr(
                "Paste an absolute plugin folder or .zip file path",
                "粘贴本地插件文件夹或 .zip 压缩包的绝对路径",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, inp, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !inp.read(cx).is_composing() {
                let path = inp.read(cx).value().trim().to_owned();
                if !path.is_empty() {
                    this.request_live_plugin_discover_local(path, cx);
                }
            } else if matches!(event, InputEvent::Change) {
                this.invalidate_plugin_source(PluginInstallModalMode::Local, cx);
            }
        });
        self.live_market.install.local_input = Some(input.clone());
        self.live_market.install._local_sub = Some(sub);
        input
    }

    pub(super) fn discard_modal_plugin_preview_quiet(&mut self, cx: &mut Context<Self>) {
        let old_row = self.live_market.bound_row;
        let handle = self.live_market.install.take_preview_handle();
        self.live_market.install.clear_preview();
        if let (Some(row), Some(handle)) = (old_row, handle) {
            self.discard_staged_plan_on_row(row, handle, cx);
        }
    }

    /// Public entry 1: opens the link/GitHub plugin install modal (accepts GitHub URLs,
    /// `owner/repo` shorthand, Kettu Marketplace links / `kettu:<id>`, or pasted local `.zip`/folder paths).
    pub(crate) fn open_live_plugin_github_install(
        &mut self,
        initial_url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.clear_modal_results();
        self.live_market.install.plugin_suppress_nav = false;
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.modal_mode = Some(PluginInstallModalMode::Github);
        let input = self.ensure_plugin_github_input(window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        if let Some(url) = initial_url {
            let trimmed = url.trim().to_owned();
            input.update(cx, |st, cx| st.set_value(trimmed.clone(), window, cx));
            if !trimmed.is_empty() {
                self.submit_live_plugin_link_input(trimmed, window, cx);
            }
        }
        cx.notify();
    }

    /// Public entry 2: opens the Local folder / `.zip` plugin install modal (native folder
    /// picker, native `.zip` file picker, or paste/type absolute path).
    pub(crate) fn open_live_plugin_local_install(
        &mut self,
        initial_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_market_loaded(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.clear_modal_results();
        self.live_market.install.plugin_suppress_nav = false;
        self.live_market.install.wizard.pending_plugins.clear();
        self.live_market.install.wizard.plugin_batch_total = 0;
        self.live_market.install.wizard.plugin_batch_index = 0;
        self.live_market.install.modal_mode = Some(PluginInstallModalMode::Local);
        let input = self.ensure_plugin_local_input(window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        if let Some(path) = initial_path {
            let clean = normalize_pasted_local_path(&path);
            input.update(cx, |st, cx| st.set_value(clean.clone(), window, cx));
            if !clean.is_empty() {
                self.request_live_plugin_discover_local(clean, cx);
            }
        }
        cx.notify();
    }

    fn resolve_kettu_handle_slug(&self, handle: &str, slug: &str) -> Option<String> {
        let ov = self.live_market.overview.as_ref()?;
        ov.community
            .items
            .iter()
            .chain(ov.community.yours.iter())
            .find(|item| {
                (item.kind == "agent-plugin" || item.kind == "plugin")
                    && item.handle.eq_ignore_ascii_case(handle)
                    && item.slug.eq_ignore_ascii_case(slug)
            })
            .map(|item| item.id.clone())
    }

    fn submit_live_plugin_link_input(
        &mut self,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match parse_pasted_plugin_link(&raw) {
            PastedPluginLink::KettuListingId(id) => {
                self.live_market.install.discover_result = None;
                self.live_market.install.discover_error = None;
                self.request_live_plugin_modal_inspect(json!({ "kind": "kettu", "id": id }), cx);
            }
            PastedPluginLink::KettuHandleSlug { handle, slug } => {
                self.live_market.install.discover_result = None;
                if let Some(id) = self.resolve_kettu_handle_slug(&handle, &slug) {
                    self.live_market.install.discover_error = None;
                    self.request_live_plugin_modal_inspect(
                        json!({ "kind": "kettu", "id": id }),
                        cx,
                    );
                } else {
                    self.discard_modal_plugin_preview_quiet(cx);
                    self.live_market.install.discover_error = Some("not_found".to_owned());
                    cx.notify();
                }
            }
            PastedPluginLink::LocalPath(clean_path) => {
                self.open_live_plugin_local_install(Some(clean_path), window, cx);
            }
            PastedPluginLink::Github(url) => {
                self.request_live_plugin_discover_github(url, cx);
            }
        }
    }

    pub(crate) fn close_live_plugin_install_modal(&mut self, cx: &mut Context<Self>) {
        if self.live_market.install.install_pending.is_some() {
            return;
        }
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.clear_modal_results();
        self.live_market.install.plugin_suppress_nav = false;
        self.live_market.install.modal_mode = None;
        let _ = self.advance_wizard_plugin_queue(cx);
        cx.notify();
    }

    fn request_live_plugin_discover_github(&mut self, url: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_market.install.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.discover_result = None;
        self.live_market.install.discover_error = None;
        let payload = json!({
            "action": "discoverPlugins",
            "sourceKind": "github",
            "url": url,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install.discover_pending = Some(PendingToken { id, token });
        } else {
            self.live_market.install.discover_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn request_live_plugin_discover_local(&mut self, path: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_market.install.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let clean = normalize_pasted_local_path(&path);
        if clean.is_empty() {
            return;
        }
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.discover_result = None;
        self.live_market.install.discover_error = None;
        let payload = json!({
            "action": "discoverPlugins",
            "sourceKind": "local",
            "path": clean,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install.discover_pending = Some(PendingToken { id, token });
        } else {
            self.live_market.install.discover_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn pick_live_plugin_local_target(
        &mut self,
        pick_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live_market.install.picking_path {
            return;
        }
        self.live_market.install.picking_path = true;
        self.live_market.install.discover_error = None;
        let input = self.ensure_plugin_local_input(window, cx);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: pick_file,
            directories: !pick_file,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let selected = picker.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.live_market.install.picking_path = false;
                    let picked = match selected {
                        Ok(Ok(Some(paths))) if !paths.is_empty() => {
                            paths[0].to_str().map(str::to_owned)
                        }
                        _ => None,
                    };
                    if let Some(raw_path) = picked {
                        #[cfg(windows)]
                        let clean = raw_path
                            .strip_prefix(r"\\?\")
                            .unwrap_or(&raw_path)
                            .to_owned();
                        #[cfg(not(windows))]
                        let clean = raw_path;
                        input.update(cx, |st, cx| st.set_value(clean.clone(), window, cx));
                        this.request_live_plugin_discover_local(clean, cx);
                    } else {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn request_live_plugin_modal_inspect(
        &mut self,
        source: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.install.inspect_pending.is_some()
            || self.live_market.install.install_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.discard_modal_plugin_preview_quiet(cx);
        self.live_market.install.last_inspect_source = Some(source.clone());
        let payload = json!({
            "action": "inspectPlugin",
            "source": source,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install.inspect_pending = Some(PendingToken { id, token });
            self.live_market.install.install_preview_error = None;
            self.live_market.install.install_error = None;
        } else {
            self.live_market.install.install_preview_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    fn confirm_live_plugin_modal_install(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.install.install_pending.is_some() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let Some((handle, listing_id, version, recall_id)) = self
            .live_market
            .install
            .install_preview
            .as_mut()
            .and_then(|preview| {
                if !preview.installable {
                    return None;
                }
                let handle = preview.handle.take()?;
                Some((
                    handle,
                    preview.listing_id.clone(),
                    preview.version.clone(),
                    preview.recall.as_ref().map(|r| r.id.clone()),
                ))
            })
        else {
            return;
        };

        let mut payload = json!({
            "action": "installPlugin",
            "handle": handle,
            "confirm": true,
        });
        if !listing_id.is_empty() {
            payload["listingId"] = json!(listing_id);
        }
        if !version.is_empty() {
            payload["version"] = json!(version);
        }
        if let Some(recall) = recall_id {
            payload["acceptRecall"] = json!(recall);
        }

        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install.install_pending = Some(PendingToken { id, token });
            self.live_market.install.install_error = None;
        } else {
            self.live_market.install.install_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    /// Processes responses belonging to the plugin install modal (`discoverPlugins`, modal
    /// `inspectPlugin`, and modal `installPlugin`). Returns `true` when handled.
    pub(super) fn receive_market_plugin_install(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let row_matches = self.active == id && self.live_market.bound_row == Some(id);

        if self
            .live_market
            .install
            .discover_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches || self.live_market.install.modal_mode.is_none() {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<LivePluginDiscoveryResponse>(val.clone())
                {
                    Ok(resp) => {
                        let single_valid_handle =
                            if resp.candidates.len() == 1 && resp.candidates[0].valid {
                                resp.candidates[0].handle.clone()
                            } else {
                                None
                            };
                        self.live_market.install.discover_result = Some(resp);
                        self.live_market.install.discover_error = None;
                        if let Some(handle) = single_valid_handle {
                            self.request_live_plugin_modal_inspect(
                                json!({ "kind": "candidate", "handle": handle }),
                                cx,
                            );
                        } else {
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        self.live_market.install.discover_error = Some("request_failed".to_owned());
                        cx.notify();
                    }
                },
                Err(code) => {
                    self.live_market.install.discover_error = Some(code.clone());
                    cx.notify();
                }
            }
            return true;
        }

        let state = &mut self.live_market.install;
        let discarded = state
            .discarded_inspections
            .iter()
            .position(|p| p.id == id && p.token == token);
        if let Some(index) = discarded {
            state.discarded_inspections.swap_remove(index);
        }
        if discarded.is_some()
            || state
                .inspect_pending
                .take_if(|p| p.id == id && p.token == token)
                .is_some()
        {
            if discarded.is_some() || !row_matches || state.modal_mode.is_none() {
                if let Ok(val) = result
                    && let Ok(preview) =
                        serde_json::from_value::<LivePluginInstallPreview>(val.clone())
                    && let Some(handle) = preview.handle
                {
                    self.discard_staged_plan_on_row(id, handle, cx);
                }
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<LivePluginInstallPreview>(val.clone()) {
                    Ok(preview) => {
                        self.live_market.install.install_preview = Some(preview);
                        self.live_market.install.install_preview_error = None;
                        self.live_market.install.install_error = None;
                    }
                    Err(_) => {
                        self.live_market.install.install_preview = None;
                        self.live_market.install.install_preview_error =
                            Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.install.install_preview = None;
                    self.live_market.install.install_preview_error = Some(code.clone());
                }
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .install
            .install_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches {
                return true;
            }
            match result {
                Ok(val) => match serde_json::from_value::<PluginInstallResponse>(val.clone()) {
                    Ok(resp) if resp.installed.iter().any(|p| p.id == resp.plugin.id) => {
                        if let Some(ov) = self.live_market.overview.as_mut() {
                            ov.plugins.installed = resp.installed;
                        }
                        self.live_market.ignore_next_plugin_event = true;
                        self.live_market.install.clear_modal_results();
                        self.live_market.install.modal_mode = None;
                        if !self.is_remote_workspace() {
                            self.live_settings.system.extensions.invalidate();
                        }
                        let plugin_id = resp.plugin.id.clone();
                        let title = resp.plugin.title.clone();
                        let suppress_nav =
                            std::mem::take(&mut self.live_market.install.plugin_suppress_nav);
                        let has_more_plugins = self.advance_wizard_plugin_queue(cx);
                        if !has_more_plugins && !suppress_nav {
                            self.live_market.space = Some(MarketSpace::Installed);
                            self.live_market.installed_filter = Some(InstalledFilter::Plugins);
                            self.open_live_market_detail(
                                LiveDetailTarget::InstalledPlugin(plugin_id),
                                cx,
                            );
                        }
                        self.notice(
                            if self.theme.zh {
                                format!("已安装插件：{title}")
                            } else {
                                format!("Installed plugin: {title}")
                            },
                            cx,
                        );
                        cx.notify();
                    }
                    Ok(_) | Err(_) => {
                        if let Some(preview) = self.live_market.install.install_preview.as_mut() {
                            preview.handle = None;
                            preview.installable = false;
                        }
                        let code = "request_failed".to_owned();
                        self.live_market.install.install_error = Some(code.clone());
                        self.notice(market_error_label(&code, self.theme), cx);
                        cx.notify();
                    }
                },
                Err(code) => {
                    if let Some(preview) = self.live_market.install.install_preview.as_mut() {
                        preview.handle = None;
                        preview.installable = false;
                    }
                    self.live_market.install.install_error = Some(code.clone());
                    self.notice(market_error_label(code, self.theme), cx);
                    cx.notify();
                }
            }
            return true;
        }

        false
    }

    /// Renders an inline undo banner after an undoable plugin uninstall, calling `restorePlugin`.
    pub(crate) fn render_live_plugin_undo_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let undo = self.live_market.uninstall_undo.as_ref()?;
        let t = self.theme;
        let plugin_id = undo.plugin_id.clone();
        let restoring = undo.restoring;
        let text = if t.zh {
            format!(
                "已卸载插件「{}」，可在短暂窗口内撤销恢复（保留原设置与密钥）。",
                undo.title
            )
        } else {
            format!(
                "Uninstalled \"{}\". You can undo now to restore its settings, secrets, and items.",
                undo.title
            )
        };

        let mut banner = col()
            .w_full()
            .gap(px(6.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(8.))
                            .child(icon("InformationCircleIcon", 15., t.c("shell-ink")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-text"))
                                    .child(text),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    "live-mkt-plugin-undo-restore",
                                    if restoring {
                                        t.tr("Restoring…", "恢复中…")
                                    } else {
                                        t.tr("Undo", "撤销卸载")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(restoring, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_plugin_restore(plugin_id.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-plugin-undo-dismiss",
                                    t.tr("Dismiss", "关闭"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(restoring, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.dismiss_live_plugin_undo(cx);
                                    },
                                )),
                            ),
                    ),
            );

        if let Some(code) = undo.error.as_deref() {
            banner = banner.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(code, t)),
            );
        }

        Some(banner)
    }

    /// Processes responses belonging to the unified Add wizard and Import from agents modal
    /// (`add.*` actions). Returns `true` when the response token was consumed.
    pub(crate) fn receive_market_add_wizard(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.receive_market_wizard_response(id, token, result, window, cx)
            || self.receive_market_agent_import_response(id, token, result, window, cx)
    }

    /// Renders the unified Smart Add or Import from agents modal overlay when open.
    pub(crate) fn render_market_add_wizard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if let Some(modal) = self.render_smart_add_modal(window, cx) {
            return Some(modal);
        }
        self.render_agent_import_modal(window, cx)
    }

    /// Renders the GitHub / Local folder & `.zip` plugin install modal overlay when open,
    /// or falls back to the active unified Smart Add / Import from agents wizard modal.
    pub(crate) fn render_live_plugin_install_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let Some(mode) = self.live_market.install.modal_mode else {
            return if self.market_add_wizard_open() {
                self.render_market_add_wizard(window, cx)
            } else {
                None
            };
        };
        let t = self.theme;
        let narrow = self.market_sheet_width(window) <= 760.;
        let busy = self.live_market.install.is_busy();
        let discovering = self.live_market.install.discover_pending.is_some();
        let inspecting = self.live_market.install.inspect_pending.is_some();
        let installing = self.live_market.install.install_pending.is_some();
        let picking = self.live_market.install.picking_path;
        let scroll = self.live_market.install.scroll.clone();

        let github_input = if mode == PluginInstallModalMode::Github {
            Some(self.ensure_plugin_github_input(window, cx))
        } else {
            None
        };
        let local_input = if mode == PluginInstallModalMode::Local {
            Some(self.ensure_plugin_local_input(window, cx))
        } else {
            None
        };

        let title_str = match mode {
            PluginInstallModalMode::Github => t.tr("Install plugin from link", "从链接安装插件"),
            PluginInstallModalMode::Local => t.tr(
                "Install plugin from folder or .zip",
                "从本地目录或 .zip 安装插件",
            ),
        };
        let subtitle_str = match mode {
            PluginInstallModalMode::Github => t.tr(
                "Paste a GitHub URL, owner/repo, Kettu Marketplace link, or local folder / .zip path.",
                "粘贴 GitHub 仓库链接、owner/repo、Kettu 市场链接或本地目录 / .zip 路径。",
            ),
            PluginInstallModalMode::Local => t.tr(
                "Choose a local plugin folder or .zip archive, or paste its absolute path.",
                "选择本地插件文件夹或 .zip 压缩包，或直接粘贴绝对路径。",
            ),
        };

        let batch_total = self.live_market.install.wizard.plugin_batch_total;
        let batch_index = self.live_market.install.wizard.plugin_batch_index;

        let header = row()
            .w_full()
            .flex_none()
            .flex_wrap()
            .justify_between()
            .items_start()
            .gap(px(12.))
            .pb(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w(px(220.))
                    .max_w_full()
                    .gap(px(3.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(text_medium(title_str))
                                    .text_color(t.c("shell-strong"))
                                    .child(title_str),
                            )
                            .when(batch_total > 1 && batch_index > 0, |r| {
                                r.child(status_pill(
                                    t,
                                    if t.zh {
                                        format!("第 {batch_index} / {batch_total} 个插件")
                                    } else {
                                        format!("Plugin {batch_index} / {batch_total}")
                                    },
                                    PillTone::Info,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(subtitle_str),
                    ),
            )
            .child(crate::settings::controls::segmented_enabled(
                t,
                "live-plug-source",
                mode,
                &[
                    (
                        PluginInstallModalMode::Github,
                        t.tr("GitHub / Link", "GitHub / 链接"),
                    ),
                    (
                        PluginInstallModalMode::Local,
                        t.tr("Local / .zip", "本地 / .zip"),
                    ),
                ],
                !busy,
                cx,
                move |this, next, window, cx| {
                    if next == mode || this.live_market.install.is_busy() {
                        return;
                    }
                    match next {
                        PluginInstallModalMode::Github => {
                            this.open_live_plugin_github_install(None, window, cx)
                        }
                        PluginInstallModalMode::Local => {
                            this.open_live_plugin_local_install(None, window, cx)
                        }
                    }
                },
            ));

        let mut body = col().w_full().gap(px(12.));

        // Source input bar
        if let Some(inp) = github_input {
            let current_val = inp.read(cx).value().trim().to_owned();
            let can_scan = !current_val.is_empty() && !busy;
            let is_direct_kettu = matches!(
                parse_pasted_plugin_link(&current_val),
                PastedPluginLink::KettuListingId(_) | PastedPluginLink::KettuHandleSlug { .. }
            );
            let val_for_click = current_val;
            body = body.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(220.)).child(kettu_input(
                        &inp,
                        Some("Link01Icon"),
                        true,
                        34.,
                        t,
                    )))
                    .child(
                        button_base(
                            "live-plug-modal-gh-scan",
                            if discovering || inspecting {
                                t.tr("Checking…", "检查中…")
                            } else if is_direct_kettu {
                                t.tr("Inspect", "预检")
                            } else {
                                t.tr("Scan", "扫描")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(!can_scan, |el| el.opacity(0.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if !val_for_click.is_empty() {
                                    this.submit_live_plugin_link_input(
                                        val_for_click.clone(),
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )),
                    ),
            );
        } else if let Some(inp) = local_input {
            let current_val = inp.read(cx).value().trim().to_owned();
            let can_scan = !current_val.is_empty() && !busy && !picking;
            let val_for_click = current_val;
            let is_remote = self.is_remote_workspace();
            body = body.child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(220.)).child(kettu_input(
                                &inp,
                                Some("Folder01Icon"),
                                true,
                                34.,
                                t,
                            )))
                            .child(
                                button_base(
                                    "live-plug-modal-local-scan",
                                    if discovering {
                                        t.tr("Scanning…", "扫描中…")
                                    } else {
                                        t.tr("Inspect", "检查路径")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!can_scan, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !val_for_click.is_empty() {
                                            this.request_live_plugin_discover_local(
                                                val_for_click.clone(),
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    )
                    .when(!is_remote, |el| {
                        el.child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    button_base(
                                        "live-plug-modal-pick-folder",
                                        t.tr("Choose folder…", "选择文件夹…"),
                                        Some("Folder01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy || picking, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.pick_live_plugin_local_target(false, window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "live-plug-modal-pick-zip",
                                        t.tr("Choose .zip file…", "选择 .zip 文件…"),
                                        Some("File01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy || picking, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.pick_live_plugin_local_target(true, window, cx);
                                        },
                                    )),
                                ),
                        )
                    }),
            );
        }

        if let Some(code) = self.live_market.install.discover_error.as_deref() {
            body = body.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(code, t)),
            );
        }

        // Discovery candidates list (when multi-package or no preview active yet)
        if let Some(disc) = self.live_market.install.discover_result.clone()
            && self.live_market.install.install_preview.is_none()
            && !inspecting
        {
            if disc.candidates.is_empty() {
                body = body.child(
                    div()
                        .w_full()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No valid Kettu plugin packages (plugin.json) were found at this location.",
                            "在该位置未发现有效的 Kettu 插件包（plugin.json）。",
                        )),
                );
            } else {
                let mut list = col().w_full().gap(px(8.)).child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(t.tr("Found plugins", "发现的插件包")))
                        .text_color(t.c("shell-muted"))
                        .child(if t.zh {
                            format!(
                                "在 {} 中发现 {} 个插件：",
                                disc.source_label,
                                disc.candidates.len()
                            )
                        } else {
                            format!(
                                "Found {} plugin(s) in {}:",
                                disc.candidates.len(),
                                disc.source_label
                            )
                        }),
                );

                for (idx, cand) in disc.candidates.into_iter().enumerate() {
                    let mut meta_bits: Vec<String> = Vec::new();
                    if !cand.subpath.is_empty() {
                        meta_bits.push(cand.subpath.clone());
                    }
                    if cand.tools_count > 0 {
                        meta_bits.push(if t.zh {
                            format!("{} 个工具", cand.tools_count)
                        } else {
                            format!("{} tool(s)", cand.tools_count)
                        });
                    }
                    if cand.views_count > 0 {
                        meta_bits.push(if t.zh {
                            format!("{} 个视图", cand.views_count)
                        } else {
                            format!("{} view(s)", cand.views_count)
                        });
                    }
                    if cand.permissions_count > 0 {
                        meta_bits.push(if t.zh {
                            format!("{} 项权限", cand.permissions_count)
                        } else {
                            format!("{} permission(s)", cand.permissions_count)
                        });
                    }
                    let handle_opt = cand.handle.clone();
                    let row_id = format!("live-plug-cand-{idx}");
                    let mut item_card = col()
                        .w_full()
                        .gap(px(6.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(if cand.valid {
                            t.c("border-subtle")
                        } else {
                            t.c("tone-amber-edge")
                        })
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w(px(160.))
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .flex_wrap()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(text_medium(&cand.name))
                                                        .text_color(t.c("shell-strong"))
                                                        .child(cand.name.clone()),
                                                )
                                                .when_some(cand.version.clone(), |r, v| {
                                                    r.child(status_pill(
                                                        t,
                                                        format!("v{v}"),
                                                        PillTone::Neutral,
                                                    ))
                                                })
                                                .when(cand.is_archive, |r| {
                                                    r.child(status_pill(t, ".zip", PillTone::Info))
                                                })
                                                .when(cand.has_script, |r| {
                                                    r.child(status_pill(
                                                        t,
                                                        t.tr("Script", "含脚本"),
                                                        PillTone::Info,
                                                    ))
                                                }),
                                        )
                                        .when(!meta_bits.is_empty(), |c| {
                                            c.child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(meta_bits.join(" · ")),
                                            )
                                        }),
                                )
                                .child(if cand.valid {
                                    button_base(
                                        SharedString::from(row_id),
                                        t.tr("Review & Install", "预检并安装"),
                                        Some("Shield01Icon"),
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(h) = handle_opt.clone() {
                                            this.request_live_plugin_modal_inspect(
                                                json!({ "kind": "candidate", "handle": h }),
                                                cx,
                                            );
                                        }
                                    }))
                                    .into_any_element()
                                } else {
                                    status_pill(t, t.tr("Invalid", "无效包"), PillTone::Warn)
                                        .into_any_element()
                                }),
                        );
                    if !cand.description.is_empty() {
                        item_card = item_card.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-text"))
                                .child(cand.description),
                        );
                    }
                    if let Some(problem) = cand.problem {
                        item_card = item_card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-amber"))
                                .child(problem),
                        );
                    }
                    list = list.child(item_card);
                }
                body = body.child(list);
            }
        }

        if inspecting {
            body = body.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Inspecting plugin package contents and permissions on host…",
                                "正在宿主机预检插件包内容、权限与依赖…",
                            )),
                    ),
            );
        } else if let Some(code) = self.live_market.install.install_preview_error.clone() {
            let retry_source = self.live_market.install.last_inspect_source.clone();
            body = body.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(&code, t)),
                    )
                    .when_some(retry_source, |r, src| {
                        r.child(
                            button_base(
                                "live-plug-modal-retry-inspect",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_live_plugin_modal_inspect(src.clone(), cx);
                                },
                            )),
                        )
                    }),
            );
        } else if let Some(preview) = self.live_market.install.install_preview.clone() {
            let can_confirm = preview.installable && preview.handle.is_some();
            let heading = if preview.replaces {
                if t.zh {
                    format!("替换安装：{}", preview.title)
                } else {
                    format!("Replace {}", preview.title)
                }
            } else if t.zh {
                format!("安装：{}", preview.title)
            } else {
                format!("Install {}", preview.title)
            };
            let meta_line = preview_meta_line(&preview, t);
            let mut preview_box = col()
                .w_full()
                .gap(px(12.))
                .p(px(14.))
                .rounded(px(10.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(if preview.installable {
                    t.c("border-default")
                } else {
                    t.c("tone-red-edge")
                })
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(3.))
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .child(icon("Shield01Icon", 15., t.c("shell-ink")))
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(text_medium(&heading))
                                                .text_color(t.c("shell-strong"))
                                                .child(heading),
                                        )
                                        .when(preview.official, |r| r.child(verified_badge(t))),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(meta_line),
                                ),
                        )
                        .when(!can_confirm && !preview.installable, |r| {
                            r.child(status_pill(t, t.tr("Blocked", "已阻止"), PillTone::Bad))
                        }),
                )
                .child(render_plugin_preview_sections(&preview, t));

            if let Some(code) = self.live_market.install.install_error.clone() {
                let retry_source = self.live_market.install.last_inspect_source.clone();
                preview_box = preview_box.child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("tone-red-fill"))
                        .border_1()
                        .border_color(t.c("tone-red-edge"))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(t.c("tone-red"))
                                .child(market_error_label(&code, t)),
                        )
                        .when_some(retry_source, |r, src| {
                            r.child(
                                button_base(
                                    "live-plug-modal-reinspect",
                                    t.tr("Re-inspect", "重新预检"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_plugin_modal_inspect(src.clone(), cx);
                                    },
                                )),
                            )
                        }),
                );
            }

            let has_multi_candidates = self
                .live_market
                .install
                .discover_result
                .as_ref()
                .is_some_and(|d| d.candidates.len() > 1);
            let confirm_variant = if preview.recall.is_some() {
                BtnVariant::Danger
            } else {
                BtnVariant::Primary
            };
            let confirm_lbl = preview_confirm_button_label(&preview, installing, t);
            preview_box = preview_box.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(if has_multi_candidates {
                        button_base(
                            "live-plug-modal-back-cands",
                            t.tr("Back to list", "返回插件列表"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(installing, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.live_market.install.install_pending.is_none() {
                                this.discard_modal_plugin_preview_quiet(cx);
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                    } else {
                        div().into_any_element()
                    })
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-plug-modal-cancel-preview",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(installing, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.close_live_plugin_install_modal(cx);
                                    },
                                )),
                            )
                            .when(can_confirm, |r| {
                                r.child(
                                    button_base(
                                        "live-plug-modal-confirm-install",
                                        confirm_lbl.clone(),
                                        Some("Tick02Icon"),
                                        confirm_variant,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(installing, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.confirm_live_plugin_modal_install(cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            );
            body = body.child(preview_box);
        }

        let show_simple_close = self.live_market.install.install_preview.is_none();
        let card = card_surface(t)
            .w(if narrow { px(520.) } else { px(660.) })
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .child(header)
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .child(
                        div()
                            .id("live-plug-modal-scroll")
                            .h_full()
                            .max_h(px(540.))
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .pr(px(4.))
                            .child(body),
                    )
                    .child(scrollbar("live-plug-modal-scrollbar", &scroll, t)),
            )
            .when(show_simple_close, |el| {
                el.child(
                    row()
                        .w_full()
                        .flex_none()
                        .justify_end()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            button_base(
                                "live-plug-modal-close",
                                t.tr("Close", "关闭"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .when(installing, |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_live_plugin_install_modal(cx);
                            })),
                        ),
                )
            });

        Some(install_dialog(
            t,
            "live-plug-install-backdrop",
            "live-plug-install-card",
            title_str,
            card,
            Self::close_live_plugin_install_modal,
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LivePluginDiscoveryResponse, PastedPluginLink, format_bytes_compact,
        normalize_pasted_local_path, parse_pasted_plugin_link, preview_confirm_button_label,
        preview_meta_line,
    };
    use crate::{market_live::LivePluginInstallPreview, ui::Theme};

    #[test]
    fn deserializes_full_upstream_preview_with_recall_program_requires_and_stdio() {
        let preview: LivePluginInstallPreview = serde_json::from_str(
            r#"{
                "action": "inspectPlugin",
                "installable": true,
                "handle": "plan_0123456789abcdef0123456789abcdef",
                "refusalReason": null,
                "blockedReason": null,
                "sourceKind": "github",
                "sourceLabel": "acme/demo-plugin",
                "fromArchive": false,
                "development": false,
                "listingId": "",
                "name": "demo-plugin",
                "title": "Demo Plugin",
                "description": "Demo description",
                "publisher": "acme",
                "official": false,
                "version": "",
                "license": "MIT",
                "replaces": false,
                "replacesPluginId": null,
                "native": true,
                "hasScript": true,
                "scriptApi": 2,
                "permissions": [
                    {
                        "permission": "process.run",
                        "risk": "high",
                        "isNetwork": false,
                        "domain": null,
                        "nameKey": "plugin.permission.process.run",
                        "descriptionKey": "plugin.permission.process.run.desc",
                        "unknown": false
                    },
                    {
                        "permission": "network:api.example.com",
                        "risk": "caution",
                        "isNetwork": true,
                        "domain": "api.example.com",
                        "nameKey": null,
                        "descriptionKey": null,
                        "unknown": false
                    }
                ],
                "events": ["session.started"],
                "servers": [
                    {
                        "name": "local-mcp",
                        "serverType": "stdio",
                        "host": "npx demo-mcp",
                        "command": "npx demo-mcp",
                        "risk": "high"
                    }
                ],
                "adds": [{ "label": "tools", "items": ["demo.run"] }],
                "skippedSkills": [{ "name": "dup-skill", "from": "user" }],
                "recall": {
                    "id": "recall-2026-01",
                    "reason": "Known issue in 0.9",
                    "advice": "Wait for 1.0",
                    "recalledAt": 1700000000000
                },
                "program": {
                    "bar": null,
                    "name": "demo-helper",
                    "sizeBytes": 1572864,
                    "fromFolder": false,
                    "start": "demand",
                    "headless": true,
                    "hostedBuild": true
                },
                "requires": [
                    {
                        "plugin": "base-kit",
                        "state": "missing",
                        "title": "Base Kit",
                        "pluginId": null,
                        "plan": {
                            "name": "base-kit",
                            "title": "Base Kit",
                            "description": "Shared helpers",
                            "version": "1.2.0",
                            "license": "MIT",
                            "native": false,
                            "hasScript": true,
                            "scriptApi": 1,
                            "permissions": [],
                            "events": [],
                            "servers": [],
                            "adds": [{ "label": "provides", "items": ["base.util"] }],
                            "skippedSkills": [],
                            "program": null,
                            "hasIgnoredHooks": false,
                            "warningsCount": 0
                        }
                    }
                ],
                "installCount": 2,
                "hasIgnoredHooks": true,
                "warningsCount": 1
            }"#,
        )
        .expect("full preview parses");
        assert!(preview.installable);
        assert_eq!(preview.listing_id, "");
        assert_eq!(preview.version, "");
        assert_eq!(preview.install_count, 2);
        assert_eq!(preview.recall.as_ref().unwrap().id, "recall-2026-01");
        assert_eq!(
            preview.program.as_ref().unwrap().name.as_deref(),
            Some("demo-helper")
        );
        assert_eq!(preview.requires.len(), 1);
        assert_eq!(preview.requires[0].plan.as_ref().unwrap().version, "1.2.0");
        assert_eq!(preview.servers[0].server_type, "stdio");

        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            preview_confirm_button_label(&preview, false, en),
            "Install anyway"
        );
        assert_eq!(
            preview_confirm_button_label(&preview, false, zh),
            "仍要安装"
        );
        assert!(preview_meta_line(&preview, en).contains("acme"));
    }

    #[test]
    fn deserializes_discovery_candidates_and_formats_sizes() {
        let resp: LivePluginDiscoveryResponse = serde_json::from_str(
            r#"{
                "sourceKind": "local",
                "sourceLabel": "my-plugins.zip",
                "candidates": [
                    {
                        "handle": "cand_0123456789abcdef0123456789abcdef",
                        "key": "local-zip:0",
                        "name": "Zip Plugin",
                        "slug": "zip-plugin",
                        "version": "0.4.0",
                        "description": "Bundled zip",
                        "subpath": "",
                        "sourceKind": "local",
                        "isArchive": true,
                        "valid": true,
                        "problem": null,
                        "hasScript": true,
                        "toolsCount": 2,
                        "viewsCount": 1,
                        "permissionsCount": 1
                    }
                ]
            }"#,
        )
        .expect("discovery parses");
        assert_eq!(resp.candidates.len(), 1);
        assert!(resp.candidates[0].is_archive);
        assert!(resp.candidates[0].valid);
        assert_eq!(format_bytes_compact(512), "512 B");
        assert_eq!(format_bytes_compact(2048), "2 KB");
        assert_eq!(format_bytes_compact(1_572_864), "1.5 MB");
    }

    #[test]
    fn parses_kettu_links_github_links_and_quoted_or_file_uri_local_paths() {
        assert_eq!(
            parse_pasted_plugin_link("kettu:plugaaaa23"),
            PastedPluginLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link("plugaaaa23"),
            PastedPluginLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link(
                "https://kettu.sh/marketplace/listings/plugaaaa23?ref=share#top"
            ),
            PastedPluginLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link("https://www.kettu.sh/marketplace/plugaaaa23/"),
            PastedPluginLink::KettuListingId("plugaaaa23".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link("kettu.sh/marketplace/@kettu-labs/review-kit"),
            PastedPluginLink::KettuHandleSlug {
                handle: "kettu-labs".to_owned(),
                slug: "review-kit".to_owned(),
            }
        );
        assert_eq!(
            parse_pasted_plugin_link("@kettu-labs/review-kit"),
            PastedPluginLink::KettuHandleSlug {
                handle: "kettu-labs".to_owned(),
                slug: "review-kit".to_owned(),
            }
        );
        assert_eq!(
            parse_pasted_plugin_link("https://github.com/acme/demo-plugin"),
            PastedPluginLink::Github("https://github.com/acme/demo-plugin".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link("acme/demo-plugin"),
            PastedPluginLink::Github("acme/demo-plugin".to_owned())
        );
        assert_eq!(
            parse_pasted_plugin_link("\"C:\\Users\\dev\\my plugin.zip\""),
            PastedPluginLink::LocalPath("C:\\Users\\dev\\my plugin.zip".to_owned())
        );
        assert_eq!(
            normalize_pasted_local_path("file:///C:/Users/dev/my%20plugin.zip"),
            "C:/Users/dev/my plugin.zip"
        );
        assert_eq!(
            normalize_pasted_local_path("file:///tmp/my%20plugin.zip"),
            "/tmp/my plugin.zip"
        );
    }
}
