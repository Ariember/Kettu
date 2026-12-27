use crate::{
    Page, Pane, Workbench,
    layout::{
        BAND, CAPTION_ROOM, ColumnEdge, Divider, GAP, HAS_CAPTION_BUTTONS, HEADER, NARROW,
        TITLE_ROW,
    },
    sidebar,
    ui::{self, Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, Div, MouseButton, MouseMoveEvent, Render, Stateful, Window,
    WindowControlArea, div, prelude::*, px,
};
use gpui_component::{Icon, IconName, Sizable, tooltip::Tooltip};

mod dialogs;
pub(crate) mod floating_board;
pub(crate) mod glide;
pub(crate) mod greeting;
pub(crate) mod header;
pub(crate) mod narrow;
mod start_list;
mod startup;
pub(crate) mod tabs;
pub(crate) mod terminal_dock;

#[derive(Clone, Copy)]
pub(crate) struct HeaderEdges {
    pub(crate) cornered: bool,
    pub(crate) captioned: bool,
}

const TOOL_SIZE: f32 = 28.;
const TOOL_GAP: f32 = 2.;
const SHEET_TOP: f32 = GAP / 2.;

// Paint one surface behind the title and body. Keep the full Windows caption
// hit area and the body's existing one-pixel inset, including in split panes.
pub(crate) fn headed_sheet(
    t: Theme,
    header: impl IntoElement,
    body: impl IntoElement,
    focused: bool,
) -> Div {
    col()
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(
            ui::sheet(t)
                .absolute()
                .top(px(SHEET_TOP))
                .bottom_0()
                .h_auto()
                .when(focused, |s| s.border_color(t.c("border-strong"))),
        )
        .child(header)
        .child(
            col()
                .flex_1()
                .min_h_0()
                .p(px(1.))
                .overflow_hidden()
                .rounded_b(px(crate::settings::themes::radius("radius-card", 12.)))
                .child(body),
        )
}

// The panel toggle moves between the session and tab headers without moving on screen.
pub(crate) fn header_right_padding(captioned: bool) -> f32 {
    const RIGHT: f32 = 12.;
    const GAP_BEFORE_CAPTION: f32 = 10.;
    if captioned {
        RIGHT + GAP_BEFORE_CAPTION + CAPTION_ROOM
    } else {
        RIGHT
    }
}

fn shortcut_slots(room: f32, fixed: usize) -> usize {
    // Keep the title and a draggable strip even when tools collapse into the panel.
    const TITLE_RESERVE: f32 = 150.;
    const DRAG_ROOM: f32 = 48.;
    let slots = ((room - TITLE_RESERVE - DRAG_ROOM) / (TOOL_SIZE + TOOL_GAP)) as usize;
    slots.saturating_sub(fixed)
}

#[cfg(test)]
#[test]
fn session_header_reserves_drag_space_and_fixed_controls_before_shortcuts() {
    // A panel toggle and two shortcuts fit at 288px. A split adds a close button.
    assert_eq!(shortcut_slots(288., 1), 2);
    assert_eq!(shortcut_slots(287., 1), 1);
    assert_eq!(shortcut_slots(288., 2), 1);
    assert_eq!(shortcut_slots(257., 2), 0);
    assert_eq!(shortcut_slots(100., 1), 0);
    assert_eq!(shortcut_slots(258., 0), 2);
}

pub(super) fn button(
    id: &'static str,
    name: &'static str,
    label: &'static str,
    t: Theme,
) -> Stateful<Div> {
    icon_button(id, name, label, t, 16.)
}

fn icon_button(
    id: &'static str,
    name: &'static str,
    label: &'static str,
    t: Theme,
    size: f32,
) -> Stateful<Div> {
    tool_button(id, label, t)
        .hover(|s| s.bg(t.c("shell-hover")))
        .active(|s| s.bg(t.c("shell-select")))
        .child(icon(name, size, t.c("shell-muted")))
}

fn tool_button(id: &'static str, label: &'static str, t: Theme) -> Stateful<Div> {
    ui::test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .size(px(TOOL_SIZE))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(t.c("control-on-tint")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "visual-tests")]
        crate::visual_tests::clear_targets();
        self.theme.reduce_motion = !self.settings.allows_motion(window.is_window_active());
        if let Some(screen) = self.render_startup(window, cx) {
            return screen;
        }
        self.sync_desktop_indicators(window, cx);
        self.sync_global_shortcuts(window, cx);
        self.sync_file_viewer();
        self.maybe_refresh_expired_plan_ring(cx);
        if self.onboarding.is_none() && self.services_ready() {
            self.ensure_live_inbox_loaded(cx);
            self.ensure_workbench_slots(cx);
            self.ensure_market_views_surfaces_loaded(cx);
            self.sync_workspace_scope(window, cx);
            self.sync_linked_navigation(window, cx);
            self.ensure_live_tasks_loaded(cx);
            self.ensure_session_browser_overview(cx);
            self.sync_session_browser_focus(cx);
        }
        self.sync_turn_undo_dialog(window, cx);
        let viewport = window.viewport_size();
        let (w, h) = (viewport.width.as_f32(), viewport.height.as_f32());
        let recovery = self.theme_recovery_banner(w, window, cx);
        let h = (h - recovery.as_ref().map_or(0., |(_, height)| *height)).max(1.);
        let t = self.theme;
        let mut root = div()
            .id("workbench")
            .relative()
            .size_full()
            .overflow_hidden()
            .font(self.settings.ui_font())
            .text_size(px(t.ui))
            .line_height(px(20. * t.ui_scale()))
            .bg(t.c("bg-sidebar"))
            // Capture resize motion before hover listeners on the content underneath.
            .child(self.track_editor_resize(cx))
            .children(self.settings.theme_background("window", t, 0.))
            .text_color(t.c("shell-row"))
            .track_focus(&self.focus)
            .when(
                self.links.showing() || self.turn_undo_blocking_chat(),
                |d| d.key_context("LinkConfirmation"),
            )
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.finish_editor_resize(None, cx);
                this.tab_strip.used = false;
                this.layout.bottom_terminal_used = false;
            }))
            .capture_any_mouse_up(cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                if event.button == MouseButton::Left {
                    this.finish_column_resize(cx);
                    this.finish_board_resize(cx);
                    this.finish_editor_resize(Some(event.position.y.as_f32()), cx);
                }
                this.finish_bottom_terminal_mouse_up(cx);
                this.handle_mouse_nav(event, window, cx);
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button.is_none() {
                    this.finish_column_resize(cx);
                    this.finish_board_resize(cx);
                }
                if this.sidebar.peek.suppresses_toggle()
                    && (event.position.x > px(160.) || event.position.y > px(60.))
                {
                    this.sidebar.peek.clear_toggle_suppression();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.recover_theme_shortcut(event, window, cx)
                    || this.handle_tray_panel_key(event, window, cx)
                    || this.theme_package_key(event, window, cx)
                    || this.turn_undo_key(event, window, cx)
                {
                    return;
                }
                this.handle_key(event, window, cx);
            }))
            .on_drag_move::<ColumnEdge>(cx.listener(Self::drag_column))
            .on_drag_move::<floating_board::BoardEdge>(cx.listener(Self::drag_board))
            .on_drag_move::<Divider>(cx.listener(Self::drag_divider))
            .on_drag_move::<terminal_dock::BottomTerminalEdge>(
                cx.listener(Self::drag_bottom_terminal),
            )
            .on_drop(cx.listener(Self::finish_bottom_terminal_drag));

        let mut block_surfaces = self.overlay.is_some()
            || self.onboarding.is_some()
            || self.layout.drawer
            || self.plugin_confirmation_visible();
        // During the exit fade the destination must already be painted,
        // while the outgoing dialog still owns focus and hit testing.
        if self
            .onboarding
            .as_ref()
            .is_none_or(|page| page.is_leaving())
        {
            let narrow = w < NARROW;
            self.layout.activity_sidebar = self.settings.activity_sidebar;
            self.sync_sidebar_style_width();
            self.reconcile_terminal_dock(narrow);
            terminal_dock::reconcile_drag_state(
                self.active,
                !narrow
                    && self.page == Page::Chat
                    && self.terminal_bottom_open()
                    && self.pane != Some(Pane::Terminal),
            );
            if self.page == Page::Chat {
                self.sync_new_session_board_default(w);
            }
            let pane = if self.page == Page::Chat {
                self.pane
            } else {
                None
            };
            let f = self.layout.frame(w, h, pane);
            let sidebar_focus = self.sync_sidebar_focus(window, cx);
            let held = if pane.is_none() && self.glide.held().is_some() {
                self.layout.frame(w, h, self.glide.held())
            } else {
                f
            };
            let frame_start = cx.background_executor().now();
            let now = self.panel_frames.sample(frame_start, cx);
            let surface = self.glide.update(
                (self.page == Page::Chat).then_some(self.active),
                pane,
                held.panel,
                held.content == 0.,
                t.reduce_motion,
                now,
            );
            if !self.can_peek() {
                self.sidebar.peek.clear();
            }
            if self.sidebar.peek.visible() {
                self.sidebar_glide.snap(false, narrow);
            }
            let sidebar_surface =
                self.sidebar_glide
                    .update(!self.layout.collapsed, narrow, t.reduce_motion, now);
            let drawer_surface =
                self.drawer_glide
                    .update(self.layout.drawer, narrow, t.reduce_motion, now);
            let allow_bottom_terminal =
                self.pane != Some(Pane::Terminal) && surface.pane != Some(Pane::Terminal);
            let dock_open =
                self.page == Page::Chat && allow_bottom_terminal && self.terminal_bottom_open();
            let dock_surface = self.bottom_dock_glide.update(
                (self.page == Page::Chat).then_some(self.active),
                dock_open,
                t.reduce_motion,
                now,
            );
            let can_float = self.page == Page::Chat && self.board_uses_floating(self.active);
            self.panel_frames.board = self.floating_board_glide.update_board(
                can_float.then_some(self.active),
                can_float
                    && self.sessions[self.active].panel.floating_board_open
                    && pane != Some(Pane::Board),
                t.reduce_motion || f.content == 0.,
                now,
            );
            let moving = surface.moving
                || sidebar_surface.moving
                || drawer_surface.moving
                || dock_surface.moving
                || self.panel_frames.board.moving;
            self.panel_frames.schedule(moving, frame_start, window, cx);
            let sidebar_w = self.layout.expanded_sidebar_width(w);
            let collapsed_left =
                sidebar::activity_bar::collapsed_left_inset(self.settings.activity_sidebar, GAP);
            let visible_left = if sidebar_surface.visible {
                (collapsed_left + sidebar_surface.progress * (sidebar_w - collapsed_left)).round()
            } else {
                collapsed_left
            };
            let sidebar_settled_open = sidebar_surface.visible && !sidebar_surface.moving;
            self.sidebar_glide.title_shift = if sidebar_surface.moving {
                let closed = self.header_left_padding(true, 20.);
                let travel = sidebar_w + 20. - collapsed_left - closed;
                let end = if sidebar_surface.closing { 0. } else { 1. };
                ((sidebar_surface.progress - end) * travel).round()
            } else {
                0.
            };
            if sidebar_surface.visible {
                root = root.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(sidebar_w))
                        .when(!sidebar_surface.closing, |d| {
                            d.track_focus(&sidebar_focus).tab_stop(false)
                        })
                        .child(
                            self.panel_frames
                                .sidebar(moving, sidebar_surface.moving, cx),
                        )
                        // Keep the sidebar's paint bounds and mask stable. Cover the
                        // unrevealed rows so they cannot receive pointer events.
                        .when(sidebar_surface.moving, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(t.c("bg-sidebar").opacity(1. - sidebar_surface.opacity)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .left(px(visible_left))
                                    .bg(t.c("bg-sidebar"))
                                    .occlude(),
                            )
                        })
                        .when(sidebar_surface.closing, |d| {
                            d.child(div().absolute().inset_0().occlude())
                        }),
                );
            } else if self.settings.activity_sidebar && !drawer_surface.visible {
                root = root.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(sidebar::activity_bar::ACTIVITY_BAR_COLUMN_WIDTH))
                        .child(self.render_collapsed_activity_bar(TITLE_ROW, window, cx)),
                );
            }
            // Keep the chat behind a covering panel until its fade-in is complete.
            let covered = f.content == 0. && surface.moving && surface.opacity < 1.;
            let main_width = if covered { held.panel } else { f.content };
            if main_width > 0. {
                let sidebar_delta = visible_left - f.left;
                let radius = crate::settings::themes::radius("radius-card", 12.);
                let right_wing = surface.wing;
                if right_wing > 0. {
                    let wing_left = f.left + f.content - 18.;
                    root = root.child(
                        div()
                            .absolute()
                            .top(px(SHEET_TOP))
                            .left(px(wing_left))
                            .h(px((f.height - SHEET_TOP).max(0.)))
                            .w(px(right_wing + 18.))
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .rounded(px(radius)),
                    );
                }
                let main = self.main_sheet(main_width, f.height, dock_surface, window, cx);
                let main_clip_w = (main_width - sidebar_delta - surface.clip).max(0.);
                // Anchor the sheets at their final right edge. Only the mask and
                // the narrow strip beyond their left corners follow the sidebar.
                root = root.child(
                    div()
                        .absolute()
                        .left(px(visible_left))
                        .top_0()
                        .w(px(main_clip_w))
                        .h(px(f.height))
                        .overflow_hidden()
                        .when(sidebar_delta < 0., |clip| {
                            clip.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(SHEET_TOP))
                                    .bottom_0()
                                    .w(px(radius - sidebar_delta))
                                    .rounded_l(px(radius))
                                    .border_l_1()
                                    .border_t_1()
                                    .border_b_1()
                                    .border_color(t.c("border-subtle"))
                                    .bg(t.c("bg-app")),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(-sidebar_delta))
                                .w(px(main_width))
                                .h_full()
                                .child(main)
                                .when(covered, |d| d.child(div().absolute().inset_0().occlude())),
                        )
                        .when(sidebar_delta < 0., |clip| {
                            clip.child(
                                div()
                                    .absolute()
                                    .left(px(-sidebar_delta))
                                    .top(px(SHEET_TOP))
                                    .bottom_0()
                                    .w(px(radius))
                                    .border_t_1()
                                    .border_b_1()
                                    .border_color(t.c("border-subtle"))
                                    .bg(t.c("bg-app")),
                            )
                        })
                        .when(sidebar_delta > 0., |clip| {
                            clip.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(SHEET_TOP))
                                    .bottom_0()
                                    .w(px(1.))
                                    .bg(t.c("border-subtle")),
                            )
                        }),
                );
            }
            if let Some(pane) = surface.pane {
                let cornered_panel =
                    (self.layout.collapsed || self.layout.narrow) && f.content == 0.;
                let panel = self.side_sheet(
                    pane,
                    held.panel,
                    f.height,
                    HeaderEdges {
                        cornered: cornered_panel,
                        captioned: HAS_CAPTION_BUTTONS,
                    },
                    window,
                    cx,
                );
                let panel_w = if f.content == 0. && sidebar_surface.moving {
                    (w - visible_left - GAP).max(0.)
                } else {
                    held.panel
                };
                root = root.child(
                    div()
                        .absolute()
                        .top_0()
                        .right(px(GAP - surface.offset))
                        .w(px(panel_w))
                        .h(px(f.height))
                        .overflow_hidden()
                        .opacity(surface.opacity)
                        .child(div().w(px(held.panel)).h_full().child(panel))
                        .when(surface.closing, |d| {
                            d.child(div().absolute().inset_0().occlude())
                        }),
                );
                if f.content > 0. && !surface.moving && !sidebar_surface.moving {
                    root = root.child(self.divider(Divider::Panel, w - f.panel - GAP * 1.5, cx));
                }
            }
            if sidebar_settled_open {
                root = root.child(self.divider(Divider::Sidebar, f.left, cx));
            }
            if !sidebar_settled_open && !self.sidebar.peek.visible() && !drawer_surface.visible {
                root = root.child(
                    row()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h(px(TITLE_ROW))
                        .pl(px(if cfg!(target_os = "macos") { 92. } else { 8. }))
                        .child(self.render_corner(cx)),
                );
            }
            if self.sidebar.peek.visible() {
                root = root.child(self.floating_sidebar(window, cx));
            }
            if drawer_surface.visible {
                let drawer_w = sidebar::activity_bar::drawer_width_for_style(
                    self.settings.activity_sidebar,
                    w,
                    self.layout.sidebar,
                );
                let top = narrow::drawer_top(BAND);
                let drawer_x = -(drawer_w + 24.) * (1. - drawer_surface.progress);
                root = root
                    .child(
                        div()
                            .absolute()
                            .top(px(top))
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .id("drawer-shade")
                            .occlude()
                            .bg(t.c("shell-scrim"))
                            .opacity(drawer_surface.opacity)
                            .when(!drawer_surface.closing, |d| {
                                d.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.dismiss(window, cx);
                                    }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("sidebar-drawer")
                            .absolute()
                            .left(px(drawer_x))
                            .top(px(top))
                            .bottom_0()
                            .w(px(drawer_w))
                            .occlude()
                            .when(!drawer_surface.closing, |d| d.track_focus(&sidebar_focus))
                            .bg(t.c("bg-sidebar"))
                            .rounded_r(px(18.))
                            .when(top > 0., |el| {
                                el.border_t_1()
                                    .border_r_1()
                                    .border_color(t.c("border-subtle"))
                                    .rounded_tr(px(12.))
                            })
                            .overflow_hidden()
                            .shadow_lg()
                            .child(self.render_sidebar(window, cx))
                            .when(drawer_surface.closing, |d| {
                                d.child(div().absolute().inset_0().occlude())
                            }),
                    );
            }
            if let Some(branch) = self.branch_tray_popup(w, h, window, cx) {
                block_surfaces = true;
                root = root.child(branch);
            }
            if let Some(panel) = self.render_session_browser_panel(w, h, window, cx) {
                block_surfaces = true;
                root = root.child(panel);
            }
            // Interactive notices stay behind dialogs and confirmation surfaces.
            if let Some(panel) = self.render_tray_panel(w, h, cx) {
                block_surfaces = true;
                root = root.child(panel);
            }
            if let Some(notice) = self.render_foreground_notice(w, cx) {
                root = root.child(notice);
            }
            if let Some(toast) = self.render_archive_undo_toast(w, cx) {
                root = root.child(toast);
            }
            if let Some(overlay) = self.overlay {
                root = root.child(self.render_overlay(overlay, w, h, window, cx));
            }
            if let Some(prompt) = self.render_ui_view_prompt_banner(cx) {
                block_surfaces = true;
                root = root.child(
                    div()
                        .absolute()
                        .right(px(16.))
                        .bottom(px(52.))
                        .w(px((w - 32.).clamp(212., 430.)))
                        .occlude()
                        .child(prompt),
                );
            }
            if let Some(ask) = self.render_project_add_overlay(cx) {
                block_surfaces = true;
                root = root.child(ask);
            }
            if self.overlay != Some(crate::actions::Overlay::Settings)
                && let Some(import) = self.migration_dialog_overlay(window, cx)
            {
                block_surfaces = true;
                root = root.child(import);
            }

            if let Some(dialog) =
                crate::settings::themes::secure_dialog(|| self.theme_package_dialog(w, h, cx))
            {
                block_surfaces = true;
                root = root.child(dialog);
            }
            if let Some(dialog) = crate::settings::themes::protected(|| {
                self.render_session_delete_dialog(w, h, window, cx)
            }) {
                block_surfaces = true;
                root = root.child(dialog);
            }
            if let Some(dialog) = self.render_session_controls_dialog(cx) {
                block_surfaces = true;
                root = root.child(dialog);
            }
            if let Some(dialog) = self.render_turn_undo_dialog(w, h, cx) {
                block_surfaces = true;
                root = root.child(dialog);
            }
            if let Some(prompt) = crate::settings::themes::protected(|| self.link_dialog(cx)) {
                block_surfaces = true;
                root = root.child(prompt);
            }
            if let Some(dialog) = self.render_edit_project_dialog(w, h, window, cx) {
                block_surfaces = true;
                root = root.child(dialog);
            }
            if let Some(picker) = self.render_remote_folder_picker(w, h, cx) {
                block_surfaces = true;
                root = root.child(picker);
            }
            if let Some(prompt) =
                crate::settings::themes::protected(|| self.render_hosting_prompt(w, h, window, cx))
            {
                block_surfaces = true;
                root = root.child(prompt);
            }
        }
        if self.onboarding.is_some() {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .child(self.render_onboarding(w, h, window, cx)),
            );
            if HAS_CAPTION_BUTTONS {
                root = root.child(self.onboarding_title_bar(window, cx));
            }
        }
        if let Some(dialog) = self.render_ssh_sign_in_modal(cx) {
            block_surfaces = true;
            root = root.child(dialog);
        }
        if let Some(modal) = self.render_live_bot_avatar_crop_modal(cx) {
            block_surfaces = true;
            root = root.child(modal);
        }
        if HAS_CAPTION_BUTTONS
            && self.onboarding.is_none()
            && self.overlay != Some(crate::actions::Overlay::ImagePreview)
        {
            root = root.child(self.window_caption_controls(window, cx));
        }
        if let Some(bar) = self.render_computer_control_bar(w, cx) {
            root = root.child(bar);
        }
        if let Some(indicator) = self.render_live_sharing_indicator(w, cx) {
            root = root.child(indicator);
        }
        if let Some(hint) = self.render_quit_hint() {
            root = root.child(hint);
        }
        if let Some(text) = self.toast.as_ref() {
            root = root.child(
                row()
                    .absolute()
                    .bottom(px(32.))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .child(
                        div()
                            .rounded(px(12.))
                            .bg(t.c("fill-ink"))
                            .text_color(t.c("shell-on-ink"))
                            .max_w(px((w - 64.).min(520.)))
                            .px(px(14.))
                            .py(px(9.))
                            .shadow_md()
                            .when(self.page == Page::Artifacts, |el| {
                                el.when_some(
                                    self.live_artifacts.frame.inline_surface(),
                                    |el, surface| el.relative().child(surface.overlay(12., false)),
                                )
                            })
                            .child(text.clone()),
                    ),
            );
        }
        #[cfg(feature = "visual-tests")]
        if let Some(sample) = crate::visual_tests::paint_sample(self, cx) {
            root = root.child(sample);
        }
        root = root.children(self.startup_exit(window, cx));
        block_surfaces |= self.header_popup.finish_frame(block_surfaces);
        #[cfg(not(windows))]
        let _ = block_surfaces;
        #[cfg(windows)]
        {
            root = root.child(crate::inline_surface::finish_frame(block_surfaces));
        }
        if let Some((banner, _)) = recovery {
            col()
                .size_full()
                .child(banner)
                .child(root.h(px(h)))
                .into_any_element()
        } else {
            root.into_any_element()
        }
    }
}

impl Workbench {
    fn sync_sidebar_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        let hidden = self.sync_sidebar_visibility(cx);
        let was_open = self.layout.drawer_was_open;
        let is_open = self.layout.drawer;
        self.layout.drawer_was_open = is_open;
        let sidebar_focus = self
            .layout
            .sidebar_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        // The previous frame still knows which control owns focus, including a
        // project button about to disappear when the window becomes narrow.
        let focus_in_sidebar = sidebar_focus.contains_focused(window, cx);
        let window_unfocused = window.focused(cx).is_none();
        let blocked = self.overlay.is_some()
            || self.onboarding.is_some()
            || self.links.showing()
            || self.turn_undo_blocking_chat();
        match narrow::drawer_focus_transition(
            was_open || (hidden && focus_in_sidebar),
            is_open,
            focus_in_sidebar,
            window_unfocused,
            blocked,
        ) {
            narrow::DrawerFocusAction::FocusDrawer => sidebar_focus.focus(window, cx),
            narrow::DrawerFocusAction::RestorePage => {
                if self.page == Page::Chat && self.panel_covers_chat(window) {
                    self.focus_panel(window, cx);
                } else if self.page == Page::Chat {
                    self.composer.focus(window, cx);
                } else {
                    self.focus.focus(window, cx);
                }
            }
            narrow::DrawerFocusAction::None => {}
        }
        sidebar_focus
    }

    fn onboarding_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        row()
            .id("onboarding-title-bar")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TITLE_ROW))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .children(self.caption_button_elements(window, cx))
    }

    fn window_caption_controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        row()
            .id("window-caption-controls")
            .absolute()
            .top_0()
            .right_0()
            .h(px(TITLE_ROW))
            .children(self.caption_button_elements(window, cx))
    }

    fn caption_button_elements(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = self.theme;
        [
            (
                "min",
                WindowControlArea::Min,
                IconName::WindowMinimize,
                t.tr("Minimize", "最小化"),
            ),
            (
                "max",
                WindowControlArea::Max,
                if window.is_maximized() {
                    IconName::WindowRestore
                } else {
                    IconName::WindowMaximize
                },
                t.tr("Maximize or restore", "最大化或还原"),
            ),
            (
                "close",
                WindowControlArea::Close,
                IconName::WindowClose,
                t.tr("Close", "关闭"),
            ),
        ]
        .into_iter()
        .map(|(id, area, mark, label)| {
            row()
                .id(id)
                .h_full()
                .w(px(46.))
                .justify_center()
                .role(gpui::Role::Button)
                .aria_label(label)
                .hover(move |s| {
                    if area == WindowControlArea::Close {
                        s.bg(t.c("shell-danger")).text_color(t.c("shell-on-ink"))
                    } else {
                        s.bg(t.c("shell-select"))
                    }
                })
                .when(cfg!(target_os = "windows"), |s| s.window_control_area(area))
                .when(!cfg!(target_os = "windows"), |s| {
                    s.on_click(cx.listener(move |this, _, window, cx| match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        WindowControlArea::Close => {
                            if this.can_close_window(window, cx) {
                                window.remove_window();
                            }
                        }
                        WindowControlArea::Drag => unreachable!(),
                    }))
                })
                .child(Icon::new(mark).with_size(px(12.)))
                .into_any_element()
        })
        .collect()
    }

    pub(crate) fn header_left_padding(&self, cornered: bool, base: f32) -> f32 {
        if !cornered {
            return base;
        }
        let sheet_left =
            sidebar::activity_bar::collapsed_left_inset(self.settings.activity_sidebar, GAP);
        (self.corner_controls_right_x() + 12. - sheet_left).max(base)
    }

    fn page_head(&self, cornered: bool, captioned: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (glyph, title): (&'static str, gpui::SharedString) = if self.page == Page::PluginView {
            let active = self
                .sidebar
                .plugins
                .active_page_key
                .as_deref()
                .and_then(|key| {
                    self.plugin_slots("sidebar.page")
                        .find(|entry| entry.key == key)
                });
            match active {
                Some(entry) => (
                    sidebar::plugins::plugin_icon_glyph(entry.icon.as_deref()),
                    entry.title.clone().into(),
                ),
                None => (
                    sidebar::page_icon(self.page),
                    sidebar::page_label(self.page, t).into(),
                ),
            }
        } else {
            (
                sidebar::page_icon(self.page),
                sidebar::page_label(self.page, t).into(),
            )
        };
        row()
            .id("page-head")
            .h(px(HEADER))
            .flex_shrink_0()
            .min_w_0()
            .gap(px(8.))
            .pl(px(self.header_left_padding(cornered, 20.)))
            .ml(px(self.sidebar_glide.title_shift))
            .pr(px(12.))
            .child(
                row()
                    .min_w_0()
                    .gap(px(8.))
                    .text_size(px(t.ui))
                    .font_weight(ui::text_medium(&title))
                    .text_color(t.c("shell-ink"))
                    .child(icon(glyph, 16., t.c("shell-ink")))
                    .child(div().min_w_0().truncate().child(title)),
            )
            .when(
                self.page == Page::Marketplace && self.workspace_includes_local(),
                |el| el.children(self.market_add_button(cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(12.))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(self.page == Page::Usage, |el| {
                el.child(self.usage_header_actions(cx))
            })
            .when(captioned, |el| {
                el.child(div().w(px(CAPTION_ROOM)).flex_shrink_0())
            })
            .into_any_element()
    }

    #[cfg(windows)]
    pub(crate) fn toggle_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
        };
        let pin = !self.sidebar.window_pinned;
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            let order = if pin { HWND_TOPMOST } else { HWND_NOTOPMOST };
            // The window and its handle are borrowed on the owning thread for the duration of this call.
            let ok = unsafe {
                SetWindowPos(
                    handle.hwnd.get() as _,
                    order,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            if ok != 0 {
                self.sidebar.window_pinned = pin;
                if self.settings.always_on_top != pin {
                    self.settings.always_on_top = pin;
                    self.sync_live_settings(cx);
                }
                cx.notify();
                return;
            }
        }
        self.notice(
            self.theme
                .tr("Could not change window order.", "无法更改窗口置顶状态。"),
            cx,
        );
    }

    #[cfg(not(windows))]
    pub(crate) fn toggle_pin(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "Window pinning is available on Windows in this preview.",
                "此预览版目前仅在 Windows 支持窗口置顶。",
            ),
            cx,
        );
    }

    fn main_sheet(
        &mut self,
        width: f32,
        height: f32,
        dock_surface: glide::RevealSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.page == Page::Chat {
            if dock_surface.visible {
                return self.render_chat_with_bottom_terminal(
                    width,
                    height,
                    dock_surface,
                    window,
                    cx,
                );
            }
            return self.session_area(width, height, window, cx);
        }
        let cornered = self.layout.collapsed || self.layout.narrow;
        let head = if self.page == Page::Artifacts
            && self.live.is_some()
            && self.workspace_includes_local()
            && self.live_artifacts.selected_id.is_some()
        {
            self.artifact_viewer_header(width, self.sidebar_glide.title_shift, cx)
        } else {
            self.page_head(cornered, HAS_CAPTION_BUTTONS, cx)
        };
        let (width, height) = ((width - 2.).max(0.), (height - HEADER - 2.).max(0.));
        let t = self.theme;
        let kind = match self.page {
            Page::Marketplace => "plugins",
            Page::Routines => "routines",
            Page::Bots => "bots",
            Page::Artifacts => "artifacts",
            Page::Overview => "tasks",
            _ => "",
        };
        let members = self
            .prepare_workspace_index(kind, "", cx)
            .and_then(|_| self.render_workspace_index(kind, "", cx));
        let (members, height) = if let Some(items) = members {
            let local = self.workspace_includes_local();
            let space = if local {
                (height * 0.23).min(160.)
            } else {
                height
            };
            let panel = div()
                .id("workspace-page-members")
                .h(px(space))
                .w_full()
                .overflow_y_scroll()
                .p(px(12.))
                .child(items);
            if !local {
                return headed_sheet(t, head, panel, false).into_any_element();
            }
            (Some(panel), height - space)
        } else {
            (None, height)
        };
        let content = match self.page {
            Page::Marketplace | Page::Routines => {
                self.render_catalog(self.page, width, height, window, cx)
            }
            Page::PluginView => self.render_standalone_plugin_view_page(width, height, window, cx),
            _ => self.render_page(self.page, width, height, window, cx),
        };
        let body = col()
            .size_full()
            .children(members)
            .child(div().relative().flex_1().min_h_0().w_full().child(content));
        headed_sheet(t, head, body, false).into_any_element()
    }

    pub(crate) fn session_header(
        &self,
        index: usize,
        width: f32,
        leftmost: bool,
        captioned: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let focused = index == self.active;
        let renaming = self.overlay == Some(crate::actions::Overlay::Rename(index, true));
        let session = &self.sessions[index];
        let cornered = leftmost && (self.layout.collapsed || self.layout.narrow);
        let left_pad = self.header_left_padding(cornered, if width < 480. { 14. } else { 20. });
        let right_pad = header_right_padding(captioned);
        let mut head = row()
            .h(px(HEADER))
            .flex_shrink_0()
            .gap(px(6.))
            .when(leftmost, |d| d.ml(px(self.sidebar_glide.title_shift)))
            .pl(px(left_pad))
            .pr(px(right_pad));
        if let Some(live) = &self.live {
            if let Some(code) = self.live_reason(index) {
                let failed = live.error.is_some()
                    || session.live.error.is_some()
                    || matches!(code, "auth_required" | "session_failed");
                let status = crate::host::live::label(code, t);
                head = head.child(
                    row()
                        .id("local-service-status")
                        .gap(px(6.))
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c(if failed { "danger" } else { "text-secondary" }))
                        .child(
                            div()
                                .id("local-service-label")
                                .role(gpui::Role::Status)
                                .aria_label(status)
                                .truncate()
                                .child(status),
                        )
                        .when(failed, |d| {
                            if let Some(epoch) = session.failed_turn_epoch() {
                                let label = t.tr("Retry failed turn", "重试失败的任务");
                                return d.child(
                                    button("live-retry-turn", "RefreshIcon", label, t)
                                        .w_auto()
                                        .px(px(6.))
                                        .gap(px(4.))
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.send_host_for(
                                                index,
                                                crate::host::Request::Retry { epoch },
                                                cx,
                                            );
                                        })),
                                );
                            }
                            let retry = if live.error.is_some() {
                                t.tr("Reconnect", "重新连接")
                            } else {
                                t.tr("Retry", "重试")
                            };
                            d.child(
                                button("live-retry", "RefreshIcon", retry, t)
                                    .flex_shrink_0()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.retry_live(index, window, cx);
                                    })),
                            )
                        })
                        .tooltip(move |window, cx| Tooltip::new(status).build(window, cx)),
                );
            }
        } else if self.host.as_ref().is_some_and(|h| h.disconnected()) {
            head = head.child(t.tr(
                "Test host disconnected. Restart the preview.",
                "测试主机已断开，请重新启动预览。",
            ));
        } else if self.host.as_ref().is_some_and(|h| !h.ready) {
            head = head.child(t.tr("Waiting for the test host…", "正在等待测试主机…"));
        }
        let room = width - left_pad - right_pad;
        let mut context = None;
        if !session.is_draft()
            && (self.live.is_some() || self.host.as_ref().is_none_or(|h| h.ready))
        {
            let source = self.session_source_link(index, width, cx);
            let parent = self.parent_session(index).filter(|_| source.is_none());
            context = self.header_context(
                index,
                room,
                source.is_some() || parent.is_some(),
                window,
                cx,
            );
            if let Some(parent) = parent {
                let title = self.sessions[parent].title.clone();
                let tip = format!("{} · {title}", t.tr("Parent session", "父会话"));
                head = head.child(
                    ui::test_target(row(), "header-parent")
                        .id(("header-parent", index))
                        .role(gpui::Role::Button)
                        .aria_label(tip.clone())
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .gap(px(5.))
                        .px(px(5.))
                        .min_w_0()
                        .max_w(px(136. * t.ui_scale()))
                        .h(px(26. * t.ui_scale()))
                        .rounded(px(7.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-secondary"))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                        .when(room > 480., |d| {
                            d.child(div().min_w_0().truncate().child(title))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.parent_session(index) == Some(parent) {
                                this.focus_split(index, window, cx);
                                this.open_session(parent, window, cx);
                            }
                        })),
                );
            }
            let fill = ui::motion::GlideFill::default();
            let more_open = matches!(self.overlay, Some(crate::actions::Overlay::SessionMore(id, _)) if id == index);
            let editable = session.live.source.origin.as_deref() != Some("bot_work")
                && self.session_change_blocker(index).is_none();
            let name = if renaming {
                let measure = |text: gpui::SharedString| {
                    let mut run = window.text_style().to_run(text.len());
                    run.font = self.settings.ui_font();
                    run.font.weight = ui::text_medium(&text);
                    window
                        .text_system()
                        .shape_line(text, px(t.ui), &[run], None)
                        .width
                };
                let original = measure(session.title.clone().into());
                let editing = measure(self.query.read(cx).value());
                div()
                    .min_w_0()
                    .mx(px(-4.))
                    .w((original.max(editing) + px(10.)).max(px(36.)))
                    .child(self.session_title_field(true, cx))
                    .into_any_element()
            } else {
                let label = if session.live.regenerating() {
                    t.tr("Regenerating title…", "正在重新生成标题…").to_owned()
                } else {
                    session.title.clone()
                };
                let tip = label.clone();
                ui::test_target(row(), "session-title-name")
                    .id("session-title-name")
                    .min_w_0()
                    .relative()
                    .h(px(26. * t.ui_scale()))
                    .mx(px(-4.))
                    .px(px(4.))
                    .rounded(px(7.))
                    .text_color(t.c(if focused {
                        "thread-ink"
                    } else {
                        "thread-quiet"
                    }))
                    .font_weight(ui::text_medium(&label))
                    .hover(|s| s.text_color(t.c("shell-ink")))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .when(editable, |d| {
                        d.role(gpui::Role::Button)
                            .aria_label(t.tr("Rename session", "重命名会话"))
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_hover(cx.listener(move |this, &over, _, cx| {
                                this.hover_header(index, "session-title-name", over, cx);
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.focus_split(index, window, cx);
                                if this.active == index
                                    && this.session_change_blocker(index).is_none()
                                {
                                    this.rename_session(index, true, window, cx);
                                }
                            }))
                    })
                    .child(div().min_w_0().truncate().child(label))
                    .when(
                        editable && self.header_hover == Some((index, "session-title-name")),
                        |d| d.child(fill.target()),
                    )
                    .into_any_element()
            };
            head = head
                .children(source)
                .child(
                    row()
                        .id("session-title")
                        .relative()
                        .min_w_0()
                        .gap(px(6.))
                        .child(fill.layer(ui::motion::Fill::Title, t))
                        .cursor_pointer()
                        .when(!renaming, |d| {
                            d.on_drag(crate::split::SessionDrag(index), self.session_drag(index))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_split(index, window, cx)
                        }))
                        .child(icon(
                            session.agent,
                            16.,
                            sidebar::agent_mark_color(session.agent, t),
                        ))
                        .child(name),
                )
                .child(
                    tool_button("session-more", t.tr("More", "更多"), t)
                        .group("session-more")
                        .relative()
                        .aria_expanded(more_open)
                        .rounded(px(6.))
                        .size(px(22. * t.ui_scale()))
                        .when(more_open, |d| d.bg(t.c("bg-hover")))
                        .child(
                            icon(
                                "ArrowDown01Icon",
                                12.,
                                t.c(if more_open {
                                    "shell-ink"
                                } else {
                                    "shell-faint"
                                }),
                            )
                            .group_hover("session-more", |s| s.text_color(t.c("shell-ink"))),
                        )
                        .on_hover(cx.listener(move |this, &over, _, cx| {
                            this.hover_header(index, "session-more", over, cx);
                        }))
                        .when(
                            !more_open && self.header_hover == Some((index, "session-more")),
                            |d| d.child(fill.target()),
                        )
                        .on_click(cx.listener(move |this, event, window, cx| {
                            this.session_more(index, event, window, cx)
                        })),
                );
        }
        head = head.child(
            div()
                .min_w(px(if room >= 260. { 48. } else { 12. }))
                .flex_1()
                .h_full()
                .when(focused, |bar| {
                    bar.window_control_area(WindowControlArea::Drag)
                })
                .when(!focused, |bar| {
                    bar.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| this.focus_split(index, window, cx)),
                    )
                }),
        );
        #[cfg(feature = "visual-tests")]
        let after_more = 2 + usize::from(context.is_some());
        head = head
            .children(context)
            .child(self.session_header_tools(index, room, cx));
        #[cfg(feature = "visual-tests")]
        let head = if focused && !session.messages.is_empty() {
            head.on_children_prepainted(move |bounds, _, _| {
                if let Some(rect) = bounds.iter().rev().nth(after_more) {
                    crate::visual_tests::split::record_more(*rect);
                }
            })
        } else {
            head
        };
        head.into_any_element()
    }

    fn hover_header(&mut self, index: usize, id: &'static str, over: bool, cx: &mut Context<Self>) {
        let key = (index, id);
        if over || self.header_hover == Some(key) {
            self.header_hover = over.then_some(key);
            cx.notify();
        }
    }

    pub(crate) fn session_header_tools(
        &self,
        index: usize,
        room: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let session = &self.sessions[index];
        let pane = (index == self.active).then_some(self.pane).flatten();
        let split = self.split.is_split();
        let (slots, _) = self.header_tool_slots(index, room);
        let fill = ui::motion::GlideFill::default();
        let tool = |id: &'static str,
                    glyph: &'static str,
                    label: &'static str,
                    pressed: Option<bool>,
                    cx: &mut Context<Self>| {
            let selected = pressed == Some(true);
            let key = (index, id);
            let ink = if selected {
                "text-primary"
            } else {
                "pane-muted"
            };
            tool_button(id, label, t)
                .group("header-tool")
                .when_some(pressed, |d, value| d.aria_toggled(value.into()))
                .relative()
                .when(selected, |d| d.bg(t.c("bg-selected")))
                .active(|s| s.bg(t.c("bg-selected")))
                .on_hover(cx.listener(move |this, &over, _, cx| {
                    this.hover_header(index, id, over, cx);
                }))
                .child(
                    icon(glyph, 16., t.c(ink))
                        .group_hover("header-tool", |s| s.text_color(t.c("text-primary"))),
                )
                .when(self.header_hover == Some(key), |d| d.child(fill.target()))
        };
        let mut tools = row()
            .id(("header-tools", index))
            .relative()
            .flex_none()
            .gap(px(TOOL_GAP))
            .child(fill.layer(ui::motion::Fill::Rail, t));
        if !session.is_draft() || !session.project.is_empty() {
            let board = session.live.source.origin.as_deref() != Some("subagent")
                && !self.is_remote_workspace();
            if board && slots > 0 {
                tools = tools.child(
                    tool(
                        "session-board",
                        Pane::Board.icon(),
                        Pane::Board.label(t),
                        Some(self.board_is_open(index)),
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        this.toggle_board(None, window, cx);
                    })),
                );
            }
            if slots > usize::from(board) {
                tools = tools.child(
                    tool(
                        "show-files",
                        Pane::Files.icon(),
                        Pane::Files.label(t),
                        Some(pane == Some(Pane::Files)),
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        this.toggle_tab(Pane::Files, window, cx);
                    })),
                );
            }
        }
        if split {
            tools = tools.child(
                tool(
                    "close-pane",
                    "Cancel01Icon",
                    t.tr("Close pane", "关闭窗格"),
                    None,
                    cx,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.close_split(index, window, cx)),
                ),
            );
        }
        if pane.is_none() {
            tools = tools.child(
                tool(
                    "toggle-panel",
                    "SidebarRightIcon",
                    t.tr("Open side panel", "打开侧边面板"),
                    None,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_split(index, window, cx);
                    if this.pane.is_none() {
                        this.toggle_panel(window, cx);
                    }
                })),
            );
        }
        tools
    }

    pub(crate) fn chat(
        &mut self,
        index: usize,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let focused = self.active == index;
        let empty = self.sessions[index].is_draft();
        let float_surface = if focused {
            self.panel_frames.board
        } else {
            glide::RevealSurface::default()
        };
        let float_layout = float_surface
            .visible
            .then(|| floating_board::compute_layout(width, self.floating_board_width()))
            .flatten();
        let stage_width = float_layout
            .filter(|_| !float_surface.closing)
            .map_or(width, |fl| fl.thread_width);
        // The start screen has 24px side insets. Active turns reserve 32px for width grips.
        let insets = if empty { 48. } else { 64. };
        let available = (stage_width - insets - crate::thread::SCROLLBAR_GUTTER).max(1.);
        let column = if empty {
            available.min(672.)
        } else {
            self.layout
                .column(available, t.prose, self.settings.conversation_width == 2)
        };
        let mut available_height = height;
        let mut stage = col()
            .size_full()
            .min_h_0()
            .items_center()
            .pr(px(crate::thread::SCROLLBAR_GUTTER));
        let mut start_list_el = None;
        if empty {
            let top = (window.viewport_size().height.as_f32() * 0.22 - 8.)
                .max(56.)
                .min((height - 238.).max(0.));
            let text = self.greetings.heading(
                index,
                &self.sessions,
                self.live_account.greeting_name(),
                t,
                window,
                cx,
            );
            let (heading, title_height) =
                greeting::title(text, self.settings.ui_font(), column, t, window);
            available_height -= top + title_height + 30.;
            if focused {
                let extra = title_height - 34. * t.ui_scale();
                start_list_el = self.render_start_list(column, height - extra, top, window, cx);
            }
            if let Some(fl) = float_layout.filter(|fl| fl.overlay) {
                let headroom = top + title_height + 30.;
                let overlay = self.board_overlay(fl, float_surface, headroom, window, cx);
                stage = stage.child(
                    col()
                        .relative()
                        .w_full()
                        .h(px(headroom))
                        .flex_shrink_0()
                        .pt(px(top))
                        .items_center()
                        .child(heading)
                        .child(overlay),
                );
            } else {
                stage = stage.pt(px(top)).child(heading);
            }
        } else {
            available_height -= 24.;
            stage = stage.pb(px(24.));
            let page = self.older_page_state(index);
            if focused && (page.loading || page.error.is_some() || page.has_more) {
                available_height -= 28.;
                let bar = if page.loading {
                    let label = t.tr("Loading earlier messages…", "正在加载更早的消息…");
                    row()
                        .id("older")
                        .role(gpui::Role::Status)
                        .aria_label(label)
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(icon("Clock01Icon", 13., t.c("text-tertiary")))
                        .child(label)
                } else if let Some(err) = page.error.as_deref() {
                    let msg = crate::host::page_error_label(err, t);
                    let retry = t.tr("Retry", "重试");
                    row()
                        .id("older-error")
                        .role(gpui::Role::Alert)
                        .aria_label(msg)
                        .max_w(px(column))
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(8.))
                        .justify_center()
                        .text_size(px(12.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("danger"))
                                .child(msg),
                        )
                        .child(
                            row()
                                .id("older")
                                .role(gpui::Role::Button)
                                .aria_label(retry)
                                .h(px(22.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .flex_shrink_0()
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .text_size(px(12.))
                                .text_color(t.c("text-primary"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_older_page(index, cx);
                                }))
                                .child(retry),
                        )
                } else {
                    let label = t.tr("Load earlier messages", "加载更早的消息");
                    row()
                        .id("older")
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .justify_center()
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .active(|s| s.bg(t.c("bg-selected")))
                        .text_size(px(12.))
                        .text_color(t.c("control-on"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_older_page(index, cx);
                        }))
                        .child(label)
                };
                stage = stage.child(bar);
            }
            if focused && let Some(branches) = self.render_session_branch_bar(index, column, cx) {
                stage = stage.child(branches);
            }
            let mut thread = div()
                .id(("chat-thread-wrap", index))
                .relative()
                .min_h_0()
                .flex_1()
                .w_full()
                .when(focused, |el| {
                    el.on_scroll(cx.listener(move |this, event: &gpui::ScrollEvent, _, cx| {
                        let dy = match event.delta {
                            gpui::ScrollDelta::Lines(delta) => delta.y,
                            gpui::ScrollDelta::Pixels(delta) => delta.y.as_f32(),
                        };
                        if dy > 0.01 {
                            this.maybe_auto_load_older_page(index, cx);
                        }
                    }))
                })
                .children(self.settings.theme_background("thread", t, 0.))
                .when(focused, |el| el.child(self.wheel_zoom_capture_layer(cx)))
                .child(self.render_thread(index, column, window, cx));
            if focused {
                let rail = self.render_outline_rail(index, available, column, window, cx);
                if available > 480. {
                    if !rail.as_ref().is_some_and(|(_, compact)| *compact)
                        || self.layout.holding_left_grip(window)
                    {
                        thread = thread.child(self.column_edge(false, column, available, cx));
                    }
                    thread = thread.child(self.column_edge(true, column, available, cx));
                }
                if let Some((rail, _)) = rail {
                    thread = thread.child(rail);
                }
            }
            let overlay = float_layout
                .filter(|fl| fl.overlay)
                .map(|fl| self.board_overlay(fl, float_surface, height, window, cx));
            if focused && let Some(panel) = self.render_thread_insights(index, column, cx) {
                stage = stage.child(
                    div()
                        .relative()
                        .w_full()
                        .min_h_0()
                        .flex_1()
                        .child(
                            ui::test_target(div(), "thread-insights-region")
                                .mx_auto()
                                .w(px(column))
                                .h_full()
                                .overflow_hidden()
                                .child(panel),
                        )
                        .children(overlay),
                );
            } else {
                thread = thread.children(overlay);
                if focused
                    && let Some(find_bar) =
                        self.render_thread_find_bar(index, available, window, cx)
                {
                    thread = thread.child(find_bar);
                }
                stage = stage.child(thread);
            }
            if focused
                && let Some(suggestions) =
                    self.render_live_session_workflow_suggestions(index, column, cx)
            {
                stage = stage.child(
                    div()
                        .id(("session-workflow-suggestions", index))
                        .w(px(column))
                        .max_h(px((height * 0.32).max(96.)))
                        .overflow_y_scroll()
                        .child(suggestions),
                );
            }
            if focused && let Some(controls) = self.render_session_controls(index, column, cx) {
                stage = stage.child(
                    div()
                        .id(("session-controls", index))
                        .w(px(column))
                        .max_h(px((height * 0.28).max(80.)))
                        .overflow_y_scroll()
                        .child(controls),
                );
            }
        }
        let star_line_el = if empty && focused {
            let hidden = self.composer.has_pending_input(cx);
            self.star_line(hidden, cx)
        } else {
            None
        };
        let computer_banner =
            if focused && index == self.active && self.pane != Some(Pane::Computer) {
                self.render_computer_session_banner(column, cx)
            } else {
                None
            };
        let stage = stage
            .when_some(computer_banner, |el, banner| {
                el.child(div().w(px(column)).flex_shrink_0().pb(px(6.)).child(banner))
            })
            .child(col().w(px(column)).flex_shrink_0().child(if focused {
                self.render_composer(column, available_height.max(1.), window, cx)
                    .into_any_element()
            } else {
                self.render_secondary_composer(index, column, available_height.max(1.), window, cx)
            }))
            .when_some(start_list_el, |el, list| el.child(list))
            .when_some(star_line_el, |el, line| {
                el.child(
                    div()
                        .mt_auto()
                        .pb(px(14.))
                        .w(px(column))
                        .flex()
                        .justify_center()
                        .child(line),
                )
            });
        if let Some(fl) = float_layout.filter(|fl| !fl.overlay) {
            let card_h = (height - 24.).max(120.);
            let closed_room = (width - insets - crate::thread::SCROLLBAR_GUTTER).max(1.);
            let closed_column = if empty {
                closed_room.min(672.)
            } else {
                self.layout
                    .column(closed_room, t.prose, self.settings.conversation_width == 2)
            };
            let open_room = (fl.thread_width - insets - crate::thread::SCROLLBAR_GUTTER).max(1.);
            let open_column = if empty {
                open_room.min(672.)
            } else {
                self.layout
                    .column(open_room, t.prose, self.settings.conversation_width == 2)
            };
            // Shape the thread once at its destination width. Only its clip and
            // the distance between the two column origins change during a glide.
            let delta = ((closed_room - closed_column) - (open_room - open_column)) * 0.5;
            let (clip, shift, slide) = fl.offsets(width, delta, float_surface);
            let rail =
                self.render_floating_board_card(fl, card_h, float_surface.progress, window, cx);
            return div()
                .relative()
                .size_full()
                .min_h_0()
                .overflow_hidden()
                .child(ui::motion::Translate {
                    offset: gpui::point(px(clip), px(0.)),
                    child: div()
                        .w(px(width))
                        .h_full()
                        .overflow_hidden()
                        .child(ui::motion::Translate {
                            offset: gpui::point(px(shift), px(0.)),
                            child: div()
                                .w(px(stage_width))
                                .h_full()
                                .child(stage)
                                .into_any_element(),
                        })
                        .into_any_element(),
                })
                .child(
                    div()
                        .absolute()
                        .right(px(12.))
                        .top(px(12.))
                        .child(ui::motion::Translate {
                            offset: gpui::point(px(slide), px(0.)),
                            child: div()
                                .relative()
                                .opacity(float_surface.opacity)
                                .child(rail)
                                .when(!float_surface.moving, |d| d.child(self.board_grip(fl, cx)))
                                .when(float_surface.closing, |d| {
                                    d.child(div().absolute().inset_0().occlude())
                                })
                                .into_any_element(),
                        }),
                )
                .into_any_element();
        }
        if !self.split.is_split() && float_layout.is_none() {
            let shift = self.glide.column_shift(available, column);
            if shift != 0. {
                return ui::motion::Translate {
                    offset: gpui::point(px(shift), px(0.)),
                    child: stage.into_any_element(),
                }
                .into_any_element();
            }
        }
        stage.into_any_element()
    }

    fn side_sheet(
        &mut self,
        pane: Pane,
        width: f32,
        height: f32,
        edges: HeaderEdges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (w, h) = ((width - 2.).max(1.), (height - HEADER - 2.).max(1.));
        let content = self.render_pane_content(pane, w, h, window, cx);
        let focus = self
            .tab_strip
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        headed_sheet(
            t,
            self.tabs(pane, width, h, edges, window, cx),
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(content),
            false,
        )
        .child(
            div()
                .absolute()
                .top(px(HEADER))
                .left(px(1.))
                .right(px(1.))
                .h(px(1.))
                .bg(t.c("border-subtle")),
        )
        .track_focus(&focus)
        .capture_any_mouse_down(cx.listener(|this, _, _, _| {
            this.tab_strip.used = true;
            this.layout.bottom_terminal_used = false;
        }))
        .into_any_element()
    }
}

impl Pane {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Board => t.tr("Board", "看板"),
            Self::Browser => t.tr("Browser", "浏览器"),
            Self::Computer => t.tr("Computer", "电脑"),
            Self::Files => t.tr("Files", "文件"),
            Self::Git => "Git",
            Self::Diff => t.tr("Working changes", "工作区改动"),
            Self::Deck => t.tr("Q4 Retention Deck", "第四季度留存率演示文稿"),
            Self::Devices => t.tr("Mobile device", "移动设备"),
            Self::Terminal => t.tr("Terminal", "终端"),
            Self::SideChat => t.tr("Side chat", "侧聊"),
            Self::Swarm => "Swarm",
            Self::Requests => t.tr("Requests", "请求"),
            Self::Surfaces => t.tr("Open in side panel", "在侧边面板里打开"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
            Self::Plugin => t.tr("Plugin panel", "插件面板"),
        }
    }
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Board => "DashboardSquare02Icon",
            Self::Browser => "BrowserIcon",
            Self::Computer => "ComputerIcon",
            Self::Files => "Folder01Icon",
            Self::Git => "GitBranchIcon",
            Self::Diff => "GitCompareIcon",
            Self::Deck => "Presentation01Icon",
            Self::Devices => "ComputerPhoneSyncIcon",
            Self::Terminal => "ComputerTerminal01Icon",
            Self::SideChat => "BubbleChatQuestionIcon",
            Self::Swarm => "Share08Icon",
            Self::Requests => "Activity01Icon",
            Self::Artifacts => "StackStarIcon",
            Self::Surfaces => "SidebarRightIcon",
            Self::Plugin => "PuzzleIcon",
        }
    }
}
