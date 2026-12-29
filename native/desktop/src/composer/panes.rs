use super::SessionComposerState;
use std::collections::HashMap;

/// Only the focused pane owns the live editor. Session indexes are stable
/// while the window is open, even after a pane has been closed.
#[derive(Default)]
pub(super) struct Drafts {
    pub(super) current: SessionComposerState,
    saved: HashMap<usize, SessionComposerState>,
    pub(super) new_session_stashes: HashMap<String, super::stash::Stash>,
}

impl Drafts {
    pub(super) fn disable_workflows(&mut self) {
        for draft in std::iter::once(&mut self.current).chain(self.saved.values_mut()) {
            if draft.launch_mode == super::LaunchMode::Workflow {
                draft.launch_mode = super::LaunchMode::Chat;
            }
        }
    }

    pub(super) fn switch(&mut self, from: usize, to: usize) {
        if from != to {
            let incoming = self.saved.remove(&to).unwrap_or_default();
            self.saved
                .insert(from, std::mem::replace(&mut self.current, incoming));
        }
    }

    pub(super) fn get(&self, active: usize, index: usize) -> Option<&SessionComposerState> {
        if active == index {
            Some(&self.current)
        } else {
            self.saved.get(&index)
        }
    }

    pub(super) fn get_mut(&mut self, active: usize, index: usize) -> &mut SessionComposerState {
        if active == index {
            &mut self.current
        } else {
            self.saved.entry(index).or_default()
        }
    }
}

pub(super) struct ComposerLayout {
    pub(super) rows: usize,
    pub(super) editor_height: Option<f32>,
    pub(super) editor_limit: f32,
    pub(super) compact: bool,
    pub(super) show_footer: bool,
    pub(super) top_limit: f32,
    pub(super) attachments_limit: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Metrics {
    pub(super) line: f32,
    pub(super) scale: f32,
}

impl Metrics {
    pub(super) fn tools(self) -> f32 {
        // Add is a fixed 28px target. Send and the menu buttons follow the UI size.
        28. * self.scale.max(1.)
    }

    pub(super) fn footer(self) -> f32 {
        36. * self.scale
    }
}

impl ComposerLayout {
    /// Reserve a visible line in the editor and the action row before
    /// expanding the scrollable trays. Keep part of the thread in view.
    pub(super) fn fit(
        height: f32,
        metrics: Metrics,
        new_session: bool,
        top: f32,
        has_attachments: bool,
        requested_height: Option<f32>,
        viewport_height: f32,
    ) -> Self {
        let line = metrics.line;
        let footer = metrics.footer();
        let normal_height = 14. + 14. + metrics.tools() + 10.;
        let compact_height = 6. + 6. + metrics.tools() + 6.;
        let attachments = if has_attachments { 48. } else { 0. };
        let trays = top + attachments;
        let available = if new_session {
            height
        } else {
            (height - line * 2.)
                .max(compact_height + line + trays)
                .min(height)
        };
        let compact = available < normal_height + footer + line * 2. + trays;
        let show_footer = available >= compact_height + footer + line + trays;
        let fixed = if compact {
            compact_height
        } else {
            normal_height
        } + if show_footer { footer } else { 0. };
        let room = available - fixed - trays;
        let editor_limit = room.min((viewport_height * 0.5).floor()).max(line);
        let editor_height = requested_height
            .map(|height| height.min(editor_limit))
            .filter(|height| *height > 2. * line);
        // The inner textarea always requests at least its row count. Round
        // down so that a partial last row stays inside the fixed viewport.
        let rows = match editor_height {
            Some(height) => (height / line).floor() as usize,
            None => (room / line).floor().clamp(1., 8.) as usize,
        };
        let spare = (available - fixed - editor_height.unwrap_or(rows as f32 * line)).max(0.);
        let ratio = if trays > 0. { spare / trays } else { 0. };
        Self {
            rows,
            editor_height,
            editor_limit,
            compact,
            show_footer,
            top_limit: top * ratio,
            attachments_limit: (attachments * ratio).min(3. * 48.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::{Attachment, AttachmentKind, EffortLevel, LaunchMode, PermissionMode};

    fn metrics(line: f32) -> Metrics {
        Metrics { line, scale: 1. }
    }

    fn file(id: u64) -> Attachment {
        Attachment {
            id,
            name: format!("{id}.txt"),
            detail: "1 KB".into(),
            kind: AttachmentKind::File,
            preview: None,
        }
    }

    #[test]
    fn disabling_workflows_exits_the_mode_in_all_panes_but_keeps_the_drafts() {
        let mut drafts = Drafts::default();
        drafts.current.attachments.push(file(1));
        drafts.current.launch_mode = LaunchMode::Workflow;
        drafts.switch(0, 1);
        drafts.current.launch_mode = LaunchMode::Workflow;
        drafts.disable_workflows();
        assert_eq!(drafts.current.launch_mode, LaunchMode::Chat);
        drafts.switch(1, 0);
        assert_eq!(drafts.current.launch_mode, LaunchMode::Chat);
        assert_eq!(drafts.current.attachments, [file(1)]);
    }

    #[test]
    fn switching_panes_restores_each_model_effort_mode_and_permission() {
        let mut drafts = Drafts::default();
        drafts.current.permission = PermissionMode::PlanOnly;
        drafts.current.launch_mode = LaunchMode::Workflow;
        drafts.current.model_override = Some(5);
        drafts.current.effort = Some(EffortLevel::Max);
        drafts.switch(7, 4);
        assert_eq!(drafts.current.model_override, None);
        assert_eq!(drafts.current.effort, None);
        assert_eq!(drafts.current.launch_mode, LaunchMode::Chat);
        assert_eq!(drafts.current.permission, PermissionMode::AskBeforeEdits);
        drafts.current.model_override = Some(2);
        drafts.current.effort = Some(EffortLevel::Low);
        let old = drafts.get(4, 7).unwrap();
        assert_eq!(old.permission, PermissionMode::PlanOnly);
        assert_eq!(old.launch_mode, LaunchMode::Workflow);
        assert_eq!(old.model_override, Some(5));
        assert_eq!(old.effort, Some(EffortLevel::Max));
        drafts.switch(4, 7);
        assert_eq!(drafts.current.model_override, Some(5));
        assert_eq!(drafts.current.effort, Some(EffortLevel::Max));
        drafts.switch(7, 4);
        assert_eq!(drafts.current.model_override, Some(2));
        assert_eq!(drafts.current.effort, Some(EffortLevel::Low));
    }

    #[test]
    fn late_attachment_returns_to_origin_even_after_two_focus_changes() {
        let mut drafts = Drafts::default();
        let origin = 3;
        drafts.switch(origin, 5);
        drafts.switch(5, 8);
        drafts.current.attachments.push(file(1));
        drafts.get_mut(8, origin).attachments.push(file(2));
        assert_eq!(drafts.current.attachments, [file(1)]);
        assert!(drafts.get(8, 5).unwrap().attachments.is_empty());
        drafts.switch(8, origin);
        assert_eq!(drafts.current.attachments, [file(2)]);
        drafts.get_mut(origin, origin).attachments.push(file(3));
        drafts.switch(origin, origin);
        assert_eq!(drafts.current.attachments, [file(2), file(3)]);
        assert_eq!(drafts.get(origin, 8).unwrap().attachments, [file(1)]);
    }

    #[test]
    fn short_panes_keep_the_editor_and_send_button_above_the_edge() {
        for height in [100., 126., 167., 230., 360., 760.] {
            for line in [21.7, 32.55] {
                for new in [true, false] {
                    for (top, files) in [
                        (40., true),
                        (40., false),
                        (58., true),
                        (58., false),
                        (0., true),
                        (0., false),
                    ] {
                        let size = ComposerLayout::fit(
                            height,
                            metrics(line),
                            new,
                            top,
                            files,
                            None,
                            height,
                        );
                        let used = if size.compact { 46. } else { 66. }
                            + if size.show_footer { 36. } else { 0. }
                            + size.rows as f32 * line
                            + size.top_limit
                            + size.attachments_limit;
                        assert!((1..=8).contains(&size.rows));
                        assert!(used <= height + 0.01, "{used} > {height}");
                    }
                }
            }
        }
        let regular = ComposerLayout::fit(760., metrics(21.7), false, 58., true, None, 760.);
        assert!(!regular.compact && regular.show_footer);
        assert_eq!(regular.rows, 8);
        assert!(regular.attachments_limit >= 48. && regular.top_limit >= 58.);
        let tiny = ComposerLayout::fit(100., metrics(21.7), false, 0., true, None, 100.);
        assert!(tiny.compact && !tiny.show_footer);
        assert_eq!(tiny.rows, 1);
        assert!(tiny.attachments_limit > 0.);
    }

    #[test]
    fn scaling_controls_reserves_room_for_the_send_button_and_visible_footer() {
        for scale in [0.8, 1.25, 1.5, 2.] {
            let metrics = Metrics { line: 24., scale };
            let minimum = metrics.tools() + 18. + metrics.footer() + metrics.line;
            let layout = ComposerLayout::fit(minimum, metrics, true, 0., false, None, 720.);
            assert!(layout.compact && layout.show_footer);
            assert_eq!(layout.rows, 1);
            let tiny = ComposerLayout::fit(minimum - 1., metrics, true, 0., false, None, 720.);
            assert!(tiny.compact && !tiny.show_footer);
        }
    }

    #[test]
    fn manual_height_preserves_trays_and_caps_at_half_the_window() {
        let large = ComposerLayout::fit(760., metrics(22.), false, 58., true, Some(510.), 801.);
        assert_eq!(large.editor_height, Some(400.));
        assert_eq!(large.rows, 18);
        let split = ComposerLayout::fit(350., metrics(22.), false, 58., true, Some(400.), 801.);
        assert_eq!(split.editor_height, Some(98.));
        assert_eq!(split.top_limit, 58.);
        assert_eq!(split.attachments_limit, 48.);
        let tiny = ComposerLayout::fit(100., metrics(22.), false, 0., true, Some(400.), 801.);
        assert_eq!(tiny.editor_height, None);
        assert_eq!(tiny.rows, 1);
    }
}
