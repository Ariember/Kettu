use super::{Control, FAILED, Signal, Surface, WindowGuard};
use crate::{Theme, inline_surface};
use gpui::{
    App, Bounds, Context, TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*,
    px, size,
};

struct Preview {
    surface: Surface,
    theme: Theme,
    control: Control,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .bg(self.theme.c("bg-surface"))
            .child(self.surface.clone().element(self.theme))
            .child(inline_surface::finish_frame(false))
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.control.stop();
    }
}

impl WindowGuard {
    pub(crate) fn show(&self, title: String, theme: Theme, cx: &mut App) {
        let surface = self.surface();
        let control = self.page.control.clone();
        let done = control.done.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(920.), px(720.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(320.), px(240.))),
            ..Default::default()
        };
        let signals = control.signals.clone();
        let opening = cx.open_window(options, move |_, cx| {
            cx.new(|_| Preview {
                surface,
                theme,
                control,
            })
        });
        cx.spawn(async move |cx| {
            let Ok(handle) = opening.await else {
                let _ = signals.send(Signal::Failed(FAILED));
                return;
            };
            let _ = done.recv().await;
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }
}
