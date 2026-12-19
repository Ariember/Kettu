//! Obtain paths from the native picker, preview the selection, then transfer
//! one item at a time. Raw paths never leave the picker process.
use super::{
    Browser, Intent, Notice, Phase, Progress, Scope,
    local::{self, Failure, Upload},
};
use crate::Workbench;
use gpui::{Context, PathPromptOptions};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

#[derive(Clone)]
pub(super) enum Delivery {
    Send(Upload),
    Save {
        index: Option<usize>,
        destination: PathBuf,
        name: String,
    },
}

impl Delivery {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Send(upload) => &upload.name,
            Self::Save { name, .. } => name,
        }
    }

    fn command(&self, revision: Option<u64>) -> Option<(&'static str, Value)> {
        let mut body = json!({"confirmed":true});
        if let Some(value) = revision {
            body["revision"] = json!(value)
        }
        let op = match self {
            Self::Send(upload) => {
                body["name"] = json!(upload.name);
                body["bytes"] = json!(upload.bytes);
                "prepare"
            }
            Self::Save { index, .. } => {
                revision?;
                if let Some(value) = index {
                    body["index"] = json!(value)
                }
                "download"
            }
        };
        Some((op, body))
    }
}

pub(super) struct Batch {
    pub(super) items: Vec<Delivery>,
    pub(super) cursor: usize,
    pub(super) progress: Option<Progress>,
    error: Option<Notice>,
}

impl Batch {
    pub(super) fn new(items: Vec<Delivery>) -> Self {
        Self {
            items,
            cursor: 0,
            progress: None,
            error: None,
        }
    }
    fn current(&self) -> Option<&Delivery> {
        self.items.get(self.cursor)
    }

    fn matches(&self, ticket: &str) -> bool {
        self.progress.as_ref().is_some_and(|p| p.ticket == ticket)
    }

    fn accepts(&self, progress: &Progress) -> bool {
        if progress.ticket.is_empty()
            || progress.ticket.len() > 64
            || progress.bytes > local::LIMIT
            || progress
                .total
                .is_some_and(|total| total > local::LIMIT || total < progress.bytes)
        {
            return false;
        }
        if let Some(old) = &self.progress
            && (old.ticket != progress.ticket || old.bytes > progress.bytes)
        {
            return false;
        }
        match self.current() {
            Some(Delivery::Send(item)) => {
                progress.phase != Phase::Save
                    && (progress.phase != Phase::Stage || self.progress.is_none())
                    && progress.total == Some(item.bytes)
            }
            Some(Delivery::Save { .. }) => !matches!(progress.phase, Phase::Stage | Phase::Done),
            None => false,
        }
    }
}

impl Browser {
    fn ticket(&self, ticket: &str) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(|transfer| transfer.matches(ticket))
    }
}

impl Workbench {
    pub(super) fn files_pick_uploads(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if !dialog.can_leave_selection(cx)
            || dialog.browse && !dialog.folder.as_ref().is_some_and(|folder| folder.writable)
        {
            return;
        }
        dialog.picking = true;
        dialog.notice = None;
        let scope = dialog.scope.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_executor()
                        .spawn(async move {
                            paths
                                .into_iter()
                                .map(|p| Upload::prepare(p).map(Delivery::Send))
                                .collect::<Result<Vec<_>, _>>()
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(Vec::new()),
                _ => Err(Failure::Picker),
            };
            let _ = view.update(cx, |app, cx| app.files_picked(&scope, result, cx));
        })
        .detach();
        cx.notify();
    }

    pub(super) fn files_pick_destination(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        if !dialog.can_leave_selection(cx) {
            return;
        }
        let Some(dir) = &dialog.folder else { return };
        let (name, archive) = if let Some(index) = index {
            let Some(entry) = dir
                .entries
                .get(index)
                .filter(|e| e.readable && !e.protected)
            else {
                return;
            };
            if entry.kind == super::Kind::File && entry.size > local::LIMIT {
                dialog.notice = Some(Notice::Failure(Failure::Oversize));
                cx.notify();
                return;
            }
            (entry.name.clone(), entry.kind == super::Kind::Dir)
        } else {
            (
                dir.folder
                    .rsplit(['\\', '/'])
                    .find(|s| !s.is_empty())
                    .unwrap_or("archive")
                    .to_owned(),
                true,
            )
        };
        let Some(home) = std::env::home_dir() else {
            dialog.notice = Some(Notice::Failure(Failure::Picker));
            cx.notify();
            return;
        };
        dialog.picking = true;
        dialog.notice = None;
        let scope = dialog.scope.clone();
        let picker = cx.prompt_for_new_path(&home, Some(&local::suggestion(&name, archive)));
        cx.spawn(async move |view, cx| {
            let result = match picker.await {
                Ok(Ok(Some(destination))) => Ok(vec![Delivery::Save {
                    index,
                    destination,
                    name,
                }]),
                Ok(Ok(None)) => Ok(Vec::new()),
                _ => Err(Failure::Picker),
            };
            let _ = view.update(cx, |app, cx| app.files_picked(&scope, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn files_picked(
        &mut self,
        scope: &Scope,
        result: Result<Vec<Delivery>, Failure>,
        cx: &mut Context<Self>,
    ) {
        if !self.files_current(scope) {
            return;
        }
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        dialog.picking = false;
        match result {
            Ok(items) if !items.is_empty() => dialog.intent = Some(Intent::Delivery(items)),
            Ok(_) => {}
            Err(error) => dialog.failed(Notice::Failure(error)),
        }
        cx.notify();
    }

    pub(super) fn files_next_delivery(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        let revision = dialog.folder.as_ref().map(|folder| folder.revision);
        let Some((op, body)) = dialog
            .transfer
            .as_ref()
            .and_then(Batch::current)
            .and_then(|item| item.command(revision))
        else {
            dialog.failed(Notice::Remote("conflict"));
            cx.notify();
            return;
        };
        dialog.notice = None;
        self.request_computer_files(op, body, cx);
    }

    pub(super) fn files_progress(&mut self, progress: Progress, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        let Some(batch) = dialog.transfer.as_mut() else {
            return;
        };
        if !batch.accepts(&progress) {
            dialog.failed(Notice::Remote("conflict"));
            return;
        }
        let scope = dialog.scope.clone();
        let ticket = progress.ticket.clone();
        let phase = progress.phase;
        let bytes = progress.bytes;
        let directory = progress.directory.clone();
        batch.progress = Some(progress);
        match phase {
            Phase::Running => {
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let _ = view.update(cx, |app, cx| {
                        if app.files_current(&scope)
                            && app
                                .live_hosts
                                .files
                                .dialog
                                .as_ref()
                                .is_some_and(|dialog| dialog.ticket(&ticket))
                        {
                            app.request_computer_files("status", json!({"ticket":ticket}), cx);
                        }
                    });
                })
                .detach();
            }
            Phase::Stage | Phase::Save => {
                let Some(directory) = directory else {
                    batch.error = Some(Notice::Failure(Failure::Invalid));
                    self.request_computer_files("release", json!({"ticket":ticket}), cx);
                    return;
                };
                let Some(item) = batch.current().cloned() else {
                    return;
                };
                let stop = dialog.stop.clone();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            match item {
                                Delivery::Send(upload) => upload.stage(&directory, &stop),
                                Delivery::Save { destination, .. } => {
                                    local::save(&directory, &destination, bytes, &stop)
                                }
                            }
                        })
                        .await;
                    let _ = view.update(cx, |app, cx| {
                        if !app.files_current(&scope) {
                            return;
                        }
                        let Some(batch) = app
                            .live_hosts
                            .files
                            .dialog
                            .as_mut()
                            .and_then(|d| d.transfer.as_mut())
                        else {
                            return;
                        };
                        if !batch.matches(&ticket) {
                            return;
                        }
                        if let Err(error) = result {
                            batch.error = Some(Notice::Failure(error));
                        } else if phase == Phase::Stage {
                            app.request_computer_files(
                                "start",
                                json!({"ticket":ticket,"confirmed":true}),
                                cx,
                            );
                            return;
                        }
                        app.request_computer_files("release", json!({"ticket":ticket}), cx);
                    });
                })
                .detach();
            }
            Phase::Done | Phase::Failed | Phase::Oversize => {
                batch.error = match phase {
                    Phase::Failed => Some(Notice::Remote("request_failed")),
                    Phase::Oversize => Some(Notice::Failure(Failure::Oversize)),
                    _ => None,
                };
                self.request_computer_files("release", json!({"ticket":ticket}), cx);
            }
        }
    }

    pub(super) fn files_released(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_hosts.files.dialog.as_mut() else {
            return;
        };
        let Some(batch) = dialog.transfer.as_mut() else {
            return;
        };
        if let Some(error) = batch.error {
            dialog.failed(error);
            return;
        }
        batch.cursor += 1;
        batch.progress = None;
        if batch.current().is_some() {
            self.files_next_delivery(cx);
            return;
        }
        let uploaded = matches!(batch.items.first(), Some(Delivery::Send(_)));
        dialog.notice = Some(Notice::Completed(batch.cursor));
        dialog.transfer = None;
        if uploaded && let Some(body) = dialog.refresh() {
            self.request_computer_files("list", body, cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_commands_never_contain_the_picker_path_and_downloads_require_a_listing() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("note.txt");
        std::fs::write(&file, b"example").unwrap();
        let upload = Delivery::Send(Upload::prepare(file.clone()).unwrap());
        assert_eq!(
            upload.command(None).unwrap(),
            (
                "prepare",
                json!({"confirmed":true,"name":"note.txt","bytes":7})
            )
        );
        assert_eq!(upload.command(Some(9)).unwrap().1["revision"], 9);
        let download = Delivery::Save {
            destination: file,
            name: "remote.txt".into(),
            index: Some(8),
        };
        assert_eq!(download.command(None), None);
        assert_eq!(
            download.command(Some(9)).unwrap(),
            ("download", json!({"index":8,"revision":9,"confirmed":true}))
        );
    }

    #[test]
    fn delivery_rejects_another_transfer_and_inconsistent_progress() {
        let mut batch = Batch::new(vec![Delivery::Save {
            index: Some(3),
            destination: "new".into(),
            name: "file".into(),
        }]);
        let step = |ticket: &str, bytes| Progress {
            ticket: ticket.into(),
            phase: Phase::Running,
            bytes,
            total: Some(9),
            directory: None,
        };
        assert!(batch.accepts(&step("a", 0)));
        batch.progress = Some(step("a", 3));
        assert!(!batch.accepts(&step("b", 5)));
        assert!(!batch.accepts(&step("a", 1)));
        assert!(!batch.accepts(&step("a", 11)));
        assert!(batch.accepts(&step("a", 9)));
    }
}
