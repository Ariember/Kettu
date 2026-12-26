use crate::{
    Page, Workbench,
    layout::HAS_CAPTION_BUTTONS,
    onboarding::brand_icon,
    ui::{self, Theme, col, row},
};
use gpui::{Animation, AnimationExt, AnyElement, Context, Role, Window, div, prelude::*, px};
use std::time::Duration;

// A stalled host must not keep the window behind the launch screen.
const MAX_WAIT: Duration = Duration::from_secs(10);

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
            && self.toast.is_none()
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
        Some(
            ui::test_target(col(), "startup")
                .id("startup")
                .track_focus(&self.focus)
                .role(Role::Status)
                .aria_label(t.tr("Starting Kettu…", "正在启动 Kettu…"))
                .relative()
                .size_full()
                .bg(t.c("bg-sidebar"))
                .items_center()
                .justify_center()
                .gap(px(20.))
                .child(brand_icon(76., true, t))
                .child(loading_dots(t))
                .when(HAS_CAPTION_BUTTONS, |el| {
                    el.child(self.onboarding_title_bar(window, cx))
                })
                .into_any_element(),
        )
    }
}

fn loading_dots(t: Theme) -> AnyElement {
    let dots = move |phase: f32| {
        row().gap(px(7.)).children((0..3).map(move |i| {
            let wave = (std::f32::consts::TAU * (phase - i as f32 * 0.16)).cos();
            let opacity = if t.reduce_motion {
                0.65
            } else {
                0.6 + 0.4 * wave
            };
            div()
                .size(px(5.))
                .rounded_full()
                .bg(t.c("send").opacity(opacity))
        }))
    };
    if t.reduce_motion {
        return dots(0.).into_any_element();
    }
    div()
        .with_animation(
            "startup-dots",
            Animation::new(Duration::from_millis(1100)).repeat(),
            move |el, phase| el.child(dots(phase)),
        )
        .into_any_element()
}
