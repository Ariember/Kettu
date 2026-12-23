//! The callback never holds a borrow across TrackPopupMenu's nested Windows
//! message loop. The channel routes commands back through the owning GPUI view.
use super::super::tray_state::{TrayAction, TraySummary};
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
                AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_DISABLED,
                MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW,
                SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
                WM_APP, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL,
                WM_RBUTTONUP,
            },
        },
    },
    core::w,
};

pub(super) const CALLBACK: u32 = WM_APP + 0x4b7;
pub(super) const ICON_ID: u32 = 1;
const SUBCLASS: usize = 0x4b455454;

#[derive(Clone)]
struct Route {
    send: Sender<TrayAction>,
    summary: TraySummary,
    taskbar_created: u32,
}

thread_local! {
    static ROUTES: RefCell<HashMap<HWND, Route>> = RefCell::new(HashMap::new());
}

pub(super) struct Hook {
    hwnd: HWND,
}

impl Hook {
    pub(super) fn attach(hwnd: HWND) -> Option<(Self, Receiver<TrayAction>)> {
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
                    summary: TraySummary::default(),
                    taskbar_created,
                },
            );
        });
        Some((Self { hwnd }, receive))
    }

    pub(super) fn update(&self, summary: &TraySummary) {
        ROUTES.with_borrow_mut(|routes| {
            if let Some(route) = routes.get_mut(&self.hwnd)
                && route.summary != *summary
            {
                route.summary = summary.clone();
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
            let _ = route.send.try_send(TrayAction::Recreate);
        } else if message == CALLBACK && wparam == ICON_ID as usize {
            let action = match lparam as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(TrayAction::Show),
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

fn menu_items(summary: &TraySummary) -> Vec<(TrayAction, &'static str, &'static str)> {
    let panel_labels = if summary.panel_open {
        ("Hide tray panel", "收起快捷面板")
    } else {
        ("Tray panel", "快捷面板")
    };
    vec![
        (TrayAction::Show, "Open Kettu", "打开 Kettu"),
        (TrayAction::TogglePanel, panel_labels.0, panel_labels.1),
        (TrayAction::NewSession, "New session", "新建会话"),
        (TrayAction::Sound, "Sound", "提示音"),
        (TrayAction::Usage, "Usage", "用量"),
        (TrayAction::Routines, "Routines", "定时任务"),
        (TrayAction::Artifacts, "Artifacts", "产物"),
        (TrayAction::Marketplace, "Marketplace", "市场"),
        (TrayAction::CheckUpdates, "Check for updates", "检查更新"),
        (TrayAction::Settings, "Settings", "设置"),
        (TrayAction::Quit, "Quit Kettu", "退出 Kettu"),
    ]
}

fn menu(hwnd: HWND, route: &Route) -> Option<TrayAction> {
    let summary = &route.summary;
    let items = menu_items(summary);
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return Some(TrayAction::Show);
        }
        let append_status = |text: &str| {
            let label: Vec<u16> = text.encode_utf16().chain([0]).collect();
            AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, label.as_ptr());
        };
        append_status(&summary.state_line());
        if let Some(remote) = &summary.remote_line {
            append_status(remote);
        }
        if let Some(relay) = &summary.relay_line {
            append_status(relay);
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());

        for (i, (action, en, zh)) in items.iter().copied().enumerate() {
            if matches!(i, 3 | 4 | 8 | 10) {
                AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            }
            let label: Vec<u16> = (if summary.zh { zh } else { en })
                .encode_utf16()
                .chain([0])
                .collect();
            let flags = if matches!(action, TrayAction::Sound) && summary.sound {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_tray_menu_preserves_existing_items_and_adds_panel_and_updates() {
        let summary = TraySummary::default();
        let items = menu_items(&summary);
        let actions: Vec<TrayAction> = items.iter().map(|(action, _, _)| *action).collect();
        assert!(actions.contains(&TrayAction::Show));
        assert!(actions.contains(&TrayAction::TogglePanel));
        assert!(actions.contains(&TrayAction::NewSession));
        assert!(actions.contains(&TrayAction::Sound));
        assert!(actions.contains(&TrayAction::Usage));
        assert!(actions.contains(&TrayAction::Routines));
        assert!(actions.contains(&TrayAction::Artifacts));
        assert!(actions.contains(&TrayAction::Marketplace));
        assert!(actions.contains(&TrayAction::CheckUpdates));
        assert!(actions.contains(&TrayAction::Settings));
        assert!(actions.contains(&TrayAction::Quit));
    }
}
