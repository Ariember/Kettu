//! Office file round-trip support (`artifacts.officeSummary`, `artifacts.openOfficeFile`,
//! `artifacts.saveBack`) and `officeFile` link tracking.
use std::collections::HashMap;

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{ActionKind, PendingAction, PendingRequest, State},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OfficeFileLink {
    pub(crate) path: String,
    pub(crate) format: String,
    #[serde(default)]
    pub(crate) sync: bool,
    #[serde(default = "default_ask")]
    pub(crate) ask: bool,
    #[serde(default)]
    pub(crate) stopped: Option<String>,
}

fn default_ask() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "format", rename_all = "lowercase")]
pub(crate) enum OfficeSummary {
    #[serde(rename_all = "camelCase")]
    Docx {
        headings: usize,
        tables: usize,
        pictures: usize,
        dropped_pictures: usize,
        headers: bool,
        comments: usize,
        changes: bool,
    },
    #[serde(rename_all = "camelCase")]
    Pptx {
        slides: usize,
        pictures: usize,
        notes: usize,
        as_pictures: usize,
        as_tables: usize,
        dropped: usize,
    },
    #[serde(rename_all = "camelCase")]
    Xlsx {
        sheets: usize,
        formulas: usize,
        merges: usize,
        charts: usize,
        dropped_charts: usize,
        dropped_pictures: usize,
    },
    Csv {
        rows: usize,
        columns: usize,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct OpenOfficeDraft {
    pub(crate) project_path: String,
    pub(crate) project_name: String,
    pub(crate) path_input: Entity<InputState>,
    pub(crate) sync: bool,
    pub(crate) summary: Option<OfficeSummary>,
    pub(crate) summary_loading: bool,
    pub(crate) summary_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmSaveBack {
    pub(crate) id: String,
    pub(crate) version: u64,
    pub(crate) file: OfficeFileLink,
    pub(crate) sync: bool,
    pub(crate) changed: bool,
    pub(crate) dont_ask: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OfficeSummaryPayload {
    pub(crate) summary: OfficeSummary,
}

pub(crate) fn extract_office_files_from_list(value: &Value) -> HashMap<String, OfficeFileLink> {
    let mut out = HashMap::new();
    for key in ["items", "deleted"] {
        let Some(arr) = value.get(key).and_then(Value::as_array) else {
            continue;
        };
        for entry in arr {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(raw_office) = entry.get("officeFile").filter(|v| !v.is_null()) else {
                continue;
            };
            if let Ok(link) = serde_json::from_value::<OfficeFileLink>(raw_office.clone()) {
                out.insert(id.to_owned(), link);
            }
        }
    }
    out
}

pub(crate) fn extract_detail_office_file(
    value: &Value,
) -> Option<(String, Option<OfficeFileLink>)> {
    let summary = value.get("detail")?.get("summary")?;
    let id = summary.get("id")?.as_str()?.to_owned();
    let link = summary
        .get("officeFile")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<OfficeFileLink>(v.clone()).ok());
    Some((id, link))
}

impl State {
    pub(crate) fn office_file(&self, id: &str) -> Option<&OfficeFileLink> {
        self.office_files.get(id)
    }

    pub(crate) fn apply_office_summary_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.office_summary_in_flight else {
            return false;
        };
        if pending.token != token || pending.row_id != id {
            return false;
        }
        self.office_summary_in_flight = None;
        if id != active {
            return false;
        }
        let Some(draft) = self.open_office.as_mut() else {
            return false;
        };
        draft.summary_loading = false;
        match result {
            Ok(val) => match serde_json::from_value::<OfficeSummaryPayload>(val) {
                Ok(payload) => {
                    draft.summary = Some(payload.summary);
                    draft.summary_error = None;
                }
                Err(_) => {
                    draft.summary = None;
                    draft.summary_error = Some("invalid_response".into());
                }
            },
            Err(code) => {
                draft.summary = None;
                draft.summary_error = Some(code);
            }
        }
        true
    }
}

impl Workbench {
    pub(crate) fn authorized_office_projects(&self) -> Vec<(String, String)> {
        let mut seen = Vec::new();
        for item in &self.live_artifacts.items {
            if let (Some(path), Some(name)) = (&item.project, &item.project_name)
                && !seen.iter().any(|(p, _): &(String, String)| p == path)
            {
                seen.push((path.clone(), name.clone()));
            }
        }
        for s in &self.sessions {
            if !s.archived
                && let Some(folder) = s.workspace_folder()
            {
                let p = folder.to_owned();
                if !seen.iter().any(|(existing, _)| existing == &p) {
                    let name = std::path::Path::new(&p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&p)
                        .to_owned();
                    seen.push((p, name));
                }
            }
        }
        seen
    }

    pub(crate) fn start_open_live_office_file(
        &mut self,
        project_path: String,
        project_name: String,
        initial_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.theme.tr(
            "reports/q1.docx, deck.pptx, data.xlsx, table.csv",
            "如 reports/q1.docx、deck.pptx、data.xlsx、table.csv",
        );
        let init = initial_path.clone().unwrap_or_default();
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(ph);
            if !init.is_empty() {
                input.set_value(init, window, cx);
            }
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if let Some(draft) = &mut this.live_artifacts.open_office {
                        draft.summary_error = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.request_live_office_summary(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.open_office = Some(OpenOfficeDraft {
            project_path,
            project_name,
            path_input: entity,
            sync: false,
            summary: None,
            summary_loading: false,
            summary_error: None,
        });
        self.live_artifacts.action_error = None;
        if initial_path.is_some() {
            self.request_live_office_summary(cx);
        }
        cx.notify();
    }

    pub(crate) fn request_live_office_summary(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(draft) = self.live_artifacts.open_office.as_mut() else {
            return;
        };
        let path = draft.path_input.read(cx).value().trim().to_owned();
        if path.is_empty() {
            draft.summary_error = Some("invalid_path".into());
            cx.notify();
            return;
        }
        let project_path = draft.project_path.clone();
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "officeSummary",
                "projectPath": project_path,
                "path": path,
            }),
            cx,
        ) {
            self.live_artifacts.office_summary_in_flight = Some(PendingRequest { token, row_id });
            if let Some(d) = self.live_artifacts.open_office.as_mut() {
                d.summary_loading = true;
                d.summary_error = None;
            }
            cx.notify();
        }
    }

    pub(crate) fn submit_open_live_office_file(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(draft) = self.live_artifacts.open_office.as_ref() else {
            return;
        };
        let path = draft.path_input.read(cx).value().trim().to_owned();
        if path.is_empty() {
            self.live_artifacts.action_error = Some("invalid_path".into());
            cx.notify();
            return;
        }
        let project_path = draft.project_path.clone();
        let sync = draft.sync;
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "openOfficeFile",
                "projectPath": project_path,
                "path": path,
                "sync": sync,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::OpenOfficeFile,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    /// Upstream `saveBack`: asks before replacing when `file.ask` is true (or on external-change
    /// conflict), otherwise writes directly.
    pub(crate) fn request_live_artifact_save_back(&mut self, sync: bool, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() {
            return;
        }
        let Some(file) = self.live_artifacts.office_file(&detail.summary.id).cloned() else {
            return;
        };
        if file.ask {
            self.live_artifacts.confirm_save_back = Some(ConfirmSaveBack {
                id: detail.summary.id.clone(),
                version: detail.version,
                file,
                sync,
                changed: false,
                dont_ask: false,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
            return;
        }
        self.send_live_artifact_save_back(
            detail.summary.id.clone(),
            detail.version,
            file,
            sync,
            None,
            false,
            cx,
        );
    }

    pub(crate) fn confirm_live_artifact_save_back(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(confirm) = self.live_artifacts.confirm_save_back.clone() else {
            return;
        };
        let ask = if confirm.dont_ask { Some(false) } else { None };
        self.send_live_artifact_save_back(
            confirm.id,
            confirm.version,
            confirm.file,
            confirm.sync,
            ask,
            confirm.changed,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn send_live_artifact_save_back(
        &mut self,
        id: String,
        version: u64,
        file: OfficeFileLink,
        sync: bool,
        ask: Option<bool>,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("saveBack"));
        payload.insert("id".into(), json!(id));
        payload.insert("version".into(), json!(version));
        payload.insert("sync".into(), json!(sync));
        if let Some(a) = ask {
            payload.insert("ask".into(), json!(a));
        }
        if replace {
            payload.insert("replace".into(), json!(true));
        }
        let row_id = self.active;
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::SaveBack {
                    id,
                    version,
                    file,
                    sync,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }
}
