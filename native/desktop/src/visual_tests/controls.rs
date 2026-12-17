//! Exercise controls through the currently painted window, including changes
//! that wouldn't be caught by checking the original screenshot alone.
use super::{
    frame,
    input::{check, click, key},
};
use crate::{Message, Pane, Workbench};
use gpui::{AsyncWindowContext, Bounds, Entity, EntityInputHandler, Focusable, Pixels, Result};
use std::{cell::RefCell, collections::BTreeMap, io, path::Path};

thread_local! {
    static TARGETS: RefCell<BTreeMap<String, Bounds<Pixels>>> = const {RefCell::new(BTreeMap::new())};
}

pub(crate) fn clear_targets() {
    TARGETS.with_borrow_mut(BTreeMap::clear);
}

pub(crate) fn record_target(id: &str, rect: Bounds<Pixels>) {
    TARGETS.with_borrow_mut(|map| map.insert(id.to_owned(), rect));
}

pub(super) fn bounds(id: &str) -> Result<Bounds<Pixels>> {
    TARGETS
        .with_borrow(|map| map.get(id).copied())
        .ok_or_else(|| io::Error::other(format!("Control not rendered: {id}")).into())
}

pub(super) async fn hit(id: &str, cx: &mut AsyncWindowContext) -> Result<()> {
    click(bounds(id)?.center(), cx).await
}

pub(super) async fn commit_diff(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    hit("git-tab-commits", cx).await?;
    hit("commit-file-0-0", cx).await?;
    check(view, cx, "commit diff initial state", |app, _| {
        app.git_commit_diff_state() == Some((false, false))
    })?;
    hit("commit-diff-0-0-ctx-0", cx).await?;
    check(view, cx, "commit expands hidden context", |app, _| {
        app.git_commit_diff_state() == Some((true, false))
    })?;
    frame(dir, "commit-context", cx).await?;
    hit("commit-diff-0-0-hunk-0", cx).await?;
    check(view, cx, "folding preserves revealed lines", |app, _| {
        app.git_commit_diff_state() == Some((true, true))
    })?;
    frame(dir, "commit-folded", cx).await?;
    hit("commit-diff-0-0-hunk-0", cx).await?;
    hit("git-tab-changes", cx).await?;
    Ok(())
}

pub(super) async fn review(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    key("j", cx).await?;
    key("i", cx).await?;
    check(
        view,
        cx,
        "review navigation and context drawer",
        |app, _| app.overview_selection() == (1, true, 0),
    )?;
    frame(dir, "review-drawer", cx).await?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape closes context without answering",
        |app, _| {
            app.overview_selection() == (1, false, 0)
                && app.sessions[0]
                    .messages
                    .iter()
                    .filter(|m| m.pending())
                    .count()
                    == 3
        },
    )?;
    key("k", cx).await?;
    hit("batch-first", cx).await?;
    check(view, cx, "marking a row for batch action", |app, _| {
        app.overview_selection() == (0, false, 1)
    })?;
    frame(dir, "review-batch", cx).await?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "clearing the batch preserves requests",
        |app, _| {
            app.overview_selection() == (0, false, 0)
                && app.sessions[0]
                    .messages
                    .iter()
                    .filter(|m| m.pending())
                    .count()
                    == 3
        },
    )?;
    hit("batch-first", cx).await?;
    key("mod-enter", cx).await?;
    check(
        view,
        cx,
        "only the selected request was approved",
        |app, _| {
            matches!(
                app.sessions[0].messages.get(3),
                Some(Message::Permission {
                    approved: Some(true),
                    ..
                })
            ) && app.sessions[0]
                .messages
                .iter()
                .filter(|m| m.pending())
                .count()
                == 2
        },
    )?;
    Ok(())
}

pub(super) async fn shortcuts(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let saved = cx.update(|_, cx| view.read(cx).settings.shortcuts.bindings[0].clone())?;
    hit("newSession", cx).await?;
    check(view, cx, "keyboard recorder gained focus", |app, _| {
        app.settings.shortcuts.recording.is_some()
    })?;
    key("mod-p", cx).await?;
    check(
        view,
        cx,
        "file picker conflict cannot replace a shortcut",
        |app, _| {
            app.settings.shortcuts.bindings[0] == saved
                && app
                    .settings
                    .shortcuts
                    .recording_conflicts_with("filesSearch")
        },
    )?;
    frame(dir, "shortcut-conflict", cx).await?;
    check(view, cx, "shortcut conflict remains visible", |app, _| {
        app.settings
            .shortcuts
            .recording_conflicts_with("filesSearch")
    })?;
    key("alt-shift-z", cx).await?;
    check(view, cx, "custom binding accepted", |app, _| {
        app.settings.shortcuts.bindings[0] == "Alt+Shift+Z"
            && app.settings.shortcuts.recording.is_none()
    })?;
    hit("newSession", cx).await?;
    key("mod-n", cx).await?;
    check(view, cx, "default binding restored", |app, _| {
        app.settings.shortcuts.bindings[0] == saved && app.settings.shortcuts.recording.is_none()
    })?;
    Ok(())
}

pub(super) async fn edit(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    const SOURCE: usize = 1;
    let original = cx
        .update(|window, cx| {
            view.update(cx, |app, cx| {
                app.open_session(SOURCE, window, cx);
                app.show_pane(None, cx);
                app.composer.set_value("保留草稿".to_owned(), window, cx);
                match app.sessions[SOURCE].messages.first() {
                    Some(Message::User(text)) => Some(text.clone()),
                    _ => None,
                }
            })
        })?
        .ok_or_else(|| io::Error::other("Expected a sample with an initial prompt"))?;
    for send in [false, true] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.begin_message_edit(SOURCE, 0, original.clone().into(), window, cx)
            })
        })?;
        frame(dir, if send { "edit-again" } else { "edit-prompt" }, cx).await?;
        let editor = cx
            .update(|window, cx| {
                view.read(cx)
                    .message_edit_input(SOURCE)
                    .filter(|input| input.read(cx).focus_handle(cx).is_focused(window))
            })?
            .ok_or_else(|| io::Error::other("Expected focus in the message editor"))?;
        if !send {
            key("x", cx).await?;
            key("escape", cx).await?;
            check(
                view,
                cx,
                "cancel preserves the session and composer",
                |app, cx| {
                    app.active == SOURCE
                        && app.message_edit_input(SOURCE).is_none()
                        && app.composer.value(cx) == "保留草稿"
                },
            )?;
            continue;
        }
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                EntityInputHandler::replace_and_mark_text_in_range(
                    state,
                    None,
                    "你好",
                    Some(2..2),
                    window,
                    cx,
                );
            })
        })?;
        key("enter", cx).await?;
        check(
            view,
            cx,
            "editor preedit commits before sending",
            |app, cx| {
                app.active == SOURCE
                    && app.message_edit_input(SOURCE).is_some()
                    && !editor.read(cx).is_composing()
            },
        )?;
        key("mod-enter", cx).await?;
        check(
            view,
            cx,
            "edited prompt forks without losing the original or its draft",
            |app, _| {
                app.active != SOURCE
                    && app.sessions[SOURCE].draft == "保留草稿"
                    && matches!(&app.sessions[SOURCE].messages[0],Message::User(text) if text == &original)
                    && matches!(app.sessions[app.active].messages.first(),Some(Message::User(text)) if text==&format!("{original}你好"))
                    && app.pane != Some(Pane::Terminal)
            },
        )?;
        frame(dir, "edit-sent", cx).await?;
    }
    Ok(())
}
