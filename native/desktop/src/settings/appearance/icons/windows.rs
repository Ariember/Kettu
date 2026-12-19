//! Win32 borrows both handles for the whole window lifetime. Never release the
//! previous icons returned by WM_SETICON: those may belong to the window class.
use super::*;
use crate::settings_live::{native_hwnd, windows_icon};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON,
};

#[derive(Clone, PartialEq, Eq)]
struct Source {
    app: AppIcon,
    artwork: Option<Arc<image::RgbaImage>>,
}

impl Source {
    fn current(this: &Workbench) -> Self {
        Self {
            app: this.settings.app_icon_style,
            artwork: this.settings.theme_app(this.theme.dark),
        }
    }
}

#[derive(Default)]
pub(super) struct Icons {
    applied: Option<(Source, [OwnedIcon; 2])>,
    pending: Option<Source>,
}

struct OwnedIcon(isize);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: windows_icon creates a private HICON, owned solely by this guard.
        unsafe {
            DestroyIcon(self.0 as _);
        }
    }
}

fn prepare(app: &Source) -> Result<[OwnedIcon; 2], String> {
    let source = match &app.artwork {
        Some(image) => image.clone(),
        None => Arc::new(decode(app.app.png())?),
    };
    let make = |size| windows_icon(&scaled(&source, size)).map(|icon| OwnedIcon(icon as isize));
    Ok([make(32)?, make(64)?])
}

pub(super) fn apply(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let app = Source::current(this);
    let icons = &mut this.settings.appearance.icons.window;
    if icons.pending.as_ref() == Some(&app)
        || icons.applied.as_ref().is_some_and(|(old, _)| *old == app)
        || native_hwnd(window).is_none()
    {
        return;
    }
    icons.pending = Some(app.clone());
    let source = app.clone();
    let task = cx
        .background_executor()
        .spawn(async move { prepare(&source) });
    cx.spawn_in(window, async move |view, cx| {
        let result = task.await;
        let _ = cx.update(|window, cx| {
            let _ = view.update(cx, |this, cx| {
                let current = Source::current(this);
                let state = &mut this.settings.appearance.icons.window;
                if state.pending.as_ref() != Some(&app) {
                    return;
                }
                state.pending = None;
                if current != app {
                    return;
                }
                let Some(hwnd) = native_hwnd(window) else {
                    return;
                };
                match result {
                    Ok(handles) => {
                        // SAFETY: GPUI supplied the live HWND on its UI thread. The
                        // handles remain owned until both replacements complete.
                        unsafe {
                            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, handles[0].0);
                            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, handles[1].0);
                        }
                        state.applied = Some((app, handles));
                    }
                    Err(error) => this.notice(
                        format!(
                            "{} · {error}",
                            this.theme.setting("appearance.appIcon.name")
                        ),
                        cx,
                    ),
                }
            });
        });
    })
    .detach();
}
