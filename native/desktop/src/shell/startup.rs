use crate::{
    Page, Workbench,
    layout::HAS_CAPTION_BUTTONS,
    shell::glide::bezier,
    ui::{self, Theme, col},
};
use gpui::{
    AnyElement, App, Asset, AssetLogger, Bounds, BoxShadow, Context, Div, Hsla, ImageCacheError,
    PathBuilder, Pixels, Point, RenderImage, Role, Window, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, size,
};
use std::{
    cell::Cell,
    f32::consts::{PI, TAU},
    sync::Arc,
    time::{Duration, Instant},
};

// A stalled host must not keep the window behind the launch screen.
const MAX_WAIT: Duration = Duration::from_secs(10);
const ENTER: Duration = Duration::from_millis(460);
const EXIT: Duration = Duration::from_millis(220);
const REDUCED_EXIT: Duration = Duration::from_millis(150);

const ORBIT_PERIOD_SECS: f32 = 1.92;
const HOVER_PERIOD_SECS: f32 = 2.6;
const ORBIT_START_ANGLE: f32 = 0.92 * PI;
const ORBIT_SPAN: f32 = 2.28;
const ORBIT_TILT_RAD: f32 = -14.0_f32 * PI / 180.0;

const EASE_OUT_EXPO: [f32; 4] = [0.22, 1., 0.36, 1.];
const EASE_EXIT_LIFT: [f32; 4] = [0.28, 0.84, 0.36, 1.];
const EASE_EXIT_VEIL: [f32; 4] = [0.4, 0., 1., 1.];
const EASE_REDUCED_FADE: [f32; 4] = [0.25, 0.1, 0.25, 1.];

const FOX_EDGE: f32 = 64.;
const STAGE_W: f32 = 168.;
const STAGE_H: f32 = 112.;
const MAX_RIBBON_STEPS: usize = 24;

#[derive(Clone, Copy)]
struct Cover {
    appeared: Instant,
    exiting: Option<Instant>,
}

#[derive(Clone, Copy, Debug)]
struct LaunchFrame {
    fox_dx: f32,
    fox_dy: f32,
    fox_scale: f32,
    fox_opacity: f32,
    shadow_opacity: f32,
    shadow_scale: f32,
    shadow_blur: f32,
    aura_opacity: f32,
    aura_scale: f32,
    orbit_head: f32,
    orbit_span: f32,
    orbit_scale: f32,
    orbit_opacity: f32,
    spark_pulse: f32,
    veil_opacity: f32,
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Cover {
    fn sample(self, now: Instant, reduced: bool) -> LaunchFrame {
        if reduced {
            let veil = self.exiting.map_or(1., |started| {
                let elapsed = now.saturating_duration_since(started).as_secs_f32();
                1. - bezier(elapsed / REDUCED_EXIT.as_secs_f32(), EASE_REDUCED_FADE)
            });
            return LaunchFrame {
                fox_dx: 0.,
                fox_dy: 0.,
                fox_scale: 1.,
                fox_opacity: 1.,
                shadow_opacity: 0.84,
                shadow_scale: 1.,
                shadow_blur: 1.,
                aura_opacity: 0.85,
                aura_scale: 1.,
                orbit_head: 0.16 * PI,
                orbit_span: 1.72,
                orbit_scale: 1.,
                orbit_opacity: 0.56,
                spark_pulse: 0.65,
                veil_opacity: veil,
            };
        }

        let elapsed = now.saturating_duration_since(self.appeared).as_secs_f32();
        let enter_p = bezier(elapsed / ENTER.as_secs_f32(), EASE_OUT_EXPO);
        let fade_p = bezier(elapsed / 0.22, EASE_OUT_EXPO);
        let leap_arc = (PI * enter_p).sin() * (1. - enter_p);

        // Blend an asymmetric hang-time hover in after the initial leap settles.
        let hover_blend = smoothstep(0.26, 0.78, elapsed);
        let hover_phi = (elapsed - 0.26).max(0.) / HOVER_PERIOD_SECS * TAU;
        let hover_wave = (hover_phi.sin() + 0.20 * (2. * hover_phi - 0.55).sin()) / 1.15;

        let mut fox_dx = -11.0 * (1. - enter_p) + 0.85 * (hover_phi - 0.45).cos() * hover_blend;
        let mut fox_dy = 13.5 * (1. - enter_p) - 4.2 * leap_arc - 2.6 * hover_wave * hover_blend;
        let mut fox_scale =
            0.84 + 0.16 * enter_p + 0.024 * leap_arc + 0.008 * hover_wave * hover_blend;
        let mut fox_opacity = 0.24 + 0.76 * fade_p;

        // Couple shadow tightness, blur radius and glow inversely to the fox's altitude.
        let lift_height = (-fox_dy / 12.0).clamp(-0.6, 1.0);
        let mut shadow_opacity =
            smoothstep(0.0, 0.30, elapsed) * (0.86 - 0.24 * lift_height).clamp(0.28, 1.0);
        let shadow_scale = (1.0 - 0.12 * lift_height) * (0.86 + 0.14 * enter_p);
        let shadow_blur = (1.0 + 0.28 * lift_height).clamp(0.78, 1.35);

        let mut aura_opacity =
            smoothstep(0.0, 0.36, elapsed) * (0.90 + 0.10 * hover_wave * hover_blend);
        let aura_scale = (0.86 + 0.14 * enter_p) * (1.0 + 0.05 * hover_wave * hover_blend);

        // Stagger the orbital slipstream slightly after the fox leaps in.
        let orbit_enter = bezier(((elapsed - 0.05) / 0.46).clamp(0., 1.), EASE_OUT_EXPO);
        let orbit_base = (elapsed / ORBIT_PERIOD_SECS) * TAU;
        // Decrement theta so the front sweep runs left-to-right with the fox's leap,
        // with gentle Kepler-like acceleration across the front pass.
        let orbit_head = ORBIT_START_ANGLE - (orbit_base - 0.24 * (orbit_base - 0.4).sin());
        let orbit_span = ORBIT_SPAN * orbit_enter;
        let mut orbit_scale = 0.88 + 0.12 * orbit_enter;
        let mut orbit_opacity = orbit_enter;
        let spark_pulse = 0.55 + 0.45 * (orbit_base * 1.5 + 0.7).sin();

        let veil_opacity = if let Some(started) = self.exiting {
            let exit_t = (now.saturating_duration_since(started).as_secs_f32()
                / EXIT.as_secs_f32())
            .clamp(0., 1.);
            let lift = bezier(exit_t, EASE_EXIT_LIFT);
            let mark_fade = 1. - bezier((exit_t / 0.78).clamp(0., 1.), [0.32, 0., 0.85, 1.]);
            let shadow_fade = 1. - bezier((exit_t / 0.55).clamp(0., 1.), EASE_EXIT_VEIL);
            let orbit_fade = 1. - bezier((exit_t / 0.68).clamp(0., 1.), EASE_EXIT_VEIL);

            fox_dx += 5.5 * lift;
            fox_dy -= 7.5 * lift;
            fox_scale *= 1.0 + 0.055 * lift;
            fox_opacity *= mark_fade;
            shadow_opacity *= shadow_fade;
            aura_opacity *= orbit_fade;
            orbit_scale *= 1.0 + 0.26 * lift;
            orbit_opacity *= orbit_fade;

            1. - bezier(exit_t, EASE_EXIT_VEIL)
        } else {
            1.
        };

        LaunchFrame {
            fox_dx,
            fox_dy,
            fox_scale,
            fox_opacity,
            shadow_opacity,
            shadow_scale,
            shadow_blur,
            aura_opacity,
            aura_scale,
            orbit_head,
            orbit_span,
            orbit_scale,
            orbit_opacity,
            spark_pulse,
            veil_opacity,
        }
    }
}

struct Fox;

impl Asset for Fox {
    type Source = ();
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(_: (), cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            // Render once off the UI thread at 2.5x so the origami edges stay crisp
            // across fractional Windows DPI scales and micro-scale motion.
            renderer
                .render_single_frame(
                    include_bytes!(concat!(env!("OUT_DIR"), "/board-fox.svg")),
                    2.5,
                )
                .map_err(Into::into)
        }
    }
}

#[derive(Clone, Copy)]
struct OrbitGeometry {
    center: Point<Pixels>,
    rx: f32,
    ry: f32,
    cos_tilt: f32,
    sin_tilt: f32,
}

impl OrbitGeometry {
    fn new(center: Point<Pixels>, rx: f32, ry: f32, tilt: f32) -> Self {
        Self {
            center,
            rx,
            ry,
            cos_tilt: tilt.cos(),
            sin_tilt: tilt.sin(),
        }
    }

    fn point_at(self, theta: f32) -> Point<Pixels> {
        let lx = self.rx * theta.cos();
        let ly = self.ry * theta.sin();
        let x = lx * self.cos_tilt - ly * self.sin_tilt;
        let y = lx * self.sin_tilt + ly * self.cos_tilt;
        self.center + point(px(x), px(y))
    }

    // Derivative along decreasing theta (the ribbon's tail-to-head travel direction).
    fn unit_normal_at(self, theta: f32) -> (f32, f32) {
        let dlx = self.rx * theta.sin();
        let dly = -self.ry * theta.cos();
        let tx = dlx * self.cos_tilt - dly * self.sin_tilt;
        let ty = dlx * self.sin_tilt + dly * self.cos_tilt;
        let len = tx.hypot(ty).max(1e-4);
        (-ty / len, tx / len)
    }
}

fn ribbon_taper(u: f32) -> f32 {
    let tail = u.clamp(0., 1.).powf(1.35);
    let tip = ((1. - u.clamp(0., 1.)) / 0.16).clamp(0., 1.).sqrt();
    tail * tip
}

fn depth_factor(theta: f32) -> f32 {
    (theta.sin() + 1.) * 0.5
}

fn gradient_angle(from: Point<Pixels>, to: Point<Pixels>) -> f32 {
    let dx = (to.x - from.x).as_f32();
    let dy = (to.y - from.y).as_f32();
    if dx.hypot(dy) > 0.25 {
        dx.atan2(-dy).to_degrees().rem_euclid(360.)
    } else {
        90.
    }
}

// Split `[head, head + span]` at `sin(theta) == 0` so back (`z < 0`) and front
// (`z >= 0`) spans meet cleanly with zero gap and continuous depth shading.
fn split_ribbon_u(head: f32, span: f32) -> ([f32; 4], usize) {
    let mut splits = [0.0_f32; 4];
    splits[0] = 0.;
    let mut count = 1;
    if span <= 1e-4 {
        return (splits, 1);
    }
    let min_theta = head;
    let max_theta = head + span;
    let first_k = (max_theta / PI).ceil() as i32 - 1;
    let last_k = (min_theta / PI).floor() as i32 + 1;
    let mut k = first_k;
    while k >= last_k && count < 3 {
        let boundary = k as f32 * PI;
        let u = 1. - (boundary - head) / span;
        if u > 0.005 && u < 0.995 {
            splits[count] = u;
            count += 1;
        }
        k -= 1;
    }
    splits[count] = 1.;
    (splits, count + 1)
}

#[allow(clippy::too_many_arguments)]
fn paint_ribbon_pass(
    window: &mut Window,
    orbit: OrbitGeometry,
    head: f32,
    span: f32,
    max_half_w: f32,
    tail_color: Hsla,
    head_color: Hsla,
    base_alpha: f32,
    front_pass: bool,
) {
    if span <= 0.04 || base_alpha <= 0.005 || max_half_w <= 0.05 {
        return;
    }
    let (splits, count) = split_ribbon_u(head, span);
    let theta_at = |u: f32| head + (1. - u) * span;
    let alpha_at = |u: f32, theta: f32| {
        let depth = 0.34 + 0.66 * depth_factor(theta);
        base_alpha * u.clamp(0., 1.).powf(1.35) * depth
    };

    for seg in 0..count.saturating_sub(1) {
        let u0 = splits[seg];
        let u1 = splits[seg + 1];
        if u1 - u0 < 0.015 {
            continue;
        }
        let mid_theta = theta_at((u0 + u1) * 0.5);
        if (mid_theta.sin() >= 0.) != front_pass {
            continue;
        }

        let steps =
            (((u1 - u0) * MAX_RIBBON_STEPS as f32).ceil() as usize).clamp(4, MAX_RIBBON_STEPS);
        let mut verts = [Point::<Pixels>::default(); (MAX_RIBBON_STEPS + 1) * 2];
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let u = u0 + (u1 - u0) * t;
            let theta = theta_at(u);
            let p = orbit.point_at(theta);
            let (nx, ny) = orbit.unit_normal_at(theta);
            let depth_w = 0.62 + 0.38 * depth_factor(theta);
            let hw = max_half_w * ribbon_taper(u) * depth_w;
            let offset = point(px(nx * hw), px(ny * hw));
            verts[i] = p + offset;
            verts[(steps + 1) * 2 - 1 - i] = p - offset;
        }

        let mut path = PathBuilder::fill();
        path.add_polygon(&verts[..(steps + 1) * 2], true);
        if let Ok(built) = path.build() {
            let p0 = orbit.point_at(theta_at(u0));
            let p1 = orbit.point_at(theta_at(u1));
            let a0 = alpha_at(u0, theta_at(u0));
            let a1 = alpha_at(u1, theta_at(u1));
            let bg = linear_gradient(
                gradient_angle(p0, p1),
                linear_color_stop(tail_color.opacity(a0), 0.),
                linear_color_stop(head_color.opacity(a1), 1.),
            );
            window.paint_path(built, bg);
        }
    }
}

fn paint_origami_star(
    window: &mut Window,
    center: Point<Pixels>,
    outer_r: f32,
    inner_ratio: f32,
    angle_rad: f32,
    color: Hsla,
) {
    if outer_r <= 0.3 || color.a <= 0.005 {
        return;
    }
    let inner_r = outer_r * inner_ratio;
    let mut verts = [Point::<Pixels>::default(); 8];
    for (i, vert) in verts.iter_mut().enumerate() {
        let a = angle_rad + i as f32 * (PI * 0.25);
        let r = if i % 2 == 0 { outer_r } else { inner_r };
        *vert = center + point(px(r * a.cos()), px(r * a.sin()));
    }
    let mut path = PathBuilder::fill();
    path.add_polygon(&verts, true);
    if let Ok(built) = path.build() {
        window.paint_path(built, color);
    }
}

fn paint_orbit_layer(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    frame: LaunchFrame,
    t: Theme,
    front_pass: bool,
) {
    let s = t.ui_scale();
    let orbit = OrbitGeometry::new(
        bounds.center() + point(px(0.), px(9.0 * s)),
        58.0 * s * frame.orbit_scale,
        16.0 * s * frame.orbit_scale,
        ORBIT_TILT_RAD,
    );
    let fox_orange = t.c("thread-fox");
    let fox_bright = t.c("attention-dot");
    let core_white = t.c("canvas");
    let primary_alpha = frame.orbit_opacity * if t.dark { 0.92 } else { 0.84 };

    // Primary tapered comet ribbon.
    paint_ribbon_pass(
        window,
        orbit,
        frame.orbit_head,
        frame.orbit_span,
        2.05 * s,
        fox_orange,
        fox_bright,
        primary_alpha,
        front_pass,
    );

    // Subtle counter-phased echo ribbon 180 degrees opposite for visual poise.
    paint_ribbon_pass(
        window,
        orbit,
        frame.orbit_head + PI,
        frame.orbit_span * 0.44,
        1.0 * s,
        fox_orange,
        fox_orange,
        primary_alpha * 0.40,
        front_pass,
    );

    // Crisp 4-point origami glint riding the luminous head of the primary ribbon.
    if frame.orbit_span > 0.25 && frame.orbit_opacity > 0.02 {
        let head_theta = frame.orbit_head + frame.orbit_span * 0.05;
        if (head_theta.sin() >= 0.) == front_pass {
            let depth = depth_factor(head_theta);
            let p = orbit.point_at(head_theta);
            let outer_r = (2.1 + 1.55 * depth) * s * frame.orbit_scale;
            let glint_alpha = frame.orbit_opacity * (0.36 + 0.64 * depth);
            let angle = ORBIT_TILT_RAD + 0.3 * head_theta.cos();
            paint_origami_star(
                window,
                p,
                outer_r,
                0.32,
                angle,
                fox_bright.opacity(glint_alpha),
            );
            if front_pass {
                paint_origami_star(
                    window,
                    p,
                    outer_r * 0.46,
                    0.38,
                    angle,
                    core_white.opacity(glint_alpha * if t.dark { 0.86 } else { 0.72 }),
                );
            }
        }

        // One delicate trailing paper spark drifting lightly outside the wake.
        let wake_theta = frame.orbit_head + frame.orbit_span * 0.72;
        if (wake_theta.sin() >= 0.) == front_pass {
            let depth = depth_factor(wake_theta);
            let base = orbit.point_at(wake_theta);
            let (nx, ny) = orbit.unit_normal_at(wake_theta);
            let drift = (3.4 + 1.2 * frame.spark_pulse) * s;
            let spark_pos = base + point(px(nx * drift), px(ny * drift));
            let spark_alpha = frame.orbit_opacity * frame.spark_pulse * (0.20 + 0.42 * depth);
            paint_origami_star(
                window,
                spark_pos,
                (1.15 + 0.65 * depth) * s,
                0.42,
                ORBIT_TILT_RAD + PI * 0.25,
                fox_orange.opacity(spark_alpha),
            );
        }
    }
}

fn aura_and_shadow_layers(t: Theme, frame: LaunchFrame) -> (Option<Div>, Option<Div>) {
    let s = t.ui_scale();
    let fox_orange = t.c("thread-fox");

    // Single analytic GPU BoxShadow for a band-free sunlit glow behind the fox.
    let aura = (frame.aura_opacity > 0.005).then(|| {
        let diameter = 28.0 * s * frame.aura_scale;
        let left = (STAGE_W * 0.5 + frame.fox_dx * 0.45) * s - diameter * 0.5;
        let top = (STAGE_H * 0.5 + frame.fox_dy * 0.40 - 2.0) * s - diameter * 0.5;
        let alpha = frame.aura_opacity * if t.dark { 0.22 } else { 0.15 };
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .size(px(diameter))
            .rounded_full()
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), fox_orange.opacity(alpha))
                    .blur_radius(px(36.0 * s * frame.aura_scale)),
            ])
    });

    // Altitude-coupled soft ground shadow (warm bounce + ink umbra in light, ember pool in dark).
    let shadow = (frame.shadow_opacity > 0.005).then(|| {
        let w = 34.0 * s * frame.shadow_scale;
        let h = 4.2 * s * frame.shadow_scale;
        let left = (STAGE_W * 0.5 - 2.0 + frame.fox_dx * 0.65) * s - w * 0.5;
        let top = (STAGE_H * 0.5 + 34.5) * s - h * 0.5;
        let ink = t.c("shell-ink");
        let shadows = if t.dark {
            vec![
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    fox_orange.opacity(0.24 * frame.shadow_opacity),
                )
                .blur_radius(px(13.0 * s * frame.shadow_blur)),
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    fox_orange.opacity(0.14 * frame.shadow_opacity),
                )
                .blur_radius(px(6.0 * s * frame.shadow_blur)),
            ]
        } else {
            vec![
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    fox_orange.opacity(0.15 * frame.shadow_opacity),
                )
                .blur_radius(px(13.0 * s * frame.shadow_blur)),
                BoxShadow::new(px(0.), px(0.), ink.opacity(0.14 * frame.shadow_opacity))
                    .blur_radius(px(7.5 * s * frame.shadow_blur)),
            ]
        };
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(w))
            .h(px(h))
            .rounded_full()
            .shadow(shadows)
    });

    (aura, shadow)
}

fn cover(t: Theme, frame: LaunchFrame) -> Div {
    let s = t.ui_scale();
    let (aura, shadow) = aura_and_shadow_layers(t, frame);
    let stage = div()
        .relative()
        .w(px(STAGE_W * s))
        .max_w_full()
        .h(px(STAGE_H * s))
        .flex_none()
        // Soft sunlit aura and altitude-coupled ground shadow via GPUI's analytic shadow shader.
        .children(aura)
        .children(shadow)
        // Back layer: back half of the 3D orbital ribbon and trailing spark.
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_orbit_layer(window, bounds, frame, t, false);
                },
            )
            .absolute()
            .inset_0(),
        )
        // Middle layer: pre-rasterized leaping origami fox with uniform scale and curved leap arc.
        .child(
            div().absolute().inset_0().opacity(frame.fox_opacity).child(
                canvas(
                    |_, window, cx| window.use_asset::<AssetLogger<Fox>>(&(), cx),
                    move |bounds, loaded, window, _| {
                        if let Some(Ok(image)) = loaded {
                            let edge = px(FOX_EDGE * s * frame.fox_scale);
                            let center =
                                bounds.center() + point(px(frame.fox_dx * s), px(frame.fox_dy * s));
                            let picture =
                                Bounds::new(center - point(edge / 2., edge / 2.), size(edge, edge));
                            if let Err(error) = window.paint_image(
                                bounds,
                                picture,
                                Default::default(),
                                image,
                                0,
                                false,
                            ) {
                                eprintln!("Cannot paint startup fox: {error}");
                            }
                        }
                    },
                )
                .size_full(),
            ),
        )
        // Front layer: front half of the 3D orbital ribbon and leading origami glint.
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_orbit_layer(window, bounds, frame, t, true);
                },
            )
            .absolute()
            .inset_0(),
        );

    col()
        .size_full()
        .bg(t.c("bg-sidebar"))
        .items_center()
        .justify_center()
        .pb(px(36. * s))
        .child(stage)
}

impl Workbench {
    pub(crate) fn begin_startup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let timeout = cx.background_executor().timer(MAX_WAIT);
        live.startup = Some(cx.spawn_in(window, async move |view, cx| {
            timeout.await;
            let _ = view.update_in(cx, |app, window, cx| {
                // A minimized window may have received all replies without painting.
                let delayed = app.waiting_for_startup();
                app.finish_startup(window, cx);
                if delayed {
                    app.notice(
                        app.theme.tr(
                            "Startup is taking longer than usual. Loading will continue in the background.",
                            "启动时间较长，将继续在后台加载。",
                        ),
                        cx,
                    );
                } else {
                    cx.notify();
                }
            });
        }));
    }

    fn finish_startup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.startup = None;
        }
        if self.onboarding.is_none()
            && self.overlay.is_none()
            && self.page == Page::Chat
            && self.focus.is_focused(window)
        {
            self.composer.focus(window, cx);
        }
    }

    fn waiting_for_startup(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.error.is_none())
            && self.host.as_ref().is_some_and(|host| !host.disconnected())
            && self.overlay.is_none()
            && !self.links.showing()
            && self.toasts.message().is_none()
            && !self.live_settings.failed
            && (!self.live_settings.loaded()
                || self.loading_native_theme()
                || (!self.native_host()
                    && self.onboarding.is_none()
                    && !self.live_account_loaded()))
    }

    pub(super) fn render_startup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.live.as_ref()?.startup.as_ref()?;
        if !self.waiting_for_startup() {
            self.finish_startup(window, cx);
            return None;
        }
        if !self.focus.is_focused(window) {
            self.focus.focus(window, cx);
        }
        let t = self.theme;
        let now = cx.background_executor().now();
        let state =
            window.use_keyed_state("launch-cover", cx, |_, _| Cell::<Option<Cover>>::default());
        let phase = state
            .read(cx)
            .get()
            .filter(|cover| cover.exiting.is_none())
            .unwrap_or(Cover {
                appeared: now,
                exiting: None,
            });
        state.read(cx).set(Some(phase));
        if !t.reduce_motion {
            window.request_animation_frame();
        }
        Some(
            ui::test_target(cover(t, phase.sample(now, t.reduce_motion)), "startup")
                .id("startup")
                .track_focus(&self.focus)
                .role(Role::Status)
                .aria_label(t.tr("Starting Oinas…", "正在启动 Oinas…"))
                .relative()
                .when(HAS_CAPTION_BUTTONS, |el| {
                    el.child(self.onboarding_title_bar(window, cx))
                })
                .into_any_element(),
        )
    }

    // The normal shell already owns focus while the last cover pixels lift away.
    pub(super) fn startup_exit(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state =
            window.use_keyed_state("launch-cover", cx, |_, _| Cell::<Option<Cover>>::default());
        if self.live.as_ref().is_none_or(|live| live.error.is_some())
            || self.host.as_ref().is_none_or(|host| host.disconnected())
            || self.live_settings.failed
            || self.overlay.is_some()
            || self.links.showing()
            || self.toasts.message().is_some()
        {
            state.read(cx).set(None);
            return None;
        }
        let mut phase = state.read(cx).get()?;
        let now = cx.background_executor().now();
        phase.exiting.get_or_insert(now);
        let frame = phase.sample(now, self.theme.reduce_motion);
        if frame.veil_opacity <= 0. {
            state.read(cx).set(None);
            return None;
        }
        state.read(cx).set(Some(phase));
        window.request_animation_frame();
        Some(
            cover(self.theme, frame)
                .absolute()
                .inset_0()
                .opacity(frame.veil_opacity)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_entrance_arcs_forward_and_stays_crisp_without_blinking() {
        let start = Instant::now();
        let cover = Cover {
            appeared: start,
            exiting: None,
        };
        let first = cover.sample(start, false);
        assert!(first.fox_opacity >= 0.2 && first.fox_dx < 0. && first.fox_dy > 0.);
        assert!(first.fox_scale < 1. && first.orbit_opacity == 0.);

        // Exponential ease-out moves decisively in the first frame.
        let frame1 = cover.sample(start + Duration::from_millis(16), false);
        assert!(frame1.fox_dx > first.fox_dx + 1.5);
        assert!(frame1.fox_scale > first.fox_scale + 0.02);

        // Once settled, the fox stays fully opaque while hovering gently and driving the orbit.
        let settled = cover.sample(start + Duration::from_millis(700), false);
        let later = cover.sample(start + Duration::from_millis(1350), false);
        assert_eq!(settled.fox_opacity, 1.);
        assert_eq!(later.fox_opacity, 1.);
        assert!((settled.fox_dy - later.fox_dy).abs() > 1.0);
        assert!(later.orbit_head < settled.orbit_head);
        assert_eq!(settled.veil_opacity, 1.);
    }

    #[test]
    fn reduced_motion_strips_translation_and_orbit_while_keeping_a_gentle_exit_fade() {
        let start = Instant::now();
        let mut cover = Cover {
            appeared: start,
            exiting: None,
        };
        let still_a = cover.sample(start, true);
        let still_b = cover.sample(start + Duration::from_secs(3), true);
        assert_eq!(still_a.fox_dx, 0.);
        assert_eq!(still_a.fox_dy, 0.);
        assert_eq!(still_a.fox_scale, 1.);
        assert_eq!(still_a.orbit_head, still_b.orbit_head);
        assert_eq!(still_a.veil_opacity, 1.);

        let ready = start + Duration::from_secs(2);
        cover.exiting = Some(ready);
        let midway = cover.sample(ready + REDUCED_EXIT / 2, true);
        assert!(midway.veil_opacity > 0. && midway.veil_opacity < 1.);
        assert_eq!(midway.fox_dx, 0.);
        assert_eq!(midway.fox_dy, 0.);
        assert_eq!(midway.fox_scale, 1.);
        assert_eq!(cover.sample(ready + REDUCED_EXIT, true).veil_opacity, 0.);
    }

    #[test]
    fn exit_lifts_the_fox_expands_the_orbit_and_clears_before_the_veil_ends() {
        let start = Instant::now();
        let ready = start + Duration::from_secs(3);
        let mut cover = Cover {
            appeared: start,
            exiting: None,
        };
        let before = cover.sample(ready, false);
        cover.exiting = Some(ready);
        let mid = cover.sample(ready + EXIT / 2, false);
        assert!(mid.fox_dx > before.fox_dx);
        assert!(mid.fox_dy < before.fox_dy);
        assert!(mid.fox_scale > before.fox_scale);
        assert!(mid.orbit_scale > before.orbit_scale);
        assert!(mid.fox_opacity < mid.veil_opacity);
        assert!(mid.veil_opacity > 0. && mid.veil_opacity < 1.);
        assert_eq!(cover.sample(ready + EXIT, false).veil_opacity, 0.);
    }

    #[test]
    fn orbital_motion_is_strictly_monotonic_and_splits_cleanly_at_horizon() {
        let start = Instant::now();
        let cover = Cover {
            appeared: start,
            exiting: None,
        };
        let mut prev_head = cover
            .sample(start + Duration::from_millis(500), false)
            .orbit_head;
        for step in 1..=96 {
            let t = start + Duration::from_millis(500 + step * 40);
            let head = cover.sample(t, false).orbit_head;
            assert!(
                head < prev_head,
                "orbit must advance smoothly without reversing"
            );
            prev_head = head;
        }

        // A span straddling theta = pi splits into exact front and back sub-spans.
        let (splits, count) = split_ribbon_u(0.4 * PI, 1.2 * PI);
        assert_eq!(count, 3);
        assert_eq!(splits[0], 0.);
        assert!((splits[1] - 0.5).abs() < 1e-4);
        assert_eq!(splits[2], 1.);
        assert_eq!(ribbon_taper(0.), 0.);
        assert_eq!(ribbon_taper(1.), 0.);
        assert!(ribbon_taper(0.82) > 0.7);
    }
}
