use super::*;
use crate::{Message, host::review::Risk, pages::kit::action_btn};

fn request_title(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 件等你")
    } else if count == 1 {
        "1 needs you".to_owned()
    } else {
        format!("{count} need you")
    }
}

fn request_button(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    t: Theme,
) -> Stateful<Div> {
    let label = label.into();
    action_btn(id, None, label.clone(), primary, t)
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("shell-accent")))
        .text_size(px(12.5 * t.ui_scale()))
}

fn request_mark(glyph: &'static str, size: f32, t: Theme) -> Div {
    row()
        .size(px(size))
        .flex_shrink_0()
        .justify_center()
        .rounded_full()
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(icon(glyph, size * 0.60, agent_mark_color(glyph, t)))
}

impl Workbench {
    pub(in crate::sidebar) fn render_request_bar(
        &self,
        overview: &Overview,
        m: Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let selected = match &self.sidebar.popup {
            Some(SidebarPopup::Requests { key }) => Some(key.as_str()),
            _ => None,
        };
        let count = overview.inline_count();
        if count == 0 || self.page == Page::Overview {
            if selected.is_some() {
                let view = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |this, cx| {
                        if matches!(this.sidebar.popup, Some(SidebarPopup::Requests { .. })) {
                            this.close_sidebar_popups(cx);
                            cx.notify();
                        }
                    });
                });
            }
            return None;
        }
        let t = self.theme;
        let open = selected.is_some();
        let title = request_title(overview.waiting.len(), t);
        let mut seen = HashSet::new();
        let names = overview
            .waiting
            .iter()
            .map(|item| item.title.trim())
            .filter(|name| !name.is_empty() && seen.insert(*name))
            .collect::<Vec<_>>()
            .join(", ");
        let mut marks = HashSet::new();
        let icons = overview
            .waiting
            .iter()
            .map(|item| item.mark)
            .filter(|glyph| marks.insert(*glyph))
            .take(3)
            .enumerate()
            .map(|(index, glyph)| request_mark(glyph, 23., t).when(index > 0, |el| el.ml(px(-6.))));
        let first = overview.waiting[0].key.clone();
        let button = row()
            .id("sidebar-request-bar")
            .role(Role::Button)
            .aria_label(format!("{title} · {names}"))
            .aria_expanded(open)
            .w_full()
            .h(m.snap(48.))
            .pl(m.snap(11.))
            .pr(m.snap(13.))
            .gap(m.snap(10.))
            .rounded(m.snap(14.))
            .bg(t.c(if open { "bg-hover" } else { "bg-surface" }))
            .border_1()
            .border_color(t.c("border-default"))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_color(t.c("shell-accent")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_sidebar_popups(cx);
                if !open {
                    this.sidebar.popup = Some(SidebarPopup::Requests { key: first.clone() });
                }
                cx.notify();
            }))
            .child(row().flex_shrink_0().children(icons))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text(13.5))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("attention"))
                            .child(title),
                    )
                    .when(!names.is_empty(), |el| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(m.text(12.))
                                .line_height(px(16.))
                                .text_color(t.c("thread-muted"))
                                .child(names),
                        )
                    }),
            )
            .child(icon(
                if open {
                    "ArrowDown01Icon"
                } else {
                    "ArrowUp01Icon"
                },
                14.,
                t.c("shell-faint"),
            ));
        let mut trigger = div().relative().w_full().child(button);
        if let Some(key) = selected {
            let current = overview.waiting[..count]
                .iter()
                .position(|item| item.key == key)
                .unwrap_or(0);
            let card = self.render_request_card(overview, current, count, m, window, cx);
            trigger = trigger.child(
                div().absolute().top_0().left_0().child(
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .offset(point(px(0.), px(-8.)))
                            .snap_to_window_with_margin(px(12.))
                            .child(crate::ui::motion::enter(
                                card,
                                "sidebar-request-enter",
                                (0., 10.),
                                220,
                                t,
                            )),
                    )
                    .with_priority(30),
                ),
            );
        }
        Some(
            div()
                .flex_shrink_0()
                .w_full()
                .when(self.settings.activity_sidebar, |el| {
                    el.pt(m.snap(8.)).pr(m.side_pr)
                })
                .when(!self.settings.activity_sidebar, |el| {
                    el.px(m.snap(10.)).pb(m.snap(8.))
                })
                .child(crate::ui::test_target(trigger, "sidebar-request-bar")),
        )
    }

    fn render_request_card(
        &self,
        overview: &Overview,
        current: usize,
        count: usize,
        m: Metrics,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let target = &overview.waiting[current];
        let size = window.viewport_size();
        let tool = |id, glyph, label: &'static str| {
            icon_btn(
                id,
                (26., 26.),
                7.,
                glyph,
                14.,
                label,
                t.c("shell-muted"),
                t.c("shell-hover"),
                t,
            )
        };
        let mut header = row()
            .gap(px(8.))
            .w_full()
            .child(request_mark(target.mark, 30., t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(m.text(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(target.title.clone()),
            );
        if count > 1 {
            let page = |index: usize| {
                let next = overview.waiting[index].key.clone();
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.sidebar.popup = Some(SidebarPopup::Requests { key: next.clone() });
                    cx.notify();
                })
            };
            header = header.child(
                row()
                    .flex_shrink_0()
                    .child(
                        tool(
                            "request-prev",
                            "ArrowLeft01Icon",
                            t.tr("Previous", "上一件"),
                        )
                        .on_click(page((current + count - 1) % count)),
                    )
                    .child(
                        div()
                            .text_size(m.text(12.))
                            .text_color(t.c("shell-muted"))
                            .child(format!("{} / {count}", current + 1)),
                    )
                    .child(
                        tool("request-next", "ArrowRight01Icon", t.tr("Next", "下一件"))
                            .on_click(page((current + 1) % count)),
                    ),
            );
        }
        header = header.child(
            tool("request-close", "Cancel01Icon", t.tr("Close", "关闭")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.close_sidebar_popups(cx);
                    cx.notify();
                },
            )),
        );
        let mut body = col()
            .gap(px(7.))
            .text_size(m.text(13.5))
            .text_color(t.c("thread-ink"));
        let mut actions = row().w_full().gap(px(6.)).flex_wrap().justify_end();
        let mut allow_open = true;
        let open_label = match &target.destination {
            Destination::Session(index) => {
                let index = *index;
                let session = &self.sessions[index];
                let pending = session
                    .messages
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, m)| m.pending());
                if let Some((message, Message::Permission { title, detail, .. })) = pending {
                    let card = self
                        .host
                        .as_ref()
                        .and_then(|host| host.review_card(index, message));
                    let risk = card.and_then(|state| state.review.risk);
                    body = body.child(div().font_weight(FontWeight::MEDIUM).child(title.clone()));
                    if let Some(warning) = match risk {
                        Some(Risk::Risky) => Some(t.tr("Risky", "有风险")),
                        Some(Risk::Destructive) => Some(t.tr("Destructive", "破坏性")),
                        _ => None,
                    } {
                        body = body.child(
                            row()
                                .gap(px(5.))
                                .text_color(t.c("danger"))
                                .child(icon("Alert02Icon", 14., t.c("danger")))
                                .child(warning),
                        );
                    }
                    if !detail.trim().is_empty() {
                        body = body.child(
                            div()
                                .rounded(px(9.))
                                .p(px(10.))
                                .bg(t.c("bg-subtle"))
                                .text_color(t.c("text-secondary"))
                                .child(detail.clone()),
                        );
                    }
                    // Use the same single-use choices and request identity checks as
                    // the transcript. Forms and destructive grants need the full card.
                    let direct = if self.host.is_some() {
                        (self.live.is_none() || session.live.current())
                            && card.is_some_and(|state| {
                                !state.sending
                                    && state.review.default_index(true).is_some()
                                    && state.review.default_index(false).is_some()
                                    && risk != Some(Risk::Destructive)
                            })
                    } else {
                        self.demo
                    };
                    if direct {
                        let answer = |allow| {
                            let painted = card.map(|state| state.review.clone());
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.answer_review(
                                    index,
                                    message,
                                    painted.as_ref(),
                                    allow,
                                    None,
                                    cx,
                                );
                            })
                        };
                        for (id, label, allow) in [
                            ("request-deny", t.tr("Deny", "拒绝"), false),
                            ("request-allow", t.tr("Allow once", "允许一次"), true),
                        ] {
                            actions = actions.child(
                                crate::ui::test_target(div().flex_shrink_0(), id).child(
                                    request_button(id, label, allow, t).on_click(answer(allow)),
                                ),
                            );
                        }
                    }
                    allow_open = !direct;
                } else {
                    body = body.child(t.tr(
                        "Open the session to review this request.",
                        "打开会话查看并处理此请求。",
                    ));
                }
                t.tr("Open session", "打开会话")
            }
            Destination::Task(id) => {
                let detail = self
                    .live_tasks
                    .task_question(id)
                    .or_else(|| self.live_tasks.task_active_step_name(id))
                    .unwrap_or_else(|| {
                        t.tr(
                            "Review the next step of this task.",
                            "请查看该需求的下一步。",
                        )
                    });
                body = body.child(detail.to_owned());
                t.tr("Open task", "打开需求")
            }
            _ => unreachable!("only inline requests appear in the pager"),
        };
        let destination = target.destination.clone();
        let open = request_button("request-open", open_label, allow_open, t).on_click(cx.listener(
            move |this, _, window, cx| {
                this.open_request_target(&destination, window, cx);
            },
        ));
        actions = row()
            .w_full()
            .gap(px(8.))
            .justify_between()
            .flex_wrap()
            .child(open)
            .child(actions.w_auto());
        let mut card = popup_card(
            "sidebar-request-card",
            (size.width.as_f32() - 24.).clamp(1., 440.),
            t,
        )
        .role(Role::Dialog)
        .aria_label(t.tr("Needs you", "等你处理"))
        .rounded(m.snap(18.))
        .p(m.snap(14.))
        .gap(m.snap(12.))
        .max_h((size.height - px(24.)).max(px(1.)))
        .overflow_y_scroll()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            if matches!(this.sidebar.popup, Some(SidebarPopup::Requests { .. })) {
                this.close_sidebar_popups(cx);
                cx.notify();
            }
        }))
        .child(header)
        .child(
            div()
                .id("request-detail")
                .max_h(size.height * 0.40)
                .overflow_y_scroll()
                .child(body),
        )
        .child(actions);
        if let Some(other) = overview.waiting.get(count) {
            let extra = overview.waiting.len() - count;
            let label = if t.zh {
                format!("另外 {extra} 件在收件箱")
            } else {
                format!("{extra} more in Inbox")
            };
            let destination = other.destination.clone();
            card = card.child(menu_divider(t)).child(
                row()
                    .id("request-inbox")
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .w_full()
                    .justify_between()
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .text_color(t.c("shell-muted"))
                    .hover(|s| s.text_color(t.c("shell-ink")))
                    .child(label)
                    .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_request_target(&destination, window, cx);
                    })),
            );
        }
        card
    }

    fn open_request_target(
        &mut self,
        destination: &Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_sidebar_popups(cx);
        self.hide_archives();
        self.clear_active_plugin_sidebar_page();
        match destination {
            Destination::Session(index) => self.open_session(*index, window, cx),
            Destination::Task(id) => self.open_live_tasks(Some(id.clone()), window, cx),
            Destination::Inbox(id) => {
                self.live_inbox.focus_item_id = Some(id.clone());
                self.navigate(Page::Overview, window, cx);
            }
            Destination::Routine(id) => {
                self.navigate(Page::Routines, window, cx);
                self.open_live_routine_detail(id, window, cx);
            }
            Destination::Reminder { session, id } => {
                self.open_reminder_session(session, Some(id), window, cx);
            }
        }
        cx.notify();
    }
}
