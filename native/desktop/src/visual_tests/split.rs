//! Drag the actual sidebar row and divider. No desktop events are injected.
use super::{
    frame,
    input::{check, check_thread_find, click, key},
};
use crate::{
    Workbench,
    layout::{BAND, GAP},
};
use gpui::{
    AsyncWindowContext, Bounds, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Point, Result, point, px,
};
use std::{cell::RefCell, collections::BTreeMap, io, path::Path, time::Duration};

thread_local! {
    static MORE: std::cell::Cell<Option<Bounds<Pixels>>>=const{std::cell::Cell::new(None)};
    static ROWS: RefCell<BTreeMap<usize,Bounds<Pixels>>> = const {RefCell::new(BTreeMap::new())};
}
pub(crate) fn record_more(rect: Bounds<Pixels>) {
    MORE.set(Some(rect));
}
pub(crate) fn record_row(index: usize, rect: Bounds<Pixels>) {
    ROWS.with_borrow_mut(|rows| rows.insert(index, rect));
}

pub(super) async fn drag(
    from: Point<Pixels>,
    to: Point<Pixels>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let executor = cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: from,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        cx.background_executor().clone()
    })?;
    for step in 1..=6 {
        executor.timer(Duration::from_millis(30)).await;
        let position = from + (to - from) * (step as f32 / 6.);
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
        })?;
    }
    executor.timer(Duration::from_millis(70)).await;
    cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position: to,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    })?;
    executor.timer(Duration::from_millis(120)).await;
    Ok(())
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    const OTHER: usize = 1;
    ROWS.with_borrow_mut(BTreeMap::clear);
    let (first, area) = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            app.composer.focus(window, cx);
            app.composer.set_value("分屏 A".into(), window, cx);
            app.composer.simulate_preedit("候选", window, cx);
            let size = window.viewport_size();
            (
                app.active,
                app.layout
                    .frame(size.width.as_f32(), size.height.as_f32(), None),
            )
        })
    })?;
    frame(path, "split-start", cx).await?;
    check(
        view,
        cx,
        "draft has unconfirmed IME text before switching",
        |app, cx| app.composer.is_composing(cx),
    )?;
    let origin = point(px(area.left), px(BAND + GAP));
    let start = ROWS
        .with_borrow(|rows| rows.get(&OTHER).map(|r| r.center()))
        .ok_or_else(|| io::Error::other("No sidebar row for drag"))?;
    let end = origin + point(px(area.content - 94.), px(area.height * 0.45));
    drag(start, end, cx).await?;
    check(
        view,
        cx,
        "sidebar drop splits and focuses a separate session",
        |app, cx| {
            app.active == OTHER
                && app.split.contains(first)
                && app.split.contains(OTHER)
                && !app.composer.is_composing(cx)
                && app.composer.value(cx).is_empty()
                && app.sessions[first].draft == "分屏 A"
        },
    )?;
    let left = |a: &Workbench| a.split.pane_box(first, area.content, area.height);
    let initial = cx
        .update(|window, cx| {
            view.update(cx, |app, cx| {
                app.composer.set_value("分屏 B".into(), window, cx);
                left(app)
            })
        })?
        .ok_or_else(|| io::Error::other("First pane not visible"))?;
    frame(path, "split", cx).await?;
    let bar = origin + point(initial.right() + px(GAP / 2.), initial.center().y);
    drag(bar, bar + point(px(32.), px(0.)), cx).await?;
    check(view, cx, "divider drag changes the two shares", |app, _| {
        left(app).is_some_and(|r| r.size.width > initial.size.width + px(20.))
    })?;
    click(origin + initial.center(), cx).await?;
    check(
        view,
        cx,
        "pane selection restores the correct draft",
        |app, cx| {
            app.active == first
                && app.composer.value(cx) == "分屏 A"
                && app.sessions[OTHER].draft == "分屏 B"
        },
    )?;
    frame(path, "split-focused", cx).await?;
    key("mod-2", cx).await?;
    check(
        view,
        cx,
        "the second numbered pane owns the second draft",
        |app, cx| app.active == OTHER && app.composer.value(cx) == "分屏 B",
    )?;
    key("mod-1", cx).await?;
    check(
        view,
        cx,
        "the first numbered pane restores the first draft",
        |app, cx| app.active == first && app.composer.value(cx) == "分屏 A",
    )?;
    key("mod-w", cx).await?;
    check(view, cx, "close pane keeps both sessions", |app, cx| {
        !app.split.is_split()
            && app.active == OTHER
            && app.composer.value(cx) == "分屏 B"
            && !app.sessions[first].archived
    })?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.composer.set_value(String::new(), window, cx);
            app.open_session(first, window, cx);
            app.composer.set_value(String::new(), window, cx);
        })
    })?;
    frame(path, "split-closed", cx).await?;
    menu(path, first, OTHER, view, cx).await?;
    println!(
        "Dragged a sidebar session, resized two panes, switched drafts, closed a pane and used both menus."
    );
    Ok(())
}

async fn menu(
    path: &Path,
    first: usize,
    other: usize,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::actions::Overlay;
    let row = ROWS.with_borrow(|rows| rows[&other].center());
    let unread = cx.update(|_, cx| view.read(cx).sessions[other].unread)?;
    super::input::mouse(row, MouseButton::Right, cx).await?;
    check(
        view,
        cx,
        "right click opens the row menu",
        |app, _| matches!(app.overlay,Some(Overlay::Session(id,_)) if id==other),
    )?;
    frame(path, "row-menu", cx).await?;
    key("u", cx).await?;
    check(
        view,
        cx,
        "the menu acts on the clicked row without switching sessions",
        |app, _| {
            app.sessions[other].unread != unread && app.active == first && app.overlay.is_none()
        },
    )?;
    let more = MORE
        .get()
        .ok_or_else(|| io::Error::other("Missing title menu"))?;
    click(more.center(), cx).await?;
    check(
        view,
        cx,
        "click opens the header menu",
        |app, _| matches!(app.overlay,Some(Overlay::SessionMore(id,_)) if id==first),
    )?;
    frame(path, "title-menu", cx).await?;
    key("r", cx).await?;
    check(view, cx, "rename opens the inline field", |a, _| {
        a.overlay == Some(Overlay::Rename(first, true))
    })?;
    key("u", cx).await?;
    key("i", cx).await?;
    frame(path, "title-input", cx).await?;
    key("enter", cx).await?;
    check(view, cx, "renaming commits the selected title", |a, _| {
        a.sessions[first].title == "ui" && a.overlay.is_none()
    })?;
    super::input::mouse(row, MouseButton::Right, cx).await?;
    key("r", cx).await?;
    check(view, cx, "rename opens the sidebar field", |a, _| {
        a.overlay == Some(Overlay::Rename(other, false))
    })?;
    key("x", cx).await?;
    key("escape", cx).await?;
    check(view, cx, "escape discards a title edit", |a, _| {
        a.sessions[other].title != "x" && a.overlay.is_none()
    })?;
    super::input::mouse(row, MouseButton::Right, cx).await?;
    for binding in ["home", "down", "down", "down", "down", "right", "end"] {
        key(binding, cx).await?;
    }
    frame(path, "split-menu", cx).await?;
    key("enter", cx).await?;
    let size = cx.update(|window, _| window.viewport_size())?;
    check(
        view,
        cx,
        "keyboard split places the row below the current session",
        |app, _| {
            let area = app
                .layout
                .geometry(size.width.as_f32(), size.height.as_f32(), app.pane);
            let pane = |id| app.split.pane_box(id, area.content, area.height);
            app.active == other
                && app.overlay.is_none()
                && pane(first).zip(pane(other)).is_some_and(|(top, bottom)| {
                    top.left() == bottom.left() && top.bottom() < bottom.top()
                })
        },
    )?;
    frame(path, "split-stack", cx).await?;
    key("mod-f", cx).await?;
    check_thread_find(view, cx, other, "find in the focused lower pane")?;
    // Both languages of the daylight-saving example mention the 23-hour day.
    key("2", cx).await?;
    key("3", cx).await?;
    check(
        view,
        cx,
        "only the lower pane highlights the matching reply",
        |app, _| {
            app.thread.find.outline_hits(other, 1..2) == Some((1, true))
                && app
                    .thread
                    .find
                    .outline_hits(first, 0..app.sessions[first].messages.len())
                    .is_none()
        },
    )?;
    frame(path, "split-find", cx).await?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape closes Find and preserves the split",
        |app, _| {
            app.active == other
                && app.split.is_split()
                && !app.is_thread_find_open()
                && app.overlay.is_none()
        },
    )?;
    key("mod-w", cx).await?;
    check(
        view,
        cx,
        "closing the lower pane returns to the upper session",
        |app, _| !app.split.is_split() && app.active == first,
    )?;
    cx.update(|_, cx| {
        view.update(cx, |a, cx| {
            let session = &mut a.sessions[first];
            if let Some(title) = session.generated_title.take() {
                session.title = title;
            }
            a.sessions[other].unread = unread;
            cx.notify();
        })
    })?;
    Ok(())
}
