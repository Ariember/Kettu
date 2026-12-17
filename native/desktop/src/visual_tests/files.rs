use super::{
    frame,
    host::wait_for,
    input::{check, key},
};
use crate::{Pane, Workbench};
use gpui::{AsyncWindowContext, Entity, Result};
use std::{fs, path::Path};

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let background = cx.update(|_, cx| cx.background_executor().clone())?;
    let (root, folder) = background
        .spawn(async {
            let dir = tempfile::tempdir()?;
            fs::create_dir(dir.path().join("src"))?;
            fs::write(
                dir.path().join("src/example.rs"),
                "fn main() {\n    println!(\"Hello, GPUI\");\n}\n",
            )?;
            fs::write(dir.path().join("unopened.md"), "# Unopened")?;
            let folder = fs::canonicalize(dir.path())?;
            Ok::<_, std::io::Error>((dir, folder))
        })
        .await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let name = String::from("local-files");
            app.register_local_project(name.clone(), folder, cx);
            app.new_session(Some(name), window, cx);
        })
    })?;
    key("mod-p", cx).await?;
    wait_for("project tree", view, cx, |app| {
        app.pane == Some(Pane::Files)
            && app.local_file_state("src/example.rs") == Some((0, true, false))
    })
    .await?;
    frame(path, "local-tree", cx).await?;
    for k in ["e", "x", "a", "m"] {
        key(k, cx).await?;
    }
    frame(path, "local-filter", cx).await?;
    key("enter", cx).await?;
    wait_for("explicit file preview", view, cx, |app| {
        app.local_file_state("src/example.rs") == Some((1, true, true))
    })
    .await?;
    check(
        view,
        cx,
        "opening one file does not read its siblings",
        |app, _| app.local_file_state("unopened.md") == Some((1, true, false)),
    )?;
    frame(path, "local-preview", cx).await?;
    check(view, cx, "local file tab", |app, _| {
        app.file_tab_state() == (1, Some("example.rs"))
    })?;
    key("mod-w", cx).await?;
    check(view, cx, "file closes before its panel", |app, _| {
        app.pane == Some(Pane::Files) && app.file_tab_state().0 == 0
    })?;
    key("ctrl-shift-`", cx).await?;
    check(
        view,
        cx,
        "new terminal shortcut opens the terminal pane",
        |app, _| app.pane == Some(Pane::Terminal),
    )?;
    let count = cx.update(|_, cx| view.read(cx).terminal_tab_state().0)?;
    key("mod-w", cx).await?;
    check(view, cx, "close one terminal first", |app, _| {
        count > 0
            && app.terminal_tab_state().0 == count - 1
            && (app.pane == Some(Pane::Terminal)) == (count > 1)
    })?;
    background.spawn(async move { root.close() }).await?;
    Ok(())
}
