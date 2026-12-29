//! A launcher mount requests one small, read-only picture for its actual workspace.
use super::Workbench;
use crate::files_live::ChangeStatus;
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;

struct LauncherTarget {
    workspace: Option<String>,
    session: Option<String>,
}

pub(super) struct CardPreview {
    owner: usize,
    project: String,
    token: Option<u32>,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) failed: bool,
}

impl CardPreview {
    pub(super) fn matches(&self, id: usize, project: &str) -> bool {
        self.owner == id && self.project == project
    }
}

#[derive(Deserialize)]
pub(super) struct Snapshot {
    pub(super) branch: Option<String>,
    pub(super) clean: bool,
    pub(super) roots: Vec<Root>,
    pub(super) changes: Vec<Change>,
}

#[derive(Deserialize)]
pub(super) struct Root {
    pub(super) name: String,
    pub(super) folder: bool,
}

#[derive(Deserialize)]
pub(super) struct Change {
    pub(super) path: String,
    pub(super) status: ChangeStatus,
    pub(super) insertions: Option<usize>,
    pub(super) deletions: Option<usize>,
}

impl Workbench {
    pub(super) fn ensure_launcher_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.services_ready() || self.pane != Some(crate::Pane::Surfaces) {
            self.surfaces.preview = None;
            return;
        }
        let session = &self.sessions[self.active];
        let workspace = session.workspace_folder().filter(|_| {
            self.live.as_ref().is_some_and(|live| {
                live.projects
                    .iter()
                    .any(|p| p.path == session.project && !p.missing)
            })
        });
        let mounted = window.use_keyed_state(("launcher", self.active), cx, |_, _| {
            RefCell::<Option<LauncherTarget>>::default()
        });
        let mut last = mounted.read(cx).borrow_mut();
        let key = session.live.session_key();
        if last.as_ref().is_some_and(|target| {
            target.workspace.as_deref() == workspace && target.session.as_deref() == key
        }) {
            return;
        }
        let workspace = workspace.map(str::to_owned);
        *last = Some(LauncherTarget {
            workspace: workspace.clone(),
            session: key.map(str::to_owned),
        });
        drop(last);
        self.probe_launcher_devices(window, cx);
        self.surfaces.preview = workspace.map(|project| {
            let token = self.send_service(
                "files",
                self.active,
                json!({"action":"launcher","project":project}),
                cx,
            );
            CardPreview {
                owner: self.active,
                project,
                token,
                snapshot: None,
                failed: token.is_none(),
            }
        });
    }

    pub(crate) fn receive_launcher_preview(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(preview) = self
            .surfaces
            .preview
            .as_mut()
            .filter(|p| p.owner == id && p.token == Some(token))
        else {
            return false;
        };
        preview.token = None;
        if id != self.active || self.sessions[id].workspace_folder() != Some(&preview.project) {
            self.surfaces.preview = None;
            return true;
        }
        preview.snapshot = result
            .as_ref()
            .ok()
            .and_then(|value| Snapshot::deserialize(value).ok())
            .filter(|s| {
                s.roots.len() <= 4 && s.changes.len() <= 4 && !(s.clean && !s.changes.is_empty())
            });
        preview.failed = preview.snapshot.is_none();
        cx.notify();
        true
    }
}
