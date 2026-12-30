use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, img, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use crate::{
    Page, Workbench,
    settings::{
        controls::{
            card, css_shadow, group_head, inline_select_menu, page_header, secondary_btn,
            select_button, select_trigger, setting_block_row, setting_row, switch_btn,
        },
        select,
        sounds::{Preset, Scenario, ToastDuration},
    },
    ui::{col, icon, row, test_target},
};

fn preview(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let mock = row()
        .when(!state.narrow, |s| s.w(px(360.)))
        .min_h(px(54.))
        .relative()
        .min_w_0()
        .gap(px(10.))
        .py(px(10.))
        .pl(px(10.))
        .pr(px(14.))
        .rounded(px(14.))
        .bg(t.c("shell-card"))
        .shadow(vec![
            css_shadow(
                8.,
                24.,
                t.c("canvas-ink").opacity(if t.dark { 0.5 } else { 0.25 }),
            )
            .spread_radius(px(-10.)),
        ])
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(14.))
                .border(px(0.5))
                .border_color(t.c("shell-line-strong")),
        )
        .child(
            test_target(row(), "notify-preview-icon")
                .size(px(32.))
                .flex_shrink_0()
                .child(img(this.settings.app_icon_style.image()).size_full()),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .text_size(px(t.ui - 1.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink"))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t.setting("notifications.previewTitle")),
                        )
                        .child(t.setting("notifications.previewTime")),
                )
                .child(
                    div().truncate().child(
                        t.setting("notifications.previewBody")
                            .replace("{{command}}", "pnpm vitest run src/usage"),
                    ),
                ),
        );
    let feedback = this.settings.test_notification.as_ref();
    let sent = feedback.is_some_and(|result| result.sent());
    let unavailable = feedback.filter(|result| !result.sent()).map(|_| {
        if this.live.is_none() {
            t.tr(
                "Connect to the local service to send a test notification.",
                "连接本机服务后可发送测试通知。",
            )
        } else {
            t.setting("notifications.testUnsupported")
        }
    });
    let test = secondary_btn(
        t,
        "btn-send-test-notify",
        t.setting("notifications.test"),
        sent.then_some("Tick02Icon"),
        cx,
        |this, window, cx| this.send_test_notification(window, cx),
    )
    .when(sent, |button| {
        button.aria_description(t.setting("notifications.sent"))
    })
    .when_some(unavailable, |button, reason| {
        button
            .aria_description(reason)
            .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
    })
    .flex_shrink_0()
    .when(state.narrow, |button| button.w_full().justify_center());
    let test = test_target(div(), "notification-test")
        .flex_shrink_0()
        .when(state.narrow, |button| button.w_full())
        .child(test);
    let actions = if let Some(reason) = unavailable {
        row()
            .min_w_0()
            .gap(px(8.))
            .when(state.narrow, |line| line.flex_wrap())
            .child(
                test_target(div(), "notify-unavailable")
                    .id("notification-test-issue")
                    .role(gpui::Role::Status)
                    .aria_label(reason)
                    .min_w_0()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(reason),
            )
            .child(test)
    } else {
        test
    };
    let banner = if state.narrow {
        col()
    } else {
        row().justify_between()
    }
    .id("notify-preview")
    .gap(px(16.))
    .p(px(16.))
    .rounded(px(12.))
    .bg(t.c("shell-frame"))
    .child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(12.))
            .border(px(0.5))
            .border_color(t.c("border-subtle")),
    )
    .child(mock)
    .child(actions);
    col()
        .mt(px(20.))
        .gap(px(10.))
        .child(state.apply(
            banner,
            "notify-preview",
            t,
            true,
            t.setting("notifications.groups.preview"),
        ))
        .child(
            div()
                .px(px(2.))
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("notifications.footer")),
        )
}

const TIMING_MENU: &str = "notify-sound-timing";

fn sound_controls(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let settings = &this.settings;
    let switch = switch_btn(
        t,
        "sw-notify-sound",
        settings.notify_sound,
        false,
        cx,
        |this, _, cx| {
            this.settings.notify_sound = !this.settings.notify_sound;
            if !this.settings.notify_sound {
                this.settings.open_menu = None;
                this.stop_sound_preview(cx);
            }
            this.sync_live_settings(cx);
            cx.notify();
        },
    );
    #[cfg(feature = "visual-tests")]
    let switch = switch.relative().child(
        gpui::canvas(
            |rect, _, _| crate::visual_tests::record_target("sw-notify-sound", rect),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    row()
        .gap(px(8.))
        .when(settings.notify_sound, |controls| {
            let timing = if settings.notify_sound_always {
                t.setting("notifications.sound.timing.always")
            } else {
                t.setting("notifications.sound.timing.background")
            };
            let open = settings.open_menu == Some(TIMING_MENU);
            let button = row()
                .id(TIMING_MENU)
                .role(gpui::Role::Button)
                .aria_label(t.setting("notifications.sound.timing.name"))
                .aria_expanded(open)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .border_1()
                .focus_visible(|style| style.border_color(t.c("focus-ring-color")))
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(px(6.))
                .text_size(px(t.ui - 1.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("control-on"))
                .whitespace_nowrap()
                .bg(t.c("control-on-tint"))
                .border_color(gpui::transparent_black())
                .hover(|s| s.bg(t.c("control-on").opacity(0.14)))
                .child(timing)
                .child(icon("ArrowDown01Icon", 11., t.c("control-on")));
            controls.child(select::trigger(button, TIMING_MENU, open, cx))
        })
        .child(switch)
}

fn sound_choices(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let settings = &this.settings;
    let row_state = settings.row_state();
    let narrow = row_state.narrow;
    let options = Preset::ALL.map(|tone| (tone, tone.label(t), None));
    let mut list = col().gap(px(6.)).pt(px(2.)).pb(px(4.));
    if settings.open_menu == Some(TIMING_MENU) {
        list = list.child(inline_select_menu(
            t,
            "notify-sound-timing-opt",
            settings.notify_sound_always,
            &[
                (
                    false,
                    t.setting("notifications.sound.timing.background"),
                    Some(t.setting("notifications.sound.timing.backgroundHint")),
                ),
                (
                    true,
                    t.setting("notifications.sound.timing.always"),
                    Some(t.setting("notifications.sound.timing.alwaysHint")),
                ),
            ],
            cx,
            |this, always, _, cx| {
                this.settings.notify_sound_always = always;
                this.sync_live_settings(cx);
            },
        ));
    }
    for (i, scenario) in Scenario::ALL.into_iter().enumerate() {
        let preset = settings.notify_sounds[scenario];
        let label = scenario.label(t);
        let muted = preset == Preset::None;
        let playing = settings
            .sound_preview
            .as_ref()
            .is_some_and(|active| active.scenario == scenario);
        let tooltip = if muted {
            t.setting("notifications.sound.muted")
        } else {
            t.setting("notifications.sound.preview")
        };
        let open = settings.open_menu == Some(scenario.menu());
        let name = t
            .setting("notifications.sound.selectAria")
            .replace("{{scenario}}", label);
        let tone = if muted {
            t.c("text-secondary")
        } else {
            t.c("text-primary")
        };
        let button = select_button(t, scenario.menu(), &name, open)
            .min_w(px(146.))
            .h(px(26.))
            .px(px(9.))
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .bg(t.c("bg-surface"))
            .border_color(t.c("border-default"))
            .text_size(px(t.ui - 1.))
            .text_color(tone)
            .child(div().truncate().child(preset.label(t)))
            .child(icon("ArrowDown01Icon", 12., tone));
        let picker = select::trigger(button, scenario.menu(), open, cx);
        let play = row()
            .id(("preview-notification-tone", i))
            .role(gpui::Role::Button)
            .aria_toggled(playing.into())
            .aria_label(SharedString::from(if muted {
                format!("{label}: {tooltip}")
            } else {
                t.setting("notifications.sound.previewAria")
                    .replace("{{scenario}}", label)
            }))
            .size(px(26.))
            .rounded(px(6.))
            .border_1()
            .border_color(if playing {
                gpui::transparent_black()
            } else {
                t.c("border-default")
            })
            .bg(if playing {
                t.c("control-on-tint")
            } else {
                t.c("bg-surface")
            })
            .justify_center()
            .when(muted, |s| s.opacity(0.42))
            .when(!muted, |s| {
                s.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_color(t.c("focus-ring-color")))
                    .hover(|style| style.border_color(t.c("border-strong")).bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.preview_notification_sound(scenario, cx)
                    }))
            })
            .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
            .child(if playing {
                icon("VolumeHighIcon", 12., t.c("control-on"))
            } else {
                icon("PlayIcon", 11., t.c("text-secondary"))
            });
        let controls = row()
            .gap(px(6.))
            .flex_shrink_0()
            .justify_end()
            .child(picker)
            .child(play);
        let line = if narrow {
            col()
        } else {
            row().justify_between()
        }
        .id(scenario.row_id())
        .gap(px(10.))
        .py(px(7.))
        .px(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .min_w_0()
                        .text_color(t.c("text-primary"))
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight(450.))
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_color(t.c("shell-muted"))
                        .text_size(px(t.ui - 2.))
                        .line_height(px(15.))
                        .child(scenario.description(t)),
                ),
        )
        .child(controls);
        list = list.child(row_state.apply(line, scenario.row_id(), t, true, label));
        if settings.open_menu == Some(scenario.menu()) {
            list = list.child(inline_select_menu(
                t,
                scenario.menu_option_id(),
                preset,
                &options,
                cx,
                move |this, chosen, _, cx| {
                    if this.settings.notify_sounds[scenario] != chosen {
                        this.settings.notify_sounds[scenario] = chosen;
                        this.sync_live_settings(cx);
                        if chosen != Preset::None {
                            this.preview_notification_sound(scenario, cx);
                        } else if this
                            .settings
                            .sound_preview
                            .as_ref()
                            .is_some_and(|active| active.scenario == scenario)
                        {
                            this.stop_sound_preview(cx);
                        }
                    }
                },
            ));
        }
    }
    list
}

fn island_row(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let enabled = this.settings.notification_island;
    let desc = if cfg!(target_os = "macos") {
        if enabled {
            t.setting("notifications.island.description")
        } else {
            t.setting("notifications.island.status.off")
        }
    } else if enabled {
        t.tr(
            "Show the floating in-window activity island for background sessions while Oinas is focused.",
            "窗口位于前台时，以悬浮活动岛显示后台会话与任务提醒。",
        )
    } else {
        t.setting("notifications.island.status.off")
    };
    let toggle = switch_btn(t, "sw-notify-island", enabled, false, cx, |this, _, cx| {
        this.settings.notification_island = !this.settings.notification_island;
        if !this.settings.notification_island {
            this.clear_foreground_notice();
        }
        this.sync_live_settings(cx);
        cx.notify();
    });
    let controls = row()
        .gap(px(8.))
        .when(cfg!(target_os = "macos"), |controls| {
            controls.child(secondary_btn(
                t,
                "btn-island-market",
                t.setting("notifications.island.manage"),
                Some("ArrowUpRight01Icon"),
                cx,
                |this, window, cx| {
                    this.close_settings(window, cx);
                    this.navigate(Page::Marketplace, window, cx);
                    this.open_market_nativeext_plugin("sh.kettu.dynamic-island", window, cx);
                },
            ))
        })
        .child(toggle);
    setting_row(
        t,
        "notify-island",
        flashed,
        false,
        t.setting("notifications.island.name"),
        Some(desc),
        controls,
    )
}

const KIND_WHEN: &str = "menu-plugin-notice-when";
const KIND_SOUND: &str = "menu-plugin-notice-sound";

fn save_kind(
    this: &mut Workbench,
    key: &str,
    sound: Option<Option<Preset>>,
    background: Option<bool>,
    cx: &mut Context<Workbench>,
) {
    if !this.live_settings.plugin_notice_support
        || !this.settings.notify_plugins
        || !this.services_ready()
        || this.is_remote_workspace()
        || !this
            .plugin_notice_entries()
            .any(|e| e.key == key && e.shown)
    {
        return;
    }
    let choices = &mut this.settings.notify_plugin_kinds;
    let mut entry = choices.get(key).cloned().unwrap_or_default();
    if let Some(preset) = sound {
        entry.sound = preset;
    }
    if let Some(background) = background {
        entry.when = background.then(|| "background".to_owned());
    }
    if entry.when.is_none() && entry.sound.is_none() {
        choices.remove(key);
    } else {
        choices.insert(key.to_owned(), entry);
    }
    this.sync_live_settings(cx);
    if let Some(preset) = sound
        && this.settings.notify_sound
    {
        this.preview_plugin_notice_sound(
            preset.unwrap_or(this.settings.notify_sounds[Scenario::TurnEnded]),
            cx,
        );
    }
    cx.notify();
}

fn plugin_notice_kinds(this: &Workbench, cx: &mut Context<Workbench>) -> Option<Div> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let settings = &this.settings;
    if !settings.notify_plugins
        || !this.system_notifications_available()
        || this.is_remote_workspace()
    {
        return None;
    }
    let t = this.theme;
    let mut entries = this.plugin_notice_entries().peekable();
    entries.peek()?;
    if !this.live_settings.plugin_notice_support {
        return Some(
            div()
                .pt(px(10.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Plugin notifications are unavailable on this desktop.",
                    "当前桌面不支持插件系统通知。",
                )),
        );
    }
    let pending = this.plugin_notice_pending() || !this.services_ready();
    let times = [
        (
            false,
            t.setting("notifications.pluginKinds.when.always"),
            Some(t.setting("notifications.pluginKinds.when.alwaysHint")),
        ),
        (
            true,
            t.setting("notifications.pluginKinds.when.background"),
            Some(t.setting("notifications.pluginKinds.when.backgroundHint")),
        ),
    ];
    let fallback = t.setting("notifications.pluginKinds.sameSound");
    let tones = std::iter::once((None, fallback, None))
        .chain(Preset::ALL.into_iter().map(|p| (Some(p), p.label(t), None)))
        .collect::<Vec<_>>();
    let mut body = col();
    while let Some(first) = entries.peek().copied() {
        let plugin = &first.plugin_id;
        let badge = div()
            .rounded(px(5.))
            .px(px(6.))
            .bg(t.c("bg-subtle"))
            .text_size(px(t.ui - 2.))
            .text_color(t.c("text-secondary"))
            .child(t.setting("notifications.pluginKinds.badge"));
        body = body.child(group_head(
            t,
            &first.plugin_name,
            None,
            Some(badge.into_any_element()),
            None,
        ));
        let mut section = card(t, false);
        let mut divider = false;
        while entries
            .peek()
            .is_some_and(|entry| &entry.plugin_id == plugin)
        {
            let Some(entry) = entries.next() else { break };
            // A refresh can reorder plugins while a menu is open. Bind the anchor to the slot.
            let mut hash = DefaultHasher::new();
            entry.key.hash(&mut hash);
            let anchor = hash.finish() as usize;
            let key = entry.key.clone();
            let choice = settings
                .notify_plugin_kinds
                .get(&key)
                .cloned()
                .unwrap_or_default();
            let background = choice.when.as_deref() == Some("background");
            let shown = entry.shown;
            let enabled = shown && !pending;
            let open = |id| {
                enabled && settings.open_menu == Some(id) && settings.select_anchor.item == anchor
            };
            let label = t
                .setting("notifications.pluginKinds.how")
                .replace("{{kind}}", &entry.title);
            let name = col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .text_size(px(t.ui))
                .text_color(t.c("text-primary"))
                .child(entry.title.clone())
                .when_some(entry.description.clone(), |node, d| {
                    node.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("text-secondary"))
                            .child(d),
                    )
                });
            let mut controls = row().gap(px(8.)).flex_wrap().items_center();
            for (menu, value) in [
                (KIND_WHEN, times[background as usize].1),
                (
                    KIND_SOUND,
                    choice.sound.map(|p| p.label(t)).unwrap_or(fallback),
                ),
            ] {
                if menu == KIND_SOUND && !settings.notify_sound {
                    continue;
                }
                let aria = if menu == KIND_WHEN {
                    label.clone()
                } else {
                    format!(
                        "{} · {}",
                        entry.title,
                        t.setting("notifications.pluginKinds.sound")
                    )
                };
                let button = select_button(
                    t,
                    SharedString::from(format!("{menu}-{}", entry.key)),
                    &aria,
                    open(menu),
                )
                .px(px(9.))
                .h(px(27.))
                .gap(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-primary"))
                .child(value)
                .child(icon("ArrowDown01Icon", 12., t.c("icon-default")));
                controls = controls.child(if enabled {
                    select::trigger_keyed(button, menu, anchor, open(menu), cx)
                } else {
                    button.opacity(0.45).cursor_default()
                });
            }
            let toggle = key.clone();
            controls = controls.child(switch_btn(
                t,
                SharedString::from(format!("notify-kind-{}", entry.key)),
                shown,
                pending,
                cx,
                move |this, _, cx| this.show_plugin_notice_kind(&toggle, !shown, cx),
            ));
            let line = if settings.row_state().narrow {
                col()
            } else {
                row().justify_between()
            };
            section = section.child(
                line.px(px(16.))
                    .py(px(13.))
                    .gap(px(10.))
                    .when(divider, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(name)
                    .child(controls),
            );
            divider = true;
            if open(KIND_WHEN) {
                section = section.child(inline_select_menu(
                    t,
                    "plugin-notice-when-option",
                    background,
                    &times,
                    cx,
                    move |this, v, _, cx| save_kind(this, &key, None, Some(v), cx),
                ));
            } else if settings.notify_sound && open(KIND_SOUND) {
                section = section.child(inline_select_menu(
                    t,
                    "plugin-notice-sound-option",
                    choice.sound,
                    &tones,
                    cx,
                    move |this, v, _, cx| save_kind(this, &key, Some(v), None, cx),
                ));
            }
        }
        body = body.child(section);
    }
    Some(body)
}

pub(crate) fn render_notifications_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.load_notification_channels(cx);
    if this.settings.notify_plugins
        && this.system_notifications_available()
        && !this.is_remote_workspace()
    {
        this.ensure_workbench_slots(cx);
    }
    let t = this.theme;
    let flashed = this.settings.row_state();
    let duration = this.settings.toast_duration;
    let duration_menu = "menu-notify-toast-duration";
    let sound_controls = sound_controls(this, cx);
    let sound = if this.settings.notify_sound {
        setting_block_row(
            t,
            ("notify-sound", flashed, false),
            (
                t.setting("notifications.sound.name"),
                Some(t.setting("notifications.sound.description")),
            ),
            Some(sound_controls.into_any_element()),
            sound_choices(this, cx),
        )
    } else {
        setting_row(
            t,
            "notify-sound",
            flashed,
            false,
            t.setting("notifications.sound.name"),
            Some(t.setting("notifications.sound.description")),
            sound_controls,
        )
    };
    col()
        .child(page_header(
            t,
            t.setting("sections.notifications"),
            t.setting("pages.notifications"),
        ))
        .child(preview(this, cx))
        .child(group_head(
            t,
            t.setting("notifications.groups.when"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "notify-waiting",
                    flashed,
                    true,
                    t.setting("notifications.permission.name"),
                    Some(t.setting("notifications.permission.description")),
                    switch_btn(
                        t,
                        "sw-notify-wait",
                        this.settings.notify_permission,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_permission = !this.settings.notify_permission;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-events",
                    flashed,
                    false,
                    t.setting("notifications.turnEnded.name"),
                    Some(t.setting("notifications.turnEnded.description")),
                    switch_btn(
                        t,
                        "sw-notify-finish",
                        this.settings.notify_turn_done,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_turn_done = !this.settings.notify_turn_done;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-routines",
                    flashed,
                    false,
                    t.setting("notifications.routines.name"),
                    Some(t.setting("notifications.routines.description")),
                    switch_btn(
                        t,
                        "sw-notify-routines",
                        this.settings.notify_routines,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_routines = !this.settings.notify_routines;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-failures",
                    flashed,
                    false,
                    t.setting("notifications.error.name"),
                    Some(t.setting("notifications.error.description")),
                    switch_btn(
                        t,
                        "sw-notify-fail",
                        this.settings.notify_failure,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_failure = !this.settings.notify_failure;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-sub-sessions",
                    flashed,
                    false,
                    t.setting("notifications.subSessions.name"),
                    Some(t.setting("notifications.subSessions.description")),
                    switch_btn(
                        t,
                        "sw-notify-sub-sessions",
                        this.settings.notify_sub_sessions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_sub_sessions = !this.settings.notify_sub_sessions;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-bot-work",
                    flashed,
                    false,
                    t.setting("notifications.botWork.name"),
                    Some(t.setting("notifications.botWork.description")),
                    switch_btn(
                        t,
                        "sw-notify-bot-work",
                        this.settings.notify_bot_work,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_bot_work = !this.settings.notify_bot_work;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-updates",
                    flashed,
                    false,
                    t.setting("notifications.updates.name"),
                    Some(t.setting("notifications.updates.description")),
                    switch_btn(
                        t,
                        "sw-notify-updates",
                        this.settings.notify_updates,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_updates = !this.settings.notify_updates;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-plan-limits",
                    flashed,
                    false,
                    t.setting("notifications.planLimits.name"),
                    Some(t.setting("notifications.planLimits.description")),
                    switch_btn(
                        t,
                        "sw-notify-plan-limits",
                        this.settings.notify_plan_limits,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_plan_limits = !this.settings.notify_plan_limits;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-plugins",
                    flashed,
                    false,
                    t.setting("notifications.plugins.name"),
                    Some(t.setting("notifications.plugins.description")),
                    switch_btn(
                        t,
                        "sw-notify-plugins",
                        this.settings.notify_plugins,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_plugins = !this.settings.notify_plugins;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
        .children(plugin_notice_kinds(this, cx))
        .child(group_head(
            t,
            t.setting("notifications.groups.inSession"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-cache-drop",
                    flashed,
                    true,
                    t.setting("general.promptCacheDropNotice.name"),
                    Some(t.setting("general.promptCacheDropNotice.description")),
                    switch_btn(
                        t,
                        "sw-cache-drop",
                        this.settings.prompt_cache_drop_notice,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_cache_drop_notice =
                                !this.settings.prompt_cache_drop_notice;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-cache-notice",
                    flashed,
                    false,
                    t.setting("conversation.promptCacheExpiryNotice.name"),
                    Some(t.setting("conversation.promptCacheExpiryNotice.description")),
                    switch_btn(
                        t,
                        "sw-cache-notice",
                        this.settings.prompt_cache_notices,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_cache_notices =
                                !this.settings.prompt_cache_notices;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.setting("notifications.groups.how"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "notify-toast-duration",
                    flashed,
                    true,
                    t.setting("notifications.toastDuration.name"),
                    Some(t.setting("notifications.toastDuration.description")),
                    select_trigger(
                        t,
                        duration_menu,
                        this.settings.open_menu,
                        None,
                        duration.label(t),
                        cx,
                    ),
                ))
                .when(this.settings.open_menu == Some(duration_menu), |card| {
                    card.child(inline_select_menu(
                        t,
                        "menu-notify-toast-duration-opt",
                        duration,
                        &ToastDuration::ALL.map(|d| (d, d.label(t), None)),
                        cx,
                        |this, choice, _, cx| {
                            this.settings.toast_duration = choice;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ))
                })
                .child(sound)
                .child(island_row(this, cx))
                .when(!cfg!(target_os = "linux"), |card| {
                    let name = if cfg!(target_os = "macos") {
                        t.setting("notifications.badge.nameDock")
                    } else {
                        t.setting("notifications.badge.nameTaskbar")
                    };
                    card.child(setting_row(
                        t,
                        "notify-dock-badge",
                        flashed,
                        false,
                        name,
                        Some(t.setting("notifications.badge.description")),
                        switch_btn(
                            t,
                            "sw-dock-badge",
                            this.settings.dock_badge,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.dock_badge = !this.settings.dock_badge;
                                this.sync_live_settings(cx);
                                cx.notify();
                            },
                        ),
                    ))
                }),
        )
        .when_some(this.notification_channels(cx), |page, group| {
            page.child(group)
        })
}
