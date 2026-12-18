//! Narrow-window drawer geometry, drawer focus transitions, and collapsed
//! sidebar notice summaries. Kept pure so layout and badge edge cases can be
//! verified without spinning up a full GPUI window.

use crate::ui::Theme;

/// Minimum clickable backdrop strip kept visible beside the narrow drawer so
/// the user can always dismiss it by clicking outside.
pub(crate) const MIN_DRAWER_BACKDROP: f32 = 56.;
/// Maximum width of the narrow overlay drawer even when the wide desktop
/// sidebar was dragged wider.
pub(crate) const MAX_DRAWER_WIDTH: f32 = 320.;

pub(crate) fn drawer_width(viewport_width: f32, sidebar_width: f32) -> f32 {
    let max_for_viewport = (viewport_width - MIN_DRAWER_BACKDROP).max(0.);
    sidebar_width
        .min(MAX_DRAWER_WIDTH)
        .min(max_for_viewport)
        .round()
}

/// Top offset for both the narrow drawer panel and its backdrop scrim.
/// On Windows/Linux (`BAND > 0`) this leaves the title bar and window controls
/// uncovered and clickable; on macOS (`BAND == 0`) the drawer starts at y=0
/// and reserves the traffic-light corner inside its own top bar.
pub(crate) fn drawer_top(band: f32) -> f32 {
    band.max(0.)
}

/// Whether the sidebar top bar inside the narrow drawer should render the
/// corner toggle/history group. On Windows/Linux (`!is_mac`) the window title
/// bar right above the drawer already renders `render_corner`, so omitting it
/// inside the drawer avoids duplicating those controls.
pub(crate) fn drawer_shows_corner(is_mac: bool) -> bool {
    is_mac
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrawerFocusAction {
    None,
    FocusDrawer,
    RestorePage,
}

pub(crate) fn drawer_focus_transition(
    was_open: bool,
    is_open: bool,
    focus_in_drawer: bool,
    window_unfocused: bool,
    blocked_by_overlay: bool,
) -> DrawerFocusAction {
    if blocked_by_overlay {
        return DrawerFocusAction::None;
    }
    if !was_open && is_open {
        DrawerFocusAction::FocusDrawer
    } else if was_open && !is_open && (focus_in_drawer || window_unfocused) {
        DrawerFocusAction::RestorePage
    } else {
        DrawerFocusAction::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CollapsedNoticeKind {
    Waiting,
    Unread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CollapsedNotice {
    pub(crate) waiting: usize,
    pub(crate) unread: usize,
}

impl CollapsedNotice {
    pub(crate) fn new(waiting: usize, unread: usize) -> Option<Self> {
        (waiting > 0 || unread > 0).then_some(Self { waiting, unread })
    }

    pub(crate) fn badge_kind(self) -> CollapsedNoticeKind {
        if self.waiting > 0 {
            CollapsedNoticeKind::Waiting
        } else {
            CollapsedNoticeKind::Unread
        }
    }
}

pub(crate) fn collapsed_sidebar_tooltip(
    sidebar_shown: bool,
    notice: Option<CollapsedNotice>,
    t: Theme,
) -> String {
    if sidebar_shown {
        return t.tr("Hide sidebar", "隐藏侧栏").to_owned();
    }
    let base = t.tr("Show sidebar", "显示侧栏");
    let Some(notice) = notice else {
        return base.to_owned();
    };
    match (notice.waiting, notice.unread) {
        (w, u) if w > 0 && u > 0 => {
            if t.zh {
                format!("{base} · {w} 项待审批，{u} 条未读")
            } else {
                format!("{base} · {w} waiting, {u} unread")
            }
        }
        (w, _) if w > 0 => {
            if t.zh {
                format!("{base} · {w} 项待审批")
            } else {
                format!("{base} · {w} waiting for approval")
            }
        }
        (_, u) => {
            if t.zh {
                format!("{base} · {u} 条未读")
            } else {
                format!("{base} · {u} unread")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: true,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn drawer_width_caps_wide_sidebar_and_preserves_backdrop_strip() {
        assert_eq!(drawer_width(759., 272.), 272.);
        assert_eq!(drawer_width(759., 400.), MAX_DRAWER_WIDTH);
        assert_eq!(drawer_width(360., 272.), 272.);
        assert_eq!(drawer_width(300., 272.), 244.);
        assert_eq!(drawer_width(40., 272.), 0.);
        assert!(759. - drawer_width(759., 400.) >= MIN_DRAWER_BACKDROP);
        assert!(300. - drawer_width(300., 272.) >= MIN_DRAWER_BACKDROP);
    }

    #[test]
    fn drawer_top_and_corner_respect_titlebar_band() {
        assert_eq!(drawer_top(40.), 40.);
        assert_eq!(drawer_top(0.), 0.);
        assert!(!drawer_shows_corner(false));
        assert!(drawer_shows_corner(true));
    }

    #[test]
    fn drawer_focus_moves_into_drawer_and_restores_only_when_needed() {
        assert_eq!(
            drawer_focus_transition(false, true, false, false, false),
            DrawerFocusAction::FocusDrawer
        );
        // Stay untouched while drawer remains open (e.g. inline rename input focused inside drawer).
        assert_eq!(
            drawer_focus_transition(true, true, true, false, false),
            DrawerFocusAction::None
        );
        // Closing via toggle/resize when focus was in drawer restores focus to page/panel.
        assert_eq!(
            drawer_focus_transition(true, false, true, false, false),
            DrawerFocusAction::RestorePage
        );
        // Closing via dismiss/navigation that already moved focus elsewhere must not steal it.
        assert_eq!(
            drawer_focus_transition(true, false, false, false, false),
            DrawerFocusAction::None
        );
        // Overlays/onboarding own focus and must not be overridden.
        assert_eq!(
            drawer_focus_transition(false, true, false, false, true),
            DrawerFocusAction::None
        );
    }

    #[test]
    fn collapsed_sidebar_notice_shows_single_priority_badge_and_bilingual_tooltip() {
        assert_eq!(CollapsedNotice::new(0, 0), None);
        let both = CollapsedNotice::new(2, 3).unwrap();
        assert_eq!(both.badge_kind(), CollapsedNoticeKind::Waiting);
        let unread_only = CollapsedNotice::new(0, 4).unwrap();
        assert_eq!(unread_only.badge_kind(), CollapsedNoticeKind::Unread);

        let en = theme(false);
        let zh = theme(true);
        assert_eq!(
            collapsed_sidebar_tooltip(true, Some(both), en),
            "Hide sidebar"
        );
        assert_eq!(collapsed_sidebar_tooltip(true, Some(both), zh), "隐藏侧栏");
        assert_eq!(collapsed_sidebar_tooltip(false, None, en), "Show sidebar");
        assert_eq!(
            collapsed_sidebar_tooltip(false, Some(both), en),
            "Show sidebar · 2 waiting, 3 unread"
        );
        assert_eq!(
            collapsed_sidebar_tooltip(false, Some(both), zh),
            "显示侧栏 · 2 项待审批，3 条未读"
        );
        assert_eq!(
            collapsed_sidebar_tooltip(false, CollapsedNotice::new(1, 0), en),
            "Show sidebar · 1 waiting for approval"
        );
        assert_eq!(
            collapsed_sidebar_tooltip(false, Some(unread_only), zh),
            "显示侧栏 · 4 条未读"
        );
    }
}
