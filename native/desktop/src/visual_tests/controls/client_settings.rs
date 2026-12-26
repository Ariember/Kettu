//! Exercise the rendered controls with an isolated demonstration workbench.
//! The muted preset never starts playback, and the quit test never confirms.
use super::{bounds, check, frame, hit, key};
use crate::{
    Workbench,
    settings::sounds::{Preset, Scenario},
};
use gpui::{AsyncWindowContext, Entity, Result, px};
use std::path::Path;

pub(crate) async fn notifications(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (timing, sounds) = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.flash_setting("notify-sound", cx);
            (app.settings.notify_sound_always, app.settings.notify_sounds)
        })
    })?;
    frame(dir, "settings-notifications-sound-off", cx).await?;
    check(view, cx, "sound picker starts collapsed", |app, _| {
        !app.settings.notify_sound && bounds("notify-sound-timing").is_err()
    })?;
    hit("sw-notify-sound", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("notify-sound", cx)))?;
    frame(dir, "settings-notifications-sound-on", cx).await?;
    check(
        view,
        cx,
        "master sound switch expands five scenario selectors",
        |app, _| {
            app.settings.notify_sound
                && Scenario::ALL
                    .into_iter()
                    .all(|scenario| bounds(scenario.menu()).is_ok())
        },
    )?;
    hit("notify-sound-timing", cx).await?;
    frame(dir, "settings-notifications-timing", cx).await?;
    key(if timing { "home" } else { "end" }, cx).await?;
    key("enter", cx).await?;
    check(
        view,
        cx,
        "sound timing changes without changing presets",
        |app, _| {
            app.settings.notify_sound_always != timing
                && app.settings.open_menu.is_none()
                && app.settings.notify_sounds == sounds
        },
    )?;
    hit(Scenario::Approval.menu(), cx).await?;
    frame(dir, "settings-notifications-presets", cx).await?;
    key("end", cx).await?;
    key("enter", cx).await?;
    let mut muted = sounds;
    muted[Scenario::Approval] = Preset::None;
    check(
        view,
        cx,
        "choosing None mutes only the approval scenario",
        |app, _| {
            app.settings.notify_sounds == muted
                && app.settings.open_menu.is_none()
                && app.settings.sound_preview.is_none()
        },
    )?;
    hit("sw-notify-sound", cx).await?;
    check(
        view,
        cx,
        "turning off sound preserves timing and presets",
        |app, _| {
            !app.settings.notify_sound
                && app.settings.notify_sound_always != timing
                && app.settings.notify_sounds == muted
                && bounds("notify-sound-timing").is_err()
        },
    )?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.notify_sound_always = timing;
            app.settings.notify_sounds = sounds;
            app.flash_setting("notify-preview", cx);
        })
    })?;
    super::super::wait_for_frame("show notification preview", cx).await?;
    check(
        view,
        cx,
        "test delivery is isolated in the preview",
        |app, _| !app.system_notifications_available() && app.settings.test_notification.is_none(),
    )?;
    hit("notification-test", cx).await?;
    check(
        view,
        cx,
        "an unavailable service reports its status instead of success",
        |app, _| {
            app.settings
                .test_notification
                .as_ref()
                .is_some_and(|s| !s.sent())
                && bounds("notify-unavailable").is_ok()
                && app.settings.sound_preview.is_none()
        },
    )?;
    Ok(())
}

pub(crate) async fn cloud_sync(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::settings::SubPage;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("sync", cx)))?;
    frame(dir, "settings-account-sync-entry", cx).await?;
    hit("settings-account-sync", cx).await?;
    check(view, cx, "the account row opens Cloud sync", |app, _| {
        app.settings.subpage == Some(SubPage::CloudSync)
    })?;
    frame(dir, "settings-account-sync", cx).await?;
    let original = cx.update(|_, cx| view.update(cx, |app, _| app.install_sync_capture()))?;
    for (row, name) in [
        ("pending-gate", "settings-sync-review"),
        ("domain-workflows", "settings-sync-collections"),
        ("bot-personas-backup-only", "settings-sync-optional"),
    ] {
        cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting(row, cx)))?;
        super::super::wait_for_frame(name, cx).await?;
        // PNG encoding can outlast the flash. Validate the highlighted row
        // against the same painted frame that produced this screenshot.
        let save = super::super::save_current_frame(dir, name, cx)?;
        let rect = bounds(&format!("flashed-{row}"))?;
        let viewport = cx.update(|window, _| window.viewport_size())?;
        check(
            view,
            cx,
            "selected sync row is visible in the disconnected fixture",
            |app, _| {
                app.live.is_none()
                    && !app.services_ready()
                    && app.settings.subpage == Some(SubPage::CloudSync)
                    && app.settings.row_state().flashed == Some(row)
                    && rect.size.width > px(30.)
                    && rect.size.height > px(8.)
                    && rect.center().x > px(0.)
                    && rect.center().x < viewport.width
                    && rect.center().y > px(36.)
                    && rect.center().y < viewport.height
            },
        )?;
        save.await?;
        if row == "pending-gate" {
            hit("sync-gate-open", cx).await?;
            frame(dir, "settings-sync-approval-dialog", cx).await?;
            check(
                view,
                cx,
                "the approval dialog starts with the two displayed items selected",
                |app, _| app.gate_selection() == Some(3) && app.live.is_none(),
            )?;
            hit("sync-gate-entry-0", cx).await?;
            key("tab", cx).await?;
            let inside = cx.update(|window, cx| {
                view.read(cx)
                    .sync_dialog_focus()
                    .is_some_and(|scope| scope.contains_focused(window, cx))
            })?;
            check(
                view,
                cx,
                "unchecking a row leaves its neighbor and keeps focus in approval",
                |app, _| app.gate_selection() == Some(2) && inside,
            )?;
            key("escape", cx).await?;
            check(
                view,
                cx,
                "Escape returns to the sync page without any approval",
                |app, _| {
                    app.sync_dialog_focus().is_none()
                        && app.settings.subpage == Some(SubPage::CloudSync)
                        && app.live.is_none()
                },
            )?;
            cx.update(|_, cx| {
                view.update(cx, |app, cx| app.flash_setting("pending-conflicts", cx))
            })?;
            super::super::wait_for_frame("pending-conflicts", cx).await?;
            hit("sync-conflicts-open", cx).await?;
            cx.update(|_, cx| view.update(cx, |app, cx| app.install_comparison_capture(cx)))?;
            frame(dir, "settings-sync-conflict-dialog", cx).await?;
            check(
                view,
                cx,
                "conflicts and local snapshots share a separate dialog",
                |app, _| {
                    app.sync_dialog_focus().is_some()
                        && app.gate_selection().is_none()
                        && app.comparison_is_displayed()
                        && app.live.is_none()
                },
            )?;
            key("escape", cx).await?;
            check(
                view,
                cx,
                "Escape discards the temporary conflict text",
                |app, _| app.sync_dialog_focus().is_none() && !app.comparison_is_displayed(),
            )?;
        }
    }
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.live_account = original;
            app.flash_setting("live-sync-host-state", cx);
        })
    })?;
    super::super::wait_for_frame("restore signed-out sync preview", cx).await?;
    hit("settings-sync-sign-in", cx).await?;
    check(
        view,
        cx,
        "the sync sign-in action returns to Account",
        |app, _| {
            app.settings.subpage.is_none()
                && app.settings.section == crate::settings::SectionId::Account
                && app.live.is_none()
        },
    )?;
    Ok(())
}

pub(crate) async fn remembered_sites(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::settings::{SectionId, SubPage};
    let sites = serde_json::from_value(serde_json::json!({
        "example.org": "browser",
        "example.net": "session",
    }))?;
    let original = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.live.is_none());
            app.links.capture_visit();
            app.flash_setting("clear-data", cx);
            std::mem::replace(&mut app.settings.browser_sites, sites)
        })
    })?;
    super::super::wait_for_frame("clear-data", cx).await?;
    hit("browser-clear-data", cx).await?;
    frame(dir, "settings-browser-clear-data", cx).await?;
    check(
        view,
        cx,
        "the visit list remains intact until confirmation",
        |app, _| app.links.has_capture_visit() && bounds("settings-confirm-apply").is_ok(),
    )?;
    key("escape", cx).await?;
    check(
        view,
        cx,
        "Escape cancels clearing without forgetting a site",
        |app, _| app.links.has_capture_visit() && bounds("settings-confirm-apply").is_err(),
    )?;
    hit("browser-clear-data", cx).await?;
    hit("settings-confirm-apply", cx).await?;
    check(
        view,
        cx,
        "clearing first visits preserves saved link destinations",
        |app, _| {
            !app.links.has_capture_visit()
                && app
                    .settings
                    .browser_sites
                    .entries()
                    .eq([("example.org", false), ("example.net", true)])
                && app.toast.as_deref() == Some(app.theme.setting("browser.clearData.cleared"))
        },
    )?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.open_section(SectionId::Permissions);
            app.flash_setting("permissions-browser-sites", cx);
        })
    })?;
    super::super::wait_for_frame("permissions-browser-sites", cx).await?;
    hit("flashed-permissions-browser-sites", cx).await?;
    check(
        view,
        cx,
        "the sites row opens the saved destinations in Permissions",
        |app, _| {
            app.settings.section == SectionId::Permissions
                && app.settings.subpage == Some(SubPage::AlwaysAllowSites)
        },
    )?;
    cx.update(|_, cx| view.update(cx, |app, cx| app.flash_setting("remembered-sites", cx)))?;
    frame(dir, "settings-browser-remembered-sites", cx).await?;
    hit("forget-link-site-0", cx).await?;
    check(
        view,
        cx,
        "forgetting one site preserves the other destination",
        |app, _| {
            let notice = app
                .theme
                .setting("browser.rememberedSites.removed")
                .replace("{{site}}", "example.org");
            app.settings
                .browser_sites
                .entries()
                .eq([("example.net", true)])
                && app.live_settings.removing_link_site.is_none()
                && app.toast.as_deref() == Some(notice.as_str())
        },
    )?;
    hit("forget-link-site-0", cx).await?;
    check(
        view,
        cx,
        "forgetting the last site removes the group",
        |app, _| app.settings.browser_sites.is_empty() && bounds("forget-link-site-0").is_err(),
    )?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.browser_sites = original;
            app.toast_timer = None;
            app.toast = None;
            cx.notify();
        })
    })?;
    Ok(())
}

pub(crate) async fn quit_hint(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    // An invisible window deliberately skips the first press. Never issue
    // the shortcut there, or while an earlier hint could still be active.
    if !cx.update(|window, cx| window.is_visible() && view.read(cx).render_quit_hint().is_none())? {
        return Ok(());
    }
    key("mod-q", cx).await?;
    check(
        view,
        cx,
        "first quit shortcut displays the countdown in settings",
        |app, _| {
            app.overlay == Some(crate::actions::Overlay::Settings)
                && app.render_quit_hint().is_some()
        },
    )?;
    frame(dir, "settings-quit-hint", cx).await?;
    // The deadline and stale timer behavior have separate deterministic tests.
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.clear_quit_hint();
            cx.notify();
        })
    })?;
    Ok(())
}
