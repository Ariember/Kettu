//! Confirmed `artifacts.stopSync` flow for detaching synced project files without deleting
//! artifacts or local files. Enforces strict id/version/projectFile/editing/row/page matching.
use std::collections::HashMap;

use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    artifacts_live::{ArtifactSummary, ListPayload, LiveKind, State},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmStopSync {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) version: u64,
    pub(crate) project_file: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingStopSync {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) project_file: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopSyncPayload {
    id: String,
    stopped_path: String,
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StopSyncOutcome {
    Stopped {
        stopped_path: String,
        items: Vec<ArtifactSummary>,
        deleted: Vec<ArtifactSummary>,
        items_truncated: bool,
        deleted_truncated: bool,
        synced_files: HashMap<String, String>,
    },
    Error(String),
    Stale,
}

fn clean_project_file(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return None;
    }
    Some(raw.to_owned())
}

pub(crate) fn extract_synced_files_from_list(value: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for key in ["items", "deleted"] {
        let Some(arr) = value.get(key).and_then(Value::as_array) else {
            continue;
        };
        for entry in arr {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(pf) = clean_project_file(entry.get("projectFile")) {
                out.insert(id.to_owned(), pf);
            }
        }
    }
    out
}

pub(crate) fn extract_detail_synced_file(value: &Value) -> Option<(String, Option<String>)> {
    let summary = value.get("detail")?.get("summary")?;
    let id = summary.get("id")?.as_str()?.to_owned();
    Some((id, clean_project_file(summary.get("projectFile"))))
}

pub(crate) fn parse_stop_sync_response(
    pending: &PendingStopSync,
    result: Result<Value, String>,
) -> StopSyncOutcome {
    let value = match result {
        Ok(v) => v,
        Err(code) => return StopSyncOutcome::Error(code),
    };
    let synced_files = extract_synced_files_from_list(&value);
    let Ok(payload) = serde_json::from_value::<StopSyncPayload>(value) else {
        return StopSyncOutcome::Error("invalid_response".into());
    };
    if payload.id != pending.artifact_id || payload.stopped_path != pending.project_file {
        return StopSyncOutcome::Error("invalid_response".into());
    }
    let active_present = payload
        .items
        .iter()
        .any(|item| item.id == pending.artifact_id && item.deleted_at.is_none());
    // Never fake success if the host response still reports the artifact as synced.
    if !active_present || synced_files.contains_key(&pending.artifact_id) {
        return StopSyncOutcome::Error("invalid_response".into());
    }
    StopSyncOutcome::Stopped {
        stopped_path: payload.stopped_path,
        items: payload.items,
        deleted: payload.deleted,
        items_truncated: payload.items_truncated,
        deleted_truncated: payload.deleted_truncated,
        synced_files,
    }
}

impl State {
    pub(crate) fn synced_project_file(&self, id: &str) -> Option<&str> {
        self.synced_files.get(id).map(String::as_str)
    }

    pub(crate) fn invalidate_stop_sync(&mut self) {
        self.confirm_stop_sync = None;
        self.stop_sync_in_flight = None;
        self.stop_sync_error = None;
        self.stop_sync_notice = None;
    }

    pub(crate) fn matches_stop_sync_token(&self, token: u32) -> bool {
        token != 0
            && self
                .stop_sync_in_flight
                .as_ref()
                .is_some_and(|p| p.token == token)
    }

    pub(crate) fn finish_stop_sync_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        on_artifacts_page: bool,
        result: Result<Value, String>,
    ) -> StopSyncOutcome {
        let Some(pending) = self.stop_sync_in_flight.take() else {
            return StopSyncOutcome::Stale;
        };
        if pending.token != token {
            self.stop_sync_in_flight = Some(pending);
            return StopSyncOutcome::Stale;
        }
        let target_matches = id == pending.row_id
            && active_row == pending.row_id
            && on_artifacts_page
            && self.selected_id.as_deref() == Some(pending.artifact_id.as_str())
            && self.synced_project_file(&pending.artifact_id)
                == Some(pending.project_file.as_str())
            && self.detail.as_ref().is_some_and(|d| {
                d.summary.id == pending.artifact_id
                    && d.version == pending.version
                    && d.summary.deleted_at.is_none()
                    && !d.summary.editing
            });
        if !target_matches {
            return StopSyncOutcome::Stale;
        }
        parse_stop_sync_response(&pending, result)
    }
}

impl Workbench {
    pub(crate) fn ask_live_artifact_stop_sync(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.stop_sync_in_flight.is_some()
        {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.kind != LiveKind::Document
            || detail.summary.deleted_at.is_some()
            || detail.summary.editing
            || detail.summary.project.is_none()
            || detail.version < detail.latest_version
        {
            return;
        }
        let Some(project_file) = self
            .live_artifacts
            .synced_project_file(&detail.summary.id)
            .map(str::to_owned)
        else {
            return;
        };
        self.live_artifacts.confirm_stop_sync = Some(ConfirmStopSync {
            id: detail.summary.id.clone(),
            title: detail.title.clone(),
            version: detail.version,
            project_file,
        });
        self.live_artifacts.stop_sync_error = None;
        self.live_artifacts.stop_sync_notice = None;
        self.live_artifacts.renaming = None;
        self.live_artifacts.confirm_trash = None;
        self.live_artifacts.confirm_restore_version = None;
        self.live_artifacts.saving_to_project = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_artifact_stop_sync(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.stop_sync_in_flight.is_some()
        {
            return;
        }
        let Some(confirm) = self.live_artifacts.confirm_stop_sync.clone() else {
            return;
        };
        let target_valid = self.page == Page::Artifacts
            && self.live_artifacts.selected_id.as_deref() == Some(confirm.id.as_str())
            && self.live_artifacts.synced_project_file(&confirm.id)
                == Some(confirm.project_file.as_str())
            && self.live_artifacts.detail.as_ref().is_some_and(|d| {
                d.summary.id == confirm.id
                    && d.summary.kind == LiveKind::Document
                    && d.summary.deleted_at.is_none()
                    && !d.summary.editing
                    && d.summary.project.is_some()
                    && d.version == confirm.version
                    && d.version >= d.latest_version
            });
        if !target_valid {
            self.live_artifacts.confirm_stop_sync = None;
            self.live_artifacts.stop_sync_error = Some("conflict".into());
            cx.notify();
            return;
        }

        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "stopSync",
                "id": confirm.id,
                "version": confirm.version,
                "projectFile": confirm.project_file,
                "confirm": true,
            }),
            cx,
        ) {
            self.live_artifacts.stop_sync_in_flight = Some(PendingStopSync {
                token,
                row_id,
                artifact_id: confirm.id,
                version: confirm.version,
                project_file: confirm.project_file,
            });
            self.live_artifacts.stop_sync_error = None;
            cx.notify();
        }
    }

    pub(crate) fn handle_live_stop_sync_outcome(
        &mut self,
        outcome: StopSyncOutcome,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match outcome {
            StopSyncOutcome::Stale => {}
            StopSyncOutcome::Error(code) => {
                if code == "conflict" || code == "not_found" {
                    self.live_artifacts.confirm_stop_sync = None;
                }
                self.live_artifacts.stop_sync_error = Some(code);
            }
            StopSyncOutcome::Stopped {
                stopped_path,
                items,
                deleted,
                items_truncated,
                deleted_truncated,
                synced_files,
            } => {
                self.live_artifacts.synced_files = synced_files;
                self.live_artifacts.apply_list_payload(ListPayload {
                    items,
                    deleted,
                    items_truncated,
                    deleted_truncated,
                });
                self.live_artifacts.confirm_stop_sync = None;
                self.live_artifacts.stop_sync_error = None;
                self.live_artifacts.stop_sync_notice = Some(if t.zh {
                    format!("已停止同步至 {stopped_path}。产物与项目中的本地文件均已保留。")
                } else {
                    format!(
                        "Stopped syncing to {stopped_path}. Both the artifact and local file remain intact."
                    )
                });
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts_live::ArtifactDetail;

    fn synced_summary(id: &str, version: u64, project_file: Option<&str>, editing: bool) -> Value {
        json!({
            "id": id,
            "title": "Spec",
            "kind": "document",
            "project": "/repo/kettu",
            "projectName": "kettu",
            "projectFile": project_file,
            "sessionId": "sess-1",
            "sessionTitle": "Design",
            "version": version,
            "size": 512,
            "updatedAt": 2000,
            "deletedAt": null,
            "unseen": false,
            "editing": editing,
            "supported": true,
        })
    }

    fn synced_detail(id: &str, version: u64, editing: bool) -> ArtifactDetail {
        serde_json::from_value(json!({
            "summary": synced_summary(id, version, Some("docs/spec.md"), editing),
            "version": version,
            "latestVersion": version,
            "title": "Spec",
            "files": [],
            "content": { "kind": "document", "markdown": "# Spec", "truncated": false, "imageCount": 0 },
            "versions": [],
            "comments": [],
            "commentsError": null
        }))
        .unwrap()
    }

    #[test]
    fn stop_sync_response_rejects_stale_and_unverified_host_receipts() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
        let mut state = State {
            selected_id: Some(id.into()),
            detail: Some(synced_detail(id, 2, false)),
            synced_files: HashMap::from([(id.into(), "docs/spec.md".into())]),
            stop_sync_in_flight: Some(PendingStopSync {
                token: 51,
                row_id: 0,
                artifact_id: id.into(),
                version: 2,
                project_file: "docs/spec.md".into(),
            }),
            ..Default::default()
        };

        let ok_payload = json!({
            "id": id,
            "stoppedPath": "docs/spec.md",
            "items": [synced_summary(id, 2, None, false)],
            "deleted": [],
            "itemsTruncated": false,
            "deletedTruncated": false,
        });

        // Navigated off Artifacts page drops cleanly as Stale.
        assert_eq!(
            state.finish_stop_sync_response(0, 51, 0, false, Ok(ok_payload.clone())),
            StopSyncOutcome::Stale
        );

        // Host payload that still claims projectFile is bound must never fake success.
        state.stop_sync_in_flight = Some(PendingStopSync {
            token: 52,
            row_id: 0,
            artifact_id: id.into(),
            version: 2,
            project_file: "docs/spec.md".into(),
        });
        let still_bound = json!({
            "id": id,
            "stoppedPath": "docs/spec.md",
            "items": [synced_summary(id, 2, Some("docs/spec.md"), false)],
            "deleted": [],
        });
        assert_eq!(
            state.finish_stop_sync_response(0, 52, 0, true, Ok(still_bound)),
            StopSyncOutcome::Error("invalid_response".into())
        );

        // Editing state blocks applying stopSync.
        state.detail = Some(synced_detail(id, 2, true));
        state.stop_sync_in_flight = Some(PendingStopSync {
            token: 53,
            row_id: 0,
            artifact_id: id.into(),
            version: 2,
            project_file: "docs/spec.md".into(),
        });
        assert_eq!(
            state.finish_stop_sync_response(0, 53, 0, true, Ok(ok_payload.clone())),
            StopSyncOutcome::Stale
        );

        // Matching state with cleared projectFile succeeds.
        state.detail = Some(synced_detail(id, 2, false));
        state.stop_sync_in_flight = Some(PendingStopSync {
            token: 54,
            row_id: 0,
            artifact_id: id.into(),
            version: 2,
            project_file: "docs/spec.md".into(),
        });
        assert!(matches!(
            state.finish_stop_sync_response(0, 54, 0, true, Ok(ok_payload)),
            StopSyncOutcome::Stopped { stopped_path, synced_files, .. }
                if stopped_path == "docs/spec.md" && !synced_files.contains_key(id)
        ));
    }
}
