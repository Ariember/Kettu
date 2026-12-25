use gpui::{Context, Div, FontWeight, div, prelude::*, px};

use super::{
    SubPage,
    controls::{card, empty_state_card, ghost_btn, secondary_btn},
};
use crate::{
    Workbench,
    ui::{col, icon, row},
};

pub(crate) fn render_permissions_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.render_permission_preferences(cx)
}

pub(crate) fn render_artifacts_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.ensure_desktop_permissions(cx);
    this.artifact_preferences(cx)
}

pub(crate) fn render_storage_page(
    this: &mut Workbench,
    _window: &mut gpui::Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    if this.settings.subpage != Some(SubPage::ArchivedSessions) {
        return this.storage_preferences(cx);
    }
    let archived_rows: Vec<(usize, &'static str, String, String, usize)> = this
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| s.archived)
        .map(|(idx, s)| {
            let project = if s.project.is_empty() {
                t.tr("No project", "未绑定项目").to_owned()
            } else {
                s.project.clone()
            };
            (idx, s.agent, s.title.clone(), project, s.messages.len())
        })
        .collect();

    let list_view = if archived_rows.is_empty() {
        empty_state_card(
            t,
            "Archive01Icon",
            t.setting("archived.emptyTitle"),
            t.setting("archived.emptyHint"),
            None,
        )
    } else {
        render_archived_session_rows(this, &archived_rows, true, cx)
    };
    this.archive_preferences(list_view, cx)
}

fn render_archived_session_rows(
    this: &Workbench,
    archived_rows: &[(usize, &'static str, String, String, usize)],
    standalone_card: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let mut container = if standalone_card {
        card(t, true)
    } else {
        col()
    };

    for (pos, (session_idx, mark, title, project, msg_count)) in
        archived_rows.iter().cloned().enumerate()
    {
        let meta = if t.zh {
            format!("{project} · {msg_count} 条消息")
        } else {
            format!("{project} · {msg_count} messages")
        };

        container = container.child(
            row()
                .id(("archived-session-row", session_idx))
                .min_h(px(56.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(!standalone_card || pos > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(
                    row()
                        .id(("archived-session-open", session_idx))
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .gap(px(10.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(s) = this.sessions.get_mut(session_idx) {
                                s.archived = false;
                            }
                            this.open_session(session_idx, window, cx);
                        }))
                        .child(icon(mark, 16., t.c("shell-ink")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.))
                                        .text_color(t.c("shell-muted"))
                                        .truncate()
                                        .child(meta),
                                ),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .gap(px(6.))
                        .child(ghost_btn(
                            t,
                            ("btn-unarchive-keep", session_idx),
                            t.tr("Restore", "恢复"),
                            cx,
                            move |this, _, cx| {
                                if let Some(s) = this.sessions.get_mut(session_idx) {
                                    s.archived = false;
                                }
                                cx.notify();
                            },
                        ))
                        .child(secondary_btn(
                            t,
                            ("btn-reopen-archived", session_idx),
                            t.tr("Reopen", "重新打开"),
                            None,
                            cx,
                            move |this, window, cx| {
                                if let Some(s) = this.sessions.get_mut(session_idx) {
                                    s.archived = false;
                                }
                                this.open_session(session_idx, window, cx);
                            },
                        )),
                ),
        );
    }

    container
}
