use super::*;
use crate::settings::controls::NumberField;
use gpui::{
    Anchor, Entity, Font, FontFallbacks, FontFeatures, KeyDownEvent, ScrollStrategy, Subscription,
    UniformListScrollHandle, anchored, deferred, font, point, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use std::sync::{Arc, LazyLock, OnceLock};

// Only the finite list reported by the local text system is interned. Arbitrary typed
// names, including unavailable faces restored from another machine, stay in Settings.
static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
static MONO: OnceLock<Vec<String>> = OnceLock::new();

static INTER_FEATURES: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("cv11".into(), 1)])));

// DirectWrite appends its system fallback after these preferred families.
#[cfg(windows)]
static PLATFORM_CHINESE: LazyLock<FontFallbacks> = LazyLock::new(|| {
    FontFallbacks::from_fonts(vec!["Microsoft YaHei".into(), "Noto Sans CJK SC".into()])
});

#[cfg(windows)]
static SERIF_CHINESE: LazyLock<FontFallbacks> = LazyLock::new(|| {
    let mut faces = vec![
        "Noto Serif CJK SC".into(),
        "Source Han Serif SC".into(),
        "STSong".into(),
    ];
    faces.extend_from_slice(PLATFORM_CHINESE.fallback_list());
    FontFallbacks::from_fonts(faces)
});

static CODE_LIGATURES_ON: LazyLock<FontFeatures> = LazyLock::new(|| {
    FontFeatures(Arc::new(vec![
        ("calt".into(), 1),
        ("liga".into(), 1),
        ("clig".into(), 1),
    ]))
});
static CODE_LIGATURES_OFF: LazyLock<FontFeatures> = LazyLock::new(|| {
    FontFeatures(Arc::new(vec![
        ("calt".into(), 0),
        ("liga".into(), 0),
        ("clig".into(), 0),
    ]))
});

#[derive(Default)]
pub(super) struct FontState {
    all_pending: bool,
    mono_pending: bool,
    menu: Option<FontMenu>,
}

struct FontMenu {
    id: &'static str,
    input: Entity<InputState>,
    _subscription: Subscription,
    cursor: Option<usize>,
    scroll: UniformListScrollHandle,
}

fn valid_family(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.encode_utf16().count() <= 100
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '\u{60}' | '\\' | ';' | ',' | '{' | '}' | '(' | ')' | '<' | '>'
                )
        })
}

fn list_fonts(system: &gpui::TextSystem, mono: bool) -> Vec<String> {
    let mut names = system.all_font_names();
    names.retain(|name| valid_family(name));
    names.sort_unstable_by_key(|name| name.to_lowercase());
    if mono {
        names.retain(|name| {
            let id = system.resolve_font(&font(name.clone()));
            match (
                system.advance(id, px(16.), 'i'),
                system.advance(id, px(16.), 'W'),
            ) {
                (Ok(i), Ok(w)) => (i.width - w.width).as_f32().abs() < 0.001,
                _ => false,
            }
        });
    }
    names
}

impl Settings {
    pub(crate) fn font_family(&self, key: &str, fallback: &'static str) -> &'static str {
        let Some(value) = self.fonts.get(key) else {
            return self.themed_font_family(key).unwrap_or(fallback);
        };
        for built_in in ["Inter", "Manrope", "Source Serif 4", "JetBrains Mono"] {
            if value.eq_ignore_ascii_case(built_in) {
                return built_in;
            }
        }
        FAMILIES
            .get()
            .and_then(|all| all.iter().find(|name| name.eq_ignore_ascii_case(value)))
            .map_or_else(
                || self.themed_font_family(key).unwrap_or(fallback),
                String::as_str,
            )
    }

    fn face(&self, family: &'static str, role: &str, cjk_key: &str) -> Font {
        let mut face = font(family);
        let from_theme =
            !self.fonts.contains_key(role) && self.themed_font_family(role) == Some(family);
        if family == "Inter" && from_theme {
            face.features = INTER_FEATURES.clone();
        }
        #[cfg(windows)]
        {
            // An explicit Latin font uses neutral CJK unless the user picked a CJK face.
            face.fallbacks = Some(if from_theme && family == "Source Serif 4" {
                SERIF_CHINESE.clone()
            } else {
                PLATFORM_CHINESE.clone()
            });
        }
        if let Some(cjk) = self.fonts.get(cjk_key) {
            let mut families = vec![cjk.clone()];
            if let Some(fallbacks) = &face.fallbacks {
                families.extend(
                    fallbacks
                        .fallback_list()
                        .iter()
                        .filter(|name| !name.eq_ignore_ascii_case(cjk))
                        .cloned(),
                );
            }
            face.fallbacks = Some(FontFallbacks::from_fonts(families));
        }
        face
    }

    pub(crate) fn ui_font(&self) -> Font {
        self.face(self.ui_family(), "ui", "uiCjk")
    }

    pub(crate) fn display_family(&self) -> &'static str {
        self.themed_font_family("heading")
            .unwrap_or_else(|| self.ui_family())
    }

    pub(crate) fn display_font(&self) -> Font {
        if let Some(family) = self.themed_font_family("heading") {
            self.face(family, "heading", "uiCjk")
        } else {
            self.ui_font()
        }
    }

    pub(crate) fn code_font_features(&self) -> FontFeatures {
        if self.code_ligatures {
            CODE_LIGATURES_ON.clone()
        } else {
            CODE_LIGATURES_OFF.clone()
        }
    }

    pub(crate) fn code_font(&self) -> Font {
        let mut face = self.face(self.code_family(), "code", "codeCjk");
        face.features = self.code_font_features();
        face
    }

    pub(crate) fn prose_scale(&self) -> f32 {
        if !self.fonts.contains_key("prose")
            && self.themed_font_family("prose") == Some("Source Serif 4")
        {
            1.1
        } else {
            1.
        }
    }

    pub(crate) fn prose_font(&self) -> Font {
        self.face(self.prose_family(), "prose", "proseCjk")
    }
}

impl Workbench {
    pub(super) fn load_font_families(
        &mut self,
        mono: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.settings.appearance.fonts;
        let pending = if mono {
            &mut state.mono_pending
        } else {
            &mut state.all_pending
        };
        let destination = if mono { &MONO } else { &FAMILIES };
        if destination.get().is_some() || *pending {
            return;
        }
        *pending = true;
        let system = cx.text_system().clone();
        let task = cx.background_executor().spawn(async move {
            FAMILIES.get_or_init(|| list_fonts(&system, false));
            if mono {
                MONO.get_or_init(|| list_fonts(&system, true));
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let fonts = &mut this.settings.appearance.fonts;
                    if mono {
                        fonts.mono_pending = false;
                    } else {
                        fonts.all_pending = false;
                    }
                    if this.settings.fonts.is_empty() {
                        cx.notify();
                    } else {
                        this.apply_theme(window, cx);
                    }
                });
            });
        })
        .detach();
    }

    fn open_font_menu(
        &mut self,
        id: &'static str,
        mono: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_font_families(mono, window, cx);
        let placeholder = self.theme.setting("fonts.search");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription =
            cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.settings.open_menu == Some(id)
                    && let Some(menu) = &mut this.settings.appearance.fonts.menu
                {
                    menu.cursor = Some(0);
                    menu.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.settings.appearance.fonts.menu = Some(FontMenu {
            id,
            input,
            _subscription: subscription,
            cursor: None,
            scroll: UniformListScrollHandle::new(),
        });
        self.settings.open_menu = Some(id);
        cx.notify();
    }

    fn set_font(
        &mut self,
        key: &'static str,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match value {
            Some(value) => {
                self.settings.fonts.insert(key.into(), value);
            }
            None => {
                self.settings.fonts.remove(key);
            }
        }
        self.apply_theme(window, cx);
        self.sync_live_settings(cx);
    }
}

#[derive(Clone, Copy)]
struct Picker {
    id: &'static str,
    label: &'static str,
    default_label: &'static str,
    mono: bool,
    cjk: bool,
    full: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Choice {
    value: Option<String>,
    label: String,
}

fn choices(
    names: &[String],
    current: Option<&str>,
    query: &str,
    default_label: &str,
    custom_label: &str,
) -> Vec<Choice> {
    let typed = query.trim();
    let needle = typed.to_lowercase();
    let mut rows = Vec::new();
    if typed.is_empty() {
        rows.push(Choice {
            value: None,
            label: default_label.into(),
        });
    }
    let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
    if let Some(current) = current
        && !names.contains(&current)
    {
        let key = current.to_lowercase();
        let index = names.partition_point(|value| value.to_lowercase() < key);
        names.insert(index, current);
    }
    for name in names {
        if typed.is_empty() || name.to_lowercase().contains(&needle) {
            rows.push(Choice {
                value: Some(name.to_owned()),
                label: name.to_owned(),
            });
        }
    }
    if rows.is_empty() && valid_family(typed) {
        rows.push(Choice {
            value: Some(typed.into()),
            label: custom_label.replace("{{name}}", typed),
        });
    }
    rows
}

fn picker(
    this: &mut Workbench,
    options: Picker,
    family: Option<String>,
    _window: &mut Window,
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, Option<String>, &mut Window, &mut Context<Workbench>)
    + Copy
    + 'static,
) -> Div {
    let t = this.theme;
    let Picker {
        id,
        label,
        default_label,
        mono,
        cjk,
        full,
    } = options;
    let open = this.settings.open_menu == Some(id);
    let button = row()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .w_full()
        .min_w_0()
        .h(px(30.))
        .px(px(10.))
        .gap(px(8.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(12.5))
        .text_color(t.c("shell-ink"))
        .hover(|s| s.bg(t.c("shell-hover")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(family.clone().unwrap_or_else(|| default_label.into())),
        )
        .child(icon("ArrowDown01Icon", 14., t.c("shell-muted")))
        .on_click(cx.listener(move |this, _, window, cx| {
            if open {
                this.settings.open_menu = None;
                cx.notify();
            } else {
                this.open_font_menu(id, mono, window, cx);
            }
        }));
    let shell = div()
        .relative()
        .min_w_0()
        .when(full, |el| el.w_full())
        .when(!full, |el| el.w(px(200.)).max_w_full())
        .child(button);
    let Some(menu) = this
        .settings
        .appearance
        .fonts
        .menu
        .as_mut()
        .filter(|menu| open && menu.id == id)
    else {
        return shell;
    };
    let catalog = if mono { MONO.get() } else { FAMILIES.get() };
    let query = menu.input.read(cx).value();
    let rows = choices(
        catalog.map_or(&[], Vec::as_slice),
        family.as_deref(),
        query.as_str(),
        default_label,
        t.setting("fonts.use"),
    );
    let current = rows.iter().position(|choice| choice.value == family);
    let cursor = menu
        .cursor
        .unwrap_or_else(|| current.unwrap_or(0))
        .min(rows.len().saturating_sub(1));
    if menu.cursor.is_none() && catalog.is_some() {
        menu.cursor = Some(cursor);
        menu.scroll.scroll_to_item(cursor, ScrollStrategy::Center);
    }
    let scroll = menu.scroll.clone();
    let input = menu.input.clone();
    let selected = rows.get(cursor).cloned();
    let count = rows.len();
    let weak = cx.weak_entity();
    let list = uniform_list("settings-font-choices", count, move |range, _, _| {
        range
            .map(|i| {
                let choice = &rows[i];
                let selected = Some(i) == current;
                let weak = weak.clone();
                let next = choice.value.clone();
                row()
                    .id(("settings-font-choice", i))
                    .role(Role::ListBoxOption)
                    .aria_selected(selected)
                    .aria_label(choice.label.clone())
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(i == cursor, |el| el.bg(t.c("shell-select")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .when_some(next.clone(), |d, value| d.font_family(value))
                            .child(choice.label.clone()),
                    )
                    .when(cjk, |el| {
                        el.child(
                            div()
                                .when_some(next.clone(), |d, value| d.font_family(value))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("appearance.fonts.cjkSample")),
                        )
                    })
                    .when(selected, |el| {
                        el.child(icon("Tick02Icon", 14., t.c("control-on")))
                    })
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.settings.open_menu = None;
                            on_pick(this, next.clone(), window, cx);
                            cx.notify();
                        });
                    })
            })
            .collect::<Vec<_>>()
    })
    .track_scroll(&scroll)
    .w_full()
    .h(px(30. * count.min(7) as f32));
    let message = if catalog.is_none() {
        Some(t.setting("fonts.loading"))
    } else if catalog.is_some_and(Vec::is_empty) {
        Some(t.setting("fonts.unavailable"))
    } else if count == 0 {
        Some(if mono {
            t.setting("fonts.noMonospaceMatch")
        } else {
            t.setting("fonts.noMatch")
        })
    } else {
        None
    };
    let popup = col()
        .id("settings-font-popup")
        .occlude()
        .w(px(288.))
        .p(px(5.))
        .gap(px(4.))
        .rounded(px(10.))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::dialog_shadow(t))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(12.5))
        .text_color(t.c("shell-ink"))
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let Some(menu) = this.settings.appearance.fonts.menu.as_mut() else {
                return;
            };
            if menu.input.read(cx).is_composing() {
                return;
            }
            match event.keystroke.key.as_str() {
                "up" | "down" if count > 0 => {
                    let next = if event.keystroke.key == "down" {
                        (cursor + 1) % count
                    } else {
                        (cursor + count - 1) % count
                    };
                    menu.cursor = Some(next);
                    menu.scroll.scroll_to_item(next, ScrollStrategy::Top);
                }
                "enter" if selected.is_some() => {
                    this.settings.open_menu = None;
                    on_pick(
                        this,
                        selected.as_ref().and_then(|choice| choice.value.clone()),
                        window,
                        cx,
                    );
                }
                "escape" => this.settings.open_menu = None,
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
            if this.settings.open_menu == Some(id) {
                this.settings.open_menu = None;
                cx.notify();
            }
        }))
        .child(Input::new(&input).appearance(false).w_full())
        .when_some(message, |el, text| {
            el.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_color(t.c("shell-muted"))
                    .child(text),
            )
        })
        .when(count != 0, |el| el.child(list));
    shell.child(
        div().absolute().right_0().bottom_0().child(
            deferred(
                anchored()
                    .anchor(Anchor::TopRight)
                    .offset(point(px(0.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(120),
        ),
    )
}

struct RoleDef {
    key: &'static str,
    cjk: &'static str,
    row: &'static str,
    cjk_row: &'static str,
    primary_picker: &'static str,
    cjk_picker: &'static str,
}

const ROLES: [RoleDef; 3] = [
    RoleDef {
        key: "ui",
        cjk: "uiCjk",
        row: "appearance-font-ui",
        cjk_row: "appearance-font-ui-cjk",
        primary_picker: "font-ui-primary",
        cjk_picker: "font-ui-cjk",
    },
    RoleDef {
        key: "prose",
        cjk: "proseCjk",
        row: "appearance-font-prose",
        cjk_row: "appearance-font-prose-cjk",
        primary_picker: "font-prose-primary",
        cjk_picker: "font-prose-cjk",
    },
    RoleDef {
        key: "code",
        cjk: "codeCjk",
        row: "appearance-font-code",
        cjk_row: "appearance-font-code-cjk",
        primary_picker: "font-code-primary",
        cjk_picker: "font-code-cjk",
    },
];

pub(super) fn card_content(
    this: &mut Workbench,
    width: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let narrow = width <= 520. || window.viewport_size().width < px(720.);
    let mut result = card(t, false);
    let mut preview = col()
        .p(px(12.))
        .gap(px(8.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"));
    for (index, role) in ROLES.iter().enumerate() {
        let name = |suffix: &str| t.setting(&format!("appearance.fonts.{}.{}", role.key, suffix));
        let (size_row, field, label, size) = match role.key {
            "ui" => (
                "appearance-ui-size",
                NumberField::UiSize,
                t.setting("appearance.uiSize.name"),
                this.settings.ui_size,
            ),
            "prose" => (
                "appearance-text-size",
                NumberField::TextSize,
                t.setting("appearance.textSize.name"),
                this.settings.text_size,
            ),
            _ => (
                "appearance-code-size",
                NumberField::CodeSize,
                t.setting("appearance.codeSize.name"),
                this.settings.code_size,
            ),
        };
        let role_key = role.key;
        let number = field.render(
            this,
            label,
            Some(u16::from(size)),
            window,
            cx,
            move |this, next, window, cx| {
                let Some(value) = next else { return };
                match role_key {
                    "ui" => this.settings.ui_size = value as u8,
                    "prose" => this.settings.text_size = value as u8,
                    _ => this.settings.code_size = value as u8,
                }
                this.settings.sync_typography_to_theme(&mut this.theme);
                this.apply_theme(window, cx);
                this.sync_live_settings(cx);
            },
        );
        let size_control = this.settings.row_state().apply(
            div()
                .id(size_row)
                .flex_none()
                .when(narrow, |el| el.w_full())
                .child(number.when(narrow, |el| el.w_full())),
            size_row,
            t,
            true,
            label,
        );

        let header = if narrow {
            col()
                .gap(px(8.))
                .child(
                    super::super::controls::row_label(t, name("name"), Some(name("description")))
                        .flex_none(),
                )
                .child(size_control)
        } else {
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(super::super::controls::row_label(
                    t,
                    name("name"),
                    Some(name("description")),
                ))
                .child(size_control)
        };
        let mut pair = if narrow { col() } else { row().items_start() }.gap(px(12.));
        for cjk in [false, true] {
            let (key, id, label, default_label, reset_key, field_label) = if cjk {
                (
                    role.cjk,
                    role.cjk_picker,
                    name("cjkName"),
                    t.setting("appearance.fonts.cjkDefault"),
                    t.setting("appearance.fonts.resetCjk"),
                    t.setting("appearance.fonts.cjkLabel"),
                )
            } else {
                (
                    role.key,
                    role.primary_picker,
                    name("name"),
                    t.setting("appearance.fonts.default"),
                    t.setting("appearance.fonts.resetPrimary"),
                    t.setting("appearance.fonts.primaryLabel"),
                )
            };
            let family = this.settings.fonts.get(key).cloned();
            let picker = picker(
                this,
                Picker {
                    id,
                    label,
                    default_label,
                    mono: key == "code",
                    cjk,
                    full: true,
                },
                family.clone(),
                window,
                cx,
                move |this, value, window, cx| this.set_font(key, value, window, cx),
            );
            let field = col()
                .min_w_0()
                .gap(px(6.))
                .when(narrow, |el| el.w_full())
                .when(!narrow, |el| el.flex_1())
                .child(
                    row()
                        .justify_between()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(field_label)
                        .when(family.is_some(), |el| {
                            el.child(
                                div()
                                    .id(("reset-font", index * 2 + usize::from(cjk)))
                                    .role(Role::Button)
                                    .aria_label(reset_key.replace("{{role}}", label))
                                    .focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(t.c("shell-ink")))
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_font(key, None, window, cx)
                                    }))
                                    .child(t.setting("appearance.fonts.reset")),
                            )
                        }),
                )
                .child(picker);
            pair = if cjk {
                pair.child(this.settings.row_state().apply(
                    field.id(role.cjk_row),
                    role.cjk_row,
                    t,
                    true,
                    label,
                ))
            } else {
                pair.child(field)
            };
        }
        let content = col()
            .id(role.row)
            .px(px(16.))
            .pt(px(12.))
            .pb(px(14.))
            .gap(px(12.))
            .child(header)
            .child(pair);
        result = result.child(this.settings.row_state().apply(
            content,
            role.row,
            t,
            index == 0,
            name("name"),
        ));
        let (face, size) = match role.key {
            "code" => (this.settings.code_font(), this.settings.code_px() + 0.5),
            "prose" => (this.settings.prose_font(), t.prose),
            _ => (this.settings.ui_font(), t.ui),
        };
        preview = preview.child(
            (if narrow {
                col().gap(px(2.))
            } else {
                row().gap(px(10.))
            })
            .child(
                div()
                    .w(px(60.))
                    .flex_none()
                    .text_color(t.c("shell-muted"))
                    .text_size(px(11.5))
                    .child(t.setting(&format!("appearance.fonts.preview.{}Label", role.key))),
            )
            .child(
                div()
                    .min_w_0()
                    .font(face)
                    .text_size(px(size))
                    .line_height(px(size + 7.))
                    .text_color(t.c("shell-ink"))
                    .child(t.setting(&format!("appearance.fonts.preview.{}", role.key))),
            ),
        );
    }

    let term_size_label = t.setting("terminal.fontSize.name");
    let number = NumberField::TerminalSize.render(
        this,
        term_size_label,
        Some(u16::from(this.settings.terminal_font_size)),
        window,
        cx,
        |this, next, _, cx| {
            let Some(value) = next else { return };
            this.settings.terminal_font_size = value as u8;
            this.sync_live_settings(cx);
        },
    );
    let term_size_control = this.settings.row_state().apply(
        div()
            .id("devtools-terminal")
            .flex_none()
            .when(narrow, |el| el.w_full())
            .child(number.when(narrow, |el| el.w_full())),
        "devtools-terminal",
        t,
        true,
        term_size_label,
    );

    let term_label = t.setting("appearance.text.terminalLabel");
    let term_desc = t.setting("terminal.fontFamily.description");
    let term_header = if narrow {
        col()
            .gap(px(8.))
            .child(super::super::controls::row_label(t, term_label, Some(term_desc)).flex_none())
            .child(term_size_control)
    } else {
        row()
            .justify_between()
            .items_start()
            .gap(px(12.))
            .child(super::super::controls::row_label(
                t,
                term_label,
                Some(term_desc),
            ))
            .child(term_size_control)
    };
    let term_family = this.settings.terminal_font_family.clone();
    let term_picker = picker(
        this,
        Picker {
            id: "terminal-font-picker",
            label: t.setting("terminal.fontFamily.name"),
            default_label: t.setting("terminal.fontFamily.default"),
            mono: true,
            cjk: false,
            full: true,
        },
        term_family.clone(),
        window,
        cx,
        |this, value, _, cx| {
            this.settings.terminal_font_family = value;
            this.sync_live_settings(cx);
            cx.notify();
        },
    );
    let term_primary = col()
        .min_w_0()
        .gap(px(6.))
        .when(narrow, |el| el.w_full())
        .when(!narrow, |el| el.flex_1())
        .child(
            row()
                .justify_between()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("appearance.fonts.primaryLabel"))
                .when(term_family.is_some(), |el| {
                    el.child(
                        div()
                            .id(("reset-font", 6usize))
                            .role(Role::Button)
                            .aria_label(
                                t.setting("appearance.fonts.resetPrimary")
                                    .replace("{{role}}", term_label),
                            )
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(|s| s.text_color(t.c("shell-ink")))
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.terminal_font_family = None;
                                this.sync_live_settings(cx);
                                cx.notify();
                            }))
                            .child(t.setting("appearance.fonts.reset")),
                    )
                }),
        )
        .child(term_picker);
    let term_cjk = col()
        .min_w_0()
        .gap(px(6.))
        .when(narrow, |el| el.w_full())
        .when(!narrow, |el| el.flex_1())
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("appearance.fonts.cjkLabel")),
        )
        .child(
            row()
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(t.setting("appearance.text.sameAsCode")),
        );
    let term_pair = if narrow { col() } else { row().items_start() }
        .gap(px(12.))
        .child(term_primary)
        .child(term_cjk);
    let term_content = col()
        .id("devtools-font")
        .px(px(16.))
        .pt(px(12.))
        .pb(px(14.))
        .gap(px(12.))
        .child(term_header)
        .child(term_pair);
    result = result.child(this.settings.row_state().apply(
        term_content,
        "devtools-font",
        t,
        false,
        term_label,
    ));

    let state = this.settings.row_state();
    let mod_key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    };
    let zoom_desc = t
        .setting("appearance.zoom.description")
        .replace("{{zoomIn}}", &zoom_shortcut("="))
        .replace("{{zoomOut}}", &zoom_shortcut("-"))
        .replace("{{mod}}", mod_key);
    result = result
        .child(setting_row(
            t,
            "appearance-zoom",
            state,
            false,
            t.setting("appearance.zoom.name"),
            Some(&zoom_desc),
            NumberField::Zoom.render(
                this,
                t.setting("appearance.zoom.name"),
                Some(this.settings.zoom_pct),
                window,
                cx,
                |this, next, window, cx| {
                    let Some(value) = next else { return };
                    this.settings.zoom_pct = value;
                    this.settings.sync_typography_to_theme(&mut this.theme);
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-code-ligatures",
            state,
            false,
            t.setting("appearance.codeLigatures.name"),
            Some(t.setting("appearance.codeLigatures.description")),
            switch_btn(
                t,
                "sw-code-ligatures",
                this.settings.code_ligatures,
                false,
                cx,
                |this, window, cx| {
                    this.settings.code_ligatures = !this.settings.code_ligatures;
                    this.apply_theme(window, cx);
                    this.sync_live_settings(cx);
                },
            ),
        ));

    let term_px = f32::from(this.settings.terminal_font_size);
    preview = preview.child(
        (if narrow {
            col().gap(px(2.))
        } else {
            row().gap(px(10.))
        })
        .child(
            div()
                .w(px(60.))
                .flex_none()
                .text_color(t.c("shell-muted"))
                .text_size(px(11.5))
                .child(term_label),
        )
        .child(
            div()
                .min_w_0()
                .font_family(this.settings.terminal_family())
                .text_size(px(term_px))
                .line_height(px(term_px + 7.))
                .text_color(t.c("shell-ink"))
                .child("~/code/kettu main $ pnpm test · ✓ 29 passed"),
        ),
    );

    result.child(
        col()
            .p(px(14.))
            .gap(px(6.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(11.5))
            .text_color(t.c("shell-muted"))
            .child(t.setting("appearance.fonts.previewLabel"))
            .child(preview),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_uninstalled_face_stays_pickable_and_reset_remains_first() {
        let list = ["Consolas".to_owned(), "JetBrains Mono".to_owned()];
        let result = choices(&list, Some("Fira Code"), "", "Default", "Use {{name}}");
        assert_eq!(result[0].value, None);
        assert_eq!(result[2].value.as_deref(), Some("Fira Code"));
        let result = choices(&list, None, "mono", "Default", "");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].value.as_deref(), Some("JetBrains Mono"));
        let result = choices(&list, None, "  更纱黑体  ", "Default", "Use {{name}}");
        assert_eq!(result[0].label, "Use 更纱黑体");
    }

    #[test]
    fn typed_names_follow_the_shared_font_contract() {
        for bad in [
            "",
            " UI",
            "Foo, Bar",
            "Foo\\bar",
            "'Consolas'",
            "Family;\n",
            "F<>",
            "A{B}",
        ] {
            assert!(!valid_family(bad), "{bad:?}");
        }
        assert!(!valid_family(&"a".repeat(101)));
        assert!(valid_family("Maple Mono NF CN"));
    }

    #[test]
    fn inter_theme_alternate_is_scoped_to_the_theme_face() {
        let mut settings = Settings::default();
        settings.set_test_theme_prose_font("inter");
        assert!(
            settings
                .prose_font()
                .features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "cv11" && *value == 1)
        );
        assert!(settings.ui_font().features.tag_value_list().is_empty());
        settings.fonts.insert("prose".into(), "Inter".into());
        assert!(settings.prose_font().features.tag_value_list().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_chinese_faces_follow_role_overrides_before_platform_fallback() {
        let mut settings = Settings::default();
        settings.fonts.insert("uiCjk".into(), "Custom SC".into());
        settings
            .fonts
            .insert("codeCjk".into(), "Microsoft YaHei".into());
        let families = |face: Font| face.fallbacks.unwrap().fallback_list().to_vec();
        assert_eq!(
            families(settings.ui_font()),
            ["Custom SC", "Microsoft YaHei", "Noto Sans CJK SC"]
        );
        assert_eq!(
            families(settings.prose_font()),
            ["Microsoft YaHei", "Noto Sans CJK SC"]
        );
        assert_eq!(
            families(settings.code_font()),
            families(settings.prose_font())
        );
    }

    #[test]
    fn display_face_tracks_ui_until_a_heading_face_is_installed() {
        let mut settings = Settings::default();
        settings.fonts.insert("ui".into(), "Manrope".into());
        settings.fonts.insert("uiCjk".into(), "Custom SC".into());
        assert_eq!(settings.display_font(), settings.ui_font());
        settings.set_test_theme_heading_font("inter");
        assert_eq!(settings.display_family(), "Inter");
        let heading = settings.display_font();
        assert_eq!(heading.family.as_ref(), "Inter");
        assert_eq!(heading.fallbacks, settings.ui_font().fallbacks);
        assert!(
            heading
                .features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "cv11" && *value == 1)
        );
    }

    #[cfg(windows)]
    #[test]
    fn serif_cjk_follows_the_theme_but_explicit_fonts_use_neutral_fallbacks() {
        let mut settings = Settings::default();
        assert_eq!(settings.prose_scale(), 1.);
        settings.set_test_theme_prose_font("source-serif-4");
        assert_eq!(settings.prose_scale(), 1.1);
        let families = |font: Font| font.fallbacks.unwrap().fallback_list().to_vec();
        assert_eq!(families(settings.prose_font())[0], "Noto Serif CJK SC");
        settings
            .fonts
            .insert("proseCjk".into(), "Source Han Serif SC".into());
        assert_eq!(
            families(settings.prose_font()),
            [
                "Source Han Serif SC",
                "Noto Serif CJK SC",
                "STSong",
                "Microsoft YaHei",
                "Noto Sans CJK SC"
            ]
        );
        settings.fonts.remove("proseCjk");
        settings
            .fonts
            .insert("prose".into(), "Source Serif 4".into());
        assert_eq!(settings.prose_scale(), 1.);
        assert_eq!(
            families(settings.prose_font()),
            families(settings.ui_font())
        );
    }

    #[test]
    fn code_font_applies_ligature_features_and_respects_cjk_and_theme_family() {
        let mut settings = Settings::default();
        assert!(!settings.code_ligatures);
        let off = settings.code_font();
        assert_eq!(off.family.as_ref(), "JetBrains Mono");
        assert_eq!(off.features.is_calt_enabled(), Some(false));
        assert!(
            off.features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "liga" && *value == 0)
        );
        assert!(
            off.features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "clig" && *value == 0)
        );

        settings.code_ligatures = true;
        settings
            .fonts
            .insert("codeCjk".into(), "Noto Sans SC".into());
        let on = settings.code_font();
        assert_eq!(on.features.is_calt_enabled(), Some(true));
        assert!(
            on.features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "liga" && *value == 1)
        );
        assert!(on.fallbacks.is_some());
        // UI and prose fonts keep default OpenType features unaffected by code_ligatures.
        assert!(settings.ui_font().features.tag_value_list().is_empty());
        assert!(settings.prose_font().features.tag_value_list().is_empty());

        // An unavailable user font falls back to the active theme's font before the built-in face.
        settings.set_test_theme_prose_font("source-serif-4");
        assert_eq!(settings.prose_family(), "Source Serif 4");
        settings
            .fonts
            .insert("prose".into(), "Missing Face From Other Host".into());
        assert_eq!(settings.prose_family(), "Source Serif 4");
        settings.fonts.insert("prose".into(), "Manrope".into());
        assert_eq!(settings.prose_family(), "Manrope");
    }
}
