//! Project folder change & lost-project adoption state, wire deserialization, modal dialog, and
//! sidebar status banner.
use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, PathPromptOptions, Role, Stateful, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder as _, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    sidebar::{Metrics, icon_btn},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub(crate) enum ProjectMoveRefusal {
    Missing,
    Same,
    Inside,
    Contains,
    Restricted,
    Project { name: String },
    Extra { name: String },
    Space { missing: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectWorktreeRef {
    pub session_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectMoveCounts {
    #[serde(default)]
    pub sessions: usize,
    #[serde(default)]
    pub archived_sessions: usize,
    #[serde(default)]
    pub routines: usize,
    #[serde(default)]
    pub bots: usize,
    #[serde(default)]
    pub scripts: usize,
    #[serde(default)]
    pub memories: usize,
    #[serde(default)]
    pub artifacts: usize,
    #[serde(default)]
    pub tasks: usize,
    #[serde(default)]
    pub autofix: usize,
    #[serde(default)]
    pub projects_inside: usize,
    #[serde(default)]
    pub worktrees: Vec<ProjectWorktreeRef>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub agents_unsure: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectFolderCheck {
    pub to: String,
    #[serde(default)]
    pub refusal: Option<ProjectMoveRefusal>,
    #[serde(default)]
    pub counts: Option<ProjectMoveCounts>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LostProjectOffer {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub others: Vec<String>,
    pub check: ProjectFolderCheck,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectOpenCheck {
    #[serde(default)]
    pub lost: Option<LostProjectOffer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ProjectMoveWaitKind {
    Session,
    Routine,
    Task,
    Terminal,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectMoveWait {
    pub kind: ProjectMoveWaitKind,
    pub id: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ProjectFolderChangePhase {
    Waiting,
    Moving,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectFolderChangeCurrent {
    pub id: String,
    pub path: String,
    pub to: String,
    pub phase: ProjectFolderChangePhase,
    #[serde(default)]
    pub waiting_for: Vec<ProjectMoveWait>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectFolderChangeResult {
    pub id: String,
    pub path: String,
    pub to: String,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectFolderChange {
    #[serde(default)]
    pub current: Option<ProjectFolderChangeCurrent>,
    #[serde(default)]
    pub last: Option<ProjectFolderChangeResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderChangeDialog {
    Checking {
        project_path: String,
        project_name: String,
        target_to: String,
    },
    Confirm {
        project_path: String,
        project_name: String,
        check: ProjectFolderCheck,
        starting: bool,
        error: Option<String>,
    },
    LostProject {
        opened_folder: String,
        lost: LostProjectOffer,
        submitting: bool,
        error: Option<String>,
    },
    Waiting {
        project_name: String,
        current: ProjectFolderChangeCurrent,
        cancelling: bool,
        error: Option<String>,
    },
    Moving {
        project_name: String,
        path: String,
        to: String,
    },
    Result {
        project_name: String,
        result: ProjectFolderChangeResult,
    },
    Stuck {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderChangePendingOp {
    CheckOpen {
        opened_folder: String,
    },
    AddProjectAsNew {
        opened_folder: String,
    },
    CheckFolder {
        project_path: String,
        project_name: String,
        target_to: String,
    },
    StartChange {
        project_path: String,
        project_name: String,
        target_to: String,
        from_lost: bool,
    },
    FetchState,
    CancelChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenCheckOutcome {
    AddDirectly(String),
    PromptLost,
}

#[derive(Default)]
pub(crate) struct FolderChangeState {
    pub dialog: Option<FolderChangeDialog>,
    pub change: ProjectFolderChange,
    pub slow_start: bool,
    pub renewing: bool,
    pub stuck: Option<String>,
    pub dismissed_result_id: Option<String>,
    pub dismissed_stuck: bool,
    pub background_waiting: bool,
    pub initial_loaded: bool,
    pub pending_ops: HashMap<u32, FolderChangePendingOp>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckOpenReply {
    action: String,
    #[serde(default)]
    lost: Option<LostProjectOffer>,
    #[serde(default)]
    unsupported: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckFolderReply {
    action: String,
    to: String,
    #[serde(default)]
    refusal: Option<ProjectMoveRefusal>,
    #[serde(default)]
    counts: Option<ProjectMoveCounts>,
    #[serde(default)]
    unsupported: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangeFolderReply {
    action: String,
    #[serde(default)]
    refused: bool,
    #[serde(default)]
    refusal: Option<ProjectMoveRefusal>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    change: Option<ProjectFolderChange>,
    #[serde(default)]
    renewing: bool,
    #[serde(default)]
    slow_start: bool,
    #[serde(default)]
    stuck: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderChangeStateReply {
    action: String,
    change: ProjectFolderChange,
    #[serde(default)]
    renewing: bool,
    #[serde(default)]
    slow_start: bool,
    #[serde(default)]
    stuck: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelFolderChangeReply {
    action: String,
    cancelled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderChangePushEvent {
    event: String,
    #[serde(default)]
    change: Option<ProjectFolderChange>,
    #[serde(default)]
    renewing: bool,
    #[serde(default)]
    slow_start: bool,
    #[serde(default)]
    stuck: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddProjectAsNewReply {
    action: String,
    #[serde(default)]
    project: Option<crate::host::live::Project>,
}

impl FolderChangeState {
    pub(crate) fn needs_initial_load(&self) -> bool {
        !self.initial_loaded
            && !self
                .pending_ops
                .values()
                .any(|op| matches!(op, FolderChangePendingOp::FetchState))
    }

    pub(crate) fn is_in_progress(&self) -> bool {
        self.change.current.is_some() || self.renewing || self.slow_start
    }

    pub(crate) fn disconnect(&mut self) {
        self.dialog = None;
        self.change = ProjectFolderChange::default();
        self.slow_start = false;
        self.renewing = false;
        self.stuck = None;
        self.dismissed_result_id = None;
        self.dismissed_stuck = false;
        self.background_waiting = false;
        self.initial_loaded = false;
        self.pending_ops.clear();
    }

    pub(crate) fn apply_open_check(
        &mut self,
        opened_folder: String,
        open_check: ProjectOpenCheck,
    ) -> OpenCheckOutcome {
        match open_check.lost {
            None => OpenCheckOutcome::AddDirectly(opened_folder),
            Some(lost) => {
                self.dialog = Some(FolderChangeDialog::LostProject {
                    opened_folder,
                    lost,
                    submitting: false,
                    error: None,
                });
                OpenCheckOutcome::PromptLost
            }
        }
    }

    pub(crate) fn apply_check_folder(
        &mut self,
        project_path: String,
        project_name: String,
        check: ProjectFolderCheck,
    ) {
        self.dialog = Some(FolderChangeDialog::Confirm {
            project_path,
            project_name,
            check,
            starting: false,
            error: None,
        });
    }

    pub(crate) fn apply_start_refusal(
        &mut self,
        project_path: String,
        project_name: String,
        target_to: String,
        refusal: ProjectMoveRefusal,
        from_lost: bool,
    ) {
        if from_lost
            && let Some(FolderChangeDialog::LostProject {
                lost,
                submitting,
                error,
                ..
            }) = &mut self.dialog
        {
            *submitting = false;
            *error = None;
            lost.check = ProjectFolderCheck {
                to: target_to,
                refusal: Some(refusal),
                counts: None,
            };
            return;
        }
        self.dialog = Some(FolderChangeDialog::Confirm {
            project_path,
            project_name,
            check: ProjectFolderCheck {
                to: target_to,
                refusal: Some(refusal),
                counts: None,
            },
            starting: false,
            error: None,
        });
    }

    pub(crate) fn apply_start_error(&mut self, message: String) {
        match &mut self.dialog {
            Some(FolderChangeDialog::Confirm {
                starting, error, ..
            }) => {
                *starting = false;
                *error = Some(message);
            }
            Some(FolderChangeDialog::LostProject {
                submitting, error, ..
            }) => {
                *submitting = false;
                *error = Some(message);
            }
            _ => {}
        }
    }

    pub(crate) fn apply_change_state<F>(
        &mut self,
        change: ProjectFolderChange,
        renewing: bool,
        slow_start: bool,
        stuck: Option<String>,
        resolve_name: F,
    ) -> bool
    where
        F: Fn(&str) -> String,
    {
        let had_active = self.change.current.is_some()
            || matches!(
                self.dialog,
                Some(
                    FolderChangeDialog::Waiting { .. }
                        | FolderChangeDialog::Moving { .. }
                        | FolderChangeDialog::Confirm { starting: true, .. }
                        | FolderChangeDialog::LostProject {
                            submitting: true,
                            ..
                        }
                )
            );
        let prev_last_id = self.change.last.as_ref().map(|r| r.id.clone());
        let completed_ok = change
            .last
            .as_ref()
            .is_some_and(|res| res.ok && prev_last_id.as_deref() != Some(res.id.as_str()));

        self.change = change;
        self.renewing = renewing;
        self.slow_start = slow_start;
        if stuck != self.stuck {
            self.dismissed_stuck = false;
            self.stuck = stuck;
        }

        if let Some(msg) = &self.stuck {
            if !self.dismissed_stuck && (had_active || self.dialog.is_some()) {
                self.dialog = Some(FolderChangeDialog::Stuck {
                    message: msg.clone(),
                });
            }
            return completed_ok;
        }

        if let Some(current) = self.change.current.clone() {
            let name = resolve_name(&current.path);
            let show_dialog = !self.background_waiting
                || matches!(
                    self.dialog,
                    Some(
                        FolderChangeDialog::Waiting { .. }
                            | FolderChangeDialog::Moving { .. }
                            | FolderChangeDialog::Confirm { .. }
                            | FolderChangeDialog::LostProject { .. }
                    )
                );
            if show_dialog {
                self.dialog = Some(match current.phase {
                    ProjectFolderChangePhase::Waiting => FolderChangeDialog::Waiting {
                        project_name: name,
                        current,
                        cancelling: false,
                        error: None,
                    },
                    ProjectFolderChangePhase::Moving => FolderChangeDialog::Moving {
                        project_name: name,
                        path: current.path,
                        to: current.to,
                    },
                });
            }
            return completed_ok;
        }

        // Active change ended.
        self.background_waiting = false;
        if let Some(last) = self.change.last.clone() {
            let is_new_result = self.dismissed_result_id.as_deref() != Some(last.id.as_str());
            if is_new_result && had_active {
                let name = resolve_name(if last.ok { &last.to } else { &last.path });
                self.dialog = Some(FolderChangeDialog::Result {
                    project_name: name,
                    result: last,
                });
            }
        } else if matches!(
            self.dialog,
            Some(FolderChangeDialog::Waiting { .. } | FolderChangeDialog::Moving { .. })
        ) {
            self.dialog = None;
        }
        completed_ok
    }

    pub(crate) fn apply_status_only(
        &mut self,
        renewing: bool,
        slow_start: bool,
        stuck: Option<String>,
    ) {
        self.renewing = renewing;
        self.slow_start = slow_start;
        if stuck != self.stuck {
            self.dismissed_stuck = false;
            self.stuck = stuck;
        }
        if let Some(msg) = &self.stuck {
            if matches!(
                self.dialog,
                Some(FolderChangeDialog::Waiting { .. } | FolderChangeDialog::Moving { .. })
            ) {
                self.dialog = Some(FolderChangeDialog::Stuck {
                    message: msg.clone(),
                });
            }
        } else if renewing
            && let Some(FolderChangeDialog::Waiting {
                project_name,
                current,
                ..
            }) = &self.dialog
        {
            self.dialog = Some(FolderChangeDialog::Moving {
                project_name: project_name.clone(),
                path: current.path.clone(),
                to: current.to.clone(),
            });
        }
    }

    pub(crate) fn apply_cancel_reply(&mut self, cancelled: bool, t: Theme) {
        if cancelled {
            self.change.current = None;
            self.background_waiting = false;
            if matches!(self.dialog, Some(FolderChangeDialog::Waiting { .. })) {
                self.dialog = None;
            }
        } else if let Some(FolderChangeDialog::Waiting {
            cancelling, error, ..
        }) = &mut self.dialog
        {
            *cancelling = false;
            *error = Some(
                t.tr(
                    "The change has begun and can't be cancelled.",
                    "已经开始更换，不能取消了。",
                )
                .to_owned(),
            );
        }
    }

    pub(crate) fn wait_in_background(&mut self) {
        if matches!(self.dialog, Some(FolderChangeDialog::Waiting { .. })) {
            self.background_waiting = true;
            self.dialog = None;
        }
    }

    pub(crate) fn dismiss_result(&mut self) {
        if let Some(last) = &self.change.last {
            self.dismissed_result_id = Some(last.id.clone());
        }
        if matches!(self.dialog, Some(FolderChangeDialog::Result { .. })) {
            self.dialog = None;
        }
    }

    pub(crate) fn dismiss_stuck(&mut self) {
        self.dismissed_stuck = true;
        if matches!(self.dialog, Some(FolderChangeDialog::Stuck { .. })) {
            self.dialog = None;
        }
    }

    pub(crate) fn open_active_modal<F>(&mut self, resolve_name: F)
    where
        F: Fn(&str) -> String,
    {
        if let Some(msg) = &self.stuck {
            self.dismissed_stuck = false;
            self.dialog = Some(FolderChangeDialog::Stuck {
                message: msg.clone(),
            });
            return;
        }
        if let Some(current) = self.change.current.clone() {
            self.background_waiting = false;
            let name = resolve_name(&current.path);
            self.dialog = Some(match current.phase {
                ProjectFolderChangePhase::Waiting => FolderChangeDialog::Waiting {
                    project_name: name,
                    current,
                    cancelling: false,
                    error: None,
                },
                ProjectFolderChangePhase::Moving => FolderChangeDialog::Moving {
                    project_name: name,
                    path: current.path,
                    to: current.to,
                },
            });
            return;
        }
        if let Some(last) = self.change.last.clone() {
            let name = resolve_name(if last.ok { &last.to } else { &last.path });
            self.dialog = Some(FolderChangeDialog::Result {
                project_name: name,
                result: last,
            });
        }
    }

    pub(crate) fn visible_last_result(&self) -> Option<&ProjectFolderChangeResult> {
        let last = self.change.last.as_ref()?;
        if self.dismissed_result_id.as_deref() == Some(last.id.as_str()) {
            None
        } else {
            Some(last)
        }
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn refusal_message(refusal: &ProjectMoveRefusal, t: Theme) -> String {
    match refusal {
        ProjectMoveRefusal::Space { missing } => {
            let size = format_bytes(*missing);
            if t.zh {
                format!(
                    "磁盘空间不够，还差 {size}。更换完成前，Kettu 会保留被替换文件的副本，改动数据库也要占用一些空间。"
                )
            } else {
                format!(
                    "The disk is {size} short. Kettu keeps a copy of the files it replaces until the change is done, and its databases need some room to change."
                )
            }
        }
        ProjectMoveRefusal::Missing => t
            .tr(
                "The folder can't be found, or it is not a folder.",
                "找不到这个文件夹，或它不是文件夹。",
            )
            .to_owned(),
        ProjectMoveRefusal::Same => t
            .tr(
                "This is the folder the project has now.",
                "这就是项目现在的文件夹。",
            )
            .to_owned(),
        ProjectMoveRefusal::Inside => t
            .tr(
                "The new folder is inside the one the project has now. Choose a folder outside it.",
                "新文件夹在项目现在的文件夹里面。请选择外面的文件夹。",
            )
            .to_owned(),
        ProjectMoveRefusal::Contains => t
            .tr(
                "The folder the project has now is inside the new one. Choose the project's own folder.",
                "项目现在的文件夹在新文件夹里面。请选择项目自己的文件夹。",
            )
            .to_owned(),
        ProjectMoveRefusal::Restricted => t
            .tr(
                "This folder overlaps the default folder of no-project sessions. Change that one in Settings › Storage first.",
                "这个文件夹和无项目会话的默认目录重叠。请先在「设置 › 存储」里更改该目录。",
            )
            .to_owned(),
        ProjectMoveRefusal::Project { name } => {
            if t.zh {
                format!(
                    "这个文件夹已经是项目「{name}」。两个项目不会合并，因为合并后各自的会话和设置就分不开了。"
                )
            } else {
                format!(
                    "This folder is already the project “{name}”. Two projects are never merged, as their sessions and settings could not be told apart again."
                )
            }
        }
        ProjectMoveRefusal::Extra { name } => {
            if t.zh {
                format!(
                    "这个文件夹已经是项目「{name}」的附加文件夹。请先从那个项目里移除它。"
                )
            } else {
                format!(
                    "This folder is already an extra folder of the project “{name}”. Remove it there first."
                )
            }
        }
    }
}

pub(crate) fn wait_kind_label(kind: ProjectMoveWaitKind, t: Theme) -> &'static str {
    match kind {
        ProjectMoveWaitKind::Session => t.tr("Session", "会话"),
        ProjectMoveWaitKind::Routine => t.tr("Routine", "定时任务"),
        ProjectMoveWaitKind::Task => t.tr("Workflow task", "工作流任务"),
        ProjectMoveWaitKind::Terminal => t.tr("Terminal", "终端"),
    }
}

pub(crate) fn move_count_lines(counts: &ProjectMoveCounts, t: Theme) -> Vec<String> {
    let mut lines = Vec::new();
    if counts.sessions > 0 {
        let line = if counts.archived_sessions > 0 {
            if t.zh {
                format!(
                    "{} 个会话，其中已归档 {} 个",
                    counts.sessions, counts.archived_sessions
                )
            } else if counts.sessions == 1 {
                "1 session, archived".to_owned()
            } else {
                format!(
                    "{} sessions, {} of them archived",
                    counts.sessions, counts.archived_sessions
                )
            }
        } else if t.zh {
            format!("{} 个会话", counts.sessions)
        } else if counts.sessions == 1 {
            "1 session".to_owned()
        } else {
            format!("{} sessions", counts.sessions)
        };
        lines.push(line);
    }
    if counts.routines > 0 {
        lines.push(if t.zh {
            format!("{} 个定时任务", counts.routines)
        } else if counts.routines == 1 {
            "1 Routine".to_owned()
        } else {
            format!("{} Routines", counts.routines)
        });
    }
    if counts.bots > 0 {
        lines.push(if t.zh {
            format!("{} 个 Bot 的授权", counts.bots)
        } else if counts.bots == 1 {
            "Access of 1 Bot".to_owned()
        } else {
            format!("Access of {} Bots", counts.bots)
        });
    }
    if counts.scripts > 0 {
        lines.push(if t.zh {
            format!("{} 个快捷脚本", counts.scripts)
        } else if counts.scripts == 1 {
            "1 project script".to_owned()
        } else {
            format!("{} project scripts", counts.scripts)
        });
    }
    if counts.memories > 0 {
        lines.push(if t.zh {
            format!("{} 条项目记忆", counts.memories)
        } else if counts.memories == 1 {
            "1 project memory".to_owned()
        } else {
            format!("{} project memories", counts.memories)
        });
    }
    if counts.artifacts > 0 {
        lines.push(if t.zh {
            format!("{} 个产物", counts.artifacts)
        } else if counts.artifacts == 1 {
            "1 artifact".to_owned()
        } else {
            format!("{} artifacts", counts.artifacts)
        });
    }
    if counts.tasks > 0 {
        lines.push(if t.zh {
            format!("{} 个工作流任务", counts.tasks)
        } else if counts.tasks == 1 {
            "1 workflow task".to_owned()
        } else {
            format!("{} workflow tasks", counts.tasks)
        });
    }
    if counts.autofix > 0 {
        lines.push(if t.zh {
            format!("{} 个 AutoFix", counts.autofix)
        } else if counts.autofix == 1 {
            "1 AutoFix".to_owned()
        } else {
            format!("{} AutoFixes", counts.autofix)
        });
    }
    if counts.projects_inside > 0 {
        lines.push(if t.zh {
            format!("旧文件夹里的另外 {} 个项目", counts.projects_inside)
        } else if counts.projects_inside == 1 {
            "1 other project inside the old folder".to_owned()
        } else {
            format!(
                "{} other projects inside the old folder",
                counts.projects_inside
            )
        });
    }
    lines.push(
        t.tr(
            "Project settings, pin, order, usage and drafts",
            "项目设置、置顶、排序、用量和草稿",
        )
        .to_owned(),
    );
    lines
}

fn folder_basename(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

impl Workbench {
    pub(crate) fn folder_change_dialog_open(&self) -> bool {
        self.sidebar.projects.folder_change.dialog.is_some()
    }

    pub(crate) fn close_folder_change_dialog(&mut self, cx: &mut Context<Self>) {
        match &self.sidebar.projects.folder_change.dialog {
            Some(FolderChangeDialog::Moving { .. }) => {
                // While restarting, allow closing the modal without cancelling the move.
                self.sidebar.projects.folder_change.dialog = None;
                cx.notify();
            }
            Some(FolderChangeDialog::Waiting { .. }) => {
                self.sidebar.projects.folder_change.wait_in_background();
                cx.notify();
            }
            Some(FolderChangeDialog::Result { .. }) => {
                self.sidebar.projects.folder_change.dismiss_result();
                cx.notify();
            }
            Some(FolderChangeDialog::Stuck { .. }) => {
                self.sidebar.projects.folder_change.dismiss_stuck();
                cx.notify();
            }
            Some(_) => {
                self.sidebar.projects.folder_change.dialog = None;
                cx.notify();
            }
            None => {}
        }
    }

    fn resolve_folder_change_project_name(&self, path: &str) -> String {
        if let Some(live) = &self.live
            && let Some(project) = live.project(path)
            && !project.name.trim().is_empty()
        {
            return project.name.clone();
        }
        folder_basename(path).to_owned()
    }

    pub(crate) fn load_live_folder_change(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || !self.sidebar.projects.folder_change.needs_initial_load() {
            return;
        }
        let Some(token) = self.send_service("projects", 0, json!({ "action": "folderChange" }), cx)
        else {
            return;
        };
        self.sidebar
            .projects
            .folder_change
            .pending_ops
            .insert(token, FolderChangePendingOp::FetchState);
    }

    pub(crate) fn pick_project_change_folder(
        &mut self,
        project_path: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if self.sidebar.projects.folder_change.is_in_progress() {
            let name = self.resolve_folder_change_project_name(&project_path);
            self.sidebar
                .projects
                .folder_change
                .open_active_modal(|_| name.clone());
            cx.notify();
            return;
        }
        if self.is_remote_workspace() {
            self.notice(
                t.tr(
                    "Choose a local folder on that host to change a remote project's folder.",
                    "请在该主机本地选择目录以更换远端项目文件夹。",
                ),
                cx,
            );
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                t.tr("Choose new project folder", "选择新的项目文件夹")
                    .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let picked = match prompt.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(folder_path) = picked else {
                return;
            };
            let target_to = folder_path.to_string_lossy().into_owned();
            let _ = this.update(cx, |app, cx| {
                app.request_check_project_folder(project_path, target_to, cx);
            });
        })
        .detach();
    }

    pub(crate) fn request_check_project_folder(
        &mut self,
        project_path: String,
        target_to: String,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        let Some((handle, project_name)) = self.live.as_ref().and_then(|live| {
            let project = live.project(&project_path)?;
            Some((project.handle()?.to_owned(), project.name.clone()))
        }) else {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return;
        };
        let payload = json!({
            "action": "checkFolder",
            "handle": handle,
            "to": target_to,
        });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.edit_dialog = None;
        self.sidebar.projects.folder_change.dialog = Some(FolderChangeDialog::Checking {
            project_path: project_path.clone(),
            project_name: project_name.clone(),
            target_to: target_to.clone(),
        });
        self.sidebar.projects.folder_change.pending_ops.insert(
            token,
            FolderChangePendingOp::CheckFolder {
                project_path,
                project_name,
                target_to,
            },
        );
        cx.notify();
    }

    pub(crate) fn request_change_project_folder(
        &mut self,
        project_path: String,
        project_name: String,
        target_to: String,
        from_lost: bool,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        let payload = if let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(&project_path))
            .map(str::to_owned)
        {
            json!({
                "action": "changeFolder",
                "handle": handle,
                "to": target_to,
            })
        } else {
            json!({
                "action": "changeFolder",
                "path": project_path,
                "to": target_to,
            })
        };
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        match &mut self.sidebar.projects.folder_change.dialog {
            Some(FolderChangeDialog::Confirm {
                starting, error, ..
            }) => {
                *starting = true;
                *error = None;
            }
            Some(FolderChangeDialog::LostProject {
                submitting, error, ..
            }) => {
                *submitting = true;
                *error = None;
            }
            _ => {}
        }
        self.sidebar.projects.folder_change.pending_ops.insert(
            token,
            FolderChangePendingOp::StartChange {
                project_path,
                project_name,
                target_to,
                from_lost,
            },
        );
        cx.notify();
    }

    pub(crate) fn request_check_open_project(
        &mut self,
        opened_folder: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.services_ready() {
            return false;
        }
        let payload = json!({ "action": "checkOpen", "path": opened_folder });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return false;
        };
        self.sidebar
            .projects
            .folder_change
            .pending_ops
            .insert(token, FolderChangePendingOp::CheckOpen { opened_folder });
        true
    }

    pub(crate) fn request_open_project_as_new(
        &mut self,
        opened_folder: String,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        let payload = json!({
            "action": "addProject",
            "path": opened_folder,
            "asNew": true,
        });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        if let Some(FolderChangeDialog::LostProject {
            submitting, error, ..
        }) = &mut self.sidebar.projects.folder_change.dialog
        {
            *submitting = true;
            *error = None;
        }
        self.sidebar.projects.folder_change.pending_ops.insert(
            token,
            FolderChangePendingOp::AddProjectAsNew { opened_folder },
        );
        cx.notify();
    }

    pub(crate) fn request_cancel_folder_change(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Some(token) =
            self.send_service("projects", 0, json!({ "action": "cancelFolderChange" }), cx)
        else {
            return;
        };
        if let Some(FolderChangeDialog::Waiting {
            cancelling, error, ..
        }) = &mut self.sidebar.projects.folder_change.dialog
        {
            *cancelling = true;
            *error = None;
        }
        self.sidebar
            .projects
            .folder_change
            .pending_ops
            .insert(token, FolderChangePendingOp::CancelChange);
        cx.notify();
    }

    pub(crate) fn owns_folder_change_event(
        &self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
    ) -> bool {
        if id != 0 {
            return false;
        }
        if token == 0 {
            return result.as_ref().is_ok_and(|data| {
                data["event"] == "folderChangeChanged" || data["event"] == "folderChangeStatus"
            });
        }
        self.sidebar
            .projects
            .folder_change
            .pending_ops
            .contains_key(&token)
    }

    pub(crate) fn receive_folder_change_event(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if id != 0 {
            return;
        }
        if token == 0 {
            if let Ok(value) = result
                && let Ok(push) = serde_json::from_value::<FolderChangePushEvent>(value)
            {
                if push.event == "folderChangeChanged"
                    && let Some(change) = push.change
                {
                    let live_names: HashMap<String, String> = self
                        .live
                        .as_ref()
                        .map(|live| {
                            live.projects
                                .iter()
                                .map(|p| (p.path.clone(), p.name.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let completed_ok = self.sidebar.projects.folder_change.apply_change_state(
                        change,
                        push.renewing,
                        push.slow_start,
                        push.stuck,
                        |p| {
                            live_names
                                .get(p)
                                .cloned()
                                .unwrap_or_else(|| folder_basename(p).to_owned())
                        },
                    );
                    if completed_ok && self.services_ready() {
                        self.load_live_projects_meta(cx);
                    }
                    cx.notify();
                } else if push.event == "folderChangeStatus" {
                    self.sidebar.projects.folder_change.apply_status_only(
                        push.renewing,
                        push.slow_start,
                        push.stuck,
                    );
                    cx.notify();
                }
            }
            return;
        }

        let Some(op) = self
            .sidebar
            .projects
            .folder_change
            .pending_ops
            .remove(&token)
        else {
            return;
        };
        let t = self.theme;
        match op {
            FolderChangePendingOp::CheckOpen { opened_folder } => match result
                .ok()
                .and_then(|v| serde_json::from_value::<CheckOpenReply>(v).ok())
                .filter(|r| r.action == "checkOpen")
            {
                Some(reply) if !reply.unsupported => {
                    let outcome = self.sidebar.projects.folder_change.apply_open_check(
                        opened_folder.clone(),
                        ProjectOpenCheck { lost: reply.lost },
                    );
                    if let OpenCheckOutcome::AddDirectly(folder) = outcome {
                        self.add_live_project_direct(&folder, cx);
                    }
                }
                _ => {
                    self.add_live_project_direct(&opened_folder, cx);
                }
            },
            FolderChangePendingOp::AddProjectAsNew { opened_folder } => match result
                .and_then(|v| {
                    serde_json::from_value::<AddProjectAsNewReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                })
                .and_then(|r| {
                    if r.action == "addProject" {
                        Ok(r)
                    } else {
                        Err("conflict".to_owned())
                    }
                }) {
                Ok(reply) => {
                    if let Some(project) = reply.project {
                        let added_path = project.path.clone();
                        if let Some(live) = &mut self.live {
                            let _ = live.add_project(project);
                        }
                        if let Some(sess) = self.sessions.get_mut(self.active)
                            && sess.is_draft()
                        {
                            sess.project = added_path;
                        }
                    } else {
                        self.add_live_project_direct(&opened_folder, cx);
                    }
                    self.sidebar.projects.folder_change.dialog = None;
                    self.load_live_projects_meta(cx);
                }
                Err(_) => {
                    self.sidebar.projects.folder_change.apply_start_error(
                        t.tr(
                            "Could not open this folder as a new project.",
                            "无法将此文件夹作为新项目打开。",
                        )
                        .to_owned(),
                    );
                }
            },
            FolderChangePendingOp::CheckFolder {
                project_path,
                project_name,
                ..
            } => match result
                .and_then(|v| {
                    serde_json::from_value::<CheckFolderReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                })
                .and_then(|r| {
                    if r.action == "checkFolder" {
                        Ok(r)
                    } else {
                        Err("conflict".to_owned())
                    }
                }) {
                Ok(reply) if reply.unsupported => {
                    self.sidebar.projects.folder_change.dialog = None;
                    self.notice(
                        t.tr(
                            "This host does not support changing project folders yet.",
                            "当前主机尚不支持更换项目文件夹。",
                        ),
                        cx,
                    );
                }
                Ok(reply) => {
                    self.sidebar.projects.folder_change.apply_check_folder(
                        project_path,
                        project_name,
                        ProjectFolderCheck {
                            to: reply.to,
                            refusal: reply.refusal,
                            counts: reply.counts,
                        },
                    );
                }
                Err(_) => {
                    self.sidebar.projects.folder_change.dialog = None;
                    self.notice(t.tr("Couldn't change the folder", "无法更换文件夹"), cx);
                }
            },
            FolderChangePendingOp::StartChange {
                project_path,
                project_name,
                target_to,
                from_lost,
            } => match result
                .and_then(|v| {
                    serde_json::from_value::<ChangeFolderReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                })
                .and_then(|r| {
                    if r.action == "changeFolder" {
                        Ok(r)
                    } else {
                        Err("conflict".to_owned())
                    }
                }) {
                Ok(reply) if reply.refused => {
                    if let Some(refusal) = reply.refusal {
                        self.sidebar.projects.folder_change.apply_start_refusal(
                            project_path,
                            project_name,
                            reply.to.unwrap_or(target_to),
                            refusal,
                            from_lost,
                        );
                    } else {
                        self.sidebar.projects.folder_change.apply_start_error(
                            t.tr("Couldn't change the folder", "无法更换文件夹")
                                .to_owned(),
                        );
                    }
                }
                Ok(reply) => {
                    if let Some(change) = reply.change {
                        self.sidebar.projects.folder_change.apply_change_state(
                            change,
                            reply.renewing,
                            reply.slow_start,
                            reply.stuck,
                            |_| project_name.clone(),
                        );
                    }
                }
                Err(code) => {
                    let msg = if code == "session_busy" {
                        t.tr(
                            "Another folder change is already in progress.",
                            "已有另一个文件夹更换正在进行中。",
                        )
                    } else {
                        t.tr("Couldn't change the folder", "无法更换文件夹")
                    };
                    self.sidebar
                        .projects
                        .folder_change
                        .apply_start_error(msg.to_owned());
                }
            },
            FolderChangePendingOp::FetchState => {
                self.sidebar.projects.folder_change.initial_loaded = true;
                if let Ok(value) = result
                    && let Ok(reply) = serde_json::from_value::<FolderChangeStateReply>(value)
                    && reply.action == "folderChange"
                {
                    let live_names: HashMap<String, String> = self
                        .live
                        .as_ref()
                        .map(|live| {
                            live.projects
                                .iter()
                                .map(|p| (p.path.clone(), p.name.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    self.sidebar.projects.folder_change.apply_change_state(
                        reply.change,
                        reply.renewing,
                        reply.slow_start,
                        reply.stuck,
                        |p| {
                            live_names
                                .get(p)
                                .cloned()
                                .unwrap_or_else(|| folder_basename(p).to_owned())
                        },
                    );
                }
            }
            FolderChangePendingOp::CancelChange => match result
                .and_then(|v| {
                    serde_json::from_value::<CancelFolderChangeReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                })
                .and_then(|r| {
                    if r.action == "cancelFolderChange" {
                        Ok(r)
                    } else {
                        Err("conflict".to_owned())
                    }
                }) {
                Ok(reply) => {
                    self.sidebar
                        .projects
                        .folder_change
                        .apply_cancel_reply(reply.cancelled, t);
                }
                Err(_) => {
                    self.sidebar
                        .projects
                        .folder_change
                        .apply_cancel_reply(false, t);
                }
            },
        }
        cx.notify();
    }

    pub(super) fn append_folder_change_sidebar_banner(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.live.is_none() {
            return scroller;
        }
        let state = &self.sidebar.projects.folder_change;
        let t = self.theme;

        if let Some(stuck) = state.stuck.as_ref().filter(|_| !state.dismissed_stuck) {
            scroller = scroller.child(
                col()
                    .id("projects-folder-change-stuck-banner")
                    .w_full()
                    .mt(px(4.))
                    .mb(px(4.))
                    .p(px(8.))
                    .gap(px(4.))
                    .rounded(px(8.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .child(icon("Alert02Icon", 13., t.c("danger")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("danger"))
                                            .child(t.tr(
                                                "The change of folder isn't finished",
                                                "更换文件夹还没有完成",
                                            )),
                                    ),
                            )
                            .child(
                                icon_btn(
                                    "folder-change-stuck-dismiss",
                                    (20., 20.),
                                    5.,
                                    "Cancel01Icon",
                                    11.5,
                                    t.tr("Dismiss", "关闭提示"),
                                    t.c("danger"),
                                    t.c("shell-chip"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.sidebar.projects.folder_change.dismiss_stuck();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-ink"))
                            .whitespace_normal()
                            .child(stuck.clone()),
                    ),
            );
            *child_ix += 1;
            return scroller;
        }

        if let Some(current) = &state.change.current {
            let waiting = current.phase == ProjectFolderChangePhase::Waiting && !state.renewing;
            let name = self.resolve_folder_change_project_name(&current.path);
            let subtitle = if waiting {
                let n = current.waiting_for.len();
                if t.zh {
                    format!("「{name}」正在等待 {n} 项运行结束")
                } else if n == 1 {
                    format!("“{name}” is waiting for 1 item to finish")
                } else {
                    format!("“{name}” is waiting for {n} items to finish")
                }
            } else if state.slow_start {
                t.tr(
                    "Finishing folder change on background service…",
                    "后台服务正在完成文件夹更换…",
                )
                .to_owned()
            } else {
                t.tr("Changing folder…", "正在更换文件夹…").to_owned()
            };
            scroller = scroller.child(
                col()
                    .id("projects-folder-change-active-banner")
                    .w_full()
                    .mt(px(4.))
                    .mb(px(4.))
                    .px(m.row_pad)
                    .py(px(7.))
                    .gap(px(5.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        row()
                            .w_full()
                            .gap(px(5.))
                            .child(icon(
                                if waiting {
                                    "Clock01Icon"
                                } else {
                                    "RefreshIcon"
                                },
                                13.,
                                t.c("shell-muted"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(if waiting {
                                        t.tr("Waiting for work to end", "正在等待运行结束")
                                    } else {
                                        t.tr("Changing the folder", "正在更换文件夹")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-muted"))
                            .whitespace_normal()
                            .child(subtitle),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(px(6.))
                            .justify_end()
                            .child(
                                div()
                                    .id("folder-change-banner-details")
                                    .role(Role::Button)
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-ink"))
                                    .bg(t.c("shell-chip"))
                                    .hover(|s| s.bg(t.c("shell-select")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let live_names: HashMap<String, String> = this
                                            .live
                                            .as_ref()
                                            .map(|live| {
                                                live.projects
                                                    .iter()
                                                    .map(|p| (p.path.clone(), p.name.clone()))
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        this.sidebar.projects.folder_change.open_active_modal(
                                            |p| {
                                                live_names.get(p).cloned().unwrap_or_else(|| {
                                                    folder_basename(p).to_owned()
                                                })
                                            },
                                        );
                                        cx.notify();
                                    }))
                                    .child(t.tr("Details", "详情")),
                            )
                            .when(waiting, |el| {
                                el.child(
                                    div()
                                        .id("folder-change-banner-cancel")
                                        .role(Role::Button)
                                        .px(px(7.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(t.c("danger"))
                                        .bg(t.c("danger-tint"))
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.request_cancel_folder_change(cx);
                                        }))
                                        .child(t.tr("Cancel", "取消")),
                                )
                            }),
                    ),
            );
            *child_ix += 1;
            return scroller;
        }

        if state.renewing || state.slow_start {
            scroller = scroller.child(
                row()
                    .id("projects-folder-change-renewing-banner")
                    .w_full()
                    .mt(px(4.))
                    .mb(px(4.))
                    .px(m.row_pad)
                    .py(px(6.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(icon("RefreshIcon", 13., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Changing folder…", "正在更换文件夹…")),
                    ),
            );
            *child_ix += 1;
            return scroller;
        }

        if state.dialog.is_none()
            && let Some(last) = state.visible_last_result()
        {
            let ok = last.ok;
            let title = if ok {
                t.tr("Folder changed", "文件夹已更换")
            } else {
                t.tr("The folder was not changed", "文件夹没有更换")
            };
            let detail = if ok {
                last.to.clone()
            } else {
                last.error.clone().unwrap_or_else(|| {
                    t.tr(
                        "Something went wrong, and everything was put back as it was.",
                        "更换时出错，所有内容都已退回原样。",
                    )
                    .to_owned()
                })
            };
            scroller = scroller.child(
                col()
                    .id("projects-folder-change-result-banner")
                    .w_full()
                    .mt(px(4.))
                    .mb(px(4.))
                    .px(m.row_pad)
                    .py(px(6.))
                    .gap(px(3.))
                    .rounded(px(8.))
                    .bg(if ok {
                        t.c("bg-surface")
                    } else {
                        t.c("danger-tint")
                    })
                    .border_1()
                    .border_color(if ok {
                        t.c("border-default")
                    } else {
                        t.c("danger-border")
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(5.))
                                    .child(icon(
                                        if ok { "Tick02Icon" } else { "Alert02Icon" },
                                        13.,
                                        if ok { t.c("shell-ink") } else { t.c("danger") },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if ok {
                                                t.c("shell-ink")
                                            } else {
                                                t.c("danger")
                                            })
                                            .child(title),
                                    ),
                            )
                            .child(
                                icon_btn(
                                    "folder-change-result-dismiss",
                                    (20., 20.),
                                    5.,
                                    "Cancel01Icon",
                                    11.5,
                                    t.tr("Dismiss", "关闭提示"),
                                    t.c("shell-muted"),
                                    t.c("shell-chip"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.sidebar.projects.folder_change.dismiss_result();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-muted"))
                            .whitespace_normal()
                            .child(detail),
                    ),
            );
            *child_ix += 1;
        }

        scroller
    }

    pub(crate) fn render_folder_change_dialog(
        &self,
        w: f32,
        h: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.sidebar.projects.folder_change.dialog.as_ref()?;
        let t = self.theme;
        let card_w = (w - 32.).clamp(340., 540.);
        let max_body_h = (h - 170.).clamp(200., 520.);
        let slow_start = self.sidebar.projects.folder_change.slow_start;

        let (title, body_el, footer_el, allow_backdrop_close): (String, Div, Div, bool) =
            match dialog {
                FolderChangeDialog::Checking {
                    project_name,
                    target_to,
                    ..
                } => {
                    let title = if t.zh {
                        format!("更换「{project_name}」的文件夹？")
                    } else {
                        format!("Change the folder of “{project_name}”?")
                    };
                    let body = col()
                        .w_full()
                        .gap(px(8.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(icon("RefreshIcon", 15., t.c("shell-muted")))
                                .child(
                                    div().text_size(px(13.)).text_color(t.c("shell-ink")).child(
                                        t.tr(
                                            "Looking up what changes with it…",
                                            "正在查看哪些内容要一起改…",
                                        ),
                                    ),
                                ),
                        )
                        .child(path_box(t.tr("New", "换成"), target_to, t));
                    let footer = row().w_full().justify_end().child(secondary_btn(
                        "fc-checking-cancel",
                        t.tr("Cancel", "取消"),
                        t,
                        cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                    ));
                    (title, body, footer, true)
                }
                FolderChangeDialog::Confirm {
                    project_path,
                    project_name,
                    check,
                    starting,
                    error,
                } => {
                    if let Some(refusal) = &check.refusal {
                        let title = t
                            .tr("The project can't use this folder", "不能换成这个文件夹")
                            .to_owned();
                        let body = col()
                            .w_full()
                            .gap(px(10.))
                            .child(
                                row()
                                    .w_full()
                                    .p(px(10.))
                                    .gap(px(8.))
                                    .rounded(px(8.))
                                    .bg(t.c("danger-tint"))
                                    .border_1()
                                    .border_color(t.c("danger-border"))
                                    .child(icon("Alert02Icon", 15., t.c("danger")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .whitespace_normal()
                                            .child(refusal_message(refusal, t)),
                                    ),
                            )
                            .child(path_box(t.tr("New", "换成"), &check.to, t));
                        let path_again = project_path.clone();
                        let footer = row()
                            .w_full()
                            .justify_end()
                            .gap(px(8.))
                            .child(secondary_btn(
                                "fc-refused-cancel",
                                t.tr("Cancel", "取消"),
                                t,
                                cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                            ))
                            .child(primary_btn(
                                "fc-refused-choose-other",
                                t.tr("Choose another folder", "选择其他文件夹"),
                                false,
                                t,
                                cx.listener(move |this, _, window, cx| {
                                    this.pick_project_change_folder(path_again.clone(), window, cx);
                                }),
                            ));
                        (title, body, footer, true)
                    } else {
                        let title = if t.zh {
                            format!("更换「{project_name}」的文件夹？")
                        } else {
                            format!("Change the folder of “{project_name}”?")
                        };
                        let mut body = col()
                        .w_full()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "Kettu points this project at the new folder. No file on disk is moved or deleted.",
                                    "Kettu 会把这个项目改到新的文件夹。磁盘上的文件不移动，也不删除。",
                                )),
                        )
                        .child(path_box(t.tr("Now", "现在"), project_path, t))
                        .child(path_box(t.tr("New", "换成"), &check.to, t));

                        if let Some(counts) = &check.counts {
                            body = append_counts_sections(body, counts, t);
                        }

                        body = body.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .whitespace_normal()
                            .child(t.tr(
                                "The change starts once every running session, Routine and script on this computer has ended, and nothing new runs meanwhile. Kettu's background service then restarts once.",
                                "这台电脑上所有正在运行的会话、定时任务和脚本结束后才会开始更换，等待时不接受新的运行。更换时 Kettu 的后台会重启一次。",
                            )),
                    );

                        if let Some(err) = error {
                            body = body.child(error_box(err, t));
                        }

                        let path_again = project_path.clone();
                        let path_start = project_path.clone();
                        let name_start = project_name.clone();
                        let to_start = check.to.clone();
                        let is_starting = *starting;
                        let footer = row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(secondary_btn(
                                "fc-confirm-choose-other",
                                t.tr("Choose another folder", "选择其他文件夹"),
                                t,
                                cx.listener(move |this, _, window, cx| {
                                    if !is_starting {
                                        this.pick_project_change_folder(
                                            path_again.clone(),
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            ))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(secondary_btn(
                                        "fc-confirm-cancel",
                                        t.tr("Cancel", "取消"),
                                        t,
                                        cx.listener(|this, _, _, cx| {
                                            this.close_folder_change_dialog(cx);
                                        }),
                                    ))
                                    .child(primary_btn(
                                        "fc-confirm-submit",
                                        if is_starting {
                                            t.tr("Starting…", "正在开始…")
                                        } else {
                                            t.tr("Change folder", "更换文件夹")
                                        },
                                        is_starting,
                                        t,
                                        cx.listener(move |this, _, _, cx| {
                                            if !is_starting {
                                                this.request_change_project_folder(
                                                    path_start.clone(),
                                                    name_start.clone(),
                                                    to_start.clone(),
                                                    false,
                                                    cx,
                                                );
                                            }
                                        }),
                                    )),
                            );
                        (title, body, footer, !is_starting)
                    }
                }
                FolderChangeDialog::LostProject {
                    opened_folder,
                    lost,
                    submitting,
                    error,
                } => {
                    let title = if t.zh {
                        format!("「{}」的文件夹不在了", lost.name)
                    } else {
                        format!("The folder of “{}” is gone", lost.name)
                    };
                    let can_move = lost.check.refusal.is_none();
                    let mut body = col().w_full().gap(px(10.));
                    if can_move {
                        body = body
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-ink"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "The folder you opened is an extra folder of this project. Move the project here to keep its sessions and settings, or open the folder as a new project and leave this one as it is. No file on disk is moved or deleted.",
                                    "你打开的是这个项目的附加文件夹。可以把项目移到这里，保留会话和设置；也可以把它作为新项目打开，原来的项目保持不变。磁盘上的文件不移动，也不删除。",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "If the old folder is on a disk or share that isn't connected, cancel and connect it first.",
                                    "如果旧文件夹在没有连接的硬盘或网络盘上，请先取消，连接后再打开。",
                                )),
                        );
                        if !lost.others.is_empty() {
                            let names = lost.others.join(t.tr(", ", "、"));
                            body = body.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .whitespace_normal()
                                .child(if t.zh {
                                    format!(
                                        "它也是 {names} 的附加文件夹，那边自己的文件夹也不在了。把项目移到这里后，它会从那边的列表里去掉。"
                                    )
                                } else {
                                    format!(
                                        "It is also an extra folder of {names}, whose own folder is gone too. If you move the project here, it leaves that list."
                                    )
                                }),
                        );
                        }
                        body = body
                            .child(path_box(t.tr("Now", "现在"), &lost.path, t))
                            .child(path_box(t.tr("New", "换成"), &lost.check.to, t));
                        if let Some(counts) = &lost.check.counts {
                            body = append_counts_sections(body, counts, t);
                        }
                    } else {
                        body = body.child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .whitespace_normal()
                            .child(t.tr(
                                "The folder you opened is an extra folder of this project, but the project can't be moved here. You can open it as a new project, which leaves this one as it is.",
                                "你打开的是这个项目的附加文件夹，但项目不能移到这里。可以把它作为新项目打开，原来的项目保持不变。",
                            )),
                    );
                        if let Some(refusal) = &lost.check.refusal {
                            body = body.child(error_box(&refusal_message(refusal, t), t));
                        }
                    }
                    if let Some(err) = error {
                        body = body.child(error_box(err, t));
                    }

                    let is_submitting = *submitting;
                    let opened_as_new = opened_folder.clone();
                    let lost_path = lost.path.clone();
                    let lost_name = lost.name.clone();
                    let target_to = lost.check.to.clone();
                    let footer = row()
                        .w_full()
                        .justify_end()
                        .gap(px(8.))
                        .child(secondary_btn(
                            "fc-lost-cancel",
                            t.tr("Cancel", "取消"),
                            t,
                            cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                        ))
                        .when(can_move, |el| {
                            el.child(secondary_btn(
                                "fc-lost-as-new",
                                t.tr("Open as new project", "作为新项目打开"),
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    if !is_submitting {
                                        this.request_open_project_as_new(opened_as_new.clone(), cx);
                                    }
                                }),
                            ))
                            .child(primary_btn(
                                "fc-lost-move",
                                if is_submitting {
                                    t.tr("Starting…", "正在开始…")
                                } else {
                                    t.tr("Move project here", "把项目移到这里")
                                },
                                is_submitting,
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    if !is_submitting {
                                        this.request_change_project_folder(
                                            lost_path.clone(),
                                            lost_name.clone(),
                                            target_to.clone(),
                                            true,
                                            cx,
                                        );
                                    }
                                }),
                            ))
                        })
                        .when(!can_move, |el| {
                            let opened_only_new = opened_folder.clone();
                            el.child(primary_btn(
                                "fc-lost-only-as-new",
                                t.tr("Open as new project", "作为新项目打开"),
                                is_submitting,
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    if !is_submitting {
                                        this.request_open_project_as_new(
                                            opened_only_new.clone(),
                                            cx,
                                        );
                                    }
                                }),
                            ))
                        });
                    (title, body, footer, !is_submitting)
                }
                FolderChangeDialog::Waiting {
                    project_name,
                    current,
                    cancelling,
                    error,
                } => {
                    let title = t
                        .tr("Waiting for work to end", "正在等待运行结束")
                        .to_owned();
                    let intro = if t.zh {
                        format!(
                            "以下内容结束后，「{project_name}」会自动换到新文件夹。等待时不接受新的运行。"
                        )
                    } else {
                        format!(
                            "“{project_name}” gets its new folder as soon as these have ended. Nothing new runs meanwhile."
                        )
                    };
                    let mut wait_list = col().w_full().gap(px(5.));
                    for (ix, item) in current.waiting_for.iter().enumerate() {
                        let label = if item.title.trim().is_empty() {
                            item.id.clone()
                        } else {
                            item.title.clone()
                        };
                        wait_list = wait_list.child(
                            row()
                                .id(("fc-wait-item", ix))
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .gap(px(8.))
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(999.))
                                        .bg(t.c("shell-chip"))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-muted"))
                                        .child(wait_kind_label(item.kind, t)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(label),
                                ),
                        );
                    }
                    let mut body = col()
                        .w_full()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .whitespace_normal()
                                .child(intro),
                        )
                        .child(wait_list);
                    if let Some(err) = error {
                        body = body.child(error_box(err, t));
                    }
                    let is_cancelling = *cancelling;
                    let footer = row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .child(danger_btn(
                            "fc-waiting-cancel",
                            t.tr("Cancel the change", "取消更换"),
                            is_cancelling,
                            t,
                            cx.listener(move |this, _, _, cx| {
                                if !is_cancelling {
                                    this.request_cancel_folder_change(cx);
                                }
                            }),
                        ))
                        .child(secondary_btn(
                            "fc-waiting-background",
                            t.tr("Wait in the background", "在后台等待"),
                            t,
                            cx.listener(|this, _, _, cx| {
                                this.sidebar.projects.folder_change.wait_in_background();
                                cx.notify();
                            }),
                        ));
                    (title, body, footer, true)
                }
                FolderChangeDialog::Moving {
                    project_name,
                    path,
                    to,
                } => {
                    let title = t.tr("Changing the folder", "正在更换文件夹").to_owned();
                    let mut body = col()
                    .w_full()
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("RefreshIcon", 15., t.c("shell-muted")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .whitespace_normal()
                                    .child(t.tr(
                                        "Kettu's background service is restarting. If this is interrupted, the next start finishes it or puts everything back.",
                                        "Kettu 的后台正在重启。如果中途断开，下次启动会继续完成，或者全部退回。",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(project_name.clone()),
                    )
                    .child(path_box(t.tr("Now", "现在"), path, t))
                    .child(path_box(t.tr("New", "换成"), to, t));
                    if slow_start {
                        body = body.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Updating databases and project files…",
                                    "正在更新数据库与项目文件…",
                                )),
                        );
                    }
                    let footer = row().w_full().justify_end().child(secondary_btn(
                        "fc-moving-hide",
                        t.tr("Wait in the background", "在后台等待"),
                        t,
                        cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                    ));
                    (title, body, footer, false)
                }
                FolderChangeDialog::Result {
                    project_name,
                    result,
                } => {
                    let ok = result.ok;
                    let title = if ok {
                        t.tr("Folder changed", "文件夹已更换").to_owned()
                    } else {
                        t.tr("The folder was not changed", "文件夹没有更换")
                            .to_owned()
                    };
                    let mut body = col().w_full().gap(px(10.));
                    if ok {
                        let intro = if t.zh {
                            format!("「{project_name}」现在使用这个文件夹：")
                        } else {
                            format!("“{project_name}” now uses this folder:")
                        };
                        body = body
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .whitespace_normal()
                                    .child(intro),
                            )
                            .child(path_box(t.tr("New", "换成"), &result.to, t));
                    } else {
                        body = body.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-ink"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "Something went wrong, and everything was put back as it was.",
                                    "更换时出错，所有内容都已退回原样。",
                                )),
                        );
                        if let Some(err) = &result.error {
                            body = body.child(error_box(err, t));
                        }
                    }
                    let footer = row().w_full().justify_end().child(primary_btn(
                        "fc-result-done",
                        if ok {
                            t.tr("Done", "完成")
                        } else {
                            t.tr("Close", "关闭")
                        },
                        false,
                        t,
                        cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                    ));
                    (title, body, footer, true)
                }
                FolderChangeDialog::Stuck { message } => {
                    let title = t
                        .tr(
                            "The change of folder isn't finished",
                            "更换文件夹还没有完成",
                        )
                        .to_owned();
                    let body = col().w_full().gap(px(10.)).child(error_box(message, t));
                    let footer = row().w_full().justify_end().child(primary_btn(
                        "fc-stuck-close",
                        t.tr("Close", "关闭"),
                        false,
                        t,
                        cx.listener(|this, _, _, cx| this.close_folder_change_dialog(cx)),
                    ));
                    (title, body, footer, true)
                }
            };

        let header = row()
            .w_full()
            .px(px(18.))
            .py(px(14.))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                icon_btn(
                    "fc-dialog-close",
                    (24., 24.),
                    6.,
                    "Cancel01Icon",
                    14.,
                    t.tr("Close", "关闭"),
                    t.c("shell-muted"),
                    t.c("shell-chip"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_folder_change_dialog(cx);
                })),
            );

        let body_scroll = col()
            .id("folder-change-dialog-body")
            .w_full()
            .max_h(px(max_body_h))
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(14.))
            .child(body_el);

        let footer_wrap = row()
            .w_full()
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(footer_el);

        let card = col()
            .id("folder-change-dialog-card")
            .w(px(card_w))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && allow_backdrop_close {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close_folder_change_dialog(cx);
                }
            }))
            .child(header)
            .child(body_scroll)
            .child(footer_wrap);

        Some(
            div()
                .id("folder-change-dialog-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.56 } else { 0.34 }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if allow_backdrop_close {
                            this.close_folder_change_dialog(cx);
                        }
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn path_box(label: &'static str, path: &str, t: Theme) -> Div {
    col()
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .gap(px(2.))
        .rounded(px(7.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-faint"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-ink"))
                .whitespace_normal()
                .child(path.to_owned()),
        )
}

fn error_box(message: &str, t: Theme) -> Div {
    row()
        .w_full()
        .p(px(9.))
        .gap(px(7.))
        .rounded(px(7.))
        .bg(t.c("danger-tint"))
        .border_1()
        .border_color(t.c("danger-border"))
        .child(icon("Alert02Icon", 14., t.c("danger")))
        .child(
            div()
                .flex_1()
                .text_size(px(12.))
                .text_color(t.c("shell-ink"))
                .whitespace_normal()
                .child(message.to_owned()),
        )
}

fn append_counts_sections(mut body: Div, counts: &ProjectMoveCounts, t: Theme) -> Div {
    let mut follows = col()
        .w_full()
        .p(px(10.))
        .gap(px(4.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(t.tr("Changes", "一起改")),
        );
    for line in move_count_lines(counts, t) {
        follows = follows.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-muted"))
                .whitespace_normal()
                .child(format!("• {line}")),
        );
    }
    body = body.child(follows);

    let stays_items = [
        t.tr("The files in both folders", "两个文件夹里的文件"),
        t.tr(
            "The old path where messages and prompts mention it",
            "消息和提示词里写到的旧路径",
        ),
        t.tr(
            "What other computers hold about this project, such as access of their Bots; choose it again there",
            "其他电脑上对这个项目的引用，比如那里的 Bot 授权，要在那台电脑上重新选",
        ),
        t.tr(
            "What you allowed the hooks and MCP servers of the old folder; Kettu asks again",
            "旧文件夹里的钩子和 MCP 服务器得到的许可，到新文件夹会重新询问",
        ),
    ];
    let mut stays = col()
        .w_full()
        .p(px(10.))
        .gap(px(4.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(t.tr("Stays", "不会改")),
        );
    for line in stays_items {
        stays = stays.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-muted"))
                .whitespace_normal()
                .child(format!("• {line}")),
        );
    }
    body = body.child(stays);

    if !counts.worktrees.is_empty() {
        let count = counts.worktrees.len();
        let note = if t.zh {
            format!(
                "有 {count} 个会话在用 git 工作树。如果仓库已经搬到新文件夹，工作树可能连不上它；到新文件夹里运行 git worktree repair，并在后面写上工作树的路径。Kettu 不会自动运行它。"
            )
        } else if count == 1 {
            "1 session uses a git worktree. If the repository was moved to the new folder, the worktree may have lost it; run git worktree repair in the new folder, followed by the worktree's path. Kettu does not run it for you.".to_owned()
        } else {
            format!(
                "{count} sessions use git worktrees. If the repository was moved to the new folder, they may have lost it; run git worktree repair in the new folder, followed by the worktrees' paths. Kettu does not run it for you."
            )
        };
        body = body.child(
            div()
                .w_full()
                .p(px(9.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(11.5))
                .text_color(t.c("warning"))
                .whitespace_normal()
                .child(note),
        );
    }

    if !counts.agents_unsure.is_empty() {
        let joined = counts.agents_unsure.join(t.tr(", ", "、"));
        let note = if t.zh {
            format!(
                "{joined} 不一定能从新文件夹接上它自己的历史。接不上时，Kettu 会开始新的对话，并带上这里保存的记录。"
            )
        } else {
            format!(
                "{joined} may not find its own history from the new folder. If so, Kettu starts a new conversation and hands over the one saved here."
            )
        };
        body = body.child(
            div()
                .w_full()
                .p(px(9.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(11.5))
                .text_color(t.c("shell-muted"))
                .whitespace_normal()
                .child(note),
        );
    }

    body
}

fn secondary_btn(
    id: &'static str,
    label: &'static str,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .bg(t.c("shell-chip"))
        .text_size(px(12.))
        .text_color(t.c("shell-ink"))
        .hover(|s| s.bg(t.c("shell-select")))
        .on_click(on_click)
        .child(label)
}

fn primary_btn(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(7.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .when(!disabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .bg(t.c("control-on"))
                .text_color(t.c("bg-surface"))
                .hover(|s| s.opacity(0.9))
                .on_click(on_click)
        })
        .when(disabled, |el| {
            el.opacity(0.45)
                .bg(t.c("shell-chip"))
                .text_color(t.c("shell-faint"))
        })
        .child(label)
}

fn danger_btn(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .px(px(12.))
        .py(px(6.))
        .rounded(px(7.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .when(!disabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .bg(t.c("danger-tint"))
                .text_color(t.c("danger"))
                .hover(|s| s.opacity(0.85))
                .on_click(on_click)
        })
        .when(disabled, |el| {
            el.opacity(0.45)
                .bg(t.c("shell-chip"))
                .text_color(t.c("shell-faint"))
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_deserialization_covers_check_open_check_folder_and_folder_change() {
        let check: ProjectFolderCheck = serde_json::from_value(json!({
            "to": "/new/app",
            "refusal": null,
            "counts": {
                "sessions": 3,
                "archivedSessions": 1,
                "routines": 2,
                "bots": 1,
                "scripts": 1,
                "memories": 2,
                "artifacts": 4,
                "tasks": 1,
                "autofix": 1,
                "projectsInside": 1,
                "worktrees": [{ "sessionId": "s-1", "path": "/new/app/.wt" }],
                "agents": ["Claude Code", "Pi"],
                "agentsUnsure": ["Pi"]
            }
        }))
        .expect("deserialize counts check");
        assert_eq!(check.to, "/new/app");
        assert!(check.refusal.is_none());
        let counts = check.counts.expect("counts");
        assert_eq!(counts.sessions, 3);
        assert_eq!(counts.archived_sessions, 1);
        assert_eq!(counts.worktrees.len(), 1);
        assert_eq!(counts.agents_unsure, vec!["Pi".to_owned()]);

        for (raw, expected) in [
            (json!({"reason": "missing"}), ProjectMoveRefusal::Missing),
            (json!({"reason": "same"}), ProjectMoveRefusal::Same),
            (json!({"reason": "inside"}), ProjectMoveRefusal::Inside),
            (json!({"reason": "contains"}), ProjectMoveRefusal::Contains),
            (
                json!({"reason": "restricted"}),
                ProjectMoveRefusal::Restricted,
            ),
            (
                json!({"reason": "project", "name": "Alpha"}),
                ProjectMoveRefusal::Project {
                    name: "Alpha".into(),
                },
            ),
            (
                json!({"reason": "extra", "name": "Beta"}),
                ProjectMoveRefusal::Extra {
                    name: "Beta".into(),
                },
            ),
            (
                json!({"reason": "space", "missing": 2048}),
                ProjectMoveRefusal::Space { missing: 2048 },
            ),
        ] {
            let parsed: ProjectFolderCheck = serde_json::from_value(json!({
                "to": "/bad",
                "refusal": raw,
                "counts": null
            }))
            .expect("deserialize refusal");
            assert_eq!(parsed.refusal, Some(expected));
            assert!(parsed.counts.is_none());
        }

        let open_none: ProjectOpenCheck =
            serde_json::from_value(json!({ "lost": null })).expect("deserialize open none");
        assert!(open_none.lost.is_none());

        let open_lost: ProjectOpenCheck = serde_json::from_value(json!({
            "lost": {
                "path": "/gone/app",
                "name": "Gone App",
                "archived": true,
                "others": ["Sibling"],
                "check": {
                    "to": "/extra/dir",
                    "refusal": null,
                    "counts": { "sessions": 2 }
                }
            }
        }))
        .expect("deserialize open lost");
        let lost = open_lost.lost.expect("lost offer");
        assert_eq!(lost.path, "/gone/app");
        assert!(lost.archived);
        assert_eq!(lost.others, vec!["Sibling".to_owned()]);
        assert_eq!(lost.check.counts.unwrap().sessions, 2);

        let change: ProjectFolderChange = serde_json::from_value(json!({
            "current": {
                "id": "mv-1",
                "path": "/old/app",
                "to": "/new/app",
                "phase": "waiting",
                "waitingFor": [
                    { "kind": "session", "id": "s1", "title": "Fix bug" },
                    { "kind": "routine", "id": "r1", "title": "Nightly" },
                    { "kind": "task", "id": "t1", "title": "Build" },
                    { "kind": "terminal", "id": "term1", "title": "dev server" }
                ]
            },
            "last": {
                "id": "mv-0",
                "path": "/prev",
                "to": "/old/app",
                "ok": false,
                "error": "disk full"
            }
        }))
        .expect("deserialize folder change");
        let cur = change.current.expect("current");
        assert_eq!(cur.phase, ProjectFolderChangePhase::Waiting);
        assert_eq!(cur.waiting_for.len(), 4);
        assert_eq!(cur.waiting_for[3].kind, ProjectMoveWaitKind::Terminal);
        let last = change.last.expect("last");
        assert!(!last.ok);
        assert_eq!(last.error.as_deref(), Some("disk full"));
    }

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn state_transitions_cover_confirm_refusal_waiting_cancel_and_lost_adopt() {
        let mut state = FolderChangeState::default();
        let theme = test_theme(false);

        // 1. Check folder -> confirm with counts -> waiting -> cancel.
        state.apply_check_folder(
            "/old".into(),
            "App".into(),
            ProjectFolderCheck {
                to: "/new".into(),
                refusal: None,
                counts: Some(ProjectMoveCounts {
                    sessions: 2,
                    ..ProjectMoveCounts::default()
                }),
            },
        );
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::Confirm { ref check, .. }) if check.refusal.is_none()
        ));

        let waiting_change = ProjectFolderChange {
            current: Some(ProjectFolderChangeCurrent {
                id: "mv-1".into(),
                path: "/old".into(),
                to: "/new".into(),
                phase: ProjectFolderChangePhase::Waiting,
                waiting_for: vec![ProjectMoveWait {
                    kind: ProjectMoveWaitKind::Session,
                    id: "s-1".into(),
                    title: "Working".into(),
                }],
            }),
            last: None,
        };
        state.apply_change_state(waiting_change.clone(), false, false, None, |_| "App".into());
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::Waiting { .. })
        ));

        // Background wait closes modal while keeping active banner state.
        state.wait_in_background();
        assert!(state.dialog.is_none());
        assert!(state.background_waiting);
        assert!(state.is_in_progress());

        // Re-open active modal and fail cancel (change already began).
        state.open_active_modal(|_| "App".into());
        state.apply_cancel_reply(false, theme);
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::Waiting { error: Some(_), .. })
        ));

        // Succeeding cancel clears waiting state and closes dialog.
        state.apply_cancel_reply(true, theme);
        assert!(state.dialog.is_none());
        assert!(state.change.current.is_none());
        assert!(!state.background_waiting);

        // 2. Moving -> done result -> dismiss does not re-show same result id.
        state.apply_change_state(
            ProjectFolderChange {
                current: Some(ProjectFolderChangeCurrent {
                    id: "mv-2".into(),
                    path: "/old".into(),
                    to: "/new".into(),
                    phase: ProjectFolderChangePhase::Moving,
                    waiting_for: vec![],
                }),
                last: None,
            },
            true,
            true,
            None,
            |_| "App".into(),
        );
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::Moving { .. })
        ));
        let completed = state.apply_change_state(
            ProjectFolderChange {
                current: None,
                last: Some(ProjectFolderChangeResult {
                    id: "mv-2".into(),
                    path: "/old".into(),
                    to: "/new".into(),
                    ok: true,
                    error: None,
                }),
            },
            false,
            false,
            None,
            |_| "App".into(),
        );
        assert!(completed);
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::Result { ref result, .. }) if result.ok
        ));
        state.dismiss_result();
        assert!(state.dialog.is_none());
        assert!(state.visible_last_result().is_none());

        // 3. Lost project adoption vs direct open & refusal fallback.
        assert_eq!(
            state.apply_open_check("/plain".into(), ProjectOpenCheck { lost: None }),
            OpenCheckOutcome::AddDirectly("/plain".into())
        );
        let outcome = state.apply_open_check(
            "/extra".into(),
            ProjectOpenCheck {
                lost: Some(LostProjectOffer {
                    path: "/gone".into(),
                    name: "Gone".into(),
                    archived: false,
                    others: vec![],
                    check: ProjectFolderCheck {
                        to: "/extra".into(),
                        refusal: None,
                        counts: Some(ProjectMoveCounts::default()),
                    },
                }),
            },
        );
        assert_eq!(outcome, OpenCheckOutcome::PromptLost);
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::LostProject { .. })
        ));
        state.apply_start_refusal(
            "/gone".into(),
            "Gone".into(),
            "/extra".into(),
            ProjectMoveRefusal::Restricted,
            true,
        );
        assert!(matches!(
            state.dialog,
            Some(FolderChangeDialog::LostProject { ref lost, .. })
                if lost.check.refusal == Some(ProjectMoveRefusal::Restricted)
        ));

        // 4. Stuck status and disconnect cleanup.
        state.apply_status_only(false, false, Some("journal locked".into()));
        assert_eq!(state.stuck.as_deref(), Some("journal locked"));
        state.disconnect();
        assert!(state.dialog.is_none());
        assert!(state.stuck.is_none());
        assert!(!state.initial_loaded);
    }
}
