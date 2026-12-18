use gpui::{Context, Div, div, prelude::*, px};

use crate::{
    Page, Pane, Workbench,
    settings::controls::{
        PillTone, card, first_group_head, ghost_btn, group_head, page_header, segmented,
        setting_block_row, setting_row, switch_btn,
    },
    ui::{col, row},
};

use super::controls::status_row;

pub(super) fn render(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let term_pt = this.settings.terminal_font_size;
    let preview_px = f32::from(term_pt.clamp(12, 14));
    let code_font = this.settings.code_family();

    let can_open_pane = !this.sessions[this.active].project.is_empty();
    let open_git_btn = can_open_pane.then(|| {
        ghost_btn(
            t,
            "btn-live-open-git-pane",
            t.tr("Open panel", "打开面板"),
            cx,
            |this, window, cx| {
                this.close_settings(window, cx);
                this.navigate(Page::Chat, window, cx);
                this.show_pane(Some(Pane::Git), cx);
            },
        )
        .into_any_element()
    });
    let open_term_btn = can_open_pane.then(|| {
        ghost_btn(
            t,
            "btn-live-open-term-pane",
            t.tr("Open panel", "打开面板"),
            cx,
            |this, window, cx| {
                this.close_settings(window, cx);
                this.navigate(Page::Chat, window, cx);
                this.show_pane(Some(Pane::Terminal), cx);
            },
        )
        .into_any_element()
    });

    let workspace_seg = segmented(
        t,
        "seg-live-new-session-workspace",
        this.settings.new_session_workspace,
        &[
            (0usize, t.tr("Local folder", "本地文件夹")),
            (1, t.tr("New worktree", "新工作树")),
            (2, t.tr("Remember", "记住上次选择")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.new_session_workspace = val;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );

    let term_size_seg = segmented(
        t,
        "seg-live-term-size",
        term_pt,
        &[(12u8, "12 px"), (13, "13 px"), (14, "14 px")],
        cx,
        |this, sz, _, cx| {
            this.settings.terminal_font_size = sz;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );

    let term_preview = col()
        .p(px(12.))
        .gap(px(4.))
        .rounded(px(9.))
        .bg(t.c("settings-term-bg"))
        .border_1()
        .border_color(t.c("border-default"))
        .font_family(code_font)
        .text_size(px(preview_px))
        .line_height(px(preview_px + 6.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(div().text_color(t.c("settings-term-ok")).child("$"))
                .child(
                    div()
                        .text_color(t.c("settings-term-ink"))
                        .child("git status --short"),
                ),
        )
        .child(
            div()
                .text_color(t.c("settings-term-faint"))
                .child(format!("{code_font} · {term_pt} px")),
        );

    col()
        .child(page_header(
            t,
            t.tr("Developer tools", "开发工具"),
            t.tr(
                "Persisted Git, worktree, and terminal preferences on this computer.",
                "这台电脑上已接入持久化的 Git、工作树与终端偏好。",
            ),
        ))
        .child(first_group_head(t, "Git", None, open_git_btn, None))
        .child(card(t, false).child(setting_row(
            t,
            "devtools-git",
            state,
            true,
            t.tr("Fetch in the background", "在后台抓取"),
            Some(t.tr(
                "Periodically update ahead and behind commit counts for open repositories.",
                "定期更新已打开仓库的领先与落后提交数。",
            )),
            switch_btn(
                t,
                "sw-live-git-fetch",
                this.settings.git_background_fetch,
                false,
                cx,
                |this, _, cx| {
                    this.settings.git_background_fetch = !this.settings.git_background_fetch;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Worktrees", "工作树"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "devtools-new-workspace",
            state,
            true,
            t.tr(
                "Default workspace for new project sessions",
                "新建项目会话默认工作区",
            ),
            Some(t.tr(
                "Default workspace mode in Git repositories; can be overridden per project.",
                "在 Git 仓库中新建项目会话时的默认工作方式，单个项目可单独覆盖。",
            )),
            workspace_seg,
        )))
        .child(group_head(
            t,
            t.tr("Terminal", "终端"),
            None,
            open_term_btn,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_block_row(
                    t,
                    ("devtools-terminal", state, true),
                    (
                        t.tr("Font size", "字号"),
                        Some(t.tr(
                            "Applied immediately to local terminal panes.",
                            "立即作用于本机终端面板。",
                        )),
                    ),
                    Some(term_size_seg.into_any_element()),
                    term_preview,
                ))
                .when(!cfg!(target_os = "macos"), |el| {
                    el.child(setting_row(
                        t,
                        "devtools-term-copy",
                        state,
                        false,
                        t.tr(
                            "Copy and paste with Ctrl+C / Ctrl+V",
                            "使用 Ctrl+C / Ctrl+V 复制和粘贴",
                        ),
                        Some(t.tr(
                            "Ctrl+C copies when text is selected (otherwise sends interrupt); Ctrl+V pastes.",
                            "选中文本时按 Ctrl+C 复制（未选中时仍发送中断信号），按 Ctrl+V 粘贴。",
                        )),
                        switch_btn(
                            t,
                            "sw-live-term-ctrlcv",
                            this.settings.terminal_ctrl_c_copy,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.terminal_ctrl_c_copy =
                                    !this.settings.terminal_ctrl_c_copy;
                                this.sync_live_settings(cx);
                                cx.notify();
                            },
                        ),
                    ))
                }),
        )
        .child(group_head(
            t,
            t.tr("SSH servers", "SSH 服务器"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(status_row(
            this,
            "devtools-ssh-enabled",
            true,
            t.tr("Managed SSH servers", "托管 SSH 服务器"),
            t.tr(
                "Managed SSH servers, credentials, and audit logs are not wired in GPUI yet.",
                "GPUI 暂未接入托管 SSH 服务器、凭据与审计日志服务。",
            ),
            PillTone::Neutral,
            t.tr("Not wired", "暂未接入"),
        )))
}
