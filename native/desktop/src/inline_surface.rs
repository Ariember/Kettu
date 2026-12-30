//! The GPUI paint pass only publishes geometry. All changes to a WebView
//! host HWND run on its owning STA, including clipping scrolled content.
use gpui::{Bounds, Pixels, Window, canvas, prelude::*};
use std::{
    cell::RefCell,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT,
        ICoreWebView2_19, ICoreWebView2Controller,
    },
    MoveFocusRequestedEventHandler,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_F6};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
    },
    UI::WindowsAndMessaging::*,
};
use windows::core::Interface;

// Avoid trimming during short tab switches, modal dialogs or initial layout.
const IDLE_DELAY: Duration = Duration::from_secs(30);
pub(crate) const IDLE_TIMER: usize = 0x4b57;

// Run only on the owning worker after releasing COM. WebView2 can keep files
// locked briefly while the last controller's browser process exits.
pub(crate) fn cleanup_profile(folder: tempfile::TempDir) {
    let path = folder.keep();
    for attempt in 0..30 {
        match std::fs::remove_dir_all(&path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt < 29 => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => eprintln!(
                "Could not remove temporary WebView2 profile ({:?})",
                e.kind()
            ),
        }
    }
}

fn return_focus(hwnd: HWND) -> bool {
    // SetParent associates the worker and GPUI input queues. A standalone or
    // hidden WebView has no parent to focus.
    unsafe {
        let Ok(parent) = GetParent(hwnd) else {
            return false;
        };
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let _ = SetFocus(Some(parent));
        GetFocus() == parent
    }
}

pub(crate) fn install_focus_exit(
    controller: &ICoreWebView2Controller,
    hwnd: HWND,
) -> Result<(), &'static str> {
    let tab = MoveFocusRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args
            && return_focus(hwnd)
        {
            unsafe {
                args.SetHandled(true)?;
            }
        }
        Ok(())
    }));
    let cycle = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut key = 0;
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            unsafe {
                args.VirtualKey(&mut key)?;
                args.KeyEventKind(&mut kind)?;
                if key == u32::from(VK_F6.0)
                    && kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && return_focus(hwnd)
                {
                    args.SetHandled(true)?;
                }
            }
        }
        Ok(())
    }));
    let mut token = 0;
    // Both callbacks run on the controller STA and are retired by Controller.Close.
    unsafe {
        controller
            .add_MoveFocusRequested(&tab, &mut token)
            .and_then(|_| controller.add_AcceleratorKeyPressed(&cycle, &mut token))
            .map_err(|_| "request_failed")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    parent: isize,
    rect: [i32; 4],
    clip: [i32; 4],
    overlays: [Option<Cutout>; 4],
    disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cutout {
    rect: [i32; 4],
    diameter: i32,
}

impl Placement {
    fn exclude(&mut self, bounds: Bounds<Pixels>, radius: f32, scale: f32, modal: bool) {
        let [x, y, ..] = self.rect;
        let physical = |p: Pixels| (f32::from(p) * scale).round() as i32;
        let rect = [
            physical(bounds.left()) - x,
            physical(bounds.top()) - y,
            physical(bounds.right()) - x,
            physical(bounds.bottom()) - y,
        ];
        self.disabled |= modal;
        if rect[2] <= self.clip[0]
            || rect[3] <= self.clip[1]
            || rect[0] >= self.clip[2]
            || rect[1] >= self.clip[3]
        {
            return;
        }
        if let Some(slot) = self.overlays.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Cutout {
                rect,
                diameter: (2. * radius * scale).round() as i32,
            });
        }
    }
}

fn placement(
    parent: isize,
    bounds: Bounds<Pixels>,
    mask: Bounds<Pixels>,
    scale: f32,
) -> Option<Placement> {
    let physical = |p: Pixels| (f32::from(p) * scale).round() as i32;
    let x = physical(bounds.left());
    let y = physical(bounds.top());
    let w = physical(bounds.right()) - x;
    let h = physical(bounds.bottom()) - y;
    let clip = [
        (physical(mask.left()) - x).max(0),
        (physical(mask.top()) - y).max(0),
        (physical(mask.right()) - x).min(w),
        (physical(mask.bottom()) - y).min(h),
    ];
    (clip[2] > clip[0] && clip[3] > clip[1]).then_some(Placement {
        parent,
        rect: [x, y, w, h],
        clip,
        overlays: [None; 4],
        disabled: false,
    })
}

#[derive(Default)]
struct State {
    hwnd: isize,
    desired: Option<Placement>,
    focus_requested: bool,
}

impl State {
    fn wake(&self) {
        if self.hwnd != 0 {
            // Wake the worker without sending geometry through a window message.
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Surface(Arc<Mutex<State>>);

struct Slot {
    surface: Weak<Mutex<State>>,
    parent: isize,
    painted: Option<Placement>,
}

thread_local! {
    static SLOTS: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
}

impl Surface {
    // A child HWND paints above GPUI. Punch out the actual painted bounds of
    // floating controls on this surface only, without resizing the document.
    pub(crate) fn overlay(self, radius: f32, modal: bool) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let surface = Arc::downgrade(&self.0);
                SLOTS.with_borrow_mut(|slots| {
                    if let Some(placement) = slots
                        .iter_mut()
                        .find(|slot| slot.surface.ptr_eq(&surface))
                        .and_then(|slot| slot.painted.as_mut())
                    {
                        placement.exclude(bounds, radius, window.scale_factor(), modal);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    pub(crate) fn element(self, t: crate::ui::Theme) -> impl IntoElement {
        let focus = self.clone();
        gpui::div()
            .id(("inline-webview", Arc::as_ptr(&self.0) as usize))
            .size_full()
            .role(gpui::Role::Group)
            .aria_label(t.tr(
                "Press Enter to focus this view and F6 to return",
                "按回车进入此视图，按 F6 返回",
            ))
            .focusable()
            .tab_stop(true)
            .border_1()
            .border_color(t.c("border-subtle"))
            .focus_visible(move |s| s.border_color(t.c("focus")))
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key.as_str() == "enter"
                    && event.keystroke.modifiers == gpui::Modifiers::default()
                {
                    cx.stop_propagation();
                    let mut state = focus.0.lock().unwrap();
                    if state.desired.is_some() {
                        state.focus_requested = true;
                        state.wake();
                    }
                }
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let Some(parent) = crate::settings_live::native_hwnd(window) else {
                            return;
                        };
                        let parent = parent as isize;
                        let painted = placement(
                            parent,
                            bounds,
                            window.content_mask().bounds,
                            window.scale_factor(),
                        );
                        let surface = Arc::downgrade(&self.0);
                        SLOTS.with_borrow_mut(|slots| {
                            if let Some(slot) =
                                slots.iter_mut().find(|s| s.surface.ptr_eq(&surface))
                            {
                                slot.painted = painted;
                            } else {
                                slots.push(Slot {
                                    surface,
                                    parent,
                                    painted,
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
    }

    pub(crate) fn attach(&self, hwnd: HWND) -> Worker {
        self.0.lock().unwrap().hwnd = hwnd.0 as isize;
        Worker {
            surface: self.clone(),
            hwnd,
            applied: None,
            rendering: Rendering::Active,
            attached: Instant::now(),
        }
    }
}

// A notification can overlap several embedded views, including a view in a split.
pub(crate) fn notification_overlay(radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let Some(parent) = crate::settings_live::native_hwnd(window) else {
                return;
            };
            SLOTS.with_borrow_mut(|slots| {
                for slot in slots.iter_mut().filter(|s| s.parent == parent as isize) {
                    if let Some(placement) = slot.painted.as_mut() {
                        placement.exclude(bounds, radius, window.scale_factor(), false);
                    }
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

// Last child of the workbench. Offscreen or virtualized rows do not paint,
// so a surface left over from a previous frame must be hidden here.
pub(crate) fn finish_frame(blocked: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| publish(window, blocked || !window.is_visible()),
    )
    .absolute()
    .inset_0()
}

// Also called on minimize: an invisible window may never paint another frame.
pub(crate) fn publish(window: &Window, blocked: bool) {
    let Some(parent) = crate::settings_live::native_hwnd(window) else {
        return;
    };
    SLOTS.with_borrow_mut(|slots| {
        slots.retain_mut(|slot| {
            let Some(surface) = slot.surface.upgrade() else {
                return false;
            };
            if slot.parent != parent as isize {
                return true;
            }
            let next = slot.painted.take().filter(|_| !blocked);
            let mut state = surface.lock().unwrap();
            if state.desired != next {
                state.desired = next;
                state.wake();
            }
            true
        })
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rendering {
    Active,
    Hidden(Instant),
    Idle,
}

impl Rendering {
    fn next(self, visible: bool, now: Instant) -> Self {
        if visible {
            return Self::Active;
        }
        match self {
            Self::Active => Self::Hidden(now + IDLE_DELAY),
            Self::Hidden(deadline) if now >= deadline => Self::Idle,
            _ => self,
        }
    }
}

fn memory_target(controller: &ICoreWebView2Controller, idle: bool) {
    // Older runtimes still throttle painting via SetIsVisible. Keep scripts,
    // media and bridge connections alive even when requesting a smaller working set.
    unsafe {
        let Ok(view) = controller
            .CoreWebView2()
            .and_then(|v| v.cast::<ICoreWebView2_19>())
        else {
            return;
        };
        let level = if idle {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        if let Err(error) = view.SetMemoryUsageTargetLevel(level) {
            eprintln!("WebView2 memory target unavailable ({:?})", error.code());
        }
    }
}

pub(crate) struct Worker {
    surface: Surface,
    hwnd: HWND,
    applied: Option<Placement>,
    rendering: Rendering,
    attached: Instant,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.rendering, Rendering::Hidden(_)) {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), IDLE_TIMER);
            }
        }
        self.surface.0.lock().unwrap().hwnd = 0;
    }
}

impl Worker {
    pub(crate) fn sync_embedded(
        &mut self,
        controller: Option<&ICoreWebView2Controller>,
    ) -> Result<(), &'static str> {
        // PDF.js and other embedded documents need their first animation
        // frame before GPUI can place them. Do not suppress that frame.
        let mounting = self.applied.is_none()
            && self.rendering == Rendering::Active
            && self.attached.elapsed() < IDLE_DELAY;
        self.sync_at(controller, mounting, Instant::now())
    }

    pub(crate) fn idle(&self) -> bool {
        self.rendering == Rendering::Idle
    }

    pub(crate) fn sync_at(
        &mut self,
        controller: Option<&ICoreWebView2Controller>,
        keep_rendering: bool,
        now: Instant,
    ) -> Result<(), &'static str> {
        let (next, focus) = {
            let mut state = self.surface.0.lock().unwrap();
            (state.desired, std::mem::take(&mut state.focus_requested))
        };
        let moved = self.applied != next;
        self.position(next)?;
        if let Some(controller) = controller {
            // CDP pointer input needs a visible renderer even with a hidden host HWND.
            let rendering = self.rendering.next(keep_rendering || next.is_some(), now);
            if rendering != self.rendering {
                self.set_rendering(controller, rendering)?;
            }
            if next.is_none() {
                return Ok(());
            }
            // WebView2 uses screen coordinates for IME candidate and popup placement.
            unsafe {
                if moved {
                    let _ = controller.NotifyParentWindowPositionChanged();
                }
                if focus {
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT);
                }
            }
        }
        Ok(())
    }

    fn set_rendering(
        &mut self,
        controller: &ICoreWebView2Controller,
        next: Rendering,
    ) -> Result<(), &'static str> {
        // The timer only wakes the STA once; already queued ticks are harmless
        // because sync checks the current placement and the absolute deadline.
        unsafe {
            if matches!(self.rendering, Rendering::Hidden(_)) {
                let _ = KillTimer(Some(self.hwnd), IDLE_TIMER);
            }
            if self.rendering == Rendering::Idle {
                memory_target(controller, false);
            }
            if next == Rendering::Active || self.rendering == Rendering::Active {
                controller
                    .SetIsVisible(next == Rendering::Active)
                    .map_err(|_| "request_failed")?;
            }
            self.rendering = next;
            if matches!(next, Rendering::Hidden(_))
                && SetTimer(
                    Some(self.hwnd),
                    IDLE_TIMER,
                    IDLE_DELAY.as_millis() as u32,
                    None,
                ) == 0
            {
                // If a timer could not be allocated, trim the already hidden view now.
                self.rendering = Rendering::Idle;
            }
            if self.rendering == Rendering::Idle {
                memory_target(controller, true);
            }
        }
        Ok(())
    }

    fn position(&mut self, next: Option<Placement>) -> Result<(), &'static str> {
        if self.applied == next {
            return Ok(());
        }
        let hwnd = self.hwnd;
        // SAFETY: The worker owns this HWND until the message pump exits.
        // Check the GPUI parent is still in our process before attaching.
        unsafe {
            let Some(p) = next else {
                if IsChild(hwnd, GetFocus()).as_bool() || GetFocus() == hwnd {
                    return_focus(hwnd);
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                self.applied = None;
                return Ok(());
            };
            let parent = HWND(p.parent as _);
            if GetParent(hwnd).ok() != Some(parent) {
                let mut pid = 0;
                GetWindowThreadProcessId(parent, Some(&mut pid));
                if pid != std::process::id() {
                    return Err("request_failed");
                }
                let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
                SetWindowLongPtrW(hwnd, GWL_STYLE, style.0 as isize);
                let _ = SetParent(hwnd, Some(parent));
                if GetParent(hwnd).ok() != Some(parent) {
                    return Err("request_failed");
                }
            }
            let [left, top, right, bottom] = p.clip;
            let region = CreateRectRgn(left, top, right, bottom);
            if region.is_invalid() {
                return Err("request_failed");
            }
            for cut in p.overlays.iter().flatten() {
                let [l, t, r, b] = cut.rect;
                let hole = CreateRoundRectRgn(l, t, r + 1, b + 1, cut.diameter, cut.diameter);
                if hole.is_invalid() {
                    let _ = DeleteObject(region.into());
                    return Err("request_failed");
                }
                let combined = CombineRgn(Some(region), Some(region), Some(hole), RGN_DIFF);
                let _ = DeleteObject(hole.into());
                if combined.0 == 0 {
                    let _ = DeleteObject(region.into());
                    return Err("request_failed");
                }
            }
            if SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
                return Err("request_failed");
            }
            if self.applied.is_none_or(|prev| prev.disabled != p.disabled) {
                let _ = EnableWindow(hwnd, !p.disabled);
            }
            let [x, y, w, h] = p.rect;
            SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            )
            .map_err(|_| "request_failed")?;
        }
        self.applied = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn placement_parents_resizes_and_hides_an_actual_child_window() {
        use windows::{
            Win32::{
                Foundation::RECT,
                Graphics::Gdi::{GetWindowRgn, PtInRegion},
                UI::Input::KeyboardAndMouse::IsWindowEnabled,
            },
            core::w,
        };
        // Both windows are owned by this test thread. The parent stays hidden.
        unsafe {
            let create = || {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!(""),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    640,
                    480,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let parent = create();
            let child = create();
            let surface = Surface::default();
            let mut worker = surface.attach(child);
            let mut pos = Placement {
                parent: parent.0 as isize,
                rect: [24, -16, 400, 240],
                clip: [0, 16, 400, 240],
                overlays: [None; 4],
                disabled: false,
            };
            worker.position(Some(pos)).unwrap();
            assert_eq!(GetParent(child).unwrap(), parent);
            assert_ne!(GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
            pos.rect[2] = 320;
            pos.clip[2] = 320;
            worker.position(Some(pos)).unwrap();
            let mut bounds = RECT::default();
            GetClientRect(child, &mut bounds).unwrap();
            assert_eq!((bounds.right, bounds.bottom), (320, 240));
            pos.exclude(
                Bounds::new(point(px(64.), px(32.)), size(px(100.), px(60.))),
                12.,
                1.,
                true,
            );
            worker.position(Some(pos)).unwrap();
            let region = CreateRectRgn(0, 0, 0, 0);
            assert!(!region.is_invalid());
            assert_ne!(GetWindowRgn(child, region).0, 0);
            assert!(!IsWindowEnabled(child).as_bool());
            assert!(!PtInRegion(region, 84, 78).as_bool());
            assert!(PtInRegion(region, 40, 48).as_bool());
            assert!(!PtInRegion(region, 40, 8).as_bool());
            pos.overlays = [None; 4];
            pos.disabled = false;
            worker.position(Some(pos)).unwrap();
            assert_ne!(GetWindowRgn(child, region).0, 0);
            assert!(IsWindowEnabled(child).as_bool());
            assert!(PtInRegion(region, 84, 78).as_bool());
            assert!(DeleteObject(region.into()).as_bool());
            worker.position(None).unwrap();
            assert_eq!(GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
            drop(worker);
            DestroyWindow(parent).unwrap();
        }
    }

    #[test]
    fn popovers_use_frame_relative_device_pixels_and_block_input_only_when_modal() {
        let frame = Bounds::new(point(px(60.), px(40.)), size(px(400.), px(300.)));
        let mut p = placement(7, frame, frame, 1.5).unwrap();
        p.exclude(
            Bounds::new(point(px(80.), px(240.)), size(px(100.), px(48.))),
            10.,
            1.5,
            false,
        );
        assert_eq!(
            p.overlays[0],
            Some(Cutout {
                rect: [30, 300, 180, 372],
                diameter: 30
            })
        );
        assert!(!p.disabled);
        p.exclude(
            Bounds::new(point(px(0.), px(0.)), size(px(44.), px(32.))),
            8.,
            1.5,
            true,
        );
        assert!(p.overlays[1].is_none());
        assert!(p.disabled);
    }

    #[test]
    fn scrolled_content_keeps_its_full_size_and_clips_at_device_scale() {
        let bounds = Bounds::new(point(px(10.), px(-40.)), size(px(100.), px(120.)));
        let mask = Bounds::new(point(px(0.), px(0.)), size(px(80.), px(100.)));
        let p = placement(1, bounds, mask, 1.5).unwrap();
        assert_eq!(p.rect, [15, -60, 150, 180]);
        assert_eq!(p.clip, [0, 60, 105, 180]);
        assert!(
            placement(
                1,
                bounds,
                Bounds::new(point(px(0.), px(80.)), mask.size),
                1.
            )
            .is_none()
        );
    }

    #[test]
    fn idle_deadline_survives_geometry_changes_and_resets_on_reveal() {
        let start = Instant::now();
        let hidden = Rendering::Active.next(false, start);
        let brief = start + IDLE_DELAY / 2;
        assert_eq!(hidden.next(false, brief), hidden);
        assert_eq!(hidden.next(true, brief), Rendering::Active);
        assert_eq!(hidden.next(false, start + IDLE_DELAY), Rendering::Idle);
        assert_eq!(Rendering::Idle.next(true, brief), Rendering::Active);
        let again = hidden.next(true, brief).next(false, brief);
        assert_eq!(again.next(false, start + IDLE_DELAY), again);
    }
}
