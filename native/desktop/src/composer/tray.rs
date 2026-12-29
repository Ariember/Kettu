//! Fold the active session's tray by the space its actual labels need.
//! New sessions use the separate container breakpoints in the start screen.
use gpui::{Font, Window, px};

pub(super) const GROUP_GAP: f32 = 4.;
pub(super) const CHIP_PADDING: f32 = 6.;
pub(super) const LABEL_GAP: f32 = 6.;
pub(super) const HOST_PADDING: f32 = 7.;

pub(super) fn label_width(window: &Window, font: &Font, size: f32, text: &str) -> f32 {
    // Project names and agent labels can come from the host. Every visible
    // field is capped, so do not shape an arbitrarily long label for sizing.
    let end = text.char_indices().nth(96).map_or(text.len(), |(i, _)| i);
    let text = text[..end].split(['\r', '\n']).next().unwrap_or_default();
    if text.is_empty() {
        return 0.;
    }
    let mut run = window.text_style().to_run(text.len());
    run.font = font.clone();
    window
        .text_system()
        .shape_line(text.into(), px(size), &[run], None)
        .width
        .as_f32()
}

#[derive(Default)]
pub(super) struct MeterWidths {
    pub(super) quota: f32,
    pub(super) quota_details: f32,
    pub(super) quota_alert: bool,
    pub(super) context: f32,
    pub(super) context_alert: bool,
}

#[derive(Default)]
pub(super) struct Profile {
    pub(super) host: f32,
    pub(super) project: f32,
    pub(super) branch: Option<f32>,
    pub(super) counts: f32,
    pub(super) plugins: f32,
    pub(super) meters: MeterWidths,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fold {
    pub(super) host: bool,
    pub(super) project: bool,
    pub(super) counts: bool,
    pub(super) branch: bool,
    pub(super) quota_details: bool,
    pub(super) quota: bool,
    pub(super) context: bool,
}

impl Profile {
    pub(super) fn fit(&self, width: f32) -> Fold {
        let meters = &self.meters;
        let has_context = meters.context > 0.;
        let has_quota = meters.quota > 0.;
        // Keep the last way to open usage visible even if there is no ring.
        let keep_quota = meters.quota_alert || !has_context;
        let host_mark = 14. + 2. * HOST_PADDING;
        let folded_project = 2. + 26.; // gap and icon-only button
        let mut room = width + 1. - 2. * super::SIDE_PADDING - host_mark - folded_project;
        if self.plugins > 0. {
            room -= GROUP_GAP + self.plugins;
        }
        if has_quota || has_context {
            room -= GROUP_GAP + 12.; // gap and meter padding
        }
        if has_context {
            room -= 14.; // ring
        }
        let quota = meters.quota + if has_context && has_quota { 12. } else { 0. };
        let branch = self.branch.map_or(0., |label| {
            2. + 2. * CHIP_PADDING + 13.5 + if label > 0. { LABEL_GAP + label } else { 0. }
        });
        room -= branch
            + self.host
            + self.project
            + self.counts
            + quota
            + meters.quota_details
            + meters.context;

        // Match the order in composer/tray-fold.ts. Do not trade a warning
        // or a quota's only trigger for the end of a long branch name.
        let mut fold = |saved: f32| {
            if room >= 0. {
                true
            } else {
                room += saved;
                false
            }
        };
        let host = fold(self.host);
        let counts = fold(self.counts);
        let project = fold(self.project);
        let quota_details = fold(meters.quota_details);
        let show_readings = room >= 0.;
        if !show_readings {
            if !keep_quota {
                room += quota;
            }
            if !meters.context_alert {
                room += meters.context;
            }
        }
        let branch = self
            .branch
            .is_some_and(|label| room >= 0. || label + room >= 32.);
        Fold {
            host,
            project,
            counts,
            branch,
            quota_details,
            quota: keep_quota || show_readings,
            context: meters.context_alert || show_readings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_window_folds_long_names_in_order_and_keeps_the_branch_readable() {
        let mut profile = Profile {
            project: 70.,
            branch: Some(35.),
            counts: 25.,
            meters: MeterWidths {
                context: 32.,
                ..Default::default()
            },
            ..Default::default()
        };
        let short = profile.fit(332.);
        assert!(short.project && short.branch && short.counts && short.context);
        profile.branch = Some(90.);
        let middle = profile.fit(332.);
        assert!(middle.project && middle.branch && !middle.counts && middle.context);
        profile.branch = Some(145.);
        let long = profile.fit(332.);
        assert!(!long.project && long.branch && !long.counts && long.context);
        let tight = profile.fit(235.);
        assert!(!tight.project && tight.branch && !tight.counts && !tight.context);
        assert!(!profile.fit(152.).branch);
    }

    #[test]
    fn narrow_trays_keep_alerts_and_the_only_usage_trigger() {
        let mut profile = Profile {
            host: 90.,
            project: 110.,
            branch: Some(160.),
            meters: MeterWidths {
                quota: 36.,
                quota_details: 56.,
                quota_alert: true,
                context: 35.,
                context_alert: true,
            },
            ..Default::default()
        };
        let tight = profile.fit(245.);
        assert!(!tight.host && !tight.project && !tight.quota_details);
        assert!(tight.quota && tight.context);
        profile.meters.quota_alert = false;
        assert!(!profile.fit(245.).quota);
        profile.meters.context = 0.;
        assert!(profile.fit(245.).quota);
        assert!(profile.fit(768.).host);
    }
}
