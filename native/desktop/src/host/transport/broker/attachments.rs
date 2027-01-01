//! Native GPUI broker `attachments` service (`stage`, `read`, `update`, `held`, `remove`).
//!
//! Mirrors `AttachmentsService` in `native/desktop/preview/live-attachments.ts` and
//! `resolveWorkspacePath` in `native/desktop/preview/live-workspace-folder.ts`, backed by
//! `kettu_host_core::desktop::attachments` on the locked local profile.
use super::*;
use kettu_host_core::desktop::attachments as core_attachments;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct State {
    staged_by_row: HashMap<usize, HashSet<String>>,
}

impl State {
    pub(super) fn track_staged(&mut self, row_id: usize, attachment_id: String) {
        self.staged_by_row
            .entry(row_id)
            .or_default()
            .insert(attachment_id);
    }

    pub(super) fn untrack_staged(&mut self, attachment_id: &str) {
        self.staged_by_row.retain(|_, ids| {
            ids.remove(attachment_id);
            !ids.is_empty()
        });
    }

    #[allow(dead_code)]
    pub(super) fn detach_row(&mut self, row_id: usize) {
        self.staged_by_row.remove(&row_id);
    }

    #[cfg(test)]
    fn row_tracks(&self, row_id: usize, attachment_id: &str) -> bool {
        self.staged_by_row
            .get(&row_id)
            .is_some_and(|ids| ids.contains(attachment_id))
    }
}

fn is_safe_workspace_project_path(requested: &str) -> bool {
    if requested.is_empty()
        || requested.len() > 32_768
        || requested.starts_with(r"\\")
        || requested.starts_with("//")
        || requested.starts_with(r"\??\")
        || requested.chars().any(char::is_control)
    {
        return false;
    }
    let path = Path::new(requested);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        let b = requested.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
    }
    #[cfg(not(windows))]
    {
        requested.starts_with('/')
    }
}

fn resolve_workspace_project(
    resume: &Resume,
    workspace: &Workspace,
    id: usize,
    requested: Option<&str>,
) -> ResultOf<String> {
    if u32::try_from(id).is_err() {
        return Err("invalid_session_id");
    }
    let requested = requested.ok_or("invalid_path")?;
    if !is_safe_workspace_project_path(requested) {
        return Err("invalid_path");
    }

    let row = resume.rows.get(&id.to_string());
    if row.is_some_and(|binding| binding["op"] == "open") {
        let session = resume.bound(id).ok_or("session_closed")?;
        let scope = workspace.directory.tool_scope(session, resume)?;
        if !workspace::same_workspace_path(requested, &scope.project) {
            return Err("project_unavailable");
        }
        return Ok(scope.project);
    }

    workspace
        .directory
        .available_projects(resume)
        .into_iter()
        .find(|(project_path, _)| workspace::same_workspace_path(project_path, requested))
        .map(|(project_path, _)| project_path)
        .ok_or("project_unavailable")
}

impl Local {
    pub(super) fn attachments_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let _ = responses;
        if u32::try_from(id).is_err() {
            return Err("invalid_request");
        }
        let now = now_ms().max(0) as u64;
        let outcome = core_attachments::service_with_workspace(
            path,
            data,
            |requested| resolve_workspace_project(resume, workspace, id, requested),
            now,
        )?;
        if let Some(staged_id) = outcome.staged_id {
            self.attachments.track_staged(id, staged_id);
        }
        for stale in &outcome.untracked_ids {
            self.attachments.untrack_staged(stale);
        }
        Ok(outcome.reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
    use std::fs;

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn setup_broker(
        tmp: &Path,
    ) -> (
        PathBuf,
        PathBuf,
        Local,
        Resume,
        Workspace,
        Sender<Event>,
        Receiver<Event>,
    ) {
        let profile = tmp.join("profile");
        let project = tmp.join("project");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(project.join("docs")).unwrap();
        let project = fs::canonicalize(&project).unwrap();
        #[cfg(windows)]
        let project = {
            let s = project.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        };
        let profile = fs::canonicalize(&profile).unwrap();
        #[cfg(windows)]
        let profile = {
            let s = profile.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        };

        let local = Local::load(Target::Live { zh: false }, &profile).unwrap();
        let catalog = json!({
            "projects": [{ "path": project, "handle": "p1", "name": "project", "missing": false }],
            "sessions": [
                {
                    "id": "sess-1",
                    "handle": "s1",
                    "projectPath": project,
                    "archivedAt": null,
                    "scratch": false
                },
                {
                    "id": "sess-scratch",
                    "handle": "s2",
                    "projectPath": "",
                    "archivedAt": null,
                    "scratch": true
                }
            ]
        });
        let mut resume = Resume::new(Some(&catalog));
        resume.rows.insert(
            "1".into(),
            json!({ "op": "open", "session": "sess-1", "epoch": 1 }),
        );
        resume.rows.insert(
            "2".into(),
            json!({ "op": "open", "session": "sess-scratch", "epoch": 1 }),
        );
        let (tx, rx) = bounded(16);
        let mut workspace = Workspace::new(&tx, Workspace::terminals(&tx));
        workspace.directory = Directory::from_catalog(&catalog, &resume);
        (profile, project, local, resume, workspace, tx, rx)
    }

    fn file_meta(path: &Path) -> (u64, u64) {
        let meta = fs::metadata(path).unwrap();
        let mtime = meta
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        (meta.len(), mtime)
    }

    #[test]
    fn stage_read_update_held_remove_lifecycle_and_row_tracking() {
        let tmp = tempfile::tempdir().unwrap();
        let (profile, _project, mut local, mut resume, mut workspace, tx, _rx) =
            setup_broker(tmp.path());

        let png_b64 = BASE64_STANDARD.encode(PNG_1X1);
        let thumb_url = format!("data:image/png;base64,{png_b64}");

        // Stage picture on scratch row 2 without needing a project.
        let staged = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({
                    "action": "stage",
                    "selection": {
                        "kind": "picture",
                        "name": "capture.png",
                        "data": png_b64,
                        "thumb": thumb_url,
                    }
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        let att_id = staged["id"].as_str().unwrap().to_owned();
        assert_eq!(staged["type"], "image");
        assert_eq!(staged["name"], "capture.png");
        assert_eq!(staged["mimeType"], "image/png");
        assert_eq!(staged["size"], PNG_1X1.len() as u64);
        assert_eq!(staged["thumb"], thumb_url);
        assert!(staged.get("uri").is_none());
        assert!(local.attachments.row_tracks(2, &att_id));

        // Read back image.
        let read = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({ "action": "read", "id": att_id }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(read["kind"], "image");
        assert_eq!(read["data"], png_b64);

        // Update thumb and verify held.
        let new_thumb = "data:image/png;base64,iVBORw0KGgo=";
        let updated = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({
                    "action": "update",
                    "id": att_id,
                    "thumb": new_thumb,
                    "scaled": null,
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(updated["thumb"], new_thumb);

        let held = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({ "action": "held", "ids": [att_id, "missing-id"] }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(held, json!({ "ids": [att_id] }));

        // Remove and verify untracked + no longer held.
        let removed = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({ "action": "remove", "id": att_id }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(removed, json!({ "id": att_id, "removed": true }));
        assert!(!local.attachments.row_tracks(2, &att_id));

        let held_after = local
            .attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({ "action": "held", "ids": [att_id] }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(held_after, json!({ "ids": [] }));
    }

    #[test]
    fn stage_enforces_workspace_scope_and_blocks_sensitive_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (profile, project, mut local, mut resume, mut workspace, tx, _rx) =
            setup_broker(tmp.path());

        let note = project.join("note.txt");
        let secret = project.join(".env");
        fs::write(&note, "hello workspace").unwrap();
        fs::write(&secret, "API_KEY=secret").unwrap();
        let (note_size, note_mtime) = file_meta(&note);
        let (env_size, env_mtime) = file_meta(&secret);

        // Bound session row 1 can stage a file inside its project.
        let staged = local
            .attachments_service(
                &profile,
                &mut resume,
                1,
                &json!({
                    "action": "stage",
                    "project": project,
                    "selection": {
                        "kind": "file",
                        "path": "note.txt",
                        "size": note_size,
                        "modified": note_mtime,
                    }
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(staged["type"], "file");
        assert_eq!(staged["name"], "note.txt");
        assert_eq!(staged["mimeType"], "text/plain");

        // Sensitive `.env` is blocked before staging.
        assert_eq!(
            local.attachments_service(
                &profile,
                &mut resume,
                1,
                &json!({
                    "action": "stage",
                    "project": project,
                    "selection": {
                        "kind": "file",
                        "path": ".env",
                        "size": env_size,
                        "modified": env_mtime,
                    }
                }),
                &mut workspace,
                &tx,
            ),
            Err("operation_restricted")
        );

        // Scratch session row 2 cannot stage project-relative selections.
        assert_eq!(
            local.attachments_service(
                &profile,
                &mut resume,
                2,
                &json!({
                    "action": "stage",
                    "project": project,
                    "selection": {
                        "kind": "folder",
                        "path": "docs",
                    }
                }),
                &mut workspace,
                &tx,
            ),
            Err("project_unavailable")
        );

        // Unregistered project fails with `project_unavailable` on unbound row 0.
        let unlisted = tmp.path().join("other");
        fs::create_dir_all(&unlisted).unwrap();
        assert_eq!(
            local.attachments_service(
                &profile,
                &mut resume,
                0,
                &json!({
                    "action": "stage",
                    "project": unlisted,
                    "selection": { "kind": "folder", "path": "docs" }
                }),
                &mut workspace,
                &tx,
            ),
            Err("project_unavailable")
        );

        // Revoked open row returns `session_closed`.
        resume.rows.insert(
            "3".into(),
            json!({ "op": "open", "session": "gone-session", "epoch": 1 }),
        );
        assert_eq!(
            local.attachments_service(
                &profile,
                &mut resume,
                3,
                &json!({
                    "action": "stage",
                    "project": project,
                    "selection": { "kind": "folder", "path": "docs" }
                }),
                &mut workspace,
                &tx,
            ),
            Err("session_closed")
        );
    }
}
