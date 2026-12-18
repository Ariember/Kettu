//! Fixed, non-private mock payloads and a small 3-frame page smoke for
//! `--empty --capture-services` under the `visual-tests` feature.
use super::{PROJECT, frame, wait_for};
use crate::{Page, Workbench, artifacts_live::LiveKind};
use gpui::{AsyncWindowContext, Entity, Result};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const INBOX_DECISION_ID: &str = "inbox-release-channel";
const INBOX_REPORT_ID: &str = "inbox-checks-report";
const PROJECT_GROUP_ID: &str = "grp-core";
const ARTIFACT_DOC_ID: &str = "art_orbit_release_notes";
const ARTIFACT_DECK_ID: &str = "art_orbit_launch_deck";

#[derive(Clone, Default)]
pub(super) struct Tracker {
    tasks_list_replies: Arc<AtomicUsize>,
}

impl Tracker {
    pub(super) fn mark_tasks_list(&self) {
        self.tasks_list_replies.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn tasks_list_replied(&self) -> usize {
        self.tasks_list_replies.load(Ordering::SeqCst)
    }
}

// Fixed mock response for the automatic startup `settings/agentsOverview` read.
pub(super) fn agents_overview() -> Value {
    json!({
        "agents": [],
        "addable": [],
        "idleRelease": null,
        "environment": null,
        "maxPinnedModels": 6
    })
}

// Fixed mock response for the automatic sidebar `projects/list` read.
pub(super) fn projects_list() -> Value {
    json!({
        "action": "list",
        "groups": [
            { "id": PROJECT_GROUP_ID, "name": "Core", "order": 0 }
        ],
        "projects": [
            {
                "path": PROJECT,
                "name": "Orbit",
                "groupId": PROJECT_GROUP_ID,
                "sessionSort": "activity",
                "order": 0,
                "lastActivityAt": 1766010300000_u64
            }
        ],
        "noProject": {
            "sessionSort": "activity",
            "pinnedSessionSort": "pin"
        }
    })
}

// Fixed mock response for `inbox/list` with two small, representative open items.
pub(super) fn inbox_list(data: &Value) -> Value {
    let status = data["status"].as_str().unwrap_or("all");
    let items = if status == "done" {
        json!([])
    } else {
        json!([
            {
                "id": INBOX_DECISION_ID,
                "sessionId": "release",
                "taskId": "task-release",
                "projectPath": PROJECT,
                "projectName": "Orbit",
                "agentId": "codex",
                "agentName": "Codex",
                "kind": "hand_off",
                "renderKind": "decision",
                "title": "Confirm release channel",
                "context": "Package checks passed on Orbit. Pick the rollout track before publishing.",
                "taskTitle": "Prepare the release",
                "createdAt": 1766010200000_i64,
                "updatedAt": 1766010300000_i64,
                "unread": true,
                "status": "open",
                "options": [
                    {
                        "id": "canary",
                        "title": "Canary first",
                        "summary": "Verify the signed installer before wide rollout.",
                        "recommended": true
                    },
                    {
                        "id": "stable",
                        "title": "Publish to stable",
                        "summary": "Ship directly to all desktop users."
                    }
                ],
                "facts": [
                    { "label": "Branch", "value": "main", "mono": true },
                    { "label": "Checks", "value": "3 passed" }
                ]
            },
            {
                "id": INBOX_REPORT_ID,
                "sessionId": "release",
                "taskId": "task-checks",
                "projectPath": PROJECT,
                "projectName": "Orbit",
                "agentId": "codex",
                "agentName": "Codex",
                "kind": "report",
                "renderKind": "report",
                "title": "Package smoke checks passed",
                "context": "All desktop smoke assertions completed cleanly.",
                "taskTitle": "Verify release bundle",
                "createdAt": 1766009800000_i64,
                "updatedAt": 1766009900000_i64,
                "unread": false,
                "status": "open",
                "artifacts": [
                    {
                        "id": ARTIFACT_DOC_ID,
                        "title": "Release Checklist",
                        "kind": "document",
                        "version": 2
                    }
                ]
            }
        ])
    };
    json!({
        "action": "list",
        "revision": 1,
        "status": status,
        "items": items
    })
}

// Fixed mock response for `tasks/list` with one active review task and one completed task.
pub(super) fn tasks_list() -> Value {
    json!({
        "action": "list",
        "revision": 1,
        "tasks": [
            {
                "id": "task-release",
                "projectName": "Orbit",
                "title": "Prepare the release",
                "workflowName": "Release Delivery",
                "workflowShortName": "Release",
                "status": "running",
                "stepTotal": 2,
                "stepDone": 1,
                "needsYou": true,
                "error": false,
                "branch": "main",
                "pinned": true,
                "archived": false,
                "unread": true,
                "updatedAt": 1766010300000_i64,
                "steps": [
                    { "id": "verify", "name": "Verify bundle", "state": "done", "rounds": 1 },
                    { "id": "review", "name": "Release review", "state": "needs_you", "rounds": 1 }
                ]
            },
            {
                "id": "task-checks",
                "projectName": "Orbit",
                "title": "Verify release bundle",
                "workflowName": "Smoke Check",
                "workflowShortName": "Smoke",
                "status": "done",
                "stepTotal": 2,
                "stepDone": 2,
                "needsYou": false,
                "error": false,
                "branch": "main",
                "pinned": false,
                "archived": false,
                "unread": false,
                "updatedAt": 1766009900000_i64,
                "steps": [
                    { "id": "build", "name": "Build package", "state": "done", "rounds": 1 },
                    { "id": "smoke", "name": "Run smoke checks", "state": "done", "rounds": 1 }
                ]
            }
        ]
    })
}

// Fixed mock response for `artifacts/list` with two small, non-private items.
pub(super) fn artifacts_list() -> Value {
    json!({
        "items": [
            {
                "id": ARTIFACT_DOC_ID,
                "title": "Release Checklist",
                "kind": "document",
                "project": PROJECT,
                "projectName": "Orbit",
                "sessionId": "release",
                "sessionTitle": "Prepare the release",
                "version": 2,
                "size": 1480,
                "updatedAt": 1766010300000_i64,
                "deletedAt": null,
                "unseen": true,
                "editing": false,
                "supported": true
            },
            {
                "id": ARTIFACT_DECK_ID,
                "title": "Orbit Launch Deck",
                "kind": "slides",
                "project": PROJECT,
                "projectName": "Orbit",
                "sessionId": "release",
                "sessionTitle": "Prepare the release",
                "version": 1,
                "size": 2940,
                "updatedAt": 1766009900000_i64,
                "deletedAt": null,
                "unseen": false,
                "editing": false,
                "supported": true
            }
        ],
        "deleted": [],
        "itemsTruncated": false,
        "deletedTruncated": false
    })
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    tracker: &Tracker,
) -> Result<()> {
    // Verify automatic startup reads settled cleanly (including sidebar metadata when visible).
    wait_for("startup overview and sidebar metadata", view, cx, |app| {
        let overview_ok = app.live_settings.agents_overview.is_some()
            && !app.live_settings.agents_overview_failed;
        let inbox_ok = app.live_inbox.loaded()
            && !app.live_inbox.loading()
            && app.live_inbox.error().is_none();
        let projects_ok = if app.layout.narrow || app.layout.collapsed {
            app.sidebar.projects.meta.load_error.is_none()
        } else {
            app.sidebar.projects.meta.loaded
                && app.sidebar.projects.meta.load_error.is_none()
                && app.sidebar.projects.meta.groups.len() == 1
                && app.sidebar.projects.meta.group_id_of(PROJECT) == Some(PROJECT_GROUP_ID)
        };
        overview_ok && inbox_ok && projects_ok
    })
    .await?;

    // Frame 1: Overview via the real sidebar button navigation method.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Overview, window, cx);
        })
    })?;
    wait_for("live overview inbox items", view, cx, |app| {
        app.page == Page::Overview
            && !app.live_tasks.visible
            && app.live_inbox.loaded()
            && app.live_inbox.error().is_none()
            && app.live_inbox.item(INBOX_DECISION_ID).is_some()
            && app.live_inbox.item(INBOX_REPORT_ID).is_some()
    })
    .await?;
    cx.update(|_, cx| {
        let app = view.read(cx);
        assert_eq!(
            app.live_inbox
                .open_items(crate::inbox_live::now_millis())
                .len(),
            2
        );
        assert_eq!(app.live_inbox.unread_open_count(), 1);
    })?;
    frame(path, "live-overview", cx).await?;

    // Frame 2: Tasks subpage via the real Overview "Tasks" button method.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_live_tasks(None, window, cx);
        })
    })?;
    wait_for("live tasks list", view, cx, |app| {
        app.page == Page::Overview && app.live_tasks.visible && tracker.tasks_list_replied() >= 1
    })
    .await?;
    frame(path, "live-tasks", cx).await?;

    // Frame 3: Artifacts via the real sidebar button navigation method.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Artifacts, window, cx);
        })
    })?;
    wait_for("live artifacts list", view, cx, |app| {
        app.page == Page::Artifacts
            && !app.live_tasks.visible
            && app.live_artifacts.loaded
            && !app.live_artifacts.is_list_loading()
            && app.live_artifacts.list_error.is_none()
            && app.live_artifacts.items.len() == 2
    })
    .await?;
    cx.update(|_, cx| {
        let app = view.read(cx);
        assert_eq!(app.live_artifacts.items[0].id, ARTIFACT_DOC_ID);
        assert_eq!(app.live_artifacts.items[0].kind, LiveKind::Document);
        assert_eq!(app.live_artifacts.items[1].id, ARTIFACT_DECK_ID);
        assert_eq!(app.live_artifacts.items[1].kind, LiveKind::Slides);
    })?;
    frame(path, "live-artifacts", cx).await?;

    // Restore the original draft chat scene before continuing the remaining checks.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
            assert_eq!(app.page, Page::Chat);
            assert!(!app.live_tasks.visible);
            assert!(!app.live_workflows.visible);
            assert!(app.pane.is_none());
            assert!(app.overlay.is_none());
            assert_eq!(app.active, 0);
            assert!(app.sessions[app.active].is_draft());
            assert_eq!(app.sessions[app.active].project, PROJECT);
        })
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        artifacts_live::ArtifactSummary, inbox_live::InboxItem, settings_live::LiveAgentsOverview,
        sidebar::projects::ProjectGroup,
    };

    #[test]
    fn fixed_page_mocks_match_real_wire_deserializers() {
        let overview: LiveAgentsOverview =
            serde_json::from_value(agents_overview()).expect("valid agentsOverview mock");
        assert!(overview.agents.is_empty());

        let projects = projects_list();
        assert_eq!(projects["action"], "list");
        let groups: Vec<ProjectGroup> =
            serde_json::from_value(projects["groups"].clone()).expect("valid project groups");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, PROJECT_GROUP_ID);

        let open_inbox = inbox_list(&json!({ "status": "all" }));
        let items: Vec<InboxItem> =
            serde_json::from_value(open_inbox["items"].clone()).expect("valid inbox items");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, INBOX_DECISION_ID);
        assert!(
            inbox_list(&json!({ "status": "done" }))["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let tasks = tasks_list();
        assert_eq!(tasks["action"], "list");
        assert_eq!(tasks["revision"], 1);
        assert_eq!(tasks["tasks"].as_array().unwrap().len(), 2);

        let artifacts = artifacts_list();
        let summaries: Vec<ArtifactSummary> =
            serde_json::from_value(artifacts["items"].clone()).expect("valid artifact summaries");
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].kind, LiveKind::Document);
        assert_eq!(summaries[1].kind, LiveKind::Slides);
    }
}
