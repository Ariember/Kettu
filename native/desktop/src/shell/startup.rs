use crate::{
    Page, Workbench,
    layout::HAS_CAPTION_BUTTONS,
    shell::glide::bezier,
    ui::{self, Theme, col},
};
use gpui::{
    AnyElement, App, Asset, AssetLogger, Context, ImageCacheError, RenderImage, Role, Window,
    canvas, prelude::*, px,
};
use std::{
    cell::Cell,
    sync::Arc,
    time::{Duration, Instant},
};

// A stalled host must not keep the window behind the launch screen.
const MAX_WAIT: Duration = Duration::from_secs(10);
const ENTER: Duration = Duration::from_millis(360);
const FADE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
struct Cover {
    appeared: Instant,
    exiting: Option<Instant>,
}

impl Cover {
    fn mark(self, now: Instant, reduced: bool) -> (f32, f32) {
        if reduced {
            return (1., 1.);
        }
        let elapsed = now.saturating_duration_since(self.appeared);
        let progress = bezier(
            elapsed.as_secs_f32() / ENTER.as_secs_f32(),
            [0.22, 1., 0.36, 1.],
        );
        (0.36 + 0.64 * progress, 0.82 + 0.18 * progress)
    }

    fn opacity(self, now: Instant) -> f32 {
        let Some(started) = self.exiting else {
            return 1.;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        1. - bezier(elapsed / FADE.as_secs_f32(), [0.32, 0.72, 0.24, 1.])
    }
}

struct Fox;

impl Asset for Fox {
    type Source = ();
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(_: (), cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            renderer
                .render_single_frame(
                    include_bytes!(concat!(env!("OUT_DIR"), "/board-fox.svg")),
                    2.,
                )
                .map_err(Into::into)
        }
    }
}

fn cover(t: Theme, (opacity, scale): (f32, f32)) -> gpui::Div {
    const EDGE: f32 = 64.;
    let fox = col().size(px(EDGE)).child(
        canvas(
            |_, window, cx| window.use_asset::<AssetLogger<Fox>>(&(), cx),
            move |bounds, loaded, window, _| {
                if let Some(Ok(image)) = loaded {
                    // Anchor the bottom so the fox rises into place without moving its layout.
                    let inset = bounds.size.width * ((1. - scale) / 2.);
                    let mut picture = bounds.inset(inset);
                    picture.origin.y += inset;
                    if let Err(error) =
                        window.paint_image(bounds, picture, Default::default(), image, 0, false)
                    {
                        eprintln!("Cannot paint startup fox: {error}");
                    }
                }
            },
        )
        .size_full(),
    );
    col()
        .size_full()
        .bg(t.c("bg-sidebar"))
        .items_center()
        .justify_center()
        .pb(px(40.))
        .child(ui::launch::mark("startup-pulse", fox, EDGE, t).opacity(opacity))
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
                || (self.onboarding.is_none() && !self.live_account_loaded()))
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
        let now = Instant::now();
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
        if !t.reduce_motion && now.saturating_duration_since(phase.appeared) < ENTER {
            window.request_animation_frame();
        }
        Some(
            ui::test_target(cover(t, phase.mark(now, t.reduce_motion)), "startup")
                .id("startup")
                .track_focus(&self.focus)
                .role(Role::Status)
                .aria_label(t.tr("Starting Kettu…", "正在启动 Kettu…"))
                .relative()
                .when(HAS_CAPTION_BUTTONS, |el| {
                    el.child(self.onboarding_title_bar(window, cx))
                })
                .into_any_element(),
        )
    }

    // The normal shell already owns focus while the last cover pixels fade.
    pub(super) fn startup_exit(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.theme.reduce_motion
            || self.live.as_ref()?.error.is_some()
            || self.host.as_ref()?.disconnected()
            || self.live_settings.failed
            || self.overlay.is_some()
            || self.links.showing()
            || self.toasts.message().is_some()
        {
            return None;
        }
        let state =
            window.use_keyed_state("launch-cover", cx, |_, _| Cell::<Option<Cover>>::default());
        let mut phase = state.read(cx).get()?;
        let now = Instant::now();
        phase.exiting.get_or_insert(now);
        let opacity = phase.opacity(now);
        if opacity <= 0. {
            state.read(cx).set(None);
            return None;
        }
        state.read(cx).set(Some(phase));
        window.request_animation_frame();
        Some(
            cover(self.theme, phase.mark(now, false))
                .absolute()
                .inset_0()
                .opacity(opacity)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_fox_settles_once_and_reduced_motion_skips_the_entrance() {
        let now = Instant::now();
        let cover = Cover {
            appeared: now,
            exiting: None,
        };
        let mut previous = cover.mark(now, false);
        assert!(previous.0 > 0. && previous.1 < 1.);
        for step in 1..=36 {
            let sample = cover.mark(now + ENTER * step / 36, false);
            assert!((previous.0..=1.).contains(&sample.0));
            assert!((previous.1..=1.).contains(&sample.1));
            previous = sample;
        }
        assert_eq!(previous, (1., 1.));
        assert_eq!(cover.mark(now + MAX_WAIT, false), previous);
        assert_eq!(cover.mark(now, true), previous);
    }

    #[test]
    fn cover_fade_starts_when_the_shell_is_ready_even_after_a_long_load() {
        let mut cover = Cover {
            appeared: Instant::now(),
            exiting: None,
        };
        let ready = cover.appeared + Duration::from_secs(5);
        assert_eq!(cover.opacity(ready), 1.);
        cover.exiting = Some(ready);
        let midway = cover.opacity(ready + FADE / 2);
        assert!(midway > 0. && midway < 0.5);
        assert_eq!(cover.opacity(ready + FADE), 0.);
    }
}
