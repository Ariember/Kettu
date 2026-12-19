//! Search before Permissions has ever opened, then operate on the matching
//! permission in the fixture. No permission grants or host applications.
use super::wait_for;
use crate::{
    Workbench,
    settings::SectionId,
    visual_tests::{
        controls::{bounds, hit, settings_query},
        input::check,
        save_current_frame, wait_for_frame,
    },
};
use gpui::{AsyncWindowContext, Entity, Result, px};
use std::path::Path;

async fn locate(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    text: &str,
    row: &str,
    target: &str,
) -> Result<()> {
    settings_query(text, view, cx).await?;
    wait_for("matching dynamic permission", view, cx, |app| {
        app.allowed_app_search().iter().any(|item| item.0 == target)
            || app
                .project_consent_search()
                .iter()
                .any(|item| item.0 == target)
    })
    .await?;
    wait_for_frame("dynamic permission result", cx).await?;
    hit(&format!("setting-result-{row}"), cx).await?;
    let name = format!("search-{row}");
    wait_for_frame(&name, cx).await?;
    let frame = save_current_frame(path, &name, cx)?;
    let rect = bounds(&format!("flashed-{row}"))?;
    let size = cx.update(|win, _| win.viewport_size())?;
    check(
        view,
        cx,
        "only the exact permission is highlighted",
        |app, _| {
            let state = app.settings.row_state();
            app.settings.section == SectionId::Permissions
                && app.settings.search_query().is_empty()
                && state.flashed == Some(row)
                && state.flashed_item == Some(target)
                && rect.size.width > px(30.)
                && rect.size.height > px(8.)
                && rect.center().x > px(0.)
                && rect.center().x < size.width
                && rect.center().y > px(36.)
                && rect.center().y < size.height
        },
    )?;
    frame.await
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    locate(
        path,
        view,
        cx,
        "fixture reader",
        "perm-cua-apps",
        "com.example.reader",
    )
    .await?;
    hit("perm-app-remove-0", cx).await?;
    wait_for("revoke the selected application", view, cx, |app| {
        let state = &app.live_settings.preferences;
        state.permission_request.is_none()
            && !state.permission_failed
            && state
                .permissions
                .as_ref()
                .is_some_and(|p| p.allowed_apps.is_empty())
            && app.allowed_app_search().is_empty()
    })
    .await?;
    locate(
        path,
        view,
        cx,
        "orbit skipped",
        "permissions-projects",
        "pc_0123456789abcdef",
    )
    .await?;
    hit("permission-project-reset-0", cx).await?;
    wait_for_frame("project reset choice", cx).await?;
    hit("permission-project-cancel-0", cx).await?;
    wait_for_frame("cancel project reset", cx).await?;
    bounds("permission-project-reset-0")?;
    check(
        view,
        cx,
        "cancel keeps the original skipped project and harnesses",
        |app, _| {
            app.project_consent_search()
                .iter()
                .any(|(id, name, hint, words)| {
                    id == "pc_0123456789abcdef"
                        && name == "Orbit"
                        && hint == "workspace/Orbit"
                        && words.contains("skipped")
                        && words.contains("codex")
                })
        },
    )
}
