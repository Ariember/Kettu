//! Exercise the isolated host's side conversation from the actual textarea.
use super::{
    controls::{bounds, hit},
    frame,
    host::wait_for,
    input::{check, key},
};
use crate::{
    Pane, Workbench,
    sidechat::{Route, Status},
};
use gpui::{AsyncWindowContext, Entity, EntityInputHandler, Result};
use std::path::Path;

pub(super) async fn exercise(
    path: &Path,
    id: usize,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let prior = cx.update(|_, cx| view.read(cx).sessions[id].messages.clone())?;
    wait_for("an isolated side chat route", view, cx, |app| {
        app.sessions[id].side_chat.chat.route != Route::None
    })
    .await?;
    key("mod-j", cx).await?;
    frame(path, "sidechat", cx).await?;
    bounds("side-input")?;
    let input =
        cx.update(|window, cx| view.update(cx, |app, cx| app.ensure_side_session(id, window, cx)))?;
    cx.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.replace_and_mark_text_in_range(None, "你好", Some(2..2), window, cx);
        })
    })?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "confirming side preedit sends neither prompt",
        |app, cx| {
            let side = &app.sessions[id].side_chat;
            app.pane == Some(Pane::SideChat)
                && !input.read(cx).is_composing()
                && input.read(cx).value().as_ref() == "你好"
                && !side.pending()
                && side.chat.entries.is_empty()
                && app.composer.value(cx).is_empty()
        },
    )?;
    key("shift-enter", cx).await?;
    check(view, cx, "multiline side question", |_, cx| {
        input.read(cx).value().as_ref() == "你好\n"
    })?;

    let first = "Which files changed?";
    cx.update(|window, cx| input.update(cx, |state, cx| state.set_value(first, window, cx)))?;
    key("enter", cx).await?;
    wait_for("first side answer", view, cx, |app| {
        let side = &app.sessions[id].side_chat;
        !side.pending()
            && side.chat.entries.len() == 1
            && side.chat.entries[0].status != Status::Answering
    })
    .await?;
    check(
        view,
        cx,
        "the host answered only in the side conversation",
        |app, cx| {
            let s = &app.sessions[id];
            let entry = &s.side_chat.chat.entries[0];
            entry.question == first
                && entry.status == Status::Answered
                && entry.answer.trim() == "Side answer: Which files changed?"
                && entry.elapsed_ms.is_some()
                && entry.quote.is_none()
                && s.messages == prior
                && input.read(cx).value().is_empty()
                && app.composer.value(cx).is_empty()
        },
    )?;
    frame(path, "side-answer", cx).await?;
    bounds("side-entry-0")?;
    hit("side-quote", cx).await?;
    bounds("side-unquote")?;
    cx.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("What next?", window, cx))
    })?;
    frame(path, "side-quote", cx).await?;
    hit("side-send", cx).await?;
    wait_for("quoted side question", view, cx, |app| {
        let side = &app.sessions[id].side_chat;
        !side.pending()
            && side.chat.entries.len() == 2
            && side.chat.entries[1].status != Status::Answering
    })
    .await?;
    let draft = "保留侧聊草稿";
    check(
        view,
        cx,
        "side question includes the selected response",
        |app, cx| {
            let row = &app.sessions[id].side_chat.chat.entries[1];
            row.status == Status::Answered
                && row
                    .quote
                    .as_ref()
                    .is_some_and(|q| q.contains("Checked 40 places"))
                && row.answer.trim() == "Side answer: What next?"
                && input.read(cx).value().is_empty()
        },
    )?;
    cx.update(|window, cx| input.update(cx, |state, cx| state.set_value(draft, window, cx)))?;
    hit("side-clear", cx).await?;
    wait_for("clear preserves the side draft", view, cx, |app| {
        let side = &app.sessions[id].side_chat;
        side.can_undo && !side.pending() && side.chat.entries.is_empty()
    })
    .await?;
    frame(path, "side-cleared", cx).await?;
    hit("side-undo", cx).await?;
    wait_for("restore both real answers", view, cx, |app| {
        let side = &app.sessions[id].side_chat;
        !side.can_undo && !side.pending() && side.chat.entries.len() == 2
    })
    .await?;
    check(
        view,
        cx,
        "the side and main drafts remain separate after undo",
        |app, cx| {
            let s = &app.sessions[id];
            s.messages == prior
                && !s.running
                && input.read(cx).value().as_ref() == draft
                && app.composer.value(cx).is_empty()
                && app
                    .sessions
                    .iter()
                    .enumerate()
                    .all(|(n, s)| n == id || s.side_chat.chat.entries.is_empty())
        },
    )?;
    frame(path, "side-restored", cx).await?;
    let covered = cx.update(|window, cx| view.read(cx).panel_covers_chat(window))?;
    hit("side-insert-1", cx).await?;
    check(
        view,
        cx,
        "insert quotes the answer without sending it",
        |app, cx| {
            app.sessions[id].messages == prior
                && app.composer.value(cx) == "> Side answer: What next?\n\n"
                && input.read(cx).value().as_ref() == draft
                && app.pane.is_none() == covered
        },
    )?;
    frame(path, "side-inserted", cx).await?;
    key("mod-a", cx).await?;
    key("backspace", cx).await?;
    check(
        view,
        cx,
        "the visible main composer owns the quote",
        |app, cx| app.composer.value(cx).is_empty() && input.read(cx).value().as_ref() == draft,
    )?;
    if covered {
        wait_for("side panel animation", view, cx, |app| {
            app.glide.held().is_none()
        })
        .await?;
        key("mod-j", cx).await?;
        wait_for("restored side panel", view, cx, |app| {
            app.pane == Some(Pane::SideChat) && bounds("tab-close").is_ok()
        })
        .await?;
        frame(path, "side-reopened", cx).await?;
    }
    hit("tab-close", cx).await?;
    check(view, cx, "last side tab returns to tool list", |app, _| {
        app.pane == Some(Pane::Surfaces)
    })?;
    key("escape", cx).await?;
    wait_for("return to the conversation", view, cx, |app| {
        app.pane.is_none() && app.glide.held().is_none()
    })
    .await?;
    Ok(())
}
