//! Exercise the actual tab strip and picker, including the wide-window and
//! narrow-sheet paths. No user account, file edit or terminal process needed.
use super::{
    controls::{bounds, hit},
    frame,
    host::wait_for,
    input::{check, key, mouse},
    split::drag,
};
use crate::{Pane, Workbench};
use gpui::{AsyncWindowContext, Entity, MouseButton, Result};
use std::path::Path;

pub(super) async fn fresh(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let toggle = bounds("toggle-panel")?.center();
    hit("toggle-panel", cx).await?;
    frame(path, "surfaces", cx).await?;
    assert_eq!(bounds("close-side-panel")?.center(), toggle);
    assert!(bounds("surface-browser").is_err());
    check(
        view,
        cx,
        "first open skips the unavailable panes",
        |app, _| {
            app.pane == Some(Pane::Surfaces)
                && app.sessions[app.active].panel.tabs.is_empty()
                && app.surface_selected() == Some(Pane::Artifacts)
        },
    )?;
    key("f", cx).await?;
    check(view, cx, "no project, no Files shortcut", |app, cx| {
        app.pane == Some(Pane::Surfaces) && app.composer.value(cx).is_empty()
    })?;
    key("a", cx).await?;
    frame(path, "panel-artifacts", cx).await?;
    check(
        view,
        cx,
        "first usable tool opens on this computer",
        |app, _| app.pane == Some(Pane::Artifacts) && app.artifact_panel.scope_name() == "computer",
    )?;
    for (id, name) in [
        ("all", "all"),
        ("session", "session"),
        ("project", "project"),
        ("host", "computer"),
    ] {
        hit(&format!("panel-artifacts-{id}"), cx).await?;
        check(
            view,
            cx,
            "change the scope of the artifact list",
            |app, _| app.artifact_panel.scope_name() == name,
        )?;
    }
    hit("add-pane", cx).await?;
    frame(path, "surfaces-menu", cx).await?;
    check(
        view,
        cx,
        "add menu uses the same available rows",
        |app, _| app.layout.tabs_menu && app.surface_selected() == Some(Pane::Artifacts),
    )?;
    bounds("surface-artifacts")?;
    key("escape", cx).await?;
    check(view, cx, "escape keeps the current tab", |app, _| {
        !app.layout.tabs_menu && app.pane == Some(Pane::Artifacts)
    })?;
    hit("close-side-panel", cx).await?;
    wait_for("panel hide", view, cx, |app| app.glide.held().is_none()).await?;
    hit("toggle-panel", cx).await?;
    frame(path, "panel-restored", cx).await?;
    check(
        view,
        cx,
        "hide and reopen restores the same tool",
        |app, _| app.pane == Some(Pane::Artifacts),
    )?;
    let covered = cx.update(|window, cx| view.read(cx).panel_covers_chat(window))?;
    hit("add-pane", cx).await?;
    key("mod-l", cx).await?;
    check(view, cx, "focus shortcut dismisses the picker", |app, _| {
        !app.layout.tabs_menu && !app.tab_strip.used && (app.pane.is_none() == covered)
    })?;
    key("a", cx).await?;
    check(
        view,
        cx,
        "the composer receives the tool shortcut",
        |app, cx| app.composer.value(cx) == "a",
    )?;
    key("backspace", cx).await?;
    if covered {
        wait_for("show composer on narrow screen", view, cx, |app| {
            app.glide.held().is_none()
        })
        .await?;
        hit("toggle-panel", cx).await?;
        wait_for("restore narrow panel", view, cx, |app| {
            app.pane == Some(Pane::Artifacts)
        })
        .await?;
        // Simulate a resize after the last pointer event was in the main sheet.
        cx.update(|_, cx| view.update(cx, |app, _| app.tab_strip.used = false))?;
        key("mod-w", cx).await?;
    } else {
        hit("tab-close", cx).await?;
    }
    check(
        view,
        cx,
        "closing the last tab restores the list",
        |app, _| app.pane == Some(Pane::Surfaces) && app.sessions[app.active].panel.tabs.is_empty(),
    )?;
    key("escape", cx).await?;
    wait_for("picker closed", view, cx, |app| {
        app.pane.is_none() && app.glide.held().is_none()
    })
    .await?;
    Ok(())
}

pub(super) async fn many(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let owner = cx.update(|_, cx| view.read(cx).active)?;
    hit("add-pane", cx).await?;
    key("a", cx).await?;
    frame(path, "panel-many", cx).await?;
    check(
        view,
        cx,
        "existing tabs stay open under the new scope",
        |app, _| {
            app.pane == Some(Pane::Artifacts)
                && app.artifact_panel.scope_name() == "session"
                && app.sessions[owner].panel.tabs.len() > 5
        },
    )?;
    hit("panel-tabs-list", cx).await?;
    frame(path, "panel-tab-list", cx).await?;
    hit("tab-action-0", cx).await?;
    check(
        view,
        cx,
        "choose first tab from the overflow list",
        |app, _| app.pane == Some(app.sessions[owner].panel.tabs[0]),
    )?;
    let tabs = cx.update(|_, cx| view.read(cx).sessions[owner].panel.tabs.clone())?;
    let first = format!("tab-{:?}", tabs[0]);
    let second = format!("tab-{:?}", tabs[1]);
    drag(bounds(&first)?.center(), bounds(&second)?.center(), cx).await?;
    check(view, cx, "reorder only this conversation", |app, _| {
        app.sessions[owner].panel.tabs[0] == tabs[1]
            && app.sessions[owner].panel.tabs[1] == tabs[0]
            && app.pane == Some(tabs[0])
    })?;
    mouse(bounds(&second)?.center(), MouseButton::Middle, cx).await?;
    check(
        view,
        cx,
        "middle click closes the background tab",
        |app, _| app.pane == Some(tabs[0]) && !app.sessions[owner].panel.tabs.contains(&tabs[1]),
    )?;
    mouse(bounds(&first)?.center(), MouseButton::Right, cx).await?;
    frame(path, "panel-tab-actions", cx).await?;
    hit("tab-action-2", cx).await?;
    check(
        view,
        cx,
        "close tabs to right keeps the selected tool",
        |app, _| app.sessions[owner].panel.tabs == [tabs[0]] && app.pane == Some(tabs[0]),
    )?;
    hit("add-pane", cx).await?;
    key("g", cx).await?;
    check(view, cx, "G opens Git for a project", |app, _| {
        app.pane == Some(Pane::Git)
    })?;
    key("mod-w", cx).await?;
    cx.update(|window, cx| -> Result<()> {
        let keystroke = gpui::Keystroke::parse_with_os("secondary-w", cx.platform_info().os)?;
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke,
                is_held: true,
                prefer_character_input: false,
            }),
            cx,
        );
        Ok(())
    })??;
    check(
        view,
        cx,
        "holding the close shortcut keeps the left neighbor",
        |app, _| app.pane == Some(tabs[0]),
    )?;
    mouse(bounds(&first)?.center(), MouseButton::Right, cx).await?;
    bounds("tab-action-0")?;
    key("mod-l", cx).await?;
    key("x", cx).await?;
    if bounds("tab-action-0").is_ok() {
        return Err(
            std::io::Error::other("A tab menu survived focus returning to the composer").into(),
        );
    }
    key("mod-j", cx).await?;
    key("s", cx).await?;
    let side = cx.update(|window, cx| {
        view.update(cx, |app, cx| app.ensure_side_session(owner, window, cx))
    })?;
    check(
        view,
        cx,
        "typing in side chat leaves the main draft intact",
        |app, cx| {
            app.pane == Some(Pane::SideChat)
                && app.composer.value(cx) == "x"
                && side.read(cx).value().as_ref() == "s"
        },
    )?;
    frame(path, "sidechat-focus", cx).await?;
    key("mod-j", cx).await?;
    key("y", cx).await?;
    check(
        view,
        cx,
        "closing side chat restores the original draft",
        |app, cx| {
            app.pane.is_none()
                && app.composer.value(cx) == "xy"
                && side.read(cx).value().as_ref() == "s"
        },
    )?;
    key("backspace", cx).await?;
    key("backspace", cx).await?;
    Ok(())
}
