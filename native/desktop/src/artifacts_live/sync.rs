//! Direct `artifacts.stopSync` flow for detaching synced project files or Office files without
//! deleting artifacts or local files. Matches upstream non-destructive behavior.
use std::collections::HashMap;

use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{
        ArtifactSummary, ListPayload, State,
        office::{OfficeFileLink, extract_office_files_from_list},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingStopSync {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) synced_path: String,
    pub(crate) is_office: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopSyncPayload {
    id: String,
    stopped_path: String,
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    hidden_ids: Vec<String>,
    #[serde(default)]
    hidden_count: usize,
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
        hidden_ids: Vec<String>,
        hidden_count: usize,
        items_truncated: bool,
        deleted_truncated: bool,
        synced_files: HashMap<String, String>,
        office_files: HashMap<String, OfficeFileLink>,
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
    let office_files = extract_office_files_from_list(&value);
    let Ok(payload) = serde_json::from_value::<StopSyncPayload>(value) else {
        return StopSyncOutcome::Error("invalid_response".into());
    };
    if payload.id != pending.artifact_id || payload.stopped_path != pending.synced_path {
        return StopSyncOutcome::Error("invalid_response".into());
    }
    let active_present = payload
        .items
        .iter()
        .any(|item| item.id == pending.artifact_id && item.deleted_at.is_none());
    let still_synced = if pending.is_office {
        office_files
            .get(&pending.artifact_id)
            .is_some_and(|o| o.sync)
    } else {
        synced_files.contains_key(&pending.artifact_id)
    };
    // Never fake success if the host response still reports the artifact as synced.
    if !active_present || still_synced {
        return StopSyncOutcome::Error("invalid_response".into());
    }
    StopSyncOutcome::Stopped {
        stopped_path: payload.stopped_path,
        items: payload.items,
        deleted: payload.deleted,
        hidden_ids: payload.hidden_ids,
        hidden_count: payload.hidden_count,
        items_truncated: payload.items_truncated,
        deleted_truncated: payload.deleted_truncated,
        synced_files,
        office_files,
    }
}

impl State {
    pub(crate) fn synced_project_file(&self, id: &str) -> Option<&str> {
        self.synced_files.get(id).map(String::as_str)
    }

    pub(crate) fn invalidate_stop_sync(&mut self) {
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
    /// Stops syncing to either `projectFile` or `officeFile` immediately (matches upstream).
    pub(crate) fn stop_live_artifact_sync(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.stop_sync_in_flight.is_some()
        {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some()
            || detail.summary.editing
            || detail.summary.project.is_none()
            || detail.version < detail.latest_version
        {
            return;
        }
        let art_id = detail.summary.id.clone();
        let version = detail.version;
        let (synced_path, is_office) =
            if let Some(pf) = self.live_artifacts.synced_project_file(&art_id) {
                (pf.to_owned(), false)
            } else if let Some(of) = self.live_artifacts.office_file(&art_id).filter(|o| o.sync) {
                (of.path.clone(), true)
            } else {
                return;
            };

        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "stopSync",
                "id": art_id,
            }),
            cx,
        ) {
            self.live_artifacts.stop_sync_in_flight = Some(PendingStopSync {
                token,
                row_id,
                artifact_id: art_id,
                version,
                synced_path,
                is_office,
            });
            self.live_artifacts.stop_sync_error = None;
            self.live_artifacts.stop_sync_notice = None;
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
                self.live_artifacts.stop_sync_error = Some(code);
            }
            StopSyncOutcome::Stopped {
                stopped_path,
                items,
                deleted,
                hidden_ids,
                hidden_count,
                items_truncated,
                deleted_truncated,
                synced_files,
                office_files,
            } => {
                self.live_artifacts.synced_files = synced_files;
                self.live_artifacts.office_files = office_files;
                self.live_artifacts.apply_list_payload(ListPayload {
                    items,
                    deleted,
                    hidden_ids,
                    hidden_count,
                    items_truncated,
                    deleted_truncated,
                });
                self.live_artifacts.stop_sync_error = None;
                self.live_artifacts.stop_sync_notice = Some(if t.zh {
                    format!("{stopped_path} 不再同步")
                } else {
                    format!("{stopped_path} is no longer synced")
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
                synced_path: "docs/spec.md".into(),
                is_office: false,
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
            synced_path: "docs/spec.md".into(),
            is_office: false,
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
            synced_path: "docs/spec.md".into(),
            is_office: false,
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
            synced_path: "docs/spec.md".into(),
            is_office: false,
        });
        assert!(matches!(
            state.finish_stop_sync_response(0, 54, 0, true, Ok(ok_payload)),
            StopSyncOutcome::Stopped { stopped_path, synced_files, .. }
                if stopped_path == "docs/spec.md" && !synced_files.contains_key(id)
        ));
    }
}
