use super::*;
use crate::hosts_live::workspaces::{ONLINE_HOSTS_FILTER, resolved_paired_members};
use gpui::Bounds;

impl Workbench {
    fn host_switcher_button(
        &self,
        label: String,
        leading: Div,
        detail: Option<Div>,
        m: Metrics,
        cx: &Context<Self>,
    ) -> Div {
        let t = self.theme;
        let remote = self.is_remote_workspace();
        let open = self.sidebar.is_host_popup_open();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let trigger = bounds.clone();
        let button = row()
            .id("sidebar-host-switcher")
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .w_full()
            .h(if remote { m.snap(32.) } else { m.row_h })
            .px(m.row_pad)
            .gap(m.snap(8.))
            .rounded(m.snap(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .when(open, |el| el.bg(t.c("shell-hover")))
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_sidebar_popups(cx);
                if !open {
                    this.sidebar.popup = Some(SidebarPopup::Host {
                        bounds: bounds.get(),
                    });
                    if this.is_remote_workspace() {
                        this.watch_remote_host_load(cx);
                    }
                }
                cx.notify();
            }))
            .child(leading)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(m.text(if remote { 14. } else { 13. }))
                    .font_weight(crate::ui::text_medium(&label))
                    .text_color(t.c("shell-ink"))
                    .child(label),
            )
            .children(detail)
            .child(icon("UnfoldMoreIcon", 14., t.c("shell-faint")));
        div()
            .flex_1()
            .min_w_0()
            .on_children_prepainted(move |rects, _, _| {
                if let Some(rect) = rects.first() {
                    trigger.set(*rect);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target("sidebar-host-switcher", *rect);
                }
            })
            .child(button)
    }

    pub(super) fn render_remote_host_header(&self, m: Metrics, cx: &Context<Self>) -> Div {
        row()
            .w_full()
            .mb(m.snap(6.))
            .pr(m.side_pr)
            .flex_shrink_0()
            .when(!self.settings.activity_sidebar, |el| {
                el.mt(m.snap(4.)).pl(m.side_pl)
            })
            .child(self.host_switcher_button(
                self.workspace_switcher_label(),
                host_tile(self.theme, m.snap(20.), true),
                Some(div().child(self.render_remote_host_status_badge(
                    self.layout.narrow || self.settings.activity_sidebar,
                ))),
                m,
                cx,
            ))
    }

    pub(super) fn render_host_foot(&self, m: Metrics, cx: &Context<Self>) -> Option<Div> {
        if self.is_remote_workspace() || self.live.is_none() {
            return None;
        }
        let paired = self.paired_workspace_hosts();
        if paired.len() < 2 && !self.live_hosts.failed {
            return None;
        }
        let t = self.theme;
        let filter = self.live_hosts.workspaces.active_filter.as_deref();
        let selected = paired.iter().find(|host| Some(host.id.as_str()) == filter);
        let count = if let Some(workspace) = self.active_host_workspace() {
            resolved_paired_members(workspace, &paired).len()
        } else if filter == Some(ONLINE_HOSTS_FILTER) {
            paired
                .iter()
                .filter(|host| !host.offline && !host.connecting)
                .count()
        } else if selected.is_some() {
            1
        } else {
            paired.len()
        };
        let detail = if self.live_hosts.failed {
            t.tr("Retry", "重试").to_owned()
        } else if let Some(host) = selected {
            if host.is_self {
                t.tr("Local", "本机")
            } else if host.connecting {
                t.tr("Connecting…", "连接中…")
            } else if host.offline {
                t.tr("Offline", "离线")
            } else {
                t.tr("Online", "在线")
            }
            .to_owned()
        } else if t.zh {
            format!("{count} 台")
        } else {
            count.to_string()
        };
        let glyph = match selected {
            Some(host) if host.is_self => HOST_MARK,
            Some(_) => "ComputerIcon",
            None => "Layers01Icon",
        };
        let leading = row()
            .size(m.snap(16.))
            .flex_shrink_0()
            .justify_center()
            .child(icon(glyph, 15., t.c("shell-muted")));
        let detail = div()
            .text_size(m.text(11.5))
            .truncate()
            .text_color(t.c(if self.live_hosts.failed {
                "danger"
            } else {
                "shell-faint"
            }))
            .child(detail);
        let trigger = self.host_switcher_button(
            self.workspace_switcher_label(),
            leading,
            Some(detail),
            m,
            cx,
        );
        Some(
            row()
                .w_full()
                .flex_shrink_0()
                .mt_auto()
                .pl(if self.settings.activity_sidebar {
                    px(0.)
                } else {
                    m.side_pl
                })
                .pr(m.side_pr)
                .child(
                    row()
                        .w_full()
                        .pt(m.snap(5.))
                        .border_t(px(1. / m.scale))
                        .border_color(t.c("border-subtle"))
                        .child(trigger)
                        .when(
                            count == 1 && paired.len() > 1 && self.services_ready(),
                            |el| {
                                let label = t.tr("Show all", "显示全部");
                                el.child(
                                    row()
                                        .id("sidebar-host-show-all")
                                        .role(Role::Button)
                                        .aria_label(label)
                                        .h(m.row_h)
                                        .px(m.snap(6.))
                                        .rounded(m.snap(7.))
                                        .cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .flex_shrink_0()
                                        .text_size(m.text(11.5))
                                        .text_color(t.c("shell-accent"))
                                        .hover(|s| s.bg(t.c("shell-hover")))
                                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_sidebar_popups(cx);
                                            this.save_host_filter(None, cx);
                                        }))
                                        .child(label),
                                )
                            },
                        ),
                ),
        )
    }
}
