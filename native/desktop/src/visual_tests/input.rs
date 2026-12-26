//! Route keys through GPUI's window dispatcher. A screenshot on its own
//! would not detect an Enter that sent a still-composing message.
use super::frame;
use crate::{Message, Page, Workbench, actions::Overlay, search::Mode};
use gpui::{App, AsyncWindowContext, Entity, Keystroke, Result};
use std::{io, path::Path, time::Duration};

pub(super) async fn key(binding: &str, cx: &mut AsyncWindowContext) -> Result<()> {
    let os = cx.update(|_, cx| cx.platform_info().os)?;
    let stroke = Keystroke::parse_with_os(&binding.replace("mod-", "secondary-"), os)?;
    let executor = cx.update(|window, cx| {
        // dispatch_keystroke synthesizes a newline or tab. The Windows
        // adapter strips control characters before the key-down handler.
        if cfg!(windows) && matches!(stroke.key.as_str(), "enter" | "tab") {
            window.dispatch_event(
                gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke: Keystroke {
                        key_char: None,
                        ..stroke.clone()
                    },
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        } else {
            window.dispatch_keystroke(stroke.clone(), cx);
        }
        cx.background_executor().clone()
    })?;
    // Focusable GPUI buttons activate on release.
    executor.timer(Duration::from_millis(12)).await;
    cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke: stroke }),
            cx,
        );
    })?;
    executor.timer(Duration::from_millis(43)).await;
    Ok(())
}

pub(super) async fn click(
    position: gpui::Point<gpui::Pixels>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    mouse(position, gpui::MouseButton::Left, cx).await
}

pub(super) async fn mouse(
    position: gpui::Point<gpui::Pixels>,
    button: gpui::MouseButton,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    let executor = cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        cx.background_executor().clone()
    })?;
    executor.timer(Duration::from_millis(70)).await;
    Ok(())
}

pub(super) fn check(
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    label: &str,
    test: impl FnOnce(&Workbench, &App) -> bool,
) -> Result<()> {
    if !cx.update(|_, cx| test(view.read(cx), cx))? {
        return Err(io::Error::other(format!("UI assertion failed: {label}")).into());
    }
    Ok(())
}

pub(super) fn check_thread_find(
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    expected: usize,
    label: &str,
) -> Result<()> {
    let bar = super::controls::bounds("thread-inpage-find-bar")?;
    let focused = cx.update(|window, cx| {
        view.update(cx, |app, cx| app.thread_find_input_focused(window, cx))
    })?;
    check(view, cx, label, |app, _| {
        let viewport = app.sessions[expected].list.viewport_bounds();
        app.active == expected
            && app.overlay.is_none()
            && app.thread.find.is_open_for(expected)
            && focused
            && bar.top() >= viewport.top()
            && bar.bottom() <= viewport.bottom()
            && bar.left() >= gpui::px(0.)
            && bar.size.height == gpui::px(36.)
    })
}

pub(super) async fn terminal(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let before = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value("草稿".to_owned(), window, cx);
            app.sessions[app.active].messages.len()
        })
    })?;
    let bounds = super::TERMINAL
        .get()
        .ok_or_else(|| io::Error::other("Terminal did not paint output"))?;
    let from = bounds.origin + gpui::point(gpui::px(18.), gpui::px(23.));
    super::split::drag(
        from,
        gpui::point(bounds.right() - gpui::px(15.), from.y),
        cx,
    )
    .await?;
    frame(path, "terminal-selection", cx).await?;
    key("mod-l", cx).await?;
    let draft = cx.update(|_, cx| view.read(cx).composer.value(cx))?;
    check(
        view,
        cx,
        "terminal selection appends a fenced block without sending",
        |a, _| {
            draft.starts_with("草稿\n\n```\n")
                && draft.ends_with("\n```\n")
                && draft.len() > 22
                && a.sessions[a.active].messages.len() == before
        },
    )?;
    key("mod-l", cx).await?;
    check(
        view,
        cx,
        "terminal selection is consumed once",
        |app, cx| app.composer.value(cx) == draft,
    )?;
    frame(path, "terminal-draft", cx).await?;
    super::TERMINAL_ACTION.set(None);
    let bounds = super::TERMINAL
        .get()
        .ok_or_else(|| io::Error::other("Missing terminal output"))?;
    let from = bounds.origin + gpui::point(gpui::px(18.), gpui::px(23.));
    super::split::drag(
        from,
        gpui::point(bounds.right() - gpui::px(15.), from.y),
        cx,
    )
    .await?;
    let action = super::TERMINAL_ACTION.get().ok_or_else(|| {
        io::Error::other("The Ask button did not appear after a terminal selection")
    })?;
    if !bounds.contains(&action.center()) {
        return Err(
            io::Error::other(format!("Terminal action {action:?} escaped {bounds:?}")).into(),
        );
    }
    click(action.center(), cx).await?;
    check(
        view,
        cx,
        "the terminal Ask button adds the selection without sending",
        |app, cx| {
            let text = app.composer.value(cx);
            text.starts_with(&draft)
                && text.len() > draft.len()
                && app.sessions[app.active].messages.len() == before
        },
    )?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value(String::new(), window, cx);
        })
    })?;
    Ok(())
}

async fn history(path: &Path, view: &Entity<Workbench>, cx: &mut AsyncWindowContext) -> Result<()> {
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            for page in [Page::Overview, Page::Usage, Page::Chat] {
                app.navigate(page, window, cx);
            }
        })
    })?;
    key(
        if cfg!(target_os = "macos") {
            "mod-y"
        } else {
            "mod-h"
        },
        cx,
    )
    .await?;
    check(view, cx, "history opens", |a, _| {
        a.overlay == Some(Overlay::History)
    })?;
    frame(path, "history-dialog", cx).await?;
    for ch in ["z", "x", "q"] {
        key(ch, cx).await?;
    }
    check(view, cx, "history filters by title", |a, cx| {
        a.query.read(cx).value() == "zxq" && a.history_rows("zxq").is_empty()
    })?;
    frame(path, "history-filter", cx).await?;
    for binding in ["mod-a", "backspace", "down", "down", "down", "enter"] {
        key(binding, cx).await?;
    }
    check(
        view,
        cx,
        "history jumps over intervening entries",
        |a, _| a.overlay.is_none() && a.page == Page::Overview && a.can_forward(),
    )?;
    let forward = if cfg!(target_os = "macos") {
        "mod-]"
    } else {
        "alt-right"
    };
    key(forward, cx).await?;
    check(view, cx, "forward visits intermediate page", |a, _| {
        a.page == Page::Usage
    })?;
    key(forward, cx).await?;
    check(view, cx, "forward restores chat", |a, _| {
        a.page == Page::Chat && !a.can_forward()
    })?;
    if !cfg!(target_os = "macos")
        && cx.update(|window, _| window.viewport_size().width.as_f32() >= 1060.)?
    {
        mouse(
            gpui::point(gpui::px(53.), gpui::px(20.)),
            gpui::MouseButton::Right,
            cx,
        )
        .await?;
        check(
            view,
            cx,
            "right click on back opens the history menu",
            |a, _| matches!(a.overlay, Some(Overlay::HistoryMenu(true, _))),
        )?;
        frame(path, "history-menu", cx).await?;
        key("end", cx).await?;
        key("enter", cx).await?;
        check(view, cx, "the last item opens all history", |a, _| {
            a.overlay == Some(Overlay::History)
        })?;
        key("escape", cx).await?;
        use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
        let position = gpui::point(gpui::px(53.), gpui::px(20.));
        let executor = cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            cx.background_executor().clone()
        })?;
        executor.timer(Duration::from_millis(530)).await;
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })?;
        check(
            view,
            cx,
            "holding Back opens its menu without moving",
            |app, _| {
                app.page == Page::Chat && matches!(app.overlay, Some(Overlay::HistoryMenu(true, _)))
            },
        )?;
        key("escape", cx).await?;
        click(position, cx).await?;
        executor.timer(Duration::from_millis(480)).await;
        check(view, cx, "a short click only takes one step", |app, _| {
            app.page == Page::Usage && app.overlay.is_none()
        })?;
        key(forward, cx).await?;
        check(
            view,
            cx,
            "forward restores the active session after a click",
            |app, _| app.page == Page::Chat,
        )?;
    }
    Ok(())
}

pub(super) async fn welcome(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    for (name, keys) in [
        ("choice", &["enter"][..]),
        ("sign-in", &["1", "enter"][..]),
        ("agents", &["escape", "2", "enter"][..]),
        ("welcome-complete", &["enter"][..]),
    ] {
        for binding in keys {
            key(binding, cx).await?;
        }
        frame(path, name, cx).await?;
    }
    check(view, cx, "onboarding keyboard traversal", |a, _| {
        a.onboarding.is_none() && a.page == Page::Chat
    })?;
    println!("Onboarding completed in the isolated window without sign-in.");
    Ok(())
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    check(view, cx, "settings opened", |a, _| {
        a.overlay == Some(Overlay::Settings)
    })?;
    key("escape", cx).await?;
    check(view, cx, "settings closed", |a, _| a.overlay.is_none())?;
    history(path, view, cx).await?;
    let active_session = cx.update(|_, cx| {
        let app = view.read(cx);
        (!app.sessions[app.active].messages.is_empty()).then_some(app.active)
    })?;
    if let Some(active) = active_session {
        key("mod-f", cx).await?;
        check_thread_find(view, cx, active, "in-thread search")?;
        frame(path, "find", cx).await?;
        key("mod-shift-j", cx).await?;
        check(view, cx, "jump to message", |a, _| {
            a.overlay == Some(Overlay::Find(Mode::Outline))
        })?;
        frame(path, "outline", cx).await?;
        key("escape", cx).await?;
    }
    key("mod-k", cx).await?;
    check(view, cx, "global search", |a, _| {
        a.overlay == Some(Overlay::Find(Mode::Global))
    })?;
    frame(path, "search", cx).await?;
    check(
        view,
        cx,
        "templates stay out of empty workspace results",
        |a, _| a.demo || a.workflow_search_count() == 0,
    )?;
    key("escape", cx).await?;
    key("mod-/", cx).await?;
    check(view, cx, "shortcuts", |a, _| {
        a.overlay == Some(Overlay::Shortcuts)
    })?;
    frame(path, "shortcuts", cx).await?;
    key("escape", cx).await?;
    key("mod-shift-n", cx).await?;
    check(view, cx, "new session", |a, _| {
        a.overlay.is_none() && a.page == Page::Chat && a.sessions[a.active].messages.is_empty()
    })?;
    frame(path, "empty", cx).await?;
    super::views::menus(path, view, cx).await?;
    key("mod-b", cx).await?;
    check(view, cx, "toggle sidebar", |a, _| {
        if a.layout.narrow {
            a.layout.drawer
        } else {
            a.layout.collapsed
        }
    })?;
    frame(path, "sidebar", cx).await?;
    if cx.update(|_, cx| !view.read(cx).layout.narrow)? {
        hover_peek(path, view, cx).await?;
    }
    key("mod-b", cx).await?;
    key("mod-=", cx).await?;
    check(view, cx, "zoom", |a, _| {
        a.settings.zoom_pct == 110 && a.theme.ui > 13.
    })?;
    key("mod-0", cx).await?;
    check(view, cx, "zoom reset", |a, _| {
        a.settings.zoom_pct == 100 && a.theme.ui == 13.
    })?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.focus(window, cx);
            a.composer.simulate_preedit("你好", window, cx);
        })
    })?;
    check(view, cx, "composition started", |a, cx| {
        a.composer.is_composing(cx)
    })?;
    frame(path, "preedit", cx).await?;
    key("enter", cx).await?;
    check(view, cx, "first Enter only confirms preedit", |a, cx| {
        !a.composer.is_composing(cx)
            && a.composer.value(cx) == "你好"
            && a.sessions[a.active].messages.is_empty()
    })?;
    key("shift-enter", cx).await?;
    check(view, cx, "Shift+Enter creates a newline", |a, cx| {
        a.composer.value(cx) == "你好\n" && a.sessions[a.active].messages.is_empty()
    })?;
    cx.update(|_, cx| {
        view.update(cx, |a, cx| {
            a.settings.send_with_enter = false;
            a.composer.set_submit_on_enter(false, cx);
        })
    })?;
    key("enter", cx).await?;
    check(view, cx, "plain Enter in modifier-submit mode", |a, cx| {
        a.composer.value(cx) == "你好\n\n" && a.sessions[a.active].messages.is_empty()
    })?;
    key("mod-enter", cx).await?;
    check(view, cx, "modifier sends exactly one prompt", |a, cx| {
        matches!(a.sessions[a.active].messages.first(),Some(Message::User(s)) if s=="你好")
            && a.composer.value(cx).is_empty()
    })?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.settings.send_with_enter = true;
            a.composer.set_submit_on_enter(true, cx);
            a.composer.set_value("下一条消息".to_owned(), window, cx);
        })
    })?;
    key("enter", cx).await?;
    check(view, cx, "queue during streaming", |a, _| {
        a.sessions[a.active]
            .queue
            .items
            .first()
            .is_some_and(|q| q.text == "下一条消息")
    })?;
    // Do not let PNG compression outlast the local reply. Escape must reach
    // the first turn while the second prompt is still in the queue.
    let queued = super::save_current_frame(path, "queued", cx)?;
    key("escape", cx).await?;
    queued.await?;
    check(view, cx, "cancellation pauses the queue", |a, _| {
        let s = &a.sessions[a.active];
        !s.running && s.queue.paused
    })?;
    let before = cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            let entry = a.sessions[a.active].queue.items[0].entry.clone();
            a.composer.set_value("草稿".to_owned(), window, cx);
            a.remove_queued(&entry, true, window, cx);
            a.active
        })
    })?;
    key("mod-shift-n", cx).await?;
    check(view, cx, "draft isolation", |a, cx| {
        a.active != before && a.composer.value(cx).is_empty()
    })?;
    let recovered = returned_during_composition(view, cx).await?;
    key(
        if cfg!(target_os = "macos") {
            "mod-["
        } else {
            "alt-left"
        },
        cx,
    )
    .await?;
    check(view, cx, "edited queue item and draft restored", |a, cx| {
        a.active == before && a.composer.value(cx) == "下一条消息\n草稿"
    })?;
    // Reopen the other draft while the search field owns focus. Type through
    // the window dispatcher so a caret reset to the first line is observable.
    key("mod-k", cx).await?;
    check(view, cx, "search before restoring a draft", |a, _| {
        a.overlay == Some(Overlay::Find(Mode::Global))
    })?;
    cx.update(|window, cx| view.update(cx, |a, cx| a.open_session(recovered, window, cx)))?;
    key("x", cx).await?;
    check(view, cx, "reopened draft appends at the end", |a, cx| {
        a.active == recovered && a.composer.value(cx) == "返还的消息\n第二行🦊x"
    })?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.set_value(String::new(), window, cx);
            a.open_session(before, window, cx);
        })
    })?;
    frame(path, "draft", cx).await?;
    stash(path, view, cx).await?;
    println!(
        "Window shortcuts, simulated Chinese preedit, both send preferences, cancellation and queued drafts passed."
    );
    Ok(())
}

async fn returned_during_composition(
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<usize> {
    let id = cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.set_value("已确认".into(), window, cx);
            a.composer.simulate_preedit("候选", window, cx);
            // A delayed Unqueue acknowledgement can race the next keystroke.
            a.return_draft(a.active, "返还的消息\n第二行🦊".into(), window, cx);
            a.active
        })
    })?;
    check(
        view,
        cx,
        "returned message leaves preedit intact",
        |a, cx| {
            a.composer.is_composing(cx)
                && a.composer.value(cx) == "已确认"
                && a.sessions[id].stash.state() == (1, false)
        },
    )?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "Enter only commits preedit after unqueue",
        |a, cx| {
            !a.composer.is_composing(cx)
                && a.composer.value(cx) == "已确认候选"
                && a.sessions[id].messages.is_empty()
        },
    )?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.set_value(String::new(), window, cx);
            a.restore_stash(0, window, cx);
        })
    })?;
    check(view, cx, "returned message can be restored", |a, cx| {
        a.composer.value(cx) == "返还的消息\n第二行🦊" && a.sessions[id].stash.state() == (0, false)
    })?;
    Ok(id)
}

// A capture window can also receive physical pointer events. Count only
// continuous time at the test point, without moving the OS cursor.
pub(super) async fn hover_at(
    x: f32,
    y: f32,
    duration: Duration,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use gpui::{point, px};
    use std::time::Instant;

    let target = point(px(x), px(y));
    let executor = cx.update(|window, cx| {
        window.simulate_mouse_move(target, cx);
        cx.background_executor().clone()
    })?;
    let start = Instant::now();
    let mut held_since = start;
    loop {
        let left = duration.saturating_sub(held_since.elapsed());
        executor.timer(left.min(Duration::from_millis(32))).await;
        if cx.update(|window, _| window.mouse_position() == target)? {
            if held_since.elapsed() >= duration {
                return Ok(());
            }
        } else {
            if start.elapsed() >= duration + Duration::from_secs(2) {
                return Err(io::Error::other("Pointer moved during sidebar hover check").into());
            }
            println!("Pointer moved during capture. Restarting the sidebar hover interval.");
            cx.update(|window, cx| window.simulate_mouse_move(target, cx))?;
            held_since = Instant::now();
        }
    }
}

async fn hover_peek(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let x = if cfg!(target_os = "macos") { 106. } else { 22. };
    hover_at(x, 20., Duration::from_millis(225), cx).await?;
    check(
        view,
        cx,
        "hovering the collapsed sidebar toggle opens a peek",
        |app, _| app.sidebar.peek.visible() && app.layout.collapsed,
    )?;
    // The panel must stay open beyond the leave delay and the fade.
    let after_close = Duration::from_millis(580);
    hover_at(100., 180., after_close, cx).await?;
    check(
        view,
        cx,
        "moving into the sidebar holds the peek",
        |app, _| app.sidebar.peek.visible() && app.layout.collapsed,
    )?;
    let save = super::save_current_frame(path, "sidebar-peek", cx)?;
    hover_at(590., 500., after_close, cx).await?;
    check(
        view,
        cx,
        "leaving the peek keeps the sidebar collapsed",
        |app, _| !app.sidebar.peek.visible() && app.layout.collapsed,
    )?;
    save.await?;
    cx.update(|_, cx| view.update(cx, |app, _| app.settings.hover_open_sidebar = false))?;
    hover_at(x, 20., Duration::from_millis(190), cx).await?;
    check(
        view,
        cx,
        "disabled hover does not open the sidebar",
        |app, _| !app.sidebar.peek.visible(),
    )?;
    cx.update(|window, cx| {
        window.simulate_mouse_move(gpui::point(gpui::px(590.), gpui::px(500.)), cx);
        view.update(cx, |app, _| app.settings.hover_open_sidebar = true)
    })?;
    Ok(())
}

async fn stash(path: &Path, view: &Entity<Workbench>, cx: &mut AsyncWindowContext) -> Result<()> {
    key("alt-shift-s", cx).await?;
    check(view, cx, "stash does not send", |app, cx| {
        app.composer.value(cx).is_empty()
            && app.sessions[app.active].stash.state() == (1, false)
            && !app.sessions[app.active].running
    })?;
    key("alt-shift-s", cx).await?;
    check(view, cx, "empty editor toggles the stash", |a, _| {
        a.sessions[a.active].stash.state() == (1, true)
    })?;
    frame(path, "stash", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.set_value("当前内容".into(), window, cx);
            a.restore_stash(0, window, cx);
        })
    })?;
    check(
        view,
        cx,
        "swapping a stashed prompt preserves the current text",
        |a, cx| {
            a.composer.value(cx) == "下一条消息\n草稿"
                && a.sessions[a.active].stash.state() == (1, false)
        },
    )?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.remove_stashed(Some(0), cx);
            a.undo_remove_stash(cx);
            a.composer.set_value(String::new(), window, cx);
            a.restore_stash(0, window, cx);
        })
    })?;
    check(
        view,
        cx,
        "undo returns the correct stashed draft",
        |a, cx| a.composer.value(cx) == "当前内容",
    )?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.new_session(Some("draft-test".into()), window, cx);
            a.settings.restore_cancelled_prompt = true;
            a.composer.set_value("interrupt".into(), window, cx);
        })
    })?;
    key("enter", cx).await?;
    check(view, cx, "typed prompt starts a local turn", |app, cx| {
        app.sessions[app.active].running && app.composer.value(cx).is_empty()
    })?;
    key("escape", cx).await?;
    check(view, cx, "Escape stops the local turn", |app, _| {
        !app.sessions[app.active].running
    })?;
    check(view, cx, "cancel restores the sent prompt", |a, cx| {
        a.composer.value(cx) == "interrupt" && !a.sessions[a.active].running
    })?;
    key("enter", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| a.composer.set_value("keep".into(), window, cx))
    })?;
    key("escape", cx).await?;
    check(view, cx, "cancel cannot replace the new draft", |a, cx| {
        a.composer.value(cx) == "keep"
            && a.sessions[a.active].stash.state() == (1, false)
            && !a.sessions[a.active].running
    })?;
    frame(path, "cancel-stash", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.settings.restore_cancelled_prompt = false;
            a.new_session(Some("workflow-test".into()), window, cx);
            a.select_workflow_mode(cx);
        })
    })?;
    frame(path, "workflow-start", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |a, cx| {
            a.composer.set_value("Native workflow".into(), window, cx);
            a.composer.focus(window, cx);
        })
    })?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "workflow launch opens a new draft without sending to chat",
        |a, _| {
            a.page == Page::Marketplace
                && a.catalog.active_wf_id.starts_with("draft-")
                && a.catalog
                    .workflows
                    .last()
                    .is_some_and(|wf| wf.name_en == "Native workflow")
                && a.sessions[a.active].messages.is_empty()
        },
    )?;
    key(
        if cfg!(target_os = "macos") {
            "mod-["
        } else {
            "alt-left"
        },
        cx,
    )
    .await?;
    check(
        view,
        cx,
        "workflow navigation preserves the draft",
        |a, cx| a.page == Page::Chat && a.composer.value(cx) == "Native workflow",
    )?;
    frame(path, "workflow-launch", cx).await?;
    Ok(())
}
