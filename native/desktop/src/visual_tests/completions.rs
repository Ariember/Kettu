//! Real textarea bindings take priority over raw key-down handlers. Exercise
//! the focused demo editor through GPUI, including both submit preferences.
use super::{
    controls::{bounds, hit},
    frame,
    input::{check, key},
};
use crate::Workbench;
use gpui::{AsyncWindowContext, Entity, Result};
use std::path::Path;

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (original, submit, focus, before) = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let state = (
                app.composer.value(cx),
                app.settings.send_with_enter,
                window.focused(cx),
                app.sessions[app.active].messages.len(),
            );
            app.composer.set_value(String::new(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
            state
        })
    })?;

    key("/", cx).await?;
    key("down", cx).await?;
    check(
        view,
        cx,
        "Down highlights review without changing the draft",
        |app, cx| {
            app.highlighted_completion(cx).as_deref() == Some("/review")
                && app.composer.value(cx) == "/"
        },
    )?;
    frame(path, "completion-slash", cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "Enter inserts the highlighted command",
        |app, cx| {
            app.composer.value(cx) == "/review "
                && app.composer.open_menu.is_none()
                && app.sessions[app.active].messages.len() == before
        },
    )?;

    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.settings.send_with_enter = false;
            app.composer.set_submit_on_enter(false, cx);
            app.composer.set_value("检查 ".into(), window, cx);
            cx.notify();
        })
    })?;
    key("@", cx).await?;
    key("up", cx).await?;
    check(view, cx, "Up wraps to the last file", |app, cx| {
        app.highlighted_completion(cx).as_deref() == Some("README.md")
    })?;
    key("down", cx).await?;
    key("down", cx).await?;
    key("tab", cx).await?;
    check(
        view,
        cx,
        "Tab replaces only the mention and keeps its prefix",
        |app, cx| {
            app.composer.value(cx) == "检查 @src/calendar.ts " && app.composer.open_menu.is_none()
        },
    )?;

    key("@", cx).await?;
    key("up", cx).await?;
    key("s", cx).await?;
    check(
        view,
        cx,
        "narrowing the file list resets its highlight",
        |app, cx| app.highlighted_completion(cx).as_deref() == Some("src/report.ts"),
    )?;
    // Use the popup's hit targets from the captured frame before PNG encoding yields.
    super::wait_for_frame("completion-mentions", cx).await?;
    let save = super::save_current_frame(path, "completion-mentions", cx)?;
    let second = bounds("composer-mention-item-1")?.center();
    cx.update(|window, cx| window.simulate_mouse_move(second, cx))?;
    key("enter", cx).await?;
    save.await?;
    check(
        view,
        cx,
        "Enter takes the hovered file in newline mode",
        |app, cx| {
            app.composer.value(cx) == "检查 @src/calendar.ts @src/calendar.ts "
                && app.sessions[app.active].messages.len() == before
        },
    )?;

    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value(String::new(), window, cx)
        })
    })?;
    key("/", cx).await?;
    hit("composer-slash-item-2", cx).await?;
    check(
        view,
        cx,
        "click inserts the command it points at",
        |app, cx| app.composer.value(cx) == "/plan ",
    )?;
    key("@", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.simulate_preedit("候选", window, cx)
        })
    })?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "IME confirmation does not accept the open file popup",
        |app, cx| {
            !app.composer.is_composing(cx)
                && app.composer.value(cx) == "/plan @候选"
                && app.sessions[app.active].messages.len() == before
        },
    )?;

    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.settings.send_with_enter = submit;
            app.composer.set_submit_on_enter(submit, cx);
            app.composer.set_value(original, window, cx);
            if let Some(focus) = focus {
                window.focus(&focus, cx);
            } else {
                window.blur(cx);
            }
            cx.notify();
        })
    })?;
    Ok(())
}
