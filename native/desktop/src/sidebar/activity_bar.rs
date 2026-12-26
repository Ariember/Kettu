//! Upstream Activity bar sidebar layout (`appearance.sidebarStyle === 'activity'`):
//! `[52px icon rail | 1px hairline | collapsible explorer panel]`.
//!
//! Mirrors `src/shared/sidebar-style.ts`, `src/shared/sidebar-activity-layout.ts`,
//! `src/shared/sidebar-activity-signals.ts`, `features/sidebar/activity-bar.tsx`,
//! `features/sidebar/activity-panel.tsx`, and `features/sidebar/activity-sidebar.tsx`.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Div, DragMoveEvent, ElementId, Empty, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Role, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use super::{
    FolderStats, HoveredItem, Metrics, ProjectSortMode, SIDEBAR_PAGES, SidebarData, SidebarPopup,
    TOP_BAR_H, account_initials, icon_btn, menu_divider, overview_badge_count, page_icon,
    page_label, plan_ring, rows, show_top_nav_page,
};
use crate::{
    Page, Workbench,
    actions::Overlay,
    settings::SidebarPage,
    ui::{Theme, col, icon, row},
};

// ---------------------------------------------------------------------------
// Width & style constants (mirroring `src/shared/sidebar-style.ts`)
// ---------------------------------------------------------------------------

/// Width of the standalone Activity bar column when the explorer panel is collapsed (px).
pub(crate) const ACTIVITY_BAR_COLUMN_WIDTH: f32 = 52.0;
/// Width of the icon button rail inside the 52 px column (`8 + 36 + 8 = 52`).
pub(crate) const ACTIVITY_BAR_ICON_WIDTH: f32 = 36.0;
/// Horizontal chrome outside the Activity bar explorer panel: `8 + 36 + 8 + 1 + 8 + 8 = 69 px`.
pub(crate) const ACTIVITY_BAR_CHROME_WIDTH: f32 = 69.0;
/// Minimum panel content width in Activity bar mode (px).
pub(crate) const ACTIVITY_PANEL_MIN_WIDTH: f32 = 220.0;
/// Default total sidebar width in Activity bar mode so panel content matches Classic (~255 px).
pub(crate) const ACTIVITY_SIDEBAR_WIDTH_DEFAULT: f32 = 324.0;
/// Minimum total sidebar width in Activity bar mode (px).
pub(crate) const ACTIVITY_SIDEBAR_WIDTH_MIN: f32 =
    ACTIVITY_BAR_CHROME_WIDTH + ACTIVITY_PANEL_MIN_WIDTH;
/// Maximum total sidebar width in Activity bar mode (px).
pub(crate) const ACTIVITY_SIDEBAR_WIDTH_MAX: f32 = 480.0;

/// Classic sidebar width bounds matching `layout.rs`.
pub(crate) const CLASSIC_SIDEBAR_WIDTH_DEFAULT: f32 = 272.0;
pub(crate) const CLASSIC_SIDEBAR_WIDTH_MIN: f32 = 220.0;
pub(crate) const CLASSIC_SIDEBAR_WIDTH_MAX: f32 = 400.0;

/// Explorer section header height (px), mirroring `ACTIVITY_VIEW_HEADER_HEIGHT`.
pub(crate) const ACTIVITY_VIEW_HEADER_HEIGHT: f32 = 30.0;
/// Minimum visible body height when resizing an open explorer view (px).
pub(crate) const MIN_ACTIVITY_VIEW_BODY_HEIGHT: f32 = 48.0;
/// Minimum total height (header + body) of an open explorer view when resized (px).
pub(crate) const MIN_ACTIVITY_VIEW_HEIGHT: f32 =
    ACTIVITY_VIEW_HEADER_HEIGHT + MIN_ACTIVITY_VIEW_BODY_HEIGHT;
/// Maximum persisted height accepted for an explorer view (px).
pub(crate) const MAX_ACTIVITY_VIEW_HEIGHT: f32 = 2000.0;

/// Returns `(min, default, max)` sidebar widths for the active style.
pub(crate) const fn sidebar_width_bounds(activity_sidebar: bool) -> (f32, f32, f32) {
    if activity_sidebar {
        (
            ACTIVITY_SIDEBAR_WIDTH_MIN,
            ACTIVITY_SIDEBAR_WIDTH_DEFAULT,
            ACTIVITY_SIDEBAR_WIDTH_MAX,
        )
    } else {
        (
            CLASSIC_SIDEBAR_WIDTH_MIN,
            CLASSIC_SIDEBAR_WIDTH_DEFAULT,
            CLASSIC_SIDEBAR_WIDTH_MAX,
        )
    }
}

/// Clamps a sidebar width to the valid bounds for the given style.
pub(crate) fn clamp_sidebar_width(activity_sidebar: bool, width: f32) -> f32 {
    let (min_w, default_w, max_w) = sidebar_width_bounds(activity_sidebar);
    if !width.is_finite() || width <= 0.0 {
        return default_w;
    }
    width.round().clamp(min_w, max_w)
}

/// Left inset when the explorer panel is collapsed (wide collapsed or narrow without drawer).
/// Activity bar keeps its 52 px column pinned; Classic collapses to `gap`.
pub(crate) const fn collapsed_left_inset(activity_sidebar: bool, gap: f32) -> f32 {
    if activity_sidebar {
        ACTIVITY_BAR_COLUMN_WIDTH
    } else {
        gap
    }
}

/// Expanded sidebar width bounded by viewport space and style limits.
/// Used by `layout.rs` and `shell.rs`.
pub(crate) fn effective_expanded_sidebar_width(
    activity_sidebar: bool,
    saved_width: f32,
    viewport_w: f32,
    gap: f32,
    min_sheet: f32,
) -> f32 {
    let clamped = clamp_sidebar_width(activity_sidebar, saved_width);
    let max_fit = (viewport_w - gap - min_sheet).max(collapsed_left_inset(activity_sidebar, gap));
    clamped.min(max_fit).round()
}

/// Narrow drawer width respecting Activity bar's wider default (`min(324, viewport - 48)`).
pub(crate) fn drawer_width_for_style(
    activity_sidebar: bool,
    viewport_w: f32,
    saved_width: f32,
) -> f32 {
    if activity_sidebar {
        let cap = (viewport_w - 48.0).max(ACTIVITY_BAR_COLUMN_WIDTH);
        ACTIVITY_SIDEBAR_WIDTH_DEFAULT.min(cap).round()
    } else {
        crate::shell::narrow::drawer_width(viewport_w, saved_width)
    }
}

// ---------------------------------------------------------------------------
// Explorer view layout & sash math (`src/shared/sidebar-activity-layout.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ActivityViewId {
    Bots,
    Projects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityViewSizingMode {
    Collapsed,
    Fixed,
    Fit,
    Natural,
    Grow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActivityViewEntry {
    pub(crate) id: ActivityViewId,
    pub(crate) open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ActivityViewLayout {
    pub(crate) id: ActivityViewId,
    pub(crate) open: bool,
    pub(crate) mode: ActivityViewSizingMode,
    pub(crate) height: Option<f32>,
}

/// Resolves flex sizing mode and optional fixed pixel height for visible explorer views.
/// Mirrors `resolveActivityViewLayouts` in `src/shared/sidebar-activity-layout.ts`.
pub(crate) fn resolve_activity_view_layouts(
    views: &[ActivityViewEntry],
    bots_custom_height: Option<f32>,
) -> Vec<ActivityViewLayout> {
    let last_open_idx = views.iter().rposition(|v| v.open);
    let has_collapsed_after_last_open = last_open_idx.is_some_and(|idx| idx + 1 < views.len());

    views
        .iter()
        .enumerate()
        .map(|(index, view)| {
            if !view.open {
                return ActivityViewLayout {
                    id: view.id,
                    open: false,
                    mode: ActivityViewSizingMode::Collapsed,
                    height: None,
                };
            }
            if last_open_idx == Some(index) {
                return ActivityViewLayout {
                    id: view.id,
                    open: true,
                    mode: if has_collapsed_after_last_open {
                        ActivityViewSizingMode::Natural
                    } else {
                        ActivityViewSizingMode::Grow
                    },
                    height: None,
                };
            }
            let custom = match view.id {
                ActivityViewId::Bots => bots_custom_height,
                ActivityViewId::Projects => None,
            }
            .filter(|h| {
                h.is_finite() && *h >= MIN_ACTIVITY_VIEW_HEIGHT && *h <= MAX_ACTIVITY_VIEW_HEIGHT
            })
            .map(f32::round);

            if let Some(height) = custom {
                ActivityViewLayout {
                    id: view.id,
                    open: true,
                    mode: ActivityViewSizingMode::Fixed,
                    height: Some(height),
                }
            } else {
                ActivityViewLayout {
                    id: view.id,
                    open: true,
                    mode: ActivityViewSizingMode::Fit,
                    height: None,
                }
            }
        })
        .collect()
}

/// Clamps a dragged explorer view height so sibling open/folded views keep their minimum height.
pub(crate) fn clamp_activity_view_height(
    desired_height: f32,
    container_height: f32,
    other_open_views: usize,
    folded_views: usize,
) -> f32 {
    let reserved = folded_views as f32 * ACTIVITY_VIEW_HEADER_HEIGHT
        + other_open_views as f32 * MIN_ACTIVITY_VIEW_HEIGHT;
    let max_h = (container_height - reserved)
        .floor()
        .clamp(MIN_ACTIVITY_VIEW_HEIGHT, MAX_ACTIVITY_VIEW_HEIGHT);
    desired_height
        .round()
        .clamp(MIN_ACTIVITY_VIEW_HEIGHT, max_h)
}

/// Computes the updated upper (Bots) height during a vertical sash drag between Bots & Projects.
pub(crate) fn compute_bots_sash_height(
    start_bots_height: f32,
    container_height: f32,
    delta_y: f32,
) -> f32 {
    let base = if start_bots_height.is_finite() && start_bots_height >= MIN_ACTIVITY_VIEW_HEIGHT {
        start_bots_height
    } else {
        MIN_ACTIVITY_VIEW_HEIGHT
    };
    clamp_activity_view_height(base + delta_y, container_height, 1, 0)
}

/// Reorders `full_order` when dragging a visible page from `from_index` to `to_index` within
/// `visible_pages`, preserving the relative slots of hidden and unavailable pages.
/// Mirrors `reorderVisibleSidebarPages` in `src/shared/sidebar-activity-layout.ts`.
pub(crate) fn reorder_visible_sidebar_pages(
    full_order: [SidebarPage; 6],
    visible_pages: &[SidebarPage],
    from_index: usize,
    to_index: usize,
) -> Option<[SidebarPage; 6]> {
    if from_index == to_index
        || from_index >= visible_pages.len()
        || to_index >= visible_pages.len()
    {
        return None;
    }
    let moving = visible_pages[from_index];
    let target = visible_pages[to_index];
    if moving == target {
        return None;
    }
    let mut vec = full_order.to_vec();
    let from_full = vec.iter().position(|&p| p == moving)?;
    vec.remove(from_full);
    let to_full = vec.iter().position(|&p| p == target)?;
    let insert_at = if from_index < to_index {
        to_full + 1
    } else {
        to_full
    };
    vec.insert(insert_at, moving);
    vec.try_into().ok()
}

// ---------------------------------------------------------------------------
// Signal badges & Sessions button state (`src/shared/sidebar-activity-signals.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityBadgeTone {
    Blue,
    Fox,
    Green,
    Danger,
    Quiet,
    Ring,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActivityBarBadge {
    Count { label: String, blue: bool },
    Dot { tone: ActivityBadgeTone },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RankedActivitySignal {
    pub(crate) priority: u8,
    pub(crate) badge: ActivityBarBadge,
    pub(crate) waiting_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoutineActivitySignal {
    Waiting(usize),
    Failed,
    Running,
    Unread,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActivityPageSignalsInput {
    pub(crate) overview_waiting: usize,
    pub(crate) routine_signal: Option<RoutineActivitySignal>,
    pub(crate) routine_running_count: usize,
    pub(crate) marketplace_attention: usize,
    pub(crate) marketplace_updates: usize,
    pub(crate) remote_live_count: usize,
    pub(crate) remote_paused_count: usize,
    pub(crate) remote_agent_count: usize,
}

/// Aggregates blocking attention items vs routine updates from live Marketplace overview & OAuth
/// state, mirroring `src/shared/marketplace-updates.ts`.
pub(crate) fn aggregate_marketplace_signals(
    overview: Option<&crate::market_live::MarketOverview>,
    oauth_states: &HashMap<String, crate::market_live::LiveMcpOAuthState>,
    now_ms: u64,
) -> (usize, usize) {
    let mut attention = 0usize;
    let mut updates = 0usize;
    let mut attention_servers: HashSet<&str> = HashSet::new();

    if let Some(overview) = overview {
        for plugin in &overview.plugins.installed {
            let needs_attention = plugin.has_held_update
                || plugin.has_update_error
                || plugin.state == "error"
                || plugin.script_state.as_deref() == Some("error")
                || (plugin.enabled && plugin.missing_settings_count > 0);
            if needs_attention {
                attention = attention.saturating_add(1);
            } else if plugin.has_update {
                updates = updates.saturating_add(1);
            }
        }
        for server in &overview.mcp.servers {
            let needs_attention = server.pending_tool_changes > 0
                || server.run_state == "error"
                || server.check_state.as_deref() == Some("error")
                || matches!(
                    server.connection_state.as_deref(),
                    Some("auth-required" | "needs-auth" | "error")
                );
            if needs_attention {
                attention = attention.saturating_add(1);
                attention_servers.insert(server.server_id.as_str());
            }
        }
    }

    for (server_id, oauth) in oauth_states {
        if !attention_servers.contains(server_id.as_str()) && oauth.is_active_waiting(now_ms) {
            attention = attention.saturating_add(1);
        }
    }

    (attention, updates)
}

/// Aggregates Remote Desktop live, paused/ready, and agent-control counts from the local sharing
/// snapshot (`self.live_sharing.snapshot`).
pub(crate) fn aggregate_remote_desktop_signals(
    sharing: Option<&crate::sharing_live::Snapshot>,
) -> (usize, usize, usize) {
    let Some(snap) = sharing else {
        return (0, 0, 0);
    };
    let live_count =
        if snap.state == crate::sharing_live::SharingPhase::Sharing || snap.viewer_count > 0 {
            snap.viewer_count.max(1)
        } else {
            0
        };
    let paused_count = if live_count == 0
        && (snap.enabled
            || snap.listening
            || snap.state == crate::sharing_live::SharingPhase::Ready)
    {
        1
    } else {
        0
    };
    let agent_count = if live_count > 0
        && snap.mode == Some(crate::sharing_live::SharingMode::Control)
        && snap
            .controller
            .as_deref()
            .is_some_and(|c| c.to_ascii_lowercase().contains("agent"))
    {
        1
    } else {
        0
    };
    (live_count, paused_count, agent_count)
}

/// Formats an Activity bar badge pill count: digits `1..=9`, then `9+` over 9.
pub(crate) fn format_activity_badge_count(count: usize) -> String {
    if count == 0 {
        String::new()
    } else if count > 9 {
        "9+".to_owned()
    } else {
        count.to_string()
    }
}

/// Resolves the strongest single ranked signal for one Activity bar page button.
pub(crate) fn resolve_activity_page_signal(
    page: SidebarPage,
    input: &ActivityPageSignalsInput,
) -> Option<RankedActivitySignal> {
    match page {
        SidebarPage::Overview if input.overview_waiting > 0 => Some(RankedActivitySignal {
            priority: 50,
            waiting_count: input.overview_waiting,
            badge: ActivityBarBadge::Count {
                label: format_activity_badge_count(input.overview_waiting),
                blue: false,
            },
        }),
        SidebarPage::Routines => match input.routine_signal {
            Some(RoutineActivitySignal::Waiting(count)) if count > 0 => {
                Some(RankedActivitySignal {
                    priority: 50,
                    waiting_count: count,
                    badge: ActivityBarBadge::Count {
                        label: format_activity_badge_count(count),
                        blue: false,
                    },
                })
            }
            Some(RoutineActivitySignal::Failed) => Some(RankedActivitySignal {
                priority: 40,
                waiting_count: 0,
                badge: ActivityBarBadge::Dot {
                    tone: ActivityBadgeTone::Danger,
                },
            }),
            Some(RoutineActivitySignal::Unread) => Some(RankedActivitySignal {
                priority: 10,
                waiting_count: 0,
                badge: ActivityBarBadge::Dot {
                    tone: ActivityBadgeTone::Quiet,
                },
            }),
            Some(RoutineActivitySignal::Running)
            | Some(RoutineActivitySignal::Waiting(_))
            | None => None,
        },
        SidebarPage::Marketplace => {
            if input.marketplace_attention > 0 {
                Some(RankedActivitySignal {
                    priority: 50,
                    waiting_count: input.marketplace_attention,
                    badge: ActivityBarBadge::Count {
                        label: format_activity_badge_count(input.marketplace_attention),
                        blue: false,
                    },
                })
            } else if input.marketplace_updates > 0 {
                Some(RankedActivitySignal {
                    priority: 20,
                    waiting_count: 0,
                    badge: ActivityBarBadge::Dot {
                        tone: ActivityBadgeTone::Blue,
                    },
                })
            } else {
                None
            }
        }
        SidebarPage::RemoteDesktop => {
            if input.remote_live_count > 0 {
                Some(RankedActivitySignal {
                    priority: 25,
                    waiting_count: 0,
                    badge: ActivityBarBadge::Dot {
                        tone: ActivityBadgeTone::Green,
                    },
                })
            } else if input.remote_paused_count > 0 {
                Some(RankedActivitySignal {
                    priority: 22,
                    waiting_count: 0,
                    badge: ActivityBarBadge::Dot {
                        tone: ActivityBadgeTone::Ring,
                    },
                })
            } else {
                None
            }
        }
        // Usage never renders a corner badge; its figure is shown in the hover tooltip instead.
        SidebarPage::Overview | SidebarPage::Artifacts | SidebarPage::Usage => None,
    }
}

/// Aggregates signals across all hidden pages for the Activity bar's "More" button.
pub(crate) fn resolve_hidden_pages_badge(
    hidden_pages: &[SidebarPage],
    input: &ActivityPageSignalsInput,
) -> Option<ActivityBarBadge> {
    let mut total_waiting = 0usize;
    let mut best: Option<RankedActivitySignal> = None;
    for &page in hidden_pages {
        let Some(ranked) = resolve_activity_page_signal(page, input) else {
            continue;
        };
        total_waiting = total_waiting.saturating_add(ranked.waiting_count);
        if best
            .as_ref()
            .is_none_or(|current| ranked.priority > current.priority)
        {
            best = Some(ranked);
        }
    }
    if total_waiting > 0 {
        return Some(ActivityBarBadge::Count {
            label: format_activity_badge_count(total_waiting),
            blue: false,
        });
    }
    best.map(|ranked| ranked.badge)
}

pub(crate) fn resolve_new_session_badge(has_draft: bool) -> Option<ActivityBarBadge> {
    has_draft.then_some(ActivityBarBadge::Dot {
        tone: ActivityBadgeTone::Quiet,
    })
}

pub(crate) fn resolve_settings_badge(has_attention: bool) -> Option<ActivityBarBadge> {
    has_attention.then_some(ActivityBarBadge::Dot {
        tone: ActivityBadgeTone::Blue,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LastViewedTarget {
    Session { key: Option<String>, index: usize },
    Bot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActivitySessionsSignal {
    pub(crate) waiting_count: usize,
    pub(crate) has_error: bool,
    pub(crate) has_unread: bool,
}

/// Whether the main area currently shows a real session or Bot view so the Activity bar
/// Sessions button should light up.
pub(crate) fn is_activity_sessions_main_view(
    page: Page,
    active_is_empty_chat: bool,
    settings_overlay_open: bool,
) -> bool {
    if settings_overlay_open || page == Page::Settings {
        return false;
    }
    match page {
        Page::Chat => !active_is_empty_chat,
        Page::Bots => true,
        _ => false,
    }
}

/// Collapsed-only signal dot for the Activity bar Sessions button: waiting > error > unread.
pub(crate) fn resolve_sessions_button_badge(
    signal: ActivitySessionsSignal,
    panel_collapsed: bool,
) -> Option<ActivityBarBadge> {
    if !panel_collapsed {
        return None;
    }
    if signal.waiting_count > 0 {
        Some(ActivityBarBadge::Dot {
            tone: ActivityBadgeTone::Fox,
        })
    } else if signal.has_error {
        Some(ActivityBarBadge::Dot {
            tone: ActivityBadgeTone::Danger,
        })
    } else if signal.has_unread {
        Some(ActivityBarBadge::Dot {
            tone: ActivityBadgeTone::Blue,
        })
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionsClickAction {
    OpenTarget {
        target: LastViewedTarget,
        open_panel: bool,
    },
    TogglePanel {
        open_panel: bool,
    },
    OpenPanelOnly,
    Noop,
}

/// Resolves the 4-state click action for the Activity bar Sessions button.
pub(crate) fn resolve_sessions_click_action(
    main_is_session: bool,
    panel_collapsed: bool,
    last_target: Option<LastViewedTarget>,
) -> SessionsClickAction {
    if main_is_session {
        return SessionsClickAction::TogglePanel {
            open_panel: panel_collapsed,
        };
    }
    if let Some(target) = last_target {
        return SessionsClickAction::OpenTarget {
            target,
            open_panel: panel_collapsed,
        };
    }
    if panel_collapsed {
        SessionsClickAction::OpenPanelOnly
    } else {
        SessionsClickAction::Noop
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionsTooltipState {
    Waiting(usize),
    BackTo(String),
    HideList,
    ShowList,
    LabelOnly,
}

pub(crate) fn resolve_sessions_tooltip_state(
    is_lit: bool,
    panel_collapsed: bool,
    waiting_count: usize,
    last_title: Option<String>,
) -> SessionsTooltipState {
    if panel_collapsed && waiting_count > 0 {
        return SessionsTooltipState::Waiting(waiting_count);
    }
    if !is_lit {
        if let Some(title) = last_title {
            return SessionsTooltipState::BackTo(title);
        }
        return if panel_collapsed {
            SessionsTooltipState::ShowList
        } else {
            SessionsTooltipState::LabelOnly
        };
    }
    if panel_collapsed {
        SessionsTooltipState::ShowList
    } else {
        SessionsTooltipState::HideList
    }
}

// ---------------------------------------------------------------------------
// Drag payloads
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ActivityBarMenuTarget {
    General,
    BuiltinPage(SidebarPage),
    PluginPage(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActivityPageDrag(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActivityPluginPageDrag(usize);

#[derive(Clone, Copy, Debug)]
struct ActivityViewSash;

/// Resolves the corner badge for the Activity bar's "More" button across hidden built-in pages
/// and hidden plugin pages. Waiting/attention counts sum into one orange pill; otherwise the
/// highest-priority signal wins (plugin blue badges sit at quiet priority `10`).
pub(crate) fn resolve_hidden_pages_badge_with_plugins(
    hidden_pages: &[SidebarPage],
    hidden_plugin_badges: &[crate::sidebar::plugins::PluginBadge],
    input: &ActivityPageSignalsInput,
) -> Option<ActivityBarBadge> {
    if let Some(builtin) = resolve_hidden_pages_badge(hidden_pages, input) {
        return Some(builtin);
    }
    hidden_plugin_badges
        .first()
        .copied()
        .map(super::plugins::plugin_activity_badge)
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

fn sidebar_page_to_page(page: SidebarPage) -> Page {
    SIDEBAR_PAGES[page.index()]
}

fn page_setting_row_id(page: Option<SidebarPage>) -> &'static str {
    match page {
        Some(SidebarPage::Overview) => "appearance-sidebar-overview",
        Some(SidebarPage::Artifacts) => "appearance-sidebar-artifacts",
        Some(SidebarPage::Routines) => "appearance-sidebar-routines",
        Some(SidebarPage::Marketplace) => "appearance-sidebar-marketplace",
        Some(SidebarPage::Usage) => "appearance-sidebar-usage",
        Some(SidebarPage::RemoteDesktop) => "appearance-sidebar-remoteDesktop",
        None => "appearance-sidebar-pins",
    }
}

fn render_corner_badge(badge: &ActivityBarBadge, t: Theme) -> AnyElement {
    match badge {
        ActivityBarBadge::Count { label, blue } => {
            let bg = if *blue {
                t.c("shell-accent")
            } else {
                t.c("attention-dot")
            };
            row()
                .absolute()
                .top(px(2.))
                .right(px(1.))
                .min_w(px(15.))
                .h(px(15.))
                .px(px(4.))
                .rounded_full()
                .bg(bg)
                .border_2()
                .border_color(t.c("bg-sidebar"))
                .justify_center()
                .text_size(px(9.5))
                .line_height(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("on-fill"))
                .child(label.clone())
                .into_any_element()
        }
        ActivityBarBadge::Dot { tone } => {
            let (bg, inner_ring) = match tone {
                ActivityBadgeTone::Blue => (t.c("shell-accent"), false),
                ActivityBadgeTone::Fox => (t.c("attention-dot"), false),
                ActivityBadgeTone::Green => (t.c("success"), false),
                ActivityBadgeTone::Danger => (t.c("danger"), false),
                ActivityBadgeTone::Quiet => (t.c("shell-muted"), false),
                ActivityBadgeTone::Ring => (t.c("bg-sidebar"), true),
            };
            row()
                .absolute()
                .top(px(5.))
                .right(px(5.))
                .size(px(11.))
                .rounded_full()
                .bg(t.c("bg-sidebar"))
                .justify_center()
                .child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .bg(bg)
                        .when(inner_ring, |d| d.border_2().border_color(t.c("success"))),
                )
                .into_any_element()
        }
    }
}

fn activity_bar_btn(
    id: impl Into<ElementId>,
    aria_label: SharedString,
    tooltip: SharedString,
    active: bool,
    t: Theme,
) -> Stateful<Div> {
    let hover_bg = t.c("shell-hover");
    let focus_bg = t.c("control-on-tint");
    let fg = if active {
        t.c("shell-ink")
    } else {
        t.c("shell-muted")
    };
    row()
        .id(id)
        .relative()
        .role(Role::Button)
        .aria_label(aria_label)
        .size(px(ACTIVITY_BAR_ICON_WIDTH))
        .rounded(px(10.))
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.bg(focus_bg))
        .text_color(fg)
        .when(active, |el| el.bg(t.c("shell-select")))
        .hover(move |s| s.bg(hover_bg).text_color(t.c("shell-ink")))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

// ---------------------------------------------------------------------------
// Workbench integration
// ---------------------------------------------------------------------------

impl Workbench {
    /// Synchronizes `self.layout.sidebar` when `self.settings.activity_sidebar` flips between
    /// Classic (`272 px`, `220..=400`) and Activity bar (`324 px`, `289..=480`), remembering
    /// the user's preferred width for each style independently.
    pub(crate) fn sync_sidebar_style_width(&mut self) {
        let activity = self.settings.activity_sidebar;
        let prev = self.sidebar.last_activity_sidebar.replace(activity);
        if prev != activity {
            if prev {
                self.sidebar.activity_sidebar_width =
                    clamp_sidebar_width(true, self.layout.sidebar);
                self.layout.sidebar =
                    clamp_sidebar_width(false, self.sidebar.classic_sidebar_width);
            } else {
                self.sidebar.classic_sidebar_width =
                    clamp_sidebar_width(false, self.layout.sidebar);
                self.layout.sidebar =
                    clamp_sidebar_width(true, self.sidebar.activity_sidebar_width);
            }
        }
    }

    /// Records the current sidebar width into the active style slot after a divider drag.
    pub(crate) fn remember_sidebar_width(&mut self, width: f32) {
        let clamped = clamp_sidebar_width(self.settings.activity_sidebar, width);
        if self.settings.activity_sidebar {
            self.sidebar.activity_sidebar_width = clamped;
        } else {
            self.sidebar.classic_sidebar_width = clamped;
        }
        self.layout.sidebar = clamped;
    }

    pub(super) fn record_activity_viewed_target(&self, active_real_chat_idx: Option<usize>) {
        if let Some(idx) = active_real_chat_idx {
            let key = self
                .sessions
                .get(idx)
                .and_then(|s| s.live.session_key().map(str::to_owned));
            *self.sidebar.last_viewed_target.borrow_mut() =
                Some(LastViewedTarget::Session { key, index: idx });
        } else if self.page == Page::Bots {
            *self.sidebar.last_viewed_target.borrow_mut() = Some(LastViewedTarget::Bot);
        }
    }

    fn resolve_valid_last_viewed(&self) -> Option<(LastViewedTarget, String)> {
        let stored = self.sidebar.last_viewed_target.borrow().clone()?;
        match stored {
            LastViewedTarget::Bot => {
                if self.page_available(Page::Bots) {
                    Some((
                        LastViewedTarget::Bot,
                        self.theme.tr("Bots", "Bot").to_owned(),
                    ))
                } else {
                    None
                }
            }
            LastViewedTarget::Session { key, index } => {
                let resolved_idx = key
                    .as_deref()
                    .and_then(|k| {
                        self.sessions
                            .iter()
                            .position(|s| s.live.session_key() == Some(k))
                    })
                    .or_else(|| (index < self.sessions.len()).then_some(index))?;
                let sess = self.sessions.get(resolved_idx)?;
                if !sess.session_available() || sess.is_draft() || sess.archived {
                    return None;
                }
                let title = if sess.title.trim().is_empty() {
                    self.theme.tr("Untitled session", "未命名会话").to_owned()
                } else {
                    sess.title.clone()
                };
                Some((
                    LastViewedTarget::Session {
                        key: sess.live.session_key().map(str::to_owned),
                        index: resolved_idx,
                    },
                    title,
                ))
            }
        }
    }

    fn collect_activity_page_signals(&self, overview_waiting: usize) -> ActivityPageSignalsInput {
        let mut routine_waiting = 0usize;
        let mut routine_failed = false;
        let mut routine_running = 0usize;
        let mut routine_unread = false;
        for routine in &self.live_routines.routines {
            if routine.unseen.failed > 0 {
                routine_failed = true;
            }
            if routine.unseen.ended > 0 {
                routine_unread = true;
            }
            if let Some(run) = routine.active_run.as_ref() {
                if run.status == "waiting" {
                    routine_waiting = routine_waiting.saturating_add(1);
                } else if run.status == "running" {
                    routine_running = routine_running.saturating_add(1);
                }
            }
        }
        let routine_signal = if routine_waiting > 0 {
            Some(RoutineActivitySignal::Waiting(routine_waiting))
        } else if routine_failed {
            Some(RoutineActivitySignal::Failed)
        } else if routine_running > 0 {
            Some(RoutineActivitySignal::Running)
        } else if routine_unread {
            Some(RoutineActivitySignal::Unread)
        } else {
            None
        };
        let (marketplace_attention, marketplace_updates) = aggregate_marketplace_signals(
            self.live_market.overview.as_ref(),
            &self.live_market.mcp_oauth_states,
            crate::market_live::now_unix_ms(),
        );
        let (remote_live_count, remote_paused_count, remote_agent_count) =
            aggregate_remote_desktop_signals(self.live_sharing.snapshot.as_ref());
        ActivityPageSignalsInput {
            overview_waiting,
            routine_signal,
            routine_running_count: routine_running,
            marketplace_attention,
            marketplace_updates,
            remote_live_count,
            remote_paused_count,
            remote_agent_count,
        }
    }

    fn collect_activity_sessions_signal(&self, total_stats: FolderStats) -> ActivitySessionsSignal {
        let mut waiting = total_stats.waiting;
        let mut has_error = false;
        let mut has_unread = total_stats.unread > 0;
        if self.live.is_some() {
            for bot in self.live_bots.sorted_bots() {
                waiting = waiting.saturating_add(bot.needs_you_count);
                if bot.unread {
                    has_unread = true;
                }
                if bot.status == "error" || bot.status == "failed" {
                    has_error = true;
                }
            }
            for task in self.live_tasks.sidebar_tasks() {
                if task.error {
                    has_error = true;
                }
            }
        }
        ActivitySessionsSignal {
            waiting_count: waiting,
            has_error,
            has_unread,
        }
    }

    fn activity_available_pages(&self) -> Vec<SidebarPage> {
        let remote_workspace = self.is_remote_workspace();
        let live = self.live.is_some();
        self.settings
            .sidebar_order
            .into_iter()
            .filter(|&sp| {
                let page = sidebar_page_to_page(sp);
                show_top_nav_page(page, true, live, self.demo, remote_workspace, self.page)
            })
            .collect()
    }

    fn activity_visible_and_hidden_pages(&self) -> (Vec<SidebarPage>, Vec<SidebarPage>) {
        let mut visible = Vec::new();
        let mut hidden = Vec::new();
        for sp in self.activity_available_pages() {
            if self.settings.sidebar_pages[sp.index()] {
                visible.push(sp);
            } else {
                hidden.push(sp);
            }
        }
        (visible, hidden)
    }

    fn page_signal_detail(
        &self,
        page: SidebarPage,
        signals: &ActivityPageSignalsInput,
        demo_signed_in: bool,
    ) -> Option<String> {
        let t = self.theme;
        match page {
            SidebarPage::Overview if signals.overview_waiting > 0 => {
                let c = signals.overview_waiting;
                Some(if t.zh {
                    format!("{c} 件等你处理")
                } else {
                    format!("{c} waiting for you")
                })
            }
            SidebarPage::Routines => match signals.routine_signal {
                Some(RoutineActivitySignal::Waiting(c)) if c > 0 => Some(if t.zh {
                    format!("{c} 个待批准")
                } else {
                    format!("{c} waiting")
                }),
                Some(RoutineActivitySignal::Failed) => {
                    Some(t.tr("Run failed", "运行失败").to_owned())
                }
                Some(RoutineActivitySignal::Running) => {
                    let c = signals.routine_running_count.max(1);
                    Some(if t.zh {
                        format!("{c} 个在跑")
                    } else {
                        format!("{c} running")
                    })
                }
                Some(RoutineActivitySignal::Unread) => {
                    Some(t.tr("New run result", "有新结果").to_owned())
                }
                _ => None,
            },
            SidebarPage::Marketplace => {
                if signals.marketplace_attention > 0 {
                    let c = signals.marketplace_attention;
                    Some(if t.zh {
                        format!("{c} 项需要处理")
                    } else if c == 1 {
                        "1 needs attention".to_owned()
                    } else {
                        format!("{c} need attention")
                    })
                } else if signals.marketplace_updates > 0 {
                    let c = signals.marketplace_updates;
                    Some(if t.zh {
                        format!("{c} 个更新")
                    } else if c == 1 {
                        "1 update".to_owned()
                    } else {
                        format!("{c} updates")
                    })
                } else {
                    None
                }
            }
            SidebarPage::RemoteDesktop => {
                if signals.remote_agent_count > 0 {
                    Some(t.tr("Agent in control", "智能体操控中").to_owned())
                } else if signals.remote_live_count > 0 {
                    let total = signals
                        .remote_live_count
                        .saturating_add(signals.remote_paused_count);
                    Some(if t.zh {
                        format!("{total} 个连接")
                    } else if total == 1 {
                        "1 connection".to_owned()
                    } else {
                        format!("{total} connections")
                    })
                } else if signals.remote_paused_count > 0 {
                    let c = signals.remote_paused_count;
                    Some(if t.zh {
                        format!("{c} 个后台保活")
                    } else {
                        format!("{c} paused")
                    })
                } else {
                    None
                }
            }
            SidebarPage::Usage => {
                let value = self
                    .today_label()
                    .or_else(|| demo_signed_in.then(|| self.demo_today_label()))?;
                Some(if t.zh {
                    format!("今天 {value}")
                } else {
                    format!("Today {value}")
                })
            }
            _ => None,
        }
    }

    fn drag_activity_sash(
        &mut self,
        event: &DragMoveEvent<ActivityViewSash>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_y, start_h)) = self.sidebar.activity_sash_grab else {
            return;
        };
        let container_h = self.sidebar.activity_panel_height.get().max(240.0);
        let delta_y = event.event.position.y.as_f32() - start_y;
        let next = compute_bots_sash_height(start_h, container_h, delta_y);
        if self.sidebar.activity_bots_height != Some(next) {
            self.sidebar.activity_bots_height = Some(next);
            cx.notify();
        }
    }

    /// Renders the standalone 52 px Activity bar column when the explorer panel is collapsed
    /// (wide collapsed or narrow without drawer).
    pub(crate) fn render_collapsed_activity_bar(
        &self,
        top_inset: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let m = Metrics::new(window.scale_factor());
        let remote_workspace = self.is_remote_workspace();
        let (real_indices, mut total_stats, approvals) = rows::visible_rows(&self.sessions);
        let live_tasks = if self.live.is_some() && !remote_workspace {
            self.live_tasks.sidebar_tasks()
        } else {
            Vec::new()
        };
        for task in &live_tasks {
            total_stats.record_task(task);
        }
        let covered_task_ids: HashSet<&str> = if self.live.is_some() && !remote_workspace {
            self.live_inbox
                .open_items(crate::inbox_live::now_millis())
                .into_iter()
                .filter_map(|item| item.task_id.as_deref())
                .collect()
        } else {
            HashSet::new()
        };
        let overview_waiting = overview_badge_count(
            self.live.is_some(),
            approvals,
            self.live_inbox.unread_open_count(),
            self.live_tasks
                .attention_task_count_excluding(&covered_task_ids),
        );
        let has_real = !real_indices.is_empty();
        let demo_signed_in = self.demo && has_real;
        let signed_in = demo_signed_in || (self.live.is_some() && self.live_account_signed_in());
        let active_is_empty_chat = self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_none_or(|s| !s.session_available() || s.is_draft());
        let active_real_chat_idx =
            (self.page == Page::Chat && !active_is_empty_chat).then_some(self.active);
        self.record_activity_viewed_target(active_real_chat_idx);

        let resolved_plan_ring = if remote_workspace {
            None
        } else {
            self.resolve_sidebar_plan_ring(demo_signed_in)
        };
        let current_plan_key = resolved_plan_ring
            .as_ref()
            .map(|r| r.card.card_key().to_owned());
        let plan_hover_card = resolved_plan_ring
            .as_ref()
            .and_then(|r| self.render_plan_ring_hover_card(r, cx));

        col()
            .id("activity-bar-collapsed-root")
            .w(px(ACTIVITY_BAR_COLUMN_WIDTH))
            .h_full()
            .pt(px(top_inset.max(0.0)))
            .bg(t.c("bg-sidebar"))
            .children(self.settings.theme_background("sidebar", t, 0.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-row"))
            .child(self.render_activity_bar_column(
                ActivityBarRenderParams {
                    active_is_empty_chat,
                    panel_collapsed: true,
                    total_stats,
                    overview_waiting,
                    signed_in,
                    demo_signed_in,
                    remote_workspace,
                    resolved_plan_ring: resolved_plan_ring.as_ref(),
                    m,
                },
                cx,
            ))
            .children(plan_hover_card)
            .children(self.render_active_popup(
                signed_in,
                demo_signed_in,
                current_plan_key.as_deref(),
                real_indices.len(),
                overview_waiting,
                cx,
            ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_activity_sidebar_body(
        &self,
        data: &SidebarData<'_>,
        total_stats: FolderStats,
        overview_waiting: usize,
        active_is_empty_chat: bool,
        archives: bool,
        signed_in: bool,
        demo_signed_in: bool,
        remote_workspace: bool,
        resolved_plan_ring: Option<&plan_ring::ResolvedPlanRing>,
        star_card: Option<Div>,
        m: Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let panel_collapsed = if self.layout.narrow {
            !self.layout.drawer
        } else {
            self.layout.collapsed && !self.sidebar.peek.visible()
        };

        row()
            .id("activity-sidebar-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            .child(self.render_activity_bar_column(
                ActivityBarRenderParams {
                    active_is_empty_chat,
                    panel_collapsed,
                    total_stats,
                    overview_waiting,
                    signed_in,
                    demo_signed_in,
                    remote_workspace,
                    resolved_plan_ring,
                    m,
                },
                cx,
            ))
            .child(
                div()
                    .w(px(1.0 / m.scale))
                    .h_full()
                    .mr(m.snap(8.0))
                    .bg(t.c("border-subtle"))
                    .flex_shrink_0(),
            )
            .child(self.render_activity_explorer_panel(
                data,
                archives,
                remote_workspace,
                star_card,
                m,
                window,
                cx,
            ))
    }

    fn render_activity_bar_column(
        &self,
        params: ActivityBarRenderParams<'_>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let signals = self.collect_activity_page_signals(params.overview_waiting);
        let (visible_pages, hidden_pages) = self.activity_visible_and_hidden_pages();
        let settings_open =
            self.page == Page::Settings || matches!(self.overlay, Some(Overlay::Settings));

        // 1. New session button
        let has_new_draft = self
            .sessions
            .iter()
            .any(|s| s.session_available() && s.is_draft() && !s.draft.trim().is_empty());
        let new_title = if has_new_draft {
            t.tr("Resume draft", "继续草稿")
        } else {
            t.tr("New session", "新建会话")
        };
        let new_shortcut = self.settings.shortcuts.label("newSession");
        let new_tip = SharedString::from(if new_shortcut.is_empty() {
            new_title.to_owned()
        } else {
            format!("{new_title}  {new_shortcut}")
        });
        let new_badge = resolve_new_session_badge(has_new_draft);
        let new_active = params.active_is_empty_chat && !settings_open;
        let new_btn = activity_bar_btn("ab-new-session", new_tip.clone(), new_tip, new_active, t)
            .child(icon(
                "PencilEdit02Icon",
                20.,
                if new_active {
                    t.c("shell-ink")
                } else {
                    t.c("shell-muted")
                },
            ))
            .when_some(new_badge.as_ref(), |el, badge| {
                el.child(render_corner_badge(badge, t))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.clear_active_plugin_sidebar_page();
                this.hide_archives();
                let project = this.default_draft_project();
                this.new_session(project, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar.popup = Some(SidebarPopup::ActivityBarMenu {
                        target: ActivityBarMenuTarget::General,
                        pos: ev.position,
                    });
                    cx.notify();
                }),
            );

        // 2. Fixed Sessions button
        let sessions_lit =
            is_activity_sessions_main_view(self.page, params.active_is_empty_chat, settings_open);
        let sessions_signal = self.collect_activity_sessions_signal(params.total_stats);
        let sessions_badge = resolve_sessions_button_badge(sessions_signal, params.panel_collapsed);
        let resolved_last = self.resolve_valid_last_viewed();
        let last_title = resolved_last.as_ref().map(|(_, title)| title.clone());
        let last_target = resolved_last.map(|(target, _)| target);
        let toggle_shortcut = self.settings.shortcuts.label("toggleSidebar");
        let sessions_label = t.tr("Sessions", "会话");
        let sessions_tip_state = resolve_sessions_tooltip_state(
            sessions_lit,
            params.panel_collapsed,
            sessions_signal.waiting_count,
            last_title,
        );
        let sessions_tip = SharedString::from(match sessions_tip_state {
            SessionsTooltipState::Waiting(count) => {
                if t.zh {
                    format!("{sessions_label} · 显示会话列表 · {count} 件等你处理")
                } else if count == 1 {
                    format!("{sessions_label} · Show session list · 1 needs you")
                } else {
                    format!("{sessions_label} · Show session list · {count} need you")
                }
            }
            SessionsTooltipState::BackTo(title) => {
                if t.zh {
                    format!("{sessions_label} · 回到 {title}")
                } else {
                    format!("{sessions_label} · Back to {title}")
                }
            }
            SessionsTooltipState::HideList => {
                let detail = t.tr("Hide session list", "收起会话列表");
                if toggle_shortcut.is_empty() {
                    format!("{sessions_label} · {detail}")
                } else {
                    format!("{sessions_label} · {detail}  {toggle_shortcut}")
                }
            }
            SessionsTooltipState::ShowList => {
                let detail = t.tr("Show session list", "显示会话列表");
                if toggle_shortcut.is_empty() {
                    format!("{sessions_label} · {detail}")
                } else {
                    format!("{sessions_label} · {detail}  {toggle_shortcut}")
                }
            }
            SessionsTooltipState::LabelOnly => sessions_label.to_owned(),
        });
        let panel_collapsed_for_click = params.panel_collapsed;
        let sessions_btn = activity_bar_btn(
            "ab-sessions",
            sessions_tip.clone(),
            sessions_tip,
            sessions_lit,
            t,
        )
        .child(icon(
            "MessageMultiple01Icon",
            20.,
            if sessions_lit {
                t.c("shell-ink")
            } else {
                t.c("shell-muted")
            },
        ))
        .when_some(sessions_badge.as_ref(), |el, badge| {
            el.child(render_corner_badge(badge, t))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.close_sidebar_popups(cx);
            let action = resolve_sessions_click_action(
                sessions_lit,
                panel_collapsed_for_click,
                last_target.clone(),
            );
            match action {
                SessionsClickAction::TogglePanel { open_panel } => {
                    let currently_collapsed = if this.layout.narrow {
                        !this.layout.drawer
                    } else {
                        this.layout.collapsed
                    };
                    if open_panel == currently_collapsed {
                        this.toggle_sidebar_with_pointer(true, cx);
                    }
                }
                SessionsClickAction::OpenTarget { target, open_panel } => {
                    this.clear_active_plugin_sidebar_page();
                    match target {
                        LastViewedTarget::Bot => {
                            this.navigate(Page::Bots, window, cx);
                        }
                        LastViewedTarget::Session { index, .. } => {
                            this.open_session(index, window, cx);
                        }
                    }
                    if open_panel {
                        this.toggle_sidebar_with_pointer(true, cx);
                    }
                }
                SessionsClickAction::OpenPanelOnly => {
                    this.toggle_sidebar_with_pointer(true, cx);
                }
                SessionsClickAction::Noop => {}
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.sidebar.popup = Some(SidebarPopup::ActivityBarMenu {
                    target: ActivityBarMenuTarget::General,
                    pos: ev.position,
                });
                cx.notify();
            }),
        );

        // 3. Customizable draggable built-in & plugin pages list (interleaved by `entry.position`)
        let all_plugin_pages = self.ordered_sidebar_plugin_pages();
        let mut visible_plugin_pages = Vec::new();
        let mut hidden_plugin_pages = Vec::new();
        for entry in all_plugin_pages {
            if self.sidebar.plugins.is_entry_hidden(entry) {
                hidden_plugin_pages.push(entry);
            } else {
                visible_plugin_pages.push(entry);
            }
        }

        let mut page_buttons = Vec::with_capacity(visible_pages.len() + visible_plugin_pages.len());
        let visible_for_drop = visible_pages.clone();
        let can_drag_pages = visible_pages.len() > 1;
        let visible_plugin_keys: Vec<String> = visible_plugin_pages
            .iter()
            .map(|entry| entry.key.clone())
            .collect();
        let can_drag_plugins = visible_plugin_pages.len() > 1;
        let mut builtin_vis_idx = 0usize;
        let mut plugin_vis_idx = 0usize;

        for item in
            super::plugins::merge_sidebar_pages_with_plugins(&visible_pages, &visible_plugin_pages)
        {
            match item {
                super::plugins::MergedSidebarPage::Builtin(sp) => {
                    let vis_idx = builtin_vis_idx;
                    builtin_vis_idx += 1;
                    let nav_page = sidebar_page_to_page(sp);
                    let label = page_label(nav_page, t);
                    let detail = self.page_signal_detail(sp, &signals, params.demo_signed_in);
                    let tip = SharedString::from(match detail {
                        Some(d) => format!("{label} · {d}"),
                        None => label.to_owned(),
                    });
                    let is_current = !settings_open
                        && self.page == nav_page
                        && self.sidebar.plugins.active_page_key.is_none();
                    let ranked = resolve_activity_page_signal(sp, &signals);
                    let accent = t.c("shell-accent");
                    let vis_snapshot = visible_for_drop.clone();

                    let btn =
                        activity_bar_btn(("ab-page", sp.index()), tip.clone(), tip, is_current, t)
                            .child(icon(
                                page_icon(nav_page),
                                20.,
                                if is_current {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                },
                            ))
                            .when_some(ranked.as_ref(), |el, sig| {
                                el.child(render_corner_badge(&sig.badge, t))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_sidebar_popups(cx);
                                this.clear_active_plugin_sidebar_page();
                                this.hide_archives();
                                this.navigate(nav_page, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.sidebar.popup = Some(SidebarPopup::ActivityBarMenu {
                                        target: ActivityBarMenuTarget::BuiltinPage(sp),
                                        pos: ev.position,
                                    });
                                    cx.notify();
                                }),
                            )
                            .when(can_drag_pages, |el| {
                                el.on_drag(ActivityPageDrag(vis_idx), |_, _, _, cx| {
                                    cx.new(|_| Empty)
                                })
                                .drag_over::<ActivityPageDrag>(move |style, source, _, _| {
                                    if source.0 == vis_idx {
                                        style
                                    } else if source.0 > vis_idx {
                                        style.border_t(px(2.)).border_color(accent)
                                    } else {
                                        style.border_b(px(2.)).border_color(accent)
                                    }
                                })
                                .on_drop(cx.listener(
                                    move |this, source: &ActivityPageDrag, _, cx| {
                                        if let Some(next) = reorder_visible_sidebar_pages(
                                            this.settings.sidebar_order,
                                            &vis_snapshot,
                                            source.0,
                                            vis_idx,
                                        ) {
                                            this.settings.sidebar_order = next;
                                            this.sync_live_settings(cx);
                                            cx.notify();
                                        }
                                    },
                                ))
                            });
                    page_buttons.push(btn);
                }
                super::plugins::MergedSidebarPage::Plugin(entry) => {
                    let vis_idx = plugin_vis_idx;
                    plugin_vis_idx += 1;
                    let is_current = self.is_plugin_sidebar_page_active(&entry.key);
                    let badge = self.sidebar.plugins.badge_for(&entry.plugin_id, &entry.id);
                    let corner_badge = badge.map(super::plugins::plugin_activity_badge);
                    let detail = badge.map(|b| b.detail_text(t)).or_else(|| {
                        entry
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|d| !d.is_empty())
                            .map(str::to_owned)
                    });
                    let tip = SharedString::from(match detail {
                        Some(d) => format!("{} · {d}", entry.title),
                        None => entry.title.clone(),
                    });
                    let accent = t.c("shell-accent");
                    let key_click = entry.key.clone();
                    let key_ctx = entry.key.clone();
                    let entry_click = entry.clone();
                    let vis_keys_drop = visible_plugin_keys.clone();

                    let btn = activity_bar_btn(
                        SharedString::from(format!("ab-plugin-page:{}", entry.key)),
                        tip.clone(),
                        tip,
                        is_current,
                        t,
                    )
                    .child(icon(
                        super::plugins::plugin_icon_glyph(entry.icon.as_deref()),
                        20.,
                        if is_current {
                            t.c("shell-ink")
                        } else {
                            t.c("shell-muted")
                        },
                    ))
                    .when_some(corner_badge.as_ref(), |el, b| {
                        el.child(render_corner_badge(b, t))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_sidebar_popups(cx);
                        this.hide_archives();
                        this.sidebar.plugins.active_page_key = Some(key_click.clone());
                        this.invoke_plugin_slot(
                            entry_click.clone(),
                            serde_json::Value::Null,
                            window,
                            cx,
                        );
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.sidebar.popup = Some(SidebarPopup::ActivityBarMenu {
                                target: ActivityBarMenuTarget::PluginPage(key_ctx.clone()),
                                pos: ev.position,
                            });
                            cx.notify();
                        }),
                    )
                    .when(can_drag_plugins, |el| {
                        el.on_drag(ActivityPluginPageDrag(vis_idx), |_, _, _, cx| {
                            cx.new(|_| Empty)
                        })
                        .drag_over::<ActivityPluginPageDrag>(move |style, source, _, _| {
                            if source.0 == vis_idx {
                                style
                            } else if source.0 > vis_idx {
                                style.border_t(px(2.)).border_color(accent)
                            } else {
                                style.border_b(px(2.)).border_color(accent)
                            }
                        })
                        .on_drop(cx.listener(
                            move |this, source: &ActivityPluginPageDrag, _, cx| {
                                if this.sidebar.plugins.reorder_visible_pages(
                                    &vis_keys_drop,
                                    source.0,
                                    vis_idx,
                                ) {
                                    this.sync_live_settings(cx);
                                    cx.notify();
                                }
                            },
                        ))
                    });
                    page_buttons.push(btn);
                }
            }
        }

        // 4. More button when any available built-in or plugin page is hidden
        let more_open = matches!(self.sidebar.popup, Some(SidebarPopup::ActivityMore { .. }));
        let has_hidden_any = !hidden_pages.is_empty() || !hidden_plugin_pages.is_empty();
        let more_active = more_open
            || (!settings_open
                && self.sidebar.plugins.active_page_key.is_none()
                && hidden_pages
                    .iter()
                    .any(|&p| sidebar_page_to_page(p) == self.page))
            || hidden_plugin_pages
                .iter()
                .any(|entry| self.is_plugin_sidebar_page_active(&entry.key));
        let hidden_plugin_badges: Vec<crate::sidebar::plugins::PluginBadge> = hidden_plugin_pages
            .iter()
            .filter_map(|entry| self.sidebar.plugins.badge_for(&entry.plugin_id, &entry.id))
            .collect();
        let more_badge =
            resolve_hidden_pages_badge_with_plugins(&hidden_pages, &hidden_plugin_badges, &signals);
        let more_btn = has_hidden_any.then(|| {
            let more_label = SharedString::from(t.tr("More pages", "更多页面"));
            activity_bar_btn("ab-more", more_label.clone(), more_label, more_active, t)
                .aria_expanded(more_open)
                .child(icon(
                    "MoreHorizontalIcon",
                    20.,
                    if more_active {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    },
                ))
                .when_some(more_badge.as_ref(), |el, badge| {
                    el.child(render_corner_badge(badge, t))
                })
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    let closing =
                        matches!(this.sidebar.popup, Some(SidebarPopup::ActivityMore { .. }));
                    this.close_sidebar_popups(cx);
                    if !closing {
                        this.sidebar.popup =
                            Some(SidebarPopup::ActivityMore { pos: ev.position() });
                    }
                    cx.notify();
                }))
        });

        // 5. Foot group: PlanRing, demo Remote access, Account avatar, Settings
        let account_open = matches!(self.sidebar.popup, Some(SidebarPopup::Account));
        let user_label = self.account_name(params.signed_in);
        let initials = account_initials(&user_label);
        let account_tip = SharedString::from(if user_label.trim().is_empty() {
            t.tr("Account", "账号").to_owned()
        } else {
            user_label
        });
        let account_avatar = row()
            .size(px(24.))
            .rounded_full()
            .bg(if params.signed_in {
                t.c("shell-accent-soft")
            } else {
                t.c("bg-selected")
            })
            .justify_center()
            .flex_shrink_0()
            .when(params.signed_in, |el| {
                el.text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-accent"))
                    .child(initials)
            })
            .when(!params.signed_in, |el| {
                el.child(icon("UserIcon", 13., t.c("shell-muted")))
            });
        let account_btn = activity_bar_btn(
            "ab-account",
            account_tip.clone(),
            account_tip,
            account_open,
            t,
        )
        .aria_expanded(account_open)
        .child(account_avatar)
        .on_click(cx.listener(|this, _, _, cx| {
            let closing = matches!(this.sidebar.popup, Some(SidebarPopup::Account));
            this.close_sidebar_popups(cx);
            if !closing {
                this.sidebar.popup = Some(SidebarPopup::Account);
            }
            cx.notify();
        }));

        let remote_demo_btn = (self.live.is_none() && !params.remote_workspace).then(|| {
            let label = SharedString::from(t.tr("Remote access", "远程访问"));
            activity_bar_btn("ab-remote-access", label.clone(), label, false, t)
                .child(icon("ComputerPhoneSyncIcon", 20., t.c("shell-muted")))
                .when(params.signed_in && self.demo, |el| {
                    el.child(render_corner_badge(
                        &ActivityBarBadge::Dot {
                            tone: ActivityBadgeTone::Green,
                        },
                        t,
                    ))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_sidebar_popups(cx);
                    this.notice(
                        this.theme.tr(
                            "Remote device pairing is not connected in the local GPUI preview.",
                            "本地 GPUI 预览未接入远程设备配对。",
                        ),
                        cx,
                    );
                }))
        });

        let settings_btn = (!params.remote_workspace).then(|| {
            let settings_label = t.tr("Settings", "设置");
            let settings_shortcut = self.settings.shortcuts.label("settings");
            let settings_tip = SharedString::from(if settings_shortcut.is_empty() {
                settings_label.to_owned()
            } else {
                format!("{settings_label}  {settings_shortcut}")
            });
            let settings_badge = resolve_settings_badge(false);
            activity_bar_btn(
                "ab-settings",
                settings_tip.clone(),
                settings_tip,
                settings_open,
                t,
            )
            .child(icon(
                "Settings01Icon",
                20.,
                if settings_open {
                    t.c("shell-ink")
                } else {
                    t.c("shell-muted")
                },
            ))
            .when_some(settings_badge.as_ref(), |el, badge| {
                el.child(render_corner_badge(badge, t))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.navigate(Page::Settings, window, cx);
            }))
        });

        col()
            .id("activity-bar-rail")
            .w(px(ACTIVITY_BAR_COLUMN_WIDTH))
            .h_full()
            .pt(params.m.snap(4.0))
            .pb(params.m.snap(8.0))
            .items_center()
            .flex_shrink_0()
            .child(
                col()
                    .id("activity-bar-top-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .overflow_y_scroll()
                    .scrollbar_width(px(0.))
                    .child(new_btn)
                    .child(sessions_btn)
                    .children(page_buttons)
                    .children(more_btn),
            )
            .child(
                col()
                    .id("activity-bar-foot")
                    .w_full()
                    .pt(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .flex_shrink_0()
                    .when_some(params.resolved_plan_ring, |el, resolved| {
                        el.child(self.render_plan_ring_button_for_activity_bar(resolved, cx))
                    })
                    .children(remote_demo_btn)
                    .child(account_btn)
                    .children(settings_btn),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_activity_explorer_panel(
        &self,
        data: &SidebarData<'_>,
        archives: bool,
        remote_workspace: bool,
        star_card: Option<Div>,
        m: Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let host_switcher = self.render_host_switcher_compact(m, cx);

        let body: AnyElement = if archives {
            let mut scroller = col()
                .id("activity-archives-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .pr(m.side_pr)
                .line_height(m.snap(19.2))
                .overflow_y_scroll()
                .track_scroll(&self.sidebar.scroll_handle)
                .scrollbar_width(px(0.))
                .child(
                    row()
                        .w_full()
                        .h(m.snap(ACTIVITY_VIEW_HEADER_HEIGHT))
                        .px(px(4.))
                        .justify_between()
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Archived sessions", "已归档会话")),
                        )
                        .child(
                            div()
                                .id("ab-archives-back")
                                .role(Role::Button)
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hide_archives();
                                    cx.notify();
                                }))
                                .child(t.tr("Back", "返回")),
                        ),
                );
            scroller = self.append_archives(scroller, m, cx);
            scroller.into_any_element()
        } else if self.sidebar.activity_view {
            let mut child_ix = 1usize;
            let mut scroller = col()
                .id("activity-chronological-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .pr(m.side_pr)
                .line_height(m.snap(19.2))
                .overflow_y_scroll()
                .track_scroll(&self.sidebar.scroll_handle)
                .scrollbar_width(px(0.))
                .child(
                    self.sidebar
                        .hover_fill
                        .layer(crate::ui::motion::Fill::Sidebar, t),
                );
            scroller = self.append_activity_view(scroller, data, m, &mut child_ix, cx);
            scroller.into_any_element()
        } else {
            self.render_activity_stacked_views(data, remote_workspace, m, window, cx)
                .into_any_element()
        };

        col()
            .id("activity-explorer-panel")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .pt(m.snap(4.0))
            .pb(m.snap(8.0))
            .on_drag_move::<ActivityViewSash>(cx.listener(Self::drag_activity_sash))
            .child(host_switcher)
            .when(!archives, |el| {
                el.children(self.render_workspace_index("sessions", "", cx).map(|list| {
                    div()
                        .id("activity-host-sessions")
                        .overflow_y_scroll()
                        .max_h(px(210.))
                        .child(list)
                }))
            })
            .when(archives || self.workspace_includes_local(), |el| {
                el.child(body)
            })
            .when_some(self.render_sidebar_idle_bots_card(cx), |el, card| {
                el.child(div().pt(m.snap(6.)).pr(m.side_pr).child(card))
            })
            .when_some(star_card, |el, card| {
                el.child(div().pt(m.snap(6.0)).pr(m.side_pr).child(card))
            })
    }

    fn render_host_switcher_compact(&self, m: Metrics, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let remote_workspace = self.is_remote_workspace();
        let menu_open = matches!(self.sidebar.popup, Some(SidebarPopup::Host));
        div()
            .w_full()
            .mb(m.snap(6.0))
            .pr(m.side_pr)
            .flex_shrink_0()
            .child(
                row()
                    .id("sidebar-host-switcher")
                    .w_full()
                    .h(m.snap(32.0))
                    .pl(m.snap(4.0))
                    .pr(m.snap(8.0))
                    .gap(m.snap(6.0))
                    .rounded(px(8.))
                    .role(Role::Button)
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .when(menu_open, |el| el.bg(t.c("shell-hover")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let closing = matches!(this.sidebar.popup, Some(SidebarPopup::Host));
                        this.sidebar.popup = if closing {
                            None
                        } else {
                            Some(SidebarPopup::Host)
                        };
                        if this.is_remote_workspace() {
                            if closing {
                                this.unwatch_remote_host_load(cx);
                            } else {
                                this.watch_remote_host_load(cx);
                            }
                        }
                        cx.notify();
                    }))
                    .child(super::host_tile(t, m.snap(22.0)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(self.workspace_switcher_label()),
                    )
                    .when(remote_workspace, |el| {
                        el.child(self.render_remote_host_status_badge(true))
                    })
                    .child(div().ml_auto().flex_shrink_0().child(icon(
                        "UnfoldMoreIcon",
                        14.,
                        t.c("shell-faint"),
                    ))),
            )
    }

    fn render_activity_stacked_views(
        &self,
        data: &SidebarData<'_>,
        remote_workspace: bool,
        m: Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let chip = t.c("shell-chip");

        if self.live.is_some() {
            self.schedule_live_projects_load(cx);
        }

        let show_bots = if self.live.is_some() {
            super::bots::show_group(
                true,
                self.live_bots.is_loaded_for(self.active),
                self.live_bots.error.is_some(),
            )
        } else {
            true
        };
        let bots_open = !self.sidebar.bots_collapsed;
        let projects_open = !self.sidebar.activity_projects_collapsed;

        let mut ordered_views = Vec::with_capacity(2);
        if show_bots {
            ordered_views.push(ActivityViewEntry {
                id: ActivityViewId::Bots,
                open: bots_open,
            });
        }
        ordered_views.push(ActivityViewEntry {
            id: ActivityViewId::Projects,
            open: projects_open,
        });
        let layouts =
            resolve_activity_view_layouts(&ordered_views, self.sidebar.activity_bots_height);

        let bots_layout = layouts
            .iter()
            .find(|l| l.id == ActivityViewId::Bots)
            .copied();
        let projects_layout = layouts
            .iter()
            .find(|l| l.id == ActivityViewId::Projects)
            .copied()
            .unwrap_or(ActivityViewLayout {
                id: ActivityViewId::Projects,
                open: projects_open,
                mode: if projects_open {
                    ActivityViewSizingMode::Grow
                } else {
                    ActivityViewSizingMode::Collapsed
                },
                height: None,
            });
        let sash_draggable = show_bots && bots_open && projects_open;

        // 1. Bots collapsible section (preserves `sidebar/bots.rs` untouched!)
        let bots_section = bots_layout.map(|layout| {
            let bots_measured = self.sidebar.activity_bots_measured_h.clone();
            let mut section = col()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(rect) = bounds.first() {
                        bots_measured.set(rect.size.height.as_f32());
                    }
                })
                .id("ab-view-bots")
                .w_full()
                .min_w_0()
                .min_h_0();
            section = match layout.mode {
                ActivityViewSizingMode::Collapsed => section.flex_shrink_0(),
                ActivityViewSizingMode::Fixed => {
                    let h = layout.height.unwrap_or(160.0);
                    section.h(px(h)).flex_shrink_0()
                }
                ActivityViewSizingMode::Fit => section.max_h(px(220.0)).flex_shrink_0(),
                ActivityViewSizingMode::Natural => section,
                ActivityViewSizingMode::Grow => section.flex_1(),
            };

            if self.live.is_some() {
                let mut bots_child_ix = 0usize;
                let mut bots_scroller = col()
                    .id("ab-bots-scroll")
                    .w_full()
                    .min_w_0()
                    .when(layout.open, |el| {
                        el.flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.sidebar.bots_scroll_handle)
                            .scrollbar_width(px(0.))
                    })
                    .pr(m.side_pr)
                    .line_height(m.snap(19.2));
                bots_scroller =
                    self.append_bot_group(bots_scroller, m, &mut bots_child_ix, window, cx);
                section.child(bots_scroller)
            } else {
                let bots_active = self.page == Page::Bots;
                let bots_hovered = self.sidebar.hovered == Some(HoveredItem::BotsHead);
                section.child(
                    row()
                        .id("ab-demo-bots-head")
                        .w_full()
                        .h(m.snap(ACTIVITY_VIEW_HEADER_HEIGHT))
                        .pr(m.side_pr)
                        .rounded(px(8.))
                        .justify_between()
                        .flex_shrink_0()
                        .when(bots_active, |el| el.bg(t.c("shell-select")))
                        .on_hover(cx.listener(|this, &hov, _, cx| {
                            this.set_hovered(HoveredItem::BotsHead, hov, cx);
                        }))
                        .child(
                            row()
                                .id("ab-demo-bots-toggle")
                                .role(Role::Button)
                                .aria_expanded(bots_open)
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .gap(px(2.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_sidebar_popups(cx);
                                    this.navigate(Page::Bots, window, cx);
                                }))
                                .child(row().size(px(22.)).justify_center().flex_shrink_0().child(
                                    crate::ui::chevron(
                                        "ab-demo-bots-chev",
                                        bots_open,
                                        13.,
                                        t.c("shell-faint"),
                                        t,
                                    ),
                                ))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if bots_active || bots_hovered {
                                            t.c("shell-ink")
                                        } else {
                                            t.c("shell-muted")
                                        })
                                        .child(t.tr("Bots", "Bot")),
                                ),
                        )
                        .child(
                            icon_btn(
                                "ab-demo-bots-add",
                                (24., 24.),
                                6.,
                                "Add01Icon",
                                14.,
                                t.tr("Bots", "Bot"),
                                t.c("shell-muted"),
                                chip,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.close_sidebar_popups(cx);
                                    this.navigate(Page::Bots, window, cx);
                                },
                            )),
                        ),
                )
            }
        });

        // 2. Draggable horizontal sash between Bots and Projects
        let sash = sash_draggable.then(|| {
            let accent = t.c("shell-accent");
            let label = t.tr("Resize section", "调整分区高度");
            div()
                .id("ab-view-sash")
                .aria_label(label)
                .w_full()
                .h(px(9.))
                .my(px(-4.))
                .flex()
                .items_center()
                .cursor(CursorStyle::ResizeRow)
                .focusable()
                .tab_stop(true)
                .group("ab-sash")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, _| {
                        let start_h = this
                            .sidebar
                            .activity_bots_height
                            .unwrap_or_else(|| this.sidebar.activity_bots_measured_h.get())
                            .max(MIN_ACTIVITY_VIEW_HEIGHT);
                        this.sidebar.activity_sash_grab = Some((ev.position.y.as_f32(), start_h));
                    }),
                )
                .on_drag(ActivityViewSash, |_, _, _, cx| cx.new(|_| Empty))
                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                    if ev.click_count() == 2 {
                        this.sidebar.activity_bots_height = None;
                        this.sidebar.activity_sash_grab = None;
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let container_h = this.sidebar.activity_panel_height.get().max(240.0);
                    let start_h = this
                        .sidebar
                        .activity_bots_height
                        .unwrap_or_else(|| this.sidebar.activity_bots_measured_h.get())
                        .max(MIN_ACTIVITY_VIEW_HEIGHT);
                    match ev.keystroke.key.as_str() {
                        "home" | "enter" => {
                            this.sidebar.activity_bots_height = None;
                        }
                        "up" | "arrowup" => {
                            this.sidebar.activity_bots_height =
                                Some(compute_bots_sash_height(start_h, container_h, -16.0));
                        }
                        "down" | "arrowdown" => {
                            this.sidebar.activity_bots_height =
                                Some(compute_bots_sash_height(start_h, container_h, 16.0));
                        }
                        _ => return,
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(
                    div()
                        .w_full()
                        .h(px(3.))
                        .rounded(px(2.))
                        .group_hover("ab-sash", move |s| s.bg(accent)),
                )
        });

        // 3. Projects collapsible explorer section
        let project_rows = rows::project_rows(
            self.live.as_ref(),
            &self.sidebar.pinned_projects,
            &self.sessions,
            data.real_indices,
        );
        let project_count = project_rows.pinned_projects.len().saturating_add(
            project_rows
                .unpinned_projects
                .iter()
                .filter(|p| !p.trim().is_empty())
                .count(),
        );
        let mut projects_folded_stats = FolderStats::default();
        if !projects_open {
            for &idx in data.real_indices {
                projects_folded_stats.record(&self.sessions[idx]);
            }
            for task in data.live_tasks {
                projects_folded_stats.record_task(task);
            }
        }
        let projects_hovered = self.sidebar.hovered == Some(HoveredItem::ActivityProjectsHead);
        let sort_active = self.sidebar.project_sort == ProjectSortMode::Activity;
        let can_locate = data.active_real_chat_idx.is_some();
        let all_project_keys: Vec<String> = project_rows
            .pinned_projects
            .iter()
            .chain(project_rows.unpinned_projects.iter())
            .map(|s| (*s).to_owned())
            .collect();
        let any_project_open = all_project_keys
            .iter()
            .any(|k| !self.sidebar.collapsed_projects.contains(k));

        let projects_head = row()
            .id("ab-view-projects-head")
            .w_full()
            .h(m.snap(ACTIVITY_VIEW_HEADER_HEIGHT))
            .pr(m.side_pr)
            .gap(px(2.))
            .rounded(px(8.))
            .flex_shrink_0()
            .on_hover(cx.listener(|this, &hov, _, cx| {
                this.set_hovered(HoveredItem::ActivityProjectsHead, hov, cx);
            }))
            .child(
                row()
                    .id("ab-view-projects-toggle")
                    .role(Role::Button)
                    .aria_expanded(projects_open)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(2.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.activity_projects_collapsed =
                            !this.sidebar.activity_projects_collapsed;
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        match ev.keystroke.key.as_str() {
                            "right" | "arrowright" if this.sidebar.activity_projects_collapsed => {
                                this.sidebar.activity_projects_collapsed = false;
                            }
                            "left" | "arrowleft" if !this.sidebar.activity_projects_collapsed => {
                                this.sidebar.activity_projects_collapsed = true;
                            }
                            _ => return,
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(row().size(px(22.)).justify_center().flex_shrink_0().child(
                        crate::ui::chevron(
                            "ab-view-projects-chev",
                            projects_open,
                            13.,
                            t.c("shell-faint"),
                            t,
                        ),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if projects_hovered {
                                t.c("shell-ink")
                            } else {
                                t.c("shell-muted")
                            })
                            .child(t.tr("Projects", "项目")),
                    )
                    .when(project_count > 0, |el| {
                        el.child(
                            div()
                                .ml(px(4.))
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(t.c("shell-faint"))
                                .child(project_count.to_string()),
                        )
                    }),
            )
            .when(
                !projects_open && !projects_hovered && !projects_folded_stats.is_empty(),
                |el| {
                    el.child(self.render_collapsed_stats_indicator(
                        "ab-projects-folded-dots",
                        projects_folded_stats,
                    ))
                },
            )
            .when(
                projects_hovered || sort_active || self.layout.narrow,
                |el| {
                    let collapse_all_keys = all_project_keys.clone();
                    let (fold_glyph, fold_label) = if any_project_open {
                        (
                            "ArrowUp01Icon",
                            t.tr("Collapse all projects", "折叠全部项目"),
                        )
                    } else {
                        (
                            "ArrowDown01Icon",
                            t.tr("Expand all projects", "展开全部项目"),
                        )
                    };
                    el.child(
                        row()
                            .gap(px(1.))
                            .flex_shrink_0()
                            .when(project_count > 1, |tools| {
                                let fg = if sort_active {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                };
                                tools.child(
                                    icon_btn(
                                        "ab-projects-sort",
                                        (24., 24.),
                                        6.,
                                        "ArrowUpDownIcon",
                                        13.5,
                                        t.tr("Sort projects", "排序项目"),
                                        fg,
                                        chip,
                                        t,
                                    )
                                    .when(sort_active, |b| b.bg(t.c("shell-select")))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.toggle_project_sort(cx);
                                        },
                                    )),
                                )
                            })
                            .when(projects_open && !all_project_keys.is_empty(), |tools| {
                                tools.child(
                                    icon_btn(
                                        "ab-projects-fold-all",
                                        (24., 24.),
                                        6.,
                                        fold_glyph,
                                        13.5,
                                        fold_label,
                                        t.c("shell-muted"),
                                        chip,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if any_project_open {
                                                for k in &collapse_all_keys {
                                                    this.sidebar
                                                        .collapsed_projects
                                                        .insert(k.clone());
                                                }
                                            } else {
                                                for k in &collapse_all_keys {
                                                    this.sidebar.collapsed_projects.remove(k);
                                                }
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when(can_locate, |tools| {
                                tools.child(
                                    icon_btn(
                                        "ab-projects-locate",
                                        (24., 24.),
                                        6.,
                                        "Gps01Icon",
                                        14.,
                                        t.tr("Locate current session", "定位当前会话"),
                                        t.c("shell-muted"),
                                        chip,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.sidebar.activity_projects_collapsed = false;
                                            this.locate_active_session(cx);
                                        },
                                    )),
                                )
                            })
                            .when(self.live.is_some() && !remote_workspace, |tools| {
                                tools.child(
                                    icon_btn(
                                        "ab-projects-archives",
                                        (24., 24.),
                                        6.,
                                        "Archive01Icon",
                                        14.,
                                        t.tr("Archived sessions", "已归档会话"),
                                        t.c("shell-muted"),
                                        chip,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.close_sidebar_popups(cx);
                                            this.load_archives(0, cx);
                                            this.load_live_projects_meta(cx);
                                        },
                                    )),
                                )
                            })
                            .when(
                                self.live.is_some() && !remote_workspace && self.services_ready(),
                                |tools| {
                                    tools.child(
                                        icon_btn(
                                            "ab-projects-new-group",
                                            (24., 24.),
                                            6.,
                                            "Layers01Icon",
                                            14.,
                                            t.tr("New group", "新建分组"),
                                            t.c("shell-muted"),
                                            chip,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.open_create_group_editor(None, window, cx);
                                            }),
                                        ),
                                    )
                                },
                            )
                            .when(!remote_workspace, |tools| {
                                tools.child(
                                    icon_btn(
                                        "ab-projects-open",
                                        (24., 24.),
                                        6.,
                                        "FolderAddIcon",
                                        15.,
                                        t.tr("Open project", "打开项目"),
                                        t.c("shell-muted"),
                                        chip,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.close_sidebar_popups(cx);
                                            this.prompt_open_project(window, cx);
                                        },
                                    )),
                                )
                            }),
                    )
                },
            );

        let mut projects_section = col()
            .id("ab-view-projects")
            .w_full()
            .min_w_0()
            .min_h_0()
            .when(show_bots, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            });
        projects_section = match projects_layout.mode {
            ActivityViewSizingMode::Collapsed => projects_section.flex_shrink_0(),
            ActivityViewSizingMode::Grow | ActivityViewSizingMode::Fixed => {
                projects_section.flex_1()
            }
            ActivityViewSizingMode::Natural | ActivityViewSizingMode::Fit => projects_section,
        };
        projects_section = projects_section.child(projects_head);
        if projects_open {
            let mut child_ix = 1usize;
            let mut scroller = col()
                .id("sidebar-nav-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .pr(m.side_pr)
                .line_height(m.snap(19.2))
                .overflow_y_scroll()
                .track_scroll(&self.sidebar.scroll_handle)
                .scrollbar_width(px(0.))
                .child(
                    self.sidebar
                        .hover_fill
                        .layer(crate::ui::motion::Fill::Sidebar, t),
                );
            scroller =
                self.append_projects_list_body(scroller, data, false, m, &mut child_ix, window, cx);
            projects_section = projects_section.child(scroller);
        }

        let panel_h = self.sidebar.activity_panel_height.clone();
        col()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(rect) = bounds.first() {
                    panel_h.set(rect.size.height.as_f32());
                }
            })
            .id("ab-views-container")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .child(
                col()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .children(bots_section)
                    .children(sash)
                    .child(projects_section),
            )
    }

    pub(super) fn render_activity_bar_menu_items(
        &self,
        target: &ActivityBarMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let available = self.activity_available_pages();
        let plugin_pages = self.ordered_sidebar_plugin_pages();
        let mut items: Vec<AnyElement> = Vec::new();

        let clicked_builtin = match target {
            ActivityBarMenuTarget::BuiltinPage(page) => Some(*page),
            ActivityBarMenuTarget::PluginPage(_) | ActivityBarMenuTarget::General => None,
        };

        if !matches!(target, ActivityBarMenuTarget::General) {
            match target {
                ActivityBarMenuTarget::BuiltinPage(page) => {
                    let page = *page;
                    items.push(
                        self.render_popup_item(
                            "ab-ctx-hide",
                            "ViewOffSlashIcon",
                            t.tr("Hide from Activity bar", "从活动栏隐藏"),
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.settings.sidebar_pages[page.index()] = false;
                                this.sync_live_settings(cx);
                                this.close_sidebar_popups(cx);
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    );
                }
                ActivityBarMenuTarget::PluginPage(key) => {
                    let key_owned = key.clone();
                    items.push(
                        self.render_popup_item(
                            "ab-ctx-hide",
                            "ViewOffSlashIcon",
                            t.tr("Hide from Activity bar", "从活动栏隐藏"),
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.sidebar.plugins.set_page_hidden(&key_owned, true);
                                this.sync_live_settings(cx);
                                this.close_sidebar_popups(cx);
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    );
                }
                ActivityBarMenuTarget::General => {}
            }
            items.push(menu_divider(t).into_any_element());
            items.push(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Pages in Activity bar", "活动栏里的页面"))
                    .into_any_element(),
            );
            for candidate in available {
                let shown = self.settings.sidebar_pages[candidate.index()];
                let label = page_label(sidebar_page_to_page(candidate), t);
                items.push(
                    row()
                        .id(("ab-ctx-toggle-page", candidate.index()))
                        .role(Role::CheckBox)
                        .aria_label(label)
                        .aria_toggled(shown.into())
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let idx = candidate.index();
                            this.settings.sidebar_pages[idx] = !this.settings.sidebar_pages[idx];
                            this.sync_live_settings(cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(16.))
                                .justify_center()
                                .flex_shrink_0()
                                .when(shown, |el| {
                                    el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
                                }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .into_any_element(),
                );
            }
            for entry in plugin_pages {
                let shown = !self.sidebar.plugins.is_entry_hidden(entry);
                let label = SharedString::from(entry.title.clone());
                let entry_toggle = entry.clone();
                items.push(
                    row()
                        .id(SharedString::from(format!(
                            "ab-ctx-toggle-plugin:{}",
                            entry.key
                        )))
                        .role(Role::CheckBox)
                        .aria_label(label.clone())
                        .aria_toggled(shown.into())
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sidebar.plugins.toggle_entry_hidden(&entry_toggle);
                            this.sync_live_settings(cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(16.))
                                .justify_center()
                                .flex_shrink_0()
                                .when(shown, |el| {
                                    el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
                                }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .into_any_element(),
                );
            }
            items.push(menu_divider(t).into_any_element());
        }

        items.push(
            self.render_popup_item(
                "ab-ctx-switch-classic",
                "SidebarLeftIcon",
                t.tr("Switch to Classic sidebar", "换成经典侧边栏"),
                None,
                cx.listener(|this, _, _, cx| {
                    this.close_sidebar_popups(cx);
                    this.settings.activity_sidebar = false;
                    this.sync_sidebar_style_width();
                    this.sync_live_settings(cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );

        let flash_row = page_setting_row_id(clicked_builtin);
        items.push(
            self.render_popup_item(
                "ab-ctx-customize",
                "SlidersHorizontalIcon",
                t.tr("Customize sidebar", "自定义侧边栏"),
                None,
                cx.listener(move |this, _, window, cx| {
                    this.close_sidebar_popups(cx);
                    this.clear_active_plugin_sidebar_page();
                    this.settings
                        .open_section(crate::settings::SectionId::Appearance);
                    this.navigate(Page::Settings, window, cx);
                    this.flash_setting(flash_row, cx);
                }),
            )
            .into_any_element(),
        );

        items
    }

    pub(super) fn render_activity_more_items(
        &self,
        overview_waiting: usize,
        demo_signed_in: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let (_, hidden) = self.activity_visible_and_hidden_pages();
        let signals = self.collect_activity_page_signals(overview_waiting);
        let mut rows: Vec<AnyElement> = hidden
            .into_iter()
            .map(|sp| {
                let nav_page = sidebar_page_to_page(sp);
                let active =
                    self.page == nav_page && self.sidebar.plugins.active_page_key.is_none();
                let label = page_label(nav_page, t);
                let detail = self.page_signal_detail(sp, &signals, demo_signed_in);
                let ranked = resolve_activity_page_signal(sp, &signals);
                row()
                    .id(("ab-more-page", sp.index()))
                    .role(Role::Button)
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("shell-select")))
                    .when(active, |el| {
                        el.bg(t.c("shell-select")).font_weight(FontWeight::MEDIUM)
                    })
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_sidebar_popups(cx);
                        this.clear_active_plugin_sidebar_page();
                        this.hide_archives();
                        this.navigate(nav_page, window, cx);
                    }))
                    .child(
                        row()
                            .size(px(16.))
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(
                                page_icon(nav_page),
                                15.,
                                if active {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                },
                            )),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when_some(
                        ranked.and_then(|r| match r.badge {
                            ActivityBarBadge::Count { label, blue } => Some((label, blue)),
                            ActivityBarBadge::Dot { .. } => None,
                        }),
                        |el, (count_text, blue)| {
                            el.child(
                                row()
                                    .min_w(px(16.))
                                    .h(px(16.))
                                    .px(px(5.))
                                    .rounded_full()
                                    .bg(if blue {
                                        t.c("shell-accent")
                                    } else {
                                        t.c("attention-dot")
                                    })
                                    .justify_center()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("on-fill"))
                                    .child(count_text),
                            )
                        },
                    )
                    .when_some(detail.filter(|_| nav_page == Page::Usage), |el, text| {
                        el.child(
                            div()
                                .ml_auto()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(text),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        for entry in self.ordered_sidebar_plugin_pages() {
            if !self.sidebar.plugins.is_entry_hidden(entry) {
                continue;
            }
            let active = self.is_plugin_sidebar_page_active(&entry.key);
            let title = SharedString::from(entry.title.clone());
            let key_click = entry.key.clone();
            let entry_click = entry.clone();
            let badge = self.sidebar.plugins.badge_for(&entry.plugin_id, &entry.id);
            rows.push(
                row()
                    .id(SharedString::from(format!("ab-more-plugin:{}", entry.key)))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("shell-select")))
                    .when(active, |el| {
                        el.bg(t.c("shell-select")).font_weight(FontWeight::MEDIUM)
                    })
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_sidebar_popups(cx);
                        this.hide_archives();
                        this.sidebar.plugins.active_page_key = Some(key_click.clone());
                        this.invoke_plugin_slot(
                            entry_click.clone(),
                            serde_json::Value::Null,
                            window,
                            cx,
                        );
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(16.))
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(
                                super::plugins::plugin_icon_glyph(entry.icon.as_deref()),
                                15.,
                                if active {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                },
                            )),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when_some(badge, |el, b| match b.classic_label() {
                        Some(count_text) => el.child(
                            row()
                                .min_w(px(16.))
                                .h(px(16.))
                                .px(px(5.))
                                .rounded_full()
                                .bg(t.c("shell-accent"))
                                .justify_center()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("on-fill"))
                                .child(count_text),
                        ),
                        None => el.child(
                            div()
                                .size(px(6.5))
                                .rounded_full()
                                .bg(t.c("shell-accent"))
                                .flex_shrink_0(),
                        ),
                    })
                    .into_any_element(),
            );
        }
        rows
    }
}

struct ActivityBarRenderParams<'a> {
    active_is_empty_chat: bool,
    panel_collapsed: bool,
    total_stats: FolderStats,
    overview_waiting: usize,
    signed_in: bool,
    demo_signed_in: bool,
    remote_workspace: bool,
    resolved_plan_ring: Option<&'a plan_ring::ResolvedPlanRing>,
    m: Metrics,
}

/// Anchored popup x-offset aligned to the explorer panel or right of the 52 px Activity bar.
pub(super) fn activity_popup_x(activity_sidebar: bool, for_host_switcher: bool) -> Pixels {
    if !activity_sidebar {
        return px(10.0);
    }
    if for_host_switcher {
        px(ACTIVITY_BAR_COLUMN_WIDTH + 9.0)
    } else {
        px(ACTIVITY_BAR_COLUMN_WIDTH + 4.0)
    }
}

pub(super) fn activity_host_popup_y() -> Pixels {
    px(TOP_BAR_H + 40.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_bounds_and_clamping_match_upstream_sidebar_style() {
        assert_eq!(ACTIVITY_BAR_COLUMN_WIDTH, 52.0);
        assert_eq!(ACTIVITY_BAR_CHROME_WIDTH, 69.0);
        assert_eq!(ACTIVITY_SIDEBAR_WIDTH_MIN, 289.0);
        assert_eq!(ACTIVITY_SIDEBAR_WIDTH_DEFAULT, 324.0);
        assert_eq!(ACTIVITY_SIDEBAR_WIDTH_MAX, 480.0);

        assert_eq!(sidebar_width_bounds(false), (220.0, 272.0, 400.0));
        assert_eq!(sidebar_width_bounds(true), (289.0, 324.0, 480.0));

        assert_eq!(clamp_sidebar_width(true, 100.0), 289.0);
        assert_eq!(clamp_sidebar_width(true, 340.4), 340.0);
        assert_eq!(clamp_sidebar_width(true, 999.0), 480.0);
        assert_eq!(clamp_sidebar_width(true, f32::NAN), 324.0);
        assert_eq!(clamp_sidebar_width(false, 100.0), 220.0);
        assert_eq!(clamp_sidebar_width(false, 500.0), 400.0);

        assert_eq!(collapsed_left_inset(true, 8.0), 52.0);
        assert_eq!(collapsed_left_inset(false, 8.0), 8.0);

        assert_eq!(
            effective_expanded_sidebar_width(true, 324.0, 1200.0, 8.0, 360.0),
            324.0
        );
        assert_eq!(
            effective_expanded_sidebar_width(true, 480.0, 760.0, 8.0, 360.0),
            392.0
        );
        assert_eq!(drawer_width_for_style(true, 600.0, 400.0), 324.0);
        assert_eq!(drawer_width_for_style(true, 340.0, 400.0), 292.0);
    }

    #[test]
    fn explorer_view_layouts_cover_collapsed_fit_fixed_natural_and_grow() {
        let both_open = [
            ActivityViewEntry {
                id: ActivityViewId::Bots,
                open: true,
            },
            ActivityViewEntry {
                id: ActivityViewId::Projects,
                open: true,
            },
        ];
        let default_layouts = resolve_activity_view_layouts(&both_open, None);
        assert_eq!(default_layouts[0].mode, ActivityViewSizingMode::Fit);
        assert_eq!(default_layouts[1].mode, ActivityViewSizingMode::Grow);

        let fixed_layouts = resolve_activity_view_layouts(&both_open, Some(180.0));
        assert_eq!(fixed_layouts[0].mode, ActivityViewSizingMode::Fixed);
        assert_eq!(fixed_layouts[0].height, Some(180.0));
        assert_eq!(fixed_layouts[1].mode, ActivityViewSizingMode::Grow);

        // When Projects is folded after open Bots, Bots uses Natural (no empty-space push).
        let projects_folded = [
            ActivityViewEntry {
                id: ActivityViewId::Bots,
                open: true,
            },
            ActivityViewEntry {
                id: ActivityViewId::Projects,
                open: false,
            },
        ];
        let nat = resolve_activity_view_layouts(&projects_folded, Some(180.0));
        assert_eq!(nat[0].mode, ActivityViewSizingMode::Natural);
        assert_eq!(nat[0].height, None);
        assert_eq!(nat[1].mode, ActivityViewSizingMode::Collapsed);

        // Sash clamping keeps both views >= MIN_ACTIVITY_VIEW_HEIGHT (78px).
        assert_eq!(
            compute_bots_sash_height(150.0, 400.0, -200.0),
            MIN_ACTIVITY_VIEW_HEIGHT
        );
        assert_eq!(
            compute_bots_sash_height(150.0, 400.0, 500.0),
            400.0 - MIN_ACTIVITY_VIEW_HEIGHT
        );
    }

    #[test]
    fn reorder_visible_sidebar_pages_preserves_hidden_slots() {
        let full = SidebarPage::ALL;
        // Suppose Artifacts and Marketplace are hidden.
        let visible = [
            SidebarPage::Overview,
            SidebarPage::Routines,
            SidebarPage::Usage,
            SidebarPage::RemoteDesktop,
        ];
        // Drag Overview (0) after Usage (2).
        let next = reorder_visible_sidebar_pages(full, &visible, 0, 2).expect("reordered");
        assert_eq!(
            next,
            [
                SidebarPage::Artifacts,
                SidebarPage::Routines,
                SidebarPage::Marketplace,
                SidebarPage::Usage,
                SidebarPage::Overview,
                SidebarPage::RemoteDesktop,
            ]
        );
        // Drag RemoteDesktop (3) before Routines (1).
        let back = reorder_visible_sidebar_pages(full, &visible, 3, 1).expect("reordered");
        assert_eq!(
            back,
            [
                SidebarPage::Overview,
                SidebarPage::Artifacts,
                SidebarPage::RemoteDesktop,
                SidebarPage::Routines,
                SidebarPage::Marketplace,
                SidebarPage::Usage,
            ]
        );
        assert!(reorder_visible_sidebar_pages(full, &visible, 1, 1).is_none());
        assert!(reorder_visible_sidebar_pages(full, &visible, 1, 9).is_none());
    }

    #[test]
    fn activity_bar_badges_and_hidden_aggregation_follow_priority_rules() {
        assert_eq!(format_activity_badge_count(0), "");
        assert_eq!(format_activity_badge_count(3), "3");
        assert_eq!(format_activity_badge_count(9), "9");
        assert_eq!(format_activity_badge_count(12), "9+");

        let input = ActivityPageSignalsInput {
            overview_waiting: 4,
            routine_signal: Some(RoutineActivitySignal::Waiting(7)),
            routine_running_count: 1,
            marketplace_attention: 0,
            marketplace_updates: 2,
            remote_live_count: 1,
            remote_paused_count: 0,
            remote_agent_count: 0,
        };
        assert_eq!(
            resolve_activity_page_signal(SidebarPage::Overview, &input).map(|s| s.badge),
            Some(ActivityBarBadge::Count {
                label: "4".into(),
                blue: false,
            })
        );
        // Usage never displays a corner badge.
        assert_eq!(
            resolve_activity_page_signal(SidebarPage::Usage, &input),
            None
        );
        // Hidden pages sum waiting counts across Overview + Routines -> 11 -> "9+".
        assert_eq!(
            resolve_hidden_pages_badge(
                &[
                    SidebarPage::Overview,
                    SidebarPage::Routines,
                    SidebarPage::Marketplace
                ],
                &input
            ),
            Some(ActivityBarBadge::Count {
                label: "9+".into(),
                blue: false,
            })
        );
        // Without waiting counts, highest priority dot wins (Failed > Live > Update > Quiet).
        let dot_input = ActivityPageSignalsInput {
            routine_signal: Some(RoutineActivitySignal::Failed),
            marketplace_updates: 3,
            remote_live_count: 1,
            ..Default::default()
        };
        assert_eq!(
            resolve_hidden_pages_badge(
                &[
                    SidebarPage::Marketplace,
                    SidebarPage::RemoteDesktop,
                    SidebarPage::Routines
                ],
                &dot_input
            ),
            Some(ActivityBarBadge::Dot {
                tone: ActivityBadgeTone::Danger,
            })
        );
        // Hidden plugin blue badge appears when no built-in hidden page outranks it,
        // and yields to orange waiting counts when both are present.
        assert_eq!(
            resolve_hidden_pages_badge_with_plugins(
                &[],
                &[crate::sidebar::plugins::PluginBadge::Count(5)],
                &ActivityPageSignalsInput::default(),
            ),
            Some(ActivityBarBadge::Count {
                label: "5".into(),
                blue: true,
            })
        );
        assert_eq!(
            resolve_hidden_pages_badge_with_plugins(
                &[SidebarPage::Overview],
                &[crate::sidebar::plugins::PluginBadge::Count(5)],
                &input,
            ),
            Some(ActivityBarBadge::Count {
                label: "4".into(),
                blue: false,
            })
        );
    }

    #[test]
    fn sessions_button_click_badge_and_tooltip_cover_all_four_states() {
        let target = LastViewedTarget::Session {
            key: Some("s1".into()),
            index: 2,
        };
        // 1. Main = page, Panel = open -> return to last session; panel stays open
        assert_eq!(
            resolve_sessions_click_action(false, false, Some(target.clone())),
            SessionsClickAction::OpenTarget {
                target: target.clone(),
                open_panel: false,
            }
        );
        // 2. Main = page, Panel = collapsed -> open panel AND return to last session
        assert_eq!(
            resolve_sessions_click_action(false, true, Some(target.clone())),
            SessionsClickAction::OpenTarget {
                target: target.clone(),
                open_panel: true,
            }
        );
        // 3. Main = session, Panel = collapsed -> open panel
        assert_eq!(
            resolve_sessions_click_action(true, true, Some(target.clone())),
            SessionsClickAction::TogglePanel { open_panel: true }
        );
        // 4. Main = session, Panel = open -> collapse panel
        assert_eq!(
            resolve_sessions_click_action(true, false, Some(target)),
            SessionsClickAction::TogglePanel { open_panel: false }
        );
        // Fallback with no last target
        assert_eq!(
            resolve_sessions_click_action(false, true, None),
            SessionsClickAction::OpenPanelOnly
        );
        assert_eq!(
            resolve_sessions_click_action(false, false, None),
            SessionsClickAction::Noop
        );

        // Collapsed-only dot priority: fox > danger > blue; hidden when panel is open.
        let sig = ActivitySessionsSignal {
            waiting_count: 2,
            has_error: true,
            has_unread: true,
        };
        assert_eq!(resolve_sessions_button_badge(sig, false), None);
        assert_eq!(
            resolve_sessions_button_badge(sig, true),
            Some(ActivityBarBadge::Dot {
                tone: ActivityBadgeTone::Fox,
            })
        );
        assert_eq!(
            resolve_sessions_button_badge(
                ActivitySessionsSignal {
                    waiting_count: 0,
                    has_error: true,
                    has_unread: true,
                },
                true
            ),
            Some(ActivityBarBadge::Dot {
                tone: ActivityBadgeTone::Danger,
            })
        );
        assert_eq!(
            resolve_sessions_button_badge(
                ActivitySessionsSignal {
                    waiting_count: 0,
                    has_error: false,
                    has_unread: true,
                },
                true
            ),
            Some(ActivityBarBadge::Dot {
                tone: ActivityBadgeTone::Blue,
            })
        );

        // Tooltip states
        assert_eq!(
            resolve_sessions_tooltip_state(true, true, 3, Some("Fix".into())),
            SessionsTooltipState::Waiting(3)
        );
        assert_eq!(
            resolve_sessions_tooltip_state(false, false, 0, Some("Fix".into())),
            SessionsTooltipState::BackTo("Fix".into())
        );
        assert_eq!(
            resolve_sessions_tooltip_state(true, false, 0, None),
            SessionsTooltipState::HideList
        );
        assert_eq!(
            resolve_sessions_tooltip_state(true, true, 0, None),
            SessionsTooltipState::ShowList
        );
        assert_eq!(
            resolve_sessions_tooltip_state(false, false, 0, None),
            SessionsTooltipState::LabelOnly
        );
    }

    #[test]
    fn marketplace_and_remote_desktop_signal_aggregation_tracks_live_counts() {
        let overview: crate::market_live::MarketOverview =
            serde_json::from_value(serde_json::json!({
                "plugins": {
                    "installed": [
                        {
                            "id": "p-update",
                            "name": "p-update",
                            "title": "Routine Update",
                            "version": "1.0.0",
                            "sourceKind": "marketplace",
                            "enabled": true,
                            "state": "active",
                            "hasUpdate": true
                        },
                        {
                            "id": "p-held",
                            "name": "p-held",
                            "title": "Held Update",
                            "version": "1.0.0",
                            "sourceKind": "marketplace",
                            "enabled": true,
                            "state": "active",
                            "hasUpdate": true,
                            "hasHeldUpdate": true
                        },
                        {
                            "id": "p-missing",
                            "name": "p-missing",
                            "title": "Needs Setup",
                            "version": "1.0.0",
                            "sourceKind": "marketplace",
                            "enabled": true,
                            "state": "active",
                            "missingSettingsCount": 2
                        },
                        {
                            "id": "p-disabled",
                            "name": "p-disabled",
                            "title": "Disabled Missing",
                            "version": "1.0.0",
                            "sourceKind": "marketplace",
                            "enabled": false,
                            "state": "disabled",
                            "missingSettingsCount": 1
                        }
                    ]
                },
                "mcp": {
                    "servers": [
                        {
                            "serverId": "srv-diff",
                            "runState": "running",
                            "pendingToolChanges": 3
                        },
                        {
                            "serverId": "srv-auth",
                            "runState": "stopped",
                            "connectionState": "auth-required"
                        }
                    ]
                }
            }))
            .expect("market overview");

        let mut oauth = HashMap::new();
        let now_ms = 1_700_000_000_000u64;
        // Already counted via srv-auth; must not double-count.
        oauth.insert(
            "srv-auth".to_owned(),
            serde_json::from_value(serde_json::json!({
                "phase": "waiting",
                "userCode": "ABCD-1234",
                "expiresAt": now_ms + 60_000
            }))
            .expect("oauth"),
        );
        // Independent server awaiting OAuth sign-in counts as +1 attention.
        oauth.insert(
            "srv-oauth-only".to_owned(),
            serde_json::from_value(serde_json::json!({
                "phase": "waiting",
                "userCode": "EFGH-5678",
                "expiresAt": now_ms + 60_000
            }))
            .expect("oauth"),
        );

        let (attention, updates) = aggregate_marketplace_signals(Some(&overview), &oauth, now_ms);
        assert_eq!(attention, 5);
        assert_eq!(updates, 1);

        // Remote Desktop signals: None -> (0,0,0)
        assert_eq!(aggregate_remote_desktop_signals(None), (0, 0, 0));

        // Listening / Ready with 0 viewers -> paused/held ring dot
        let ready: crate::sharing_live::Snapshot = serde_json::from_value(serde_json::json!({
            "revision": 1,
            "supported": true,
            "listening": true,
            "enabled": true,
            "viewerCount": 0,
            "state": "ready"
        }))
        .expect("ready snap");
        assert_eq!(aggregate_remote_desktop_signals(Some(&ready)), (0, 1, 0));

        // Active viewers with agent controller -> live + agent
        let agent_live: crate::sharing_live::Snapshot = serde_json::from_value(serde_json::json!({
            "revision": 2,
            "supported": true,
            "listening": true,
            "enabled": true,
            "viewerCount": 2,
            "controller": "Agent (Codex)",
            "mode": "control",
            "state": "sharing"
        }))
        .expect("sharing snap");
        assert_eq!(
            aggregate_remote_desktop_signals(Some(&agent_live)),
            (2, 0, 1)
        );
    }
}
