//! View state scoped to one open artifact. The library keeps its own filters and scroll anchor.
use gpui::{Context, Window};

use super::{
    ArtifactContent, ArtifactDetail, ArtifactSummary, DetailTab, LiveKind, frame::InlineMode,
};
use crate::{Page, Workbench};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Menu {
    Switcher,
    Share,
    Export,
    More,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PageWidth {
    #[default]
    Fill,
    Desktop,
    Tablet,
    Phone,
}

impl PageWidth {
    pub(crate) fn pixels(self) -> Option<u16> {
        match self {
            Self::Fill => None,
            Self::Desktop => Some(1280),
            Self::Tablet => Some(768),
            Self::Phone => Some(390),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Viewer {
    pub(crate) mode: InlineMode,
    pub(crate) menu: Option<Menu>,
    pub(crate) inspector: bool,
    pub(crate) native: bool,
    pub(crate) width: PageWidth,
    pub(crate) zoom: u16,
}

impl Default for Viewer {
    fn default() -> Self {
        Self {
            mode: InlineMode::View,
            menu: None,
            inspector: false,
            native: false,
            width: PageWidth::Fill,
            zoom: 100,
        }
    }
}

impl Viewer {
    pub(crate) fn inline(self, detail: &ArtifactDetail) -> bool {
        !self.native
            && detail.supports_inline_frame()
            && (self.mode != InlineMode::Edit
                || matches!(
                    detail.content,
                    ArtifactContent::Web(_) | ArtifactContent::Canvas(_)
                ))
    }

    pub(crate) fn frame_size(self, available: f32) -> (f32, u16) {
        let Some(width) = self.width.pixels() else {
            return (available, self.zoom);
        };
        let width = f32::from(width);
        let scale = (available / width).min(1.);
        (
            width.min(available),
            ((self.zoom as f32 * scale).round() as u16).max(25),
        )
    }
}

impl ArtifactDetail {
    pub(crate) fn can_comment(&self) -> bool {
        self.summary.deleted_at.is_none() && self.version == self.latest_version
    }

    pub(crate) fn can_edit(&self) -> bool {
        if !self.can_comment() || !self.summary.supported || self.summary.editing {
            return false;
        }
        match &self.content {
            ArtifactContent::Document { truncated, .. } => !truncated,
            ArtifactContent::Diagram { raw_json, .. } => raw_json.is_some(),
            ArtifactContent::Slides {
                slides, raw_json, ..
            } => raw_json.is_some() && !slides.is_empty(),
            ArtifactContent::Sheet {
                sheets, raw_json, ..
            } => raw_json.is_some() && !sheets.is_empty(),
            ArtifactContent::Web(_) | ArtifactContent::Canvas(_) => true,
            _ => false,
        }
    }
}

const SWITCHER_LIMIT: usize = 8;

pub(crate) fn project_entries<'a>(
    items: &'a [ArtifactSummary],
    current: &'a ArtifactSummary,
) -> Vec<&'a ArtifactSummary> {
    // Keep the current item visible even when it predates all the recent entries.
    let mut recent = Vec::with_capacity(SWITCHER_LIMIT + 1);
    for item in items
        .iter()
        .filter(|a| a.project == current.project && a.deleted_at.is_none())
    {
        let index =
            recent.partition_point(|other: &&ArtifactSummary| other.updated_at >= item.updated_at);
        if index < SWITCHER_LIMIT {
            recent.insert(index, item);
            recent.truncate(SWITCHER_LIMIT);
        }
    }
    if current.deleted_at.is_none() && !recent.iter().any(|a| a.id == current.id) {
        recent.insert(0, current);
        recent.truncate(SWITCHER_LIMIT);
    }
    recent
}

impl Workbench {
    pub(crate) fn artifact_navigation_blocked(&mut self, cx: &mut Context<Self>) -> bool {
        if self.live_artifacts_has_unsaved_draft(None, cx) {
            self.notice(
                self.theme.tr(
                    "Save or cancel your edits or comment first.",
                    "请先保存或取消当前编辑或评论。",
                ),
                cx,
            );
            return true;
        }
        false
    }

    pub(crate) fn artifact_viewer_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.live_artifacts;
        if state.plugin_menu_open {
            state.plugin_menu_open = false;
        } else if state.slides_presenting {
            if state.slides_grid {
                state.slides_grid = false;
            } else {
                state.slides_presenting = false;
            }
        } else if state.viewer.menu.take().is_none() {
            if !state.viewer.inspector {
                return false;
            }
            if state.side_tab == DetailTab::Comments && self.artifact_navigation_blocked(cx) {
                return true;
            }
            self.live_artifacts.viewer.inspector = false;
            if self.live_artifacts.viewer.mode == InlineMode::Comment {
                self.live_artifacts.clear_comment_editor();
                self.live_artifacts.viewer.mode = InlineMode::View;
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn artifact_mode(
        &mut self,
        mode: InlineMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = &self.live_artifacts.detail else {
            return;
        };
        if (mode == InlineMode::Edit && !detail.can_edit())
            || (mode == InlineMode::Comment && !detail.can_comment())
            || self.live_artifacts.is_detail_loading()
        {
            return;
        }
        let kind = detail.summary.kind;
        let changed = mode != self.live_artifacts.viewer.mode;
        if changed && (self.live_artifacts.is_action_busy() || self.artifact_navigation_blocked(cx))
        {
            return;
        }
        let state = &mut self.live_artifacts;
        if changed {
            state.doc_edit = None;
            state.slide_edit = None;
            state.sheet_cell_edit = None;
            state.clear_comment_editor();
            state.inspector_scroll.set_offset(Default::default());
        }
        state.viewer.menu = None;
        state.slides_presenting = false;
        state.viewer.mode = mode;
        state.viewer.inspector = mode == InlineMode::Comment;
        if mode == InlineMode::Comment {
            state.side_tab = DetailTab::Comments;
        }
        if mode == InlineMode::Edit {
            match kind {
                LiveKind::Document | LiveKind::Diagram if state.doc_edit.is_none() => {
                    self.start_live_document_edit(window, cx);
                }
                LiveKind::Slides if state.slide_edit.is_none() => {
                    state.slides_grid = false;
                    let index = state.selected_slide;
                    self.start_live_slide_edit(index, window, cx);
                }
                _ => {}
            }
        }
        cx.notify();
    }

    pub(crate) fn ask_about_live_artifact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.artifact_navigation_blocked(cx) || self.composer.is_composing(cx) {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() {
            return;
        }
        let project = detail.summary.project.clone();
        let id = detail.summary.id.clone();
        let session = self
            .resolve_live_artifact_session_idx(detail)
            .filter(|&i| self.sessions[i].project == project.as_deref().unwrap_or_default());
        self.live_artifacts.viewer.menu = None;
        if let Some(i) = session {
            self.open_session(i, window, cx);
        } else {
            self.new_session(project, window, cx);
        }
        if self.page == Page::Chat {
            self.attach_live_artifact(&id, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switcher_keeps_current_and_never_lists_other_projects_or_trash() {
        let mut items: Vec<ArtifactSummary> = (0..12)
            .map(|n| {
                serde_json::from_value(
                    serde_json::json!({"id":n.to_string(),"title":"Page","kind":"web","project":"a",
                "version":1,"size":20,"updatedAt":n,"deletedAt":null,"unseen":false,
                "editing":false,"supported":true}),
                )
                .unwrap()
            })
            .collect();
        items[11].project = Some("b".into());
        items[10].deleted_at = Some(123);
        let ids = |i| {
            project_entries(&items, &items[i])
                .into_iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), ["0", "9", "8", "7", "6", "5", "4", "3"]);
        assert_eq!(ids(8), ["9", "8", "7", "6", "5", "4", "3", "2"]);
        assert_eq!(ids(11), ["11"]);
    }

    #[test]
    fn viewport_presets_fit_small_panes_without_changing_the_requested_zoom() {
        let mut viewer = Viewer::default();
        assert_eq!(viewer.frame_size(1111.), (1111., 100));
        viewer.width = PageWidth::Desktop;
        assert_eq!(viewer.frame_size(640.), (640., 50));
        viewer.width = PageWidth::Tablet;
        assert_eq!(viewer.frame_size(1536.), (768., 100));
        viewer.width = PageWidth::Phone;
        viewer.zoom = 150;
        assert_eq!(viewer.frame_size(960.), (390., 150));
    }
}
