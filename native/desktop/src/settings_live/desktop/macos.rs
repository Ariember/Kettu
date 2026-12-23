//! macOS menu bar icon (`NSStatusBar` / `NSStatusItem`), Dock badge
//! (`NSDockTile.setBadgeLabel:`), Dock menu, and background hide integration.
//!
//! Reuses the locked `objc2` / `objc2-foundation` / `objc2-app-kit` crates
//! already pulled by `gpui-pre-macos`. Menu, icon, tooltip, and badge updates
//! are deduplicated so steady-state frames do zero AppKit work.
use super::{
    tray_platform::{
        MacStatusClick, dock_badge_label, encode_tray_png, macos_action_from_tag, macos_action_tag,
        macos_icon_is_template, macos_status_click_action,
    },
    tray_state::{TrayAction, TraySummary},
};
use crate::{
    Workbench,
    settings::{AppIcon, TrayStyle},
};
use async_channel::Sender;
use gpui::{Context, MenuItem, Task, Window, actions};
use image::RgbaImage;
use objc2::{
    AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventMask,
    NSEventModifierFlags, NSEventType, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSData, NSPoint, NSSize, NSString};
use std::sync::{Arc, Mutex, OnceLock};

actions!(
    kettu_tray,
    [
        NoopStatus,
        ShowWindow,
        TogglePanel,
        NewSession,
        ToggleSound,
        OpenUsage,
        OpenRoutines,
        OpenArtifacts,
        OpenMarketplace,
        CheckUpdates,
        OpenSettings,
        QuitApp,
    ]
);

static DISPATCH: OnceLock<Mutex<Option<Sender<TrayAction>>>> = OnceLock::new();
static CURRENT_SUMMARY: OnceLock<Mutex<TraySummary>> = OnceLock::new();

fn dispatch_sender() -> &'static Mutex<Option<Sender<TrayAction>>> {
    DISPATCH.get_or_init(|| Mutex::new(None))
}

fn current_summary() -> &'static Mutex<TraySummary> {
    CURRENT_SUMMARY.get_or_init(|| Mutex::new(TraySummary::default()))
}

fn send_tray_action(action: TrayAction) {
    if let Ok(guard) = dispatch_sender().lock()
        && let Some(sender) = guard.as_ref()
    {
        let _ = sender.try_send(action);
    }
}

/// Hides the macOS application (`NSApplication.hide:`), keeping the Dock icon,
/// menu bar status item, and local agent host running in the background.
pub(super) fn hide_native_app() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).hide(None);
    }
}

fn apply_dock_badge(count: u32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let tile = NSApplication::sharedApplication(mtm).dockTile();
    let label = dock_badge_label(count).map(|text| NSString::from_str(&text));
    tile.setBadgeLabel(label.as_deref());
    tile.display();
}

struct StatusTargetIvars;

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and `KettuStatusBarTarget`
    // does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusTargetIvars]
    struct KettuStatusBarTarget;

    unsafe impl NSObjectProtocol for KettuStatusBarTarget {}

    impl KettuStatusBarTarget {
        #[unsafe(method(handleStatusClick:))]
        fn handle_status_click(&self, sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            let (is_right, alt_or_ctrl) = app
                .currentEvent()
                .map(|event| {
                    let right = event.r#type() == NSEventType::RightMouseUp;
                    let flags = event.modifierFlags();
                    let modified = flags.contains(NSEventModifierFlags::Option)
                        || flags.contains(NSEventModifierFlags::Control);
                    (right, modified)
                })
                .unwrap_or((false, false));

            match macos_status_click_action(is_right, alt_or_ctrl) {
                MacStatusClick::TogglePanel => send_tray_action(TrayAction::TogglePanel),
                MacStatusClick::PopUpMenu => {
                    let summary = current_summary()
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let menu = build_ns_menu(mtm, &summary, self);
                    if let Some(button) = sender.and_then(|obj| obj.downcast_ref::<NSStatusBarButton>())
                    {
                        let _ = menu.popUpMenuPositioningItem_atLocation_inView(
                            None,
                            NSPoint::new(0.0, 0.0),
                            Some(button),
                        );
                    }
                }
            }
        }

        #[unsafe(method(handleMenuItem:))]
        fn handle_menu_item(&self, sender: Option<&AnyObject>) {
            if let Some(item) = sender.and_then(|obj| obj.downcast_ref::<NSMenuItem>())
                && let Some(action) = macos_action_from_tag(item.tag())
            {
                send_tray_action(action);
            }
        }
    }
);

impl KettuStatusBarTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(StatusTargetIvars);
        // SAFETY: `NSObject`'s designated initializer `init` is always valid.
        unsafe { msg_send![super(this), init] }
    }
}

fn add_disabled_ns_item(mtm: MainThreadMarker, menu: &NSMenu, label: &str) {
    let title = NSString::from_str(label);
    let empty = NSString::from_str("");
    // SAFETY: valid title/empty keyEquivalent strings on main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &title, None, &empty)
    };
    item.setEnabled(false);
    menu.addItem(&item);
}

fn add_action_ns_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    label: &str,
    action: TrayAction,
    checked: Option<bool>,
    target: &KettuStatusBarTarget,
) {
    let title = NSString::from_str(label);
    let empty = NSString::from_str("");
    // SAFETY: selector `handleMenuItem:` matches `KettuStatusBarTarget::handle_menu_item`.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title,
            Some(sel!(handleMenuItem:)),
            &empty,
        )
    };
    item.setTag(macos_action_tag(action));
    if let Some(on) = checked {
        item.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
    // SAFETY: `target` outlives the popup menu invocation on the main thread.
    unsafe { item.setTarget(Some(target)) };
    menu.addItem(&item);
}

fn build_ns_menu(
    mtm: MainThreadMarker,
    summary: &TraySummary,
    target: &KettuStatusBarTarget,
) -> Retained<NSMenu> {
    let zh = summary.zh;
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Kettu"));
    if let Some(relay) = &summary.relay_line {
        add_disabled_ns_item(mtm, &menu, relay);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    } else if summary.running > 0 || summary.waiting > 0 {
        add_disabled_ns_item(mtm, &menu, &summary.state_line());
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "打开 Kettu" } else { "Open Kettu" },
        TrayAction::Show,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if summary.panel_open {
            if zh {
                "收起快捷面板"
            } else {
                "Hide menu bar panel"
            }
        } else if zh {
            "快捷面板"
        } else {
            "Menu bar panel"
        },
        TrayAction::TogglePanel,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "新建会话" } else { "New session" },
        TrayAction::NewSession,
        None,
        target,
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "提示音" } else { "Sound" },
        TrayAction::Sound,
        Some(summary.sound),
        target,
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "用量" } else { "Usage" },
        TrayAction::Usage,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "定时任务" } else { "Routines" },
        TrayAction::Routines,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "产物" } else { "Artifacts" },
        TrayAction::Artifacts,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "市场" } else { "Marketplace" },
        TrayAction::Marketplace,
        None,
        target,
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_action_ns_item(
        mtm,
        &menu,
        if zh {
            "检查更新"
        } else {
            "Check for updates"
        },
        TrayAction::CheckUpdates,
        None,
        target,
    );
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "设置" } else { "Settings" },
        TrayAction::Settings,
        None,
        target,
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_action_ns_item(
        mtm,
        &menu,
        if zh { "退出 Kettu" } else { "Quit Kettu" },
        TrayAction::Quit,
        None,
        target,
    );
    menu
}

struct NativeStatusItem {
    item: Retained<NSStatusItem>,
    target: Retained<KettuStatusBarTarget>,
}

impl NativeStatusItem {
    fn create(mtm: MainThreadMarker) -> Self {
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let target = KettuStatusBarTarget::new(mtm);
        if let Some(button) = item.button(mtm) {
            button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
            // SAFETY: `target` is owned by `NativeStatusItem` for the lifetime of `item`,
            // and selector `handleStatusClick:` matches `KettuStatusBarTarget::handle_status_click`.
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(sel!(handleStatusClick:)));
            }
        }
        Self { item, target }
    }

    fn set_image(&self, mtm: MainThreadMarker, png: &[u8], template: bool) -> bool {
        let data = NSData::with_bytes(png);
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
            return false;
        };
        image.setSize(NSSize::new(18.0, 18.0));
        image.setTemplate(template);
        let Some(button) = self.item.button(mtm) else {
            return false;
        };
        button.setImage(Some(&image));
        true
    }

    fn set_tooltip(&self, mtm: MainThreadMarker, tip: &str) {
        if let Some(button) = self.item.button(mtm) {
            let text = NSString::from_str(tip);
            button.setToolTip(Some(&text));
        }
    }
}

impl Drop for NativeStatusItem {
    fn drop(&mut self) {
        let _ = &self.target;
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

#[derive(Clone)]
struct IconSpec {
    style: Option<TrayStyle>,
    color: String,
    app: AppIcon,
    dark: bool,
    artwork: Option<Arc<RgbaImage>>,
}

impl IconSpec {
    fn matches(&self, app: &Workbench) -> bool {
        self.dark == app.theme.dark
            && self.app == app.settings.app_icon_style
            && self.style == app.settings.tray_icon_style
            && self.color == app.settings.tray_icon_color
            && match (&self.artwork, app.settings.theme_tray(app.theme.dark)) {
                (None, None) => true,
                (Some(applied), Some(current)) => Arc::ptr_eq(applied, &current),
                _ => false,
            }
    }
}

#[derive(Default)]
pub(in crate::settings_live) struct Tray {
    attached: bool,
    events: Option<Task<()>>,
    drawing: Option<Task<()>>,
    status_item: Option<NativeStatusItem>,
    last_summary: Option<TraySummary>,
    last_tip: String,
    last_badge: Option<u32>,
    requested_icon: Option<IconSpec>,
    visible: bool,
    login_hidden: bool,
}

impl Tray {
    pub(super) fn new(login_hidden: bool) -> Self {
        Self {
            login_hidden,
            ..Self::default()
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.visible && self.status_item.is_some()
    }

    fn remove_status_item(&mut self) {
        self.drawing = None;
        self.requested_icon = None;
        self.status_item = None;
        self.last_tip.clear();
        self.visible = false;
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove_status_item();
        if self.last_badge.is_some_and(|count| count > 0) {
            apply_dock_badge(0);
        }
        if self.attached
            && let Ok(mut guard) = dispatch_sender().lock()
        {
            *guard = None;
        }
    }
}

fn disabled_item(label: impl Into<gpui::SharedString>) -> MenuItem {
    MenuItem::Action {
        name: label.into(),
        action: Box::new(NoopStatus),
        os_action: None,
        checked: false,
        disabled: true,
    }
}

fn checked_item(
    label: impl Into<gpui::SharedString>,
    action: impl gpui::Action,
    checked: bool,
) -> MenuItem {
    MenuItem::Action {
        name: label.into(),
        action: Box::new(action),
        os_action: None,
        checked,
        disabled: false,
    }
}

fn build_dock_menu(summary: &TraySummary) -> Vec<MenuItem> {
    let zh = summary.zh;
    let mut items = Vec::with_capacity(14);
    if let Some(relay) = &summary.relay_line {
        items.push(disabled_item(relay.clone()));
        items.push(MenuItem::separator());
    } else if summary.running > 0 || summary.waiting > 0 {
        items.push(disabled_item(summary.state_line()));
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action(
        if zh { "打开 Kettu" } else { "Open Kettu" },
        ShowWindow,
    ));
    items.push(MenuItem::action(
        if summary.panel_open {
            if zh {
                "收起快捷面板"
            } else {
                "Hide menu bar panel"
            }
        } else if zh {
            "快捷面板"
        } else {
            "Menu bar panel"
        },
        TogglePanel,
    ));
    items.push(MenuItem::action(
        if zh { "新建会话" } else { "New session" },
        NewSession,
    ));
    items.push(MenuItem::separator());
    items.push(checked_item(
        if zh { "提示音" } else { "Sound" },
        ToggleSound,
        summary.sound,
    ));
    items.push(MenuItem::separator());
    items.push(MenuItem::action(
        if zh { "用量" } else { "Usage" },
        OpenUsage,
    ));
    items.push(MenuItem::action(
        if zh { "定时任务" } else { "Routines" },
        OpenRoutines,
    ));
    items.push(MenuItem::action(
        if zh { "产物" } else { "Artifacts" },
        OpenArtifacts,
    ));
    items.push(MenuItem::action(
        if zh { "市场" } else { "Marketplace" },
        OpenMarketplace,
    ));
    items.push(MenuItem::separator());
    items.push(MenuItem::action(
        if zh {
            "检查更新"
        } else {
            "Check for updates"
        },
        CheckUpdates,
    ));
    items.push(MenuItem::action(
        if zh { "设置" } else { "Settings" },
        OpenSettings,
    ));
    items.push(MenuItem::separator());
    items.push(MenuItem::action(
        if zh { "退出 Kettu" } else { "Quit Kettu" },
        QuitApp,
    ));
    items
}

impl Workbench {
    fn attach_macos_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (send, receive) = async_channel::unbounded();
        if let Ok(mut guard) = dispatch_sender().lock() {
            *guard = Some(send);
        }
        cx.on_action(|_: &NoopStatus, _| {});
        cx.on_action(|_: &ShowWindow, _| send_tray_action(TrayAction::Show));
        cx.on_action(|_: &TogglePanel, _| send_tray_action(TrayAction::TogglePanel));
        cx.on_action(|_: &NewSession, _| send_tray_action(TrayAction::NewSession));
        cx.on_action(|_: &ToggleSound, _| send_tray_action(TrayAction::Sound));
        cx.on_action(|_: &OpenUsage, _| send_tray_action(TrayAction::Usage));
        cx.on_action(|_: &OpenRoutines, _| send_tray_action(TrayAction::Routines));
        cx.on_action(|_: &OpenArtifacts, _| send_tray_action(TrayAction::Artifacts));
        cx.on_action(|_: &OpenMarketplace, _| send_tray_action(TrayAction::Marketplace));
        cx.on_action(|_: &CheckUpdates, _| send_tray_action(TrayAction::CheckUpdates));
        cx.on_action(|_: &OpenSettings, _| send_tray_action(TrayAction::Settings));
        cx.on_action(|_: &QuitApp, _| send_tray_action(TrayAction::Quit));

        let tray = &mut self.live_settings.desktop.tray;
        tray.attached = true;
        tray.events = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(action) = receive.recv().await {
                if !matches!(
                    cx.update(|window, cx| this
                        .update(cx, |this, cx| this.dispatch_tray_action(action, window, cx))),
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        }));
    }

    fn finish_macos_tray_icon(
        &mut self,
        rendered: Result<(Vec<u8>, bool), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hide_after_login = self.background_on_close() && !window.is_window_active();
        let tip = TraySummary::from_workbench(self).tooltip();
        let tray = &mut self.live_settings.desktop.tray;
        tray.drawing = None;
        if !self.settings.tray_icon_visible {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let at_login = std::mem::take(&mut tray.login_hidden);
        let Ok((png, template)) = rendered else {
            return;
        };
        let item = tray
            .status_item
            .get_or_insert_with(|| NativeStatusItem::create(mtm));
        if item.set_image(mtm, &png, template) {
            item.set_tooltip(mtm, &tip);
            tray.last_tip = tip;
            tray.visible = true;
            if at_login && hide_after_login {
                hide_native_app();
            }
        }
        cx.notify();
    }

    pub(super) fn sync_macos_indicators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_settings.loaded() || !self.system_notifications_available() {
            return;
        }
        if !self.live_settings.desktop.tray.attached {
            self.attach_macos_tray(window, cx);
        }

        // 1. Sync macOS Dock tile badge count (`NSDockTile.setBadgeLabel:`).
        let badge = self.host_notification_badge();
        if self.live_settings.desktop.tray.last_badge != Some(badge) {
            self.live_settings.desktop.tray.last_badge = Some(badge);
            apply_dock_badge(badge);
        }

        // 2. Sync Dock menu & cached status bar popup summary.
        let summary = TraySummary::from_workbench(self);
        let tip = summary.tooltip();
        if self.live_settings.desktop.tray.last_summary.as_ref() != Some(&summary) {
            self.live_settings.desktop.tray.last_summary = Some(summary.clone());
            if let Ok(mut guard) = current_summary().lock() {
                *guard = summary.clone();
            }
            cx.set_dock_menu(build_dock_menu(&summary));
        }

        // 3. Sync native `NSStatusBar` menu bar icon.
        let visible = self.settings.tray_icon_visible;
        if !visible {
            let tray = &mut self.live_settings.desktop.tray;
            tray.login_hidden = false;
            if tray.status_item.is_some() || tray.requested_icon.is_some() {
                tray.remove_status_item();
            }
            return;
        }
        let icon_matches = self
            .live_settings
            .desktop
            .tray
            .requested_icon
            .as_ref()
            .is_some_and(|spec| spec.matches(self));
        let tray = &mut self.live_settings.desktop.tray;
        if icon_matches {
            if tray.last_tip != tip
                && let Some(mtm) = MainThreadMarker::new()
                && let Some(item) = &tray.status_item
            {
                item.set_tooltip(mtm, &tip);
                tray.last_tip = tip;
            }
            return;
        }
        let spec = IconSpec {
            style: self.settings.tray_icon_style,
            color: self.settings.tray_icon_color.clone(),
            app: self.settings.app_icon_style,
            dark: self.theme.dark,
            artwork: self.settings.theme_tray(self.theme.dark),
        };
        let template = macos_icon_is_template(spec.style, spec.artwork.is_some());
        tray.requested_icon = Some(spec.clone());
        let work = cx.background_executor().spawn(async move {
            let rgba = if let Some(image) = spec.artwork {
                (*image).clone()
            } else {
                TrayStyle::rgba(spec.style, &spec.color, spec.app, spec.dark)?
            };
            encode_tray_png(&rgba).map(|png| (png, template))
        });
        tray.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let rendered = work.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    this.finish_macos_tray_icon(rendered, window, cx)
                })
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_dock_menu_includes_relay_status_and_panel_toggle() {
        let summary = TraySummary {
            zh: false,
            sound: true,
            panel_open: false,
            running: 1,
            waiting: 0,
            remote_line: None,
            relay_line: Some("Relay connected".into()),
        };
        let menu = build_dock_menu(&summary);
        assert!(matches!(
            menu.first(),
            Some(MenuItem::Action { name, disabled: true, .. }) if name.as_ref() == "Relay connected"
        ));
        assert!(menu.iter().any(|item| matches!(
            item,
            MenuItem::Action { name, checked: true, .. } if name.as_ref() == "Sound"
        )));
        assert!(menu.iter().any(|item| matches!(
            item,
            MenuItem::Action { name, .. } if name.as_ref() == "Menu bar panel"
        )));
    }
}
