//! Shared timing and geometry for workbench panel transitions.
use crate::{Pane, Workbench, layout::GAP};
use gpui::{AnyElement, Context, Entity, Render, StyleRefinement, WeakEntity, Window, prelude::*};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

// Keep the travel visible while the panel fades in, even on the first few frames.
const PANEL_EASE: [f32; 4] = [0.28, 0.42, 0.30, 1.];

#[derive(Default)]
struct FrameClock {
    pending: Cell<bool>,
    chat_change: Cell<Option<ChatChange>>,
    delay: Cell<Duration>,
}

impl FrameClock {
    fn sample(&self, now: Instant) -> Instant {
        now - self.delay.get()
    }

    fn finish_draw(&self, start: Instant, end: Instant, refresh: Duration) {
        // Count up to two refresh intervals per draw. A slow initial layout
        // must not consume most of the slide before the next frame can paint.
        let elapsed = end.saturating_duration_since(start);
        self.delay
            .set(self.delay.get() + elapsed.saturating_sub(refresh * 2));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ChatChange {
    Draft,
    Thread,
}

pub(crate) struct PanelFrames {
    clock: Entity<FrameClock>,
    chat_change: Option<ChatChange>,
    sidebar: Entity<SidebarView>,
    transcript: Entity<TranscriptView>,
    pub(super) board: RevealSurface,
}

impl Workbench {
    pub(crate) fn redraw_composer(&self, cx: &mut Context<Self>) {
        self.redraw_content(ChatChange::Draft, cx);
    }

    pub(crate) fn redraw_chat(&self, cx: &mut Context<Self>) {
        self.redraw_content(ChatChange::Thread, cx);
    }

    // The workbench reads the clock on every regular frame. Invalidate that
    // frame without also rebuilding every project and session in the sidebar.
    // A concurrent workbench notification still dirties the sidebar view.
    fn redraw_content(&self, change: ChatChange, cx: &mut Context<Self>) {
        if self.page != crate::Page::Chat
            || self.overlay.is_some()
            || self.onboarding.is_some()
            || self
                .live
                .as_ref()
                .is_some_and(|live| live.startup.is_some())
            || self.sidebar.has_popup()
            || self.sidebar.has_session_preview()
        {
            cx.notify();
            return;
        }
        let clock = &self.panel_frames.clock;
        // A stream delta or scroll in the same frame always wins over typing.
        let pending = &clock.read(cx).chat_change;
        if pending.get() != Some(ChatChange::Thread) {
            pending.set(Some(change));
        }
        gpui::App::notify(cx, clock.entity_id());
    }
}

impl PanelFrames {
    pub(crate) fn new(cx: &mut Context<Workbench>) -> Self {
        let owner = cx.entity();
        Self {
            clock: cx.new(|_| FrameClock::default()),
            chat_change: None,
            transcript: cx.new(|cx| {
                cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                TranscriptView {
                    owner: owner.downgrade(),
                    target: Cell::new(None),
                }
            }),
            sidebar: cx.new(|cx| {
                cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                SidebarView {
                    owner: owner.downgrade(),
                    moving: Cell::new(false),
                    hide_corner: Cell::new(false),
                }
            }),
            board: RevealSurface::default(),
        }
    }

    pub(super) fn sample(&mut self, now: Instant, cx: &gpui::App) -> Instant {
        let clock = self.clock.read(cx);
        self.chat_change = clock.chat_change.take();
        clock.sample(now)
    }

    pub(super) fn typing_transcript(
        &self,
        index: usize,
        column: f32,
        cx: &gpui::App,
    ) -> Option<AnyElement> {
        // Track the target on regular frames so the first edit can populate
        // the cache, even when switching sessions between bursts of typing.
        let target = Some((index, column));
        let previous = self.transcript.read(cx).target.replace(target);
        if self.chat_change != Some(ChatChange::Draft) || previous != target {
            return None;
        }
        // GPUI also checks the bounds and clip, including composer auto-growth.
        Some(
            self.transcript
                .clone()
                .cached(StyleRefinement::default().absolute().inset_0().size_full())
                .into_any_element(),
        )
    }

    pub(super) fn schedule(
        &self,
        moving: bool,
        start: Instant,
        window: &Window,
        cx: &mut gpui::App,
    ) {
        if !moving {
            self.clock.read(cx).delay.set(Duration::ZERO);
            return;
        }
        // Use the 60 Hz frame budget until the platform reports a display.
        let refresh = window
            .refresh_interval(cx)
            .unwrap_or(Duration::from_secs_f64(1. / 60.));
        let clock = self.clock.clone();
        cx.defer(move |cx| {
            clock
                .read(cx)
                .finish_draw(start, cx.background_executor().now(), refresh);
        });

        // Invalidate the window without notifying observers of workbench data.
        // Input or host updates can render again before the next refresh.
        if !self.clock.read(cx).pending.replace(true) {
            let clock = self.clock.clone();
            window.on_next_frame(move |_, cx| {
                clock.read(cx).pending.set(false);
                cx.notify(clock.entity_id());
            });
        }
    }

    pub(super) fn sidebar(&self, moving: bool, hide_corner: bool, cx: &gpui::App) -> AnyElement {
        // Reuse the sidebar through the final frame too, unless the title
        // controls need to move back inside it.
        let view = self.sidebar.read(cx);
        let was_moving = view.moving.replace(moving);
        let same_header = view.hide_corner.replace(hide_corner) == hide_corner;
        if (moving || was_moving || self.chat_change.is_some()) && same_header {
            self.sidebar
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element()
        } else {
            self.sidebar.clone().into_any_element()
        }
    }
}

struct TranscriptView {
    owner: WeakEntity<Workbench>,
    target: Cell<Option<(usize, f32)>>,
}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (index, column) = self.target.get().expect("mounted transcript has a target");
        self.owner
            .update(cx, |app, cx| {
                gpui::div()
                    .relative()
                    .size_full()
                    .child(app.render_thread(index, column, window, cx))
            })
            .expect("transcript belongs to a mounted workbench")
    }
}

struct SidebarView {
    owner: WeakEntity<Workbench>,
    moving: Cell<bool>,
    hide_corner: Cell<bool>,
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |app, cx| {
                app.render_sidebar_with_chrome(false, self.hide_corner.get(), window, cx)
                    .into_any_element()
            })
            .expect("sidebar belongs to a mounted workbench")
    }
}

const SPLIT_MS: f32 = 420.;
const OVERLAY_MS: f32 = 260.;

#[derive(Clone, Copy)]
struct Tween {
    start: Instant,
    open: bool,
    hidden: f32,
    opacity: f32,
    overlay: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Surface {
    pub pane: Option<Pane>,
    pub offset: f32,
    pub opacity: f32,
    pub closing: bool,
    pub moving: bool,
    pub wing: f32,
    pub clip: f32,
}

#[derive(Default)]
pub(crate) struct Glide {
    session: Option<usize>,
    held: Option<Pane>,
    shown: bool,
    tween: Option<Tween>,
    content_delta: f32,
}

// CSS cubic-bezier maps time on x to progress on y.
pub(crate) fn bezier(time: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    if time <= 0. || time >= 1. {
        return time.clamp(0., 1.);
    }
    let at = |t: f32, a, b| 3. * (1. - t).powi(2) * t * a + 3. * (1. - t) * t * t * b + t.powi(3);
    let (mut left, mut right) = (0., 1.);
    for _ in 0..16 {
        let t = (left + right) * 0.5;
        if at(t, x1, x2) < time {
            left = t;
        } else {
            right = t;
        }
    }
    at((left + right) * 0.5, y1, y2)
}

impl Tween {
    fn sample(self, now: Instant) -> (f32, f32, bool) {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.;
        let duration = if self.overlay { OVERLAY_MS } else { SPLIT_MS };
        let fade = if !self.open {
            200.
        } else if self.overlay {
            220.
        } else {
            260.
        };
        let position = bezier(ms / duration, PANEL_EASE);
        let alpha = bezier(ms / fade, [0.25, 0.1, 0.25, 1.]);
        let end = if self.open { 0. } else { 1. };
        (
            self.hidden + (end - self.hidden) * position,
            self.opacity + (1. - end - self.opacity) * alpha,
            ms >= duration,
        )
    }
}

impl Glide {
    pub(super) fn moving(&self) -> bool {
        self.tween.is_some()
    }

    pub(crate) fn held(&self) -> Option<Pane> {
        self.held
    }

    // The sheet lays out at the destination width. Follow its visible center
    // without moving a full-width editor beyond the sheet's clipping edge.
    pub(super) fn column_shift(&self, available: f32, column: f32) -> f32 {
        let margin = (available - column).max(0.);
        (self.content_delta.clamp(-margin, margin) * 0.5).round()
    }

    pub(super) fn update(
        &mut self,
        session: Option<usize>,
        pane: Option<Pane>,
        width: f32,
        overlay: bool,
        reduced: bool,
        now: Instant,
    ) -> Surface {
        self.content_delta = 0.;
        let open = pane.is_some();
        if reduced
            || self.session != session
            || session.is_none()
            || self.tween.is_some_and(|anim| anim.overlay != overlay)
            || open && self.shown && pane != self.held
        {
            self.tween = None;
            self.held = pane;
        } else if open != self.shown {
            let (hidden, opacity, _) = self.tween.map(|anim| anim.sample(now)).unwrap_or(if open {
                (1., 0., false)
            } else {
                (0., 1., false)
            });
            self.tween = Some(Tween {
                start: now,
                open,
                hidden,
                opacity,
                overlay,
            });
            self.held = pane.or(self.held);
        }
        self.session = session;
        self.shown = open;
        if let Some(anim) = self.tween {
            let (hidden, opacity, done) = anim.sample(now);
            if !done {
                let offset = hidden * if anim.overlay { 16. } else { width + GAP };
                if !anim.overlay {
                    self.content_delta = if open { offset } else { offset - width - GAP };
                }
                return Surface {
                    pane: self.held,
                    offset,
                    opacity,
                    closing: !open,
                    moving: true,
                    wing: if open && !overlay { offset } else { 0. },
                    clip: if !open && !overlay {
                        width + GAP - offset
                    } else {
                        0.
                    },
                };
            }
            self.held = pane;
            self.tween = None;
        }
        Surface {
            pane,
            opacity: 1.,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy)]
struct RevealTween {
    start: Instant,
    open: bool,
    from: f32,
    opacity: f32,
    duration: f32,
    fade: f32,
}

impl RevealTween {
    fn sample(self, now: Instant) -> (f32, f32, bool) {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.;
        let progress_ease = bezier(ms / self.duration, PANEL_EASE);
        let alpha_ease = bezier(ms / self.fade, [0.25, 0.1, 0.25, 1.]);
        let end = if self.open { 1. } else { 0. };
        (
            self.from + (end - self.from) * progress_ease,
            self.opacity + (end - self.opacity) * alpha_ease,
            ms >= self.duration,
        )
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RevealSurface {
    pub visible: bool,
    pub progress: f32,
    pub opacity: f32,
    pub closing: bool,
    pub moving: bool,
}

impl RevealSurface {
    fn settled(open: bool) -> Self {
        if open {
            Self {
                visible: true,
                progress: 1.,
                opacity: 1.,
                closing: false,
                moving: false,
            }
        } else {
            Self::default()
        }
    }
}

/// Animates desktop left-sidebar collapse/expand without reflowing inner views.
#[derive(Default)]
pub(crate) struct SidebarGlide {
    initialized: bool,
    open: bool,
    narrow: bool,
    tween: Option<RevealTween>,
    pub(super) title_shift: f32,
}

impl SidebarGlide {
    pub(crate) fn snap(&mut self, open: bool, narrow: bool) {
        self.initialized = true;
        self.open = open;
        self.narrow = narrow;
        self.tween = None;
    }

    pub(crate) fn update(
        &mut self,
        open: bool,
        narrow: bool,
        reduced: bool,
        now: Instant,
    ) -> RevealSurface {
        if !self.initialized || reduced || narrow || self.narrow != narrow {
            self.snap(open, narrow);
            return RevealSurface::settled(open && !narrow);
        }
        if open != self.open {
            let (from, opacity, _) = self.tween.map(|anim| anim.sample(now)).unwrap_or(if open {
                (0., 0., false)
            } else {
                (1., 1., false)
            });
            self.tween = Some(RevealTween {
                start: now,
                open,
                from,
                opacity,
                duration: 420.,
                fade: if open { 260. } else { 200. },
            });
            self.open = open;
        }
        if let Some(anim) = self.tween {
            let (progress, opacity, done) = anim.sample(now);
            if !done {
                return RevealSurface {
                    visible: true,
                    progress: progress.clamp(0., 1.),
                    opacity: opacity.clamp(0., 1.),
                    closing: !open,
                    moving: true,
                };
            }
            self.tween = None;
        }
        RevealSurface::settled(open)
    }
}

/// Animates narrow-window sidebar drawer open/close (slide + backdrop scrim).
#[derive(Default)]
pub(crate) struct DrawerGlide {
    initialized: bool,
    open: bool,
    tween: Option<RevealTween>,
}

impl DrawerGlide {
    pub(crate) fn update(
        &mut self,
        open: bool,
        narrow: bool,
        reduced: bool,
        now: Instant,
    ) -> RevealSurface {
        let target = open && narrow;
        if !self.initialized || reduced || !narrow {
            self.initialized = true;
            self.open = target;
            self.tween = None;
            return RevealSurface::settled(target);
        }
        if target != self.open {
            let (from, opacity, _) = self
                .tween
                .map(|anim| anim.sample(now))
                .unwrap_or(if target {
                    (0., 0., false)
                } else {
                    (1., 1., false)
                });
            self.tween = Some(RevealTween {
                start: now,
                open: target,
                from,
                opacity,
                duration: if target { 420. } else { 380. },
                fade: 300.,
            });
            self.open = target;
        }
        if let Some(anim) = self.tween {
            let (progress, opacity, done) = anim.sample(now);
            if !done {
                return RevealSurface {
                    visible: true,
                    progress: progress.clamp(0., 1.),
                    opacity: opacity.clamp(0., 1.),
                    closing: !target,
                    moving: true,
                };
            }
            self.tween = None;
        }
        RevealSurface::settled(target)
    }
}

/// Animates session-scoped panels (bottom terminal dock, floating board) on
/// open/close while snapping cleanly on session switches and reduced motion.
#[derive(Default)]
pub(crate) struct SessionRevealGlide {
    session: Option<usize>,
    open: bool,
    tween: Option<RevealTween>,
}

impl SessionRevealGlide {
    pub(super) fn update_board(
        &mut self,
        session: Option<usize>,
        open: bool,
        reduced: bool,
        now: Instant,
    ) -> RevealSurface {
        self.sample(session, open, reduced, now, true)
    }

    pub(crate) fn update(
        &mut self,
        session: Option<usize>,
        open: bool,
        reduced: bool,
        now: Instant,
    ) -> RevealSurface {
        self.sample(session, open, reduced, now, false)
    }

    fn sample(
        &mut self,
        session: Option<usize>,
        open: bool,
        reduced: bool,
        now: Instant,
        board: bool,
    ) -> RevealSurface {
        if reduced || session.is_none() || self.session != session {
            self.session = session;
            self.open = open;
            self.tween = None;
            return RevealSurface::settled(open);
        }
        if open != self.open {
            let (from, opacity, _) = self.tween.map(|anim| anim.sample(now)).unwrap_or(if open {
                (0., 0., false)
            } else {
                (1., 1., false)
            });
            self.tween = Some(RevealTween {
                start: now,
                open,
                from,
                opacity,
                duration: if board {
                    420.
                } else if open {
                    220.
                } else {
                    180.
                },
                fade: if board {
                    300.
                } else if open {
                    171.6
                } else {
                    153.
                },
            });
            self.open = open;
        }
        if let Some(anim) = self.tween {
            let (progress, opacity, done) = anim.sample(now);
            if !done {
                return RevealSurface {
                    visible: true,
                    progress: progress.clamp(0., 1.),
                    opacity: opacity.clamp(0., 1.),
                    closing: !open,
                    moving: true,
                };
            }
            self.tween = None;
        }
        RevealSurface::settled(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_layout_does_not_skip_the_start_of_a_slide() {
        let start = Instant::now();
        let clock = FrameClock::default();
        let at = |ms| start + Duration::from_millis(ms);
        let refresh = Duration::from_millis(16);
        clock.finish_draw(start, at(112), refresh);
        assert_eq!(clock.sample(at(112)), at(32));
        clock.finish_draw(at(112), at(120), refresh);
        assert_eq!(clock.sample(at(128)), at(48));
    }

    #[test]
    fn panels_share_a_gradual_start_at_both_refresh_rates() {
        for hz in [60, 120] {
            let start = Instant::now();
            let mut board = SessionRevealGlide::default();
            let mut side = Glide::default();
            board.update_board(Some(0), false, false, start);
            side.update(Some(0), None, 0., false, false, start);
            let mut last = 0.;
            for frame in 0..=hz / 3 {
                let now = start + Duration::from_secs_f32(frame as f32 / hz as f32);
                let pose = board.update_board(Some(0), true, false, now);
                let panel = side.update(Some(0), Some(Pane::Board), 480., false, false, now);
                assert!((pose.progress - (1. - panel.offset / 488.)).abs() < 0.001);
                // No single frame should consume more than a tenth of the travel at 60 Hz.
                assert!((0.0..=6. / hz as f32).contains(&(pose.progress - last)));
                last = pose.progress;
            }
            assert!(last > 0.9 && last < 1.);
        }
    }

    #[test]
    fn reverses_without_a_jump_and_releases_the_hidden_pane() {
        let mut g = Glide::default();
        let mut now = Instant::now();
        assert!(!g.update(Some(1), None, 0., false, false, now).moving);
        let open = g.update(Some(1), Some(Pane::Board), 480., false, false, now);
        assert_eq!(open.wing, 488.);
        assert_eq!(g.column_shift(1320., 720.), 244.);
        assert_eq!(g.column_shift(720., 720.), 0.);
        now += Duration::from_millis(60);
        let mid = g.update(Some(1), Some(Pane::Board), 480., false, false, now);
        assert!(mid.opacity > 0. && mid.opacity < 1.);
        assert!(mid.offset > 0. && mid.offset < open.offset);
        let center = 660. + g.column_shift(1320., 720.);
        let close = g.update(Some(1), None, 480., false, false, now);
        assert_eq!(center, 904. + g.column_shift(1808., 720.));
        assert_eq!(close.offset, mid.offset);
        assert_eq!(close.opacity, mid.opacity);
        assert!(close.closing);
        assert_eq!(close.pane, Some(Pane::Board));
        assert_eq!(close.clip + close.offset, 488.);
        now += Duration::from_millis(421);
        assert!(
            g.update(Some(1), None, 480., false, false, now)
                .pane
                .is_none()
        );
        assert!(g.held().is_none());
        assert_eq!(g.column_shift(1808., 720.), 0.);
    }

    #[test]
    fn snaps_on_tab_or_session_change_and_respects_reduced_motion() {
        let mut g = Glide::default();
        let now = Instant::now();
        assert!(
            !g.update(Some(0), Some(Pane::Deck), 648., false, false, now)
                .moving
        );
        assert!(
            !g.update(Some(0), Some(Pane::Files), 480., false, false, now)
                .moving
        );
        assert!(!g.update(Some(1), None, 0., false, false, now).moving);
        assert_eq!(
            g.update(Some(1), Some(Pane::Files), 600., true, false, now)
                .offset,
            16.
        );
        assert!(!g.update(Some(1), None, 600., true, true, now).moving);
        assert!(g.held().is_none());
    }

    #[test]
    fn sidebar_glide_snaps_on_mount_and_reverses_without_jump() {
        let mut g = SidebarGlide::default();
        let mut now = Instant::now();
        let init = g.update(true, false, false, now);
        assert!(init.visible && !init.moving && init.progress == 1.);

        let closing = g.update(false, false, false, now);
        assert!(closing.visible && closing.moving && closing.closing);
        now += Duration::from_millis(70);
        let mid = g.update(false, false, false, now);
        assert!(mid.progress > 0. && mid.progress < 1.);

        let reopen = g.update(true, false, false, now);
        assert!(!reopen.closing && reopen.moving);
        assert!((reopen.progress - mid.progress).abs() < 1e-4);

        now += Duration::from_millis(260);
        let faded = g.update(true, false, false, now);
        assert!(faded.moving && faded.opacity == 1. && faded.progress < 1.);
        now += Duration::from_millis(160);
        let done = g.update(true, false, false, now);
        assert!(done.visible && !done.moving && done.progress == 1.);
        g.update(false, false, false, now);
        let hidden = g.update(false, false, false, now + Duration::from_millis(200));
        assert!(hidden.moving && hidden.opacity == 0. && hidden.progress > 0.);
        assert!(!g.update(false, false, true, now).visible);
    }

    #[test]
    fn drawer_scrim_finishes_before_the_drawer_and_reverses_with_it() {
        let mut drawer = DrawerGlide::default();
        let now = Instant::now();
        let mut frame =
            |open, ms| drawer.update(open, true, false, now + Duration::from_millis(ms));
        frame(false, 0);
        frame(true, 0);
        let mid = frame(true, 300);
        assert!(mid.opacity == 1. && mid.moving && mid.progress < 1.);
        let reversed = frame(false, 300);
        assert_eq!(
            (mid.progress, mid.opacity),
            (reversed.progress, reversed.opacity)
        );
        assert_eq!(frame(false, 600).opacity, 0.);
        assert!(frame(false, 679).visible);
        assert!(!frame(false, 680).visible);
    }

    #[test]
    fn board_close_uses_the_current_pose_and_retains_content_for_420ms() {
        let mut board = SessionRevealGlide::default();
        let start = Instant::now();
        board.update_board(Some(4), false, false, start);
        assert!(board.update_board(Some(4), true, false, start).moving);
        let reversing = start + Duration::from_millis(105);
        let shown = board.update_board(Some(4), true, false, reversing);
        let close = board.update_board(Some(4), false, false, reversing);
        assert_eq!(close.progress, shown.progress);
        assert_eq!(close.opacity, shown.opacity);
        assert!(close.closing);
        let near = board.update_board(
            Some(4),
            false,
            false,
            reversing + Duration::from_millis(310),
        );
        assert!(near.visible && near.moving);
        assert!(
            !board
                .update_board(
                    Some(4),
                    false,
                    false,
                    reversing + Duration::from_millis(421)
                )
                .visible
        );
        let reduced =
            board.update_board(Some(4), true, true, reversing + Duration::from_millis(430));
        assert!(reduced.visible && !reduced.moving && reduced.progress == 1.);
    }

    #[test]
    fn drawer_and_session_glides_respect_reduced_motion_and_session_switch() {
        let mut drawer = DrawerGlide::default();
        let mut now = Instant::now();
        assert!(!drawer.update(false, true, false, now).visible);
        let open = drawer.update(true, true, false, now);
        assert!(open.visible && open.moving);
        now += Duration::from_millis(50);
        let close = drawer.update(false, true, false, now);
        assert!(close.visible && close.closing && close.moving);
        // Narrow -> wide snaps immediately.
        let wide = drawer.update(false, false, false, now);
        assert!(!wide.visible && !wide.moving);

        let mut dock = SessionRevealGlide::default();
        assert!(!dock.update(Some(0), false, false, now).moving);
        assert!(dock.update(Some(0), true, false, now).moving);
        // Switching sessions snaps instead of animating stale content.
        let switched = dock.update(Some(1), false, false, now);
        assert!(!switched.visible && !switched.moving);
        // Reduced motion snaps.
        let reduced = dock.update(Some(1), true, true, now);
        assert!(reduced.visible && !reduced.moving && reduced.progress == 1.);
    }
}
