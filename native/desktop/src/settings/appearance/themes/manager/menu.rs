//! Per-theme actions. The built-in theme and plugin-owned themes have no
//! independently removable local package.
use super::*;
use crate::market_live::LiveDetailTarget;
use gpui::{Anchor, KeyDownEvent, anchored, deferred, point};

pub(super) fn reveal_label(t: Theme) -> String {
    let manager = if cfg!(target_os = "macos") {
        t.tr("Finder", "访达")
    } else if cfg!(windows) {
        t.tr("Explorer", "资源管理器")
    } else {
        t.tr("Files", "文件管理器")
    };
    t.setting("agents.showIn").replace("{{name}}", manager)
}

pub(super) fn trigger(
    t: Theme,
    state: &NativeThemes,
    entry: &Entry,
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let locked = state.locked();
    let key = format!("more:{}", entry.id);
    let open = state.manager.menu.as_deref() == Some(&key);
    let close = |this: &mut Workbench,
                 event: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Workbench>| {
        if event.keystroke.key == "escape" && this.settings.appearance.themes.manager.menu.is_some()
        {
            this.set_theme_menu(None, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    };
    let label = t
        .setting("appearance.theme.more")
        .replace("{{name}}", &entry.name);
    let button = action(t, ("theme-more", index), "", locked, cx, move |this, cx| {
        this.set_theme_menu(if open { None } else { Some(key.clone()) }, cx)
    })
    .aria_label(label.clone())
    .w(px(28.))
    .px_0()
    .gap_0()
    .on_key_down(cx.listener(close))
    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
    .child(icon("MoreHorizontalIcon", 15., t.c("shell-muted")));
    let shell = crate::ui::test_target(row(), &format!("theme-more-{index}"))
        .relative()
        .child(button);
    if !open {
        return shell;
    }
    let mut popup = crate::ui::test_target(panel(t), "theme-row-actions")
        .id(("theme-actions", index))
        .occlude()
        .w(px(212.))
        .p(px(4.))
        .bg(t.c("popover"))
        .on_key_down(cx.listener(close))
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.set_theme_menu(None, cx)));
    let item = |button: Stateful<Div>, icon_name: &'static str, danger: bool| {
        let tint = t.c(if danger { "danger" } else { "shell-ink" });
        button
            .w_full()
            .flex_row_reverse()
            .justify_end()
            .gap(px(8.))
            .text_color(tint)
            .child(icon(icon_name, 15., tint))
    };
    let source = entry
        .listing_id
        .as_ref()
        .map(|id| {
            (
                t.setting("marketplace:themes.viewListing"),
                "PaintBoardIcon",
                LiveDetailTarget::Community(id.clone()),
            )
        })
        .or_else(|| {
            entry.plugin_id.as_ref().map(|id| {
                (
                    t.setting("marketplace:themes.openPlugin"),
                    "PuzzleIcon",
                    LiveDetailTarget::InstalledPlugin(id.clone()),
                )
            })
        });
    if let Some((label, name, target)) = source {
        popup = popup.child(item(
            action(
                t,
                ("theme-source", index),
                label,
                locked,
                cx,
                move |this, cx| {
                    this.set_theme_menu(None, cx);
                    this.open_live_market_detail(target.clone(), cx);
                },
            ),
            name,
            false,
        ));
    }
    let id = entry.id.clone();
    popup = popup.child(item(
        action(
            t,
            ("theme-export", index),
            t.setting("appearance.theme.export"),
            locked,
            cx,
            move |this, cx| {
                this.set_theme_menu(None, cx);
                this.send_theme_action(json!({"action":"themeExport","id":id}), cx);
            },
        ),
        "FileExportIcon",
        false,
    ));
    if entry.source != "builtin" && entry.source != "plugin" {
        let id = entry.id.clone();
        let confirm = Confirm::Remove(entry.id.clone(), entry.name.clone());
        let title = reveal_label(t);
        popup = popup
            .child(item(
                action(
                    t,
                    ("theme-reveal", index),
                    &title,
                    locked,
                    cx,
                    move |this, cx| {
                        this.set_theme_menu(None, cx);
                        this.send_theme_action(
                            json!({"action":"themeReveal","id":id,"confirmed":true}),
                            cx,
                        )
                    },
                ),
                "FolderOpenIcon",
                false,
            ))
            .child(div().h(px(1.)).my(px(4.)).bg(t.c("border-subtle")))
            .child(item(
                action(
                    t,
                    ("theme-remove", index),
                    t.setting("appearance.theme.remove"),
                    locked,
                    cx,
                    move |this, cx| this.confirm_theme_change(confirm.clone(), cx),
                ),
                "Delete02Icon",
                true,
            ));
    }
    shell.child(
        div().absolute().right_0().bottom_0().child(
            deferred(
                anchored()
                    .anchor(Anchor::TopRight)
                    .offset(point(px(0.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(120),
        ),
    )
}
