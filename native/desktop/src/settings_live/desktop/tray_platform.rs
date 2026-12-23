//! Cross-platform pure tray/Dock protocol encoding, icon polarity, and
//! background-close decision helpers shared across macOS, Linux, and Windows.
//!
//! Kept free of OS-specific crates so every protocol encoder and policy helper
//! compiles and runs unit tests on all host platforms.

#[cfg(any(target_os = "macos", target_os = "linux", test))]
use super::tray_state::{TrayAction, TraySummary};
#[cfg(any(target_os = "macos", test))]
use crate::settings::TrayStyle;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
use image::RgbaImage;

/// How closing the main window moves Kettu into the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackgroundHideAction {
    /// Hide the OS window from the taskbar/pager while the tray stays active.
    HideNativeWindow,
    /// Hide the macOS application (`NSApplication.hide:`), keeping Dock + menu bar alive.
    HideApp,
    /// Minimize the window so the taskbar/compositor panel still provides a path back.
    MinimizeWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DesktopPlatform {
    Windows,
    MacOs,
    Linux,
}

pub(super) const fn current_platform() -> DesktopPlatform {
    if cfg!(windows) {
        DesktopPlatform::Windows
    } else if cfg!(target_os = "macos") {
        DesktopPlatform::MacOs
    } else {
        DesktopPlatform::Linux
    }
}

/// Decides how `move_to_background` hides the window without stranding the user.
pub(super) fn plan_background_hide(
    platform: DesktopPlatform,
    tray_visible: bool,
    tray_icon_enabled: bool,
    is_wayland: bool,
) -> BackgroundHideAction {
    match platform {
        DesktopPlatform::Windows => {
            if tray_visible && tray_icon_enabled {
                BackgroundHideAction::HideNativeWindow
            } else {
                BackgroundHideAction::MinimizeWindow
            }
        }
        // macOS always keeps the Dock icon (and optionally the menu bar icon) to restore.
        DesktopPlatform::MacOs => BackgroundHideAction::HideApp,
        // On Linux X11, unmap only when the SNI tray icon is visibly active; on Wayland
        // compositors, client-side unmap cannot reliably self-raise without destroying surface state.
        DesktopPlatform::Linux => {
            if tray_visible && tray_icon_enabled && !is_wayland {
                BackgroundHideAction::HideNativeWindow
            } else {
                BackgroundHideAction::MinimizeWindow
            }
        }
    }
}

/// Formats the macOS `NSDockTile` badge label (`None` clears the badge at 0).
#[cfg(any(target_os = "macos", test))]
pub(super) fn dock_badge_label(count: u32) -> Option<String> {
    (count > 0).then(|| count.to_string())
}

/// Mirrors upstream `src/main/tray.ts`: macOS menu bar uses template tinting
/// only for the built-in `Auto` monochrome glyph (never for Brand/AppIcon/Color/
/// forced White/Black or custom theme artwork).
#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_icon_is_template(style: Option<TrayStyle>, has_theme_artwork: bool) -> bool {
    !has_theme_artwork && matches!(style, None | Some(TrayStyle::Auto))
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MacStatusClick {
    TogglePanel,
    PopUpMenu,
}

/// Mirrors upstream `src/main/tray.ts`: on macOS, plain left-click toggles the
/// menu bar panel; right-click or Option/Control+click opens the context menu.
#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_status_click_action(is_right_click: bool, alt_or_ctrl: bool) -> MacStatusClick {
    if is_right_click || alt_or_ctrl {
        MacStatusClick::PopUpMenu
    } else {
        MacStatusClick::TogglePanel
    }
}

/// Encodes an `RgbaImage` as PNG bytes for AppKit `NSImage::initWithData`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn encode_tray_png(rgba: &RgbaImage) -> Result<Vec<u8>, String> {
    if rgba.width() == 0 || rgba.height() == 0 {
        return Err("invalid_icon_size".into());
    }
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    rgba.write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(bytes)
}

/// Encodes an `RgbaImage` into the StatusNotifierItem `IconPixmap` wire format:
/// `(width, height, network-byte-order ARGB32 pixels)`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn encode_sni_argb32(rgba: &RgbaImage) -> Result<(i32, i32, Vec<u8>), String> {
    let (w, h) = rgba.dimensions();
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return Err("invalid_icon_size".into());
    }
    let mut argb = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.pixels() {
        let [r, g, b, a] = px.0;
        argb.push(a);
        argb.push(r);
        argb.push(g);
        argb.push(b);
    }
    Ok((w as i32, h as i32, argb))
}

/// Mirrors `linuxTrayIsWhite` in upstream `src/main/tray-logic.ts`:
/// GNOME's top bar is dark in both schemes; other Linux desktops use a black
/// glyph only when the XDG portal reports `PREFERS_LIGHT` (`2`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_tray_is_white(
    current_desktop: Option<&str>,
    portal_scheme: Option<u32>,
) -> bool {
    const PREFERS_LIGHT: u32 = 2;
    let gnome = current_desktop
        .unwrap_or_default()
        .split(':')
        .any(|part| part.eq_ignore_ascii_case("GNOME"));
    gnome || portal_scheme != Some(PREFERS_LIGHT)
}

/// Stable DBusMenu item IDs (`0` is reserved for the root container).
#[cfg(any(target_os = "linux", test))]
pub(super) mod dbus_menu_ids {
    pub(crate) const STATUS_STATE: i32 = 100;
    pub(crate) const STATUS_REMOTE: i32 = 101;
    pub(crate) const STATUS_RELAY: i32 = 102;
    pub(crate) const SEP_AFTER_STATUS: i32 = 110;
    pub(crate) const SHOW: i32 = 1;
    pub(crate) const TOGGLE_PANEL: i32 = 2;
    pub(crate) const NEW_SESSION: i32 = 3;
    pub(crate) const SEP_BEFORE_SOUND: i32 = 111;
    pub(crate) const SOUND: i32 = 4;
    pub(crate) const SEP_BEFORE_PAGES: i32 = 112;
    pub(crate) const USAGE: i32 = 5;
    pub(crate) const ROUTINES: i32 = 6;
    pub(crate) const ARTIFACTS: i32 = 7;
    pub(crate) const MARKETPLACE: i32 = 8;
    pub(crate) const SEP_BEFORE_APP: i32 = 113;
    pub(crate) const CHECK_UPDATES: i32 = 9;
    pub(crate) const SETTINGS: i32 = 10;
    pub(crate) const SEP_BEFORE_QUIT: i32 = 114;
    pub(crate) const QUIT: i32 = 11;
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DbusMenuEntry {
    Separator {
        id: i32,
    },
    Action {
        id: i32,
        label: String,
        enabled: bool,
        checked: Option<bool>,
    },
}

#[cfg(target_os = "linux")]
impl DbusMenuEntry {
    pub(super) fn id(&self) -> i32 {
        match self {
            Self::Separator { id } | Self::Action { id, .. } => *id,
        }
    }
}

/// Builds the ordered `com.canonical.dbusmenu` entries for Linux trays,
/// matching the status lines and commands of Windows/macOS.
#[cfg(any(target_os = "linux", test))]
pub(super) fn build_linux_menu_entries(summary: &TraySummary) -> Vec<DbusMenuEntry> {
    use dbus_menu_ids as ids;
    let zh = summary.zh;
    let mut entries = Vec::with_capacity(18);
    entries.push(DbusMenuEntry::Action {
        id: ids::STATUS_STATE,
        label: summary.state_line(),
        enabled: false,
        checked: None,
    });
    if let Some(remote) = &summary.remote_line {
        entries.push(DbusMenuEntry::Action {
            id: ids::STATUS_REMOTE,
            label: remote.clone(),
            enabled: false,
            checked: None,
        });
    }
    if let Some(relay) = &summary.relay_line {
        entries.push(DbusMenuEntry::Action {
            id: ids::STATUS_RELAY,
            label: relay.clone(),
            enabled: false,
            checked: None,
        });
    }
    entries.push(DbusMenuEntry::Separator {
        id: ids::SEP_AFTER_STATUS,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::SHOW,
        label: if zh { "打开 Kettu" } else { "Open Kettu" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::TOGGLE_PANEL,
        label: if summary.panel_open {
            if zh {
                "收起快捷面板"
            } else {
                "Hide tray panel"
            }
        } else if zh {
            "快捷面板"
        } else {
            "Tray panel"
        }
        .to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::NEW_SESSION,
        label: if zh { "新建会话" } else { "New session" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Separator {
        id: ids::SEP_BEFORE_SOUND,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::SOUND,
        label: if zh { "提示音" } else { "Sound" }.to_owned(),
        enabled: true,
        checked: Some(summary.sound),
    });
    entries.push(DbusMenuEntry::Separator {
        id: ids::SEP_BEFORE_PAGES,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::USAGE,
        label: if zh { "用量" } else { "Usage" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::ROUTINES,
        label: if zh { "定时任务" } else { "Routines" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::ARTIFACTS,
        label: if zh { "产物" } else { "Artifacts" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::MARKETPLACE,
        label: if zh { "市场" } else { "Marketplace" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Separator {
        id: ids::SEP_BEFORE_APP,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::CHECK_UPDATES,
        label: if zh {
            "检查更新"
        } else {
            "Check for updates"
        }
        .to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::SETTINGS,
        label: if zh { "设置" } else { "Settings" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries.push(DbusMenuEntry::Separator {
        id: ids::SEP_BEFORE_QUIT,
    });
    entries.push(DbusMenuEntry::Action {
        id: ids::QUIT,
        label: if zh { "退出 Kettu" } else { "Quit Kettu" }.to_owned(),
        enabled: true,
        checked: None,
    });
    entries
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_menu_action_for_id(id: i32) -> Option<TrayAction> {
    use dbus_menu_ids as ids;
    match id {
        ids::SHOW => Some(TrayAction::Show),
        ids::TOGGLE_PANEL => Some(TrayAction::TogglePanel),
        ids::NEW_SESSION => Some(TrayAction::NewSession),
        ids::SOUND => Some(TrayAction::Sound),
        ids::USAGE => Some(TrayAction::Usage),
        ids::ROUTINES => Some(TrayAction::Routines),
        ids::ARTIFACTS => Some(TrayAction::Artifacts),
        ids::MARKETPLACE => Some(TrayAction::Marketplace),
        ids::CHECK_UPDATES => Some(TrayAction::CheckUpdates),
        ids::SETTINGS => Some(TrayAction::Settings),
        ids::QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

/// Tag values used by both macOS `NSMenuItem::setTag` and click handlers.
#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_action_tag(action: TrayAction) -> isize {
    match action {
        TrayAction::Show => 1,
        TrayAction::TogglePanel => 2,
        TrayAction::NewSession => 3,
        TrayAction::Sound => 4,
        TrayAction::Usage => 5,
        TrayAction::Routines => 6,
        TrayAction::Artifacts => 7,
        TrayAction::Marketplace => 8,
        TrayAction::CheckUpdates => 9,
        TrayAction::Settings => 10,
        TrayAction::Quit => 11,
        TrayAction::Recreate => 0,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_action_from_tag(tag: isize) -> Option<TrayAction> {
    match tag {
        1 => Some(TrayAction::Show),
        2 => Some(TrayAction::TogglePanel),
        3 => Some(TrayAction::NewSession),
        4 => Some(TrayAction::Sound),
        5 => Some(TrayAction::Usage),
        6 => Some(TrayAction::Routines),
        7 => Some(TrayAction::Artifacts),
        8 => Some(TrayAction::Marketplace),
        9 => Some(TrayAction::CheckUpdates),
        10 => Some(TrayAction::Settings),
        11 => Some(TrayAction::Quit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_hide_policy_protects_recovery_path_on_every_os() {
        assert_eq!(
            plan_background_hide(DesktopPlatform::Windows, true, true, false),
            BackgroundHideAction::HideNativeWindow
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::Windows, false, true, false),
            BackgroundHideAction::MinimizeWindow
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::Windows, true, false, false),
            BackgroundHideAction::MinimizeWindow
        );

        // macOS always hides the app cleanly because Dock restores it even without menu bar icon.
        assert_eq!(
            plan_background_hide(DesktopPlatform::MacOs, false, false, false),
            BackgroundHideAction::HideApp
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::MacOs, true, true, false),
            BackgroundHideAction::HideApp
        );

        // Linux unmaps on X11 when tray is visibly active, and minimizes on Wayland or without tray.
        assert_eq!(
            plan_background_hide(DesktopPlatform::Linux, true, true, false),
            BackgroundHideAction::HideNativeWindow
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::Linux, true, true, true),
            BackgroundHideAction::MinimizeWindow
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::Linux, false, true, false),
            BackgroundHideAction::MinimizeWindow
        );
        assert_eq!(
            plan_background_hide(DesktopPlatform::Linux, true, false, false),
            BackgroundHideAction::MinimizeWindow
        );
    }

    #[test]
    fn macos_dock_badge_template_and_click_helpers_match_upstream() {
        assert_eq!(dock_badge_label(0), None);
        assert_eq!(dock_badge_label(1).as_deref(), Some("1"));
        assert_eq!(dock_badge_label(14).as_deref(), Some("14"));

        assert!(macos_icon_is_template(None, false));
        assert!(macos_icon_is_template(Some(TrayStyle::Auto), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::Brand), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::Color), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::White), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::Black), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::AppIcon), false));
        assert!(!macos_icon_is_template(Some(TrayStyle::Auto), true));

        assert_eq!(
            macos_status_click_action(false, false),
            MacStatusClick::TogglePanel
        );
        assert_eq!(
            macos_status_click_action(true, false),
            MacStatusClick::PopUpMenu
        );
        assert_eq!(
            macos_status_click_action(false, true),
            MacStatusClick::PopUpMenu
        );

        for action in [
            TrayAction::Show,
            TrayAction::TogglePanel,
            TrayAction::NewSession,
            TrayAction::Sound,
            TrayAction::Usage,
            TrayAction::Routines,
            TrayAction::Artifacts,
            TrayAction::Marketplace,
            TrayAction::CheckUpdates,
            TrayAction::Settings,
            TrayAction::Quit,
        ] {
            assert_eq!(
                macos_action_from_tag(macos_action_tag(action)),
                Some(action)
            );
        }
        assert_eq!(macos_action_from_tag(0), None);
    }

    #[test]
    fn tray_png_and_sni_argb32_encoders_validate_and_preserve_channels() {
        assert!(encode_tray_png(&RgbaImage::new(0, 0)).is_err());
        assert!(encode_sni_argb32(&RgbaImage::new(0, 0)).is_err());

        let img = RgbaImage::from_pixel(2, 2, image::Rgba([0x11, 0x22, 0x33, 0x80]));
        let png = encode_tray_png(&img).unwrap();
        assert!(png.starts_with(&[0x89, 0x50, 0x4e, 0x47]));

        let (w, h, argb) = encode_sni_argb32(&img).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(argb.len(), 16);
        assert_eq!(&argb[..4], &[0x80, 0x11, 0x22, 0x33]);
    }

    #[test]
    fn linux_tray_polarity_and_dbus_menu_entries_match_upstream() {
        assert!(linux_tray_is_white(Some("ubuntu:GNOME"), Some(2)));
        assert!(linux_tray_is_white(Some("KDE"), Some(1)));
        assert!(linux_tray_is_white(Some("KDE"), None));
        assert!(!linux_tray_is_white(Some("KDE"), Some(2)));
        assert!(!linux_tray_is_white(Some("XFCE"), Some(2)));

        let summary = TraySummary {
            zh: true,
            sound: true,
            panel_open: false,
            running: 2,
            waiting: 1,
            remote_line: Some("远程访问 · 1 台在线".into()),
            relay_line: Some("中继已连接".into()),
        };
        let entries = build_linux_menu_entries(&summary);
        assert!(entries.iter().any(|entry| matches!(
            entry,
            DbusMenuEntry::Action { id, label, enabled: false, .. }
                if *id == dbus_menu_ids::STATUS_STATE && label == "2 个运行中 · 1 个等待审批"
        )));
        assert!(entries.iter().any(|entry| matches!(
            entry,
            DbusMenuEntry::Action { id, checked: Some(true), .. }
                if *id == dbus_menu_ids::SOUND
        )));
        for entry in &entries {
            if let DbusMenuEntry::Action {
                id, enabled: true, ..
            } = entry
            {
                assert!(
                    linux_menu_action_for_id(*id).is_some(),
                    "enabled menu id {id} must map to a TrayAction"
                );
            }
        }
        assert_eq!(linux_menu_action_for_id(dbus_menu_ids::STATUS_STATE), None);
    }
}
