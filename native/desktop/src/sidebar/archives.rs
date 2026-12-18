//! Browse the host's archived rows a page at a time without opening their threads.
use super::{Metrics, ROW_RADIUS, agent_mark_color, icon_btn, project_display_name};
use crate::{
    Workbench,
    ui::{col, icon, row},
};
use gpui::{Context, Div, FontWeight, Role, Stateful, div, prelude::*, px};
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
            None,
            cx.listener(move |this, _, _, cx| {
                this.sidebar.close_popups();
                if visible {
                    this.hide_archives();
                    cx.notify();
                } else {
                    this.load_archives(0, cx);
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
        if pending || failed || archives.ids.is_empty() {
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

        for &id in &archives.ids {
            let session = &self.sessions[id];
            let title = session.title.clone();
            let project = project_display_name(live.project_name(&session.project), t).to_owned();
            let saving = session.live.changing();
            let action = if saving {
                t.tr("Restoring…", "正在恢复…")
            } else {
                t.tr("Restore and open", "恢复并打开")
            };
            let tooltip = format!("{action} · {title}\n{}", session.project);
            scroller = scroller.child(
                row()
                    .id(("archive-restore", id))
                    .role(Role::Button)
                    .aria_label(format!("{action} · {title} · {project}"))
                    .mt(m.nav_gap)
                    .h(m.snap(46.))
                    .gap(m.snap(8.))
                    .px(m.row_pad)
                    .rounded(px(ROW_RADIUS))
                    .flex_shrink_0()
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .when(!saving, |button| {
                        button
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.restore_live_session(id, cx);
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
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-accent"))
                            .child(if saving {
                                action
                            } else {
                                t.tr("Restore", "恢复")
                            }),
                    ),
            );
        }
        scroller
    }
}
