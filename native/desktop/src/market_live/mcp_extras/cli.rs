//! Local `kettu agents` command-line access controls (`cli.agents.enabled`) inside
//! Built into Kettu. Mirrors upstream `features/marketplace/command-line.tsx`:
//! off by default, local host only, ready-to-paste PowerShell / Command Prompt / POSIX
//! commands without altering PATH or shell profiles.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Window, div, px};

use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, status_pill, text_medium,
        toggle_switch,
    },
    host::live::Availability,
    ui::{Theme, col, icon, row},
};

use super::CliAgentsWireCommand;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellKind {
    Posix,
    PowerShell,
    Cmd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExampleKind {
    Run,
    List,
    Help,
}

impl ShellKind {
    pub(super) fn format_line(self, argv: &[String]) -> String {
        match self {
            Self::Posix => posix_command_line(argv),
            Self::PowerShell => powershell_command_line(argv),
            Self::Cmd => cmd_command_line(argv),
        }
    }

    fn copy_label(self, copied: bool, t: Theme) -> &'static str {
        if copied {
            return t.tr("Copied", "已复制");
        }
        match self {
            Self::Posix => t.tr("Copy command", "复制命令"),
            Self::PowerShell => t.tr("Copy for PowerShell", "复制 PowerShell 命令"),
            Self::Cmd => t.tr("Copy for Command Prompt", "复制命令提示符命令"),
        }
    }

    fn main_copy_key(self) -> &'static str {
        match self {
            Self::Posix => "cli-main-posix",
            Self::PowerShell => "cli-main-ps",
            Self::Cmd => "cli-main-cmd",
        }
    }

    fn example_copy_key(self, example: ExampleKind) -> &'static str {
        match (example, self) {
            (ExampleKind::Run, Self::Posix) => "cli-run-posix",
            (ExampleKind::Run, Self::PowerShell) => "cli-run-ps",
            (ExampleKind::Run, Self::Cmd) => "cli-run-cmd",
            (ExampleKind::List, Self::Posix) => "cli-list-posix",
            (ExampleKind::List, Self::PowerShell) => "cli-list-ps",
            (ExampleKind::List, Self::Cmd) => "cli-list-cmd",
            (ExampleKind::Help, Self::Posix) => "cli-help-posix",
            (ExampleKind::Help, Self::PowerShell) => "cli-help-ps",
            (ExampleKind::Help, Self::Cmd) => "cli-help-cmd",
        }
    }
}

pub(super) fn shells_for_platform(is_windows: bool) -> &'static [ShellKind] {
    if is_windows {
        &[ShellKind::PowerShell, ShellKind::Cmd]
    } else {
        &[ShellKind::Posix]
    }
}

fn is_plain_posix(arg: &str) -> bool {
    !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        })
}

fn is_plain_windows(arg: &str) -> bool {
    !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'+' | b'=' | b':' | b'.' | b'/' | b'\\' | b'-')
        })
}

/// Formats `argv` for sh, bash, zsh and fish so every argument passes through unchanged.
pub(super) fn posix_command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if is_plain_posix(arg) {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Formats `argv` for PowerShell, prepending `& ` when the command itself is quoted
/// and doubling ASCII/curly single quotes inside single-quoted literals.
pub(super) fn powershell_command_line(argv: &[String]) -> String {
    let line = argv
        .iter()
        .map(|arg| {
            if is_plain_windows(arg) {
                arg.clone()
            } else {
                let mut quoted = String::with_capacity(arg.len() + 2);
                quoted.push('\'');
                for ch in arg.chars() {
                    quoted.push(ch);
                    if matches!(ch, '\'' | '\u{2018}'..='\u{201b}') {
                        quoted.push(ch);
                    }
                }
                quoted.push('\'');
                quoted
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if line.starts_with('\'') {
        format!("& {line}")
    } else {
        line
    }
}

/// Formats `argv` for Windows Command Prompt, escaping `%` outside double quotes so
/// environment variables such as `%PATH%` never expand.
pub(super) fn cmd_command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if is_plain_windows(arg) {
                arg.clone()
            } else {
                format!("\"{}\"", arg.replace('%', "\"^%\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_cli_argv(cli: &CliAgentsWireCommand, extra: &[String]) -> Vec<String> {
    let mut argv = Vec::with_capacity(1 + cli.args.len() + extra.len());
    argv.push(cli.command.clone());
    argv.extend(cli.args.iter().cloned());
    argv.extend(extra.iter().cloned());
    argv
}

impl Workbench {
    fn cli_default_project_path(&self) -> String {
        let Some(live) = &self.live else {
            return ".".to_owned();
        };
        let archived: HashSet<&str> = self
            .sidebar
            .projects
            .meta
            .archived_projects
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        live.projects
            .iter()
            .find(|p| {
                !p.missing
                    && !p.path.is_empty()
                    && !p.path.starts_with("remote://")
                    && !archived.contains(p.path.as_str())
            })
            .map(|p| p.path.clone())
            .unwrap_or_else(|| ".".to_owned())
    }

    fn cli_default_agent_id(&self) -> String {
        let preferred = self
            .settings
            .default_agent_id
            .as_deref()
            .filter(|id| !id.is_empty());
        if let Some(live) = &self.live {
            let mut usable = live
                .agents()
                .iter()
                .filter(|a| matches!(a.state, Availability::Available | Availability::Unchecked));
            if let Some(pref) = preferred
                && let Some(found) = usable.clone().find(|a| a.id == pref)
            {
                return found.id.clone();
            }
            if let Some(first) = usable.next() {
                return first.id.clone();
            }
        }
        preferred.unwrap_or("claude-code").to_owned()
    }

    fn cli_run_example_args(&self, t: Theme) -> Vec<String> {
        vec![
            "run".to_owned(),
            "--project".to_owned(),
            self.cli_default_project_path(),
            "--agent".to_owned(),
            self.cli_default_agent_id(),
            "--prompt".to_owned(),
            t.tr("Describe the task here", "在这里写要做的事")
                .to_owned(),
        ]
    }

    /// Renders the local `kettu agents` Command line access card inside Built into Kettu.
    /// Hidden on paired remote workspaces because only the local computer may toggle its CLI.
    pub(crate) fn render_command_line_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.is_remote_workspace() {
            return None;
        }
        if self
            .live_market
            .mcp_extras
            .bound_row
            .is_some_and(|r| r != self.active)
        {
            self.live_market.mcp_extras.reset_for_row();
        }
        if !self.live_market.mcp_extras.external_loaded
            && !self.live_market.mcp_extras.is_loading_external()
            && self.live.is_some()
            && self.services_ready()
        {
            self.refresh_external_mcp_status(cx);
        }

        let t = self.theme;
        let narrow = window.viewport_size().width <= px(760.);
        let loaded = self.live_market.mcp_extras.external_loaded;
        let loading = self.live_market.mcp_extras.is_loading_external();
        let updating = self.live_market.mcp_extras.is_updating_cli();
        let can_edit_cli = self.live_market.mcp_extras.can_edit_cli;
        let enabled = self.live_market.mcp_extras.cli_settings.enabled;
        let cli = self.live_market.mcp_extras.cli.clone();
        let error = self.live_market.mcp_extras.cli_error.clone();
        let more_open = self.live_market.mcp_extras.cli_more_open;
        let copied_key = self.live_market.mcp_extras.copied_key;

        let toggle_disabled = !can_edit_cli || updating || (cli.is_none() && !enabled);

        let mut card = card_surface(t)
            .w_full()
            .p(px(14.))
            .gap(px(12.))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(icon("CommandLineIcon", 15., t.c("text-secondary")))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr("Command line", "命令行")),
                                    )
                                    .child(status_pill(
                                        t,
                                        if enabled {
                                            t.tr("Enabled", "已开启")
                                        } else {
                                            t.tr("Off", "未开启")
                                        },
                                        if enabled {
                                            PillTone::Ok
                                        } else {
                                            PillTone::Neutral
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Scripts and other tools on this computer could start sessions in your projects with a command.",
                                        "开启后，本机的脚本和其他工具可以用命令在你的项目里新建会话。",
                                    )),
                            ),
                    )
                    .child(
                        toggle_switch("market-cli-agents-enable", enabled, t)
                            .when(toggle_disabled, |s| s.opacity(0.55))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !toggle_disabled
                                    && !this.live_market.mcp_extras.is_updating_cli()
                                {
                                    this.update_cli_agents(!enabled, cx);
                                }
                            })),
                    ),
            );

        if let Some(err) = error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(err),
                    ),
            );
        }

        if !loaded && loading {
            return Some(
                card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading command line status…", "正在加载命令行状态…")),
                ),
            );
        }

        if loaded && cli.is_none() {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "This build of Kettu has no command line.",
                        "这个版本的 Kettu 不带命令行。",
                    )),
            );
        }

        if !enabled {
            return Some(card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Commands only reach sessions started from the command line, never your other sessions, and cannot use Full access. Turning this off stops them at once. Kettu does not change your PATH or shell settings.",
                        "命令只能操作由命令行新建的会话，碰不到你的其他会话，也不能使用完全访问。关闭后命令立刻不可用。Kettu 不会改动系统 PATH 或 shell 配置。",
                    )),
            ));
        }

        let Some(cli_cmd) = cli else {
            return Some(card);
        };

        let shells = shells_for_platform(cfg!(target_os = "windows"));
        let run_args = self.cli_run_example_args(t);
        let run_argv = build_cli_argv(&cli_cmd, &run_args);
        let primary_line = shells[0].format_line(&run_argv);

        let mut quick_actions = row().w_full().flex_wrap().gap(px(6.));
        for &shell in shells {
            let key = shell.main_copy_key();
            let line = shell.format_line(&run_argv);
            let label = shell.copy_label(copied_key == Some(key), t);
            quick_actions = quick_actions.child(
                button_base(
                    SharedString::from(format!("market-cli-copy-{key}")),
                    label,
                    Some("Copy01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.copy_external_mcp_text(key, line.clone(), cx);
                })),
            );
        }
        quick_actions = quick_actions.child(
            button_base(
                "market-cli-more-commands",
                if more_open {
                    t.tr("Hide commands", "收起命令")
                } else {
                    t.tr("More commands", "更多命令")
                },
                Some(if more_open {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                }),
                BtnVariant::Ghost,
                BtnSize::Xs,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_market.mcp_extras.cli_more_open =
                    !this.live_market.mcp_extras.cli_more_open;
                cx.notify();
            })),
        );

        card = card.child(
            col()
                .w_full()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(primary_line),
                )
                .child(quick_actions),
        );

        if more_open {
            let list_args = vec!["list".to_owned()];
            let help_args = vec!["--help".to_owned()];
            let examples: [(ExampleKind, &str, &str, Vec<String>); 3] = [
                (
                    ExampleKind::Run,
                    t.tr("Start a session", "新建会话"),
                    t.tr(
                        "Change the project, agent and prompt to your own. It prints the new session’s ID.",
                        "把项目、智能体和提示词换成你自己的，命令会输出新会话的 ID。",
                    ),
                    run_argv,
                ),
                (
                    ExampleKind::List,
                    t.tr("List agents", "列出智能体"),
                    t.tr(
                        "The agents you can name, with their models and permission modes.",
                        "可以使用的智能体，以及它们的模型和权限模式。",
                    ),
                    build_cli_argv(&cli_cmd, &list_args),
                ),
                (
                    ExampleKind::Help,
                    t.tr("See every command", "查看全部命令"),
                    t.tr(
                        "Send a follow-up, wait for a reply, read the history and more.",
                        "继续发消息、等待回复、读取历史等。",
                    ),
                    build_cli_argv(&cli_cmd, &help_args),
                ),
            ];

            let mut panel = col()
                .w_full()
                .gap(px(10.))
                .p(px(12.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Paste a command into a terminal, or call it from your own tools, while Kettu is running.",
                            "Kettu 运行时，把命令粘贴到终端，或在你自己的工具里调用。",
                        )),
                );

            for (kind, title, desc, argv) in examples {
                let mut section = col()
                    .w_full()
                    .gap(px(6.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(text_medium(title))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(desc),
                    );

                for &shell in shells {
                    let key = shell.example_copy_key(kind);
                    let line = shell.format_line(&argv);
                    let line_copy = line.clone();
                    let label = shell.copy_label(copied_key == Some(key), t);
                    section = section.child(
                        div()
                            .w_full()
                            .flex()
                            .when(narrow, |el| el.flex_col().gap(px(6.)))
                            .when(!narrow, |el| {
                                el.flex_row().items_center().justify_between().gap(px(8.))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(8.))
                                    .py(px(6.))
                                    .rounded(px(6.))
                                    .bg(t.c("bg-app"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(line),
                            )
                            .child(
                                button_base(
                                    SharedString::from(format!("market-cli-copy-{key}")),
                                    label,
                                    Some("Copy01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_external_mcp_text(key, line_copy.clone(), cx);
                                    },
                                )),
                            ),
                    );
                }
                panel = panel.child(section);
            }

            card = card.child(panel);
        }

        Some(card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Commands only reach sessions started from the command line, never your other sessions, and cannot use Full access. Turning this off stops them at once. Kettu does not change your PATH or shell settings.",
                    "命令只能操作由命令行新建的会话，碰不到你的其他会话，也不能使用完全访问。关闭后命令立刻不可用。Kettu 不会改动系统 PATH 或 shell 配置。",
                )),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn posix_command_line_matches_upstream_quoting() {
        assert_eq!(
            posix_command_line(&s(&["/opt/kettu", "agents", "list"])),
            "/opt/kettu agents list"
        );
        assert_eq!(
            posix_command_line(&s(&[
                "/Applications/My Apps/Kettu.app",
                "it's",
                "$(touch pwned) `id` $HOME",
                "",
            ])),
            "'/Applications/My Apps/Kettu.app' 'it'\\''s' '$(touch pwned) `id` $HOME' ''"
        );
    }

    #[test]
    fn powershell_command_line_matches_upstream_quoting() {
        assert_eq!(
            powershell_command_line(&s(&[r"C:\Program Files\Kettu\k.exe", "agents", "$env:X",])),
            r"& 'C:\Program Files\Kettu\k.exe' agents '$env:X'"
        );
        assert_eq!(
            powershell_command_line(&s(&[r"C:\k.exe", "O'Neil\u{2019}s"])),
            "C:\\k.exe 'O''Neil\u{2019}\u{2019}s'"
        );
    }

    #[test]
    fn cmd_command_line_matches_upstream_quoting() {
        assert_eq!(
            cmd_command_line(&s(&[r"C:\Users\张 三\k.exe", "agents", "a & b"])),
            "\"C:\\Users\\张 三\\k.exe\" agents \"a & b\""
        );
        assert_eq!(cmd_command_line(&s(&["%PATH%"])), "\"\"^%\"PATH\"^%\"\"");
    }

    #[test]
    fn platform_shells_and_argv_builder_cover_windows_and_posix() {
        assert_eq!(
            shells_for_platform(true),
            &[ShellKind::PowerShell, ShellKind::Cmd]
        );
        assert_eq!(shells_for_platform(false), &[ShellKind::Posix]);

        let cli = CliAgentsWireCommand {
            command: r"C:\Program Files\Kettu\kettu-mcp-bridge.exe".to_owned(),
            args: s(&["agents", "--data", r"C:\Users\Alice\Kettu GPUI Dev"]),
        };
        let argv = build_cli_argv(&cli, &s(&["list"]));
        assert_eq!(
            argv,
            s(&[
                r"C:\Program Files\Kettu\kettu-mcp-bridge.exe",
                "agents",
                "--data",
                r"C:\Users\Alice\Kettu GPUI Dev",
                "list",
            ])
        );
        assert!(ShellKind::PowerShell.format_line(&argv).starts_with("& '"));
        assert!(ShellKind::Cmd.format_line(&argv).starts_with('"'));
        assert!(ShellKind::Posix.format_line(&argv).starts_with('\''));
    }
}
