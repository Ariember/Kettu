use super::*;
use crate::settings::ToolbarItem;

fn activity_dot(t: Theme, color: Hsla) -> Div {
    row()
        .absolute()
        .top(px(4.))
        .right(px(4.))
        .size(px(8.))
        .rounded_full()
        .bg(t.c("bg-sidebar"))
        .justify_center()
        .child(div().size(px(5.5)).rounded_full().bg(color))
}

impl Workbench {
    pub(super) fn toolbar_enabled(&self, item: ToolbarItem) -> bool {
        match item {
            ToolbarItem::Terminal => {
                self.page == Page::Chat
                    && (self.live.is_none()
                        || self
                            .sessions
                            .get(self.active)
                            .is_some_and(|s| s.workspace_folder().is_some()))
            }
            ToolbarItem::Settings => self.page_available(Page::Settings),
            ToolbarItem::Overview => self.page_available(Page::Overview),
            _ => true,
        }
    }

    pub(super) fn run_toolbar_item(
        &mut self,
        item: ToolbarItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.toolbar_enabled(item) {
            return;
        }
        self.sidebar.close_popups();
        match item {
            ToolbarItem::Pin => self.toggle_pin(window, cx),
            ToolbarItem::Search => self.search(window, cx),
            ToolbarItem::Activity => {
                let open = self.sidebar.activity_view
                    && !self.live.as_ref().is_some_and(|live| live.archives.visible);
                self.hide_archives();
                self.sidebar.activity_view = !open;
                if !open && (self.layout.collapsed || self.layout.narrow) && !self.layout.drawer {
                    self.toggle_sidebar(cx);
                }
                cx.notify();
            }
            ToolbarItem::NewSession => {
                let project = self.new_session_shortcut_project();
                self.new_session(project, window, cx);
            }
            ToolbarItem::Overview => {
                self.navigate(Page::Overview, window, cx);
            }
            ToolbarItem::AllHistory => self.open_history(window, cx),
            ToolbarItem::Terminal => self.toggle_tab(Pane::Terminal, window, cx),
            ToolbarItem::Settings => {
                self.navigate(Page::Settings, window, cx);
            }
            ToolbarItem::History => unreachable!("history has dedicated navigation controls"),
        }
    }

    pub(super) fn toolbar_button(
        &self,
        item: ToolbarItem,
        left: bool,
        dot: Option<Hsla>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let active = match item {
            ToolbarItem::Activity => {
                self.sidebar.activity_view
                    && !self.live.as_ref().is_some_and(|live| live.archives.visible)
            }
            ToolbarItem::Pin => self.sidebar.window_pinned,
            ToolbarItem::Overview => self.page == Page::Overview,
            ToolbarItem::Terminal => {
                self.pane == Some(Pane::Terminal) || self.terminal_bottom_open()
            }
            _ => false,
        };
        let enabled = self.toolbar_enabled(item);
        let label = match item {
            ToolbarItem::Pin if active => t.tr("Unpin window", "取消窗口置顶"),
            ToolbarItem::Search => t.tr("Search sessions", "搜索会话"),
            _ => item.label(t),
        };
        let tip = item
            .shortcut(&self.settings)
            .filter(|s| !s.is_empty())
            .map_or_else(|| label.to_owned(), |key| format!("{label}  {key}"));
        row()
            .id(("toolbar-button", item as usize))
            .relative()
            .role(Role::Button)
            .aria_label(label)
            .w(px(if left { 24. } else { 28. }))
            .h(px(28.))
            .rounded(px(8.))
            .when(left, |el| el.ml(px(2.)))
            .justify_center()
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(active, |el| el.bg(t.c("shell-select")))
            .when(!enabled, |el| el.opacity(0.45))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_toolbar_item(item, window, cx)
                    }))
            })
            .child(icon(
                item.glyph(),
                16.,
                if active {
                    t.c("shell-ink")
                } else {
                    t.c("shell-muted")
                },
            ))
            .when_some(
                dot.filter(|_| item == ToolbarItem::Activity),
                |el, color| el.child(activity_dot(t, color)),
            )
    }

    pub(super) fn toolbar_more(&self, dot: Option<Hsla>, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let open = matches!(self.sidebar.popup, Some(SidebarPopup::Toolbar { .. }));
        icon_btn(
            "toolbar-more",
            (28., 28.),
            8.,
            "MoreHorizontalIcon",
            16.,
            t.tr("More", "更多"),
            t.c("shell-muted"),
            t.c("shell-hover"),
            t,
        )
        .relative()
        .aria_expanded(open)
        .when(open, |el| el.bg(t.c("shell-select")))
        .when_some(dot, |el, color| el.child(activity_dot(t, color)))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.sidebar.popup = (!open).then(|| SidebarPopup::Toolbar {
                pos: event.position(),
            });
            cx.notify();
        }))
    }
}
