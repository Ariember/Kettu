#![allow(dead_code)]

use super::{Failure, relative_path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UploadSource {
    LocalPath(String),
    Remote(kettu_host_core::desktop::ssh::workspace::uploads::Upload),
    Base64 { data: String, size: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadItem {
    pub name: String,
    pub folder_entry: bool,
    pub source: UploadSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplaceChoice {
    Replace,
    Skip,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReplaceAsk {
    pub name: String,
    pub folder: bool,
    pub place: String,
    pub remaining: usize,
    pub apply_to_rest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadFailure {
    pub name: String,
    pub reason: Failure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadSummary {
    pub place: String,
    pub total: usize,
    pub uploaded: Vec<String>,
    pub skipped: usize,
    pub failed: Vec<UploadFailure>,
    pub stopped: bool,
}

impl UploadSummary {
    pub(crate) fn notice(&self, zh: bool) -> String {
        let count = self.uploaded.len();
        if self.stopped {
            return if zh {
                format!("已停止导入，已上传 {count} 项。")
            } else {
                format!("Import stopped after {count} uploaded.")
            };
        }
        if self.failed.is_empty() {
            if count == 0 {
                return if zh {
                    "未导入任何文件。".to_owned()
                } else {
                    "No files were imported.".to_owned()
                };
            }
            if count == 1 {
                let name = self.uploaded[0]
                    .rsplit_once('/')
                    .map_or(self.uploaded[0].as_str(), |(_, n)| n);
                return if zh {
                    format!("已将 {name} 导入到 {}", self.place)
                } else {
                    format!("Imported {name} into {}", self.place)
                };
            }
            return if zh {
                format!("已将 {count} 个文件导入到 {}", self.place)
            } else {
                format!("Imported {count} files into {}", self.place)
            };
        }
        if count == 0 {
            if self.total == 1 {
                return if zh {
                    format!("导入 {} 失败。", self.failed[0].name)
                } else {
                    format!("Failed to import {}.", self.failed[0].name)
                };
            }
            return if zh {
                format!("{} 个文件导入失败。", self.failed.len())
            } else {
                format!("Failed to import {} files.", self.failed.len())
            };
        }
        if zh {
            format!("已导入 {count}/{} 个文件，部分失败。", self.total)
        } else {
            format!("Imported {count} of {} files with errors.", self.total)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UploadRequest {
    pub folder: String,
    pub name: String,
    pub target_path: String,
    pub replace: bool,
    pub source: UploadSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UploadStep {
    Idle,
    AskConflict(ReplaceAsk),
    Send(UploadRequest),
    Done(UploadSummary),
}

#[derive(Default)]
pub(crate) struct UploadQueue {
    folder: String,
    place: String,
    items: Vec<UploadItem>,
    cursor: usize,
    always: Option<ReplaceChoice>,
    pending_replace: bool,
    asking: Option<ReplaceAsk>,
    in_flight: bool,
    stopped: bool,
    uploaded: Vec<String>,
    skipped: usize,
    failed: Vec<UploadFailure>,
}

impl UploadQueue {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn active(&self) -> bool {
        !self.items.is_empty()
    }

    pub(crate) fn ready(&self) -> bool {
        self.active() && !self.in_flight && self.asking.is_none()
    }

    pub(crate) fn asking(&self) -> Option<&ReplaceAsk> {
        self.asking.as_ref()
    }

    pub(crate) fn set_apply_to_rest(&mut self, value: bool) {
        if let Some(ask) = &mut self.asking {
            ask.apply_to_rest = value;
        }
    }

    pub(crate) fn start(&mut self, folder: String, place: String, items: Vec<UploadItem>) {
        self.clear();
        self.folder = folder;
        self.place = place;
        self.items = items;
    }

    pub(crate) fn stop(&mut self) -> Option<UploadSummary> {
        if !self.active() {
            return None;
        }
        self.stopped = true;
        self.asking = None;
        if !self.in_flight {
            return Some(self.finish());
        }
        None
    }

    pub(crate) fn progress_label(&self, zh: bool) -> Option<String> {
        let item = self.items.get(self.cursor)?;
        let total = self.items.len();
        if total <= 1 {
            Some(if zh {
                format!("正在导入 {}…", item.name)
            } else {
                format!("Importing {}…", item.name)
            })
        } else {
            let current = (self.cursor + 1).min(total);
            Some(if zh {
                format!("正在导入 ({current}/{total}) {}…", item.name)
            } else {
                format!("Importing ({current}/{total}) {}…", item.name)
            })
        }
    }

    pub(crate) fn next_step(&mut self, is_listed: impl Fn(&str) -> bool) -> UploadStep {
        if !self.active() || self.in_flight {
            return UploadStep::Idle;
        }
        if let Some(ask) = &self.asking {
            return UploadStep::AskConflict(ask.clone());
        }
        while self.cursor < self.items.len() {
            if self.stopped {
                return UploadStep::Done(self.finish());
            }
            let item = &self.items[self.cursor];
            let target_path = if self.folder.is_empty() {
                item.name.clone()
            } else {
                format!("{}/{}", self.folder, item.name)
            };
            if relative_path("", &item.name).as_deref() != Some(item.name.as_str())
                || item.name.contains('/')
                || relative_path("", &target_path).as_deref() != Some(target_path.as_str())
            {
                self.failed.push(UploadFailure {
                    name: item.name.clone(),
                    reason: Failure::Invalid,
                });
                self.cursor += 1;
                self.pending_replace = false;
                continue;
            }
            let replace = self.pending_replace || self.always == Some(ReplaceChoice::Replace);
            if !replace && is_listed(&target_path) {
                if self.always == Some(ReplaceChoice::Skip) {
                    self.skipped += 1;
                    self.cursor += 1;
                    continue;
                }
                let ask = ReplaceAsk {
                    name: item.name.clone(),
                    folder: item.folder_entry,
                    place: self.place.clone(),
                    remaining: self.items.len().saturating_sub(self.cursor + 1),
                    apply_to_rest: false,
                };
                self.asking = Some(ask.clone());
                return UploadStep::AskConflict(ask);
            }
            self.in_flight = true;
            return UploadStep::Send(UploadRequest {
                folder: self.folder.clone(),
                name: item.name.clone(),
                target_path,
                replace,
                source: item.source.clone(),
            });
        }
        UploadStep::Done(self.finish())
    }

    pub(crate) fn answer_conflict(&mut self, choice: ReplaceChoice, apply_to_rest: bool) {
        if self.asking.take().is_none() {
            return;
        }
        if apply_to_rest && choice != ReplaceChoice::Stop {
            self.always = Some(choice);
        }
        match choice {
            ReplaceChoice::Replace => {
                self.pending_replace = true;
            }
            ReplaceChoice::Skip => {
                self.skipped += 1;
                self.cursor += 1;
                self.pending_replace = false;
            }
            ReplaceChoice::Stop => {
                self.stopped = true;
                self.pending_replace = false;
            }
        }
    }

    pub(crate) fn on_uploaded(&mut self, path: String) {
        self.in_flight = false;
        self.pending_replace = false;
        self.uploaded.push(path);
        self.cursor += 1;
    }

    pub(crate) fn on_conflict(&mut self) {
        self.in_flight = false;
        let Some(item) = self.items.get(self.cursor) else {
            return;
        };
        if self.pending_replace || self.always == Some(ReplaceChoice::Replace) {
            self.failed.push(UploadFailure {
                name: item.name.clone(),
                reason: Failure::Conflict,
            });
            self.cursor += 1;
            self.pending_replace = false;
            return;
        }
        if self.always == Some(ReplaceChoice::Skip) {
            self.skipped += 1;
            self.cursor += 1;
            return;
        }
        self.asking = Some(ReplaceAsk {
            name: item.name.clone(),
            folder: item.folder_entry,
            place: self.place.clone(),
            remaining: self.items.len().saturating_sub(self.cursor + 1),
            apply_to_rest: false,
        });
    }

    pub(crate) fn on_failed(&mut self, reason: Failure) {
        self.in_flight = false;
        self.pending_replace = false;
        if let Some(item) = self.items.get(self.cursor) {
            self.failed.push(UploadFailure {
                name: item.name.clone(),
                reason,
            });
        }
        self.cursor += 1;
    }

    fn finish(&mut self) -> UploadSummary {
        let total = self.items.len();
        let processed = self.uploaded.len() + self.skipped + self.failed.len();
        let summary = UploadSummary {
            place: std::mem::take(&mut self.place),
            total,
            uploaded: std::mem::take(&mut self.uploaded),
            skipped: self.skipped,
            failed: std::mem::take(&mut self.failed),
            stopped: self.stopped && processed < total,
        };
        self.clear();
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> UploadItem {
        UploadItem {
            name: name.to_owned(),
            folder_entry: false,
            source: UploadSource::Base64 {
                data: "aGVsbG8=".to_owned(),
                size: 5,
            },
        }
    }

    #[test]
    fn handles_prelisted_conflict_apply_to_rest_and_summary() {
        let mut queue = UploadQueue::default();
        queue.start(
            "docs".into(),
            "docs".into(),
            vec![item("a.md"), item("b.md"), item("c.md")],
        );
        assert!(queue.progress_label(true).unwrap().contains("(1/3) a.md"));

        let step1 = queue.next_step(|p| p == "docs/a.md" || p == "docs/b.md");
        assert!(matches!(
            step1,
            UploadStep::AskConflict(ReplaceAsk {
                ref name,
                remaining: 2,
                ..
            }) if name == "a.md"
        ));

        // Choose Replace for all remaining conflicts.
        queue.answer_conflict(ReplaceChoice::Replace, true);
        let send1 = queue.next_step(|_| true);
        assert!(matches!(
            send1,
            UploadStep::Send(UploadRequest {
                ref target_path,
                replace: true,
                ..
            }) if target_path == "docs/a.md"
        ));
        queue.on_uploaded("docs/a.md".into());

        // Second conflicted item immediately sends with replace: true without re-prompting.
        let send2 = queue.next_step(|p| p == "docs/b.md");
        assert!(matches!(
            send2,
            UploadStep::Send(UploadRequest {
                ref target_path,
                replace: true,
                ..
            }) if target_path == "docs/b.md"
        ));
        queue.on_uploaded("docs/b.md".into());

        let send3 = queue.next_step(|_| false);
        assert!(matches!(
            send3,
            UploadStep::Send(UploadRequest {
                ref target_path,
                replace: true,
                ..
            }) if target_path == "docs/c.md"
        ));
        queue.on_uploaded("docs/c.md".into());

        let UploadStep::Done(summary) = queue.next_step(|_| false) else {
            panic!("expected completion");
        };
        assert_eq!(summary.uploaded.len(), 3);
        assert!(!summary.stopped);
        assert!(summary.notice(false).contains("Imported 3 files"));
        assert!(summary.notice(true).contains("3 个文件"));
    }

    #[test]
    fn host_conflict_and_stop_abort_remaining_items() {
        let mut queue = UploadQueue::default();
        queue.start(
            String::new(),
            "repo".into(),
            vec![item("one.txt"), item("two.txt")],
        );
        assert!(matches!(
            queue.next_step(|_| false),
            UploadStep::Send(UploadRequest { replace: false, .. })
        ));
        // Host reports conflict unexpectedly (e.g. file created concurrently on disk).
        queue.on_conflict();
        assert!(queue.asking().is_some());
        queue.answer_conflict(ReplaceChoice::Stop, false);
        let UploadStep::Done(summary) = queue.next_step(|_| false) else {
            panic!("expected stop summary");
        };
        assert!(summary.stopped);
        assert!(summary.uploaded.is_empty());
    }
}
