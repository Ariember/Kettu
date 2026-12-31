//! Fixed, non-private mock payloads and page checks for
//! `--empty --capture-services` under the `visual-tests` feature.
use super::{PROJECT, extensions, frame, wait_for};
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
const WORKFLOW_ID: &str = "wf-release-delivery";
pub(super) const TURN_UNDO_ANCHOR: &str =
    "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const TURN_UNDO_HANDLE: &str = "111111111111111111111111111111111111111111111111";
const WORKFLOW_YAML: &str = "\
format: 2
name: Release Delivery
short_name: Release
description: Verify and publish desktop releases
steps:
  - id: verify
    name: Verify bundle
    mode: auto
    prompt: Verify desktop release bundle.
    next: review
  - id: review
    name: Release review
    mode: review
    output: document
    prompt: Review the release checklist.
    next: done
";

#[derive(Clone, Default)]
pub(super) struct Tracker {
    tasks_list_replies: Arc<AtomicUsize>,
    workflows_read_replies: Arc<AtomicUsize>,
    turnundo_preview_replies: Arc<AtomicUsize>,
    turnundo_discard_replies: Arc<AtomicUsize>,
}

impl Tracker {
    pub(super) fn mark_tasks_list(&self) {
        self.tasks_list_replies.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn tasks_list_replied(&self) -> usize {
        self.tasks_list_replies.load(Ordering::SeqCst)
    }

    pub(super) fn mark_workflows_read(&self) {
        self.workflows_read_replies.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn workflows_read_replied(&self) -> usize {
        self.workflows_read_replies.load(Ordering::SeqCst)
    }

    pub(super) fn mark_turnundo_preview(&self) {
        self.turnundo_preview_replies.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn turnundo_preview_replied(&self) -> usize {
        self.turnundo_preview_replies.load(Ordering::SeqCst)
    }

    pub(super) fn mark_turnundo_discard(&self) {
        self.turnundo_discard_replies.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn turnundo_discarded(&self) -> usize {
        self.turnundo_discard_replies.load(Ordering::SeqCst)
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

// Fixed synthetic response for `search/resources` matching strict `deny_unknown_fields` schemas.
pub(super) fn search_resources(data: &Value) -> Value {
    let kinds = data["kinds"]
        .as_array()
        .expect("search/resources requires a kinds array");
    assert!(
        !kinds.is_empty(),
        "search/resources kinds array must not be empty"
    );
    let mut reply = serde_json::Map::new();
    reply.insert("action".into(), json!("resources"));
    let mut want_tasks = false;
    let mut want_workflows = false;
    for kind in kinds {
        match kind.as_str() {
            Some("tasks") => want_tasks = true,
            Some("workflows") => want_workflows = true,
            other => panic!("unexpected search/resources kind: {other:?}"),
        }
    }
    if want_tasks {
        reply.insert(
            "tasks".into(),
            json!({
                "items": [
                    {
                        "id": "task-release",
                        "title": "Prepare the release",
                        "workflowName": "Release Delivery",
                        "projectName": "Orbit",
                        "branch": "main",
                        "status": "running",
                        "running": true,
                        "needsYou": true,
                        "error": false,
                        "pinned": true,
                        "updatedAt": 1766010300000_i64
                    }
                ],
                "truncated": false,
                "error": null
            }),
        );
    }
    if want_workflows {
        reply.insert(
            "workflows".into(),
            json!({
                "items": [
                    {
                        "id": WORKFLOW_ID,
                        "name": "Release Delivery",
                        "description": "Verify and publish desktop releases",
                        "stepCount": 2,
                        "approval": "approved",
                        "enabled": true,
                        "usable": true,
                        "addedAt": 1766005000000_i64
                    }
                ],
                "truncated": false,
                "error": null
            }),
        );
    }
    Value::Object(reply)
}

fn workflow_item() -> Value {
    json!({
        "id": WORKFLOW_ID,
        "name": "Release Delivery",
        "shortName": "Release",
        "description": "Verify and publish desktop releases",
        "when": "Before tagging a desktop release",
        "format": 2,
        "source": "user",
        "readOnly": false,
        "removable": true,
        "pluginName": null,
        "approval": "approved",
        "enabled": true,
        "usable": true,
        "stepCount": 2,
        "sendBackLimit": 3,
        "maxRounds": 12,
        "maxDurationMinutes": 45,
        "problems": [],
        "steps": [
            {
                "id": "verify",
                "name": "Verify bundle",
                "mode": "auto",
                "by": "agent",
                "handIn": "none",
                "youReview": false,
                "role": null,
                "hint": null,
                "outcomes": [{ "name": "Next", "to": ["review"], "end": null }],
                "pin": null
            },
            {
                "id": "review",
                "name": "Release review",
                "mode": "review",
                "by": "agent",
                "handIn": "document",
                "youReview": true,
                "role": null,
                "hint": null,
                "outcomes": [{ "name": "Done", "to": [], "end": "done" }],
                "pin": null
            }
        ]
    })
}

// Fixed mock response for `workflows/list` triggered when opening a workflow from global search.
pub(super) fn workflows_list() -> Value {
    json!({
        "action": "list",
        "workflows": [workflow_item()],
        "defaultYaml": WORKFLOW_YAML
    })
}

// Fixed mock response for `workflows/read` triggered when selecting the searched workflow target.
pub(super) fn workflow_read(data: &Value) -> Value {
    assert_eq!(data["workflowId"], WORKFLOW_ID);
    json!({
        "action": "read",
        "workflow": workflow_item(),
        "text": WORKFLOW_YAML,
        "reviewHash": null,
        "reviewable": false,
        "reviewBlockedReason": null,
        "reviewSummary": {}
    })
}

// Fixed mock response for `sideagents/list` triggered by Pane::SideChat.
pub(super) fn sideagents_list() -> Value {
    json!({
        "action": "list",
        "ownAgentId": "codex",
        "agents": [
            { "agentId": "claude-code", "name": "Claude Code" }
        ]
    })
}

// Fixed minimal response for automatic `rewind/status` queries on live sessions.
pub(super) fn rewind_status() -> Value {
    json!({
        "kind": "status",
        "rewound": null,
        "canPutBack": false,
        "putBackReason": null
    })
}

// Fixed minimal response for composer `git/workspace` on the synthetic Orbit repo.
pub(super) fn git_workspace(data: &Value) -> Value {
    assert_eq!(data["project"], PROJECT);
    json!({
        "kind": "repo",
        "branch": "main",
        "oid": "a".repeat(40),
        "detached": false,
        "defaultBranch": "main",
        "uncommitted": 2,
        "branchTemplate": "",
        "defaultWorkspace": "local",
        "templateFailed": false
    })
}

// Fixed preview-only response for `turnundo/preview` on the synthetic reachability turn.
pub(super) fn turnundo_preview(data: &Value) -> Value {
    assert_eq!(data["anchor"], TURN_UNDO_ANCHOR);
    json!({
        "kind": "preview",
        "anchor": TURN_UNDO_ANCHOR,
        "handle": TURN_UNDO_HANDLE,
        "canApply": true,
        "alreadyUndone": false,
        "incomplete": false,
        "counts": {
            "total": 1,
            "revert": 1,
            "delete": 0,
            "restore": 0,
            "conflict": 0,
            "unsupported": 0
        },
        "files": [
            {
                "path": "src/main.rs",
                "action": "revert",
                "status": "ready",
                "editCount": 1,
                "additions": 1,
                "deletions": 1,
                "preview": "@@ -1,1 +1,1 @@\n- println!(\"Hello, Orbit!\");\n+ println!(\"Hello\");"
            }
        ],
        "conflicts": [],
        "roots": []
    })
}

// Fixed acknowledgement for `turnundo/discard` when closing the preview without applying.
pub(super) fn turnundo_discard(data: &Value) -> Value {
    assert_eq!(data["handle"], TURN_UNDO_HANDLE);
    json!({ "kind": "discarded" })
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

    // Focused check: Ctrl+K loads `search/resources` and navigates to the real workflow target.
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
        })
    })?;
    super::super::input::key("mod-k", cx).await?;
    wait_for("live workflow resource in global search", view, cx, |app| {
        app.overlay == Some(crate::actions::Overlay::Find(crate::search::Mode::Global))
            && app.workflow_search_count() == 1
    })
    .await?;
    cx.update(|_, cx| view.update(cx, Workbench::show_workflow_results))?;
    wait_for("live workflow resource row visible", view, cx, |app| {
        app.workflow_result_ids() == [WORKFLOW_ID]
    })
    .await?;
    super::super::input::key("enter", cx).await?;
    wait_for(
        "global search opens live workflow target",
        view,
        cx,
        |app| {
            app.overlay.is_none()
                && app.page == Page::Marketplace
                && app.live_workflows.visible
                && tracker.workflows_read_replied() >= 1
        },
    )
    .await?;

    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.navigate(Page::Chat, window, cx);
            app.navigate(Page::Marketplace, window, cx);
        })
    })?;
    wait_for("marketplace listings", view, cx, |app| {
        app.page == Page::Marketplace
            && !app.live_workflows.visible
            && app
                .live_market
                .overview
                .as_ref()
                .is_some_and(|overview| overview.community.items.len() == 3)
    })
    .await?;
    frame(path, "marketplace", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.open_live_market_detail(
                crate::market_live::LiveDetailTarget::Community(extensions::LISTING.to_owned()),
                cx,
            );
        })
    })?;
    wait_for("listing description", view, cx, |app| {
        app.live_market.detail_data.is_some() && app.live_market.directory.document.is_some()
    })
    .await?;
    frame(path, "marketplace-detail", cx).await?;

    cx.update(|window, cx| view.update(cx, |app, cx| app.navigate(Page::Bots, window, cx)))?;
    wait_for("bot list", view, cx, |app| {
        app.page == Page::Bots && app.live_bots.bots.len() == 2
    })
    .await?;
    frame(path, "bots", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.select_live_bot(extensions::BOT.to_owned(), window, cx)
        })
    })?;
    wait_for("bot chat", view, cx, |app| {
        app.live_bots.selected_bot_id.as_deref() == Some(extensions::BOT)
            && app.live_bots.history_session_id.as_deref() == Some("release-chat")
            && app.live_bots.history_error.is_none()
    })
    .await?;
    frame(path, "bot-chat", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.open_live_bot_edit(extensions::BOT, window, cx)
        })
    })?;
    wait_for("edit bot", view, cx, |app| {
        matches!(&app.live_bots.mode, crate::bots_live::LiveBotMode::Edit(id) if id == extensions::BOT)
            && app.live_bots.avatar_packs_loaded
    }).await?;
    frame(path, "bot-edit", cx).await?;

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
    // Capture the restored live new-session composer (workflow toggle + worktree chip)
    // using only the isolated synthetic Orbit host/project state.
    wait_for("live composer worktree workspace", view, cx, |app| {
        app.page == Page::Chat
            && app.pane.is_none()
            && app.overlay.is_none()
            && app.composer_worktree_eligible(app.active)
            && app
                .composer
                .worktree
                .repo(PROJECT)
                .is_some_and(|repo| repo.branch.as_deref() == Some("main"))
    })
    .await?;
    frame(path, "live-composer", cx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        artifacts_live::ArtifactSummary, inbox_live::InboxItem, settings_live::LiveAgentsOverview,
        sideagents_live::SideAgentOption, sidebar::projects::ProjectGroup,
        turnundo_live::UndoPreview,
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

        let both = search_resources(&json!({ "kinds": ["tasks", "workflows"] }));
        assert_eq!(both["action"], "resources");
        assert_eq!(both["tasks"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(both["workflows"]["items"].as_array().unwrap().len(), 1);
        let only_wf = search_resources(&json!({ "kinds": ["workflows"] }));
        assert!(only_wf.get("tasks").is_none());
        assert_eq!(only_wf["workflows"]["items"][0]["id"], WORKFLOW_ID);

        let wf_list = workflows_list();
        assert_eq!(wf_list["action"], "list");
        assert_eq!(wf_list["workflows"][0]["id"], WORKFLOW_ID);
        let wf_read = workflow_read(&json!({ "workflowId": WORKFLOW_ID }));
        assert_eq!(wf_read["action"], "read");
        assert_eq!(wf_read["workflow"]["id"], WORKFLOW_ID);

        let side = sideagents_list();
        assert_eq!(side["action"], "list");
        assert_eq!(side["ownAgentId"], "codex");
        let options: Vec<SideAgentOption> =
            serde_json::from_value(side["agents"].clone()).expect("valid sideagent options");
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].agent_id, "claude-code");

        let rewind = rewind_status();
        assert_eq!(rewind["kind"], "status");
        assert!(rewind["rewound"].is_null());
        assert_eq!(rewind["canPutBack"], false);
        assert!(rewind["putBackReason"].is_null());

        let ws = git_workspace(&json!({ "project": PROJECT }));
        assert_eq!(ws["kind"], "repo");
        assert_eq!(ws["branch"], "main");
        assert_eq!(ws["defaultWorkspace"], "local");

        let undo_raw = turnundo_preview(&json!({ "anchor": TURN_UNDO_ANCHOR }));
        assert_eq!(undo_raw["kind"], "preview");
        let undo_preview: UndoPreview =
            serde_json::from_value(undo_raw).expect("valid turnundo preview mock");
        assert!(undo_preview.can_confirm());
        assert_eq!(undo_preview.files.len(), 1);
        assert_eq!(undo_preview.files[0].path, "src/main.rs");

        let discard = turnundo_discard(&json!({ "handle": TURN_UNDO_HANDLE }));
        assert_eq!(discard["kind"], "discarded");
    }
}
