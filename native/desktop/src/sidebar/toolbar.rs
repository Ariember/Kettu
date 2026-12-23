use super::*;
use crate::{market_live::slots::Entry, settings::ToolbarItem};

#[derive(Clone, Copy, Debug)]
pub(super) enum ResolvedToolbarItem<'a> {
    Builtin(ToolbarItem),
    Plugin(&'a Entry),
}

pub(super) struct ResolvedFoldedToolbar<'a> {
    pub(super) left: Vec<ResolvedToolbarItem<'a>>,
    pub(super) right: Vec<ResolvedToolbarItem<'a>>,
    pub(super) more: Vec<ResolvedToolbarItem<'a>>,
}

fn merge_side_with_plugins<'a>(
    builtins: &[ToolbarItem],
    plugins: &[&'a Entry],
) -> Vec<ResolvedToolbarItem<'a>> {
    if plugins.is_empty() {
        return builtins
            .iter()
            .copied()
            .map(ResolvedToolbarItem::Builtin)
            .collect();
    }
    let mut positioned: Vec<(usize, usize, &'a Entry)> = Vec::new();
    let mut appended: Vec<&'a Entry> = Vec::new();
    for (arrival, &entry) in plugins.iter().enumerate() {
        if let Some(pos) = entry.position {
            positioned.push((pos, arrival, entry));
        } else {
            appended.push(entry);
        }
    }
    positioned.sort_by_key(|&(pos, arrival, _)| (pos, arrival));

    let mut out: Vec<ResolvedToolbarItem<'a>> =
        Vec::with_capacity(builtins.len().saturating_add(plugins.len()));
    let mut pos_iter = positioned.into_iter().peekable();
    for (builtin_idx, &item) in builtins.iter().enumerate() {
        while let Some(&(pos, _, entry)) = pos_iter.peek() {
            if pos <= builtin_idx {
                out.push(ResolvedToolbarItem::Plugin(entry));
                pos_iter.next();
            } else {
                break;
            }
        }
        out.push(ResolvedToolbarItem::Builtin(item));
    }
    for (_, _, entry) in pos_iter {
        out.push(ResolvedToolbarItem::Plugin(entry));
    }
    for entry in appended {
        out.push(ResolvedToolbarItem::Plugin(entry));
    }
    out
}

/// Merges visible built-in toolbar items with enabled `topbar.action` plugin entries according to
/// `placement` (`"left"` / `"right"`, defaulting to right) and `position`, then applies the same
/// left-to-right overflow folding and hysteresis rules as `Toolbar::fold`.
pub(super) fn fold_toolbar_with_plugins<'a>(
    toolbar: &crate::settings::Toolbar,
    plugin_entries: &[&'a Entry],
    width: f32,
    mac: bool,
    previous: Option<usize>,
) -> ResolvedFoldedToolbar<'a> {
    let unfolded = toolbar.fold(0., mac, None);
    let mut left_plugins: Vec<&'a Entry> = Vec::new();
    let mut right_plugins: Vec<&'a Entry> = Vec::new();
    for &entry in plugin_entries {
        if entry.placement.as_deref() == Some("left") {
            left_plugins.push(entry);
        } else {
            right_plugins.push(entry);
        }
    }
    let mut left = merge_side_with_plugins(&unfolded.left, &left_plugins);
    let mut right = merge_side_with_plugins(&unfolded.right, &right_plugins);

    let fixed = 30.
        + if toolbar.visible(ToolbarItem::History) {
            48.
        } else {
            0.
        };
    let room = width - if mac { 100. } else { 16. } - fixed - 6.;
    let count = left.len() + right.len();
    let slack = |n: usize| {
        let l = left.len().saturating_sub(n);
        let r = right.len().saturating_sub(n.saturating_sub(left.len())) + usize::from(n > 0);
        room - 26. * l as f32 - 28. * r as f32 - 2. * r.saturating_sub(1) as f32
    };
    let mut cut = 0;
    if width.is_finite() && width > 0. {
        cut = (0..=count).find(|&n| slack(n) >= 0.).unwrap_or(count);
        if let Some(prev) = previous.map(|value| value.min(count))
            && prev > cut
        {
            cut = (cut..prev).find(|&n| slack(n) >= 4.).unwrap_or(prev);
        }
    }
    let l = cut.min(left.len());
    let more = left.drain(..l).chain(right.drain(..cut - l)).collect();
    ResolvedFoldedToolbar { left, right, more }
}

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
    pub(super) fn resolve_folded_toolbar(
        &self,
        width: f32,
        previous: Option<usize>,
    ) -> ResolvedFoldedToolbar<'_> {
        let plugin_entries = self.toolbar_plugin_entries();
        fold_toolbar_with_plugins(
            &self.settings.toolbar,
            &plugin_entries,
            width,
            IS_MAC,
            previous,
        )
    }

    pub(super) fn render_resolved_toolbar_button(
        &self,
        item: ResolvedToolbarItem<'_>,
        left: bool,
        dot: Option<Hsla>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        match item {
            ResolvedToolbarItem::Builtin(builtin) => self.toolbar_button(builtin, left, dot, cx),
            ResolvedToolbarItem::Plugin(entry) => self.toolbar_plugin_button(entry, left, cx),
        }
    }

    pub(super) fn toolbar_plugin_button(
        &self,
        entry: &Entry,
        left: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let glyph = plugins::plugin_icon_glyph(entry.icon.as_deref());
        let aria = SharedString::from(entry.title.clone());
        let tip = SharedString::from(match entry.description.as_deref().map(str::trim) {
            Some(desc) if !desc.is_empty() => format!("{} · {desc}", entry.title),
            _ => entry.title.clone(),
        });
        let entry_owned = entry.clone();
        row()
            .id(SharedString::from(format!("toolbar-plugin:{}", entry.key)))
            .relative()
            .role(Role::Button)
            .aria_label(aria)
            .w(px(if left { 24. } else { 28. }))
            .h(px(28.))
            .rounded(px(8.))
            .when(left, |el| el.ml(px(2.)))
            .justify_center()
            .flex_shrink_0()
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .hover(|s| s.bg(t.c("shell-hover")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.invoke_plugin_slot(
                    entry_owned.clone(),
                    plugins::window_action_subject(),
                    window,
                    cx,
                );
            }))
            .child(icon(glyph, 16., t.c("shell-muted")))
    }

    pub(super) fn render_toolbar_plugin_popup_item(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let glyph = plugins::plugin_icon_glyph(entry.icon.as_deref());
        let title = SharedString::from(entry.title.clone());
        let from = SharedString::from(entry.plugin_name.clone());
        let tip = entry
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| SharedString::from(d.to_owned()));
        let entry_owned = entry.clone();
        row()
            .id(SharedString::from(format!(
                "toolbar-more-plugin:{}",
                entry.key
            )))
            .role(Role::Button)
            .aria_label(title.clone())
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("shell-hover")))
            .when_some(tip, |el, text| {
                el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.invoke_plugin_slot(
                    entry_owned.clone(),
                    plugins::window_action_subject(),
                    window,
                    cx,
                );
            }))
            .child(
                row()
                    .size(px(16.))
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(glyph, 15., t.c("shell-muted"))),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(
                div()
                    .ml_auto()
                    .flex_shrink_0()
                    .max_w(px(72.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(t.c("shell-faint"))
                    .child(from),
            )
    }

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
                self.clear_active_plugin_sidebar_page();
                let project = self.new_session_shortcut_project();
                self.new_session(project, window, cx);
            }
            ToolbarItem::Overview => {
                self.clear_active_plugin_sidebar_page();
                self.navigate(Page::Overview, window, cx);
            }
            ToolbarItem::AllHistory => self.open_history(window, cx),
            ToolbarItem::Terminal => self.toggle_tab(Pane::Terminal, window, cx),
            ToolbarItem::Settings => {
                self.clear_active_plugin_sidebar_page();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_action(id: &str, placement: Option<&str>, position: Option<usize>) -> Entry {
        Entry {
            plugin_id: "acme".into(),
            plugin_name: "Acme".into(),
            slot: "topbar.action".into(),
            id: id.into(),
            key: format!("plugin:acme:{id}"),
            title: format!("Action {id}"),
            icon: Some("rocket".into()),
            placement: placement.map(str::to_owned),
            position,
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    fn labels(items: &[ResolvedToolbarItem<'_>]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                ResolvedToolbarItem::Builtin(b) => format!("{b:?}"),
                ResolvedToolbarItem::Plugin(e) => e.id.clone(),
            })
            .collect()
    }

    #[test]
    fn toolbar_merges_plugin_actions_preserving_placement_position_and_overflow_order() {
        let toolbar = crate::settings::Toolbar::default();
        // Default visible on Windows (!mac): left=[], right=[Search, Activity].
        let p_left = plugin_action("left-one", Some("left"), Some(0));
        let p_first = plugin_action("r-first", Some("right"), Some(0));
        let p_mid = plugin_action("r-mid", Some("right"), Some(1));
        let p_end = plugin_action("r-end", None, None);
        let entries = [&p_left, &p_first, &p_mid, &p_end];

        // Wide enough for every button: nothing folds.
        let wide = fold_toolbar_with_plugins(&toolbar, &entries, 400., false, None);
        assert!(wide.more.is_empty());
        assert_eq!(labels(&wide.left), vec!["left-one"]);
        assert_eq!(
            labels(&wide.right),
            vec!["r-first", "Search", "r-mid", "Activity", "r-end"]
        );

        // Narrower width folds left-to-right (left plugin first, then right items in order).
        let narrow = fold_toolbar_with_plugins(&toolbar, &entries, 195., false, None);
        assert!(!narrow.more.is_empty());
        assert_eq!(labels(&narrow.more)[0], "left-one");
        let combined: Vec<String> = narrow
            .more
            .iter()
            .chain(narrow.left.iter())
            .chain(narrow.right.iter())
            .map(|item| match item {
                ResolvedToolbarItem::Builtin(b) => format!("{b:?}"),
                ResolvedToolbarItem::Plugin(e) => e.id.clone(),
            })
            .collect();
        assert_eq!(
            combined,
            vec![
                "left-one", "r-first", "Search", "r-mid", "Activity", "r-end"
            ]
        );
    }
}
