//! New-session lighting is measured after layout and painted under the entire
//! stage. Each draft owns at most one pending frame, dropped with the view.
mod palette;
mod shader;

use crate::{
    Theme, Workbench,
    ui::{icon, row, test_target},
};
use gpui::{
    AnyElement, Bounds, Context, Corners, Div, PathBuilder, Pixels, RenderImage, Role, WeakEntity,
    Window, canvas, point, prelude::*, px, size,
};
use gpui_component::tooltip::Tooltip;
use palette::Palette;
use shader::{Light, Surface};
use std::{
    cell::Cell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

const FRAME: Duration = Duration::from_millis(32);
const QUIET: f32 = 0.55;

#[derive(Clone, Copy, PartialEq)]
struct Options {
    on: bool,
    quiet: bool,
    dark: bool,
    still: bool,
    paused: bool,
}

struct Motion {
    time: f32,
    open: f32,
    shown: f32,
    level: f32,
    pointer: [f32; 3],
    last: Option<Instant>,
}

fn ease(value: f32, target: f32, elapsed: f32, seconds: f32) -> f32 {
    let next = target + (value - target) * (-elapsed / seconds).exp();
    if (target - next).abs() < 0.002 {
        target
    } else {
        next
    }
}

impl Motion {
    fn new(quiet: bool) -> Self {
        Self {
            time: 40.,
            open: 0.,
            shown: 0.,
            level: if quiet { QUIET } else { 1. },
            pointer: [0.; 3],
            last: None,
        }
    }

    fn step(&mut self, options: Options, pointer: Option<[f32; 2]>, now: Instant) -> Light {
        let elapsed = self
            .last
            .map_or(FRAME, |last| now.saturating_duration_since(last))
            .as_secs_f32()
            .min(0.1);
        let target = if options.quiet { QUIET } else { 1. };
        let shown = if options.on { 1. } else { 0. };
        if options.still || options.paused {
            self.open = 1.;
            self.shown = shown;
            self.level = target;
            self.pointer[2] = 0.;
            self.last = None;
        } else {
            if self.shown == 0. && options.on {
                self.open = 0.;
                self.shown = 1.;
            }
            self.open = ease(self.open, 1., elapsed, 0.42);
            self.shown = ease(self.shown, shown, elapsed, 0.16);
            self.level = ease(self.level, target, elapsed, 0.45);
            if let Some([x, y]) = pointer {
                self.pointer[0] = x;
                self.pointer[1] = y;
            }
            self.pointer[2] = ease(
                self.pointer[2],
                if pointer.is_some() { 1. } else { 0. },
                elapsed,
                0.3,
            );
            self.time += elapsed * if options.quiet { 0.3 } else { 1. };
            self.last = Some(now);
        }
        Light {
            time: self.time,
            open: self.open,
            pointer: self.pointer,
            strength: self.open * self.shown * self.level * if options.dark { 0.8 } else { 1. },
        }
    }
}

struct Glow {
    owner: WeakEntity<Workbench>,
    motion: Motion,
    requested: Option<(Surface, Options)>,
    frame: Option<Arc<RenderImage>>,
    pending: Option<gpui::Task<()>>,
    power: Option<(Instant, bool)>,
}

impl Glow {
    fn new(owner: WeakEntity<Workbench>, quiet: bool, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.frame.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            owner,
            motion: Motion::new(quiet),
            frame: None,
            pending: None,
            requested: None,
            power: None,
        }
    }

    fn low_power(&mut self, now: Instant) -> bool {
        if let Some((at, value)) = self.power
            && now.saturating_duration_since(at) < Duration::from_secs(2)
        {
            return value;
        }
        #[cfg(windows)]
        let value = {
            use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
            let mut status = SYSTEM_POWER_STATUS::default();
            // SAFETY: Windows fills one caller-owned SYSTEM_POWER_STATUS.
            let valid = unsafe { GetSystemPowerStatus(&mut status) } != 0;
            valid && (status.ACLineStatus == 0 || status.SystemStatusFlag == 1)
        };
        #[cfg(not(windows))]
        let value = false;
        self.power = Some((now, value));
        value
    }

    fn paint(
        &mut self,
        stage: Bounds<Pixels>,
        composer: Bounds<Pixels>,
        round_bottom_right: bool,
        mut options: Options,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_visible() || composer.size.width <= px(0.) || composer.size.height <= px(0.) {
            self.pending = None;
            self.requested = None;
            return;
        }
        if !options.on && self.motion.shown == 0. {
            return;
        }
        let unit = composer.size.width.as_f32() / 640.;
        let center = composer.center();
        let relative = |p: gpui::Point<Pixels>| {
            [
                (p.x - center.x).as_f32() / unit,
                (p.y - center.y).as_f32() / unit,
            ]
        };
        let bounds = stage.intersect(&composer.dilate(px(800. * unit)));
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let [left, top] = relative(bounds.origin);
        let surface = Surface {
            region: [
                left,
                top,
                bounds.size.width.as_f32() / unit,
                bounds.size.height.as_f32() / unit,
            ],
            half_height: composer.size.height.as_f32() / (2. * unit),
            radius: 16. / unit,
            palette,
        };
        let now = cx.background_executor().now();
        options.still |= self.low_power(now);
        let changed = self.requested != Some((surface, options));
        if changed && (options.still || options.paused || !options.on) {
            self.pending = None;
        }
        if self.pending.is_none() && (changed || !(options.still || options.paused)) {
            let pointer = window.mouse_position();
            let pointer =
                (window.is_window_hovered() && stage.contains(&pointer)).then(|| relative(pointer));
            let light = self.motion.step(options, pointer, now);
            self.requested = Some((surface, options));
            if light.strength == 0. {
                if let Some(old) = self.frame.take()
                    && let Err(error) = window.drop_image(old)
                {
                    eprintln!("Cannot release new session glow: {error}");
                }
                return;
            }
            let image = cx.background_spawn(async move { surface.draw(light) });
            let wait = (!changed).then(|| cx.background_executor().timer(FRAME));
            self.pending = Some(cx.spawn(async move |view, cx| {
                let image = image.await;
                if let Some(wait) = wait {
                    wait.await;
                }
                let _ = view.update(cx, |this, cx| {
                    this.pending = None;
                    if let Some(old) = this.frame.replace(image) {
                        cx.drop_image(old, None);
                    }
                    let _ = this.owner.update(cx, |app, cx| app.redraw_composer(cx));
                });
            }));
        }
        if let Some(image) = &self.frame
            && let Err(error) = window.paint_image(
                bounds,
                padded_image_bounds(bounds, image),
                glow_corners(stage, bounds, round_bottom_right),
                image.clone(),
                0,
                false,
            )
        {
            eprintln!("Cannot paint new session glow: {error}");
        }
    }
}

fn padded_image_bounds(bounds: Bounds<Pixels>, image: &RenderImage) -> Bounds<Pixels> {
    let tile = image.size(0);
    let gutter = shader::GUTTER as i32;
    if tile.width.0 <= 2 * gutter || tile.height.0 <= 2 * gutter {
        return bounds;
    }
    let inner_w = (tile.width.0 - 2 * gutter) as f32;
    let inner_h = (tile.height.0 - 2 * gutter) as f32;
    let pad_x = bounds.size.width * (gutter as f32 / inner_w);
    let pad_y = bounds.size.height * (gutter as f32 / inner_h);
    Bounds {
        origin: bounds.origin - point(pad_x, pad_y),
        size: size(
            bounds.size.width + pad_x * 2.,
            bounds.size.height + pad_y * 2.,
        ),
    }
}

fn glow_corners(
    stage: Bounds<Pixels>,
    bounds: Bounds<Pixels>,
    round_bottom_right: bool,
) -> Corners<Pixels> {
    let radius = px((crate::settings::themes::radius("radius-card", 12.) - 1.).max(0.));
    let at_bottom = bounds.bottom() >= stage.bottom() - px(0.5);
    let bottom_left = if at_bottom && bounds.left() <= stage.left() + px(0.5) {
        radius
    } else {
        px(0.)
    };
    let bottom_right =
        if round_bottom_right && at_bottom && bounds.right() >= stage.right() - px(0.5) {
            radius
        } else {
            px(0.)
        };
    Corners {
        top_left: px(0.),
        top_right: px(0.),
        bottom_right,
        bottom_left,
    }
}

pub(super) struct Layer {
    pub underlay: AnyElement,
    pub switch: AnyElement,
    pub composer: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Workbench {
    pub(super) fn start_glow(
        &self,
        index: usize,
        round_bottom_right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Layer {
        let theme = self.theme;
        let options = Options {
            on: self.settings.new_session_glow,
            quiet: self.active == index && self.composer.has_draft_content(cx),
            dark: theme.dark,
            still: self.settings.reduce_motion(),
            paused: !window.is_window_active() || self.overlay.is_some(),
        };
        let owner = cx.weak_entity();
        let state = window.use_keyed_state(("start-glow", index), cx, |_, cx| {
            Glow::new(owner, options.quiet, cx)
        });
        let composer = Rc::new(Cell::new(None));
        let measured = composer.clone();
        let palette = Palette::new(theme);
        let underlay = canvas(
            |_, _, _| (),
            move |stage, _, window, cx| {
                if let Some(bounds) = measured.get() {
                    state.update(cx, |glow, cx| {
                        glow.paint(
                            stage,
                            bounds,
                            round_bottom_right,
                            options,
                            palette,
                            window,
                            cx,
                        )
                    });
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element();
        Layer {
            underlay,
            composer,
            switch: glow_switch(index, options.on, theme, cx).into_any_element(),
        }
    }
}

fn glow_switch(index: usize, on: bool, t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
    let scale = t.ui_scale();
    let label = t.tr("Background glow", "背景动效");
    let tooltip = if on {
        t.tr("Turn off background glow", "关闭背景动效")
    } else {
        t.tr("Turn on background glow", "打开背景动效")
    };
    let ink = t.c("composer-muted");
    test_target(row(), &format!("start-glow-switch-{index}"))
        .id(("start-glow-switch", index))
        .group("start-glow-switch")
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(on.into())
        .absolute()
        .top(px(12.))
        .right(px(12.))
        .size(px(28. * scale))
        .rounded(px(9. * scale))
        .justify_center()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_2().border_color(t.c("focus-ring-color")))
        .hover(move |s| s.bg(t.c("composer-hover-fill")))
        .active(move |s| s.bg(t.c("control-on-tint")))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .on_click(cx.listener(|this, _, _, cx| {
            this.settings.new_session_glow = !this.settings.new_session_glow;
            this.sync_live_settings(cx);
            cx.notify();
        }))
        .child(
            icon("ApproximatelyEqualIcon", 16. * scale, ink)
                .group_hover("start-glow-switch", |s| s.text_color(t.c("composer-ink"))),
        )
        .when(!on, |el| {
            el.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let delta = point(px(5.7 * scale), px(-6.3 * scale));
                        let mut path = PathBuilder::stroke(px(1.5 * scale));
                        path.move_to(center - delta);
                        path.line_to(center + delta);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, ink);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            on: true,
            quiet: false,
            dark: false,
            still: false,
            paused: false,
        }
    }

    #[test]
    fn reduced_motion_draws_one_quiet_frame_without_pointer_drift() {
        let mut motion = Motion::new(false);
        let still = Options {
            quiet: true,
            dark: true,
            still: true,
            ..options()
        };
        let now = Instant::now();
        let frame = motion.step(still, Some([50., 100.]), now);
        assert_eq!(frame.time, 40.);
        assert_eq!(frame.open, 1.);
        assert_eq!(frame.strength, QUIET * 0.8);
        assert_eq!(frame.pointer[2], 0.);
        assert!(motion.last.is_none());
        let off = motion.step(Options { on: false, ..still }, None, now + FRAME);
        assert_eq!(off.strength, 0.);
    }

    #[test]
    fn typing_slows_and_dims_drift_then_disabling_finishes_the_fade() {
        let now = Instant::now();
        let mut normal = Motion::new(false);
        let mut quiet = Motion::new(true);
        let bright = normal.step(options(), Some([80., 30.]), now);
        let dimmed = quiet.step(
            Options {
                quiet: true,
                ..options()
            },
            None,
            now,
        );
        assert!(bright.pointer[2] > 0.);
        assert!(dimmed.time > 40. && dimmed.time < bright.time);
        assert!(dimmed.strength > 0. && dimmed.strength < bright.strength);
        let off = Options {
            on: false,
            ..options()
        };
        for i in 1..=40 {
            normal.step(off, None, now + FRAME * i);
        }
        assert_eq!(normal.shown, 0.);
    }

    #[test]
    fn padded_image_bounds_insets_atlas_sampling_by_one_gutter_texel() {
        let palette = Palette::new(Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        });
        let light = Light {
            time: 40.,
            open: 1.,
            strength: 1.,
            pointer: [0.; 3],
        };
        let gutter = shader::GUTTER as i32;
        for (region, bounds) in [
            (
                [-2., -2., 4., 4.],
                Bounds::new(point(px(260.), px(45.)), size(px(12.), px(12.))),
            ),
            (
                [-500., -300., 1000., 600.],
                Bounds::new(point(px(261.), px(45.)), size(px(1000.), px(600.))),
            ),
            // Mid-resize case: cached image dimensions differ from current bounds.
            (
                [-320., -200., 640., 400.],
                Bounds::new(point(px(261.), px(45.)), size(px(1380.), px(920.))),
            ),
            (
                [-1200., -900., 2400., 1800.],
                Bounds::new(point(px(1.), px(45.)), size(px(1920.), px(1080.))),
            ),
        ] {
            let image = Surface {
                region,
                half_height: 56.,
                radius: 16.,
                palette,
            }
            .draw(light);
            let image_bounds = padded_image_bounds(bounds, &image);
            let visible = bounds.intersect(&image_bounds);
            assert_eq!(visible, bounds);
            let tile = image.size(0);
            let x_off = ((visible.origin.x - image_bounds.origin.x) / image_bounds.size.width
                * tile.width.0 as f32)
                .round() as i32;
            let y_off = ((visible.origin.y - image_bounds.origin.y) / image_bounds.size.height
                * tile.height.0 as f32)
                .round() as i32;
            let sub_w =
                (visible.size.width / image_bounds.size.width * tile.width.0 as f32).round() as i32;
            let sub_h = (visible.size.height / image_bounds.size.height * tile.height.0 as f32)
                .round() as i32;
            assert_eq!(x_off, gutter);
            assert_eq!(y_off, gutter);
            assert_eq!(sub_w, tile.width.0 - 2 * gutter);
            assert_eq!(sub_h, tile.height.0 - 2 * gutter);
        }
    }

    #[test]
    fn glow_corners_round_only_exposed_bottom_sheet_corners() {
        let stage = Bounds::new(point(px(261.), px(45.)), size(px(900.), px(700.)));
        let full = glow_corners(stage, stage, true);
        assert_eq!(full.top_left, px(0.));
        assert_eq!(full.top_right, px(0.));
        assert!(full.bottom_left > px(0.));
        assert_eq!(full.bottom_right, full.bottom_left);

        let docked_board = glow_corners(stage, stage, false);
        assert_eq!(docked_board.bottom_left, full.bottom_left);
        assert_eq!(docked_board.bottom_right, px(0.));

        let inset = Bounds::new(point(px(261.), px(45.)), size(px(900.), px(500.)));
        assert_eq!(glow_corners(stage, inset, true), Corners::all(px(0.)));
    }
}
