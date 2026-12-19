//! Shell reply command extraction, validation, and explicit confirmation bar.
//!
//! Aligns with Kettu's `command.ts`, `command-bar.tsx`, and `terminal-agent.ts`
//! semantics: only complete fenced shell blocks on local started live sessions
//! are runnable, and every execution requires the user to see the full command
//! and explicitly confirm it.

use std::collections::HashMap;

use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Stateful, WhiteSpace, div,
    prelude::*, px,
};

use crate::{
    Workbench,
    terminal_live::reply::BlockKey,
    ui::{Theme, col, icon, row},
};

use super::{MdBlockKind, parse_markdown_slice};

/// Maximum command length accepted by Kettu's terminal host (16 KiB).
pub(crate) const MAX_TERMINAL_COMMAND: usize = 16 * 1024;

const POSIX_LANGS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "shell",
    "console",
    "shell-session",
    "shellsession",
];
const WINDOWS_LANGS: &[&str] = &["powershell", "pwsh", "ps1", "cmd", "bat"];
const TRANSCRIPT_LANGS: &[&str] = &["console", "shell-session", "shellsession"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyCommandProblem {
    UnsupportedLanguage,
    Empty,
    TooLong,
    Control,
    Invisible,
}

/// Whether a fenced code block language holds shell commands runnable on the target platform.
pub(crate) fn is_command_language_for_platform(language: &str, is_windows: bool) -> bool {
    let lang = language.trim().to_ascii_lowercase();
    POSIX_LANGS.contains(&lang.as_str()) || (is_windows && WINDOWS_LANGS.contains(&lang.as_str()))
}

/// Whether the language tag is a transcript whose `$ ` lines are commands and the rest output.
pub(crate) fn is_transcript(language: &str) -> bool {
    let lang = language.trim().to_ascii_lowercase();
    TRANSCRIPT_LANGS.contains(&lang.as_str())
}

/// Normalize CRLF to LF and strip at most one trailing newline.
pub(crate) fn normalize_code_newlines(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    normalized
        .strip_suffix('\n')
        .unwrap_or(&normalized)
        .to_owned()
}

/// Extract the command text from a block: `$ ` lines for transcripts, else the whole block.
pub(crate) fn block_command(code: &str, language: &str) -> String {
    let text = normalize_code_newlines(code);
    if !is_transcript(language) {
        return text;
    }
    text.split('\n')
        .filter_map(|line| line.strip_prefix("$ "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Check a command extracted from a reply block: it runs as shown or not at all.
pub(crate) fn reply_command_problem(command: &str) -> Option<ReplyCommandProblem> {
    if command.trim().is_empty() {
        return Some(ReplyCommandProblem::Empty);
    }
    if command.len() > MAX_TERMINAL_COMMAND {
        return Some(ReplyCommandProblem::TooLong);
    }
    for ch in command.chars() {
        let code = ch as u32;
        if (code <= 0x08) || (0x0B..=0x1F).contains(&code) || (0x7F..=0x9F).contains(&code) {
            return Some(ReplyCommandProblem::Control);
        }
        if is_invisible_obfuscation(ch) {
            return Some(ReplyCommandProblem::Invisible);
        }
    }
    None
}

fn is_invisible_obfuscation(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xE0000..=0xE007F
    )
}

/// Extract and validate a runnable shell command for a given platform.
pub(crate) fn extract_reply_command(
    code: &str,
    raw_lang: &str,
    is_fenced: bool,
    is_windows: bool,
) -> Result<String, ReplyCommandProblem> {
    if !is_fenced || !is_command_language_for_platform(raw_lang, is_windows) {
        return Err(ReplyCommandProblem::UnsupportedLanguage);
    }
    let command = block_command(code, raw_lang);
    if let Some(problem) = reply_command_problem(&command) {
        return Err(problem);
    }
    Ok(command)
}

/// Extract and validate a runnable shell command for the local host platform.
pub(crate) fn extract_local_reply_command(
    code: &str,
    raw_lang: &str,
    is_fenced: bool,
) -> Option<String> {
    extract_reply_command(code, raw_lang, is_fenced, cfg!(target_os = "windows")).ok()
}

/// Re-parse a complete assistant markdown message and extract the `code_ix`-th code block's
/// validated command. Returns `None` if the markdown has an unclosed fence or the block is not a
/// valid runnable shell command.
pub(crate) fn extract_reply_command_from_markdown(
    raw_md: &str,
    code_ix: usize,
    is_windows: bool,
) -> Option<String> {
    if super::has_unclosed_code_fence(raw_md) {
        return None;
    }
    let blocks = parse_markdown_slice(raw_md, 0);
    let mut cur = 0usize;
    for block in &blocks {
        if let Some(found) = find_code_block_command(&block.kind, code_ix, &mut cur, is_windows) {
            return found;
        }
    }
    None
}

fn find_code_block_command(
    kind: &MdBlockKind,
    target_ix: usize,
    cur: &mut usize,
    is_windows: bool,
) -> Option<Option<String>> {
    match kind {
        MdBlockKind::Code(code) => {
            if *cur == target_ix {
                return Some(
                    extract_reply_command(
                        code.code.as_ref(),
                        code.raw_lang.as_ref(),
                        code.is_fenced,
                        is_windows,
                    )
                    .ok(),
                );
            }
            *cur += 1;
            None
        }
        MdBlockKind::BlockQuote { blocks, .. } => {
            for sub in blocks {
                if let Some(found) = find_code_block_command(sub, target_ix, cur, is_windows) {
                    return Some(found);
                }
            }
            None
        }
        MdBlockKind::List { items } => {
            for item in items {
                for sub in &item.blocks {
                    if let Some(found) = find_code_block_command(sub, target_ix, cur, is_windows) {
                        return Some(found);
                    }
                }
            }
            None
        }
        MdBlockKind::Paragraph(_)
        | MdBlockKind::Heading { .. }
        | MdBlockKind::Table(_)
        | MdBlockKind::Rule => None,
    }
}

/// Per-block UI snapshot rendered inside a local started assistant message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReplyBlockUiState {
    Idle,
    Confirming {
        command: String,
        notify: bool,
    },
    Pending {
        notify: bool,
    },
    Ran {
        terminal: String,
        tab_exists: bool,
        notified: bool,
        requested_notify: bool,
        focused_flash: bool,
    },
    Failed {
        message: SharedString,
    },
}

/// Owned snapshot of local reply-command eligibility and state for one assistant message.
#[derive(Clone, Debug)]
pub(crate) struct ReplyCommandContext {
    pub row: usize,
    pub session: String,
    pub anchor: String,
    pub agent_label: SharedString,
    pub narrow: bool,
    pub any_pending: bool,
    pub blocks: HashMap<usize, ReplyBlockUiState>,
}

impl ReplyCommandContext {
    pub(crate) fn block_key(&self, code_ix: usize) -> BlockKey {
        BlockKey {
            row: self.row,
            session: self.session.clone(),
            anchor: self.anchor.clone(),
            code_ix,
        }
    }

    pub(crate) fn state_for(&self, code_ix: usize) -> ReplyBlockUiState {
        self.blocks
            .get(&code_ix)
            .cloned()
            .unwrap_or(ReplyBlockUiState::Idle)
    }
}

/// Render the Run action button in a runnable shell code block header.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_run_button(
    session_ix: usize,
    msg_ix: usize,
    code_ix: usize,
    command: String,
    state: &ReplyBlockUiState,
    any_pending: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let is_confirming = matches!(state, ReplyBlockUiState::Confirming { .. });
    let is_pending = matches!(state, ReplyBlockUiState::Pending { .. });
    let is_ran = matches!(state, ReplyBlockUiState::Ran { .. });
    let disabled = is_pending || any_pending;
    let label = if is_pending {
        t.tr("Starting…", "启动中…")
    } else if is_confirming {
        t.tr("Confirming", "待确认")
    } else if is_ran {
        t.tr("Run again", "再次运行")
    } else {
        t.tr("Run", "运行")
    };
    let icon_name = if is_ran { "RepeatIcon" } else { "PlayIcon" };
    let fg = if is_confirming {
        t.c("primary-foreground")
    } else if is_pending {
        t.c("text-tertiary")
    } else {
        t.c("success")
    };
    let bg = if is_confirming {
        t.c("primary-from")
    } else {
        t.c("bg-surface")
    };

    row()
        .id((
            "code-reply-run",
            ((session_ix as u64) << 32) | ((msg_ix as u64) << 16) | (code_ix as u64),
        ))
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .gap(px(4.0))
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(if is_confirming {
            t.c("primary-from")
        } else {
            t.c("border-default")
        })
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| {
            d.cursor_pointer().hover(|s| {
                s.bg(if is_confirming {
                    t.c("primary-hover-from")
                } else {
                    t.c("bg-hover")
                })
            })
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if disabled {
                return;
            }
            this.open_reply_command_confirm(session_ix, msg_ix, code_ix, command.clone(), cx);
        }))
        .child(icon(icon_name, 12.5, fg))
        .child(label)
}

/// Render the confirmation drawer, pending banner, short focus feedback, or error strip
/// underneath a runnable reply shell block.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_reply_footer(
    msg_ix: usize,
    code_ix: usize,
    rctx_cmd: &ReplyCommandContext,
    state: &ReplyBlockUiState,
    code_family: &str,
    code_px: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let key = rctx_cmd.block_key(code_ix);
    let agent = rctx_cmd.agent_label.as_ref();
    let uid = ((rctx_cmd.row as u64) << 32) | ((msg_ix as u64) << 16) | (code_ix as u64);

    match state {
        ReplyBlockUiState::Idle => None,
        ReplyBlockUiState::Confirming { command, notify } => {
            let line_count = command.lines().count().max(1);
            let is_multiline = command.contains('\n');
            let notify_checked = *notify;
            let notify_label = if t.zh {
                format!("通知 {agent} 查看输出")
            } else {
                format!("Notify {agent} to follow output")
            };
            let notify_hint = if notify_checked {
                if t.zh {
                    format!("将在新终端中运行，并告知 {agent} 跟踪输出。")
                } else {
                    format!("Runs in a new terminal and tells {agent} to follow the output.")
                }
            } else if t.zh {
                format!("仅在新终端中运行，不通知 {agent}。")
            } else {
                format!("Runs in a new terminal without telling {agent}.")
            };
            let line_badge = if t.zh {
                format!("共 {line_count} 行完整命令")
            } else if line_count == 1 {
                "1 line".to_owned()
            } else {
                format!("{line_count} lines · full command")
            };

            let toggle_key = key.clone();
            let cancel_key = key.clone();
            let confirm_key = key;

            let actions = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .child(
                    row()
                        .id(("reply-cmd-cancel", uid))
                        .role(Role::Button)
                        .aria_label(t.tr("Cancel", "取消"))
                        .flex_none()
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_reply_command_confirm(cancel_key.clone(), cx);
                        }))
                        .child(t.tr("Cancel", "取消")),
                )
                .child(
                    row()
                        .id(("reply-cmd-confirm", uid))
                        .role(Role::Button)
                        .aria_label(t.tr("Confirm & run", "确认运行"))
                        .flex_none()
                        .gap(px(5.0))
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("control-on"))
                        .border_1()
                        .border_color(t.c("control-on"))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("on-fill"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.confirm_reply_command(confirm_key.clone(), msg_ix, cx);
                        }))
                        .child(icon("PlayIcon", 12.0, t.c("on-fill")))
                        .child(t.tr("Confirm & run", "确认运行")),
                );

            Some(
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .bg(t.c("bg-surface"))
                    .border_t_1()
                    .border_color(t.c("border-default"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon("ComputerTerminal01Icon", 13.5, t.c("control-on")))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Confirm command to run in local terminal",
                                        "确认在本机终端运行以下命令",
                                    )),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(4.0))
                                    .bg(if is_multiline {
                                        t.c("warning-tint")
                                    } else {
                                        t.c("bg-subtle")
                                    })
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_multiline {
                                        t.c("warning")
                                    } else {
                                        t.c("text-secondary")
                                    })
                                    .child(line_badge),
                            ),
                    )
                    // Always show the exact, complete command with wrapping so nothing is hidden.
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .bg(t.c("bg-code-block"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .font_family(code_family.to_owned())
                            .text_size(px(code_px))
                            .line_height(px((code_px * 1.55).round()))
                            .text_color(t.c("text-primary"))
                            .whitespace_normal()
                            .child(command.clone()),
                    )
                    .child(
                        row()
                            .id(("reply-cmd-notify", uid))
                            .role(Role::CheckBox)
                            .aria_label(notify_label.clone())
                            .aria_toggled(notify_checked.into())
                            .w_full()
                            .min_w_0()
                            .items_start()
                            .gap(px(7.0))
                            .py(px(2.0))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_reply_command_notify(toggle_key.clone(), cx);
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .mt(px(2.0))
                                    .w(px(15.0))
                                    .h(px(15.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .map(|d| {
                                        if notify_checked {
                                            d.bg(t.c("control-on")).child(icon(
                                                "Tick02Icon",
                                                11.0,
                                                t.c("on-fill"),
                                            ))
                                        } else {
                                            d.bg(t.c("bg-surface"))
                                                .border_1()
                                                .border_color(t.c("border-strong"))
                                        }
                                    }),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.5))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(notify_label),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-secondary"))
                                            .child(notify_hint),
                                    ),
                            ),
                    )
                    .child(actions),
            )
        }
        ReplyBlockUiState::Pending { notify } => {
            let status = if *notify {
                if t.zh {
                    format!("正在本机终端中启动并准备通知 {agent}…")
                } else {
                    format!("Starting in local terminal and notifying {agent}…")
                }
            } else {
                t.tr("Starting in local terminal…", "正在本机终端中启动…")
                    .to_owned()
            };
            Some(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .bg(t.c("bg-surface"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(icon("ComputerTerminal01Icon", 13.0, t.c("control-on")))
                    .child(div().flex_1().min_w_0().child(status)),
            )
        }
        ReplyBlockUiState::Ran {
            terminal,
            tab_exists,
            notified,
            requested_notify,
            focused_flash,
        } => {
            let terminal_id = terminal.clone();
            let dismiss_key = key;
            let status_text = if *focused_flash {
                t.tr("Running · Focused terminal", "已启动 · 已聚焦终端")
            } else if *tab_exists {
                t.tr("Started in local terminal", "已在本机终端启动")
            } else {
                t.tr("Terminal closed", "对应终端已关闭")
            };
            let warn_not_notified = (*requested_notify && !*notified).then(|| {
                if t.zh {
                    format!("命令已在终端启动，但未能通知 {agent}。")
                } else {
                    format!("Command started in terminal, but could not notify {agent}.")
                }
            });

            Some(
                col()
                    .w_full()
                    .min_w_0()
                    .bg(if *focused_flash {
                        t.c("success-tint")
                    } else {
                        t.c("bg-surface")
                    })
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(12.0))
                            .py(px(7.0))
                            .child(icon(
                                if *focused_flash {
                                    "CheckmarkCircle02Icon"
                                } else {
                                    "ComputerTerminal01Icon"
                                },
                                13.0,
                                if *focused_flash {
                                    t.c("success")
                                } else {
                                    t.c("text-secondary")
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .font_weight(if *focused_flash {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if *focused_flash {
                                        t.c("success")
                                    } else {
                                        t.c("text-secondary")
                                    })
                                    .child(status_text),
                            )
                            .when(*tab_exists, |d| {
                                d.child(
                                    row()
                                        .id(("reply-cmd-open-term", uid))
                                        .role(Role::Button)
                                        .aria_label(t.tr("Open terminal", "打开终端"))
                                        .flex_none()
                                        .gap(px(4.0))
                                        .h(px(22.0))
                                        .px(px(7.0))
                                        .rounded(px(5.0))
                                        .bg(t.c("bg-surface"))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.focus_reply_command_terminal(
                                                terminal_id.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(icon(
                                            "LinkSquare02Icon",
                                            11.5,
                                            t.c("text-secondary"),
                                        ))
                                        .when(!rctx_cmd.narrow, |r| {
                                            r.child(t.tr("Open terminal", "打开终端"))
                                        }),
                                )
                            })
                            .child(
                                row()
                                    .id(("reply-cmd-dismiss-ran", uid))
                                    .role(Role::Button)
                                    .aria_label(t.tr("Dismiss", "关闭"))
                                    .flex_none()
                                    .size(px(20.0))
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_reply_command_outcome(dismiss_key.clone(), cx);
                                    }))
                                    .child(icon("Cancel01Icon", 11.0, t.c("text-tertiary"))),
                            ),
                    )
                    .when_some(warn_not_notified, |d, note| {
                        d.child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap(px(6.0))
                                .px(px(12.0))
                                .py(px(6.0))
                                .bg(t.c("warning-tint"))
                                .border_t_1()
                                .border_color(t.c("border-subtle"))
                                .text_size(px(11.5))
                                .text_color(t.c("warning"))
                                .child(icon("Alert02Icon", 12.5, t.c("warning")))
                                .child(div().flex_1().min_w_0().child(note)),
                        )
                    }),
            )
        }
        ReplyBlockUiState::Failed { message } => {
            let dismiss_key = key;
            Some(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .bg(t.c("danger-tint"))
                    .border_t_1()
                    .border_color(t.c("danger-border"))
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon("AlertCircleIcon", 13.0, t.c("danger")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .map(|mut d| {
                                d.style().text.white_space = Some(WhiteSpace::Normal);
                                d
                            })
                            .child(message.clone()),
                    )
                    .child(
                        row()
                            .id(("reply-cmd-dismiss-err", uid))
                            .role(Role::Button)
                            .aria_label(t.tr("Dismiss", "关闭"))
                            .flex_none()
                            .h(px(22.0))
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_reply_command_outcome(dismiss_key.clone(), cx);
                            }))
                            .child(t.tr("Dismiss", "关闭")),
                    ),
            )
        }
    }
}
