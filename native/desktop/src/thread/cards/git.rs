use gpui::{ClipboardItem, Context, Div, MouseButton, Role, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use super::{CardContext, CopiedTarget};
use crate::{
    Workbench,
    links::autolink::is_web_url,
    review_live::{Review, ReviewRow, ReviewStatus},
    ui::{Theme, col, icon, row},
};

fn line(glyph: &'static str, t: Theme) -> Div {
    row()
        .w_full()
        .min_w_0()
        .min_h(px(24.))
        .overflow_hidden()
        .gap(px(8.))
        .text_size(px(t.ui))
        .line_height(px(20.))
        .text_color(t.c("thread-muted"))
        .child(icon(glyph, 14., t.c("thread-muted")))
}

fn commit_id(commit: &ReviewRow) -> Option<&str> {
    let oid = commit.oid.as_deref()?;
    (matches!(oid.len(), 40 | 64)
        && oid.bytes().all(|b| b.is_ascii_hexdigit())
        && oid.get(..7) == Some(commit.label.as_str()))
    .then_some(oid)
}

fn commit_line(
    commit: &ReviewRow,
    index: usize,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = card.t;
    let id = div()
        .flex_none()
        .px(px(2.))
        .font(card.settings.code_font())
        .text_size(px(t.ui - 1.))
        .child(commit.label.clone());
    let id = if let Some(oid) = commit_id(commit) {
        let oid = oid.to_owned();
        let target = CopiedTarget::GitCommit(card.session_ix, card.msg_ix, index);
        let copied = card.copied == Some(target);
        let hint = if copied {
            t.tr("Copied", "已复制")
        } else {
            t.tr("Copy commit id", "复制提交 ID")
        };
        id.id(("git-commit-copy", (card.msg_ix << 3) | index))
            .role(Role::Button)
            .aria_label(format!("{hint} {}", commit.label))
            .rounded(px(4.))
            .cursor_pointer()
            .when(copied, |d| d.text_color(t.c("primary-foreground")))
            .hover(|s| {
                s.bg(t.c("thread-hover"))
                    .text_color(t.c("primary-foreground"))
            })
            .when(card.focused, |d| {
                d.focusable().tab_stop(true).focus_visible(|s| {
                    s.bg(t.c("thread-hover"))
                        .text_color(t.c("primary-foreground"))
                })
            })
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                this.thread.mark_copied(target, cx);
            }))
            .into_any_element()
    } else {
        id.into_any_element()
    };
    line("GitCommitIcon", t).child(
        row()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(div().flex_none().child(t.tr("Committed", "已提交")))
            .child(id)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.c("thread-text"))
                    .child(commit.value.clone()),
            ),
    )
}

fn more_commits(n: usize, zh: bool) -> String {
    match (zh, n) {
        (true, _) => format!("另有 {n} 个提交"),
        (false, 1) => "and 1 more commit".into(),
        (false, _) => format!("and {n} more commits"),
    }
}

fn push_label(n: usize, zh: bool) -> String {
    match (zh, n) {
        (true, _) => format!("已推送 {n} 个提交到"),
        (false, 1) => "Pushed 1 commit to".into(),
        (false, _) => format!("Pushed {n} commits to"),
    }
}

pub(super) fn render(
    review: &Review,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = card.t;
    if review.status != ReviewStatus::Info || !review.actions.is_empty() {
        return None;
    }
    let first = &review.rows.first()?.value;
    match review.op.as_deref()? {
        "commit" => {
            let mut lines = col().w_full().min_w_0();
            for (i, commit) in review.rows.iter().enumerate() {
                lines = lines.child(commit_line(commit, i, card, cx));
            }
            let extra = match review.git_commit_count {
                Some(n) if n > review.rows.len() => Some(more_commits(n - review.rows.len(), t.zh)),
                None => review.summary.clone(),
                _ => None,
            };
            Some(lines.when_some(extra, |d, text| {
                d.child(
                    row()
                        .min_h(px(24.))
                        .pl(px(22.))
                        .text_size(px(t.ui))
                        .text_color(t.c("thread-muted"))
                        .child(text),
                )
            }))
        }
        op @ ("push" | "branch") => {
            let (glyph, label) = if op == "push" {
                ("ArrowUp02Icon", push_label(review.git_commit_count?, t.zh))
            } else {
                ("GitBranchIcon", t.tr("Switched to", "已切换到").to_owned())
            };
            Some(
                line(glyph, t).child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(div().flex_none().child(label))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font(card.settings.code_font())
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("thread-text"))
                                .child(first.clone()),
                        ),
                ),
            )
        }
        "pull_request" => {
            let url = first.clone();
            let session_ix = card.session_ix;
            let link = div().min_w_0().truncate().child(url.clone());
            let link = if is_web_url(&url) && !url.ends_with('…') {
                let target = url.clone();
                link.id(("git-pull-request", card.msg_ix))
                    .role(Role::Link)
                    .aria_label(url.clone())
                    .cursor_pointer()
                    .text_color(t.c("link"))
                    .underline()
                    .hover(|s| s.text_color(t.c("link-hover")).bg(t.c("thread-hover")))
                    .when(card.focused, |d| {
                        d.focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("thread-hover")))
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event, window, cx| {
                            this.show_thread_link_menu(
                                session_ix, &target, &target, event, window, cx,
                            );
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.request_thread_link(session_ix, &url, window, cx);
                    }))
                    .into_any_element()
            } else {
                link.into_any_element()
            };
            Some(
                line("GitPullRequestIcon", t)
                    .child(
                        div()
                            .flex_none()
                            .child(t.tr("Opened pull request", "已创建 PR")),
                    )
                    .child(link),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_copy_feedback_follows_the_commit_when_history_is_prepended() {
        let mut thread = crate::thread::ThreadState {
            copied: Some((CopiedTarget::GitCommit(1, 2, 1), 7)),
            ..Default::default()
        };
        thread.changed(0, 0, 5);
        thread.changed(1, 0, 12);
        assert_eq!(thread.copied, Some((CopiedTarget::GitCommit(1, 14, 1), 7)));
    }

    #[test]
    fn git_commit_copy_requires_the_displayed_prefix_and_full_oid() {
        let mut commit: ReviewRow = serde_json::from_value(serde_json::json!({
            "label": "d5e44a9", "value": "Update transitions"
        }))
        .unwrap();
        assert_eq!(commit_id(&commit), None);
        for len in [40, 64] {
            let full = format!("d5e44a9{}", "0".repeat(len - 7));
            commit.oid = Some(full.clone());
            assert_eq!(commit_id(&commit), Some(full.as_str()));
        }
        for invalid in [
            "d5e44a9".to_owned(),
            "f".repeat(40),
            format!("d5e44a9{}", "x".repeat(33)),
        ] {
            commit.oid = Some(invalid);
            assert_eq!(commit_id(&commit), None);
        }
    }

    #[test]
    fn git_counts_use_the_session_language_and_plural() {
        assert_eq!(more_commits(1, false), "and 1 more commit");
        assert_eq!(more_commits(2, false), "and 2 more commits");
        assert_eq!(more_commits(2, true), "另有 2 个提交");
        assert_eq!(push_label(1, false), "Pushed 1 commit to");
        assert_eq!(push_label(3, false), "Pushed 3 commits to");
        assert_eq!(push_label(3, true), "已推送 3 个提交到");
    }
}
