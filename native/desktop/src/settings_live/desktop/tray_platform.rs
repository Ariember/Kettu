//! Background-close policy helpers for the Windows desktop tray.

/// How closing the main window moves Kettu into the background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackgroundHideAction {
    /// Hide the OS window from the taskbar while the tray stays active.
    HideNativeWindow,
    /// Minimize the window so the taskbar still provides a path back.
    MinimizeWindow,
}

/// Decides how `move_to_background` hides the window without stranding the user.
pub(super) fn plan_background_hide(
    tray_visible: bool,
    tray_icon_enabled: bool,
) -> BackgroundHideAction {
    if tray_visible && tray_icon_enabled {
        BackgroundHideAction::HideNativeWindow
    } else {
        BackgroundHideAction::MinimizeWindow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_hide_policy_protects_recovery_path() {
        assert_eq!(
            plan_background_hide(true, true),
            BackgroundHideAction::HideNativeWindow
        );
        assert_eq!(
            plan_background_hide(false, true),
            BackgroundHideAction::MinimizeWindow
        );
        assert_eq!(
            plan_background_hide(true, false),
            BackgroundHideAction::MinimizeWindow
        );
    }
}
