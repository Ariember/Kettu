//! Local artifact import (`artifact:import`) via native file/folder picker and host
//! `artifacts` service (`action: "import"` -> `AgentHost.artifactImport`).
use std::path::{Component, Path};

use gpui::{Context, PathPromptOptions};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Workbench, artifacts_live::artifact_error_label, ui::Theme};

const ALLOWED_IMPORT_FILE_EXTENSIONS: &[&str] = &["html", "htm", "xlsx", "csv", "pptx"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImportKind {
    File,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingImport {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ImportPayload {
    Imported { id: String },
    Failed { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImportOutcome {
    Imported { id: String },
    Failed { reason: String },
    Error(String),
    Stale,
}

pub(crate) fn validate_import_source_path(
    path: &Path,
    kind: ImportKind,
) -> Result<String, &'static str> {
    if !path.is_absolute() {
        return Err("bad_name");
    }
    let Some(full) = path.to_str() else {
        return Err("bad_name");
    };
    if full.is_empty() || full.len() > 4_096 || full.chars().any(char::is_control) {
        return Err("bad_name");
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("bad_name");
    }
    match kind {
        ImportKind::File => {
            if !path.is_file() {
                return Err("unreadable");
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if !ALLOWED_IMPORT_FILE_EXTENSIONS.contains(&ext.as_str()) {
                return Err("unreadable");
            }
        }
        ImportKind::Folder => {
            if !path.is_dir() {
                return Err("unreadable");
            }
        }
    }
    Ok(full.to_owned())
}

pub(crate) fn parse_import_response(
    _pending: &PendingImport,
    result: Result<Value, String>,
) -> ImportOutcome {
    let value = match result {
        Ok(v) => v,
        Err(code) => return ImportOutcome::Error(code),
    };
    let Ok(payload) = serde_json::from_value::<ImportPayload>(value) else {
        return ImportOutcome::Error("invalid_response".into());
    };
    match payload {
        ImportPayload::Imported { id } => {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return ImportOutcome::Error("invalid_response".into());
            }
            ImportOutcome::Imported {
                id: trimmed.to_owned(),
            }
        }
        ImportPayload::Failed { reason } => ImportOutcome::Failed { reason },
    }
}

pub(crate) fn import_failure_label(reason: &str, t: Theme) -> &'static str {
    match reason {
        "no_index" => t.tr(
            "That folder has no index.html or canvas.json entry file.",
            "所选文件夹中未找到 index.html 或 canvas.json 入口文件。",
        ),
        "too_large" => t.tr(
            "The selected file or folder exceeds the artifact size limit.",
            "所选文件或文件夹超过了产物大小上限。",
        ),
        "too_many" => t.tr(
            "The selected folder contains too many files to import as one artifact.",
            "所选文件夹包含的文件数量过多，无法导入为单个产物。",
        ),
        "bad_name" => t.tr(
            "The selected path contains invalid or unsupported file names.",
            "所选路径包含无效或不受支持的文件名。",
        ),
        "not_utf8" => t.tr(
            "The HTML file must be UTF-8 encoded text.",
            "导入的 HTML 文件必须是 UTF-8 编码文本。",
        ),
        "bad_canvas" => t.tr(
            "The folder's canvas.json could not be validated.",
            "文件夹中的 canvas.json 校验失败。",
        ),
        "unreadable" => t.tr(
            "Could not read the selected file or folder. Supported files: HTML, Excel, CSV, PowerPoint.",
            "无法读取所选文件或文件夹。支持导入 HTML、Excel、CSV、PowerPoint 或含 index.html 的文件夹。",
        ),
        _ => t.tr(
            "Artifact import is unavailable on this host right now.",
            "当前宿主暂不可用，无法导入产物。",
        ),
    }
}

impl Workbench {
    /// Opens the native file or folder picker and imports the chosen HTML/Office file or HTML
    /// folder as a real Kettu artifact via `AgentHost.artifactImport`.
    pub(crate) fn pick_and_import_live_artifact(
        &mut self,
        kind: ImportKind,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.live_artifacts.import_in_flight.is_some()
        {
            if self.is_remote_workspace() {
                self.notice(
                    self.theme.tr(
                        "Importing local files is only available in local workspaces.",
                        "仅本机工作区支持从本地磁盘导入产物。",
                    ),
                    cx,
                );
                cx.notify();
            }
            return;
        }
        let t = self.theme;
        let prompt = match kind {
            ImportKind::File => t.tr("Import HTML, Excel, CSV, or PowerPoint", "导入文件为产物"),
            ImportKind::Folder => t.tr("Import folder with index.html", "导入文件夹为产物"),
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: kind == ImportKind::File,
            directories: kind == ImportKind::Folder,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        let row_id = self.active;

        cx.spawn(async move |this, cx| {
            let chosen = match picker.await {
                Ok(Ok(Some(mut paths))) if !paths.is_empty() => paths.remove(0),
                _ => return,
            };
            let validated = cx
                .background_executor()
                .spawn(async move { validate_import_source_path(&chosen, kind) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.live.is_none() || !app.services_ready() || app.active != row_id {
                    return;
                }
                let path_str = match validated {
                    Ok(p) => p,
                    Err(reason) => {
                        app.notice(import_failure_label(reason, app.theme), cx);
                        cx.notify();
                        return;
                    }
                };
                let mut payload = serde_json::Map::new();
                payload.insert("action".into(), json!("import"));
                payload.insert("path".into(), json!(path_str));
                if let Some(proj) = project.filter(|p| !p.trim().is_empty()) {
                    payload.insert("project".into(), json!(proj));
                } else {
                    payload.insert("project".into(), Value::Null);
                }
                if let Some(token) =
                    app.send_service("artifacts", row_id, Value::Object(payload), cx)
                {
                    app.live_artifacts.import_in_flight = Some(PendingImport { token, row_id });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn handle_live_import_outcome(
        &mut self,
        outcome: ImportOutcome,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match outcome {
            ImportOutcome::Stale => {}
            ImportOutcome::Imported { id } => {
                self.notice(t.tr("Imported artifact.", "已成功导入产物。"), cx);
                self.live_artifacts.dirty = true;
                self.ensure_live_artifacts_loaded(cx);
                if self.page == Page::Artifacts {
                    self.open_live_artifact(id, cx);
                }
            }
            ImportOutcome::Failed { reason } => {
                self.notice(import_failure_label(&reason, t), cx);
            }
            ImportOutcome::Error(code) => {
                self.notice(artifact_error_label(&code, t), cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_import_source_files_and_folders() {
        let dir =
            std::env::temp_dir().join(format!("kettu-art-import-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let html = dir.join("index.html");
        let exe = dir.join("bad.exe");
        std::fs::write(&html, "<!doctype html><html></html>").unwrap();
        std::fs::write(&exe, b"MZ").unwrap();

        assert!(validate_import_source_path(&html, ImportKind::File).is_ok());
        assert!(validate_import_source_path(&dir, ImportKind::Folder).is_ok());
        assert_eq!(
            validate_import_source_path(&exe, ImportKind::File),
            Err("unreadable")
        );
        assert_eq!(
            validate_import_source_path(Path::new("relative/index.html"), ImportKind::File),
            Err("bad_name")
        );
        assert_eq!(
            validate_import_source_path(&dir.join("..").join("index.html"), ImportKind::File),
            Err("bad_name")
        );

        let _ = std::fs::remove_file(&html);
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn parses_import_responses_for_success_and_failure() {
        let pending = PendingImport {
            token: 5,
            row_id: 0,
        };
        assert_eq!(
            parse_import_response(
                &pending,
                Ok(
                    json!({ "action": "import", "status": "imported", "id": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3" })
                )
            ),
            ImportOutcome::Imported {
                id: "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into()
            }
        );
        assert_eq!(
            parse_import_response(
                &pending,
                Ok(json!({ "action": "import", "status": "failed", "reason": "no_index" }))
            ),
            ImportOutcome::Failed {
                reason: "no_index".into()
            }
        );
        assert_eq!(
            parse_import_response(&pending, Err("operation_restricted".into())),
            ImportOutcome::Error("operation_restricted".into())
        );
    }
}
