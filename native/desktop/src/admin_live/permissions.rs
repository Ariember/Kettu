//! Host-specific controls share the same page between the preview and a local service.
use crate::{
    Page, Workbench,
    catalog::MarketSubView,
    settings::{
        SubPage,
        controls::{
            card, first_group_head, ghost_btn, group_head, kbd_combo, nav_row, page_header,
            secondary_btn, setting_row, subpage_header, switch_btn,
        },
    },
    settings_live::preferences::Permission,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, Stateful, div, prelude::*, px};
use serde_json::json;

fn busy(this: &Workbench) -> bool {
    let state = &this.live_settings.preferences;
    this.is_remote_workspace()
        || (this.live.is_some()
            && (state.permission_request.is_some()
                || state.permissions.is_none()
                || state.permission_failed))
}

fn toggle(
    this: &Workbench,
    id: &'static str,
    permission: Permission,
    first: bool,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let t = this.theme;
    let (label, description) = permission.labels();
    // At fractional scale each 10px inset can round down independently. Keep
    // the desktop row's full text line box, allowing longer text to grow.
    let lines = match permission {
        Permission::Computer if !t.zh => 3.,
        Permission::RemoteAutomation => 3.,
        Permission::Pause if t.zh => 1.,
        _ => 2.,
    };
    setting_row(
        t,
        id,
        this.settings.row_state(),
        first,
        t.setting(label),
        Some(t.setting(description)),
        switch_btn(
            t,
            (id, 1usize),
            permission.read(&this.settings),
            busy(this),
            cx,
            move |this, window, cx| this.toggle_permission(permission, window, cx),
        )
        .when(
            t.zh && !this.settings.narrow_page && permission == Permission::Computer,
            |el| el.ml(px(-1.)),
        ),
    )
    .when(!this.settings.narrow_page, |el| {
        el.min_h(px(60_f32.max(40. + 16. * lines)))
    })
}

fn badge(t: Theme, enabled: bool, text: &'static str) -> Div {
    row()
        .gap(px(6.))
        .text_size(px(t.ui - 1.5))
        .line_height(px(18.))
        .text_color(t.c("shell-text"))
        .child(div().size(px(6.)).rounded_full().bg(if enabled {
            t.c("success")
        } else {
            t.c("shell-muted")
        }))
        .child(text)
}

fn note(t: Theme, text: &str) -> Div {
    div()
        .mt(px(10.))
        .px(px(2.))
        .text_size(px(t.ui - 0.5))
        .line_height(px(18.))
        .text_color(t.c("shell-muted"))
        .child(text.to_owned())
}

fn retry(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    if !this.live_settings.preferences.permission_failed {
        return div();
    }
    row()
        .mt(px(10.))
        .gap(px(8.))
        .child(note(t, t.setting("computer.permission.unavailableGeneric")))
        .child(secondary_btn(
            t,
            "desktop-permissions-retry",
            t.setting("projectConfig.retry"),
            None,
            cx,
            |this, _, cx| {
                this.request_permission_change(json!({"action":"desktopPermissions"}), cx)
            },
        ))
}

fn keycaps(shortcut: &str) -> Vec<String> {
    shortcut
        .split('+')
        .map(|s| {
            match s {
                "Control" if cfg!(target_os = "macos") => "⌃",
                "Control" => "Ctrl",
                "Alt" if cfg!(target_os = "macos") => "⌥",
                "Shift" if cfg!(target_os = "macos") => "⇧",
                "Command" => "⌘",
                other => other,
            }
            .to_owned()
        })
        .collect()
}

fn stop_control(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = &this.live_settings.preferences;
    let Some(focus) = state.stop_focus.as_ref() else {
        return div();
    };
    let recording = this.settings.computer_stop_recording;
    let change = row()
        .id("permission-stop-record")
        .role(gpui::Role::Button)
        .aria_label(t.setting("computer.stopShortcut.change"))
        .track_focus(focus)
        .cursor_pointer()
        .h(px(28.))
        .px(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("shell-hover")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .when(recording, |s| {
            s.bg(t.c("control-on-tint"))
                .border_color(t.c("control-on"))
                .text_color(t.c("shell-ink"))
        })
        .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if !this.settings.computer_stop_recording {
                return;
            }
            cx.stop_propagation();
            window.prevent_default();
            if !event.is_held {
                this.record_computer_stop(Some(&event.keystroke), cx);
            }
        }))
        .when(!busy(this), |s| {
            s.on_click(cx.listener(|this, _, window, cx| this.edit_computer_stop(window, cx)))
        })
        .when(busy(this), |s| s.opacity(0.5))
        .when(recording, |s| {
            s.child(t.setting("computer.stopShortcut.recording"))
        })
        .when(!recording, |s| {
            s.child(kbd_combo(t, &keycaps(this.configured_stop_shortcut())))
        });
    let mut controls = row().gap(px(4.)).child(change);
    if !busy(this) && !recording && !this.settings.computer_stop_shortcut.is_empty() {
        controls = controls.child(ghost_btn(
            t,
            "permission-stop-reset",
            t.setting("computer.stopShortcut.reset"),
            cx,
            |this, _, cx| this.record_computer_stop(None, cx),
        ));
    }
    let registration = this.computer_stop_error();
    if !recording && registration.is_some() {
        controls = controls.child(ghost_btn(
            t,
            "permission-stop-retry",
            t.setting("projectConfig.retry"),
            cx,
            |this, _, cx| this.retry_computer_stop(cx),
        ));
    }
    col().items_end().child(controls).when_some(
        state.shortcut_error.as_deref().or(registration),
        |el, message| el.child(note(t, message).max_w(px(230.)).text_color(t.c("danger"))),
    )
}

fn computer(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let status = this.live_settings.preferences.permissions.as_ref();
    let mut section = col()
        .child(group_head(
            t,
            t.setting("sections.computer-use"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(toggle(
                    this,
                    "permissions-computer-use",
                    Permission::Computer,
                    true,
                    cx,
                ))
                .child(toggle(
                    this,
                    "perm-cua-remote",
                    Permission::RemoteAutomation,
                    false,
                    cx,
                ))
                .child(toggle(this, "perm-cua-pause", Permission::Pause, false, cx))
                .child(setting_row(
                    t,
                    "perm-cua-stop",
                    state,
                    false,
                    t.setting("computer.stopShortcut.name"),
                    Some(t.setting("computer.stopShortcut.description")),
                    stop_control(this, cx),
                ).when(!state.narrow, |el|el.min_h(px(72.)))),
        )
        .when(status.is_some_and(|status| !status.driver), |s| {
            if status.is_some_and(|status| status.driver_invalid) {
                s.child(note(t,t.tr("Could not verify Cua Driver or its license. Reinstall the driver before using this computer.","无法验证 Cua Driver 或其许可证，请重新安装驱动后再使用电脑操作。")).text_color(t.c("danger")))
            } else {s.child(note(t, t.setting("computer.noDriver")))}
        })
        .child(note(t, t.setting("computer.blocked")));
    #[cfg(target_os = "macos")]
    {
        let mac_perm_control = |id: &'static str,
                                kind: &'static str,
                                value: Option<&str>,
                                cx: &mut Context<Workbench>| {
            if value == Some("granted") {
                return badge(t, true, t.setting("computer.permission.granted")).into_any_element();
            }
            let label = if value == Some("denied") {
                t.setting("computer.permission.open")
            } else {
                t.setting("computer.permission.ask")
            };
            let disabled = busy(this);
            secondary_btn(t, (id, 1usize), label, None, cx, move |this, _, cx| {
                if !busy(this) {
                    this.request_computer_permission(kind, cx);
                }
            })
            .when(disabled, |el| el.opacity(0.5).cursor_default())
            .into_any_element()
        };
        let mac_card = card(t, false)
            .child(setting_row(
                t,
                "perm-cua-accessibility",
                state,
                true,
                t.setting("computer.accessibility.name"),
                Some(t.setting("computer.accessibility.description")),
                mac_perm_control(
                    "perm-cua-accessibility",
                    "accessibility",
                    status.and_then(|s| s.accessibility.as_deref()),
                    cx,
                ),
            ))
            .child(setting_row(
                t,
                "perm-cua-screen-recording",
                state,
                false,
                t.setting("computer.screenRecording.name"),
                Some(t.setting("computer.screenRecording.description")),
                mac_perm_control(
                    "perm-cua-screen-recording",
                    "screen-recording",
                    status.and_then(|s| s.screen_recording.as_deref()),
                    cx,
                ),
            ));
        section = section
            .child(group_head(
                t,
                t.setting("computer.groups.permissions"),
                None,
                None,
                None,
            ))
            .child(mac_card)
            .child(note(t, t.setting("computer.permission.note")));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let platform = if cfg!(windows) {
            setting_row(
                t,
                "perm-cua-windows",
                state,
                true,
                t.setting("computer.windows.name"),
                Some(t.setting("computer.windows.description")),
                badge(t, true, t.setting("computer.permission.none")),
            )
            .when(!state.narrow, |el| el.min_h(px(72.)))
        } else {
            let desktop = std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_else(|_| t.setting("computer.desktop.unknown").into());
            let description = match status.and_then(|s| s.session_type.as_deref()) {
                Some("x11") => t.setting("computer.desktop.x11"),
                Some("wayland") if desktop.to_ascii_lowercase().contains("gnome") => {
                    t.setting("computer.desktop.gnome")
                }
                Some("wayland") if desktop.to_ascii_lowercase().contains("kde") => {
                    t.setting("computer.desktop.kde")
                }
                Some("wayland") => t.setting("computer.desktop.wayland"),
                _ => t.setting("computer.desktop.none"),
            }
            .replace("{{desktop}}", &desktop);
            setting_row(
                t,
                "perm-cua-desktop",
                state,
                true,
                t.setting("computer.desktop.name"),
                Some(&description),
                div(),
            )
        };
        section = section
            .child(group_head(
                t,
                t.setting("computer.groups.permissions"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(platform));
    }
    let count = status.map_or(0, |value| value.blocked_apps.len());
    section.child(
        card(t, false)
            .mt(px(12.))
            .child(this.blocked_apps_link(count, true, cx)),
    )
}

fn computer_allowed_apps(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let status = this.live_settings.preferences.permissions.as_ref();
    let apps = status
        .map(|s| s.allowed_apps.as_slice())
        .unwrap_or_default();
    let mut app_list = card(t, false);
    if apps.is_empty() {
        app_list = app_list.child(setting_row(
            t,
            "perm-cua-apps",
            state,
            true,
            t.setting("computer.allowedApps.none"),
            Some(t.setting("computer.allowedApps.description")),
            div(),
        ));
    } else {
        let mut list = col().id("perm-cua-apps");
        for (idx, app) in apps.iter().enumerate() {
            let mut request = json!({"action":"forgetComputerApp","id":app.id});
            if let Some(item) = &app.item {
                request["item"] = json!(item);
            }
            let remove = secondary_btn(
                t,
                ("perm-app-remove", idx),
                t.setting("computer.allowedApps.remove"),
                None,
                cx,
                move |this, window, cx| {
                    if !busy(this) {
                        this.settings.focus_active_nav(window, cx);
                        this.request_permission_change(request.clone(), cx);
                    }
                },
            )
            .when(busy(this), |el| {
                el.opacity(0.5).cursor_default().tab_stop(false)
            });
            let remove =
                crate::ui::test_target(row(), &format!("perm-app-remove-{idx}")).child(remove);
            let info = row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(icon("BrowserIcon", 20., t.c("shell-muted")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(app.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(app.id.clone()),
                        ),
                );
            let line = if state.narrow {
                col()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(10.))
                    .child(info.w_full())
                    .child(remove)
            } else {
                row()
                    .min_h(px(56.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .py(px(10.))
                    .gap(px(12.))
                    .justify_between()
                    .child(info)
                    .child(remove.flex_none())
            };
            list = list.child(state.apply_item(
                line.id(("perm-app", idx)),
                "perm-cua-apps",
                t,
                idx == 0,
                &app.name,
                app.item.as_deref().unwrap_or(&app.id),
            ));
        }
        app_list = app_list.child(state.apply(
            list,
            "perm-cua-apps",
            t,
            true,
            t.setting("computer.groups.allowedApps"),
        ));
    }
    col()
        .child(first_group_head(
            t,
            t.setting("computer.groups.allowedApps"),
            Some(apps.len()),
            None,
            None,
        ))
        .child(app_list)
}

#[cfg(target_os = "macos")]
fn system(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    use crate::settings_live::preferences::{
        SystemPermissionState, classify_system_permission_state,
        kettu_app_bundle_for_current_process,
    };

    let t = this.theme;
    let status = this.live_settings.preferences.permissions.as_ref();
    let loading = this.live.is_some()
        && status.is_none()
        && !this.live_settings.preferences.permission_failed;
    let remote = this.is_remote_workspace();
    let has_app_bundle = !remote && kettu_app_bundle_for_current_process().is_some();
    let mut permissions = card(t, false);
    for (idx, (id, key, kind, value)) in [
        (
            "perm-sys-fda",
            "fullDiskAccess",
            "full-disk-access",
            status.and_then(|s| s.full_disk_access.as_deref()),
        ),
        (
            "perm-sys-ax",
            "accessibility",
            "accessibility",
            status.and_then(|s| s.accessibility.as_deref()),
        ),
        (
            "perm-sys-screen",
            "screenRecording",
            "screen-recording",
            status.and_then(|s| s.screen_recording.as_deref()),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let control = match classify_system_permission_state(value, loading) {
            SystemPermissionState::Loading => div()
                .px(px(6.))
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .child("…")
                .into_any_element(),
            SystemPermissionState::Granted => {
                badge(t, true, t.setting("systemPermissions.on")).into_any_element()
            }
            SystemPermissionState::Off if remote => row()
                .gap(px(8.))
                .child(badge(t, false, t.setting("systemPermissions.off")))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("systemPermissions.finishOnMac")),
                )
                .into_any_element(),
            SystemPermissionState::Off => {
                let disabled = busy(this);
                row()
                    .gap(px(8.))
                    .child(badge(t, false, t.setting("systemPermissions.off")))
                    .when(kind == "full-disk-access" && has_app_bundle, |el| {
                        el.child(
                            ghost_btn(
                                t,
                                "perm-sys-fda-reveal-app",
                                t.tr("Show Kettu.app", "显示 Kettu.app"),
                                cx,
                                |this, _, cx| {
                                    if !busy(this) {
                                        this.reveal_kettu_app_bundle(cx);
                                    }
                                },
                            )
                            .when(disabled, |b| b.opacity(0.5).cursor_default()),
                        )
                    })
                    .child(
                        secondary_btn(
                            t,
                            (id, 1usize),
                            t.setting("systemPermissions.openSettings"),
                            None,
                            cx,
                            move |this, _, cx| {
                                if !busy(this) {
                                    this.open_system_permission_settings(kind, cx);
                                }
                            },
                        )
                        .when(disabled, |el| el.opacity(0.5).cursor_default()),
                    )
                    .into_any_element()
            }
        };
        permissions = permissions.child(setting_row(
            t,
            id,
            this.settings.row_state(),
            idx == 0,
            t.setting(&format!("systemPermissions.{key}.name")),
            Some(t.setting(&format!("systemPermissions.{key}.description"))),
            control,
        ));
    }
    let refresh = (this.live.is_some() && !remote).then(|| {
        let disabled = busy(this);
        ghost_btn(
            t,
            "perm-sys-refresh",
            t.tr("Refresh", "刷新"),
            cx,
            |this, _, cx| {
                if !busy(this) {
                    this.request_permission_change(json!({"action":"desktopPermissions"}), cx);
                }
            },
        )
        .when(disabled, |el| el.opacity(0.5).cursor_default())
        .into_any_element()
    });
    col()
        .child(group_head(
            t,
            t.setting("sections.system-permissions"),
            None,
            refresh,
            None,
        ))
        .child(permissions)
}

fn browser_sites(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let prefs = &this.live_settings.preferences;
    let entries = prefs
        .browser_sites
        .as_ref()
        .map(|list| list.sites.as_slice());
    let pending = prefs.sites_request.is_some();
    let mut body = card(t, false);
    if prefs.sites_failed {
        body = body.child(
            row()
                .px(px(16.))
                .py(px(12.))
                .gap(px(12.))
                .justify_between()
                .child(
                    div()
                        .text_color(t.c("danger"))
                        .child(t.setting("browser.allowedSites.readFailed")),
                )
                .child(secondary_btn(
                    t,
                    "browser-sites-retry",
                    t.setting("projectConfig.retry"),
                    None,
                    cx,
                    |this, _, cx| this.request_browser_sites(None, cx),
                )),
        );
    }
    if entries.is_none_or(<[_]>::is_empty) && !prefs.sites_failed {
        let text = if this.is_remote_workspace() {
            t.tr("Only on this computer", "仅适用于本机")
        } else if pending {
            "…"
        } else {
            t.setting("browser.allowedSites.empty")
        };
        body = body.child(
            div()
                .py(px(18.))
                .px(px(16.))
                .text_center()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(text),
        );
    }
    for (index, site) in entries.unwrap_or_default().iter().enumerate() {
        let description = t
            .setting("browser.allowedSites.in")
            .replace("{{projects}}", &site.projects.join(", "));
        body = body.child(
            row()
                .gap(px(12.))
                .py(px(12.))
                .pl(px(16.))
                .pr(px(12.))
                .when(index > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(icon("Globe02Icon", 20., t.c("shell-muted")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(div().text_size(px(t.ui)).child(site.name.clone()))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(description),
                        ),
                )
                .child(
                    secondary_btn(
                        t,
                        ("browser-site-remove", index),
                        t.setting("browser.allowedSites.remove"),
                        None,
                        cx,
                        move |this, _, cx| {
                            if !pending && !this.live_settings.preferences.sites_failed {
                                this.request_browser_sites(Some(index), cx);
                            }
                        },
                    )
                    .when(pending || prefs.sites_failed, |el| {
                        el.opacity(0.5).cursor_default()
                    }),
                ),
        );
    }
    let state = this.settings.row_state();
    col()
        .child(first_group_head(
            t,
            t.setting("browser.allowedSites.name"),
            entries.filter(|list| !list.is_empty()).map(<[_]>::len),
            None,
            Some(t.setting("browser.allowedSites.description")),
        ))
        .child(state.apply(
            body.id("permissions-browser-sites"),
            "permissions-browser-sites",
            t,
            true,
            t.setting("browser.allowedSites.name"),
        ))
}

fn always_allow_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let allowed_sites_count = if this.is_remote_workspace() {
        0
    } else {
        this.live_settings
            .preferences
            .browser_sites
            .as_ref()
            .map_or(0, |list| list.sites.len())
    } + this.settings.browser_sites.entries().count();
    let allowed_devices_count = this
        .live_access
        .snapshot
        .as_ref()
        .and_then(|s| s.devices.count())
        .unwrap_or(0);
    let allowed_apps_count = this
        .live_settings
        .preferences
        .permissions
        .as_ref()
        .map_or(0, |s| s.allowed_apps.len());
    let artifact_consents_count = this
        .live_admin
        .artifact_consents
        .data
        .as_ref()
        .map_or(0, Vec::len);
    let project_config_count = this
        .live_admin
        .project_consents
        .data
        .as_ref()
        .map_or(0, Vec::len);

    let items = [
        (
            "permissions-browser-sites",
            SubPage::AlwaysAllowSites,
            "Globe02Icon",
            "permissions.alwaysAllow.sites.name",
            "permissions.alwaysAllow.sites.description",
            allowed_sites_count,
        ),
        (
            "permissions-devices",
            SubPage::AlwaysAllowDevices,
            "SmartPhone01Icon",
            "permissions.alwaysAllow.devices.name",
            "permissions.alwaysAllow.devices.description",
            allowed_devices_count,
        ),
        (
            "perm-cua-apps",
            SubPage::AlwaysAllowApps,
            "Cursor01Icon",
            "permissions.alwaysAllow.apps.name",
            "permissions.alwaysAllow.apps.description",
            allowed_apps_count,
        ),
        (
            "permissions-artifacts",
            SubPage::AlwaysAllowArtifacts,
            "StackStarIcon",
            "permissions.alwaysAllow.artifacts.name",
            "permissions.alwaysAllow.artifacts.description",
            artifact_consents_count,
        ),
        (
            "permissions-projects",
            SubPage::AlwaysAllowProjectConfig,
            "Shield01Icon",
            "permissions.alwaysAllow.projectConfig.name",
            "permissions.alwaysAllow.projectConfig.description",
            project_config_count,
        ),
    ];

    let mut list = card(t, false);
    for (idx, (id, target, glyph, name_key, desc_key, count)) in items.into_iter().enumerate() {
        let title = t.setting(name_key);
        let desc = t.setting(desc_key);
        let meta = if count > 0 {
            count.to_string()
        } else {
            t.setting("permissions.alwaysAllow.none").to_owned()
        };
        let link = nav_row(
            t,
            (id, true, state.narrow),
            Some(icon(glyph, 18., t.c("shell-muted")).into_any_element()),
            (title, Some(desc)),
            Some(&meta),
            cx,
            move |this, _, cx| {
                this.settings.subpage = Some(target.clone());
                this.settings.scroll_epoch += 1;
                cx.notify();
            },
        );
        list = list.child(state.apply(link, id, t, idx == 0, title));
    }

    col()
        .child(group_head(
            t,
            t.setting("permissions.groups.alwaysAllow"),
            None,
            None,
            None,
        ))
        .child(list)
}

impl Workbench {
    fn local_permission_search(&self) -> bool {
        self.live.is_some()
            && self.settings.host_scope.is_none()
            && !self.is_remote_workspace()
            && self.services_ready()
    }

    /// Read only the two local lists needed for settings search. This must not
    /// connect a remote workspace, request a grant or start a computer session.
    pub(crate) fn ensure_permission_search_items(&mut self, cx: &mut Context<Self>) {
        if !self.local_permission_search() {
            return;
        }
        self.live_admin.sync_row(self.active);
        self.ensure_desktop_permissions(cx);
        if self.live_admin.project_consents.needs_load() {
            self.refresh_admin_project_consents(cx);
        }
    }

    pub(crate) fn project_consent_search(&self) -> Vec<(String, String, String, String)> {
        let branch = &self.live_admin.project_consents;
        if !self.local_permission_search()
            || self.live_admin.bound_row != Some(self.active)
            || branch.stale
            || branch.load_error.is_some()
        {
            return Vec::new();
        }
        branch
            .data
            .iter()
            .flatten()
            .map(|item| {
                let status = match item.status {
                    super::ConsentStatus::Allowed => "allowed",
                    super::ConsentStatus::Skipped => "skipped",
                    super::ConsentStatus::Mixed => "mixed",
                };
                (
                    item.id.clone(),
                    item.name.clone(),
                    item.folder_hint.clone(),
                    format!("{} {}", status, item.harnesses.join(" ")),
                )
            })
            .collect()
    }

    pub(crate) fn allowed_app_search(&self) -> Vec<(String, String, String, String)> {
        self.permission_app_search(false)
    }

    pub(crate) fn permission_app_search(
        &self,
        blocked: bool,
    ) -> Vec<(String, String, String, String)> {
        let state = &self.live_settings.preferences;
        if !self.local_permission_search() || state.permission_failed {
            return Vec::new();
        }
        state
            .permissions
            .iter()
            .flat_map(|value| {
                if blocked {
                    &value.blocked_apps
                } else {
                    &value.allowed_apps
                }
            })
            .map(|app| {
                (
                    app.item.clone().unwrap_or_else(|| app.id.clone()),
                    app.name.clone(),
                    app.id.clone(),
                    String::new(),
                )
            })
            .collect()
    }

    pub(crate) fn render_permission_preferences(&mut self, cx: &mut Context<Self>) -> Div {
        self.ensure_desktop_permissions(cx);
        self.ensure_browser_sites(cx);
        self.permission_preferences(cx)
    }

    pub(super) fn permission_preferences(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        if let Some(subpage) = self.settings.subpage.clone() {
            let back =
                |this: &mut Workbench, _window: &mut gpui::Window, cx: &mut Context<Self>| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                };
            match subpage {
                SubPage::AlwaysAllowSites => {
                    return col()
                        .child(subpage_header(
                            t,
                            "back-from-always-allow-sites",
                            t.setting("sections.permissions"),
                            t.setting("permissions.alwaysAllow.sites.name"),
                            t.setting("permissions.alwaysAllow.sites.description"),
                            cx,
                            back,
                        ))
                        .child(browser_sites(self, cx))
                        .child(self.render_always_allow_sites_content(cx));
                }
                SubPage::AlwaysAllowDevices => {
                    let state = self.settings.row_state();
                    return col()
                        .child(subpage_header(
                            t,
                            "back-from-always-allow-devices",
                            t.setting("sections.permissions"),
                            t.setting("permissions.alwaysAllow.devices.name"),
                            t.setting("permissions.alwaysAllow.devices.description"),
                            cx,
                            back,
                        ))
                        .child(state.apply(
                            self.render_allowed_devices(cx).id("permissions-devices"),
                            "permissions-devices",
                            t,
                            true,
                            t.setting("devices.groups.allowed"),
                        ));
                }
                SubPage::AlwaysAllowApps => {
                    return col()
                        .child(subpage_header(
                            t,
                            "back-from-always-allow-apps",
                            t.setting("sections.permissions"),
                            t.setting("permissions.alwaysAllow.apps.name"),
                            t.setting("permissions.alwaysAllow.apps.description"),
                            cx,
                            back,
                        ))
                        .child(retry(self, cx))
                        .child(computer_allowed_apps(self, cx));
                }
                SubPage::AlwaysAllowArtifacts => {
                    let state = self.settings.row_state();
                    let artifacts = if self.live.is_some() {
                        super::view::render_artifact_consents_section(self, true, 0, cx)
                    } else {
                        super::view::empty_consent(t, "artifacts.emptyTitle", "artifacts.emptyHint")
                    };
                    return col()
                        .child(subpage_header(
                            t,
                            "back-from-always-allow-artifacts",
                            t.setting("sections.permissions"),
                            t.setting("permissions.alwaysAllow.artifacts.name"),
                            t.setting("permissions.alwaysAllow.artifacts.description"),
                            cx,
                            back,
                        ))
                        .child(state.apply(
                            artifacts.id("permissions-artifacts"),
                            "permissions-artifacts",
                            t,
                            true,
                            t.setting("artifacts.group"),
                        ));
                }
                SubPage::AlwaysAllowProjectConfig => {
                    let state = self.settings.row_state();
                    let projects = if self.live.is_some() {
                        super::view::render_project_consents_section(self, cx)
                    } else {
                        super::view::empty_consent(
                            t,
                            "projectConfig.emptyTitle",
                            "projectConfig.emptyHint",
                        )
                    };
                    return col()
                        .child(subpage_header(
                            t,
                            "back-from-always-allow-project-config",
                            t.setting("sections.permissions"),
                            t.setting("permissions.alwaysAllow.projectConfig.name"),
                            t.setting("permissions.alwaysAllow.projectConfig.description"),
                            cx,
                            back,
                        ))
                        .child(state.apply(
                            projects.id("permissions-projects"),
                            "permissions-projects",
                            t,
                            true,
                            t.setting("projectConfig.group"),
                        ));
                }
                _ => {}
            }
        }
        if self.live.is_some() {
            self.ensure_live_bots_list(cx);
        }
        let bot_mcp_tools = self.render_bot_mcp_tools_group(cx);
        let state = self.settings.row_state();
        let page = col()
            .child(page_header(
                t,
                t.setting("sections.permissions"),
                t.setting("pages.permissions"),
            ))
            .child(
                card(t, true).child(
                    setting_row(
                        t,
                        "permissions-guardrails",
                        state,
                        true,
                        t.setting("general.strictPermissions.name"),
                        Some(t.setting("general.strictPermissions.description")),
                        switch_btn(
                            t,
                            "permissions-guardrails-switch",
                            self.settings.strict_command_guard,
                            self.is_remote_workspace(),
                            cx,
                            |this, _, cx| {
                                this.settings.strict_command_guard =
                                    !this.settings.strict_command_guard;
                                this.sync_live_settings(cx);
                                cx.notify();
                            },
                        )
                        // The native line breaker leaves room before closing punctuation.
                        .when(t.zh && !state.narrow, |control| control.ml(px(-3.))),
                    )
                    .when(!state.narrow, |el| {
                        el.min_h(px(if t.zh { 72. } else { 88. }))
                    }),
                ),
            );
        #[cfg(target_os = "macos")]
        let page = page.child(system(self, cx));
        page.child(retry(self, cx))
            .child(computer(self, cx))
            .child(group_head(
                t,
                t.setting("permissions.groups.agents"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(toggle(
                self,
                "perm-agent-passwords",
                Permission::Passwords,
                true,
                cx,
            )))
            .child(bot_mcp_tools)
            .child(always_allow_section(self, cx))
    }

    pub(crate) fn artifact_preferences(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
        let enabled = self.settings.artifacts_builtin_mcp;
        let status = if self.live.is_some() && self.live_settings.preferences.permissions.is_none()
        {
            div()
        } else if enabled {
            badge(t, true, t.setting("artifacts.builtinMcp.enabled"))
        } else {
            badge(t, false, t.setting("artifacts.builtinMcp.disabled"))
        };
        col()
            .child(page_header(
                t,
                t.setting("sections.artifacts"),
                t.setting("pages.artifactsSection"),
            ))
            .child(retry(self, cx))
            .child(first_group_head(
                t,
                t.setting("artifacts.builtinMcp.group"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false).child(
                    setting_row(
                        t,
                        "artifacts-mcp",
                        state,
                        true,
                        t.setting("artifacts.builtinMcp.name"),
                        Some(t.setting("artifacts.builtinMcp.description")),
                        row().gap(px(8.)).child(status).child(secondary_btn(
                            t,
                            "artifacts-manage-mcp",
                            t.setting("artifacts.builtinMcp.manage"),
                            None,
                            cx,
                            |this, window, cx| {
                                this.live_settings.preferences.permissions = None;
                                this.close_settings(window, cx);
                                this.navigate(Page::Marketplace, window, cx);
                                if this.live.is_some() {
                                    this.ensure_live_market_loaded(cx);
                                    this.open_builtin_group("artifacts", cx);
                                } else {
                                    this.catalog.market_view = MarketSubView::Directory;
                                    this.catalog.market_space =
                                        crate::catalog::MarketSpace::Installed;
                                    this.catalog.installed_filter =
                                        crate::catalog::InstalledFilter::Builtin;
                                    this.catalog
                                        .builtin_expanded_groups
                                        .insert("artifacts".to_owned());
                                }
                            },
                        )),
                    )
                    .when(!state.narrow, |el| {
                        el.min_h(px(if t.zh { 72. } else { 88. }))
                    }),
                ),
            )
            .child(group_head(
                t,
                t.setting("artifacts.documents.group"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(toggle(
                self,
                "artifacts-save-project",
                Permission::ProjectFiles,
                true,
                cx,
            )))
            .child(super::publishing::render(self, cx))
    }
}
