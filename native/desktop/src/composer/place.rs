use super::*;
use crate::hosts_live::{HostItem, platform_icon};

impl Workbench {
    pub(super) fn tray_menu_button(
        &self,
        id: &'static str,
        kind: ComposerMenu,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let open = self.composer.open_menu == Some(kind);
        let wash = t.c("shell-hover");
        row()
            .when(enabled, |d| test_target(d, id))
            .id(id)
            .group(id)
            .rounded_full()
            .aria_label(label)
            .when(enabled, |d| {
                d.role(Role::Button)
                    .aria_expanded(open)
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .when(open, |d| d.bg(wash))
                    .hover(move |s| s.bg(wash).text_color(t.c("shell-ink")))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle_composer_menu(kind, event.position, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if !matches!(event, gpui::ClickEvent::Mouse(_)) {
                            cx.stop_propagation();
                            this.toggle_composer_menu(kind, event.position(), cx);
                        }
                    }))
            })
    }

    pub(super) fn session_hosts(&self) -> impl Iterator<Item = &HostItem> {
        let scope = self.active_host_workspace();
        self.live_hosts
            .snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.hosts)
            .filter(move |host| {
                !host.is_removed() && scope.is_none_or(|ws| ws.host_ids.contains(&host.id))
            })
    }

    pub(super) fn render_host_chip(
        &self,
        choose: bool,
        show_label: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let remote = self.is_remote_workspace();
        let open = choose && self.composer.open_menu == Some(ComposerMenu::Host);
        let enabled = choose
            && self.live.is_some()
            && !remote
            && (open || self.session_hosts().next().is_some());
        let label = if self.live.is_some() || remote {
            self.current_computer_label()
        } else {
            t.tr("This computer", "本机").to_owned()
        };
        let color = t.c(if open { "shell-ink" } else { "composer-muted" });
        let compact = choose && width - 14. < 350.;
        let mark = if remote {
            "ComputerIcon"
        } else {
            host_os_mark()
        };
        div()
            .relative()
            .flex_shrink_0()
            .child(
                self.tray_menu_button(
                    "composer-tray-host",
                    ComposerMenu::Host,
                    label.clone(),
                    enabled,
                    cx,
                )
                .h(px(26. * t.ui_scale()))
                .px(px(if compact {
                    4.
                } else if show_label {
                    8.
                } else {
                    6.
                }))
                .gap(px(7.))
                .when(!open, |d| {
                    let tip = label.clone();
                    d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .child(icon(mark, 14., color))
                .when(show_label, |d| {
                    d.child(
                        div()
                            .max_w(px(120.))
                            .truncate()
                            .text_size(px(12. * t.ui_scale()))
                            .line_height(px(16. * t.ui_scale()))
                            .text_color(color)
                            .child(label.clone()),
                    )
                }),
            )
            .when(open && enabled, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .child(self.render_host_popover(label, width, cx)),
                )
            })
    }

    fn render_host_popover(
        &self,
        local: String,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let mut panel = col()
            .id("composer-hosts")
            .max_h(px(280.))
            .overflow_y_scroll()
            .gap(px(2.))
            .child(
                row()
                    .id("composer-host-local")
                    .h(px(32. * t.ui_scale()))
                    .px(px(8.))
                    .gap(px(8.))
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .bg(t.c("bg-selected"))
                    .role(Role::MenuItem)
                    .aria_label(local.clone())
                    .aria_selected(true)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(icon(host_os_mark(), 14., t.c("text-primary")))
                    .child(div().flex_1().min_w_0().truncate().child(local))
                    .child(icon("Tick02Icon", 14., t.c("text-primary"))),
            );
        // A remote workspace owns its own window. No local draft or project
        // selection may cross that boundary when opening it from this menu.
        for host in self.session_hosts() {
            let id = host.id.clone();
            let name = host.name.clone();
            panel = panel.child(
                row()
                    .id(SharedString::new(format!("composer-host-remote-{id}")))
                    .h(px(32. * t.ui_scale()))
                    .px(px(8.))
                    .gap(px(8.))
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .role(Role::MenuItem)
                    .aria_label(name.clone())
                    .when(host.online, |d| {
                        d.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.composer.open_menu = None;
                                if this.is_remote_workspace()
                                    || !this.session_hosts().any(|host| host.id == id)
                                {
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                    return;
                                }
                                this.open_workspace_target(
                                    id.clone(),
                                    "sessions".into(),
                                    String::new(),
                                    window,
                                    cx,
                                );
                                cx.notify();
                            }))
                    })
                    .when(!host.online, |d| d.opacity(0.55))
                    .child(icon(
                        platform_icon(&host.platform),
                        14.,
                        t.c("text-secondary"),
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .text_size(px(11.5 * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .child(if host.online {
                                t.tr("Open window", "打开窗口")
                            } else {
                                t.tr("Offline", "离线")
                            }),
                    ),
            );
        }
        self.render_popup_surface(
            ComposerMenu::Host,
            "composer-menu-host",
            Anchor::BottomLeft,
            (width - 16.).clamp(210., 264.),
            div().child(panel),
            cx,
        )
    }
}
