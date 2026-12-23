use super::*;
use crate::files_live::format_commit_time;
use gpui::{Div, Role};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn history_panel(
    this: &Workbench,
    index: usize,
    tab_id: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let ws = this.live_files.projects.get(&index)?;
    if !ws.history.open || ws.history.tab_id != tab_id {
        return None;
    }
    let history = &ws.history;
    let loading = history.loading;
    let has_more = history.has_more;
    let is_repo = history.is_repo;
    let error = history.error;
    let selected_oid = history.selected_oid.clone();
    let commits = history.commits.clone();
    let tab_refresh = tab_id.to_owned();
    let tab_working = tab_id.to_owned();
    let tab_more = tab_id.to_owned();
    let now = now_millis();

    let mut panel = col()
        .w_full()
        .flex_none()
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-default"));

    panel = panel.child(
        row()
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(5.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("GitCommitIcon", 13., t.c("text-secondary")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("File Git history", "单文件 Git 历史")),
            )
            .when(selected_oid.is_some(), |r| {
                r.child(
                    pane_btn(
                        "live-history-working",
                        Some("GitCompareIcon"),
                        t.tr("Working tree", "工作区改动"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::open_working_diff_for_file(this, index, &tab_working, cx);
                    })),
                )
            })
            .child(
                icon_tool_btn("live-history-refresh", "RefreshIcon", false, loading, t).when(
                    !loading,
                    |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            actions::request_file_history(this, index, &tab_refresh, false, cx);
                        }))
                    },
                ),
            )
            .child(
                icon_tool_btn("live-history-close", "Cancel01Icon", false, false, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.history.open = false;
                        }
                        cx.notify();
                    }),
                ),
            ),
    );

    let body: AnyElement = if loading && commits.is_empty() {
        div()
            .px(px(10.))
            .py(px(10.))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("Loading commit history…", "正在加载提交历史…"))
            .into_any_element()
    } else if let Some(err) = error {
        div()
            .px(px(10.))
            .py(px(8.))
            .text_size(px(11.5))
            .text_color(t.c("danger"))
            .child(err.message(t))
            .into_any_element()
    } else if !is_repo {
        div()
            .px(px(10.))
            .py(px(10.))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "This folder is not a Git repository.",
                "当前目录不是 Git 仓库。",
            ))
            .into_any_element()
    } else if commits.is_empty() {
        div()
            .px(px(10.))
            .py(px(10.))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "No recent commits touched this file.",
                "近期提交中未找到此文件的改动记录。",
            ))
            .into_any_element()
    } else {
        let mut list = col().w_full().p(px(4.)).gap(px(2.));
        for (row_idx, commit) in commits.into_iter().enumerate() {
            let is_selected = selected_oid.as_deref() == Some(commit.oid.as_str());
            let ins = commit.insertions.unwrap_or(0);
            let del = commit.deletions.unwrap_or(0);
            let when = format_commit_time(commit.authored_at, now, t.zh);
            let meta = format!("{} · {when}", commit.author_name);
            let click_tab = tab_id.to_owned();
            let click_commit = commit.clone();
            list = list.child(
                row()
                    .id(("live-file-commit", row_idx))
                    .role(Role::Button)
                    .aria_label(format!("{} {}", commit.short_oid, commit.subject))
                    .w_full()
                    .min_w_0()
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(is_selected, |r| r.bg(t.c("bg-selected")))
                    .when(!is_selected, |r| r.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::open_commit_diff_for_file(
                            this,
                            index,
                            &click_tab,
                            click_commit.clone(),
                            cx,
                        );
                    }))
                    .child(diff_view::live_change_badge(commit.status, t))
                    .child(
                        div()
                            .flex_none()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("control-on"))
                            .child(commit.short_oid),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(commit.subject),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(meta),
                            ),
                    )
                    .when(ins > 0 || del > 0, |r| {
                        r.child(
                            row()
                                .flex_none()
                                .gap(px(3.))
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .when(ins > 0, |c| {
                                    c.child(
                                        div().text_color(t.c("success")).child(format!("+{ins}")),
                                    )
                                })
                                .when(del > 0, |c| {
                                    c.child(
                                        div().text_color(t.c("danger")).child(format!("-{del}")),
                                    )
                                }),
                        )
                    }),
            );
        }
        if has_more {
            list = list.child(
                div().px(px(6.)).py(px(3.)).child(
                    pane_btn(
                        "live-history-more",
                        None,
                        if loading {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Load more commits", "加载更多提交")
                        },
                        false,
                        loading,
                        t,
                    )
                    .when(!loading, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            actions::request_file_history(this, index, &tab_more, true, cx);
                        }))
                    }),
                ),
            );
        }
        div()
            .id(("live-history-scroll", index))
            .w_full()
            .max_h(px(176.))
            .overflow_y_scrollbar()
            .child(list)
            .into_any_element()
    };

    Some(panel.child(body))
}
