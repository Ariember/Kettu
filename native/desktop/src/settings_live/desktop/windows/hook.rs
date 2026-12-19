//! The callback never holds a borrow across TrackPopupMenu's nested Windows
//! message loop. The channel routes commands back through the owning GPUI view.
use async_channel::{Receiver, Sender};
use std::{cell::RefCell, collections::HashMap, ptr};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        UI::{
            Shell::{
                DefSubclassProc, NIM_DELETE, RemoveWindowSubclass, SetWindowSubclass,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_SEPARATOR,
                MF_STRING, PostMessageW, RegisterWindowMessageW, SetForegroundWindow, TPM_NONOTIFY,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU,
                WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP,
            },
        },
    },
    core::w,
};

pub(super) const CALLBACK: u32 = WM_APP + 0x4b7;
pub(super) const ICON_ID: u32 = 1;
const SUBCLASS: usize = 0x4b455454;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Show,
    NewSession,
    Sound,
    Settings,
    Usage,
    Routines,
    Artifacts,
    Marketplace,
    Quit,
    Recreate,
}

#[derive(Clone)]
struct Route {
    send: Sender<Action>,
    zh: bool,
    sound: bool,
    taskbar_created: u32,
}

thread_local! {
    static ROUTES: RefCell<HashMap<HWND, Route>> = RefCell::new(HashMap::new());
}

pub(super) struct Hook {
    hwnd: HWND,
}

impl Hook {
    pub(super) fn attach(hwnd: HWND) -> Option<(Self, Receiver<Action>)> {
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0
            || unsafe { SetWindowSubclass(hwnd, Some(callback), SUBCLASS, 0) == 0 }
        {
            return None;
        }
        let (send, receive) = async_channel::unbounded();
        ROUTES.with_borrow_mut(|routes| {
            routes.insert(
                hwnd,
                Route {
                    send,
                    zh: false,
                    sound: false,
                    taskbar_created,
                },
            );
        });
        Some((Self { hwnd }, receive))
    }

    pub(super) fn update(&self, zh: bool, sound: bool) {
        ROUTES.with_borrow_mut(|routes| {
            if let Some(route) = routes.get_mut(&self.hwnd) {
                route.zh = zh;
                route.sound = sound;
            }
        });
    }
}

fn detach(hwnd: HWND) {
    if ROUTES
        .with_borrow_mut(|routes| routes.remove(&hwnd))
        .is_some()
    {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(callback), SUBCLASS);
            Shell_NotifyIconW(NIM_DELETE, &super::icon_data(hwnd));
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        detach(self.hwnd);
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        detach(hwnd);
    } else if (message == CALLBACK || message >= 0xc000)
        && let Some(route) = ROUTES.with_borrow(|routes| routes.get(&hwnd).cloned())
    {
        if message == route.taskbar_created {
            let _ = route.send.try_send(Action::Recreate);
        } else if message == CALLBACK && wparam == ICON_ID as usize {
            let action = match lparam as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(Action::Show),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd, &route),
                _ => None,
            };
            if let Some(action) = action {
                let _ = route.send.try_send(action);
            }
            return 0;
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn menu(hwnd: HWND, route: &Route) -> Option<Action> {
    let items = [
        (Action::Show, "Open Kettu", "打开 Kettu"),
        (Action::NewSession, "New session", "新建会话"),
        (Action::Sound, "Sound", "提示音"),
        (Action::Usage, "Usage", "用量"),
        (Action::Routines, "Routines", "定时任务"),
        (Action::Artifacts, "Artifacts", "产物"),
        (Action::Marketplace, "Marketplace", "市场"),
        (Action::Settings, "Settings", "设置"),
        (Action::Quit, "Quit Kettu", "退出 Kettu"),
    ];
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return Some(Action::Show);
        }
        for (i, (action, en, zh)) in items.iter().copied().enumerate() {
            if matches!(i, 2 | 3 | 7 | 8) {
                AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            }
            let label: Vec<u16> = (if route.zh { zh } else { en })
                .encode_utf16()
                .chain([0])
                .collect();
            let flags = if matches!(action, Action::Sound) && route.sound {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            AppendMenuW(menu, flags, i + 1, label.as_ptr());
        }
        SetForegroundWindow(hwnd);
        let index = TrackPopupMenu(
            menu,
            TPM_NONOTIFY | TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        items
            .get(index.checked_sub(1)? as usize)
            .map(|entry| entry.0)
    }
}
