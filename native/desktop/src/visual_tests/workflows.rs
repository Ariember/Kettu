//! Exercise the native editor with the same notification path as a paste.
use super::{frame, host::wait_for, input::check};
use crate::{
    Workbench,
    catalog::{EditorViewMode, MarketSubView},
};
use gpui::{AsyncWindowContext, Entity, EntityInputHandler, Result};
use std::path::Path;

fn replace(raw: &str, view: &Entity<Workbench>, cx: &mut AsyncWindowContext) -> Result<()> {
    cx.update(|window, cx| {
        let input = view
            .read(cx)
            .catalog
            .inputs
            .wf_yaml_input
            .clone()
            .expect("editor mounted");
        input.update(cx, |state, cx| {
            let end = state.value().encode_utf16().count();
            EntityInputHandler::replace_text_in_range(state, Some(0..end), raw, window, cx);
        });
    })?;
    Ok(())
}

pub(super) async fn exercise(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let before = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let before = app.catalog.workflows.first().unwrap().yaml_draft.clone();
            app.new_workflow_draft("回归: \"本地草稿\" #1\nsteps:\n- id: test", window, cx);
            app.catalog.wf_editor_mode = EditorViewMode::Split;
            app.catalog.wf_inspector_open = false;
            before
        })
    })?;
    let samples = cx.update(|_, cx| {
        let app = view.read(cx);
        app.catalog
            .workflows
            .iter()
            .map(|doc| doc.yaml_draft.clone())
            .collect::<Vec<_>>()
    })?;
    check(
        view,
        cx,
        "a local workflow draft leaves the template intact",
        |app, _| {
            app.catalog.workflows[0].yaml_draft == before
                && matches!(&app.catalog.market_view,MarketSubView::WorkflowEditor(id) if id.starts_with("draft-"))
        },
    )?;
    frame(dir, "workflow-split", cx).await?;
    let raw = samples.last().unwrap().to_owned();
    replace("format: 2\nsteps: []", view, cx)?;
    wait_for("invalid YAML is visible", view, cx, |a| {
        a.catalog.invalid_yaml()
    })
    .await?;
    frame(dir, "workflow-error", cx).await?;
    check(
        view,
        cx,
        "invalid YAML leaves the last valid canvas intact",
        |app, _| {
            app.catalog.workflows.last().unwrap().steps[0]
                .prompt_en
                .contains("本地草稿")
        },
    )?;
    replace(&raw.replace("本地草稿", "修正草稿"), view, cx)?;
    wait_for("new YAML reaches the canvas", view, cx, |a| {
        a.catalog
            .workflows
            .last()
            .unwrap()
            .name_en
            .contains("修正草稿")
    })
    .await?;
    let file = dir.join("workflows.json");
    cx.update(|_, cx| cx.background_executor().clone())?
        .spawn(async move { std::fs::write(file, serde_json::to_vec(&samples)?) })
        .await?;
    Ok(())
}
