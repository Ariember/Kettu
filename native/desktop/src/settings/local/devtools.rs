use gpui::{
    ClipboardItem, Context, Div, Entity, Focusable, MouseButton, Window, div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};

use super::controls::{GITHUB_CLI_URL, open_public_url};
use crate::{
    Workbench,
    settings::{
        SubPage,
        controls::{
            PillTone, card, first_group_head, ghost_btn, group_head, inline_select_menu,
            page_header, secondary_btn, segmented, select_trigger, setting_block_row, setting_row,
            status_pill, switch_btn,
        },
        font_picker,
    },
    settings_live::developer::{CliState, GitTools, PathKind},
    ui::{col, row},
};

pub(in crate::settings) fn render(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    if matches!(
        this.settings.subpage,
        Some(SubPage::SshServers | SubPage::SshCredentials | SubPage::SshAudit)
    ) {
        return this.render_live_ssh_section(window, cx);
    }

    this.ensure_developer_loaded(cx);
    let t = this.theme;
    let git = git_group(this, cx);
    let worktrees = worktree_group(this, window, cx);
    let terminal = terminal_group(this, window, cx);
    col()
        .child(page_header(
            t,
            t.setting("sections.devtools"),
            t.setting("pages.devtools"),
        ))
        .child(first_group_head(
            t,
            t.setting("sections.git"),
            None,
            None,
            Some(t.setting("pages.git")),
        ))
        .child(git)
        .child(group_head(
            t,
            t.setting("git.groups.worktrees"),
            None,
            None,
            None,
        ))
        .child(worktrees)
        .child(terminal)
        .child(this.render_live_ssh_section(window, cx))
}

fn git_group(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let dev = &this.live_settings.developer;
    let pending = |id, cx: &mut Context<Workbench>| {
        if this.live.is_none() {
            div()
                .text_size(px(t.ui))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Not checked", "未检查"))
        } else if dev.tools_failed {
            row()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(t.c("danger"))
                        .text_size(px(t.ui - 1.))
                        .child(t.tr("Check failed", "检查失败")),
                )
                .child(secondary_btn(
                    t,
                    id,
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.refresh_developer_tools(cx);
                        cx.notify();
                    },
                ))
        } else {
            div().text_color(t.c("shell-muted")).child("…")
        }
    };
    let (git_status, gh_status) = match &dev.tools {
        Some(tools) => {
            let git = if tools.git_found {
                row()
                    .gap(px(8.))
                    .when_some(tools.git_version.clone(), |el, version| {
                        el.child(
                            div()
                                .font_family(this.settings.code_family())
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(version),
                        )
                    })
                    .child(status_pill(
                        t,
                        PillTone::Success,
                        t.setting("git.git.found"),
                    ))
            } else {
                status_pill(t, PillTone::Neutral, t.setting("git.git.notFound"))
            };
            (git, gh_status(this, tools, cx))
        }
        None => (
            pending("retry-git-tools", cx),
            pending("retry-gh-tools", cx),
        ),
    };
    card(t, false)
        .child(setting_row(
            t,
            "devtools-git",
            state,
            true,
            t.setting("git.git.name"),
            Some(t.setting("git.git.description")),
            git_status,
        ))
        .child(setting_row(
            t,
            "devtools-gh",
            state,
            false,
            t.setting("git.gh.name"),
            Some(t.setting("git.gh.description")),
            gh_status,
        ))
        .child(setting_row(
            t,
            "devtools-fetch",
            state,
            false,
            t.setting("git.fetch.name"),
            Some(t.setting("git.fetch.description")),
            switch_btn(
                t,
                "sw-git-fetch",
                this.settings.git_background_fetch,
                false,
                cx,
                |this, _, cx| {
                    this.settings.git_background_fetch = !this.settings.git_background_fetch;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
}

fn gh_status(this: &Workbench, tools: &GitTools, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let line = row()
        .flex_wrap()
        .gap(px(8.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"));
    match tools.gh_state {
        CliState::NotInstalled => line.child(
            ghost_btn(
                t,
                "btn-gh-install",
                t.setting("git.gh.install"),
                cx,
                |this, _, cx| open_public_url(this, GITHUB_CLI_URL, cx),
            )
            .text_color(t.c("control-on")),
        ),
        CliState::SignedOut => line
            .child(
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(t.c("shell-chip"))
                    .font_family(this.settings.code_family())
                    .text_color(t.c("shell-ink"))
                    .child("gh auth login"),
            )
            .child(
                ghost_btn(t, "btn-gh-login-copy", "", cx, |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("gh auth login".to_owned()));
                    this.notice(this.theme.tr("Command copied", "已复制命令"), cx);
                })
                .aria_label(t.setting("git.gh.copyCommand"))
                .tooltip(move |window, cx| {
                    Tooltip::new(t.setting("git.gh.copyCommand")).build(window, cx)
                })
                .size(px(24.))
                .px_0()
                .justify_center()
                .child(crate::ui::icon("Copy01Icon", 14., t.c("shell-muted"))),
            )
            .child(status_pill(
                t,
                PillTone::Warning,
                t.setting("git.gh.signedOut"),
            )),
        CliState::Ready => line
            .child(
                div()
                    .id("github-cli-account")
                    .when_some(tools.gh_version.clone(), |el, version| {
                        el.tooltip(move |window, cx| {
                            Tooltip::new(format!("gh {version}")).build(window, cx)
                        })
                    })
                    .max_w(px(205.))
                    .truncate()
                    .child(tools.gh_account.as_ref().map_or_else(
                        || t.setting("git.gh.signedIn").to_owned(),
                        |name| t.setting("git.gh.signedInAs").replace("{{account}}", name),
                    )),
            )
            .child(status_pill(t, PillTone::Success, t.setting("git.gh.ready"))),
    }
}

fn path_picker(this: &Workbench, kind: PathKind, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let dev = &this.live_settings.developer;
    if this.live.is_some() && dev.paths.is_none() {
        if dev.paths_failed {
            return row().child(secondary_btn(
                t,
                if kind == PathKind::Shell {
                    "retry-shell"
                } else {
                    "retry-worktree"
                },
                t.tr("Retry", "重试"),
                None,
                cx,
                |this, _, cx| {
                    this.refresh_developer_paths(cx);
                    cx.notify();
                },
            ));
        }
        return div().text_color(t.c("shell-muted")).child("…");
    }
    let shell = kind == PathKind::Shell;
    let (value, fallback, choose, reset, choose_id, reset_id, error) = if shell {
        (
            dev.paths.as_ref().and_then(|p| p.shell_path.as_deref()),
            if cfg!(target_os = "windows") {
                "PowerShell"
            } else {
                t.setting("terminal.shell.loginShell")
            },
            t.setting("terminal.shell.choose"),
            t.setting("terminal.shell.reset"),
            "choose-shell",
            "reset-shell",
            t.tr(
                "Could not set the shell. Choose an executable.",
                "无法设置 Shell，请选择可执行文件。",
            ),
        )
    } else {
        (
            dev.paths.as_ref().and_then(|p| p.worktree_root.as_deref()),
            t.setting("git.worktreeRoot.nextToProject"),
            t.setting("git.worktreeRoot.choose"),
            t.setting("git.worktreeRoot.reset"),
            "choose-worktree",
            "reset-worktree",
            t.tr("Could not set this folder.", "无法设置该文件夹。"),
        )
    };
    col()
        .gap(px(4.))
        .child(
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(
                    div()
                        .id((choose_id, 0usize))
                        .when_some(value.map(str::to_owned), |el, path| {
                            el.tooltip(move |window, cx| {
                                Tooltip::new(path.clone()).build(window, cx)
                            })
                        })
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("shell-muted"))
                        .when(
                            value.is_some() || (shell && cfg!(target_os = "windows")),
                            |el| el.font_family(this.settings.code_family()),
                        )
                        .max_w(px(if this.settings.narrow_page {
                            135.
                        } else {
                            168.
                        }))
                        .truncate()
                        .child(value.unwrap_or(fallback).to_owned()),
                )
                .when(dev.picking(), |el| el.child("…"))
                .when(!dev.picking(), |el| {
                    el.child(secondary_btn(
                        t,
                        choose_id,
                        choose,
                        None,
                        cx,
                        move |this, _, cx| {
                            this.pick_developer_path(kind, cx);
                        },
                    ))
                    .when(value.is_some(), |el| {
                        el.child(ghost_btn(t, reset_id, reset, cx, move |this, _, cx| {
                            this.save_developer_path(kind, None, cx);
                        }))
                    })
                }),
        )
        .when(dev.invalid_path == Some(kind), |el| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .max_w(px(230.))
                    .child(error),
            )
        })
}

fn parse_limit(raw: &str) -> Result<Option<u8>, ()> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    text.parse::<u8>()
        .ok()
        .filter(|n| (1..=20).contains(n))
        .map(Some)
        .ok_or(())
}

fn autofix_input(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    let saved = this.settings.autofix_max_failures.to_string();
    if let Some(input) = this.settings.autofix_input.clone() {
        let state = input.read(cx);
        if !this.settings.autofix_invalid
            && !state.is_composing()
            && !state.focus_handle(cx).is_focused(window)
            && state.value().as_ref() != saved
        {
            input.update(cx, |state, cx| state.set_value(saved, window, cx));
        }
        return input;
    }
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(saved)
            .validate(|value, _| value.chars().count() <= 2)
    });
    let sub = cx.subscribe_in(
        &input,
        window,
        |this, input, event: &InputEvent, window, cx| {
            if input.read(cx).is_composing() {
                return;
            }
            let raw = input.read(cx).value().to_string();
            let parsed = parse_limit(&raw);
            this.settings.autofix_invalid = parsed.is_err();
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                if let Ok(value) = parsed {
                    if let Some(limit) = value
                        && limit != this.settings.autofix_max_failures
                    {
                        this.settings.autofix_max_failures = limit;
                        this.sync_live_settings(cx);
                    }
                    let saved = this.settings.autofix_max_failures.to_string();
                    if saved != raw {
                        input.update(cx, |state, cx| state.set_value(saved, window, cx));
                    }
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.settings.focus_active_nav(window, cx);
                }
            }
            cx.notify();
        },
    );
    this.settings._autofix_subscription = Some(sub);
    this.settings.autofix_input = Some(input.clone());
    input
}

fn worktree_group(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let input = autofix_input(this, window, cx);
    let state = this.settings.row_state();
    let options = [
        (
            0usize,
            t.setting("git.newSessionWorkspace.local"),
            Some(t.setting("git.newSessionWorkspace.localHint")),
        ),
        (
            1,
            t.setting("git.newSessionWorkspace.worktree"),
            Some(t.setting("git.newSessionWorkspace.worktreeHint")),
        ),
        (
            2,
            t.setting("git.newSessionWorkspace.remember"),
            Some(t.setting("git.newSessionWorkspace.rememberHint")),
        ),
    ];
    let current = this.settings.new_session_workspace;
    let menu = "select-devtools-workspace";
    let invalid = this.settings.autofix_invalid;
    let editor = row()
        .gap(px(8.))
        .when(invalid, |el| {
            el.child(
                crate::ui::test_target(div(), "developer-autofix-invalid")
                    .max_w(px(160.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(
                        t.setting("git.autoFixMaxFailures.invalid")
                            .replace("{{min}}", "1")
                            .replace("{{max}}", "20"),
                    ),
            )
        })
        .child(
            crate::ui::test_target(row(), "developer-autofix-input")
                .w(px(90.))
                .h(px(30.))
                .px(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c(if invalid { "danger" } else { "border-default" }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .px_0()
                        .py_0()
                        .w_full(),
                ),
        );
    card(t, false)
        .child(setting_row(
            t,
            "devtools-new-workspace",
            state,
            true,
            t.setting("git.newSessionWorkspace.name"),
            Some(t.setting("git.newSessionWorkspace.description")),
            select_trigger(
                t,
                menu,
                this.settings.open_menu,
                None,
                options[current].1,
                cx,
            ),
        ))
        .when(this.settings.open_menu == Some(menu), |el| {
            el.child(inline_select_menu(
                t,
                menu,
                current,
                &options,
                cx,
                |this, idx, _, cx| {
                    this.settings.new_session_workspace = idx;
                    this.sync_live_settings(cx);
                },
            ))
        })
        .child(setting_row(
            t,
            "devtools-worktree-root",
            state,
            false,
            t.setting("git.worktreeRoot.name"),
            Some(t.setting("git.worktreeRoot.description")),
            path_picker(this, PathKind::Worktree, cx),
        ))
        .child(setting_row(
            t,
            "devtools-autofix",
            state,
            false,
            t.setting("git.autoFixMaxFailures.name"),
            Some(t.setting("git.autoFixMaxFailures.description")),
            editor,
        ))
}

fn terminal_group(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let family = font_picker(
        this,
        "terminal-font-picker",
        this.settings.terminal_font_family.clone(),
        t.setting("terminal.fontFamily.default"),
        window,
        cx,
        |this, font, _, cx| {
            this.settings.terminal_font_family = font;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );
    let state = this.settings.row_state();
    let font_size = this.settings.terminal_font_size;
    let size = segmented(
        t,
        "seg-term-size",
        font_size,
        &[(12u8, "12"), (13, "13"), (14, "14")],
        cx,
        |this, size, _, cx| {
            this.settings.terminal_font_size = size;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );
    let preview = col()
        .py(px(10.))
        .px(px(12.))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(t.c("settings-term-bg"))
        .font_family(this.settings.terminal_family())
        .text_color(t.c("settings-term-ink"))
        .text_size(px(font_size.into()))
        .line_height(px(f32::from(font_size) * 1.6))
        .child(
            row()
                .whitespace_nowrap()
                .child(
                    div()
                        .text_color(t.c("settings-term-path"))
                        .child("~/code/kettu "),
                )
                .child(div().text_color(t.c("settings-term-branch")).child("main "))
                .child("$ pnpm vitest run src/usage"),
        )
        .child(
            row()
                .whitespace_nowrap()
                .child(div().text_color(t.c("settings-term-ok")).child("✓ "))
                .child("29 passed ")
                .child(
                    div()
                        .text_color(t.c("settings-term-faint"))
                        .child("(1.18s)"),
                ),
        )
        .when(this.settings.terminal_font_family.is_some(), |el| {
            el.child(
                div()
                    .text_color(t.c("settings-term-faint"))
                    .child("\u{e0a0} \u{f07b} \u{f121}"),
            )
        });
    col()
        .child(group_head(
            t,
            t.setting("sections.terminal"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "devtools-shell",
            state,
            true,
            t.setting("terminal.shell.name"),
            Some(if cfg!(target_os = "windows") {
                t.setting("terminal.shell.descriptionWindows")
            } else {
                t.setting("terminal.shell.description")
            }),
            path_picker(this, PathKind::Shell, cx),
        )))
        .child(group_head(
            t,
            t.setting("terminal.groups.display"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-font",
                    state,
                    true,
                    t.setting("terminal.fontFamily.name"),
                    Some(t.setting("terminal.fontFamily.description")),
                    family,
                ))
                .child(setting_block_row(
                    t,
                    ("devtools-terminal", state, false),
                    (
                        t.setting("terminal.fontSize.name"),
                        Some(t.setting("terminal.fontSize.description")),
                    ),
                    Some(size.into_any_element()),
                    preview,
                )),
        )
        .when(!cfg!(target_os = "macos"), |el| {
            el.child(group_head(
                t,
                t.setting("terminal.groups.shortcuts"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "devtools-term-copy",
                state,
                true,
                t.setting("terminal.ctrlCopyPaste.name"),
                Some(t.setting("terminal.ctrlCopyPaste.description")),
                switch_btn(
                    t,
                    "sw-term-ctrlcv",
                    this.settings.terminal_ctrl_c_copy,
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.terminal_ctrl_c_copy = !this.settings.terminal_ctrl_c_copy;
                        this.sync_live_settings(cx);
                        cx.notify();
                    },
                ),
            )))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autofix_commit_rejects_fractional_signed_and_out_of_range_counts() {
        for invalid in ["0", "21", "-1", "+1", "1.1", "a", "３"] {
            assert_eq!(parse_limit(invalid), Err(()), "{invalid}");
        }
        assert_eq!(parse_limit("  "), Ok(None));
        assert_eq!(parse_limit("1"), Ok(Some(1)));
        assert_eq!(parse_limit("03"), Ok(Some(3)));
        assert_eq!(parse_limit("20"), Ok(Some(20)));
    }
}
