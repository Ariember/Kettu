//! Project metadata is independent of the active session and its replica.
mod meta;
use super::Live;
use crate::{Workbench, host::Request};
use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

// An omitted pinnedAt means the host cannot pin projects. Only an explicit
// null can acknowledge an unpin.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum Pin {
    At(u64),
    Unpinned,
    #[default]
    #[serde(skip)]
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectRepository {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub git: bool,
    #[serde(default)]
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SuggestedFolder {
    pub path: String,
    pub name: String,
}

pub(crate) fn is_windows_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || value.starts_with(r"\\")
        || value.contains('\\')
}

pub(crate) fn compare_path_key(value: &str) -> String {
    let trimmed = value.trim();
    let normalized = if trimmed == "/" {
        trimmed
    } else {
        let bytes = trimmed.as_bytes();
        if bytes.len() <= 3
            && bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
        {
            trimmed
        } else {
            trimmed.trim_end_matches(['/', '\\'])
        }
    };
    if is_windows_path(normalized) {
        normalized.replace('/', "\\").to_ascii_lowercase()
    } else {
        normalized.to_owned()
    }
}

pub(crate) fn same_project_path(a: &str, b: &str) -> bool {
    if a.trim().is_empty() || b.trim().is_empty() {
        return false;
    }
    compare_path_key(a) == compare_path_key(b)
}

#[derive(Deserialize)]
pub(crate) struct Project {
    pub path: String,
    pub name: String,
    #[serde(default, rename = "customName")]
    pub custom_name: bool,
    pub missing: bool,
    #[serde(default)]
    pub git: bool,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default, rename = "missingFolders")]
    pub missing_folders: Vec<String>,
    #[serde(default)]
    pub repositories: Vec<ProjectRepository>,
    #[serde(default, rename = "ignoreRepositories")]
    pub ignore_repositories: Vec<String>,
    #[serde(default, rename = "suggestedFolders")]
    pub suggested_folders: Vec<SuggestedFolder>,
    handle: Option<String>,
    #[serde(default, rename = "pinnedAt")]
    pin: Pin,
}

impl Project {
    pub(crate) fn supports_pin(&self) -> bool {
        self.pin != Pin::Unsupported
    }

    pub(crate) fn pinned_at(&self) -> Option<u64> {
        match self.pin {
            Pin::At(time) => Some(time),
            _ => None,
        }
    }

    pub(crate) fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    /// All source folders associated with this project, primary folder first, matching
    /// upstream `projectFolders(project)`.
    pub(crate) fn all_folders(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.folders.len().max(1));
        if !self.path.is_empty() {
            out.push(self.path.as_str());
        }
        for folder in &self.folders {
            if !folder.is_empty()
                && !out
                    .iter()
                    .any(|existing| same_project_path(existing, folder))
            {
                out.push(folder.as_str());
            }
        }
        out
    }

    /// Additional source folders (`addedFolders`) excluding the primary project path.
    pub(crate) fn added_folders(&self) -> Vec<&str> {
        self.all_folders()
            .into_iter()
            .filter(|folder| !same_project_path(folder, &self.path))
            .collect()
    }

    /// Whether a specific source folder of this project is currently missing on disk.
    pub(crate) fn is_folder_missing(&self, folder: &str) -> bool {
        if same_project_path(folder, &self.path) {
            return self.missing;
        }
        self.missing_folders
            .iter()
            .any(|missing| same_project_path(missing, folder))
    }

    pub(crate) fn missing_added_folder_count(&self) -> usize {
        self.added_folders()
            .into_iter()
            .filter(|folder| self.is_folder_missing(folder))
            .count()
    }

    /// Whether `folder` is the project's primary path or one of its added folders.
    #[allow(dead_code)]
    pub(crate) fn owns_folder(&self, folder: &str) -> bool {
        self.all_folders()
            .into_iter()
            .any(|candidate| same_project_path(candidate, folder))
    }

    pub(crate) fn has_git_repository(&self) -> bool {
        self.git || self.repositories.iter().any(|repo| repo.git)
    }

    fn valid(&self) -> bool {
        !self.path.is_empty()
            && self
                .handle
                .as_ref()
                .is_none_or(|handle| !handle.is_empty() && handle.len() <= 64)
            && self.pinned_at().is_none_or(|time| time < 1_u64 << 53)
            && self.folders.len() <= 64
            && self
                .folders
                .iter()
                .all(|f| !f.is_empty() && !f.chars().any(char::is_control))
            && self.missing_folders.len() <= 64
            && self
                .missing_folders
                .iter()
                .all(|f| !f.is_empty() && !f.chars().any(char::is_control))
    }
}

#[derive(Clone)]
pub(crate) struct PinTarget {
    path: String,
    handle: String,
    before: Pin,
}

impl PinTarget {
    fn matches(&self, project: &Project) -> bool {
        self.path == project.path && project.handle.as_ref() == Some(&self.handle)
    }

    fn request(&self) -> Value {
        json!({"action":"pin", "handle":self.handle, "pinned":self.before == Pin::Unpinned})
    }
}

#[derive(Deserialize)]
struct Reply {
    action: String,
    project: Project,
}

impl Live {
    pub(super) fn update_project_catalog(
        &mut self,
        projects: Vec<Project>,
    ) -> Result<(), &'static str> {
        let mut paths = HashSet::new();
        let mut handles = HashSet::new();
        for p in &projects {
            if !p.valid()
                || !paths.insert(&p.path)
                || p.handle.as_ref().is_some_and(|h| !handles.insert(h))
            {
                return Err("invalid_request");
            }
        }
        self.project_pins.clear();
        self.projects = projects;
        Ok(())
    }

    fn validate_add_project<F>(&self, project: &Project, mut ignore: F) -> Result<(), &'static str>
    where
        F: FnMut(&str) -> bool,
    {
        if !project.valid()
            || self.projects.iter().any(|p| {
                p.path != project.path
                    && !ignore(&p.path)
                    && p.handle.is_some()
                    && p.handle == project.handle
            })
        {
            return Err("invalid_request");
        }
        Ok(())
    }

    fn insert_validated_project(&mut self, project: Project) {
        self.project_pins
            .retain(|_, target| target.path != project.path);
        self.projects.retain(|p| p.path != project.path);
        self.projects.insert(0, project);
    }

    pub(crate) fn add_project(&mut self, project: Project) -> Result<(), &'static str> {
        self.validate_add_project(&project, |_| false)?;
        self.insert_validated_project(project);
        Ok(())
    }

    pub(crate) fn remove_project(&mut self, path: &str) {
        self.project_pins.retain(|_, target| target.path != path);
        self.projects.retain(|p| p.path != path);
    }

    pub(crate) fn project(&self, path: &str) -> Option<&Project> {
        self.projects
            .iter()
            .find(|p| same_project_path(&p.path, path))
    }

    /// Finds the project that owns `folder` (primary path preferred, then added folders),
    /// matching upstream `findProjectForPath`. Shared for sidebar, terminal, git, and composer.
    #[allow(dead_code)]
    pub(crate) fn project_for_folder(&self, folder: &str) -> Option<&Project> {
        self.project(folder)
            .or_else(|| self.projects.iter().find(|p| p.owns_folder(folder)))
    }

    /// All source folders for the project owning `path` (primary first).
    #[allow(dead_code)]
    pub(crate) fn project_folders(&self, path: &str) -> Vec<String> {
        if let Some(project) = self.project_for_folder(path) {
            return project
                .all_folders()
                .into_iter()
                .map(str::to_owned)
                .collect();
        }
        if path.trim().is_empty() {
            Vec::new()
        } else {
            vec![path.to_owned()]
        }
    }

    /// Additional source folders (`addedFolders`) for the project owning `path`.
    #[allow(dead_code)]
    pub(crate) fn project_added_folders(&self, path: &str) -> Vec<String> {
        self.project_for_folder(path)
            .map(|project| {
                project
                    .added_folders()
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn project_handle(&self, path: &str) -> Option<&str> {
        self.project(path)?.handle()
    }

    pub(crate) fn mark_project_git(&mut self, path: &str, git: bool) {
        if let Some(project) = self.projects.iter_mut().find(|p| p.path == path) {
            project.git = git;
        }
    }

    pub(crate) fn project_pin_target(&self, path: &str) -> Option<PinTarget> {
        let project = self.project(path)?;
        if !project.supports_pin() {
            return None;
        }
        Some(PinTarget {
            path: project.path.clone(),
            handle: project.handle.clone()?,
            before: project.pin,
        })
    }

    pub(crate) fn project_pin_pending(&self, path: &str) -> bool {
        self.project_pins.values().any(|target| target.path == path)
    }

    fn can_change_pin(&self, target: &PinTarget) -> bool {
        !self.project_pin_pending(&target.path)
            && self
                .project(&target.path)
                .is_some_and(|p| target.matches(p) && target.before == p.pin)
    }

    fn confirm_pin(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Result<Option<Pin>, String> {
        if id != 0 || token == 0 {
            return Ok(None);
        }
        let Some(target) = self.project_pins.remove(&token) else {
            return Ok(None);
        };
        let Some(current) = self
            .projects
            .iter_mut()
            .find(|p| target.matches(p) && p.pin == target.before)
        else {
            return Ok(None);
        };
        let reply: Reply = serde_json::from_value(result?).map_err(|_| "conflict")?;
        if reply.action != "pin"
            || !reply.project.valid()
            || !target.matches(&reply.project)
            || !matches!(
                (target.before, reply.project.pin),
                (Pin::Unpinned, Pin::At(_)) | (Pin::At(_), Pin::Unpinned)
            )
        {
            return Err("conflict".into());
        }
        current.pin = reply.project.pin;
        Ok(Some(current.pin))
    }

    fn disconnect_projects(&mut self) {
        self.startup_project = None;
        self.project_pins.clear();
        for project in &mut self.projects {
            project.handle = None;
        }
    }
}

impl Workbench {
    pub(crate) fn add_live_project_direct(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.send_host(
            Request::AddProject {
                path: path.to_owned(),
            },
            cx,
        ) {
            if !self.live_settings.loaded()
                && let Some(live) = &mut self.live
            {
                live.startup_project = Some((self.active, path.to_owned()));
            }
            self.live_settings.skip_session_restore();
        }
    }

    pub(crate) fn open_live_project(&mut self, path: &str, cx: &mut Context<Self>) {
        // Detection may outlast the folder picker. Only the latest explicit
        // selection belongs to this connection. Never defer an agent request.
        if let Some(live) = &mut self.live
            && live.error.is_none()
            && self
                .host
                .as_ref()
                .is_some_and(|h| !h.ready && !h.disconnected())
        {
            live.startup_project = Some((self.active, path.to_owned()));
            self.live_settings.skip_session_restore();
            cx.notify();
        } else if self.services_ready() && self.request_check_open_project(path.to_owned(), cx) {
            self.live_settings.skip_session_restore();
        } else {
            self.add_live_project_direct(path, cx);
        }
    }

    pub(crate) fn change_project_pin(&mut self, target: &PinTarget, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if !self
            .live
            .as_ref()
            .is_some_and(|live| live.can_change_pin(target))
        {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return;
        }
        let Some(token) = self.send_service("projects", 0, target.request(), cx) else {
            self.notice(
                t.tr("Could not send the pin change.", "未能发送置顶更改。"),
                cx,
            );
            return;
        };
        self.live
            .as_mut()
            .unwrap()
            .project_pins
            .insert(token, target.clone());
        cx.notify();
    }

    pub(crate) fn receive_projects(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        if self.owns_remote_folder_picker_token(id, token) {
            if let Some(project) = self.receive_remote_folder_picker(token, result, cx) {
                let path = project.path.clone();
                if self
                    .live
                    .as_mut()
                    .is_some_and(|live| live.add_project(project).is_ok())
                {
                    self.finish_remote_folder_chosen(path, cx);
                } else {
                    self.notice(
                        self.theme.tr(
                            "Could not add the selected remote folder.",
                            "无法添加所选远端文件夹。",
                        ),
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }
        let is_deep_scan_progress = id == 0
            && token == 0
            && result
                .as_ref()
                .is_ok_and(|data| data["event"] == "deepScanProgress");
        if is_deep_scan_progress || self.owns_worktree_project_token(id, token) {
            self.receive_worktree_project_event(id, token, result, cx);
            return;
        }
        if self.owns_folder_change_event(id, token, &result) {
            self.receive_folder_change_event(id, token, result, cx);
            return;
        }
        let is_pin = id == 0
            && token != 0
            && self
                .live
                .as_ref()
                .is_some_and(|live| live.project_pins.contains_key(&token));
        if is_pin {
            let Some(live) = &mut self.live else { return };
            match live.confirm_pin(id, token, result) {
                Ok(Some(Pin::At(_))) => self.sidebar.pinned_collapsed = false,
                Ok(_) => {}
                Err(_) => self.notice(
                    self.theme.tr(
                        "Could not confirm the project pin. Reconnect to check its status.",
                        "未能确认项目置顶状态，请重新连接后核对。",
                    ),
                    cx,
                ),
            }
            return;
        }
        self.receive_projects_meta(id, token, result, cx);
    }

    pub(crate) fn disconnect_projects(&mut self) {
        if let Some(live) = &mut self.live {
            live.disconnect_projects();
        }
        self.disconnect_remote_folder_picker();
        self.sidebar.disconnect_projects();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, handle: &str, pinned: Value) -> Value {
        json!({
            "path": path, "name": "Same name", "missing": false,
            "handle": handle, "pinnedAt": pinned,
        })
    }

    fn catalog(rows: Vec<Value>) -> Vec<Project> {
        serde_json::from_value(Value::Array(rows)).unwrap()
    }

    fn begin(live: &mut Live, path: &str, token: u32) -> Value {
        let target = live.project_pin_target(path).unwrap();
        assert!(live.can_change_pin(&target));
        let request = target.request();
        live.project_pins.insert(token, target);
        request
    }

    fn ack(project: Value) -> Result<Value, String> {
        Ok(json!({"action": "pin", "project": project}))
    }

    #[test]
    fn reconnect_does_not_replay_a_folder_picked_during_a_failed_start() {
        let mut live = Live {
            startup_project: Some((0, "/chosen".into())),
            ..Live::default()
        };
        live.disconnect_projects();
        live.update_project_catalog(Vec::new()).unwrap();
        assert!(live.startup_project.is_none());
    }

    #[test]
    fn independent_project_pins_wait_for_the_matching_host_reply() {
        let mut live = Live::default();
        live.update_project_catalog(catalog(vec![
            row("/a", "first", json!(null)),
            row("/b", "second", json!(0)),
        ]))
        .unwrap();
        assert_eq!(
            begin(&mut live, "/a", 9),
            json!({"action":"pin", "handle":"first", "pinned":true})
        );
        assert_eq!(
            begin(&mut live, "/b", 10),
            json!({"action":"pin", "handle":"second", "pinned":false})
        );
        assert!(!live.can_change_pin(&live.project_pin_target("/a").unwrap()));
        let reply = ack(row("/a", "first", json!(12)));
        for (id, token) in [(0, 0), (1, 9), (0, 8)] {
            assert_eq!(live.confirm_pin(id, token, reply.clone()), Ok(None));
        }
        assert!(live.project_pin_pending("/a"));
        assert_eq!(live.projects[0].pinned_at(), None);
        assert_eq!(live.projects[1].pinned_at(), Some(0));
        assert_eq!(
            live.confirm_pin(0, 10, ack(row("/b", "second", json!(null)))),
            Ok(Some(Pin::Unpinned))
        );
        assert_eq!(live.confirm_pin(0, 9, reply.clone()), Ok(Some(Pin::At(12))));
        assert_eq!(live.confirm_pin(0, 9, reply), Ok(None));
        assert_eq!(live.projects[0].pinned_at(), Some(12));
        assert_eq!(live.projects[1].pinned_at(), None);
        assert!(live.project_pins.is_empty());
    }

    #[test]
    fn unpin_requires_explicit_null_for_the_same_project_and_connection() {
        let mut live = Live::default();
        let pinned = row("/a", "first", json!(12));
        let mut unsupported = row("/b", "legacy", json!(null));
        unsupported.as_object_mut().unwrap().remove("pinnedAt");
        live.update_project_catalog(catalog(vec![pinned.clone(), unsupported]))
            .unwrap();
        assert!(live.project_pin_target("/b").is_none());
        assert!(live.project_pin_target("/absent").is_none());
        let mut incomplete = pinned.clone();
        incomplete.as_object_mut().unwrap().remove("pinnedAt");
        for reply in [
            Err("request_failed".into()),
            ack(incomplete),
            ack(pinned.clone()),
            ack(row("/other", "first", json!(null))),
            ack(row("/a", "stale", json!(null))),
            ack(row("/a", "first", json!(-1))),
            Ok(json!({"action":"rename", "project":row("/a","first",json!(null))})),
        ] {
            begin(&mut live, "/a", 9);
            assert!(live.confirm_pin(0, 9, reply).is_err());
            assert!(!live.project_pin_pending("/a"));
            assert_eq!(live.projects[0].pinned_at(), Some(12));
        }
    }

    #[test]
    fn readding_a_folder_and_reconnecting_invalidate_old_menu_targets_and_replies() {
        let mut live = Live::default();
        live.update_project_catalog(catalog(vec![row("/a", "first", json!(null))]))
            .unwrap();
        let menu = live.project_pin_target("/a").unwrap();
        begin(&mut live, "/a", 5);
        live.add_project(serde_json::from_value(row("/a", "added", json!(null))).unwrap())
            .unwrap();
        assert!(!live.project_pin_pending("/a"));
        assert_eq!(
            live.confirm_pin(0, 5, ack(row("/a", "first", json!(7)))),
            Ok(None)
        );
        assert!(!live.can_change_pin(&menu));
        assert_eq!(live.projects[0].pinned_at(), None);
        begin(&mut live, "/a", 6);
        live.disconnect_projects();
        assert!(live.projects[0].supports_pin());
        assert!(live.project_pin_target("/a").is_none());
        assert!(!live.project_pin_pending("/a"));
        live.update_project_catalog(catalog(vec![row("/a", "next", json!(8))]))
            .unwrap();
        assert_eq!(
            live.confirm_pin(0, 6, ack(row("/a", "added", json!(7)))),
            Ok(None)
        );
        assert_eq!(live.projects[0].pinned_at(), Some(8));
        for duplicate in [row("/a", "b", json!(9)), row("/b", "next", json!(9))] {
            assert!(
                live.update_project_catalog(catalog(vec![row("/a", "next", json!(8)), duplicate]))
                    .is_err()
            );
        }
    }

    #[test]
    fn multi_root_project_exposes_all_and_added_folders_missing_status_and_lookup() {
        let mut live = Live::default();
        live.update_project_catalog(catalog(vec![
            json!({
                "path": "/work/alpha",
                "name": "Alpha",
                "missing": false,
                "git": false,
                "folders": ["/work/alpha", "/work/shared", "/work/gone"],
                "missingFolders": ["/work/gone"],
                "repositories": [
                    { "path": "/work/alpha", "name": "alpha", "source": "root", "git": false },
                    { "path": "/work/shared", "name": "shared", "source": "added", "git": true }
                ],
                "ignoreRepositories": ["packages/legacy"],
                "suggestedFolders": [{ "path": "/work/docs", "name": "docs" }],
                "handle": "h-alpha",
                "pinnedAt": null
            }),
            json!({
                "path": r"E:\Code\WinApp",
                "name": "WinApp",
                "missing": false,
                "folders": [r"E:\Code\WinApp", r"D:\SharedLib"],
                "handle": "h-win",
                "pinnedAt": null
            }),
        ]))
        .unwrap();

        let alpha = live.project("/work/alpha").expect("alpha");
        assert_eq!(
            alpha.all_folders(),
            vec!["/work/alpha", "/work/shared", "/work/gone"]
        );
        assert_eq!(alpha.added_folders(), vec!["/work/shared", "/work/gone"]);
        assert!(!alpha.is_folder_missing("/work/alpha"));
        assert!(!alpha.is_folder_missing("/work/shared"));
        assert!(alpha.is_folder_missing("/work/gone"));
        assert_eq!(alpha.missing_added_folder_count(), 1);
        assert!(alpha.has_git_repository());
        assert!(alpha.owns_folder("/work/shared/"));

        assert_eq!(
            live.project_for_folder("/work/shared")
                .map(|p| p.path.as_str()),
            Some("/work/alpha")
        );
        assert_eq!(
            live.project_added_folders("/work/shared"),
            vec!["/work/shared".to_owned(), "/work/gone".to_owned()]
        );
        assert_eq!(
            live.project_for_folder(r"d:/sharedlib/")
                .map(|p| p.path.as_str()),
            Some(r"E:\Code\WinApp")
        );
    }
}
