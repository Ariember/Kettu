//! Native GPUI broker adapter for the `admin` service (`harnesses`, `projectConsents`,
//! `allowProjectConsent`, `resetProjectConsent`, `artifactConsents`, `revokeArtifactConsent`,
//! `storageStats`, `storageScan`, `storageClean`) and Settings `archives` (`sessions`
//! `action: "archives"`).
//!
//! Matches `native/desktop/preview/live-admin.ts`, `live-admin-storage.ts`,
//! `live-admin-archives.ts`, and `native/desktop/src/admin_live.rs`.
use super::*;
use kettu_host_core::desktop::admin as core_admin;

#[derive(Default)]
pub(super) struct State {
    inner: core_admin::Admin,
}

impl State {
    pub(super) fn owns_archive_request(&self, data: &Value) -> bool {
        self.inner.archives.owns_request(data)
    }
}

fn archived_projects_map(archives: &Management) -> HashMap<String, (u64, String)> {
    let Ok(val) = serde_json::to_value(archives) else {
        return HashMap::new();
    };
    let Some(map) = val.get("archivedProjects").and_then(Value::as_object) else {
        return HashMap::new();
    };
    let mut out = HashMap::with_capacity(map.len());
    for (path, entry) in map {
        if let Some(arr) = entry.as_array()
            && arr.len() == 2
            && let (Some(at), Some(handle)) = (arr[0].as_u64(), arr[1].as_str())
        {
            out.insert(path.clone(), (at, handle.to_owned()));
        }
    }
    out
}

fn random_session_handle(existing: &[(String, String)]) -> ResultOf<String> {
    let mut bytes = [0u8; 16];
    for _ in 0..8 {
        getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let candidate = format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
            bytes[8],
            bytes[9],
            bytes[10],
            bytes[11],
            bytes[12],
            bytes[13],
            bytes[14],
            bytes[15],
        );
        if !existing.iter().any(|(_, h)| h == &candidate) {
            return Ok(candidate);
        }
    }
    Err("request_failed")
}

fn project_restored_summaries(
    catalog_frame: &Value,
    restored_ids: &[String],
    sessions: &mut Vec<(String, String)>,
) -> ResultOf<Vec<Value>> {
    if restored_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = catalog_frame
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("snapshot_failed")?;
    let mut out = Vec::with_capacity(restored_ids.len());
    for target_id in restored_ids {
        let Some(row) = rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(target_id.as_str()))
        else {
            return Err("snapshot_failed");
        };
        let handle = if let Some((_, existing)) = sessions.iter().find(|(id, _)| id == target_id) {
            existing.clone()
        } else {
            let fresh = row
                .get("handle")
                .and_then(Value::as_str)
                .filter(|h| !h.is_empty() && !sessions.iter().any(|(_, cur)| cur == h))
                .map(str::to_owned)
                .map(Ok)
                .unwrap_or_else(|| random_session_handle(sessions))?;
            sessions.push((target_id.clone(), fresh.clone()));
            fresh
        };
        let mut summary = row.clone();
        summary["handle"] = json!(handle);
        out.push(summary);
    }
    Ok(out)
}

impl Local {
    pub(super) fn admin_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        _id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or("invalid_request")?;
        let now = now_ms() as u64;

        match action {
            "harnesses" => core_admin::harnesses::handle(path, &self.registered_agents(), data),
            "projectConsents"
            | "allowProjectConsent"
            | "resetProjectConsent"
            | "artifactConsents"
            | "revokeArtifactConsent" => {
                // Local desktop broker grants local project approval; never taken from request data.
                let (reply, artifact_events) =
                    self.admin.inner.consents.handle(path, data, true)?;
                if !artifact_events.is_empty() {
                    services::notify(responses, "artifacts", artifact_events)?;
                }
                Ok(reply)
            }
            "storageStats" | "storageScan" | "storageClean" => {
                let (reply, rebuilt_search) = self.admin.inner.storage.handle(path, data, now)?;
                if rebuilt_search {
                    self.search.invalidate();
                }
                Ok(reply)
            }
            "archives" => {
                // Preserve Cmd+K read-only search grants when the request targets a grant
                // owned by `self.search` rather than the Settings archived library.
                if !self.admin.owns_archive_request(data) && self.search.owns_archive_request(data)
                {
                    return self.search.archive_request(path, data, now);
                }
                let archived_projects = archived_projects_map(&resume.archives);
                let locale = self.locale();
                let busy = self.turns.busy();
                let mut outcome = self.admin.inner.archives.handle(
                    path,
                    data,
                    &resume.projects,
                    &archived_projects,
                    locale,
                    now,
                    busy,
                )?;
                if matches!(
                    data["request"].as_str(),
                    Some(
                        "list"
                            | "project"
                            | "reviewProject"
                            | "removeProject"
                            | "group"
                            | "review"
                            | "delete"
                            | "restore"
                            | "cancel"
                    )
                ) {
                    self.search.invalidate();
                }
                for (target, event) in outcome.events {
                    services::notify(responses, target, vec![event])?;
                }
                if outcome.project_removed {
                    // Refresh archived project handles stored inside Management.
                    let _ = resume.archives.projects(
                        path,
                        &json!({"action": "list"}),
                        &resume.projects,
                        now,
                    );
                }
                if outcome.directory_mutated {
                    self.worktrees.clear_views();
                    let revoke = data["request"] == "delete" || data["request"] == "removeProject";
                    let catalog_frame = self.refresh_directory(path, resume, workspace, revoke);
                    if !outcome.restored_user_ids.is_empty() {
                        let restored = project_restored_summaries(
                            &catalog_frame,
                            &outcome.restored_user_ids,
                            &mut resume.sessions,
                        )?;
                        outcome.reply["restored"] = Value::Array(restored);
                    }
                }
                Ok(outcome.reply)
            }
            _ => Err("invalid_request"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_local(profile: &Path) -> Local {
        Local::load(Target::Live { zh: false }, profile).expect("load local broker")
    }

    #[test]
    fn admin_service_validates_actions_and_enforces_consent_and_storage_contracts() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("Oinas");
        std::fs::create_dir_all(profile.join("state")).unwrap();
        std::fs::write(profile.join("gpui-lock.sqlite"), b"").unwrap();
        let mut local = test_local(&profile);
        std::fs::create_dir_all(profile.join("Cache")).unwrap();
        std::fs::write(profile.join("Cache").join("item.bin"), b"hello-cache").unwrap();
        std::fs::write(
            profile.join("state").join("threads.db"),
            b"protected-history-bytes",
        )
        .unwrap();
        let mut resume = Resume::new(None);
        let (tx, _rx) = bounded(16);
        let terminals = Workspace::terminals(&tx);
        let mut workspace = Workspace::new(&tx, terminals);

        // Unknown action and unexpected fields are rejected cleanly.
        assert_eq!(
            local.admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "unknown"}),
                &mut workspace,
                &tx,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            local.admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "harnesses", "extra": true}),
                &mut workspace,
                &tx,
            ),
            Err("unexpected_field")
        );

        // Harnesses returns a valid list without fake-agent.
        let harnesses = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "harnesses"}),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(harnesses["action"], "harnesses");
        assert!(
            !harnesses["programs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "fake-agent")
        );

        // Storage scan -> clean cleans Cache while preserving threads.db.
        let scan = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "storageScan"}),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(scan["action"], "storageScan");
        assert_eq!(scan["revision"], 1);
        let cleaned = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({
                    "action": "storageClean",
                    "categories": ["caches"],
                    "confirmed": true,
                    "expectedRevision": 1,
                    "expectedBytes": 11,
                    "expectedFileCount": 1
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(cleaned["action"], "storageClean");
        assert_eq!(cleaned["revision"], 2);
        assert_eq!(cleaned["result"]["freedBytes"], 11);
        assert_eq!(
            std::fs::read(profile.join("state").join("threads.db")).unwrap(),
            b"protected-history-bytes"
        );
    }

    #[test]
    fn missing_restored_session_is_not_reported_as_success() {
        let mut sessions = Vec::new();
        let ids = vec!["s-1".to_owned()];
        for catalog in [Value::Null, json!({"sessions":[]})] {
            assert_eq!(
                project_restored_summaries(&catalog, &ids, &mut sessions),
                Err("snapshot_failed")
            );
            assert!(sessions.is_empty());
        }
    }

    #[test]
    fn admin_service_routes_archives_and_restores_user_sessions_with_handles() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("Oinas");
        let state_dir = profile.join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(profile.join("gpui-lock.sqlite"), b"").unwrap();
        let proj_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let proj_path = proj_dir.to_string_lossy().to_string();

        std::fs::write(
            state_dir.join("projects.json"),
            json!({"version":1,"projects":[{"path":proj_path,"name":"Repo","addedAt":500,"lastOpenedAt":2000}]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            state_dir.join("sessions.json"),
            json!({
                "version": 1,
                "sessions": [{
                    "id": "s-1",
                    "origin": "user",
                    "agentId": "codex",
                    "acpSessionId": "",
                    "parentId": null,
                    "lastViewedAt": 2000,
                    "description": null,
                    "branch": null,
                    "projectPath": proj_path,
                    "title": "Archived chat",
                    "status": "closed",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "archivedAt": 3000
                }]
            })
            .to_string(),
        )
        .unwrap();

        let mut local = test_local(&profile);
        let mut resume = Resume::new(None);
        resume.projects.push((proj_path, "proj-h1".to_owned()));
        let (tx, _rx) = bounded(16);
        let terminals = Workspace::terminals(&tx);
        let mut workspace = Workspace::new(&tx, terminals);

        assert!(catalog::catalog(&profile).is_ok());
        let listed = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({
                    "action": "archives",
                    "request": "list",
                    "query": "",
                    "project": 0,
                    "agent": 0,
                    "more": false,
                    "revision": 0
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        let key = listed["items"][0]["key"].as_u64().unwrap();
        let restored = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({
                    "action": "archives",
                    "request": "restore",
                    "revision": 1,
                    "keys": [key],
                    "confirmed": true
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(restored["action"], "archives");
        assert_eq!(restored["request"], "restore");
        assert_eq!(restored["done"], json!([key]));
        assert_eq!(restored["restored"].as_array().unwrap().len(), 1);
        assert_eq!(restored["restored"][0]["id"], "s-1");
        assert!(resume.has_session("s-1"));
    }

    #[test]
    fn admin_service_hands_off_search_archive_grants_and_invalidates_on_settings_list() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("Oinas");
        let state_dir = profile.join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(profile.join("gpui-lock.sqlite"), b"").unwrap();
        let proj_dir = tmp.path().join("repo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let proj_path = proj_dir.to_string_lossy().to_string();

        std::fs::write(
            state_dir.join("projects.json"),
            json!({"version":1,"projects":[{"path":proj_path,"name":"Repo","addedAt":500,"lastOpenedAt":2000}]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            state_dir.join("sessions.json"),
            json!({
                "version": 1,
                "sessions": [{
                    "id": "s-arch-1",
                    "origin": "user",
                    "agentId": "codex",
                    "acpSessionId": "acp-arch-1",
                    "parentId": null,
                    "lastViewedAt": 2000,
                    "description": null,
                    "branch": null,
                    "projectPath": proj_path,
                    "title": "Archived needle chat",
                    "status": "closed",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "archivedAt": 3000
                }]
            })
            .to_string(),
        )
        .unwrap();

        let mut local = test_local(&profile);
        let mut resume = Resume::new(None);
        resume.projects.push((proj_path, "proj-h1".to_owned()));
        let (tx, _rx) = bounded(16);
        let terminals = Workspace::terminals(&tx);
        let mut workspace = Workspace::new(&tx, terminals);
        let now = now_ms() as u64;

        let found = local
            .search
            .service(
                &profile,
                &json!({"action": "search", "query": "Archived needle", "includeArchived": true}),
                None,
                &resume.sessions,
                now,
            )
            .unwrap();
        let rev = found["archives"]["revision"].as_u64().unwrap();
        let key = found["archives"]["items"][0]["key"].as_u64().unwrap();
        assert!(local.search.has_archive_grants());
        assert!(local.search.owns_archive_request(
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": false}),
        ));

        // Read routes to the native search archive grant handler; exhausted older read fails closed.
        let page = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": false}),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(page["action"], "archives");
        assert_eq!(page["request"], "read");
        assert_eq!(page["key"], json!(key));
        assert_eq!(page["revision"], json!(rev));
        assert_eq!(page["more"], json!(false));

        assert_eq!(
            local.admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": true}),
                &mut workspace,
                &tx,
            ),
            Err("operation_restricted")
        );

        // Mutating requests against a search-issued grant are denied.
        assert_eq!(
            local.admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "restore", "revision": rev, "keys": [key], "confirmed": true}),
                &mut workspace,
                &tx,
            ),
            Err("operation_restricted")
        );

        // Cancel routes to search grants and invalidates stale handles.
        let cancelled = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "cancel", "revision": rev}),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(cancelled["request"], "cancel");
        assert!(!local.search.has_archive_grants());
        assert_eq!(
            local.admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": false}),
                &mut workspace,
                &tx,
            ),
            Err("conflict")
        );

        // Re-mint search grant, then open Settings > Archived: hands off to core_admin and invalidates search grants.
        let found2 = local
            .search
            .service(
                &profile,
                &json!({"action": "search", "query": "Archived needle", "includeArchived": true}),
                None,
                &resume.sessions,
                now,
            )
            .unwrap();
        let rev2 = found2["archives"]["revision"].as_u64().unwrap();
        let key2 = found2["archives"]["items"][0]["key"].as_u64().unwrap();
        assert!(local.search.has_archive_grants());

        let listed = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({
                    "action": "archives",
                    "request": "list",
                    "query": "",
                    "project": 0,
                    "agent": 0,
                    "more": false,
                    "revision": 0
                }),
                &mut workspace,
                &tx,
            )
            .unwrap();
        assert_eq!(listed["request"], "list");
        assert!(!local.search.has_archive_grants());

        // Stale search handle cannot be read after Settings archived manager takes over.
        let stale_err = local
            .admin_service(
                &profile,
                &mut resume,
                0,
                &json!({"action": "archives", "request": "read", "revision": rev2, "key": key2, "older": false}),
                &mut workspace,
                &tx,
            )
            .unwrap_err();
        assert!(matches!(stale_err, "operation_restricted" | "conflict"));
    }
}
