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
    ui::{Theme, col, icon, row, test_target},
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
        | MdBlockKind::Reply(_)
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
        terminal_name: String,
        command: String,
        tab_exists: bool,
        busy: bool,
        waiting_password: bool,
        exit_code: Option<i32>,
        started_at: u64,
        tail: Option<String>,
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
    pub can_run: bool,
    pub any_pending: bool,
    pub open_menu: Option<(usize, String)>,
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

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn format_reply_elapsed(started_at: u64) -> Option<String> {
    let now = now_unix_ms();
    if started_at == 0 || now < started_at {
        return None;
    }
    let secs = (now - started_at) / 1000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        Some(format!("{mins}:{rem:02}"))
    }
}

/// Render the upstream split Run button (`[▶ Run] [▾]`) in a runnable shell code block header.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_run_button(
    session_ix: usize,
    msg_ix: usize,
    code_ix: usize,
    command: String,
    state: &ReplyBlockUiState,
    commands: &ReplyCommandContext,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let uid = ((session_ix as u64) << 32) | ((msg_ix as u64) << 16) | (code_ix as u64);
    if !commands.can_run {
        let label = t.tr("Put in terminal", "填入终端");
        return test_target(row(), "code-reply-put")
            .id(("code-reply-put", uid))
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("thread-hover")))
            .flex_none()
            .h(px(24.0))
            .gap(px(4.0))
            .px(px(7.0))
            .rounded(px(5.0))
            .text_size(px(11.5))
            .text_color(t.c("text-secondary"))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.put_reply_command_in_terminal(
                    session_ix,
                    msg_ix,
                    code_ix,
                    command.clone(),
                    window,
                    cx,
                );
            }))
            .child(icon("KeyboardIcon", 12.0, t.c("text-secondary")))
            .child(label);
    }
    let is_confirming = matches!(state, ReplyBlockUiState::Confirming { .. });
    let is_pending = matches!(state, ReplyBlockUiState::Pending { .. });
    let is_ran = matches!(state, ReplyBlockUiState::Ran { .. });
    let disabled = is_pending || commands.any_pending;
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
    let run_cmd = command.clone();
    let menu_cmd = command;

    test_target(row(), "code-reply-run-group")
        .id(("code-reply-run-group", uid))
        .flex_none()
        .h(px(24.0))
        .rounded(px(5.0))
        .overflow_hidden()
        .bg(bg)
        .border_1()
        .border_color(if is_confirming {
            t.c("primary-from")
        } else {
            t.c("border-default")
        })
        .when(disabled, |d| d.opacity(0.5))
        .child(
            row()
                .id(("code-reply-run", uid))
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .gap(px(4.0))
                .h_full()
                .px(px(7.0))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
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
                    this.run_reply_command(session_ix, msg_ix, code_ix, run_cmd.clone(), true, cx);
                }))
                .child(icon(icon_name, 12.0, fg))
                .child(label),
        )
        .child(div().w(px(1.0)).h_full().bg(t.c("border-subtle")))
        .child(
            row()
                .id(("code-reply-run-more", uid))
                .role(Role::Button)
                .aria_label(t.tr("More run options", "更多运行选项"))
                .flex_none()
                .w(px(20.0))
                .h_full()
                .justify_center()
                .when(!disabled, |d| {
                    d.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if disabled {
                        return;
                    }
                    this.toggle_reply_command_menu(
                        session_ix,
                        msg_ix,
                        code_ix,
                        menu_cmd.clone(),
                        cx,
                    );
                }))
                .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary"))),
        )
}

/// Render the split-menu options (`Run` / `Run only` / `Put in terminal`), pending banner,
/// upstream `RunArea` (live status, Stop, Open/Go type, Run again, tail preview), or error strip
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
    let session_ix = rctx_cmd.row;
    let agent = rctx_cmd.agent_label.as_ref();
    let uid = ((rctx_cmd.row as u64) << 32) | ((msg_ix as u64) << 16) | (code_ix as u64);

    let split_menu = rctx_cmd
        .open_menu
        .as_ref()
        .filter(|(ix, _)| *ix == code_ix)
        .map(|(_, menu_cmd)| {
            let run_notify_cmd = menu_cmd.clone();
            let run_only_cmd = menu_cmd.clone();
            let put_cmd = menu_cmd.clone();
            let run_note = if t.zh {
                format!("在新终端运行，并通知 {agent} 跟踪输出")
            } else {
                format!("Run in a new terminal and notify {agent}")
            };
            let run_only_note = if t.zh {
                format!("仅在新终端运行，不通知 {agent}")
            } else {
                format!("Run in a new terminal without telling {agent}")
            };
            let put_note = t.tr(
                "Type into a new terminal without pressing Enter",
                "填入新终端但不按回车执行",
            );
            col()
                .w_full()
                .min_w_0()
                .gap(px(3.0))
                .p(px(6.0))
                .bg(t.c("bg-surface"))
                .border_t_1()
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    row()
                        .id(("reply-menu-run", uid))
                        .role(Role::Button)
                        .w_full()
                        .items_start()
                        .gap(px(7.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.run_reply_command(
                                session_ix,
                                msg_ix,
                                code_ix,
                                run_notify_cmd.clone(),
                                true,
                                cx,
                            );
                        }))
                        .child(
                            div()
                                .pt(px(2.0))
                                .child(icon("PlayIcon", 12.5, t.c("success"))),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Run", "运行")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(run_note),
                                ),
                        ),
                )
                .child(
                    row()
                        .id(("reply-menu-run-only", uid))
                        .role(Role::Button)
                        .w_full()
                        .items_start()
                        .gap(px(7.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.run_reply_command(
                                session_ix,
                                msg_ix,
                                code_ix,
                                run_only_cmd.clone(),
                                false,
                                cx,
                            );
                        }))
                        .child(div().pt(px(2.0)).child(icon(
                            "ComputerTerminal01Icon",
                            12.5,
                            t.c("text-secondary"),
                        )))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Run only", "仅运行")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(run_only_note),
                                ),
                        ),
                )
                .child(div().w_full().h(px(1.0)).bg(t.c("border-subtle")))
                .child(
                    row()
                        .id(("reply-menu-put", uid))
                        .role(Role::Button)
                        .w_full()
                        .items_start()
                        .gap(px(7.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.put_reply_command_in_terminal(
                                session_ix,
                                msg_ix,
                                code_ix,
                                put_cmd.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(div().pt(px(2.0)).child(icon(
                            "KeyboardIcon",
                            12.5,
                            t.c("text-secondary"),
                        )))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Put in terminal", "填入终端")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(put_note),
                                ),
                        ),
                )
        });

    let body = match state {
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
            terminal_name,
            command,
            tab_exists,
            busy,
            waiting_password,
            exit_code,
            started_at,
            tail,
            notified,
            requested_notify,
            focused_flash,
        } => {
            let terminal_id = terminal.clone();
            let stop_terminal_id = terminal.clone();
            let again_cmd = command.clone();
            let again_notify = *requested_notify;
            let can_again = !rctx_cmd.any_pending && !command.is_empty();
            let dismiss_key = key;

            let is_password = *tab_exists && *waiting_password && exit_code.is_none();
            let is_running = *tab_exists && !is_password && *busy && exit_code.is_none();
            let is_ended = *tab_exists && !is_password && !is_running;
            let is_failed_exit = is_ended && exit_code.is_some_and(|c| c != 0);
            let elapsed = is_running
                .then(|| format_reply_elapsed(*started_at))
                .flatten();

            let (status_glyph, status_color, status_text) = if !*tab_exists {
                (
                    "ComputerTerminal01Icon",
                    t.c("text-tertiary"),
                    t.tr("Terminal closed", "对应终端已关闭").to_owned(),
                )
            } else if is_password {
                (
                    "LockPasswordIcon",
                    t.c("warning"),
                    t.tr("Waiting for password", "等待输入密码").to_owned(),
                )
            } else if is_running {
                (
                    if *focused_flash {
                        "CheckmarkCircle02Icon"
                    } else {
                        "ComputerTerminal01Icon"
                    },
                    t.c("success"),
                    if *focused_flash {
                        t.tr("Running · Focused terminal", "运行中 · 已聚焦终端")
                            .to_owned()
                    } else {
                        t.tr("Running", "运行中").to_owned()
                    },
                )
            } else if let Some(code) = exit_code {
                (
                    "ComputerTerminal01Icon",
                    if *code == 0 {
                        t.c("text-secondary")
                    } else {
                        t.c("danger")
                    },
                    if t.zh {
                        format!("终端已退出 ({code})")
                    } else {
                        format!("Shell exited ({code})")
                    },
                )
            } else {
                (
                    "CheckmarkCircle02Icon",
                    t.c("text-secondary"),
                    t.tr("Ended", "已结束").to_owned(),
                )
            };

            let warn_not_notified = (*requested_notify && !*notified).then(|| {
                if t.zh {
                    format!("命令已在终端启动，但未能通知 {agent}。")
                } else {
                    format!("Command started in terminal, but could not notify {agent}.")
                }
            });

            let show_tail = (is_running || is_password)
                .then(|| tail.as_deref().filter(|s| !s.is_empty()))
                .flatten();

            Some(
                col()
                    .w_full()
                    .min_w_0()
                    .bg(if *focused_flash {
                        t.c("success-tint")
                    } else if is_password {
                        t.c("warning-tint")
                    } else if is_failed_exit {
                        t.c("danger-tint")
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
                            .child(if is_running && !*focused_flash {
                                div()
                                    .flex_none()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(t.c("success"))
                                    .into_any_element()
                            } else {
                                icon(status_glyph, 13.0, status_color).into_any_element()
                            })
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(status_color)
                                            .child(status_text),
                                    )
                                    .when_some(elapsed, |r, dur| {
                                        r.child(
                                            div()
                                                .flex_none()
                                                .font_family(code_family.to_owned())
                                                .text_size(px(11.0))
                                                .text_color(t.c("text-tertiary"))
                                                .child(dur),
                                        )
                                    })
                                    .when(*tab_exists && !terminal_name.is_empty(), |r| {
                                        r.child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!("· {terminal_name}")),
                                        )
                                    }),
                            )
                            .when(*tab_exists, |d| {
                                let open_label = if is_password {
                                    t.tr("Go type", "去输入")
                                } else {
                                    t.tr("Open terminal", "打开终端")
                                };
                                let open_icon = if is_password {
                                    "KeyboardIcon"
                                } else {
                                    "LinkSquare02Icon"
                                };
                                d.child(
                                    row()
                                        .id(("reply-cmd-open-term", uid))
                                        .role(Role::Button)
                                        .aria_label(open_label)
                                        .flex_none()
                                        .gap(px(4.0))
                                        .h(px(22.0))
                                        .px(px(7.0))
                                        .rounded(px(5.0))
                                        .bg(if is_password {
                                            t.c("control-on")
                                        } else {
                                            t.c("bg-surface")
                                        })
                                        .border_1()
                                        .border_color(if is_password {
                                            t.c("control-on")
                                        } else {
                                            t.c("border-default")
                                        })
                                        .cursor_pointer()
                                        .hover(|s| {
                                            if is_password {
                                                s.opacity(0.9)
                                            } else {
                                                s.bg(t.c("bg-hover"))
                                            }
                                        })
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_password {
                                            t.c("on-fill")
                                        } else {
                                            t.c("text-primary")
                                        })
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
                                            open_icon,
                                            11.5,
                                            if is_password {
                                                t.c("on-fill")
                                            } else {
                                                t.c("text-secondary")
                                            },
                                        ))
                                        .when(!rctx_cmd.narrow || is_password, |r| {
                                            r.child(open_label)
                                        }),
                                )
                            })
                            .when(is_running || is_password, |d| {
                                let stop_label = t.tr("Stop", "停止");
                                d.child(
                                    row()
                                        .id(("reply-cmd-stop-term", uid))
                                        .role(Role::Button)
                                        .aria_label(stop_label)
                                        .flex_none()
                                        .gap(px(4.0))
                                        .h(px(22.0))
                                        .px(px(7.0))
                                        .rounded(px(5.0))
                                        .bg(t.c("danger-tint"))
                                        .border_1()
                                        .border_color(t.c("danger-border"))
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("danger"))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.stop_reply_command_terminal(
                                                stop_terminal_id.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(icon("StopCircleIcon", 11.5, t.c("danger")))
                                        .child(stop_label),
                                )
                            })
                            .when((is_ended || !*tab_exists) && can_again, |d| {
                                let again_label = t.tr("Run again", "再次运行");
                                d.child(
                                    row()
                                        .id(("reply-cmd-run-again", uid))
                                        .role(Role::Button)
                                        .aria_label(again_label)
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.run_reply_command(
                                                session_ix,
                                                msg_ix,
                                                code_ix,
                                                again_cmd.clone(),
                                                again_notify,
                                                cx,
                                            );
                                        }))
                                        .child(icon("RepeatIcon", 11.5, t.c("text-secondary")))
                                        .when(!rctx_cmd.narrow, |r| r.child(again_label)),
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
                    .when_some(show_tail, |d, tail_text| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .px(px(12.0))
                                .py(px(6.0))
                                .bg(t.c("bg-code-block"))
                                .border_t_1()
                                .border_color(t.c("border-subtle"))
                                .font_family(code_family.to_owned())
                                .text_size(px((code_px - 1.0).max(10.5)))
                                .line_height(px(((code_px - 1.0).max(10.5) * 1.45).round()))
                                .text_color(t.c("text-secondary"))
                                .overflow_hidden()
                                .child(tail_text.to_owned()),
                        )
                    })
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
    };
    match (split_menu, body) {
        (None, None) => None,
        (Some(menu), None) => Some(menu),
        (None, Some(area)) => Some(area),
        (Some(menu), Some(area)) => Some(col().w_full().min_w_0().child(menu).child(area)),
    }
}
