//! Object-level navigation detail identity, title presentation, availability,
//! unsaved-draft guards, and read-only restore dispatch for `--live` history.
use super::history::{Place, SubPage};
use crate::{Page, Workbench, sidebar, ui::Theme};
use gpui::{App, Context, Window};

const MAX_TITLE_CHARS: usize = 72;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DetailTarget {
    Task(String),
    Artifact(String),
    Bot(String),
    Routine(String),
    Workflow(String),
}

impl DetailTarget {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Task(id)
            | Self::Artifact(id)
            | Self::Bot(id)
            | Self::Routine(id)
            | Self::Workflow(id) => id.as_str(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetailStatus {
    /// Confirmed present in loaded live state (or currently cached detail).
    Available,
    /// Domain list has not loaded yet; keep the history step rather than dropping it.
    Unloaded,
    /// Domain list is loaded and this object is archived, trashed, or removed.
    Missing,
}

pub(super) fn normalize_detail(
    page: Page,
    subpage: SubPage,
    detail: Option<DetailTarget>,
    live: bool,
) -> Option<DetailTarget> {
    if !live {
        return None;
    }
    let detail = detail?;
    let trimmed = detail.id().trim();
    if trimmed.is_empty() {
        return None;
    }
    match (page, subpage, &detail) {
        (Page::Overview, SubPage::Tasks, DetailTarget::Task(_)) => {
            Some(DetailTarget::Task(trimmed.to_owned()))
        }
        (Page::Artifacts, SubPage::Root, DetailTarget::Artifact(_)) => {
            Some(DetailTarget::Artifact(trimmed.to_owned()))
        }
        (Page::Bots, SubPage::Root, DetailTarget::Bot(_)) => {
            Some(DetailTarget::Bot(trimmed.to_owned()))
        }
        (Page::Routines, SubPage::Root, DetailTarget::Routine(_)) => {
            Some(DetailTarget::Routine(trimmed.to_owned()))
        }
        (Page::Marketplace, SubPage::Workflows, DetailTarget::Workflow(_)) => {
            Some(DetailTarget::Workflow(trimmed.to_owned()))
        }
        _ => None,
    }
}

fn sanitize_history_title(raw: &str) -> Option<String> {
    let mut compact = String::new();
    for word in raw.split_whitespace() {
        if !compact.is_empty() {
            compact.push(' ');
        }
        compact.push_str(word);
    }
    if compact.is_empty() {
        return None;
    }
    let count = compact.chars().count();
    if count <= MAX_TITLE_CHARS {
        return Some(compact);
    }
    let mut out: String = compact.chars().take(MAX_TITLE_CHARS - 1).collect();
    out.push('…');
    Some(out)
}

pub(super) fn detail_presentation(
    detail: &DetailTarget,
    live_title: Option<&str>,
    title_hint: Option<&str>,
    t: Theme,
) -> (String, &'static str) {
    let (prefix, icon) = match detail {
        DetailTarget::Task(_) => (t.tr("Task", "任务"), "Layers01Icon"),
        DetailTarget::Artifact(_) => (
            t.tr("Artifact", "产物"),
            sidebar::page_icon(Page::Artifacts),
        ),
        DetailTarget::Bot(_) => (t.tr("Bot", "Bot"), sidebar::page_icon(Page::Bots)),
        DetailTarget::Routine(_) => (
            t.tr("Routine", "定时任务"),
            sidebar::page_icon(Page::Routines),
        ),
        DetailTarget::Workflow(_) => (t.tr("Workflow", "工作流"), "FlowIcon"),
    };
    let name = live_title
        .and_then(sanitize_history_title)
        .or_else(|| title_hint.and_then(sanitize_history_title))
        .or_else(|| sanitize_history_title(detail.id()));
    match name {
        Some(name) => (format!("{prefix} › {name}"), icon),
        None => (prefix.to_owned(), icon),
    }
}

impl Workbench {
    pub(super) fn current_detail_for(&self, page: Page, subpage: SubPage) -> Option<DetailTarget> {
        self.live.as_ref()?;
        match (page, subpage) {
            (Page::Overview, SubPage::Tasks) => self
                .live_tasks_history_detail_id()
                .map(|id| DetailTarget::Task(id.to_owned())),
            (Page::Artifacts, SubPage::Root) => self
                .live_artifacts_history_detail_id()
                .map(|id| DetailTarget::Artifact(id.to_owned())),
            (Page::Bots, SubPage::Root) => self
                .live_bots_history_detail_id()
                .map(|id| DetailTarget::Bot(id.to_owned())),
            (Page::Routines, SubPage::Root) => self
                .live_routines_history_detail_id()
                .map(|id| DetailTarget::Routine(id.to_owned())),
            (Page::Marketplace, SubPage::Workflows) => self
                .live_workflows_history_detail_id()
                .map(|id| DetailTarget::Workflow(id.to_owned())),
            _ => None,
        }
    }

    pub(super) fn detail_title(&self, detail: &DetailTarget) -> Option<String> {
        self.live.as_ref()?;
        let raw = match detail {
            DetailTarget::Task(id) => self.live_tasks_history_title(id),
            DetailTarget::Artifact(id) => self.live_artifacts_history_title(id),
            DetailTarget::Bot(id) => self.live_bots_history_title(id),
            DetailTarget::Routine(id) => self.live_routines_history_title(id),
            DetailTarget::Workflow(id) => self.live_workflows_history_title(id),
        };
        raw.and_then(sanitize_history_title)
    }

    pub(super) fn detail_status(&self, detail: &DetailTarget) -> DetailStatus {
        if self.live.is_none() {
            return DetailStatus::Missing;
        }
        match detail {
            DetailTarget::Task(id) => self.live_tasks_history_status(id),
            DetailTarget::Artifact(id) => self.live_artifacts_history_status(id),
            DetailTarget::Bot(id) => self.live_bots_history_status(id),
            DetailTarget::Routine(id) => self.live_routines_history_status(id),
            DetailTarget::Workflow(id) => self.live_workflows_history_status(id),
        }
    }

    pub(super) fn detail_leave_blocker(&self, target: &Place, cx: &App) -> Option<&'static str> {
        if self.live.is_none() || target.settings.is_some() {
            return None;
        }
        let t = self.theme;
        match (target.page, target.subpage) {
            (Page::Artifacts, SubPage::Root) => {
                let target_id = match &target.detail {
                    Some(DetailTarget::Artifact(id)) => Some(id.as_str()),
                    _ => None,
                };
                self.live_artifacts_has_unsaved_draft(target_id, cx)
                    .then(|| {
                        t.tr(
                            "Save or cancel your unsaved artifact edit before navigating.",
                            "跳转前请先保存或取消当前未保存的产物编辑或评论。",
                        )
                    })
            }
            (Page::Bots, SubPage::Root) => {
                let target_id = match &target.detail {
                    Some(DetailTarget::Bot(id)) => Some(id.as_str()),
                    _ => None,
                };
                self.live_bots_has_unsaved_draft(target_id, cx).then(|| {
                    t.tr(
                        "Save or discard your unsaved Bot draft before navigating.",
                        "跳转前请先保存或放弃当前未保存的 Bot 草稿。",
                    )
                })
            }
            (Page::Routines, SubPage::Root) => {
                let target_id = match &target.detail {
                    Some(DetailTarget::Routine(id)) => Some(id.as_str()),
                    _ => None,
                };
                self.live_routines_has_unsaved_draft(target_id).then(|| {
                    t.tr(
                        "Save or discard your unsaved routine draft before navigating.",
                        "跳转前请先保存或放弃当前未保存的定时任务草稿。",
                    )
                })
            }
            (Page::Marketplace, SubPage::Workflows) => {
                let target_id = match &target.detail {
                    Some(DetailTarget::Workflow(id)) => Some(id.as_str()),
                    _ => None,
                };
                self.live_workflows_has_unsaved_draft(target_id).then(|| {
                    t.tr(
                        "Save or discard your unsaved workflow draft before navigating.",
                        "跳转前请先保存或放弃当前未保存的工作流草稿。",
                    )
                })
            }
            _ => None,
        }
    }

    pub(super) fn apply_history_detail(
        &mut self,
        page: Page,
        subpage: SubPage,
        detail: Option<DetailTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        match (page, subpage) {
            (Page::Overview, SubPage::Tasks) => {
                let id = match detail {
                    Some(DetailTarget::Task(id)) => Some(id),
                    _ => None,
                };
                self.restore_live_task_detail(id.as_deref(), window, cx);
            }
            (Page::Artifacts, SubPage::Root) => {
                let id = match detail {
                    Some(DetailTarget::Artifact(id)) => Some(id),
                    _ => None,
                };
                self.restore_live_artifact_detail(id.as_deref(), cx);
            }
            (Page::Bots, SubPage::Root) => {
                let id = match detail {
                    Some(DetailTarget::Bot(id)) => Some(id),
                    _ => None,
                };
                self.restore_live_bot_detail(id.as_deref(), window, cx);
            }
            (Page::Routines, SubPage::Root) => {
                let id = match detail {
                    Some(DetailTarget::Routine(id)) => Some(id),
                    _ => None,
                };
                self.restore_live_routine_detail(id.as_deref(), window, cx);
            }
            (Page::Marketplace, SubPage::Workflows) => {
                let id = match detail {
                    Some(DetailTarget::Workflow(id)) => Some(id),
                    _ => None,
                };
                self.restore_live_workflow_detail(id.as_deref(), cx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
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
    fn normalize_detail_enforces_live_mode_parent_page_and_non_empty_id() {
        assert_eq!(
            normalize_detail(
                Page::Overview,
                SubPage::Tasks,
                Some(DetailTarget::Task(" task-a ".into())),
                true
            ),
            Some(DetailTarget::Task("task-a".into()))
        );
        assert_eq!(
            normalize_detail(
                Page::Overview,
                SubPage::Tasks,
                Some(DetailTarget::Task("task-a".into())),
                false
            ),
            None
        );
        assert_eq!(
            normalize_detail(
                Page::Overview,
                SubPage::Tasks,
                Some(DetailTarget::Task("   ".into())),
                true
            ),
            None
        );
        assert_eq!(
            normalize_detail(
                Page::Overview,
                SubPage::Root,
                Some(DetailTarget::Task("task-a".into())),
                true
            ),
            None
        );
        assert_eq!(
            normalize_detail(
                Page::Artifacts,
                SubPage::Root,
                Some(DetailTarget::Artifact("art-1".into())),
                true
            ),
            Some(DetailTarget::Artifact("art-1".into()))
        );
        assert_eq!(
            normalize_detail(
                Page::Bots,
                SubPage::Root,
                Some(DetailTarget::Bot("bot-1".into())),
                true
            ),
            Some(DetailTarget::Bot("bot-1".into()))
        );
        assert_eq!(
            normalize_detail(
                Page::Routines,
                SubPage::Root,
                Some(DetailTarget::Routine("rt-1".into())),
                true
            ),
            Some(DetailTarget::Routine("rt-1".into()))
        );
        assert_eq!(
            normalize_detail(
                Page::Marketplace,
                SubPage::Workflows,
                Some(DetailTarget::Workflow("wf-1".into())),
                true
            ),
            Some(DetailTarget::Workflow("wf-1".into()))
        );
        assert_eq!(
            normalize_detail(
                Page::Marketplace,
                SubPage::Root,
                Some(DetailTarget::Workflow("wf-1".into())),
                true
            ),
            None
        );
    }

    #[test]
    fn detail_presentation_prefers_live_title_then_hint_then_id_and_sanitizes() {
        let en = theme(false);
        let zh = theme(true);
        let task = DetailTarget::Task("task-release".into());
        assert_eq!(
            detail_presentation(&task, Some("Ship\n  release"), Some("Old"), en),
            ("Task › Ship release".into(), "Layers01Icon")
        );
        assert_eq!(
            detail_presentation(&task, None, Some("Ship release"), zh),
            ("任务 › Ship release".into(), "Layers01Icon")
        );
        assert_eq!(
            detail_presentation(&task, None, None, en),
            ("Task › task-release".into(), "Layers01Icon")
        );

        let art = DetailTarget::Artifact("art-a".into());
        assert_eq!(
            detail_presentation(&art, Some("Architecture Spec"), None, en).0,
            "Artifact › Architecture Spec"
        );
        assert_eq!(
            detail_presentation(&art, Some("架构文档"), None, zh).0,
            "产物 › 架构文档"
        );

        let bot = DetailTarget::Bot("bot-1".into());
        assert_eq!(
            detail_presentation(&bot, Some("Release Fox"), None, en).0,
            "Bot › Release Fox"
        );

        let routine = DetailTarget::Routine("rt-1".into());
        assert_eq!(
            detail_presentation(&routine, Some("Nightly Digest"), None, zh).0,
            "定时任务 › Nightly Digest"
        );

        let wf = DetailTarget::Workflow("wf-1".into());
        assert_eq!(
            detail_presentation(&wf, Some("Release Flow"), None, en),
            ("Workflow › Release Flow".into(), "FlowIcon")
        );
        assert_eq!(
            detail_presentation(&wf, Some("发布流程"), None, zh),
            ("工作流 › 发布流程".into(), "FlowIcon")
        );
    }
}
