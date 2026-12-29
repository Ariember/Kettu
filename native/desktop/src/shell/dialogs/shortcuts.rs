use crate::{
    Page, Workbench,
    settings::{SectionId, Settings, combo_to_caps},
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, Div, FocusHandle, Focusable, FontWeight, KeyDownEvent, Role, Stateful,
    Window, div, prelude::*, px,
};
use gpui_component::{input::Input, tooltip::Tooltip};

const DIALOG_PADDING: f32 = 22.;
const COLUMN_GAP: f32 = 28.;

struct Shortcut {
    title: &'static str,
    caps: Vec<String>,
}

fn label(t: Theme, action: &str) -> &'static str {
    include!(concat!(env!("OUT_DIR"), "/shortcut_labels.rs"))
}

fn key_caps(keys: &str, t: Theme) -> Vec<String> {
    let mut caps = combo_to_caps(keys);
    if cfg!(target_os = "macos") {
        caps.sort_by_key(|key| match key.as_str() {
            "⌃" => 0,
            "⌥" => 1,
            "⇧" => 2,
            "⌘" => 3,
            _ => 4,
        });
    }
    for cap in &mut caps {
        let glyph = match cap.as_str() {
            "Enter" => "↵",
            "Left" => "←",
            "Right" => "→",
            "Down" => "↓",
            "Up" => "↑",
            "1-9" => "1–9",
            "Wheel" => label(t, "wheel"),
            _ => continue,
        };
        *cap = glyph.to_owned();
    }
    caps
}

fn groups(settings: &Settings, t: Theme, query: &str, live: bool) -> [Vec<Shortcut>; 4] {
    groups_for_platform(settings, t, query, live, cfg!(target_os = "macos"))
}

fn groups_for_platform(
    settings: &Settings,
    t: Theme,
    query: &str,
    live: bool,
    is_mac: bool,
) -> [Vec<Shortcut>; 4] {
    let filter = query.trim().to_lowercase();
    let mut groups: [Vec<_>; 4] = Default::default();
    let mut push = |group: usize, action: &str, keys: &str, check_live: bool| {
        if check_live && live && !crate::settings::live_shortcut(action) {
            return;
        }
        let title = label(t, action);
        let caps = key_caps(keys, t);
        if filter.is_empty()
            || title.to_lowercase().contains(&filter)
            || caps.join(" ").to_lowercase().contains(&filter)
            || caps.join("+").to_lowercase().contains(&filter)
        {
            groups[group].push(Shortcut { title, caps });
        }
    };
    let binding = |id: &str| settings.shortcuts.binding(id);
    for action in [
        "newSession",
        "newSessionNoProject",
        "searchSessions",
        "openProject",
        "settings",
        "toggleSidebar",
        "toggleSidePanel",
        "toggleAlwaysOnTop",
    ] {
        push(0, action, binding(action), true);
    }
    if let Some(keys) = settings.shortcuts.global_toggle() {
        push(0, "toggleWindow", keys, true);
    }
    push(
        0,
        "back",
        if cfg!(target_os = "macos") {
            "Mod+["
        } else {
            "Alt+Left"
        },
        false,
    );
    push(
        0,
        "forward",
        if cfg!(target_os = "macos") {
            "Mod+]"
        } else {
            "Alt+Right"
        },
        false,
    );
    push(
        0,
        "history",
        if cfg!(target_os = "macos") {
            "Mod+Y"
        } else {
            "Mod+H"
        },
        false,
    );
    push(0, "zoomIn", "Mod+=", false);
    push(0, "zoomOut", "Mod+-", false);
    push(0, "resetZoom", "Mod+0", false);
    push(0, "wheelZoom", "Mod+Wheel", false);
    push(0, "showShortcuts", binding("showShortcuts"), true);
    push(0, "close", "Mod+W", false);
    push(0, "quit", "Mod+Q", false);
    push(1, "previousSession", binding("previousSession"), true);
    push(1, "nextSession", binding("nextSession"), true);
    push(1, "focusPane", "Mod+1-9", false);
    push(1, "answerPermission", "1-9", false);
    if let Some(keys) = settings.shortcuts.stop_session_keys() {
        push(1, "cancelTurn", keys, false);
    }
    push(1, "findInSession", "Mod+F", false);
    push(1, "jumpToMessage", binding("jumpToMessage"), true);
    push(1, "toggleSwarm", binding("toggleSwarm"), true);
    push(2, "toggleTerminal", binding("toggleTerminal"), true);
    push(2, "newTerminal", "Ctrl+Shift+`", false);
    push(2, "askSelection", "Mod+L", false);
    let (send, alternate, newline) = if settings.send_with_enter {
        ("Enter", "Mod+Enter", "Shift+Enter")
    } else {
        ("Mod+Enter", "Mod+Shift+Enter", "Enter")
    };
    push(3, "send", send, false);
    push(
        3,
        if settings.queue_while_running {
            "sendNow"
        } else {
            "queue"
        },
        alternate,
        false,
    );
    push(3, "newLine", newline, false);
    push(3, "focusComposer", binding("focusComposer"), true);
    push(3, "sideChat", binding("sideChat"), true);
    push(3, "addFiles", "Mod+U", false);
    push(3, "addMenu", "Mod+Shift+A", false);
    if is_mac && let Some(keys) = settings.shortcuts.capture_area() {
        push(3, "captureArea", keys, false);
    }
    push(3, "stashPrompt", "Alt+Shift+S", false);
    groups
}

fn columns(width: f32) -> (usize, f32) {
    let inner = (width - 2. * DIALOG_PADDING).max(0.);
    let count = if inner >= 720. {
        3
    } else if inner >= 560. {
        2
    } else {
        1
    };
    (
        count,
        (inner - COLUMN_GAP * (count - 1) as f32) / count as f32,
    )
}

fn shortcut_row(t: Theme, shortcut: Shortcut, index: usize) -> Stateful<Div> {
    let Shortcut { title, caps } = shortcut;
    row()
        .id(("key-reference", index))
        .h(px(30.))
        .gap(px(16.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.c("border-soft"))
        .text_color(t.c("foreground"))
        .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
        .child(div().min_w_0().flex_1().truncate().child(title))
        .child(
            row()
                .flex_shrink_0()
                .gap(px(3.))
                .children(caps.into_iter().map(|key| {
                    row()
                        .justify_center()
                        .h(px(22.))
                        .min_w(px(22.))
                        .px(px(6.))
                        .rounded(px(7.))
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(t.c("card"))
                        .text_color(t.c("text-secondary"))
                        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-default")))
                        .child(key)
                })),
        )
}

fn footer_button(
    t: Theme,
    id: &'static str,
    label: &'static str,
    focus: &FocusHandle,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .track_focus(focus)
        .tab_stop(true)
        .cursor_pointer()
        .h(px(26.))
        .rounded(px(7.))
        .px(px(9.))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(gpui::transparent_black())
        .text_color(t.c("button-ghost-fg"))
        .hover(|s| {
            s.bg(t.c("button-ghost-hover-bg"))
                .text_color(t.c("foreground"))
        })
        .active(|s| s.bg(t.c("shell-select")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .child(label)
}

impl Workbench {
    pub(super) fn render_shortcuts(
        &self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let title = label(t, "title");
        let input = self.query.read(cx).focus_handle(cx);
        let focused = input.is_focused(window) && window.last_input_was_keyboard();
        let handles = window.use_state(cx, |_, cx| [cx.focus_handle(), cx.focus_handle()]);
        let [customize, done] = handles.read(cx).clone();
        let stops = [input, customize.clone(), done.clone()];
        let width = (w - 32.).clamp(0., 820.);
        let scroll = window.use_state(cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        let (_, column_width) = columns(width - crate::ui::SCROLLBAR_WIDTH);
        let mut groups = groups(
            &self.settings,
            t,
            &self.query.read(cx).value(),
            self.live.is_some(),
        );
        let mut rows = row()
            .items_start()
            .flex_wrap()
            .gap_x(px(COLUMN_GAP))
            .gap_y(px(20.));
        if groups.iter().all(Vec::is_empty) {
            rows = rows.child(
                div()
                    .w_full()
                    .text_center()
                    .py(px(24.))
                    .text_color(t.c("text-tertiary"))
                    .child(label(t, "noMatch")),
            );
        } else {
            let names = [
                t.tr("General", "通用"),
                t.tr("Sessions", "会话"),
                t.tr("Terminal", "终端"),
                t.tr("Composer", "输入框"),
            ];
            for indices in [&[0][..], &[1, 2], &[3]] {
                if indices.iter().all(|&i| groups[i].is_empty()) {
                    continue;
                }
                let mut column = col().w(px(column_width)).gap(px(20.));
                for &i in indices {
                    if groups[i].is_empty() {
                        continue;
                    }
                    column = column.child(
                        col()
                            .id(("shortcuts-group", i))
                            .role(Role::Group)
                            .aria_label(names[i])
                            .child(
                                div()
                                    .mb(px(4.))
                                    .text_size(px(t.ui - 1.))
                                    .line_height(px(17.4))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-tertiary"))
                                    .child(names[i]),
                            )
                            .children(
                                std::mem::take(&mut groups[i])
                                    .into_iter()
                                    .enumerate()
                                    .map(|(index, entry)| shortcut_row(t, entry, index)),
                            ),
                    );
                }
                rows = rows.child(column);
            }
        }
        col()
            .id("shortcuts")
            .role(Role::Dialog)
            .aria_label(title)
            .w(px(width))
            .max_h(px((h * 0.85).min(640.)))
            .px(px(DIALOG_PADDING))
            .pt(px(20.))
            .pb(px(18.))
            .bg(t.c("shell-card"))
            .text_color(t.c("shell-ink"))
            .rounded(px(12.))
            .shadow(crate::ui::dialog_shadow(t))
            .overflow_hidden()
            .occlude()
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "tab"
                    && !key.modifiers.control
                    && !key.modifiers.platform
                    && !key.modifiers.alt
                    && !this.query.read(cx).is_composing()
                {
                    let current = stops.iter().position(|f| f.is_focused(window)).unwrap_or(0);
                    let next = if key.modifiers.shift {
                        current + stops.len() - 1
                    } else {
                        current + 1
                    };
                    stops[next % stops.len()].focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .font_family("Manrope")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(t.ui + 2.))
                    .line_height(px(t.ui + 7.))
                    .child(title),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .mt(px(14.))
                    .h(px(32.))
                    .gap(px(8.))
                    .px(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("shell-chip"))
                    .border_1()
                    .border_color(if focused {
                        t.c("focus-ring-color")
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_text()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.query.update(cx, |field, cx| field.focus(window, cx));
                        }),
                    )
                    .child(icon("Search01Icon", 14., t.c("shell-muted")))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.query)
                                .id("shortcut-search")
                                .appearance(false)
                                .h(px(28.))
                                .cleanable(true)
                                .aria_label(label(t, "search")),
                        ),
                    ),
            )
            .child(
                col()
                    .relative()
                    .mt(px(16.))
                    .min_h_0()
                    .child(
                        div()
                            .id("shortcut-rows")
                            .min_h_0()
                            .pr(px(crate::ui::SCROLLBAR_WIDTH))
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .child(rows),
                    )
                    .child(crate::ui::scrollbar("shortcut-bar", &scroll, t)),
            )
            .child(
                row()
                    .mt(px(18.))
                    .flex_shrink_0()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        footer_button(t, "customize", label(t, "customize"), &customize).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.settings.open_section(SectionId::Shortcuts);
                                this.navigate(Page::Settings, window, cx);
                            }),
                        ),
                    )
                    .child(
                        footer_button(t, "done", t.tr("Done", "完成"), &done)
                            .bg(t.c("button-outline-bg"))
                            .text_color(t.c("button-outline-fg"))
                            .border_color(t.c("border-default"))
                            .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::sample_theme;
    use super::*;

    #[test]
    fn shortcut_search_tracks_user_bindings_and_the_localized_title() {
        let t = sample_theme(true);
        let mut settings = Settings::default();
        let index = crate::settings::SHORTCUT_DEFS
            .iter()
            .position(|d| d.row_id == "newSession")
            .unwrap();
        settings.shortcuts.bindings[index] = "Alt+Shift+Z".into();
        let caps = key_caps("Alt+Shift+Z", t);
        for filter in [
            " 新会话 ".to_string(),
            caps.join(" ").to_lowercase(),
            caps.join("+"),
        ] {
            let results = groups(&settings, t, &filter, false);
            assert_eq!(results[0].len(), 1);
            assert_eq!(results[0][0].title, "新会话");
            assert_eq!(results[0][0].caps, caps);
        }
        assert!(
            groups(&settings, t, "absent shortcut", false)
                .iter()
                .all(Vec::is_empty)
        );
    }

    #[test]
    fn live_shortcut_help_includes_swarm_side_panel_wheel_zoom_and_fixed_keys() {
        let settings = Settings::default();
        let t = sample_theme(false);
        let live = groups(&settings, t, "", true);
        assert!(
            live[0]
                .iter()
                .any(|s| s.title == label(t, "toggleSidePanel"))
        );
        let wheel = live[0]
            .iter()
            .find(|s| s.title == label(t, "wheelZoom"))
            .expect("wheelZoom in live shortcut help");
        assert_eq!(wheel.caps.last().map(String::as_str), Some("Scroll"));
        assert!(live[1].iter().any(|s| s.title == label(t, "cancelTurn")));
        assert!(live[1].iter().any(|s| s.title == label(t, "toggleSwarm")));
        assert!(live[3].iter().any(|s| s.title == label(t, "sideChat")));
        assert!(live[0].iter().all(|s| s.title != label(t, "toggleWindow")));

        let zh = sample_theme(true);
        let live_zh = groups(&settings, zh, "", true);
        let wheel_zh = live_zh[0]
            .iter()
            .find(|s| s.title == label(zh, "wheelZoom"))
            .expect("wheelZoom in Chinese shortcut help");
        assert_eq!(wheel_zh.caps.last().map(String::as_str), Some("滚轮"));
    }

    #[test]
    fn shortcut_help_tracks_double_escape_custom_stop_and_off() {
        let mut settings = Settings::default();
        let t = sample_theme(false);
        for (value, expected) in [
            ("double-esc", Some(vec!["Esc", "Esc"])),
            ("F8", Some(vec!["F8"])),
            ("off", None),
        ] {
            settings.shortcuts.set_stop_session(value);
            let rows = groups(&settings, t, "", true);
            let stop = rows[1]
                .iter()
                .find(|row| row.title == label(t, "cancelTurn"));
            assert_eq!(
                stop.map(|row| row.caps.iter().map(String::as_str).collect::<Vec<_>>()),
                expected
            );
        }
    }

    #[test]
    fn windows_shortcut_help_omits_capture_area_even_when_configured() {
        let mut settings = Settings::default();
        settings.shortcuts.set_capture_area("Mod+Alt+4");
        for theme in [sample_theme(false), sample_theme(true)] {
            assert!(
                groups(&settings, theme, "", true)
                    .iter()
                    .flatten()
                    .all(|s| s.title != label(theme, "captureArea"))
            );
        }
    }

    #[test]
    fn running_send_and_alternate_keys_follow_the_composer_settings() {
        let t = sample_theme(false);
        let mut settings = Settings::default();
        let default = groups(&settings, t, "", false);
        assert_eq!(default[3][0].caps, ["↵"]);
        assert_eq!(default[3][1].title, "Send now while running");
        assert_eq!(default[3][1].caps, key_caps("Mod+Enter", t));
        settings.send_with_enter = false;
        settings.queue_while_running = false;
        let modified = groups(&settings, t, "", false);
        assert_eq!(modified[3][0].caps, key_caps("Mod+Enter", t));
        assert_eq!(modified[3][1].title, "Queue while running");
        assert_eq!(modified[3][1].caps, key_caps("Mod+Shift+Enter", t));
        assert_eq!(modified[3][2].caps, ["↵"]);
    }

    #[test]
    fn responsive_grid_uses_the_inner_dialog_width() {
        for (width, expected) in [(603., 1), (604., 2), (763., 2), (764., 3), (820., 3)] {
            let (count, column) = columns(width);
            assert_eq!(count, expected);
            let occupied = count as f32 * column + (count - 1) as f32 * COLUMN_GAP;
            assert!((width - 2. * DIALOG_PADDING - occupied).abs() < 0.01);
        }
    }
}
