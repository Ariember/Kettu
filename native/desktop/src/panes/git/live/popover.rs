//! Top-bar live `BranchPopover` and inline `BranchSwitcher` renderer matching upstream
//! `features/git/branch-popover.tsx` and `features/git/branch-switcher.tsx`.
//!
//! Entry points for `composer/branch.rs`:
//! - `Workbench::render_live_branch_popover_with_close(width, max_height, on_close, window, cx)`
//! - `Workbench::render_live_branch_switcher_with_close(width, max_height, on_close, window, cx)`
//! - `Workbench::open_live_branch_switcher(window, cx)`
//! - `Workbench::close_live_branch_switcher()`

use super::{MONO_FONT, badge, empty, hint, icon_tool_btn, line_counts, pane_btn, sections};
use crate::{
    Workbench,
    composer::worktree::{
        ExistingWorktreeSelection, PickedWorktreeBranch, WorktreeBranchAction,
        resolve_picked_worktree_branch,
    },
    git_live::{
        ActiveRepoView, Branch, Change, ChecksState, HostingProvider, MergeState, Page,
        PopoverClose, PrState, PullRequestView, PushTarget, Request, avatar, continue_command_for,
        is_valid_branch_name, workspace_relative_from_repo_path,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, KeyDownEvent, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size, input::Input, scroll::ScrollableElement as _, tooltip::Tooltip,
};
use std::{
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

const CHANGES_SHOWN: usize = 4;
const LOCAL_COMMITS_SHOWN: usize = 3;
const PUSHED_COMMITS_SHOWN: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JourneyId {
    Uncommitted,
    Local,
    Pushed,
    Pr,
    Merge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JourneyTone {
    Todo,
    Hold,
    Now,
    Done,
    Fail,
    Merged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JourneyStep {
    pub id: JourneyId,
    pub tone: JourneyTone,
    pub count: Option<usize>,
    pub label_en: &'static str,
    pub label_zh: &'static str,
    pub note_en: Option<String>,
    pub note_zh: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextKind {
    Conflicts,
    Continue,
    Commit,
    NoBranch,
    PublishRepo,
    Blocked,
    Diverged,
    Pull,
    Push,
    PublishBranch,
    CreatePr,
    FixChecks,
    Waiting,
    Merge,
    Merged,
    Closed,
    UpToDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextAction {
    ResolveConflicts,
    CopyContinue,
    OpenCommit,
    PublishRepo,
    RebaseWithAgent,
    Pull,
    Push,
    PublishBranch,
    CreatePr,
    FixChecks,
    OpenPr,
    OpenChanges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NextStep {
    pub kind: NextKind,
    pub tone: &'static str,
    pub title_en: String,
    pub title_zh: String,
    pub note_en: String,
    pub note_zh: String,
    pub primary: Option<NextAction>,
    pub secondary: Option<NextAction>,
}

struct ActionButtonSpec<'a> {
    id: &'static str,
    action: NextAction,
    primary: bool,
    disabled: bool,
    continue_cmd: Option<&'static str>,
    close: &'a PopoverClose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SwitcherEnterTarget {
    CloseCurrent,
    Switch(String),
    Worktree(String),
    Create(String),
    None,
}

pub(crate) fn compute_journey(
    repo: &ActiveRepoView<'_>,
    pr: Option<&PullRequestView>,
    merge: &MergeState,
) -> [JourneyStep; 5] {
    let dirty = repo.files.len() + repo.omitted;
    let local = repo.upstream.map_or_else(
        || repo.commits.iter().filter(|c| !c.pushed).count(),
        |u| u.ahead,
    );
    let pushed = repo.commits.iter().filter(|c| c.pushed).count();
    let behind = repo.upstream.map_or(0, |u| u.behind);

    let first = if repo.conflicts > 0 {
        JourneyStep {
            id: JourneyId::Uncommitted,
            tone: JourneyTone::Fail,
            count: Some(repo.conflicts),
            label_en: "Conflicts",
            label_zh: "冲突",
            note_en: Some(format!("{} files", repo.conflicts)),
            note_zh: Some(format!("{} 个文件", repo.conflicts)),
        }
    } else if dirty > 0 {
        JourneyStep {
            id: JourneyId::Uncommitted,
            tone: JourneyTone::Hold,
            count: Some(dirty),
            label_en: "Changes",
            label_zh: "未提交",
            note_en: Some(format!("{dirty} files")),
            note_zh: Some(format!("{dirty} 个文件")),
        }
    } else {
        JourneyStep {
            id: JourneyId::Uncommitted,
            tone: JourneyTone::Todo,
            count: None,
            label_en: "Changes",
            label_zh: "未提交",
            note_en: None,
            note_zh: None,
        }
    };

    let second = if local > 0 {
        JourneyStep {
            id: JourneyId::Local,
            tone: JourneyTone::Now,
            count: Some(local),
            label_en: "Local",
            label_zh: "本地",
            note_en: Some(format!("{local} commits")),
            note_zh: Some(format!("{local} 条提交")),
        }
    } else {
        JourneyStep {
            id: JourneyId::Local,
            tone: JourneyTone::Todo,
            count: None,
            label_en: "Local",
            label_zh: "本地",
            note_en: None,
            note_zh: None,
        }
    };

    let third = if behind > 0 {
        JourneyStep {
            id: JourneyId::Pushed,
            tone: JourneyTone::Hold,
            count: Some(behind),
            label_en: "To pull",
            label_zh: "待拉取",
            note_en: Some(format!("{behind} commits")),
            note_zh: Some(format!("{behind} 条提交")),
        }
    } else if pushed > 0 {
        JourneyStep {
            id: JourneyId::Pushed,
            tone: JourneyTone::Done,
            count: None,
            label_en: "Pushed",
            label_zh: "已推送",
            note_en: Some(format!("{pushed} commits")),
            note_zh: Some(format!("{pushed} 条提交")),
        }
    } else {
        let published = repo.upstream.is_some();
        JourneyStep {
            id: JourneyId::Pushed,
            tone: JourneyTone::Todo,
            count: None,
            label_en: "Remote",
            label_zh: "远端",
            note_en: Some(
                if published {
                    "Published"
                } else {
                    "Not published"
                }
                .to_owned(),
            ),
            note_zh: Some(if published { "已发布" } else { "未发布" }.to_owned()),
        }
    };

    let (fourth, fifth) = match pr {
        Some(PullRequestView::Pr(info)) => {
            let is_mr = info.provider == HostingProvider::Gitlab;
            let pr_label_en = if is_mr { "MR" } else { "PR" };
            let pr_label_zh = if is_mr { "MR" } else { "PR" };
            match info.state {
                PrState::Merged => (
                    JourneyStep {
                        id: JourneyId::Pr,
                        tone: JourneyTone::Done,
                        count: None,
                        label_en: pr_label_en,
                        label_zh: pr_label_zh,
                        note_en: Some(format!("#{}", info.number)),
                        note_zh: Some(format!("#{}", info.number)),
                    },
                    JourneyStep {
                        id: JourneyId::Merge,
                        tone: JourneyTone::Merged,
                        count: None,
                        label_en: "Merged",
                        label_zh: "已合并",
                        note_en: Some("Done".to_owned()),
                        note_zh: Some("完成".to_owned()),
                    },
                ),
                PrState::Closed => (
                    JourneyStep {
                        id: JourneyId::Pr,
                        tone: JourneyTone::Todo,
                        count: None,
                        label_en: pr_label_en,
                        label_zh: pr_label_zh,
                        note_en: Some("Closed".to_owned()),
                        note_zh: Some("已关闭".to_owned()),
                    },
                    JourneyStep {
                        id: JourneyId::Merge,
                        tone: JourneyTone::Todo,
                        count: None,
                        label_en: "Merge",
                        label_zh: "合并",
                        note_en: None,
                        note_zh: None,
                    },
                ),
                PrState::Draft => (
                    JourneyStep {
                        id: JourneyId::Pr,
                        tone: JourneyTone::Hold,
                        count: None,
                        label_en: pr_label_en,
                        label_zh: pr_label_zh,
                        note_en: Some("Draft".to_owned()),
                        note_zh: Some("草稿".to_owned()),
                    },
                    JourneyStep {
                        id: JourneyId::Merge,
                        tone: JourneyTone::Todo,
                        count: None,
                        label_en: "Merge",
                        label_zh: "合并",
                        note_en: None,
                        note_zh: None,
                    },
                ),
                PrState::Open => {
                    let failed = info.checks.state == ChecksState::Failing;
                    let pr_tone = if failed {
                        JourneyTone::Fail
                    } else if info.checks.state == ChecksState::Passing {
                        JourneyTone::Done
                    } else {
                        JourneyTone::Now
                    };
                    let pr_note_en = if failed {
                        "Checks failed"
                    } else if info.checks.state == ChecksState::Passing {
                        "Checks passed"
                    } else {
                        "Open"
                    };
                    let pr_note_zh = if failed {
                        "检查失败"
                    } else if info.checks.state == ChecksState::Passing {
                        "检查通过"
                    } else {
                        "进行中"
                    };
                    let ready = info
                        .is_ready_to_merge(merge.options.as_ref().and_then(|opts| opts.blocker));
                    (
                        JourneyStep {
                            id: JourneyId::Pr,
                            tone: pr_tone,
                            count: None,
                            label_en: pr_label_en,
                            label_zh: pr_label_zh,
                            note_en: Some(pr_note_en.to_owned()),
                            note_zh: Some(pr_note_zh.to_owned()),
                        },
                        JourneyStep {
                            id: JourneyId::Merge,
                            tone: if ready {
                                JourneyTone::Now
                            } else {
                                JourneyTone::Todo
                            },
                            count: None,
                            label_en: "Merge",
                            label_zh: "合并",
                            note_en: ready.then(|| "Ready".to_owned()),
                            note_zh: ready.then(|| "可合并".to_owned()),
                        },
                    )
                }
            }
        }
        _ => (
            JourneyStep {
                id: JourneyId::Pr,
                tone: JourneyTone::Todo,
                count: None,
                label_en: "PR",
                label_zh: "PR",
                note_en: None,
                note_zh: None,
            },
            JourneyStep {
                id: JourneyId::Merge,
                tone: JourneyTone::Todo,
                count: None,
                label_en: "Merge",
                label_zh: "合并",
                note_en: None,
                note_zh: None,
            },
        ),
    };

    [first, second, third, fourth, fifth]
}

pub(crate) fn compute_next_step(
    repo: &ActiveRepoView<'_>,
    default_branch: Option<&str>,
    pr: Option<&PullRequestView>,
    merge: &MergeState,
) -> NextStep {
    if repo.conflicts > 0 {
        return NextStep {
            kind: NextKind::Conflicts,
            tone: "danger",
            title_en: format!("{} conflict(s) to resolve", repo.conflicts),
            title_zh: format!("有 {} 个冲突文件待解决", repo.conflicts),
            note_en: "Resolve conflicts before continuing or committing.".to_owned(),
            note_zh: "请先解决冲突后再继续或提交。".to_owned(),
            primary: Some(NextAction::ResolveConflicts),
            secondary: repo
                .operation
                .and_then(continue_command_for)
                .map(|_| NextAction::CopyContinue),
        };
    }
    if let Some(op) = repo.operation {
        return NextStep {
            kind: NextKind::Continue,
            tone: "warning",
            title_en: format!("{op} in progress"),
            title_zh: format!("{op} 正在进行中"),
            note_en: "Conflicts are resolved; continue the Git operation.".to_owned(),
            note_zh: "冲突已解决，可复制命令继续完成操作。".to_owned(),
            primary: continue_command_for(op).map(|_| NextAction::CopyContinue),
            secondary: None,
        };
    }
    let dirty = repo.files.len() + repo.omitted;
    if dirty > 0 {
        return NextStep {
            kind: NextKind::Commit,
            tone: "primary-from",
            title_en: format!("{dirty} uncommitted file(s)"),
            title_zh: format!("{dirty} 个未提交文件"),
            note_en: format!("+{} −{}", repo.insertions, repo.deletions),
            note_zh: format!("+{} −{}", repo.insertions, repo.deletions),
            primary: Some(NextAction::OpenCommit),
            secondary: None,
        };
    }
    if repo.detached || repo.branch.is_none() || repo.oid.is_none() {
        return NextStep {
            kind: NextKind::NoBranch,
            tone: "warning",
            title_en: if repo.detached {
                "Detached HEAD".to_owned()
            } else {
                "No commits yet".to_owned()
            },
            title_zh: if repo.detached {
                "HEAD 已分离".to_owned()
            } else {
                "尚无提交".to_owned()
            },
            note_en: "Switch to or create a branch to push and open a PR.".to_owned(),
            note_zh: "请切换到已有分支或新建分支后再推送与创建 PR。".to_owned(),
            primary: Some(NextAction::OpenChanges),
            secondary: None,
        };
    }
    if repo.can_publish_repo() {
        return NextStep {
            kind: NextKind::PublishRepo,
            tone: "primary-from",
            title_en: "Publish repository".to_owned(),
            title_zh: "发布仓库到 GitHub".to_owned(),
            note_en: "Create a GitHub remote and push this branch.".to_owned(),
            note_zh: "创建 GitHub 远程仓库并推送当前分支。".to_owned(),
            primary: Some(NextAction::PublishRepo),
            secondary: None,
        };
    }
    if let Some(upstream) = repo.upstream {
        if upstream.ahead > 0 && upstream.behind > 0 {
            return NextStep {
                kind: NextKind::Diverged,
                tone: "warning",
                title_en: format!("Diverged from {}", upstream.name),
                title_zh: format!("与 {} 分叉", upstream.name),
                note_en: format!("↑{} ahead · ↓{} behind", upstream.ahead, upstream.behind),
                note_zh: format!("领先 {} · 落后 {}", upstream.ahead, upstream.behind),
                primary: Some(NextAction::RebaseWithAgent),
                secondary: None,
            };
        }
        if upstream.behind > 0 {
            return NextStep {
                kind: NextKind::Pull,
                tone: "warning",
                title_en: format!("Pull {} commit(s)", upstream.behind),
                title_zh: format!("拉取 {} 条新提交", upstream.behind),
                note_en: format!("From {}", upstream.name),
                note_zh: format!("来自 {}", upstream.name),
                primary: Some(NextAction::Pull),
                secondary: None,
            };
        }
    }
    if let Some((remote, _branch, set_upstream)) = repo.can_push() {
        let ahead = repo.upstream.map_or(repo.commits.len(), |u| u.ahead);
        if set_upstream {
            return NextStep {
                kind: NextKind::PublishBranch,
                tone: "primary-from",
                title_en: format!("Publish branch to {remote}"),
                title_zh: format!("发布分支到 {remote}"),
                note_en: "Set upstream and push local commits.".to_owned(),
                note_zh: "设置上游分支并推送本地提交。".to_owned(),
                primary: Some(NextAction::PublishBranch),
                secondary: None,
            };
        }
        if ahead > 0 {
            return NextStep {
                kind: NextKind::Push,
                tone: "primary-from",
                title_en: format!("Push {ahead} commit(s) to {remote}"),
                title_zh: format!("推送 {ahead} 条提交到 {remote}"),
                note_en: "Send local commits to the remote branch.".to_owned(),
                note_zh: "将本地提交推送至远端分支。".to_owned(),
                primary: Some(NextAction::Push),
                secondary: None,
            };
        }
    } else if matches!(
        repo.push,
        Some(PushTarget::UnknownRemote | PushTarget::LocalUpstream | PushTarget::OtherName { .. })
    ) {
        return NextStep {
            kind: NextKind::Blocked,
            tone: "warning",
            title_en: "Push target needs attention".to_owned(),
            title_zh: "推送目标需要确认".to_owned(),
            note_en: "Review remote configuration in the Git pane.".to_owned(),
            note_zh: "请在 Git 面板中核对远程仓库配置。".to_owned(),
            primary: Some(NextAction::OpenChanges),
            secondary: None,
        };
    }

    if let Some(PullRequestView::Pr(info)) = pr {
        match info.state {
            PrState::Merged => {
                return NextStep {
                    kind: NextKind::Merged,
                    tone: "success",
                    title_en: format!("PR #{} merged", info.number),
                    title_zh: format!("PR #{} 已合并", info.number),
                    note_en: format!("Into {}", info.base),
                    note_zh: format!("已合入 {}", info.base),
                    primary: Some(NextAction::OpenPr),
                    secondary: None,
                };
            }
            PrState::Closed => {
                return NextStep {
                    kind: NextKind::Closed,
                    tone: "text-tertiary",
                    title_en: format!("PR #{} closed", info.number),
                    title_zh: format!("PR #{} 已关闭", info.number),
                    note_en: "Open Git pane to review or start a new branch.".to_owned(),
                    note_zh: "可在 Git 面板中查看详情或新建分支。".to_owned(),
                    primary: Some(NextAction::OpenPr),
                    secondary: None,
                };
            }
            PrState::Open | PrState::Draft => {
                if info.first_failed_check().is_some() {
                    return NextStep {
                        kind: NextKind::FixChecks,
                        tone: "danger",
                        title_en: format!("{} check(s) failed", info.checks.failed.max(1)),
                        title_zh: format!("{} 项检查失败", info.checks.failed.max(1)),
                        note_en: format!("On #{}", info.number),
                        note_zh: format!("位于 #{}", info.number),
                        primary: Some(NextAction::FixChecks),
                        secondary: Some(NextAction::OpenPr),
                    };
                }
                if info.is_ready_to_merge(merge.options.as_ref().and_then(|opts| opts.blocker)) {
                    return NextStep {
                        kind: NextKind::Merge,
                        tone: "success",
                        title_en: format!("Ready to merge #{}", info.number),
                        title_zh: format!("#{} 已满足合并条件", info.number),
                        note_en: format!("Target {}", info.base),
                        note_zh: format!("目标分支 {}", info.base),
                        primary: Some(NextAction::OpenPr),
                        secondary: None,
                    };
                }
                return NextStep {
                    kind: NextKind::Waiting,
                    tone: "text-secondary",
                    title_en: format!("PR #{} open", info.number),
                    title_zh: format!("PR #{} 等待中", info.number),
                    note_en: format!("{} → {}", info.head, info.base),
                    note_zh: format!("{} → {}", info.head, info.base),
                    primary: Some(NextAction::OpenPr),
                    secondary: None,
                };
            }
        }
    }

    let on_default = repo.branch.is_some() && repo.branch == default_branch;
    if !on_default
        && repo.remote.as_ref().is_some_and(|r| r.github.is_some())
        && !repo.commits.is_empty()
    {
        return NextStep {
            kind: NextKind::CreatePr,
            tone: "primary-from",
            title_en: "Create pull request".to_owned(),
            title_zh: "创建拉取请求".to_owned(),
            note_en: format!("Target {}", default_branch.unwrap_or("main")),
            note_zh: format!("目标分支 {}", default_branch.unwrap_or("main")),
            primary: Some(NextAction::CreatePr),
            secondary: None,
        };
    }

    NextStep {
        kind: NextKind::UpToDate,
        tone: "success",
        title_en: "Up to date".to_owned(),
        title_zh: "已同步最新状态".to_owned(),
        note_en: repo
            .upstream
            .map(|u| u.name.clone())
            .unwrap_or_else(|| "Working tree clean".to_owned()),
        note_zh: repo
            .upstream
            .map(|u| u.name.clone())
            .unwrap_or_else(|| "工作区干净".to_owned()),
        primary: None,
        secondary: None,
    }
}

fn matches_query(name: &str, query: &str) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    name.to_lowercase().contains(&q.to_lowercase())
}

fn recent_branch_indices(
    branches: &[Branch],
    current: Option<&str>,
    default_branch: Option<&str>,
    query: &str,
) -> Vec<usize> {
    let mut default_idx = None;
    let mut others = Vec::new();
    for (idx, branch) in branches.iter().enumerate() {
        if branch.remote || Some(branch.name.as_str()) == current {
            continue;
        }
        if !matches_query(&branch.name, query) {
            continue;
        }
        if default_branch.is_some_and(|def| def == branch.name) {
            default_idx = Some(idx);
        } else {
            others.push(idx);
        }
    }
    let mut result = Vec::with_capacity(others.len() + usize::from(default_idx.is_some()));
    if let Some(idx) = default_idx {
        result.push(idx);
    }
    result.extend(others);
    result
}

fn switcher_can_create(typed: &str, branches: &[Branch]) -> bool {
    let trimmed = typed.trim();
    if trimmed.is_empty() || !is_valid_branch_name(trimmed) {
        return false;
    }
    !branches.iter().any(|b| !b.remote && b.name == trimmed)
}

pub(super) fn short_ago_ms(timestamp_ms: u64, now_ms: u64, zh: bool) -> String {
    let elapsed_secs = now_ms.saturating_sub(timestamp_ms) / 1000;
    if elapsed_secs < 60 {
        return if zh { "刚刚" } else { "now" }.to_owned();
    }
    let mins = elapsed_secs / 60;
    if mins < 60 {
        return if zh {
            format!("{mins}分钟")
        } else {
            format!("{mins}m")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if zh {
            format!("{hours}小时")
        } else {
            format!("{hours}h")
        };
    }
    let days = hours / 24;
    if days < 30 {
        return if zh {
            format!("{days}天")
        } else {
            format!("{days}d")
        };
    }
    let months = days / 30;
    if months < 12 {
        return if zh {
            format!("{months}个月")
        } else {
            format!("{months}mo")
        };
    }
    let years = days / 365;
    if zh {
        format!("{years}年")
    } else {
        format!("{years}y")
    }
}

pub(super) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_switcher_enter(
    branches: &[Branch],
    current: Option<&str>,
    default_branch: Option<&str>,
    query: &str,
    creating: bool,
    blocked: bool,
) -> SwitcherEnterTarget {
    let typed = query.trim();
    if creating {
        if !blocked && is_valid_branch_name(typed) {
            return SwitcherEnterTarget::Create(typed.to_owned());
        }
        return SwitcherEnterTarget::None;
    }
    let current_visible = current.is_some_and(|name| matches_query(name, typed));
    let recent = recent_branch_indices(branches, current, default_branch, typed);

    if !typed.is_empty() {
        if current == Some(typed) {
            return SwitcherEnterTarget::CloseCurrent;
        }
        if let Some(exact) = recent
            .iter()
            .copied()
            .find(|&idx| branches[idx].name == typed)
        {
            let b = &branches[exact];
            return if b.in_worktree {
                SwitcherEnterTarget::Worktree(b.name.clone())
            } else if !blocked && b.selectable {
                SwitcherEnterTarget::Switch(b.name.clone())
            } else {
                SwitcherEnterTarget::None
            };
        }
    }

    if let Some(&first_idx) = recent.first() {
        let b = &branches[first_idx];
        return if b.in_worktree {
            SwitcherEnterTarget::Worktree(b.name.clone())
        } else if !blocked && b.selectable {
            SwitcherEnterTarget::Switch(b.name.clone())
        } else {
            SwitcherEnterTarget::None
        };
    }

    if current_visible {
        return SwitcherEnterTarget::CloseCurrent;
    }

    if !blocked && switcher_can_create(typed, branches) {
        return SwitcherEnterTarget::Create(typed.to_owned());
    }

    SwitcherEnterTarget::None
}

impl Workbench {
    /// Opens the inline `BranchSwitcher` bubble in the current live Git context without
    /// opening the Git drawer. Call from `composer/branch.rs` on Alt-click or from inside
    /// `BranchPopover` on Switch click.
    pub(crate) fn open_live_branch_switcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_git.open_branch_switcher();
        self.ensure_git_pane(window, cx);
        cx.notify();
    }

    /// Resets the inline `BranchSwitcher` state so the next normal open shows `BranchPopover`.
    pub(crate) fn close_live_branch_switcher(&mut self) {
        self.live_git.close_branch_switcher();
    }

    fn close_switcher_and_popover(
        &mut self,
        close: Option<PopoverClose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stored = self.live_git.branch_switcher.on_close.take();
        self.close_live_branch_switcher();
        if let Some(cb) = close.or(stored) {
            cb(self, window, cx);
        }
    }

    fn open_worktree_branch(
        &mut self,
        branch: &str,
        wire_action: Option<WorktreeBranchAction>,
        close: Option<PopoverClose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self
            .sessions
            .get(self.active)
            .map(|s| s.project.clone())
            .unwrap_or_default();
        if let Some(picked) = resolve_picked_worktree_branch(
            branch,
            wire_action.as_ref(),
            &self.sessions,
            self.active,
            &project,
        ) {
            if picked.target_project.is_some() && picked.worktree_path.is_some() {
                self.live_git.branch_switcher.picked_worktree = Some(picked);
                return;
            }
            if let Some(idx) = picked.open_session_idx {
                self.close_switcher_and_popover(close, window, cx);
                self.open_session(idx, window, cx);
                return;
            }
        }
        self.close_switcher_and_popover(close, window, cx);
        let msg = if self.theme.zh {
            format!("分支 {branch} 已在其他工作树中检出。")
        } else {
            format!("Branch {branch} is already checked out in another worktree.")
        };
        self.notice(msg, cx);
    }

    pub(crate) fn submit_live_branch_switcher_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_git.branch_switcher.open {
            return;
        }
        let query = self
            .live_git
            .draft
            .branch_switcher_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let creating = self.live_git.branch_switcher.creating;
        let writing = self.live_git.writing();
        let Some(repo) = self.live_git.active_repo_view() else {
            return;
        };
        let blocked = repo.blocked() || writing;
        let current = (!repo.detached).then_some(repo.branch).flatten();
        let default_branch = self.live_git.default_branch();
        let target = if creating {
            resolve_switcher_enter(&[], current, default_branch, &query, true, blocked)
        } else if let Some(list) = self.live_git.active_branches() {
            resolve_switcher_enter(
                &list.branches,
                current,
                default_branch,
                &query,
                false,
                blocked,
            )
        } else {
            SwitcherEnterTarget::None
        };
        match target {
            SwitcherEnterTarget::CloseCurrent => {
                self.close_switcher_and_popover(None, window, cx);
                cx.notify();
            }
            SwitcherEnterTarget::Switch(name) => {
                if self.live_git.switch_branch_by_name(&name) {
                    self.close_switcher_and_popover(None, window, cx);
                    self.ensure_git(window, cx);
                    cx.notify();
                }
            }
            SwitcherEnterTarget::Worktree(name) => {
                let wire_action = self
                    .live_git
                    .active_branches()
                    .and_then(|list| list.branches.iter().find(|b| b.name == name))
                    .and_then(|b| b.worktree_action.clone());
                self.open_worktree_branch(&name, wire_action, None, window, cx);
                cx.notify();
            }
            SwitcherEnterTarget::Create(name) => {
                self.live_git.create_branch(&name);
                self.close_switcher_and_popover(None, window, cx);
                self.ensure_git(window, cx);
                cx.notify();
            }
            SwitcherEnterTarget::None => {}
        }
    }

    /// Top-bar `BranchPopover` renderer with a caller-supplied `on_close` hook invoked
    /// whenever an action opens the Git pane, opens a file diff, prefills the composer,
    /// or finishes switching branches. When the inline `BranchSwitcher` is active, this
    /// renders the compact `BranchSwitcher` bubble in-place without opening the Git drawer.
    pub(crate) fn render_live_branch_popover_with_close(
        &mut self,
        width: f32,
        max_height: f32,
        on_close: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_git.branch_switcher.open {
            return self
                .render_live_branch_switcher_with_close(width, max_height, on_close, window, cx);
        }
        self.ensure_git_pane(window, cx);
        let pr_author = match self.live_git.active_pr() {
            Some(PullRequestView::Pr(info)) if info.provider == HostingProvider::Github => {
                info.author.clone()
            }
            _ => None,
        };
        if let Some(login) = pr_author {
            self.ensure_git_avatar(&login, cx);
        }
        let t = self.theme;
        let close: PopoverClose = Rc::new(on_close);
        let container = col()
            .w(px(width.clamp(280., 420.)))
            .max_h(px(max_height.max(260.)))
            .p(px(12.))
            .gap(px(10.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .overflow_hidden();

        let Some(repo) = self.live_git.active_repo_view() else {
            return container
                .child(empty(
                    t.tr("No Git repository loaded", "当前工作区尚未加载 Git 仓库"),
                    false,
                    true,
                    t,
                    cx,
                ))
                .into_any_element();
        };

        let branch_name = if repo.detached {
            let short: String = repo.oid.unwrap_or_default().chars().take(8).collect();
            format!("{} {short}", t.tr("Detached HEAD", "HEAD 已分离"))
        } else {
            repo.branch
                .map(str::to_owned)
                .unwrap_or_else(|| t.tr("No commits yet", "尚无提交").to_owned())
        };
        let default_branch = self.live_git.default_branch();
        let pr = self.live_git.active_pr();
        let merge = self.live_git.active_merge_state();
        let journey = compute_journey(&repo, pr, merge);
        let next = compute_next_step(&repo, default_branch, pr, merge);
        let writing = self.live_git.writing();
        let fetch_available = repo.fetch_remote().is_some();
        let worktree_path = self
            .sessions
            .get(self.active)
            .and_then(|s| s.worktree.as_ref())
            .filter(|wt| !wt.path.is_empty())
            .map(|wt| wt.path.clone());

        let close_expand = close.clone();
        let header = row()
            .w_full()
            .flex_none()
            .items_start()
            .gap(px(6.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .id("git-popover-branch-btn")
                            .min_w_0()
                            .h(px(26.))
                            .px(px(6.))
                            .gap(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t.tr("Switch branch", "切换分支")).build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_live_branch_switcher(window, cx);
                            }))
                            .child(icon(
                                if repo.detached {
                                    "GitCommitIcon"
                                } else {
                                    "GitBranchIcon"
                                },
                                14.,
                                t.c("text-tertiary"),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(branch_name),
                            )
                            .child(icon("ArrowDown01Icon", 12., t.c("text-tertiary"))),
                    )
                    .child(
                        row()
                            .w_full()
                            .pl(px(6.))
                            .gap(px(5.))
                            .items_center()
                            .when_some(worktree_path, |r, path| {
                                let copy_path = path.clone();
                                r.child(
                                    row()
                                        .id("git-popover-worktree-mark")
                                        .flex_none()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .gap(px(3.))
                                        .rounded_full()
                                        .bg(t.c("bg-selected"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(SharedString::from(path.clone()))
                                                .build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_path.clone(),
                                            ));
                                            this.notice(
                                                this.theme
                                                    .tr("Copied worktree path", "已复制工作树路径"),
                                                cx,
                                            );
                                        }))
                                        .child(icon("GitForkIcon", 10.5, t.c("text-secondary")))
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr("Worktree", "工作树")),
                                        ),
                                )
                            })
                            .child(hint(
                                if let Some(base) =
                                    default_branch.filter(|b| repo.branch != Some(*b))
                                {
                                    if t.zh {
                                        format!("基于 {base}")
                                    } else {
                                        format!("From {base}")
                                    }
                                } else if repo.upstream.is_none() && !repo.detached {
                                    t.tr("Not published", "未发布").to_owned()
                                } else {
                                    repo.upstream.map(|u| u.name.clone()).unwrap_or_default()
                                },
                                t,
                            )),
                    ),
            )
            .when(fetch_available, |r| {
                r.child(
                    icon_tool_btn("git-popover-fetch", "RefreshIcon", false, writing, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Fetch from remote", "从远端获取更新"))
                                .build(window, cx)
                        })
                        .when(!writing, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.review_fetch();
                                cx.notify();
                            }))
                        }),
                )
            })
            .child(
                icon_tool_btn("git-popover-expand", "ArrowExpand01Icon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Open in Git pane", "在 Git 面板中打开"))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_git.navigate(Page::Changes);
                        this.show_pane(Some(crate::Pane::Git), cx);
                        close_expand(this, window, cx);
                        cx.notify();
                    })),
            );

        let journey_row = render_journey(&journey, t);
        let next_card = render_next_step_card(&next, &repo, writing, &close, t, cx);

        let mut scroll_body = col().w_full().gap(px(10.));
        if !repo.files.is_empty() {
            scroll_body =
                scroll_body.child(render_changes_part(&self.live_git, &repo, &close, t, cx));
        }
        if let Some(PullRequestView::Pr(info)) = pr {
            let pr_avatar = info
                .author
                .as_deref()
                .and_then(|author| self.git_avatar_image(author));
            scroll_body = scroll_body.child(render_pr_part(info, pr_avatar, &close, t, cx));
        }
        if !repo.commits.is_empty() {
            scroll_body =
                scroll_body.child(render_commits_part(&self.live_git, &repo, &close, t, cx));
        }

        container
            .child(header)
            .child(journey_row)
            .child(next_card)
            .child(
                div()
                    .id("git-popover-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(scroll_body),
            )
            .into_any_element()
    }

    /// Standalone or in-place `BranchSwitcher` bubble matching upstream
    /// `features/git/branch-switcher.tsx`: searches local branches, switches directly in
    /// the current repository context, creates new branches inline, and opens existing
    /// worktree sessions without popping open the Git drawer.
    pub(crate) fn render_live_branch_switcher_with_close(
        &mut self,
        width: f32,
        max_height: f32,
        on_close: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.live_git.branch_switcher.open {
            self.live_git.open_branch_switcher();
        }
        self.ensure_git_pane(window, cx);
        let close: PopoverClose = Rc::new(on_close);
        self.live_git.branch_switcher.on_close = Some(close.clone());

        let t = self.theme;
        let close_esc = close.clone();
        let container = col()
            .id("git-branch-switcher-popover")
            .w(px(width.clamp(280., 312.)))
            .max_h(px(max_height.min(440.).max(220.)))
            .p(px(6.))
            .gap(px(4.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .overflow_hidden()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    if this.live_git.branch_switcher.picked_worktree.is_some() {
                        this.live_git.branch_switcher.picked_worktree = None;
                        this.live_git.branch_switcher.focus_search = true;
                        this.ensure_git(window, cx);
                    } else if this.live_git.branch_switcher.creating {
                        this.live_git.cancel_branch_switcher_create();
                        this.ensure_git(window, cx);
                    } else {
                        this.close_switcher_and_popover(Some(close_esc.clone()), window, cx);
                    }
                    cx.notify();
                }
            }));

        let Some(repo) = self.live_git.active_repo_view() else {
            return container
                .p(px(10.))
                .child(empty(
                    t.tr("No Git repository loaded", "当前工作区尚未加载 Git 仓库"),
                    false,
                    true,
                    t,
                    cx,
                ))
                .into_any_element();
        };

        if let Some(picked) = self.live_git.branch_switcher.picked_worktree.clone() {
            return container
                .child(render_switcher_worktree_actions(&picked, &close, t, cx))
                .into_any_element();
        }

        let writing = self.live_git.writing();
        let blocked = repo.blocked() || writing;
        let creating = self.live_git.branch_switcher.creating;
        let query = self
            .live_git
            .draft
            .branch_switcher_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();

        if creating {
            return container
                .child(render_switcher_create_view(
                    &self.live_git,
                    &query,
                    blocked,
                    &close,
                    t,
                    cx,
                ))
                .into_any_element();
        }

        let search_bar = row()
            .w_full()
            .flex_none()
            .h(px(30.))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .bg(t.c("bg-subtle"))
            .child(icon("Search01Icon", 13.5, t.c("text-tertiary")))
            .when_some(
                self.live_git.draft.branch_switcher_input.as_ref(),
                |r, inp| {
                    r.child(
                        div().flex_1().min_w_0().child(
                            Input::new(inp)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(12.))
                                .text_color(t.c("text-primary")),
                        ),
                    )
                },
            );

        let Some(list) = self.live_git.active_branches() else {
            let body = if self.live_git.failure == Some(Request::Branches) {
                col()
                    .w_full()
                    .px(px(6.))
                    .py(px(8.))
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(t.tr("Could not load branches.", "无法加载分支。")),
                    )
                    .child(
                        row().justify_end().child(
                            pane_btn(
                                "git-switcher-retry",
                                Some("RefreshIcon"),
                                t.tr("Retry", "重试"),
                                false,
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.live_git.retry_branch_switcher_load();
                                    this.ensure_git_pane(window, cx);
                                    cx.notify();
                                },
                            )),
                        ),
                    )
            } else {
                col()
                    .w_full()
                    .px(px(8.))
                    .py(px(8.))
                    .gap(px(7.))
                    .child(
                        div()
                            .h(px(11.))
                            .w(px(156.))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle")),
                    )
                    .child(
                        div()
                            .h(px(11.))
                            .w(px(112.))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle")),
                    )
            };
            return container.child(search_bar).child(body).into_any_element();
        };

        let current = (!repo.detached).then_some(repo.branch).flatten();
        let default_branch = self.live_git.default_branch();
        let ahead = repo.upstream.map_or(0, |u| u.ahead);
        let now_ms = now_epoch_ms();
        let typed = query.trim();
        let creates = switcher_can_create(typed, &list.branches);
        let current_visible = current.is_some_and(|name| matches_query(name, typed));
        let recent_indices = recent_branch_indices(&list.branches, current, default_branch, typed);

        let mut rows = col().w_full().gap(px(1.));

        if repo.blocked() {
            rows = rows.child(
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(t.c("warning"))
                    .child(if repo.conflicts > 0 {
                        t.tr(
                            "Resolve conflicts before switching branches.",
                            "请先解决冲突后再切换分支。",
                        )
                    } else {
                        t.tr(
                            "Finish the current Git operation before switching.",
                            "请先完成当前 Git 操作后再切换分支。",
                        )
                    }),
            );
        }

        if current_visible && let Some(current_name) = current {
            let close_cur = close.clone();
            rows = rows
                .child(switcher_group_label(t.tr("This session", "当前会话"), t))
                .child(
                    row()
                        .id("git-switcher-current")
                        .w_full()
                        .h(px(30.))
                        .px(px(7.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_switcher_and_popover(Some(close_cur.clone()), window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .flex()
                                .justify_center()
                                .child(icon("Tick02Icon", 12., t.c("text-primary"))),
                        )
                        .child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .flex()
                                .justify_center()
                                .child(icon("GitBranchIcon", 13.5, t.c("text-secondary"))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .child(current_name.to_owned()),
                        )
                        .when(ahead > 0, |r| r.child(hint(format!("↑{ahead}"), t))),
                );
        }

        if !recent_indices.is_empty() {
            rows = rows.child(switcher_group_label(t.tr("Recent", "最近分支"), t));
            for (pos, idx) in recent_indices.into_iter().enumerate() {
                let branch = &list.branches[idx];
                let name = branch.name.clone();
                let in_worktree = branch.in_worktree;
                let wire_action = branch.worktree_action.clone();
                let can_click = in_worktree || (!blocked && branch.selectable);
                let note = if in_worktree {
                    Some(t.tr("In worktree", "在工作树中").to_owned())
                } else if default_branch == Some(branch.name.as_str()) {
                    Some(t.tr("Default", "默认").to_owned())
                } else {
                    branch.committed_at.map(|ts| short_ago_ms(ts, now_ms, t.zh))
                };
                let close_row = close.clone();
                rows =
                    rows.child(
                        row()
                            .id(("git-switcher-branch", pos))
                            .w_full()
                            .h(px(30.))
                            .px(px(7.))
                            .gap(px(6.))
                            .items_center()
                            .rounded(px(6.))
                            .when(can_click, |r| {
                                r.cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if in_worktree {
                                            this.open_worktree_branch(
                                                &name,
                                                wire_action.clone(),
                                                Some(close_row.clone()),
                                                window,
                                                cx,
                                            );
                                            cx.notify();
                                        } else if this.live_git.switch_branch_by_name(&name) {
                                            this.close_switcher_and_popover(
                                                Some(close_row.clone()),
                                                window,
                                                cx,
                                            );
                                            this.ensure_git(window, cx);
                                            cx.notify();
                                        }
                                    }))
                            })
                            .when(!can_click, |r| r.opacity(0.5))
                            .child(div().w(px(14.)).flex_none())
                            .child(div().w(px(14.)).flex_none().flex().justify_center().child(
                                icon(
                                    if in_worktree {
                                        "FolderLinksIcon"
                                    } else {
                                        "GitBranchIcon"
                                    },
                                    13.5,
                                    t.c("text-secondary"),
                                ),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .child(branch.name.clone()),
                            )
                            .when_some(note, |r, text| r.child(hint(text, t))),
                    );
            }
        }

        if list.omitted > 0 {
            let omitted = list.omitted;
            rows = rows.child(div().px(px(8.)).py(px(3.)).child(hint(
                if t.zh {
                    format!("另有 {omitted} 个分支未显示")
                } else {
                    format!("{omitted} more branches not shown")
                },
                t,
            )));
        }

        let create_label = if creates {
            if t.zh {
                format!("创建 “{typed}”")
            } else {
                format!("Create \"{typed}\"")
            }
        } else {
            t.tr("New branch from here…", "从此处新建分支…").to_owned()
        };
        let typed_create = typed.to_owned();
        let close_new = close.clone();
        rows = rows
            .child(div().w_full().h(px(1.)).my(px(4.)).bg(t.c("border-subtle")))
            .child(
                row()
                    .id("git-switcher-new-branch")
                    .w_full()
                    .h(px(30.))
                    .px(px(7.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(6.))
                    .when(!blocked, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if creates {
                                    this.live_git.create_branch(&typed_create);
                                    this.close_switcher_and_popover(
                                        Some(close_new.clone()),
                                        window,
                                        cx,
                                    );
                                    this.ensure_git(window, cx);
                                } else {
                                    this.live_git.start_branch_switcher_create();
                                    this.ensure_git(window, cx);
                                }
                                cx.notify();
                            }))
                    })
                    .when(blocked, |r| r.opacity(0.5))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .child(icon("Add01Icon", 13.5, t.c("text-secondary"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .child(create_label),
                    ),
            );

        container
            .child(search_bar)
            .child(
                div()
                    .id("git-switcher-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(rows),
            )
            .into_any_element()
    }
}

fn switcher_group_label(label: &str, t: Theme) -> Div {
    div()
        .w_full()
        .px(px(8.))
        .pt(px(5.))
        .pb(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(label.to_owned())
}

fn render_switcher_worktree_actions(
    picked: &PickedWorktreeBranch,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let open_idx = picked.open_session_idx;
    let open_title = picked.open_session_title.clone();
    let new_target = picked
        .target_project
        .clone()
        .zip(picked.worktree_path.clone())
        .map(|(project, path)| {
            (
                project,
                ExistingWorktreeSelection {
                    path,
                    branch: picked.branch.clone(),
                },
            )
        });
    let close_open = close.clone();
    let close_new = close.clone();
    col()
        .w_full()
        .gap(px(3.))
        .child(
            row()
                .w_full()
                .h(px(30.))
                .pr(px(6.))
                .gap(px(6.))
                .items_center()
                .child(
                    icon_tool_btn("git-switcher-wt-back", "ArrowLeft01Icon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Back to branches", "返回分支列表")).build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_git.branch_switcher.picked_worktree = None;
                            this.live_git.branch_switcher.focus_search = true;
                            this.ensure_git(window, cx);
                            cx.notify();
                        })),
                )
                .child(icon("FolderLinksIcon", 13.5, t.c("text-secondary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(picked.branch.clone()),
                ),
        )
        .when_some(picked.worktree_path.clone(), |c, path| {
            let tip = path.clone();
            c.child(
                div()
                    .id("git-switcher-worktree-path")
                    .px(px(8.))
                    .pb(px(3.))
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(path),
            )
        })
        .child(
            row()
                .id("git-switcher-wt-open")
                .w_full()
                .h(px(32.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(7.))
                .when(open_idx.is_none(), |r| r.opacity(0.45))
                .when_some(open_idx, |r, idx| {
                    r.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_switcher_and_popover(Some(close_open.clone()), window, cx);
                            this.open_session(idx, window, cx);
                            cx.notify();
                        }))
                })
                .child(icon("LinkSquare02Icon", 13.5, t.c("text-secondary")))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Open worktree session", "打开工作树会话")),
                )
                .when_some(open_title, |r, title| {
                    r.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(title),
                    )
                }),
        )
        .child(
            row()
                .id("git-switcher-wt-new")
                .w_full()
                .h(px(32.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(7.))
                .when(new_target.is_none(), |r| r.opacity(0.45))
                .when_some(new_target, |r, (project, selection)| {
                    r.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_switcher_and_popover(Some(close_new.clone()), window, cx);
                            this.open_new_session_in_worktree(
                                project.clone(),
                                selection.clone(),
                                window,
                                cx,
                            );
                        }))
                })
                .child(icon("Add01Icon", 13.5, t.c("text-secondary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .child(t.tr("New session in worktree", "在工作树中新建会话")),
                ),
        )
}

fn render_switcher_create_view(
    state: &crate::git_live::State,
    query: &str,
    blocked: bool,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let trimmed = query.trim();
    let valid = is_valid_branch_name(trimmed);
    let close_create = close.clone();
    let name_to_create = trimmed.to_owned();
    col()
        .w_full()
        .p(px(4.))
        .gap(px(8.))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(px(6.))
                .child(
                    icon_tool_btn("git-switcher-back", "ArrowLeft01Icon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Back to branches", "返回分支列表")).build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_git.cancel_branch_switcher_create();
                            this.ensure_git(window, cx);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("New branch from here", "从此处新建分支")),
                ),
        )
        .child(hint(t.tr("Branch name", "分支名称"), t))
        .when_some(state.draft.branch_switcher_input.as_ref(), |c, inp| {
            c.child(
                div()
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        Input::new(inp)
                            .with_size(Size::XSmall)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    ),
            )
        })
        .when(!trimmed.is_empty() && !valid, |c| {
            c.child(
                hint(t.tr("Invalid Git branch name.", "无效的 Git 分支名称。"), t)
                    .text_color(t.c("danger")),
            )
        })
        .child(
            row().w_full().justify_end().gap(px(6.)).child(
                pane_btn(
                    "git-switcher-create-confirm",
                    Some("Add01Icon"),
                    t.tr("Create & switch", "创建并切换"),
                    true,
                    blocked || !valid,
                    t,
                )
                .when(!blocked && valid, |b| {
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.live_git.create_branch(&name_to_create);
                        this.close_switcher_and_popover(Some(close_create.clone()), window, cx);
                        this.ensure_git(window, cx);
                        cx.notify();
                    }))
                }),
            ),
        )
}

fn render_journey(steps: &[JourneyStep; 5], t: Theme) -> Div {
    let mut strip = row().w_full().flex_none().gap(px(4.)).items_start();
    for step in steps {
        let (dot_bg, dot_fg) = match step.tone {
            JourneyTone::Todo => ("bg-subtle", "text-tertiary"),
            JourneyTone::Hold => ("warning", "bg-surface"),
            JourneyTone::Now => ("primary-from", "primary-foreground"),
            JourneyTone::Done | JourneyTone::Merged => ("success", "bg-surface"),
            JourneyTone::Fail => ("danger", "bg-surface"),
        };
        let glyph = match step.id {
            JourneyId::Uncommitted => "File01Icon",
            JourneyId::Local => "GitCommitIcon",
            JourneyId::Pushed => "Upload04Icon",
            JourneyId::Pr => "GitPullRequestIcon",
            JourneyId::Merge => "GitMergeIcon",
        };
        let dot = div()
            .size(px(20.))
            .rounded_full()
            .bg(t.c(dot_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(count) = step.count {
                div()
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c(dot_fg))
                    .child(count.to_string())
                    .into_any_element()
            } else {
                icon(glyph, 11., t.c(dot_fg)).into_any_element()
            });
        let label = if t.zh { step.label_zh } else { step.label_en };
        let note = if t.zh {
            step.note_zh.as_deref()
        } else {
            step.note_en.as_deref()
        }
        .unwrap_or("—");
        strip = strip.child(
            col()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(3.))
                .child(dot)
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(px(10.5))
                        .font_weight(if step.tone == JourneyTone::Todo {
                            FontWeight::NORMAL
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(t.c(if step.tone == JourneyTone::Todo {
                            "text-tertiary"
                        } else {
                            "text-primary"
                        }))
                        .child(label),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(px(9.5))
                        .text_color(t.c("text-tertiary"))
                        .child(note.to_owned()),
                ),
        );
    }
    strip
}

fn action_button(
    spec: ActionButtonSpec<'_>,
    t: Theme,
    cx: &Context<Workbench>,
) -> gpui::Stateful<Div> {
    let (glyph, label) = match spec.action {
        NextAction::ResolveConflicts => (
            Some("SparklesIcon"),
            t.tr("Resolve with agent", "让智能体解决"),
        ),
        NextAction::CopyContinue => (
            Some("Copy01Icon"),
            spec.continue_cmd.unwrap_or("git --continue"),
        ),
        NextAction::OpenCommit => (Some("GitCommitIcon"), t.tr("Commit", "去提交")),
        NextAction::PublishRepo => (Some("Upload04Icon"), t.tr("Publish repo", "发布仓库")),
        NextAction::RebaseWithAgent => (
            Some("SparklesIcon"),
            t.tr("Rebase with agent", "让智能体变基"),
        ),
        NextAction::Pull => (Some("Download04Icon"), t.tr("Pull", "拉取")),
        NextAction::Push => (Some("Upload04Icon"), t.tr("Push", "推送")),
        NextAction::PublishBranch => (Some("Upload04Icon"), t.tr("Publish", "发布分支")),
        NextAction::CreatePr => (Some("GitPullRequestIcon"), t.tr("Create PR", "创建 PR")),
        NextAction::FixChecks => (Some("SparklesIcon"), t.tr("Fix with agent", "让智能体修复")),
        NextAction::OpenPr => (Some("GitPullRequestIcon"), t.tr("View PR", "查看 PR")),
        NextAction::OpenChanges => (Some("GitBranchIcon"), t.tr("Open Git", "打开 Git")),
    };
    let close_cb = spec.close.clone();
    let action = spec.action;
    let continue_cmd = spec.continue_cmd;
    pane_btn(spec.id, glyph, label, spec.primary, spec.disabled, t).when(!spec.disabled, |b| {
        b.on_click(cx.listener(move |this, _, window, cx| {
            match action {
                NextAction::ResolveConflicts => {
                    this.prefill_git_conflicts_handoff(window, cx);
                    close_cb(this, window, cx);
                }
                NextAction::CopyContinue => {
                    if let Some(cmd) = continue_cmd {
                        cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_owned()));
                        this.notice(
                            this.theme.tr("Copied continue command", "已复制继续命令"),
                            cx,
                        );
                    }
                }
                NextAction::OpenCommit => {
                    this.live_git.request_commit_for_files(&[], false);
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_cb(this, window, cx);
                }
                NextAction::OpenChanges => {
                    this.live_git.navigate(Page::Changes);
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_cb(this, window, cx);
                }
                NextAction::PublishRepo => {
                    this.live_git.push_now();
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_cb(this, window, cx);
                }
                NextAction::RebaseWithAgent => {
                    this.prefill_git_rebase_handoff(window, cx);
                    close_cb(this, window, cx);
                }
                NextAction::Pull => {
                    this.live_git.review_pull();
                }
                NextAction::PublishBranch => {
                    this.live_git.push_now();
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_cb(this, window, cx);
                }
                NextAction::Push => {
                    let pushes_default = this.live_git.active_repo_view().is_some_and(|r| {
                        r.branch.is_some() && this.live_git.default_branch() == r.branch
                    });
                    this.live_git.push_now();
                    if pushes_default {
                        this.show_pane(Some(crate::Pane::Git), cx);
                        close_cb(this, window, cx);
                    }
                }
                NextAction::CreatePr | NextAction::OpenPr => {
                    this.live_git.navigate(Page::PullRequest);
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_cb(this, window, cx);
                }
                NextAction::FixChecks => {
                    this.prefill_failed_pr_check(window, cx);
                    close_cb(this, window, cx);
                }
            }
            cx.notify();
        }))
    })
}

fn render_next_step_card(
    next: &NextStep,
    repo: &ActiveRepoView<'_>,
    writing: bool,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let continue_cmd = repo.operation.and_then(continue_command_for);
    let glyph = match next.kind {
        NextKind::Conflicts | NextKind::Continue | NextKind::Blocked | NextKind::FixChecks => {
            "Alert02Icon"
        }
        NextKind::Commit => "GitCommitIcon",
        NextKind::NoBranch => "GitBranchIcon",
        NextKind::Diverged => "GitCompareIcon",
        NextKind::Pull => "Download04Icon",
        NextKind::Push | NextKind::PublishBranch | NextKind::PublishRepo => "Upload04Icon",
        NextKind::CreatePr | NextKind::Waiting | NextKind::Closed => "GitPullRequestIcon",
        NextKind::Merge | NextKind::UpToDate => "CheckmarkCircle02Icon",
        NextKind::Merged => "GitMergeIcon",
    };
    let title = if t.zh {
        next.title_zh.clone()
    } else {
        next.title_en.clone()
    };
    let note = if t.zh {
        next.note_zh.clone()
    } else {
        next.note_en.clone()
    };
    let mut actions = row().flex_none().flex_wrap().gap(px(5.));
    if let Some(sec) = next.secondary {
        actions = actions.child(action_button(
            ActionButtonSpec {
                id: "git-popover-next-secondary",
                action: sec,
                primary: false,
                disabled: writing,
                continue_cmd,
                close,
            },
            t,
            cx,
        ));
    }
    if let Some(pri) = next.primary {
        actions = actions.child(action_button(
            ActionButtonSpec {
                id: "git-popover-next-primary",
                action: pri,
                primary: true,
                disabled: writing,
                continue_cmd,
                close,
            },
            t,
            cx,
        ));
    }
    col()
        .w_full()
        .flex_none()
        .p(px(9.))
        .gap(px(7.))
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .gap(px(7.))
                .items_start()
                .child(icon(glyph, 14.5, t.c(next.tone)))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(hint(note, t)),
                ),
        )
        .when(next.primary.is_some() || next.secondary.is_some(), |c| {
            c.child(row().w_full().justify_end().child(actions))
        })
}

fn render_changes_part(
    state: &crate::git_live::State,
    repo: &ActiveRepoView<'_>,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let total = repo.files.len() + repo.omitted;
    let mut ordered: Vec<(usize, &crate::git_live::File)> = repo.files.iter().enumerate().collect();
    ordered.sort_by_key(|(_, f)| if f.status == Change::Conflicted { 0 } else { 1 });
    let close_all = close.clone();
    let mut section = col().w_full().gap(px(3.)).child(
        row()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(if repo.conflicts > 0 {
                        t.tr("Conflicts & changes", "冲突与更改")
                    } else {
                        t.tr("Changes", "未提交更改")
                    }),
            )
            .child(hint(total.to_string(), t))
            .child(div().flex_1())
            .child(
                div()
                    .id("git-popover-view-all-changes")
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .hover(|s| s.text_color(t.c("text-primary")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_git.navigate(Page::Changes);
                        this.show_pane(Some(crate::Pane::Git), cx);
                        close_all(this, window, cx);
                        cx.notify();
                    }))
                    .child(t.tr("View all", "查看全部")),
            ),
    );
    let prefix = state.repo().and_then(|r| r.workspace_prefix.as_deref());
    for (idx, file) in ordered.into_iter().take(CHANGES_SHOWN) {
        let rel = workspace_relative_from_repo_path(state.project_path(), prefix, &file.path)
            .map(str::to_owned);
        let close_row = close.clone();
        section = section.child(
            row()
                .id(("git-popover-change", idx))
                .w_full()
                .h(px(26.))
                .px(px(5.))
                .gap(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(path) = rel.as_deref() {
                        this.open_live_git_diff(this.active, path, window, cx);
                    } else {
                        this.live_git.navigate(Page::Changes);
                        this.show_pane(Some(crate::Pane::Git), cx);
                    }
                    close_row(this, window, cx);
                    cx.notify();
                }))
                .child(badge(file.status, t))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .child(file.path.clone()),
                )
                .when_some(file.insertions.zip(file.deletions), |r, (a, d)| {
                    r.child(line_counts(a, d, t))
                }),
        );
    }
    if total > CHANGES_SHOWN {
        let more = total - CHANGES_SHOWN;
        let close_more = close.clone();
        section = section.child(
            div()
                .id("git-popover-more-changes")
                .px(px(5.))
                .py(px(2.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .hover(|s| s.text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.live_git.navigate(Page::Changes);
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_more(this, window, cx);
                    cx.notify();
                }))
                .child(if t.zh {
                    format!("另有 {more} 个文件…")
                } else {
                    format!("{more} more file(s)…")
                }),
        );
    }
    section
}

fn render_pr_part(
    info: &crate::git_live::pr::PullRequestInfo,
    author_avatar: Option<&std::sync::Arc<gpui::Image>>,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> gpui::Stateful<Div> {
    let prefix = match info.provider {
        HostingProvider::Github => "#",
        HostingProvider::Gitlab => "!",
    };
    let close_pr = close.clone();
    row()
        .id("git-popover-pr-row")
        .w_full()
        .p(px(7.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.live_git.navigate(Page::PullRequest);
            this.show_pane(Some(crate::Pane::Git), cx);
            close_pr(this, window, cx);
            cx.notify();
        }))
        .child(icon("GitPullRequestIcon", 13.5, t.c("text-secondary")))
        .when_some(info.author.as_deref(), |r, author| {
            let initials = avatar::fallback_author_initials(author);
            let palette = avatar::fallback_palette_index(author);
            r.child(sections::commit_author_avatar(
                author,
                &initials,
                palette,
                author_avatar,
                16.,
                t,
            ))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .child(format!("{prefix}{} {}", info.number, info.title)),
        )
        .child(hint(format!("{} → {}", info.head, info.base), t))
}

fn render_commits_part(
    state: &crate::git_live::State,
    repo: &ActiveRepoView<'_>,
    close: &PopoverClose,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let mut section = col().w_full().gap(px(3.)).child(
        row()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("On this branch", "当前分支提交")),
            )
            .child(hint(repo.commits.len().to_string(), t)),
    );
    let local = repo
        .commits
        .iter()
        .filter(|c| !c.pushed)
        .take(LOCAL_COMMITS_SHOWN);
    let pushed = repo
        .commits
        .iter()
        .filter(|c| c.pushed)
        .take(PUSHED_COMMITS_SHOWN);
    for (idx, commit) in local.chain(pushed).enumerate() {
        let oid = commit.oid.clone();
        let short: String = oid.chars().take(7).collect();
        let close_row = close.clone();
        let leading = match state.commit_author_display(commit) {
            Some(info) => sections::commit_author_avatar(
                info.name,
                &info.initials,
                info.palette,
                info.image,
                16.,
                t,
            )
            .into_any_element(),
            None => icon(
                "GitCommitIcon",
                12.,
                t.c(if commit.pushed {
                    "text-tertiary"
                } else {
                    "primary-from"
                }),
            )
            .into_any_element(),
        };
        section = section.child(
            row()
                .id(("git-popover-commit", idx))
                .w_full()
                .h(px(26.))
                .px(px(5.))
                .gap(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.live_git.navigate(Page::Commit {
                        oid: oid.clone(),
                        from_graph: false,
                    });
                    this.show_pane(Some(crate::Pane::Git), cx);
                    close_row(this, window, cx);
                    cx.notify();
                }))
                .child(leading)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .child(commit.subject.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(short),
                ),
        );
    }
    section
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_live::{Commit, File, RemoteInfo, Upstream};

    fn base_repo<'a>(
        files: &'a [File],
        commits: &'a [Commit],
        upstream: Option<&'a Upstream>,
        push: Option<&'a PushTarget>,
        remote: Option<&'a RemoteInfo>,
    ) -> ActiveRepoView<'a> {
        ActiveRepoView::for_test(
            Some("feat/demo"),
            Some("1111111111111111111111111111111111111111"),
            false,
            upstream,
            remote,
            push,
            files,
            commits,
        )
    }

    fn branch(
        name: &str,
        current: bool,
        remote: bool,
        selectable: bool,
        in_worktree: bool,
    ) -> Branch {
        Branch {
            name: name.to_owned(),
            current,
            remote,
            selectable,
            committed_at: Some(1_700_000_000_000),
            in_worktree,
            worktree_action: None,
        }
    }

    #[test]
    fn prioritizes_conflicts_diverged_pull_push_and_up_to_date() {
        let up_diverged = Upstream {
            name: "origin/feat/demo".to_owned(),
            ahead: 2,
            behind: 1,
        };
        let push_remote = PushTarget::Remote {
            remote: "origin".to_owned(),
            branch: "feat/demo".to_owned(),
            set_upstream: false,
            allowed: true,
        };
        let mut repo = base_repo(&[], &[], Some(&up_diverged), Some(&push_remote), None);
        let merge = MergeState::default();

        // Conflicts take top priority.
        repo.conflicts = 2;
        repo.operation = Some("rebase");
        let step = compute_next_step(&repo, Some("main"), None, &merge);
        assert_eq!(step.kind, NextKind::Conflicts);
        assert_eq!(step.primary, Some(NextAction::ResolveConflicts));
        assert_eq!(step.secondary, Some(NextAction::CopyContinue));

        // Operation with zero conflicts offers continue.
        repo.conflicts = 0;
        let step = compute_next_step(&repo, Some("main"), None, &merge);
        assert_eq!(step.kind, NextKind::Continue);
        assert_eq!(step.primary, Some(NextAction::CopyContinue));

        // Diverged branch offers Rebase with agent.
        repo.operation = None;
        let step = compute_next_step(&repo, Some("main"), None, &merge);
        assert_eq!(step.kind, NextKind::Diverged);
        assert_eq!(step.primary, Some(NextAction::RebaseWithAgent));

        // Clean synced branch is UpToDate.
        let up_clean = Upstream {
            name: "origin/feat/demo".to_owned(),
            ahead: 0,
            behind: 0,
        };
        let clean_repo = base_repo(&[], &[], Some(&up_clean), Some(&push_remote), None);
        let step = compute_next_step(&clean_repo, Some("main"), None, &merge);
        assert_eq!(step.kind, NextKind::UpToDate);

        let journey = compute_journey(&clean_repo, None, &merge);
        assert_eq!(journey.len(), 5);
        assert_eq!(journey[0].tone, JourneyTone::Todo);
    }

    #[test]
    fn switcher_groups_default_first_excludes_remote_and_filters() {
        let branches = vec![
            branch("feat/current", true, false, false, false),
            branch("feat/newest", false, false, true, false),
            branch("main", false, false, true, false),
            branch("wt/other", false, false, false, true),
            branch("origin/main", false, true, false, false),
        ];

        let all = recent_branch_indices(&branches, Some("feat/current"), Some("main"), "");
        let names: Vec<&str> = all.iter().map(|&i| branches[i].name.as_str()).collect();
        assert_eq!(names, vec!["main", "feat/newest", "wt/other"]);

        let filtered = recent_branch_indices(&branches, Some("feat/current"), Some("main"), "NEW");
        let filtered_names: Vec<&str> = filtered
            .iter()
            .map(|&i| branches[i].name.as_str())
            .collect();
        assert_eq!(filtered_names, vec!["feat/newest"]);

        assert!(switcher_can_create("feat/brand-new", &branches));
        assert!(!switcher_can_create("main", &branches));
        assert!(!switcher_can_create("", &branches));
        assert!(!switcher_can_create("--bad", &branches));
        assert!(!switcher_can_create("feat..bad", &branches));
    }

    #[test]
    fn switcher_enter_resolves_switch_worktree_create_and_blocked() {
        let branches = vec![
            branch("main", true, false, false, false),
            branch("feat/alpha", false, false, true, false),
            branch("wt/task", false, false, false, true),
        ];

        assert_eq!(
            resolve_switcher_enter(&branches, Some("main"), Some("main"), "alpha", false, false),
            SwitcherEnterTarget::Switch("feat/alpha".to_owned())
        );
        assert_eq!(
            resolve_switcher_enter(
                &branches,
                Some("main"),
                Some("main"),
                "wt/task",
                false,
                false
            ),
            SwitcherEnterTarget::Worktree("wt/task".to_owned())
        );
        assert_eq!(
            resolve_switcher_enter(&branches, Some("main"), Some("main"), "main", false, false),
            SwitcherEnterTarget::CloseCurrent
        );
        assert_eq!(
            resolve_switcher_enter(
                &branches,
                Some("main"),
                Some("main"),
                "feat/new",
                false,
                false
            ),
            SwitcherEnterTarget::Create("feat/new".to_owned())
        );
        assert_eq!(
            resolve_switcher_enter(
                &branches,
                Some("main"),
                Some("main"),
                "feat/new",
                false,
                true
            ),
            SwitcherEnterTarget::None
        );
        assert_eq!(
            resolve_switcher_enter(
                &branches,
                Some("main"),
                Some("main"),
                "feat/ok",
                true,
                false
            ),
            SwitcherEnterTarget::Create("feat/ok".to_owned())
        );
        assert_eq!(
            resolve_switcher_enter(&branches, Some("main"), Some("main"), "..bad", true, false),
            SwitcherEnterTarget::None
        );
    }

    #[test]
    fn short_ago_covers_locales() {
        let now = 2_000_000_000_000;
        assert_eq!(short_ago_ms(now - 30_000, now, false), "now");
        assert_eq!(short_ago_ms(now - 30_000, now, true), "刚刚");
        assert_eq!(short_ago_ms(now - 5 * 60_000, now, false), "5m");
        assert_eq!(short_ago_ms(now - 3 * 3_600_000, now, true), "3小时");
        assert_eq!(short_ago_ms(now - 4 * 86_400_000, now, false), "4d");
    }
}
