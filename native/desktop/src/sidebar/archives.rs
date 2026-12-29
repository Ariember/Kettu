//! Browse archived rows a page at a time. Reading a thread leaves it archived.
use super::{Metrics, ROW_RADIUS, agent_mark_color, icon_btn, project_display_name};
use crate::{
    Workbench,
    ui::{col, icon, row},
};
use gpui::{
    ClickEvent, Context, Div, FontWeight, MouseButton, Role, Stateful, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

impl Workbench {
    pub(super) fn hide_archives(&mut self) {
        if let Some(live) = &mut self.live {
            live.archives.visible = false;
        }
    }

    pub(super) fn render_archive_toggle(
        &self,
        visible: bool,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let (glyph, label) = if visible {
            ("ArrowLeft01Icon", t.tr("Back to sessions", "返回会话列表"))
        } else {
            ("Archive01Icon", t.tr("Archived sessions", "已归档会话"))
        };
        self.render_top_nav_item(
            ("sidebar-archives", 0),
            glyph,
            label,
            visible,
            true,
            m,
            cx,
            None,
            cx.listener(move |this, _, _, cx| {
                this.sidebar.close_popups();
                if visible {
                    this.hide_archives();
                    cx.notify();
                } else {
                    this.load_archives(0, cx);
                    this.load_live_projects_meta(cx);
                }
            }),
        )
    }

    pub(super) fn append_archives(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let live = self.live.as_ref().unwrap();
        let archives = &live.archives;
        let t = self.theme;
        let page = archives.page;
        let connecting = live.error.is_none() && !self.services_ready();
        let pending = archives.pending.is_some() || connecting;
        let failed = !pending && (archives.failed || live.error.is_some());
        let button = |id, glyph, label| {
            icon_btn(
                id,
                (24., 24.),
                6.,
                glyph,
                14.,
                label,
                t.c("shell-muted"),
                t.c("shell-chip"),
                t,
            )
        };

        let meta = &self.sidebar.projects.meta;
        let proj_loading = !meta.loaded && (meta.is_loading() || connecting);
        let proj_failed = !proj_loading && (meta.load_error.is_some() || live.error.is_some());
        scroller = scroller.child(
            row()
                .h(m.sec_h)
                .px(m.row_pad)
                .gap(px(3.))
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("Archived projects", "已归档项目")),
                )
                .when(
                    !proj_loading && !proj_failed && self.services_ready(),
                    |head| {
                        head.child(
                            button(
                                "archived-projects-refresh",
                                "RefreshIcon",
                                t.tr("Refresh", "刷新"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_live_projects_meta(cx);
                            })),
                        )
                    },
                ),
        );
        if proj_loading || proj_failed || meta.archived_projects.is_empty() {
            let message = if proj_loading {
                t.tr("Loading archived projects…", "正在载入已归档项目…")
            } else if proj_failed {
                t.tr("Could not load archived projects.", "未能载入已归档项目。")
            } else {
                t.tr("No archived projects.", "暂无已归档项目。")
            };
            scroller = scroller.child(
                div()
                    .flex_shrink_0()
                    .px(m.row_pad)
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c(if proj_failed { "danger" } else { "shell-muted" }))
                    .child(message),
            );
            if proj_failed {
                scroller = scroller.child(self.render_top_nav_item(
                    ("archived-projects-retry", 0),
                    "RefreshIcon",
                    t.tr("Retry", "重试"),
                    false,
                    false,
                    m,
                    cx,
                    None,
                    cx.listener(|this, _, window, cx| {
                        if this.services_ready() {
                            this.load_live_projects_meta(cx);
                        } else if this.live.as_ref().is_some_and(|live| live.error.is_some()) {
                            this.retry_live(this.active, window, cx);
                        }
                    }),
                ));
            }
        } else {
            let busy = meta.has_pending_write() || !self.services_ready();
            for (idx, project) in meta.archived_projects.iter().enumerate() {
                let restoring = meta.unarchiving_handle(&project.handle);
                let action = if restoring {
                    t.tr("Restoring…", "正在恢复…")
                } else {
                    t.tr("Restore", "恢复")
                };
                let subtitle = if project.missing {
                    if t.zh {
                        format!("未找到 · {}", project.path)
                    } else {
                        format!("Missing · {}", project.path)
                    }
                } else {
                    project.path.clone()
                };
                let tooltip = format!("{action} · {}\n{}", project.name, project.path);
                let handle = project.handle.clone();
                scroller = scroller.child(
                    row()
                        .id(("archived-project-restore", idx))
                        .role(Role::Button)
                        .aria_label(format!("{action} · {}", project.name))
                        .mt(m.nav_gap)
                        .h(m.snap(44.))
                        .gap(m.snap(8.))
                        .px(m.row_pad)
                        .rounded(px(ROW_RADIUS))
                        .flex_shrink_0()
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                        .when(!busy, |item| {
                            item.cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.unarchive_live_project(&handle, cx);
                                }))
                        })
                        .child(icon("Folder01Icon", 14., t.c("shell-muted")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(project.name.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(t.c(if project.missing {
                                            "danger"
                                        } else {
                                            "shell-faint"
                                        }))
                                        .child(subtitle),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-accent"))
                                .child(action),
                        ),
                );
            }
        }

        scroller = scroller.child(
            div()
                .w_full()
                .h(px(1.0 / m.scale))
                .my(m.snap(8.0))
                .bg(t.c("border-subtle"))
                .flex_shrink_0(),
        );

        scroller = scroller.child(
            row()
                .h(m.sec_h)
                .px(m.row_pad)
                .gap(px(3.))
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("Archived sessions", "已归档会话")),
                )
                .when(!pending && page > 0, |head| {
                    head.child(
                        button(
                            "archives-previous",
                            "ArrowLeft01Icon",
                            t.tr("Previous page", "上一页"),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.load_archives(page - 1, cx)),
                        ),
                    )
                })
                .when(!pending && archives.more, |head| {
                    head.child(
                        button(
                            "archives-next",
                            "ArrowRight01Icon",
                            t.tr("Next page", "下一页"),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.load_archives(page + 1, cx)),
                        ),
                    )
                })
                .when(!pending && !failed, |head| {
                    head.child(
                        button("archives-refresh", "RefreshIcon", t.tr("Refresh", "刷新"))
                            .on_click(cx.listener(|this, _, _, cx| this.load_archives(0, cx))),
                    )
                }),
        );
        let mut visible = archives
            .ids
            .iter()
            .copied()
            .filter(|&id| !self.sessions[id].live.deleting())
            .peekable();
        if pending || failed || visible.peek().is_none() {
            let message = if pending {
                t.tr("Loading archived sessions…", "正在载入已归档会话…")
            } else if failed {
                t.tr("Could not load archived sessions.", "未能载入已归档会话。")
            } else if page > 0 || archives.more {
                t.tr(
                    "No restorable sessions on this page.",
                    "本页没有可恢复的会话。",
                )
            } else {
                t.tr("No archived sessions.", "暂无已归档会话。")
            };
            scroller = scroller.child(
                div()
                    .flex_shrink_0()
                    .px(m.row_pad)
                    .py(px(8.))
                    .text_color(t.c(if failed { "danger" } else { "shell-muted" }))
                    .child(message),
            );
            if failed {
                scroller = scroller.child(self.render_top_nav_item(
                    ("archives-retry", 0),
                    "RefreshIcon",
                    t.tr("Retry", "重试"),
                    false,
                    false,
                    m,
                    cx,
                    None,
                    cx.listener(move |this, _, window, cx| {
                        if this.services_ready() {
                            this.load_archives(page, cx);
                        } else if this.live.as_ref().is_some_and(|live| live.error.is_some()) {
                            this.retry_live(this.active, window, cx);
                        }
                    }),
                ));
            }
            return scroller;
        }

        let can_mutate = self.services_ready();
        for id in visible {
            let session = &self.sessions[id];
            let title = session.title.clone();
            let project = project_display_name(live.project_name(&session.project), t).to_owned();
            let saving = session.live.changing();
            let disabled = saving || !can_mutate;
            let action = if saving {
                t.tr("Restoring…", "正在恢复…")
            } else {
                t.tr("Restore and open", "恢复并打开")
            };
            let preview =
                session.archived && !self.is_remote_workspace() && session.can_open_thread();
            let view = if preview && !saving {
                t.tr(
                    "View archived session. Replying restores it.",
                    "查看已归档会话，回复时自动恢复。",
                )
            } else {
                action
            };
            let tooltip = format!("{view} · {title}\n{}", session.project);
            let restore_label = format!("{action} · {title}");
            let delete_label = t.tr(
                "Delete permanently… (Mod+Click for quick delete)",
                "永久删除…（按住 Ctrl/Cmd 点击可快速删除）",
            );
            let delete_aria = if t.zh {
                format!("删除已归档会话 · {title}")
            } else {
                format!("Delete archived session · {title}")
            };
            scroller = scroller.child(
                row()
                    .id(("archive-row", id))
                    .mt(m.nav_gap)
                    .h(m.snap(46.))
                    .gap(px(4.))
                    .px(px(2.))
                    .rounded(px(ROW_RADIUS))
                    .flex_shrink_0()
                    .when(!disabled, |r| {
                        r.hover(|s| s.bg(t.c("shell-hover"))).on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.sidebar.close_popups();
                                this.session_menu(id, window, cx);
                            }),
                        )
                    })
                    .child(
                        row()
                            .id(("archive-view", id))
                            .role(Role::Button)
                            .aria_label(format!("{view} · {title} · {project}"))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(m.snap(8.))
                            .px(m.row_pad)
                            .rounded(px(ROW_RADIUS))
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .when(!disabled, |button| {
                                button
                                    .cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if preview {
                                            this.open_session(id, window, cx);
                                        } else {
                                            this.restore_live_session(id, cx);
                                        }
                                    }))
                            })
                            .child(icon(session.agent, 14., agent_mark_color(session.agent, t)))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().child(title))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-faint"))
                                            .child(project),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .id(("archive-restore", id))
                            .role(Role::Button)
                            .aria_label(restore_label)
                            .flex_shrink_0()
                            .px(px(5.))
                            .h(px(26.))
                            .rounded(px(6.))
                            .text_size(m.text(11.5))
                            .text_color(t.c("shell-accent"))
                            .tooltip(move |window, cx| Tooltip::new(action).build(window, cx))
                            .when(disabled, |btn| btn.opacity(0.5))
                            .when(!disabled, |btn| {
                                btn.cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .hover(|s| s.bg(t.c("shell-chip")))
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.restore_live_session(id, cx);
                                    }))
                            })
                            .child(if saving {
                                action
                            } else {
                                t.tr("Restore", "恢复")
                            }),
                    )
                    .child(
                        row()
                            .id(("archive-delete", id))
                            .role(Role::Button)
                            .aria_label(delete_aria)
                            .flex_shrink_0()
                            .size(px(26.))
                            .mr(px(2.))
                            .justify_center()
                            .rounded(px(6.))
                            .tooltip(move |window, cx| Tooltip::new(delete_label).build(window, cx))
                            .when(disabled, |btn| btn.opacity(0.4))
                            .when(!disabled, |btn| {
                                btn.cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .hover(|s| s.bg(t.c("danger").opacity(0.14)))
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            let quick = event.modifiers().platform
                                                || event.modifiers().control;
                                            this.request_delete_sessions(
                                                vec![id],
                                                quick,
                                                window,
                                                cx,
                                            );
                                        },
                                    ))
                            })
                            .child(icon("Delete02Icon", 14., t.c("danger"))),
                    ),
            );
        }
        scroller
    }
}
